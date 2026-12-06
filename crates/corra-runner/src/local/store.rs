use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalThread {
    pub id: ThreadId,
    pub title: String,
    pub agent: AgentKind,
    pub cwd: String,
    pub settings: AgentSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub status: ThreadStatus,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_seq: i64,
    pub synced_thread: bool,
}

#[derive(Clone)]
pub struct LocalStore {
    conn: Arc<Mutex<Connection>>,
}

impl LocalStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS threads (
                 id TEXT PRIMARY KEY,
                 title TEXT NOT NULL,
                 agent TEXT NOT NULL,
                 cwd TEXT NOT NULL,
                 settings TEXT NOT NULL,
                 session_id TEXT,
                 status TEXT NOT NULL,
                 created_at INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL,
                 last_seq INTEGER NOT NULL DEFAULT 0,
                 synced_thread INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS events (
                 thread_id TEXT NOT NULL,
                 seq INTEGER NOT NULL,
                 ts INTEGER NOT NULL,
                 event TEXT NOT NULL,
                 synced INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY (thread_id, seq)
             );
             CREATE INDEX IF NOT EXISTS idx_events_unsynced ON events(synced, thread_id, seq);
             CREATE TABLE IF NOT EXISTS folders (
                 path TEXT PRIMARY KEY,
                 last_used INTEGER NOT NULL
             );",
        )?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn upsert_thread(&self, t: &LocalThread) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let settings = serde_json::to_string(&t.settings)?;
        conn.execute(
            "INSERT INTO threads (id, title, agent, cwd, settings, session_id, status, created_at, updated_at, last_seq, synced_thread)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET
                 title = CASE WHEN threads.title = '' THEN excluded.title ELSE threads.title END,
                 cwd = excluded.cwd,
                 settings = excluded.settings,
                 session_id = COALESCE(excluded.session_id, threads.session_id),
                 status = excluded.status,
                 updated_at = MAX(threads.updated_at, excluded.updated_at),
                 last_seq = MAX(threads.last_seq, excluded.last_seq),
                 synced_thread = MAX(threads.synced_thread, excluded.synced_thread)",
            params![
                t.id.to_string(),
                t.title,
                t.agent.as_str(),
                t.cwd,
                settings,
                t.session_id,
                t.status.as_str(),
                t.created_at,
                t.updated_at,
                t.last_seq,
                if t.synced_thread { 1 } else { 0 },
            ],
        )?;
        Ok(())
    }

    pub fn get_thread(&self, id: ThreadId) -> Result<Option<LocalThread>> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT id, title, agent, cwd, settings, session_id, status, created_at, updated_at, last_seq, synced_thread
                 FROM threads WHERE id = ?1",
                [id.to_string()],
                row_to_thread,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_threads(&self) -> Result<Vec<LocalThread>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, title, agent, cwd, settings, session_id, status, created_at, updated_at, last_seq, synced_thread
             FROM threads ORDER BY updated_at DESC, created_at DESC",
        )?;
        let rows = stmt
            .query_map([], row_to_thread)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn update_status(&self, id: ThreadId, status: ThreadStatus) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE threads SET status = ?2, updated_at = MAX(updated_at, ?3) WHERE id = ?1",
            params![id.to_string(), status.as_str(), now_ms()],
        )?;
        Ok(())
    }

    pub fn update_session(&self, id: ThreadId, session_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE threads SET session_id = ?2, updated_at = MAX(updated_at, ?3) WHERE id = ?1",
            params![id.to_string(), session_id, now_ms()],
        )?;
        Ok(())
    }

    pub fn append_event(&self, thread: ThreadId, seq: i64, ts: i64, event: &Event) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let raw = serde_json::to_string(event)?;
        conn.execute(
            "INSERT OR IGNORE INTO events (thread_id, seq, ts, event, synced) VALUES (?1, ?2, ?3, ?4, 0)",
            params![thread.to_string(), seq, ts, raw],
        )?;
        conn.execute(
            "UPDATE threads SET last_seq = MAX(last_seq, ?2), updated_at = MAX(updated_at, ?3) WHERE id = ?1",
            params![thread.to_string(), seq, ts],
        )?;
        Ok(())
    }

    pub fn events_after(&self, thread: ThreadId, after_seq: i64) -> Result<Vec<StoredEvent>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT seq, ts, event FROM events WHERE thread_id = ?1 AND seq > ?2 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map(params![thread.to_string(), after_seq], |r| {
            let seq: i64 = r.get(0)?;
            let ts: i64 = r.get(1)?;
            let raw: String = r.get(2)?;
            Ok((seq, ts, raw))
        })?;
        let mut out = vec![];
        for row in rows {
            let (seq, ts, raw) = row?;
            if let Ok(event) = serde_json::from_str::<Event>(&raw) {
                out.push(StoredEvent { seq, ts, event });
            }
        }
        Ok(out)
    }

    pub fn mark_thread_synced(&self, thread: ThreadId) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE threads SET synced_thread = 1 WHERE id = ?1",
            [thread.to_string()],
        )?;
        Ok(())
    }

    pub fn mark_acked(&self, thread: ThreadId, up_to_seq: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE events SET synced = 1 WHERE thread_id = ?1 AND seq <= ?2",
            params![thread.to_string(), up_to_seq],
        )?;
        conn.execute(
            "UPDATE threads SET synced_thread = 1 WHERE id = ?1",
            [thread.to_string()],
        )?;
        Ok(())
    }

    pub fn unsynced_threads(&self) -> Result<Vec<LocalThread>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, title, agent, cwd, settings, session_id, status, created_at, updated_at, last_seq, synced_thread
             FROM threads WHERE synced_thread = 0 ORDER BY created_at ASC",
        )?;
        let rows = stmt
            .query_map([], row_to_thread)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn unsynced_events(&self) -> Result<Vec<(ThreadId, i64, i64, Event)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT thread_id, seq, ts, event FROM events WHERE synced = 0 ORDER BY thread_id ASC, seq ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let tid: String = r.get(0)?;
            let seq: i64 = r.get(1)?;
            let ts: i64 = r.get(2)?;
            let raw: String = r.get(3)?;
            Ok((tid, seq, ts, raw))
        })?;
        let mut out = vec![];
        for row in rows {
            let (tid, seq, ts, raw) = row?;
            if let (Ok(id), Ok(event)) =
                (tid.parse::<ThreadId>(), serde_json::from_str::<Event>(&raw))
            {
                out.push((id, seq, ts, event));
            }
        }
        Ok(out)
    }

    pub fn unsynced_event_count(&self) -> Result<u64> {
        let conn = self.conn.lock().unwrap();
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM events WHERE synced = 0", [], |r| {
            r.get(0)
        })?;
        Ok(n.max(0) as u64)
    }

    pub fn unsynced_thread_ids(&self) -> Result<Vec<(ThreadId, i64)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT t.id, t.last_seq FROM threads t
             WHERE t.synced_thread = 0
                OR EXISTS (SELECT 1 FROM events e WHERE e.thread_id = t.id AND e.synced = 0)",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        let mut out = vec![];
        for row in rows {
            let (tid, last_seq) = row?;
            if let Ok(id) = tid.parse::<ThreadId>() {
                out.push((id, last_seq));
            }
        }
        Ok(out)
    }

    pub fn record_folder(&self, path: &str) -> Result<()> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO folders (path, last_used) VALUES (?1, ?2)
             ON CONFLICT(path) DO UPDATE SET last_used = MAX(folders.last_used, excluded.last_used)",
            params![trimmed, now_ms()],
        )?;
        Ok(())
    }

    pub fn recent_folders(&self, limit: usize) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT path FROM folders ORDER BY last_used DESC LIMIT ?1")?;
        let rows = stmt
            .query_map([limit as i64], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

fn row_to_thread(r: &rusqlite::Row) -> rusqlite::Result<LocalThread> {
    let id_str: String = r.get(0)?;
    let title: String = r.get(1)?;
    let agent_str: String = r.get(2)?;
    let cwd: String = r.get(3)?;
    let settings_str: String = r.get(4)?;
    let session_id: Option<String> = r.get(5)?;
    let status_str: String = r.get(6)?;
    let created_at: i64 = r.get(7)?;
    let updated_at: i64 = r.get(8)?;
    let last_seq: i64 = r.get(9)?;
    let synced_int: i64 = r.get(10)?;
    Ok(LocalThread {
        id: id_str.parse().unwrap_or_else(|_| new_id()),
        title,
        agent: AgentKind::parse(&agent_str).unwrap_or(AgentKind::Claude),
        cwd,
        settings: serde_json::from_str(&settings_str).unwrap_or_default(),
        session_id,
        status: ThreadStatus::parse(&status_str),
        created_at,
        updated_at,
        last_seq,
        synced_thread: synced_int != 0,
    })
}
