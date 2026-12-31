use std::collections::HashSet;

use corra_proto::Event;
use corra_proto::app::Speaker;
use rusqlite::{Connection, params};

use super::own::Fixed;
use crate::search::index::{Place, said};

const MOST_THREADS: i64 = 300;
const MOST_TYPED: usize = 1500;
const MOST_SAID: usize = 3000;
const MOST_BYTES: usize = 16 << 20;

#[derive(Default)]
pub struct Messages {
    pub typed: Vec<String>,
    pub said: Vec<String>,
}

pub fn read(c: &Connection) -> rusqlite::Result<(Messages, HashSet<Fixed>)> {
    let left = c
        .prepare_cached("SELECT heard, word FROM dictation_left")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let threads: Vec<(i64, String)> = c
        .prepare_cached(
            "SELECT s.n, s.thread FROM search_threads s JOIN threads t ON t.id = s.thread
              WHERE t.hidden_at IS NULL ORDER BY t.updated_at DESC LIMIT ?1",
        )?
        .query_map([MOST_THREADS], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut places = c.prepare_cached(
        "SELECT rowid FROM search_words WHERE rowid >= ?1 AND rowid < ?2 ORDER BY rowid DESC",
    )?;
    let mut data = c.prepare_cached("SELECT data FROM events WHERE thread = ?1 AND seq = ?2")?;
    let mut out = Messages::default();
    let mut bytes = 0;
    for (row, thread) in threads {
        let ids = places
            .query_map(
                params![Place::first_id(row, 0), Place::first_id(row + 1, 0)],
                |r| r.get(0),
            )?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        for place in ids.into_iter().map(Place::of) {
            let full = match place.who {
                Speaker::User => out.typed.len() >= MOST_TYPED,
                Speaker::Agent => out.said.len() >= MOST_SAID,
                Speaker::Thread => true,
            };
            if full {
                continue;
            }
            let mut found = data.query(params![thread, place.seq])?;
            let Some(r) = found.next()? else {
                continue;
            };
            let event = r.get_ref(0)?.as_str()?;
            bytes += event.len();
            match serde_json::from_str::<Event>(event)
                .ok()
                .and_then(|e| said(&e))
            {
                Some((Speaker::Agent, text)) => out.said.push(text),
                Some((_, text)) => out.typed.push(text),
                None => {}
            }
        }
        if bytes > MOST_BYTES || out.typed.len() >= MOST_TYPED && out.said.len() >= MOST_SAID {
            break;
        }
    }
    Ok((out, left))
}

pub fn leave(c: &Connection, back: &[Fixed]) -> rusqlite::Result<()> {
    let mut keep =
        c.prepare_cached("INSERT OR IGNORE INTO dictation_left (heard, word) VALUES (?1, ?2)")?;
    for (heard, word) in back {
        keep.execute(params![heard, word])?;
    }
    Ok(())
}
