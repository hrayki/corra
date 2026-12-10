use corra_proto::ThreadId;
use corra_proto::files::SessionFile;
use rusqlite::{Connection, OptionalExtension, params};

pub fn list(c: &Connection, thread: ThreadId) -> rusqlite::Result<Vec<SessionFile>> {
    let mut files: Vec<SessionFile> = c
        .prepare("SELECT path, size FROM session_files WHERE thread = ?1 ORDER BY path")?
        .query_map([thread.to_string()], |r| {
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
    files: &[SessionFile],
    now: i64,
) -> rusqlite::Result<()> {
    for f in files {
        c.execute(
            "DELETE FROM session_chunks WHERE thread = ?1 AND path = ?2",
            params![thread.to_string(), f.path],
        )?;
        c.execute(
            "INSERT INTO session_files (thread, path, size, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (thread, path) DO UPDATE SET size = excluded.size, updated_at = excluded.updated_at",
            params![thread.to_string(), f.path, f.size as i64, now],
        )?;
        let mut add = c.prepare_cached(
            "INSERT INTO session_chunks (thread, path, idx, blob) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (i, sha) in f.chunks.iter().enumerate() {
            add.execute(params![thread.to_string(), f.path, i as i64, sha])?;
        }
    }
    Ok(())
}

pub fn uses_chunk(c: &Connection, thread: ThreadId, sha256: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM session_chunks WHERE blob = ?1 AND thread = ?2)",
        params![sha256, thread.to_string()],
        |r| r.get(0),
    )
}

pub fn all_waiting(c: &Connection) -> rusqlite::Result<Vec<ThreadId>> {
    c.prepare("SELECT thread FROM moving ORDER BY thread")?
        .query_map([], |r| {
            let id: String = r.get(0)?;
            id.parse().map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })
        })?
        .collect()
}

pub fn waiting_to_move(c: &Connection, thread: ThreadId) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM moving WHERE thread = ?1)",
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

pub fn old_part(
    c: &Connection,
    thread: ThreadId,
    path: &str,
    part: i64,
) -> rusqlite::Result<Vec<u8>> {
    c.query_row(
        "SELECT data FROM thread_files WHERE thread = ?1 AND path = ?2 AND part = ?3",
        params![thread.to_string(), path, part],
        |r| r.get(0),
    )
}

pub fn moved(
    c: &Connection,
    thread: ThreadId,
    file: &SessionFile,
    now: i64,
) -> rusqlite::Result<()> {
    save(c, thread, std::slice::from_ref(file), now)?;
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
