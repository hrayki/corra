use std::collections::HashSet;

use corra_proto::files::{CHUNK, SessionFile};
use corra_proto::{AgentKind, MachineId, ThreadId};
use rusqlite::{Connection, OptionalExtension, params};

pub fn list(
    c: &Connection,
    thread: ThreadId,
    agent: Option<AgentKind>,
) -> rusqlite::Result<Vec<SessionFile>> {
    let mut files: Vec<SessionFile> = c
        .prepare(
            "SELECT path, size FROM session_files WHERE thread = ?1
               AND (agent IS NULL OR agent = COALESCE(?2, (SELECT agent FROM threads WHERE id = ?1)))
             ORDER BY path",
        )?
        .query_map(params![thread.to_string(), agent.map(|a| a.as_str())], |r| {
            Ok(SessionFile {
                path: r.get(0)?,
                size: r.get::<_, i64>(1)? as u64,
                chunks: vec![],
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut chunks =
        c.prepare("SELECT blob FROM session_chunks WHERE thread = ?1 AND path = ?2 ORDER BY idx")?;
    for f in &mut files {
        f.chunks = chunks
            .query_map(params![thread.to_string(), f.path], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
    }
    Ok(files)
}

pub fn one(c: &Connection, thread: ThreadId, path: &str) -> rusqlite::Result<Option<SessionFile>> {
    let Some(size) = c
        .query_row(
            "SELECT size FROM session_files WHERE thread = ?1 AND path = ?2",
            params![thread.to_string(), path],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let chunks = c
        .prepare("SELECT blob FROM session_chunks WHERE thread = ?1 AND path = ?2 ORDER BY idx")?
        .query_map(params![thread.to_string(), path], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(SessionFile {
        path: path.to_string(),
        size: size as u64,
        chunks,
    }))
}

pub fn save(
    c: &Connection,
    thread: ThreadId,
    agent: Option<AgentKind>,
    files: &[SessionFile],
    now: i64,
) -> rusqlite::Result<()> {
    let mut had = c.prepare_cached(
        "SELECT blob FROM session_chunks WHERE thread = ?1 AND path = ?2 ORDER BY idx",
    )?;
    let mut put = c.prepare_cached(
        "INSERT OR REPLACE INTO session_chunks (thread, path, idx, blob) VALUES (?1, ?2, ?3, ?4)",
    )?;
    let thread = thread.to_string();
    for f in files {
        c.execute(
            "INSERT INTO session_files (thread, path, size, updated_at, agent)
             VALUES (?1, ?2, ?3, ?4, COALESCE(?5, (SELECT agent FROM threads WHERE id = ?1)))
             ON CONFLICT (thread, path) DO UPDATE SET size = excluded.size, updated_at = excluded.updated_at, agent = excluded.agent",
            params![thread, f.path, f.size as i64, now, agent.map(|a| a.as_str())],
        )?;
        let had: Vec<String> = had
            .query_map(params![thread, f.path], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for (i, sha) in f.chunks.iter().enumerate() {
            if had.get(i) != Some(sha) {
                put.execute(params![thread, f.path, i as i64, sha])?;
            }
        }
        if had.len() > f.chunks.len() {
            c.execute(
                "DELETE FROM session_chunks WHERE thread = ?1 AND path = ?2 AND idx >= ?3",
                params![thread, f.path, f.chunks.len() as i64],
            )?;
        }
    }
    Ok(())
}

const SAVED_SINCE_ITS_TURN: &str = "(SELECT MAX(updated_at) FROM session_files WHERE thread = t.id)
             > (SELECT ts FROM events INDEXED BY events_by_kind WHERE thread = t.id AND kind = 'turn_completed' ORDER BY seq DESC LIMIT 1)
           AND (SELECT MAX(updated_at) FROM session_files WHERE thread = t.id)
             > (SELECT ts FROM events INDEXED BY events_by_kind WHERE thread = t.id AND kind = 'turn_started' ORDER BY seq DESC LIMIT 1)";

pub fn saved_since_their_turn(
    c: &Connection,
    machine: MachineId,
) -> rusqlite::Result<HashSet<ThreadId>> {
    c.prepare(&format!(
        "SELECT t.id FROM threads t WHERE t.machine = ?1 AND {SAVED_SINCE_ITS_TURN}"
    ))?
    .query_map([machine.to_string()], thread_id)?
    .collect()
}

pub fn saved_since_its_turn(c: &Connection, thread: ThreadId) -> rusqlite::Result<bool> {
    c.prepare(&format!(
        "SELECT 1 FROM threads t WHERE t.id = ?1 AND {SAVED_SINCE_ITS_TURN}"
    ))?
    .exists([thread.to_string()])
}

fn thread_id(r: &rusqlite::Row) -> rusqlite::Result<ThreadId> {
    let id: String = r.get(0)?;
    id.parse().map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

pub fn used_chunks(
    c: &Connection,
    thread: ThreadId,
    chunks: Vec<String>,
) -> rusqlite::Result<Vec<String>> {
    let mut find =
        c.prepare_cached("SELECT 1 FROM session_chunks WHERE blob = ?1 AND thread = ?2")?;
    let thread = thread.to_string();
    let mut used = Vec::with_capacity(chunks.len());
    for sha in chunks {
        if find.exists(params![sha, thread])? {
            used.push(sha);
        }
    }
    Ok(used)
}

pub fn all_waiting(c: &Connection) -> rusqlite::Result<Vec<ThreadId>> {
    c.prepare("SELECT thread FROM moving ORDER BY thread")?
        .query_map([], thread_id)?
        .collect()
}

pub fn waiting_to_move(c: &Connection, thread: ThreadId) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM moving WHERE thread = ?1)",
        [thread.to_string()],
        |r| r.get(0),
    )
}

pub fn files_waiting(c: &Connection, thread: ThreadId) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM thread_files WHERE thread = ?1)",
        [thread.to_string()],
        |r| r.get(0),
    )
}

pub fn old_paths(c: &Connection, thread: ThreadId) -> rusqlite::Result<Vec<String>> {
    c.prepare("SELECT DISTINCT path FROM thread_files WHERE thread = ?1 ORDER BY path")?
        .query_map([thread.to_string()], |r| r.get(0))?
        .collect()
}

pub fn old_parts(c: &Connection, thread: ThreadId, path: &str) -> rusqlite::Result<Vec<i64>> {
    c.prepare("SELECT part FROM thread_files WHERE thread = ?1 AND path = ?2 ORDER BY part")?
        .query_map(params![thread.to_string(), path], |r| r.get(0))?
        .collect()
}

pub fn old_part_chunks(
    c: &Connection,
    thread: ThreadId,
    path: &str,
    part: i64,
    mut carry: Vec<u8>,
    mut send: impl FnMut(Vec<u8>) -> bool,
) -> rusqlite::Result<Vec<u8>> {
    let chunk = CHUNK as usize;
    c.query_row(
        "SELECT data FROM thread_files WHERE thread = ?1 AND path = ?2 AND part = ?3",
        params![thread.to_string(), path, part],
        |r| {
            let mut rest = r.get_ref(0)?.as_blob()?;
            let take = (chunk - carry.len() % chunk).min(rest.len());
            carry.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if carry.len() < chunk {
                return Ok(carry);
            }
            if !send(carry) {
                return Ok(vec![]);
            }
            let mut pieces = rest.chunks_exact(chunk);
            for piece in pieces.by_ref() {
                if !send(piece.to_vec()) {
                    return Ok(vec![]);
                }
            }
            Ok(pieces.remainder().to_vec())
        },
    )
}

pub fn moved(
    c: &Connection,
    thread: ThreadId,
    file: &SessionFile,
    now: i64,
) -> rusqlite::Result<()> {
    save(c, thread, None, std::slice::from_ref(file), now)?;
    c.execute(
        "DELETE FROM thread_files WHERE thread = ?1 AND path = ?2",
        params![thread.to_string(), file.path],
    )?;
    Ok(())
}

pub fn done_moving(c: &Connection, thread: ThreadId) -> rusqlite::Result<()> {
    c.execute("DELETE FROM moving WHERE thread = ?1", [thread.to_string()])?;
    Ok(())
}

pub fn image_events(
    c: &Connection,
    thread: ThreadId,
    after: i64,
    most_bytes: u64,
) -> rusqlite::Result<Vec<(i64, String)>> {
    let mut q = c.prepare_cached(
        "SELECT seq, data FROM events WHERE thread = ?1 AND seq > ?2 AND data LIKE '%\"type\":\"image\"%' ORDER BY seq",
    )?;
    let mut rows = q.query(params![thread.to_string(), after])?;
    let (mut found, mut bytes) = (vec![], 0);
    while bytes < most_bytes
        && let Some(row) = rows.next()?
    {
        let data: String = row.get(1)?;
        bytes += data.len() as u64;
        found.push((row.get(0)?, data));
    }
    Ok(found)
}
