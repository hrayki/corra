use std::collections::HashSet;

use corra_proto::files::{CHUNK, CHUNKS_IN_A_PACK, InPack, SessionFile};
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
    for f in &mut files {
        f.chunks = chunks(c, &thread.to_string(), &f.path)?;
    }
    Ok(files)
}

fn chunks(c: &Connection, thread: &str, path: &str) -> rusqlite::Result<Vec<String>> {
    c.prepare_cached(
        "SELECT COALESCE(sha, blob) FROM session_chunks WHERE thread = ?1 AND path = ?2 ORDER BY idx",
    )?
    .query_map([thread, path], |r| r.get(0))?
    .collect()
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
    Ok(Some(SessionFile {
        path: path.to_string(),
        size: size as u64,
        chunks: chunks(c, &thread.to_string(), path)?,
    }))
}

pub fn save(
    c: &Connection,
    thread: ThreadId,
    agent: Option<AgentKind>,
    files: &[SessionFile],
    now: i64,
) -> rusqlite::Result<()> {
    let thread = thread.to_string();
    let mut saving = Vec::with_capacity(files.len());
    for f in files {
        let had = chunks(c, &thread, &f.path)?;
        let changed = f.chunks.iter().enumerate();
        let changed = changed
            .filter(|(i, sha)| had.get(*i) != Some(sha))
            .map(|(i, sha)| Ok((i as i64, sha, in_a_pack(c, sha)?)))
            .collect::<rusqlite::Result<Vec<_>>>()?;
        saving.push((f, had.len(), changed));
    }
    let mut put = c.prepare_cached(
        "INSERT OR REPLACE INTO session_chunks (thread, path, idx, blob, sha, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for (f, had, changed) in saving {
        c.execute(
            "INSERT INTO session_files (thread, path, size, updated_at, agent)
             VALUES (?1, ?2, ?3, ?4, COALESCE(?5, (SELECT agent FROM threads WHERE id = ?1)))
             ON CONFLICT (thread, path) DO UPDATE SET size = excluded.size, updated_at = excluded.updated_at, agent = excluded.agent",
            params![thread, f.path, f.size as i64, now, agent.map(|a| a.as_str())],
        )?;
        for (i, sha, packed) in changed {
            match packed {
                Some(p) => put.execute(params![thread, f.path, i, p.pack, sha, p.at])?,
                None => put.execute(params![thread, f.path, i, sha, None::<&str>, None::<u32>])?,
            };
        }
        if had > f.chunks.len() {
            c.execute(
                "DELETE FROM session_chunks WHERE thread = ?1 AND path = ?2 AND idx >= ?3",
                params![thread, f.path, f.chunks.len() as i64],
            )?;
        }
    }
    Ok(())
}

fn in_a_pack(c: &Connection, sha: &str) -> rusqlite::Result<Option<InPack>> {
    c.prepare_cached("SELECT blob, at FROM session_chunks WHERE sha = ?1 LIMIT 1")?
        .query_row([sha], place)
        .optional()
}

fn place(r: &rusqlite::Row) -> rusqlite::Result<InPack> {
    Ok(InPack {
        pack: r.get(0)?,
        at: r.get(1)?,
    })
}

pub fn chunk_sizes(c: &Connection, shas: &[String]) -> rusqlite::Result<Vec<Option<u64>>> {
    let mut packed = c.prepare_cached(
        "SELECT MIN(?2, f.size - s.idx * ?2) FROM session_chunks s
         JOIN session_files f ON f.thread = s.thread AND f.path = s.path WHERE s.sha = ?1 LIMIT 1",
    )?;
    let alone = crate::blobs::sizes(c, shas)?;
    shas.iter()
        .zip(alone)
        .map(|(sha, size)| match size {
            Some(size) => Ok(Some(size)),
            None => packed
                .query_row(params![sha, CHUNK as i64], |r| r.get::<_, i64>(0))
                .optional()
                .map(|n| n.map(|n| n as u64)),
        })
        .collect()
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

pub fn where_held(
    c: &Connection,
    thread: ThreadId,
    shas: Vec<String>,
) -> rusqlite::Result<Vec<(String, Option<InPack>)>> {
    let mut alone =
        c.prepare_cached("SELECT 1 FROM session_chunks WHERE blob = ?1 AND thread = ?2")?;
    let mut packed = c.prepare_cached(
        "SELECT blob, at FROM session_chunks WHERE sha = ?1 AND thread = ?2 LIMIT 1",
    )?;
    let thread = thread.to_string();
    let mut held = Vec::with_capacity(shas.len());
    for sha in shas {
        if alone.exists(params![sha, thread])? {
            held.push((sha, None));
        } else if let Some(p) = packed.query_row(params![sha, thread], place).optional()? {
            held.push((sha, Some(p)));
        }
    }
    Ok(held)
}

#[derive(Debug, Clone)]
pub struct Stretch {
    pub thread: String,
    pub path: String,
    pub first: i64,
}

pub fn to_pack(c: &Connection, quiet_since: i64) -> rusqlite::Result<Vec<Stretch>> {
    c.prepare(
        "SELECT s.thread, s.path, s.idx / ?2 AS nth FROM session_chunks s
         JOIN session_files f ON f.thread = s.thread AND f.path = s.path
         WHERE f.updated_at < ?1 OR f.path LIKE '%.jsonl'
         GROUP BY s.thread, s.path, nth
         HAVING COUNT(*) > 1 AND (COUNT(s.sha) < COUNT(*) OR COUNT(DISTINCT s.blob) > 1)
           AND (MAX(f.updated_at) < ?1 OR COUNT(*) = ?2)",
    )?
    .query_map(params![quiet_since, CHUNKS_IN_A_PACK], |r| {
        Ok(Stretch {
            thread: r.get(0)?,
            path: r.get(1)?,
            first: r.get::<_, i64>(2)? * i64::from(CHUNKS_IN_A_PACK),
        })
    })?
    .collect()
}

pub fn stretch(c: &Connection, of: &Stretch) -> rusqlite::Result<Vec<(String, Option<InPack>)>> {
    c.prepare_cached(
        "SELECT blob, at, sha FROM session_chunks
         WHERE thread = ?1 AND path = ?2 AND idx >= ?3 AND idx < ?3 + ?4 ORDER BY idx",
    )?
    .query_map(
        params![of.thread, of.path, of.first, CHUNKS_IN_A_PACK],
        |r| {
            Ok(match r.get(2)? {
                Some(sha) => (sha, Some(place(r)?)),
                None => (r.get(0)?, None),
            })
        },
    )?
    .collect()
}

pub fn pack_stretch(
    c: &Connection,
    of: &Stretch,
    shas: &[String],
    pack: &str,
) -> rusqlite::Result<()> {
    let mut put = c.prepare_cached(
        "INSERT OR REPLACE INTO session_chunks (thread, path, idx, blob, sha, at)
         SELECT thread, path, idx, ?4, ?5, ?6 FROM session_chunks
         WHERE thread = ?1 AND path = ?2 AND idx = ?3 AND COALESCE(sha, blob) = ?5",
    )?;
    for (at, sha) in (0i64..).zip(shas) {
        put.execute(params![of.thread, of.path, of.first + at, pack, sha, at])?;
    }
    Ok(())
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
