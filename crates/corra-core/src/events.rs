use corra_proto::app::LastReply;
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::changes::{self, ChangeKind};
use crate::helpers::{json, uuid};

const REPLY_CHARS: usize = 240;
const COMPACT_TURN: &str = "COALESCE(json_array_length(data, '$.input') = 1 AND (trim(json_extract(data, '$.input[0].text'), ' ' || char(9) || char(10) || char(13)) = ?2 OR substr(ltrim(json_extract(data, '$.input[0].text'), ' ' || char(9) || char(10) || char(13)), 1, length(?2) + 1) IN (?2 || ' ', ?2 || char(9), ?2 || char(10))), 0)";

pub struct Appended {
    pub seq: i64,
    pub agent: AgentKind,
}

pub struct ImportedEvent {
    pub stored: StoredEvent,
    pub inserted: bool,
}

pub fn append_event(
    tx: &Transaction,
    thread: ThreadId,
    runner_seq: Option<i64>,
    ts: i64,
    event: &Event,
) -> anyhow::Result<Option<Appended>> {
    let (last_seq, last_runner, agent): (i64, i64, String) = match tx
        .query_row(
            "SELECT last_seq, runner_seq, agent FROM threads WHERE id = ?1",
            [thread.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
    {
        Some(v) => v,
        None => return Ok(None),
    };
    if let Some(rs) = runner_seq
        && rs <= last_runner
    {
        return Ok(None);
    }
    let seq = last_seq + 1;
    let kind = serde_json::to_value(event)?
        .get("kind")
        .and_then(|k| k.as_str())
        .unwrap_or("")
        .to_string();
    tx.execute(
        "INSERT INTO events(thread, seq, ts, kind, packed, runner_seq) VALUES (?1, ?2, ?3, ?4, pack(?5), ?6)",
        params![thread.to_string(), seq, ts, kind, json(event), runner_seq],
    )?;
    let agent = AgentKind::parse(&agent).unwrap_or(AgentKind::Claude);
    tx.execute(
        "UPDATE threads SET last_seq = ?2, runner_seq = COALESCE(?3, runner_seq), updated_at = ?4 WHERE id = ?1",
        params![thread.to_string(), seq, runner_seq, now_ms()],
    )?;
    changes::note(tx, ChangeKind::Thread, thread)?;
    Ok(Some(Appended { seq, agent }))
}

pub fn insert_imported_events(
    tx: &Transaction,
    thread: ThreadId,
    events: Vec<StoredEvent>,
) -> anyhow::Result<Vec<ImportedEvent>> {
    let last: i64 = tx
        .query_row(
            "SELECT last_seq FROM threads WHERE id = ?1",
            [thread.to_string()],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    let mut fresh = vec![];
    let mut max = last;
    let mut changed = false;
    for e in events {
        if e.seq != max + 1 {
            continue;
        }
        let kind = serde_json::to_value(&e.event)?
            .get("kind")
            .and_then(|k| k.as_str())
            .unwrap_or("")
            .to_string();
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO events(thread, seq, ts, kind, packed) VALUES (?1, ?2, ?3, ?4, pack(?5))",
            params![thread.to_string(), e.seq, e.ts, kind, json(&e.event)],
        )? == 1;
        changed = changed || inserted;
        max = e.seq;
        fresh.push(ImportedEvent {
            stored: e,
            inserted,
        });
    }
    if max > last {
        tx.execute(
            "UPDATE threads SET last_seq = ?2 WHERE id = ?1",
            params![thread.to_string(), max],
        )?;
        changed = true;
    }
    if changed {
        changes::note(tx, ChangeKind::Thread, thread)?;
    }
    Ok(fresh)
}

pub fn event_ts(c: &Connection, thread: ThreadId, seq: i64) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT ts FROM events WHERE thread = ?1 AND seq = ?2",
        params![thread.to_string(), seq],
        |r| r.get(0),
    )
    .optional()
}

pub fn delete_events_after(tx: &Transaction, thread: ThreadId, seq: i64) -> rusqlite::Result<()> {
    let deleted = tx.execute(
        "DELETE FROM events WHERE thread = ?1 AND seq > ?2",
        params![thread.to_string(), seq],
    )?;
    let updated = tx.execute(
        "UPDATE threads SET last_seq = MIN(last_seq, ?2), last_reply_seq = MIN(last_reply_seq, ?2), seen_seq = MIN(seen_seq, ?2) WHERE id = ?1",
        params![thread.to_string(), seq],
    )?;
    if deleted > 0 || updated > 0 {
        changes::note(tx, ChangeKind::Thread, thread)?;
    }
    Ok(())
}

pub fn replace_events(
    tx: &Transaction,
    thread: ThreadId,
    events: &[(i64, String, Event)],
) -> rusqlite::Result<Vec<usize>> {
    let mut changed = vec![];
    for (i, (seq, was, event)) in events.iter().enumerate() {
        if tx.execute(
            "UPDATE events SET packed = pack(?4) WHERE thread = ?1 AND seq = ?2 AND data = ?3",
            params![thread.to_string(), seq, was, json(event)],
        )? == 1
        {
            changed.push(i);
        }
    }
    if !changed.is_empty() {
        changes::note(tx, ChangeKind::Thread, thread)?;
    }
    Ok(changed)
}

pub fn copy_events(
    tx: &Transaction,
    from: ThreadId,
    to: ThreadId,
    up_to: i64,
) -> rusqlite::Result<i64> {
    let inserted = tx.execute(
        "INSERT INTO events(thread, seq, ts, kind, packed) SELECT ?2, seq, ts, kind, packed FROM events WHERE thread = ?1 AND seq <= ?3",
        params![from.to_string(), to.to_string(), up_to],
    )?;
    tx.execute(
        "INSERT INTO event_blobs(thread, seq, blob) SELECT ?2, seq, blob FROM event_blobs WHERE thread = ?1 AND seq <= ?3",
        params![from.to_string(), to.to_string(), up_to],
    )?;
    let n: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread = ?1",
        [to.to_string()],
        |r| r.get(0),
    )?;
    let updated = tx.execute(
        "UPDATE threads SET last_seq = ?2 WHERE id = ?1",
        params![to.to_string(), n],
    )?;
    if inserted > 0 || updated > 0 {
        changes::note(tx, ChangeKind::Thread, to)?;
    }
    Ok(n)
}

pub fn tail(c: &Connection, thread: ThreadId, limit: i64) -> rusqlite::Result<Vec<StoredEvent>> {
    let last: i64 = c.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread = ?1",
        [thread.to_string()],
        |r| r.get(0),
    )?;
    events_after(c, thread, (last - limit).max(0), limit)
}

pub fn events_after(
    c: &Connection,
    thread: ThreadId,
    after: i64,
    limit: i64,
) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events WHERE thread = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
        (thread.to_string(), after, limit),
    )
}

pub fn turn_marks(c: &Connection, thread: ThreadId) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind IN ('turn_started', 'turn_completed') ORDER BY seq",
        (thread.to_string(),),
    )
}

pub fn turn_starts_before(
    c: &Connection,
    thread: ThreadId,
    before: i64,
    n: i64,
) -> rusqlite::Result<Vec<i64>> {
    let mut st = c.prepare(
        "SELECT seq FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq < ?2 ORDER BY seq DESC LIMIT ?3",
    )?;
    st.query_map(params![thread.to_string(), before, n], |r| r.get(0))?
        .collect()
}

pub fn turns_between(
    c: &Connection,
    thread: ThreadId,
    from: i64,
    before: i64,
) -> rusqlite::Result<i64> {
    c.query_row(
        "SELECT COUNT(*) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq >= ?2 AND seq < ?3",
        params![thread.to_string(), from, before],
        |r| r.get(0),
    )
}

pub fn turn_start(
    c: &Connection,
    thread: ThreadId,
    turn: &str,
    at_most: i64,
) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT seq FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq <= ?2 AND json_extract(data, '$.turn') = ?3 ORDER BY seq DESC LIMIT 1",
        params![thread.to_string(), at_most, turn],
        |r| r.get(0),
    )
    .optional()
}

pub fn event_seq_for_runner_seq(
    c: &Connection,
    thread: ThreadId,
    runner_seq: i64,
) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT seq FROM events WHERE thread = ?1 AND runner_seq = ?2 ORDER BY seq LIMIT 1",
        params![thread.to_string(), runner_seq],
        |r| r.get(0),
    )
    .optional()
}

pub fn events_with_runner_seq(
    c: &Connection,
    thread: ThreadId,
    from: i64,
    limit: i64,
) -> rusqlite::Result<Vec<(StoredEvent, Option<i64>)>> {
    let mut st = c.prepare(
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1), runner_seq FROM events WHERE thread = ?1 AND seq >= ?2 ORDER BY seq LIMIT ?3",
    )?;
    st.query_map(params![thread.to_string(), from, limit], |r| {
        let agent = AgentKind::parse(&r.get::<_, String>(3)?);
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            agent,
            r.get::<_, Option<i64>>(4)?,
        ))
    })?
    .map(|row| {
        row.map(|(seq, ts, data, agent, runner_seq)| {
            (stored_event(seq, ts, data, agent), runner_seq)
        })
    })
    .collect()
}

pub fn event_at(
    c: &Connection,
    thread: ThreadId,
    seq: i64,
) -> rusqlite::Result<Option<StoredEvent>> {
    Ok(stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events WHERE thread = ?1 AND seq = ?2",
        (thread.to_string(), seq),
    )?
    .pop())
}

pub fn messages_between(
    c: &Connection,
    thread: ThreadId,
    after: i64,
    upto: i64,
) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind IN ('turn_started', 'item_completed') AND seq > ?2 AND seq <= ?3 AND (kind = 'turn_started' OR (json_extract(data, '$.item.type') IN ('user_message', 'agent_message') AND json_extract(data, '$.item.parent') IS NULL)) ORDER BY seq",
        (thread.to_string(), after, upto),
    )
}

pub fn events_between(
    c: &Connection,
    thread: ThreadId,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events WHERE thread = ?1 AND seq >= ?2 AND seq < ?3 ORDER BY seq",
        (thread.to_string(), from, to),
    )
}

pub fn last_of_kind_before(
    c: &Connection,
    thread: ThreadId,
    kind: &str,
    before: i64,
) -> rusqlite::Result<Option<StoredEvent>> {
    Ok(stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = ?2 AND seq < ?3 ORDER BY seq DESC LIMIT 1",
        (thread.to_string(), kind, before),
    )?
    .pop())
}

pub fn compact_turn(
    c: &Connection,
    thread: ThreadId,
    command: Option<String>,
    turn: &str,
) -> rusqlite::Result<bool> {
    c.query_row(
        &format!("SELECT {COMPACT_TURN} FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND json_extract(data, '$.turn') = ?3 ORDER BY seq DESC LIMIT 1"),
        params![thread.to_string(), command, turn],
        |r| r.get(0),
    )
    .optional()
    .map(|found| found.unwrap_or(false))
}

pub fn turn_back(
    c: &Connection,
    thread: ThreadId,
    skip: Option<String>,
    back: i64,
) -> rusqlite::Result<(i64, Option<(StoredEvent, i64)>)> {
    let id = thread.to_string();
    let count: i64 = c.query_row(
        &format!("SELECT COUNT(*) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND NOT {COMPACT_TURN}"),
        params![id, skip],
        |r| r.get(0),
    )?;
    let start = c
        .query_row(
            &format!("SELECT seq, ts, data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND NOT {COMPACT_TURN} ORDER BY seq DESC LIMIT 1 OFFSET ?3"),
            params![id, skip, back - 1],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((seq, ts, data)) = start else {
        return Ok((count, None));
    };
    let end: Option<i64> = c.query_row(
        "SELECT MIN(seq) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq > ?2",
        params![id, seq],
        |r| r.get(0),
    )?;
    let event = serde_json::from_str(&data).unwrap_or(Event::Notice {
        level: NoticeLevel::Warning,
        text: "unreadable event".into(),
    });
    Ok((
        count,
        Some((StoredEvent { seq, ts, event }, end.unwrap_or(i64::MAX))),
    ))
}

pub fn turns_back_to(
    c: &Connection,
    thread: ThreadId,
    skip: Option<String>,
    seq: i64,
) -> rusqlite::Result<i64> {
    c.query_row(
        &format!("SELECT COUNT(*) + 1 FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq > ?3 AND NOT {COMPACT_TURN}"),
        params![thread.to_string(), skip, seq],
        |r| r.get(0),
    )
}

pub fn steps_between(
    c: &Connection,
    thread: ThreadId,
    after: i64,
    before: i64,
) -> rusqlite::Result<i64> {
    c.query_row(
        "SELECT COUNT(*) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'item_completed' AND seq > ?2 AND seq < ?3 AND json_extract(data, '$.item.parent') IS NULL AND (json_extract(data, '$.item.type') IN ('agent_message', 'tool_call') OR json_extract(data, '$.item.type') = 'user_message' AND json_extract(data, '$.item.id') <> json_extract(data, '$.turn') || ':input')",
        params![thread.to_string(), after, before],
        |r| r.get(0),
    )
}

pub fn step_page(
    c: &Connection,
    thread: ThreadId,
    after: i64,
    before: i64,
    skip: i64,
    take: i64,
) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, json_remove(data, '$.item.output', '$.item.subagent'), (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'item_completed' AND seq > ?2 AND seq < ?3 AND json_extract(data, '$.item.parent') IS NULL AND (json_extract(data, '$.item.type') IN ('agent_message', 'tool_call') OR json_extract(data, '$.item.type') = 'user_message' AND json_extract(data, '$.item.id') <> json_extract(data, '$.turn') || ':input') ORDER BY seq LIMIT ?5 OFFSET ?4",
        (thread.to_string(), after, before, skip, take),
    )
}

pub fn last_message_between(
    c: &Connection,
    thread: ThreadId,
    after: i64,
    before: i64,
) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT json_extract(data, '$.item.text') FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'item_completed' AND seq > ?2 AND seq < ?3 AND json_extract(data, '$.item.parent') IS NULL AND json_extract(data, '$.item.type') = 'agent_message' ORDER BY seq DESC LIMIT 1",
        params![thread.to_string(), after, before],
        |r| r.get(0),
    )
    .optional()
}

pub fn last_reply(c: &Connection, thread: ThreadId) -> rusqlite::Result<Option<LastReply>> {
    let seq: i64 = c.query_row(
        "SELECT COALESCE((SELECT last_reply_seq FROM threads WHERE id = ?1), 0)",
        [thread.to_string()],
        |r| r.get(0),
    )?;
    Ok(
        last_message_between(c, thread, 0, seq)?.map(|text| LastReply {
            thread,
            seq,
            text: crate::plain::start_of(&text, REPLY_CHARS),
        }),
    )
}

pub fn latest_turn(c: &Connection, thread: ThreadId) -> rusqlite::Result<Option<String>> {
    Ok(last_turns_started(c, thread, 1)?
        .pop()
        .and_then(|e| crate::find::turn_of(&e.event).map(str::to_string)))
}

pub fn turn_end(
    c: &Connection,
    thread: ThreadId,
    after: i64,
    turn: &str,
) -> rusqlite::Result<Option<StoredEvent>> {
    Ok(stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_completed' AND seq > ?2 AND json_extract(data, '$.turn') = ?3 ORDER BY seq LIMIT 1",
        (thread.to_string(), after, turn),
    )?
    .pop())
}

pub fn last_turns_started(
    c: &Connection,
    thread: ThreadId,
    n: i64,
) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' ORDER BY seq DESC LIMIT ?2",
        (thread.to_string(), n),
    )
}

pub fn open_requests(c: &Connection, thread: ThreadId) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'request' AND json_extract(data, '$.id') NOT IN (SELECT json_extract(data, '$.id') FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'request_resolved' AND json_extract(data, '$.id') IS NOT NULL) ORDER BY seq",
        (thread.to_string(),),
    )
}

pub fn open_hub_requests(c: &Connection) -> rusqlite::Result<Vec<(ThreadId, String)>> {
    c.prepare(
        "SELECT t.id, json_extract(e.data, '$.id') FROM threads t
           CROSS JOIN events e INDEXED BY events_by_kind ON e.thread = t.id AND e.kind = 'request'
          WHERE substr(json_extract(e.data, '$.id'), 1, length(?1)) = ?1
            AND NOT EXISTS (SELECT 1 FROM events r INDEXED BY events_by_kind
                             WHERE r.thread = t.id AND r.kind = 'request_resolved'
                               AND json_extract(r.data, '$.id') = json_extract(e.data, '$.id'))
          ORDER BY t.id, e.seq",
    )?
    .query_map([HUB_REQUEST], |r| Ok((uuid(r.get(0)?), r.get(1)?)))?
    .collect()
}

pub fn request_resolution(
    c: &Connection,
    thread: ThreadId,
    id: &str,
) -> rusqlite::Result<Option<RequestResponse>> {
    let found = stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'request_resolved' AND json_extract(data, '$.id') = ?2 ORDER BY seq LIMIT 1",
        (thread.to_string(), id),
    )?;
    Ok(found.into_iter().find_map(|e| {
        if let Event::RequestResolved { response, .. } = e.event {
            Some(response)
        } else {
            None
        }
    }))
}

pub fn open_turn(c: &Connection, thread: ThreadId) -> rusqlite::Result<Option<String>> {
    let Some(Event::TurnStarted { turn, .. }) =
        last_turns_started(c, thread, 1)?.pop().map(|e| e.event)
    else {
        return Ok(None);
    };
    let ended = stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_completed' AND seq > (SELECT MAX(seq) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started') ORDER BY seq",
        (thread.to_string(),),
    )?;
    Ok((!ended
        .iter()
        .any(|e| matches!(&e.event, Event::TurnCompleted { turn: t, .. } if *t == turn)))
    .then_some(turn))
}

pub fn last_outcome(c: &Connection, thread: ThreadId) -> rusqlite::Result<Option<TurnOutcome>> {
    Ok(
        if let Some(Event::TurnCompleted { outcome, .. }) =
            last_of_kind_before(c, thread, "turn_completed", i64::MAX)?.map(|e| e.event)
        {
            Some(outcome)
        } else {
            None
        },
    )
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventHeader {
    pub seq: i64,
    pub kind: String,
    pub turn: Option<String>,
    pub item_id: Option<String>,
    pub parent: Option<String>,
    pub item_type: Option<String>,
    pub name: Option<String>,
    pub request_id: Option<String>,
    pub input_nonempty: bool,
    pub notice_level: Option<String>,
    pub notice_text: Option<String>,
}

fn item_type_name(body: &ItemBody) -> &'static str {
    match body {
        ItemBody::UserMessage { .. } => "user_message",
        ItemBody::AgentMessage { .. } => "agent_message",
        ItemBody::Reasoning { .. } => "reasoning",
        ItemBody::ToolCall { .. } => "tool_call",
        ItemBody::Todos { .. } => "todos",
        ItemBody::TaskResult { .. } => "task_result",
        ItemBody::AgentInfo { .. } => "agent_info",
        ItemBody::Compaction { .. } => "compaction",
        ItemBody::Download { .. } => "download",
        ItemBody::Shown { .. } => "shown",
        ItemBody::App { .. } => "app",
    }
}

fn header_of_stored(e: &StoredEvent) -> EventHeader {
    let mut h = EventHeader {
        seq: e.seq,
        ..Default::default()
    };
    match &e.event {
        Event::Session { .. } => h.kind = "session".into(),
        Event::TurnStarted { turn, input, .. } => {
            h.kind = "turn_started".into();
            h.turn = Some(turn.clone());
            h.input_nonempty = !input.is_empty();
        }
        Event::ItemStarted { turn, item } | Event::ItemCompleted { turn, item } => {
            h.kind = if matches!(&e.event, Event::ItemStarted { .. }) {
                "item_started".into()
            } else {
                "item_completed".into()
            };
            h.turn = Some(turn.clone());
            h.item_id = Some(item.id.clone());
            h.parent = item.parent.clone();
            h.item_type = Some(item_type_name(&item.body).into());
            if let ItemBody::ToolCall { name, .. } = &item.body {
                h.name = Some(name.clone());
            }
        }
        Event::Request { id, turn, request } => {
            h.kind = "request".into();
            h.turn = Some(turn.clone());
            h.request_id = Some(id.clone());
            if let AgentRequest::HubAction { action, .. } = request {
                h.name = Some(action.clone());
            }
        }
        Event::RequestResolved { id, .. } => {
            h.kind = "request_resolved".into();
            h.request_id = Some(id.clone());
        }
        Event::TurnCompleted { turn, .. } => {
            h.kind = "turn_completed".into();
            h.turn = Some(turn.clone());
        }
        Event::SettingsChanged { .. } => h.kind = "settings_changed".into(),
        Event::Checkpoint { turn, .. } => {
            h.kind = "checkpoint".into();
            h.turn = Some(turn.clone());
        }
        Event::Status { .. } => h.kind = "status".into(),
        Event::Compacted { .. } => h.kind = "compacted".into(),
        Event::Notice { .. } => h.kind = "notice".into(),
        Event::Unread { .. } => h.kind = "unread".into(),
    }
    h
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && matches!(b[i], b' ' | b'\n' | b'\r' | b'\t') {
        i += 1;
    }
    i
}

fn parse_json_string(s: &str, i: usize) -> Option<(String, usize)> {
    let b = s.as_bytes();
    if b.get(i) != Some(&b'"') {
        return None;
    }
    let start = i;
    let mut j = i + 1;
    let mut escaped = false;
    while j < b.len() {
        let c = b[j];
        if escaped {
            escaped = false;
            j += 1;
            continue;
        }
        if c == b'\\' {
            escaped = true;
            j += 1;
            continue;
        }
        if c == b'"' {
            let raw = &s[start..=j];
            let text = if raw.contains('\\') {
                serde_json::from_str::<String>(raw).ok()?
            } else {
                raw[1..raw.len() - 1].to_string()
            };
            return Some((text, j + 1));
        }
        j += 1;
    }
    None
}

fn skip_json_value(s: &str, i: usize) -> Option<usize> {
    let b = s.as_bytes();
    let i = skip_ws(b, i);
    match b.get(i)? {
        b'"' => parse_json_string(s, i).map(|(_, n)| n),
        b'{' | b'[' => {
            let mut depth = 0_usize;
            let mut in_str = false;
            let mut escaped = false;
            let mut j = i;
            while j < b.len() {
                let c = b[j];
                if in_str {
                    if escaped {
                        escaped = false;
                    } else if c == b'\\' {
                        escaped = true;
                    } else if c == b'"' {
                        in_str = false;
                    }
                } else {
                    match c {
                        b'"' => in_str = true,
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                return Some(j + 1);
                            }
                        }
                        _ => {}
                    }
                }
                j += 1;
            }
            None
        }
        _ => {
            let mut j = i;
            while j < b.len() && !matches!(b[j], b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t')
            {
                j += 1;
            }
            (j > i).then_some(j)
        }
    }
}

fn parse_item_header(data: &str, at: usize, h: &mut EventHeader) -> Option<()> {
    let b = data.as_bytes();
    let mut i = skip_ws(b, at);
    if b.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    loop {
        i = skip_ws(b, i);
        match b.get(i)? {
            b'}' => {
                return if h.item_type.as_deref() == Some("tool_call") && h.name.is_none() {
                    None
                } else {
                    Some(())
                };
            }
            b',' => {
                i += 1;
                continue;
            }
            b'"' => {}
            _ => return None,
        }
        let (key, mut j) = parse_json_string(data, i)?;
        j = skip_ws(b, j);
        if b.get(j) != Some(&b':') {
            return None;
        }
        j = skip_ws(b, j + 1);
        match key.as_str() {
            "id" => {
                let (v, next) = parse_json_string(data, j)?;
                h.item_id = Some(v);
                i = next;
            }
            "parent" => {
                let (v, next) = parse_json_string(data, j)?;
                h.parent = Some(v);
                i = next;
            }
            "type" => {
                let (v, next) = parse_json_string(data, j)?;
                h.item_type = Some(v.clone());
                i = next;
                if v != "tool_call" {
                    return Some(());
                }
            }
            "name" if h.item_type.as_deref() == Some("tool_call") => {
                let (v, _) = parse_json_string(data, j)?;
                h.name = Some(v);
                return Some(());
            }
            _ => {
                if h.item_type.as_deref() == Some("tool_call") {
                    return None;
                }
                let next = skip_json_value(data, j)?;
                i = next;
            }
        }
    }
}

fn parse_action(data: &str, at: usize) -> Option<Option<String>> {
    let after = |i: usize, sign: u8| {
        let i = skip_ws(data.as_bytes(), i);
        (data.as_bytes().get(i) == Some(&sign)).then(|| skip_ws(data.as_bytes(), i + 1))
    };
    let field = |i: usize, name: &str| {
        let (key, i) = parse_json_string(data, i)?;
        (key == name).then_some(())?;
        parse_json_string(data, after(i, b':')?)
    };
    let (kind, i) = field(after(at, b'{')?, "type")?;
    if kind != "hub_action" {
        return Some(None);
    }
    let (action, _) = field(after(i, b',')?, "action")?;
    Some(Some(action))
}

fn apply_header_field(
    kind: &str,
    key: &str,
    data: &str,
    j: usize,
    h: &mut EventHeader,
) -> Option<Option<usize>> {
    let b = data.as_bytes();
    match key {
        "turn" => {
            let (v, next) = parse_json_string(data, j)?;
            h.turn = Some(v);
            if matches!(kind, "turn_completed" | "checkpoint") {
                return Some(None);
            }
            Some(Some(next))
        }
        "id" => {
            let (v, next) = parse_json_string(data, j)?;
            h.request_id = Some(v);
            if kind == "request_resolved" {
                return Some(None);
            }
            Some(Some(next))
        }
        "input" if kind == "turn_started" => {
            if b.get(j) == Some(&b'[') {
                let k = skip_ws(b, j + 1);
                h.input_nonempty = b.get(k).is_some_and(|c| *c != b']');
            }
            Some(None)
        }
        "item" if matches!(kind, "item_started" | "item_completed") => {
            parse_item_header(data, j, h)?;
            Some(None)
        }
        "request" if kind == "request" => {
            h.name = parse_action(data, j)?;
            (h.turn.is_some() && h.request_id.is_some()).then_some(None)
        }
        "level" if kind == "notice" => {
            let (v, next) = parse_json_string(data, j)?;
            h.notice_level = Some(v);
            Some(h.notice_text.is_none().then_some(next))
        }
        "text" if kind == "notice" => {
            let (v, next) = parse_json_string(data, j)?;
            h.notice_text = Some(v);
            Some(h.notice_level.is_none().then_some(next))
        }
        _ => Some(Some(skip_json_value(data, j)?)),
    }
}

fn parse_header_prefix(seq: i64, kind: &str, data: &str) -> Option<EventHeader> {
    let mut h = EventHeader {
        seq,
        kind: kind.to_string(),
        ..Default::default()
    };
    if !matches!(
        kind,
        "turn_started"
            | "item_started"
            | "item_completed"
            | "request"
            | "request_resolved"
            | "turn_completed"
            | "checkpoint"
            | "notice"
    ) {
        return Some(h);
    }
    let b = data.as_bytes();
    let mut i = skip_ws(b, 0);
    if b.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    loop {
        i = skip_ws(b, i);
        match b.get(i)? {
            b'}' => {
                return match kind {
                    "item_started" | "item_completed" => h.item_type.is_some().then_some(h),
                    "request" => (h.turn.is_some() && h.request_id.is_some()).then_some(h),
                    _ => Some(h),
                };
            }
            b',' => {
                i += 1;
                continue;
            }
            b'"' => {}
            _ => return None,
        }
        let (key, mut j) = parse_json_string(data, i)?;
        j = skip_ws(b, j);
        if b.get(j) != Some(&b':') {
            return None;
        }
        j = skip_ws(b, j + 1);
        match apply_header_field(kind, &key, data, j, &mut h)? {
            Some(next) => i = next,
            None => return Some(h),
        }
    }
}

pub fn event_headers_between(
    c: &Connection,
    thread: ThreadId,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<EventHeader>> {
    let mut st = c.prepare(
        "SELECT seq, kind, substr(data, 1, 2048) FROM events WHERE thread = ?1 AND seq >= ?2 AND seq < ?3 ORDER BY seq",
    )?;
    let rows = st.query_map(params![thread.to_string(), from, to], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    let mut out = Vec::new();
    let tid = thread.to_string();
    for row in rows {
        let (seq, kind, data) = row?;
        let header = match parse_header_prefix(seq, &kind, &data) {
            Some(h) => h,
            None => {
                let full: String = c.query_row(
                    "SELECT data FROM events WHERE thread = ?1 AND seq = ?2",
                    params![&tid, seq],
                    |r| r.get(0),
                )?;
                parse_header_prefix(seq, &kind, &full).ok_or(rusqlite::Error::InvalidQuery)?
            }
        };
        out.push(header);
    }
    Ok(out)
}

fn events_by_seqs(
    c: &Connection,
    thread: ThreadId,
    seqs: &[i64],
) -> rusqlite::Result<Vec<StoredEvent>> {
    if seqs.is_empty() {
        return Ok(vec![]);
    }
    let mut ids = seqs.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let mut out = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(900) {
        let marks = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events WHERE thread = ?1 AND seq IN ({marks}) ORDER BY seq"
        );
        let mut values: Vec<rusqlite::types::Value> =
            vec![rusqlite::types::Value::Text(thread.to_string())];
        values.extend(chunk.iter().copied().map(rusqlite::types::Value::Integer));
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map(rusqlite::params_from_iter(values), |r| {
            let agent = AgentKind::parse(&r.get::<_, String>(3)?);
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                agent,
            ))
        })?;
        for row in rows {
            let (seq, ts, data, agent) = row?;
            out.push(stored_event(seq, ts, data, agent));
        }
    }
    out.sort_by_key(|e| e.seq);
    Ok(out)
}

pub trait EventSource {
    fn events_after(
        &self,
        thread: ThreadId,
        after: i64,
        limit: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>>;
    fn events_between(
        &self,
        thread: ThreadId,
        from: i64,
        to: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>>;
    fn events_at_seqs(&self, thread: ThreadId, seqs: &[i64]) -> rusqlite::Result<Vec<StoredEvent>>;
    fn event_headers_between(
        &self,
        thread: ThreadId,
        from: i64,
        to: i64,
    ) -> rusqlite::Result<Vec<EventHeader>>;
    fn event_at(&self, thread: ThreadId, seq: i64) -> rusqlite::Result<Option<StoredEvent>>;
    fn turn_starts_before(
        &self,
        thread: ThreadId,
        before: i64,
        n: i64,
    ) -> rusqlite::Result<Vec<i64>>;
    fn turns_between(&self, thread: ThreadId, from: i64, before: i64) -> rusqlite::Result<i64>;
    fn turn_start(
        &self,
        thread: ThreadId,
        turn: &str,
        at_most: i64,
    ) -> rusqlite::Result<Option<i64>>;
    fn last_of_kind_before(
        &self,
        thread: ThreadId,
        kind: &str,
        before: i64,
    ) -> rusqlite::Result<Option<StoredEvent>>;
    fn messages_between(
        &self,
        thread: ThreadId,
        after: i64,
        upto: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>>;
    fn thread_last_seq(&self, thread: ThreadId) -> rusqlite::Result<i64>;
}

impl EventSource for Connection {
    fn events_after(
        &self,
        thread: ThreadId,
        after: i64,
        limit: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        events_after(self, thread, after, limit)
    }

    fn events_between(
        &self,
        thread: ThreadId,
        from: i64,
        to: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        events_between(self, thread, from, to)
    }

    fn events_at_seqs(&self, thread: ThreadId, seqs: &[i64]) -> rusqlite::Result<Vec<StoredEvent>> {
        events_by_seqs(self, thread, seqs)
    }

    fn event_headers_between(
        &self,
        thread: ThreadId,
        from: i64,
        to: i64,
    ) -> rusqlite::Result<Vec<EventHeader>> {
        event_headers_between(self, thread, from, to)
    }

    fn event_at(&self, thread: ThreadId, seq: i64) -> rusqlite::Result<Option<StoredEvent>> {
        event_at(self, thread, seq)
    }

    fn turn_starts_before(
        &self,
        thread: ThreadId,
        before: i64,
        n: i64,
    ) -> rusqlite::Result<Vec<i64>> {
        turn_starts_before(self, thread, before, n)
    }

    fn turns_between(&self, thread: ThreadId, from: i64, before: i64) -> rusqlite::Result<i64> {
        turns_between(self, thread, from, before)
    }

    fn turn_start(
        &self,
        thread: ThreadId,
        turn: &str,
        at_most: i64,
    ) -> rusqlite::Result<Option<i64>> {
        turn_start(self, thread, turn, at_most)
    }

    fn last_of_kind_before(
        &self,
        thread: ThreadId,
        kind: &str,
        before: i64,
    ) -> rusqlite::Result<Option<StoredEvent>> {
        last_of_kind_before(self, thread, kind, before)
    }

    fn messages_between(
        &self,
        thread: ThreadId,
        after: i64,
        upto: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        messages_between(self, thread, after, upto)
    }

    fn thread_last_seq(&self, thread: ThreadId) -> rusqlite::Result<i64> {
        self.query_row(
            "SELECT COALESCE((SELECT last_seq FROM threads WHERE id = ?1), 0)",
            [thread.to_string()],
            |r| r.get(0),
        )
    }
}

#[derive(Debug, Clone)]
pub struct MemorySource {
    events: Vec<StoredEvent>,
    last_seq: i64,
}

impl MemorySource {
    pub fn new(mut events: Vec<StoredEvent>, last_seq: i64) -> Self {
        events.sort_by_key(|e| e.seq);
        MemorySource { events, last_seq }
    }
}

fn event_kind(event: &Event) -> String {
    serde_json::to_value(event)
        .ok()
        .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_string))
        .unwrap_or_default()
}

impl EventSource for MemorySource {
    fn events_after(
        &self,
        _thread: ThreadId,
        after: i64,
        limit: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        Ok(self
            .events
            .iter()
            .filter(|e| e.seq > after)
            .take(limit.max(0) as usize)
            .cloned()
            .collect())
    }

    fn events_between(
        &self,
        _thread: ThreadId,
        from: i64,
        to: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        Ok(self
            .events
            .iter()
            .filter(|e| e.seq >= from && e.seq < to)
            .cloned()
            .collect())
    }

    fn events_at_seqs(
        &self,
        _thread: ThreadId,
        seqs: &[i64],
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        let wanted: std::collections::HashSet<i64> = seqs.iter().copied().collect();
        Ok(self
            .events
            .iter()
            .filter(|e| wanted.contains(&e.seq))
            .cloned()
            .collect())
    }

    fn event_headers_between(
        &self,
        _thread: ThreadId,
        from: i64,
        to: i64,
    ) -> rusqlite::Result<Vec<EventHeader>> {
        Ok(self
            .events
            .iter()
            .filter(|e| e.seq >= from && e.seq < to)
            .map(header_of_stored)
            .collect())
    }

    fn event_at(&self, _thread: ThreadId, seq: i64) -> rusqlite::Result<Option<StoredEvent>> {
        Ok(self.events.iter().find(|e| e.seq == seq).cloned())
    }

    fn turn_starts_before(
        &self,
        _thread: ThreadId,
        before: i64,
        n: i64,
    ) -> rusqlite::Result<Vec<i64>> {
        let mut out: Vec<i64> = self
            .events
            .iter()
            .filter(|e| e.seq < before && matches!(e.event, Event::TurnStarted { .. }))
            .map(|e| e.seq)
            .collect();
        out.reverse();
        out.truncate(n.max(0) as usize);
        Ok(out)
    }

    fn turns_between(&self, _thread: ThreadId, from: i64, before: i64) -> rusqlite::Result<i64> {
        Ok(self
            .events
            .iter()
            .filter(|e| {
                e.seq >= from && e.seq < before && matches!(e.event, Event::TurnStarted { .. })
            })
            .count() as i64)
    }

    fn turn_start(
        &self,
        _thread: ThreadId,
        turn: &str,
        at_most: i64,
    ) -> rusqlite::Result<Option<i64>> {
        Ok(self
            .events
            .iter()
            .filter(|e| {
                e.seq <= at_most
                    && matches!(&e.event, Event::TurnStarted { turn: t, .. } if t == turn)
            })
            .map(|e| e.seq)
            .max())
    }

    fn last_of_kind_before(
        &self,
        _thread: ThreadId,
        kind: &str,
        before: i64,
    ) -> rusqlite::Result<Option<StoredEvent>> {
        Ok(self
            .events
            .iter()
            .rev()
            .filter(|e| e.seq < before)
            .find(|e| event_kind(&e.event) == kind)
            .cloned())
    }

    fn messages_between(
        &self,
        _thread: ThreadId,
        after: i64,
        upto: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        Ok(self
            .events
            .iter()
            .filter(|e| {
                if e.seq <= after || e.seq > upto {
                    return false;
                }
                match &e.event {
                    Event::TurnStarted { .. } => true,
                    Event::ItemCompleted { item, .. } => {
                        item.parent.is_none()
                            && matches!(
                                item.body,
                                ItemBody::UserMessage { .. } | ItemBody::AgentMessage { .. }
                            )
                    }
                    Event::Session { .. }
                    | Event::ItemStarted { .. }
                    | Event::Request { .. }
                    | Event::RequestResolved { .. }
                    | Event::TurnCompleted { .. }
                    | Event::SettingsChanged { .. }
                    | Event::Checkpoint { .. }
                    | Event::Status { .. }
                    | Event::Compacted { .. }
                    | Event::Notice { .. }
                    | Event::Unread { .. } => false,
                }
            })
            .cloned()
            .collect())
    }

    fn thread_last_seq(&self, _thread: ThreadId) -> rusqlite::Result<i64> {
        Ok(self.last_seq)
    }
}

fn stored_events(
    c: &Connection,
    sql: &str,
    p: impl rusqlite::Params,
) -> rusqlite::Result<Vec<StoredEvent>> {
    let mut st = c.prepare(sql)?;
    st.query_map(p, |r| {
        let agent = AgentKind::parse(&r.get::<_, String>(3)?);
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            agent,
        ))
    })?
    .map(|row| row.map(|(seq, ts, data, agent)| stored_event(seq, ts, data, agent)))
    .collect()
}

fn stored_event(seq: i64, ts: i64, data: String, agent: Option<AgentKind>) -> StoredEvent {
    let mut event = serde_json::from_str(&data).unwrap_or(Event::Notice {
        level: NoticeLevel::Warning,
        text: "unreadable event".into(),
    });
    event.explain(agent.unwrap_or(AgentKind::Claude));
    StoredEvent { seq, ts, event }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(event: serde_json::Value) -> EventHeader {
        let e: Event = serde_json::from_value(event).unwrap();
        let kind = serde_json::to_value(&e).unwrap()["kind"]
            .as_str()
            .unwrap()
            .to_string();
        let text = serde_json::to_string(&e).unwrap();
        let prefix = &text[..text.len().min(2048)];
        parse_header_prefix(7, &kind, prefix).unwrap()
    }

    #[test]
    fn an_event_prefix_gives_the_fields_planning_needs() {
        let huge = "x".repeat(9000);
        let started = |input: serde_json::Value| {
            parse(json!({ "kind": "turn_started", "turn": "t1", "settings": {}, "input": input }))
        };
        assert!(started(json!([{ "type": "text", "text": huge }])).input_nonempty);
        assert!(!started(json!([])).input_nonempty);

        let tool = parse(json!({
            "kind": "item_completed",
            "turn": "t1",
            "item": {
                "id": "i1",
                "parent": "p1",
                "type": "tool_call",
                "name": "Bash",
                "input": { "command": huge },
                "output": { "text": huge, "is_error": false },
                "status": "completed"
            }
        }));
        assert_eq!(
            [
                &tool.turn,
                &tool.item_id,
                &tool.parent,
                &tool.item_type,
                &tool.name
            ]
            .map(Option::as_deref),
            [
                Some("t1"),
                Some("i1"),
                Some("p1"),
                Some("tool_call"),
                Some("Bash")
            ]
        );

        let secret = parse(json!({
            "kind": "request",
            "id": "r2",
            "turn": "t1",
            "request": { "type": "hub_action", "action": "secret.request", "input": { "why": huge } }
        }));
        assert_eq!(
            [&secret.request_id, &secret.turn, &secret.name].map(Option::as_deref),
            [Some("r2"), Some("t1"), Some("secret.request")]
        );
        let resolved = parse(json!({
            "kind": "request_resolved",
            "id": "r1",
            "response": { "type": "cancelled" }
        }));
        assert_eq!(resolved.request_id.as_deref(), Some("r1"));
    }
}
