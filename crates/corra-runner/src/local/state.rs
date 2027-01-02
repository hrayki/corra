use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use corra_proto::mcp::McpServer;
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, params};

use super::queue;

const AWAY: &str = "since this computer works without Corra's hub, which reaches it";

fn servers_of(project: ProjectId) -> String {
    format!("mcp:{project}")
}

#[derive(Debug, Clone)]
pub struct OwnThread {
    pub status: ThreadStatus,
    pub session_id: Option<String>,
}

#[derive(Clone)]
pub struct Local {
    conn: Arc<Mutex<Connection>>,
}

pub(crate) fn set_meta(c: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

impl Local {
    pub(crate) fn new(conn: Arc<Mutex<Connection>>) -> Local {
        Local { conn }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn meta_get(&self, key: &str) -> Option<String> {
        let conn = self.lock();
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    fn meta_set(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.lock();
        set_meta(&conn, key, value)?;
        Ok(())
    }

    pub(crate) fn note_hub(&self, hub: &crate::copy::hubs::Hub) -> Result<()> {
        hub.note(&self.lock())
    }

    pub fn machine_id(&self) -> MachineId {
        if let Some(raw) = self.meta_get("machine_id")
            && let Ok(id) = raw.parse::<MachineId>()
        {
            return id;
        }
        let id = new_id();
        self.set_machine_id(id);
        id
    }

    pub fn set_machine_id(&self, id: MachineId) {
        if let Err(e) = self.meta_set("machine_id", &id.to_string()) {
            tracing::warn!("couldn't save this computer's id in the copy: {e:#}");
        }
    }

    pub fn project_id(&self) -> ProjectId {
        if let Some(raw) = self.meta_get("project_id")
            && let Ok(id) = raw.parse::<ProjectId>()
        {
            return id;
        }
        let id = new_id();
        if let Err(e) = self.meta_set("project_id", &id.to_string()) {
            tracing::warn!("couldn't save this computer's project id in the copy: {e:#}");
        }
        id
    }

    pub fn shared(&self) -> Option<SharedSession> {
        serde_json::from_str(&self.meta_get("shared")?).ok()
    }

    pub fn keep_shared(&self, shared: &SharedSession) {
        if let Err(e) = self.meta_set("shared", &corra_core::json(shared)) {
            tracing::warn!("couldn't save the shared agent settings in the copy: {e:#}");
        }
    }

    pub fn keep_servers(&self, project: ProjectId, servers: &[McpServer]) {
        let (key, now) = (servers_of(project), corra_core::json(&servers));
        let before = self.meta_get(&key);
        if before.as_deref().unwrap_or("[]") == now {
            return;
        }
        if let Err(e) = self.meta_set(&key, &now) {
            tracing::warn!("couldn't save a project's MCP servers in the copy: {e:#}");
        }
    }

    pub fn servers_away(&self, project: ProjectId) -> Vec<McpServer> {
        let kept = self.meta_get(&servers_of(project));
        let mut servers: Vec<McpServer> = kept
            .and_then(|kept| serde_json::from_str(&kept).ok())
            .unwrap_or_default();
        for s in &mut servers {
            s.unavailable = Some(AWAY.into());
        }
        servers
    }

    pub fn record_folder(&self, path: &str) -> Result<()> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let conn = self.lock();
        conn.execute(
            "INSERT INTO folders (path, last_used) VALUES (?1, ?2)
             ON CONFLICT(path) DO UPDATE SET last_used = MAX(folders.last_used, excluded.last_used)",
            params![trimmed, now_ms()],
        )?;
        Ok(())
    }

    pub fn recent_folders(&self, limit: usize) -> Result<Vec<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT path FROM folders ORDER BY last_used DESC LIMIT ?1")?;
        let rows = stmt
            .query_map([limit as i64], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn own_thread(&self, thread: ThreadId) -> Result<Option<OwnThread>> {
        let conn = self.lock();
        let row: Option<(String, Option<String>)> = conn
            .query_row(
                "SELECT status, session_id FROM own_state WHERE thread = ?1",
                [thread.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.map(|(status, session_id)| OwnThread {
            status: ThreadStatus::parse(&status),
            session_id,
        }))
    }

    pub fn set_status(&self, thread: ThreadId, status: ThreadStatus) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO own_state(thread, status, session_id) VALUES (?1, ?2, NULL)
             ON CONFLICT(thread) DO UPDATE SET status = excluded.status",
            params![thread.to_string(), status.as_str()],
        )?;
        Ok(())
    }

    pub fn set_session(&self, thread: ThreadId, session: &str) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO own_state(thread, status, session_id) VALUES (?1, 'idle', ?2)
             ON CONFLICT(thread) DO UPDATE SET session_id = excluded.session_id",
            params![thread.to_string(), session],
        )?;
        Ok(())
    }

    pub fn mirror(&self, spec: &StartSpec) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO own_state(thread, status, session_id) VALUES (?1, 'starting', ?2)
             ON CONFLICT(thread) DO UPDATE SET
                 status = 'starting',
                 session_id = COALESCE(excluded.session_id, own_state.session_id)",
            params![spec.thread.to_string(), spec.resume_session],
        )?;
        Ok(())
    }

    pub fn append_event(&self, thread: ThreadId, seq: i64, ts: i64, event: &Event) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        queue::append(&tx, thread, seq, ts, event)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn has_message(&self, id: &str) -> Result<bool> {
        Ok(queue::has_message(&self.lock(), id)?)
    }

    pub(crate) fn queue_events_after_batch(
        &self,
        thread: ThreadId,
        after: i64,
        limit: usize,
    ) -> Result<queue::EventsPage> {
        let conn = self.lock();
        queue::events_after_batch(&conn, thread, after, limit)
    }

    pub(crate) fn unsent_batch(
        &self,
        after: &queue::QueueCursor,
        limit: usize,
    ) -> Result<queue::UnsentPage> {
        let conn = self.lock();
        queue::unsent_batch(&conn, after, limit)
    }

    pub fn queue_event(&self, thread: ThreadId, seq: i64) -> Result<Option<(i64, i64, Event)>> {
        let conn = self.lock();
        queue::queue_event(&conn, thread, seq)
    }

    pub fn queue_count_between(&self, thread: ThreadId, after: i64, before: i64) -> Result<i64> {
        let conn = self.lock();
        queue::count_events_between(&conn, thread, after, before)
    }

    pub fn queue_max_seq(&self, thread: ThreadId) -> Result<i64> {
        let conn = self.lock();
        Ok(queue::max_seq(&conn, thread)?)
    }

    pub fn next_seq(&self, thread: ThreadId) -> Result<i64> {
        let conn = self.lock();
        let queued = queue::max_seq(&conn, thread)?;
        let placed = newest_runner_seq(&conn, thread)?.unwrap_or(0);
        Ok(queued.max(placed))
    }

    pub fn unacked_last_seq(&self, thread: ThreadId) -> Result<Option<i64>> {
        let conn = self.lock();
        let base: i64 = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread = ?1",
            [thread.to_string()],
            |r| r.get(0),
        )?;
        let after = newest_runner_seq(&conn, thread)?.unwrap_or(0);
        let count = queue::count_events_after(&conn, thread, after)?;
        Ok((count > 0).then_some(base + count))
    }

    pub fn unsynced_span(&self, thread: ThreadId) -> Result<Option<(i64, i64)>> {
        let conn = self.lock();
        queue::unsent_span(&conn, thread)
    }

    pub fn unsynced_event_count(&self) -> Result<u64> {
        let conn = self.lock();
        queue::unsent_count(&conn)
    }

    pub fn unsynced_thread_ids(&self) -> Result<Vec<(ThreadId, i64)>> {
        let conn = self.lock();
        let mut pending: BTreeMap<ThreadId, i64> =
            queue::unsent_thread_ids(&conn)?.into_iter().collect();
        let seeded: Vec<String> = conn
            .prepare("SELECT thread FROM seeded")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for raw in seeded {
            let Ok(thread) = raw.parse::<ThreadId>() else {
                continue;
            };
            let queued = queue::max_seq(&conn, thread)?;
            let last: i64 = conn
                .query_row(
                    "SELECT COALESCE(last_seq, 0) FROM threads WHERE id = ?1",
                    [raw],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(0);
            pending
                .entry(thread)
                .and_modify(|seq| *seq = (*seq).max(queued).max(last))
                .or_insert(queued.max(last));
        }
        Ok(pending.into_iter().collect())
    }

    pub fn unsent_images(&self) -> Result<HashSet<String>> {
        let conn = self.lock();
        queue::unsent_images(&conn)
    }
}

pub(crate) fn newest_runner_seq(c: &Connection, thread: ThreadId) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT MAX(runner_seq) FROM events WHERE thread = ?1",
        [thread.to_string()],
        |r| r.get(0),
    )
}
