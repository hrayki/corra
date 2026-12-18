use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use corra_proto::*;
use rusqlite::{Connection, TransactionBehavior, params};

pub(crate) const TABLES: &str = "
CREATE TABLE event_queue (
    thread TEXT NOT NULL,
    seq INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    event TEXT NOT NULL,
    acked INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (thread, seq)
);
CREATE INDEX event_queue_by_acked ON event_queue(acked, thread, seq);
";

pub(crate) fn tables(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(TABLES)
}

pub(crate) fn append(
    c: &Connection,
    thread: ThreadId,
    seq: i64,
    ts: i64,
    event: &Event,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO event_queue(thread, seq, ts, event, acked) VALUES (?1, ?2, ?3, ?4, 0)",
        params![thread.to_string(), seq, ts, corra_core::json(event)],
    )?;
    Ok(())
}

pub(crate) fn append_raw(
    c: &Connection,
    thread: ThreadId,
    seq: i64,
    ts: i64,
    event: &str,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO event_queue(thread, seq, ts, event, acked) VALUES (?1, ?2, ?3, ?4, 0)",
        params![thread.to_string(), seq, ts, event],
    )?;
    Ok(())
}

pub(crate) fn mark_acked(c: &Connection, thread: ThreadId, up_to: i64) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE event_queue SET acked = 1 WHERE thread = ?1 AND seq <= ?2 AND acked = 0",
        params![thread.to_string(), up_to],
    )?;
    Ok(())
}

pub(crate) fn forget_up_to(c: &Connection, thread: ThreadId, up_to: i64) -> rusqlite::Result<()> {
    c.execute(
        "DELETE FROM event_queue WHERE thread = ?1 AND seq <= ?2",
        params![thread.to_string(), up_to],
    )?;
    Ok(())
}

pub(crate) fn delete_thread(c: &Connection, thread: ThreadId) -> rusqlite::Result<()> {
    c.execute(
        "DELETE FROM event_queue WHERE thread = ?1",
        [thread.to_string()],
    )?;
    Ok(())
}

pub(crate) fn max_seq(c: &Connection, thread: ThreadId) -> rusqlite::Result<i64> {
    c.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM event_queue WHERE thread = ?1",
        [thread.to_string()],
        |r| r.get(0),
    )
}

pub(crate) fn events_after(
    c: &Connection,
    thread: ThreadId,
    after: i64,
) -> Result<Vec<(i64, i64, Event)>> {
    let mut stmt = c.prepare(
        "SELECT seq, ts, event FROM event_queue WHERE thread = ?1 AND seq > ?2 ORDER BY seq ASC",
    )?;
    let rows = stmt
        .query_map(params![thread.to_string(), after], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = vec![];
    for (seq, ts, raw) in rows {
        if let Ok(event) = serde_json::from_str::<Event>(&raw) {
            out.push((seq, ts, event));
        }
    }
    Ok(out)
}

pub(crate) fn unsent(c: &Connection) -> Result<Vec<(ThreadId, i64, i64, Event)>> {
    let mut stmt = c.prepare(
        "SELECT thread, seq, ts, event FROM event_queue WHERE acked = 0 ORDER BY thread ASC, seq ASC",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = vec![];
    for (thread, seq, ts, raw) in rows {
        if let (Ok(id), Ok(event)) = (
            thread.parse::<ThreadId>(),
            serde_json::from_str::<Event>(&raw),
        ) {
            out.push((id, seq, ts, event));
        }
    }
    Ok(out)
}

pub(crate) fn unsent_span(c: &Connection, thread: ThreadId) -> Result<Option<(i64, i64)>> {
    let (oldest, newest) = c.query_row(
        "SELECT MIN(seq), MAX(seq) FROM event_queue WHERE acked = 0 AND thread = ?1",
        [thread.to_string()],
        |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<i64>>(1)?)),
    )?;
    Ok(oldest.zip(newest))
}

pub(crate) fn unsent_count(c: &Connection) -> Result<u64> {
    let n: i64 = c.query_row(
        "SELECT COUNT(*) FROM event_queue WHERE acked = 0",
        [],
        |r| r.get(0),
    )?;
    Ok(n.max(0) as u64)
}

pub(crate) fn unsent_thread_ids(c: &Connection) -> Result<Vec<(ThreadId, i64)>> {
    let mut stmt = c.prepare(
        "SELECT thread, MAX(seq) FROM event_queue WHERE acked = 0 GROUP BY thread ORDER BY thread ASC",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = vec![];
    for (thread, seq) in rows {
        if let Ok(id) = thread.parse::<ThreadId>() {
            out.push((id, seq));
        }
    }
    Ok(out)
}

pub(crate) fn unsent_images(c: &Connection) -> Result<HashSet<String>> {
    let mut stmt = c.prepare(
        "SELECT event FROM event_queue WHERE acked = 0 AND event LIKE '%\"stored_image\"%'",
    )?;
    let mut rows = stmt.query([])?;
    let mut named = HashSet::new();
    while let Some(row) = rows.next()? {
        let raw: String = row.get(0)?;
        let Ok(event) = serde_json::from_str::<Event>(&raw) else {
            continue;
        };
        for image in event.images() {
            named.extend(image.blobs().into_iter().map(|(sha, _)| sha));
        }
    }
    Ok(named)
}

#[derive(Clone)]
pub(crate) struct EventQueue {
    conn: Arc<Mutex<Connection>>,
}

impl EventQueue {
    pub(crate) fn open(path: &Path) -> Result<EventQueue> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            crate::paths::private_dir(parent)?;
        }
        crate::paths::private_db(path)?;
        let mut conn =
            Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )?;
        migrate(&mut conn)?;
        crate::paths::private_db(path)?;
        Ok(EventQueue {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub(crate) fn in_memory() -> Result<EventQueue> {
        let mut conn = Connection::open_in_memory()?;
        migrate(&mut conn)?;
        Ok(EventQueue {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn append(&self, thread: ThreadId, seq: i64, ts: i64, event: &Event) -> Result<()> {
        let conn = self.lock();
        append(&conn, thread, seq, ts, event)?;
        Ok(())
    }

    pub(crate) fn acked(&self, thread: ThreadId, up_to: i64) -> Result<()> {
        let conn = self.lock();
        forget_up_to(&conn, thread, up_to)?;
        Ok(())
    }

    pub(crate) fn max_seq(&self, thread: ThreadId) -> Result<i64> {
        let conn = self.lock();
        Ok(max_seq(&conn, thread)?)
    }

    pub(crate) fn events_after(
        &self,
        thread: ThreadId,
        after: i64,
    ) -> Result<Vec<(i64, i64, Event)>> {
        let conn = self.lock();
        events_after(&conn, thread, after)
    }

    pub(crate) fn unsent(&self) -> Result<Vec<(ThreadId, i64, i64, Event)>> {
        let conn = self.lock();
        unsent(&conn)
    }

    pub(crate) fn unsent_span(&self, thread: ThreadId) -> Result<Option<(i64, i64)>> {
        let conn = self.lock();
        unsent_span(&conn, thread)
    }

    pub(crate) fn unsent_count(&self) -> Result<u64> {
        let conn = self.lock();
        unsent_count(&conn)
    }

    pub(crate) fn unsent_thread_ids(&self) -> Result<Vec<(ThreadId, i64)>> {
        let conn = self.lock();
        unsent_thread_ids(&conn)
    }

    pub(crate) fn unsent_images(&self) -> Result<HashSet<String>> {
        let conn = self.lock();
        unsent_images(&conn)
    }
}

fn table_exists(c: &Connection, name: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |r| r.get(0),
    )
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let old = table_exists(conn, "events")?;
    let current = table_exists(conn, "event_queue")?;
    if current && !old {
        return Ok(());
    }
    if old {
        super::old::migrate(conn)?;
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if old {
        if !current {
            tables(&tx)?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO event_queue(thread, seq, ts, event, acked)
             SELECT thread_id, seq, ts, event, 0 FROM events WHERE synced = 0",
            [],
        )?;
        tx.execute_batch(
            "DROP TABLE IF EXISTS events;
             DROP TABLE IF EXISTS meta;
             DROP TABLE IF EXISTS threads;
             DROP TABLE IF EXISTS folders;
             DROP INDEX IF EXISTS idx_events_unsynced;",
        )?;
    } else if !current {
        tables(&tx)?;
    }
    tx.pragma_update(None, "user_version", 1)?;
    tx.commit()?;
    Ok(())
}
