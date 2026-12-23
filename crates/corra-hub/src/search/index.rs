use corra_core::find::{NOTE, typed};
use corra_proto::app::Speaker;
use corra_proto::{Event, ItemBody, ThreadId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::words::each_word;
use crate::schedule::{COMPACT, CONTINUE};

const THREAD_AT: u32 = 34;
const SEQ_AT: u32 = 2;
const READ_BYTES: usize = 8 << 20;
const WORD_BYTES: usize = 256 << 10;
const PEEK: usize = 512;
const TIDY_PAGES: i64 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub row: i64,
    pub seq: i64,
    pub who: Speaker,
}

impl Place {
    pub fn id(self) -> i64 {
        let who = match self.who {
            Speaker::Agent => 0,
            Speaker::User => 1,
            Speaker::Thread => 2,
        };
        self.row << THREAD_AT | self.seq << SEQ_AT | who
    }

    pub fn of(id: i64) -> Self {
        Place {
            row: id >> THREAD_AT,
            seq: (id & ((1 << THREAD_AT) - 1)) >> SEQ_AT,
            who: match id & ((1 << SEQ_AT) - 1) {
                0 => Speaker::Agent,
                1 => Speaker::User,
                _ => Speaker::Thread,
            },
        }
    }

    pub fn first_id(row: i64, seq: i64) -> i64 {
        row << THREAD_AT | seq << SEQ_AT
    }
}

pub fn said(event: &Event) -> Option<(Speaker, String)> {
    let (who, text) = if let Event::TurnStarted { input, .. } = event {
        (Speaker::User, typed(input))
    } else if let Event::ItemCompleted { item, .. } = event
        && item.parent.is_none()
    {
        if let ItemBody::UserMessage { content } = &item.body {
            (Speaker::User, typed(content))
        } else if let ItemBody::AgentMessage { text } = &item.body {
            (Speaker::Agent, text.clone())
        } else {
            return None;
        }
    } else {
        return None;
    };
    let left_out = text.trim().is_empty()
        || text.starts_with(NOTE)
        || who == Speaker::User && (compacts(&text) || text == CONTINUE);
    (!left_out).then_some((who, text))
}

fn compacts(text: &str) -> bool {
    let after = text.trim().strip_prefix(COMPACT);
    after.is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

struct Started {
    turn: String,
    input: String,
}

fn started(c: &Connection, thread: &str, seq: i64) -> rusqlite::Result<Option<Started>> {
    let data: Option<String> = c
        .prepare_cached(
            "SELECT data FROM events INDEXED BY events_by_kind
              WHERE thread = ?1 AND kind = 'turn_started' AND seq < ?2 ORDER BY seq DESC LIMIT 1",
        )?
        .query_row(params![thread, seq], |r| r.get(0))
        .optional()?;
    let event = data.and_then(|d| serde_json::from_str(&d).ok());
    Ok(
        if let Some(Event::TurnStarted { turn, input, .. }) = event {
            Some(Started {
                turn,
                input: typed(&input),
            })
        } else {
            None
        },
    )
}

fn left_out_of(event: &Event, started: &Started) -> bool {
    let Event::ItemCompleted { turn, item } = event else {
        return false;
    };
    *turn == started.turn
        && (compacts(&started.input)
            || !started.input.is_empty() && item.id.strip_suffix(":input") == Some(turn))
}

pub fn sent_by_thread(
    c: &Connection,
    thread: &str,
    message: Option<&str>,
) -> rusqlite::Result<bool> {
    c.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM sent_by_threads WHERE thread = ?1 AND message = ?2)",
    )?
    .query_row(params![thread, message], |r| r.get(0))
}

struct Heard {
    seq: i64,
    who: Speaker,
    words: String,
}

fn heard(c: &Connection, thread: &str, seq: i64, event: &Event) -> rusqlite::Result<Option<Heard>> {
    let Some((who, text)) = said(event) else {
        return Ok(None);
    };
    if started(c, thread, seq)?.is_some_and(|s| left_out_of(event, &s)) {
        return Ok(None);
    }
    let who = match who {
        Speaker::User if sent_by_thread(c, thread, event.message())? => Speaker::Thread,
        Speaker::User | Speaker::Agent | Speaker::Thread => who,
    };
    let mut words = String::with_capacity(text.len());
    each_word(&text, |word, _, _| {
        words.push_str(word);
        words.push(' ');
    });
    Ok(Some(Heard { seq, who, words }))
}

fn put(tx: &Transaction, row: i64, one: &Heard) -> rusqlite::Result<()> {
    let Heard { seq, who, words } = one;
    let place = Place {
        row,
        seq: *seq,
        who: *who,
    };
    tx.prepare_cached("INSERT OR REPLACE INTO search_words (rowid, words) VALUES (?1, ?2)")?
        .execute(params![place.id(), words])?;
    Ok(())
}

pub fn begin(tx: &Transaction, thread: ThreadId) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO search_threads (thread) VALUES (?1)",
        [thread.to_string()],
    )?;
    Ok(())
}

pub fn follow(tx: &Transaction, thread: ThreadId, seq: i64, event: &Event) -> rusqlite::Result<()> {
    if said(event).is_none() {
        return Ok(());
    }
    index(tx, thread, seq, event).or_else(|e| {
        tracing::warn!(%thread, "couldn't index a message for search, trying again soon: {e}");
        catch_up_from(tx, thread, seq - 1)
    })
}

fn index(tx: &Transaction, thread: ThreadId, seq: i64, event: &Event) -> rusqlite::Result<()> {
    let id = thread.to_string();
    let Some((row, None)) = shelf(tx, &id)? else {
        return Ok(());
    };
    if let Some(one) = heard(tx, &id, seq, event)? {
        put(tx, row, &one)?;
    }
    Ok(())
}

fn shelf(c: &Connection, thread: &str) -> rusqlite::Result<Option<(i64, Option<i64>)>> {
    c.prepare_cached("SELECT n, indexed_to FROM search_threads WHERE thread = ?1")?
        .query_row([thread], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
}

pub fn catch_up_from(tx: &Transaction, thread: ThreadId, seq: i64) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO search_threads (thread, indexed_to) VALUES (?1, ?2)
         ON CONFLICT (thread) DO UPDATE SET indexed_to = COALESCE(indexed_to, excluded.indexed_to)",
        params![thread.to_string(), seq],
    )?;
    Ok(())
}

pub fn forget_after(tx: &Transaction, thread: ThreadId, seq: i64) -> rusqlite::Result<()> {
    let id = thread.to_string();
    let Some((row, behind)) = shelf(tx, &id)? else {
        return catch_up_from(tx, thread, -1);
    };
    let from = if behind.is_some() { 0 } else { seq + 1 };
    tx.execute(
        "DELETE FROM search_words WHERE rowid >= ?1 AND rowid < ?2",
        params![Place::first_id(row, from), Place::first_id(row + 1, 0)],
    )?;
    if let Some(to) = behind {
        tx.execute(
            "UPDATE search_threads SET indexed_to = ?2 WHERE n = ?1",
            [row, to.min(0) - 1],
        )?;
    }
    Ok(())
}

pub struct Batch {
    thread: String,
    from: Option<i64>,
    to: i64,
    whole: bool,
    heard: Vec<Heard>,
}

fn message(kind: &str, data: &str) -> bool {
    let start = data.get(..PEEK).unwrap_or(data);
    kind == "turn_started"
        || kind == "item_completed"
            && !start.contains("\"type\":\"tool_call\"")
            && !start.contains("\"type\":\"reasoning\"")
}

pub fn next_batches(c: &Connection) -> rusqlite::Result<Vec<Batch>> {
    let behind: Vec<(String, Option<i64>)> = c
        .prepare_cached(
            "SELECT t.id, s.indexed_to FROM threads t LEFT JOIN search_threads s ON s.thread = t.id
              WHERE s.n IS NULL OR s.indexed_to IS NOT NULL ORDER BY t.updated_at DESC",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut room = Room {
        read: READ_BYTES,
        words: WORD_BYTES,
    };
    let mut batches = vec![];
    for (thread, from) in behind {
        batches.push(read_on(c, thread, from, &mut room)?);
        if room.full() {
            break;
        }
    }
    Ok(batches)
}

struct Room {
    read: usize,
    words: usize,
}

impl Room {
    fn full(&self) -> bool {
        self.read == 0 || self.words == 0
    }
}

fn read_on(
    c: &Connection,
    thread: String,
    from: Option<i64>,
    room: &mut Room,
) -> rusqlite::Result<Batch> {
    let mut batch = Batch {
        thread,
        from,
        to: from.unwrap_or(0),
        whole: true,
        heard: vec![],
    };
    let mut st = c.prepare_cached(
        "SELECT seq, kind, data FROM events WHERE thread = ?1 AND seq > ?2 ORDER BY seq",
    )?;
    let mut events = st.query(params![batch.thread, batch.to])?;
    while let Some(r) = events.next()? {
        if room.full() {
            batch.whole = false;
            break;
        }
        batch.to = r.get(0)?;
        let kind = r.get_ref(1)?.as_str()?;
        if !matches!(kind, "turn_started" | "item_completed") {
            continue;
        }
        let data = r.get_ref(2)?.as_str()?;
        room.read = room.read.saturating_sub(data.len());
        if message(kind, data)
            && let Ok(event) = serde_json::from_str::<Event>(data)
            && let Some(one) = heard(c, &batch.thread, batch.to, &event)?
        {
            room.words = room.words.saturating_sub(one.words.len());
            batch.heard.push(one);
        }
    }
    Ok(batch)
}

pub fn keep(tx: &Transaction, batch: &Batch) -> rusqlite::Result<bool> {
    let known = shelf(tx, &batch.thread)?;
    if known.map(|k| k.1) != batch.from.map(Some) {
        return Ok(false);
    }
    let row: Option<i64> = tx
        .query_row(
            "INSERT INTO search_threads (thread, indexed_to)
             SELECT id, CASE WHEN ?2 AND NOT EXISTS (SELECT 1 FROM events WHERE thread = ?1 AND seq > ?3)
                             THEN NULL ELSE ?3 END
               FROM threads WHERE id = ?1
             ON CONFLICT (thread) DO UPDATE SET indexed_to = excluded.indexed_to RETURNING n",
            params![batch.thread, batch.whole, batch.to],
            |r| r.get(0),
        )
        .optional()?;
    let Some(row) = row else {
        return Ok(false);
    };
    for one in &batch.heard {
        put(tx, row, one)?;
    }
    Ok(true)
}

pub fn untidy(c: &Connection) -> rusqlite::Result<bool> {
    c.query_row("SELECT search_to_tidy FROM hub WHERE id = 1", [], |r| {
        r.get(0)
    })
}

pub fn tidy(tx: &Transaction, first: bool) -> rusqlite::Result<bool> {
    if first {
        tx.execute("UPDATE hub SET search_to_tidy = 0 WHERE id = 1", [])?;
    }
    let before = tx.total_changes();
    tx.execute(
        "INSERT INTO search_words (search_words, rank) VALUES ('merge', ?1)",
        [if first { -TIDY_PAGES } else { TIDY_PAGES }],
    )?;
    Ok(tx.total_changes() - before < 2)
}
