use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use corra_proto::app::{FindHit, Found};
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_at: Option<i64>,
}

impl LocalThread {
    pub fn to_thread(&self, project: ProjectId, machine: MachineId) -> Thread {
        Thread {
            id: self.id,
            project,
            title: if self.title.trim().is_empty() {
                "Local thread".into()
            } else {
                self.title.clone()
            },
            agent: self.agent,
            machine: Some(machine),
            session_id: self.session_id.clone(),
            cwd: self.cwd.clone(),
            settings: self.settings.clone(),
            status: self.status,
            last_seq: self.last_seq,
            last_reply_seq: 0,
            seen_seq: 0,
            created_at: self.created_at,
            updated_at: self.updated_at,
            pinned_at: self.pinned_at,
            settled_at: self.settled_at,
            hidden_at: self.hidden_at,
            started_by: None,
            nested: false,
            worktree: None,
        }
    }
}

const SCHEMA: &str = "
CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE threads (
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
    synced_thread INTEGER NOT NULL DEFAULT 0,
    pinned_at INTEGER,
    settled_at INTEGER,
    hidden_at INTEGER
);
CREATE TABLE events (
    thread_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    event TEXT NOT NULL,
    synced INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (thread_id, seq)
);
CREATE INDEX idx_events_unsynced ON events(synced, thread_id, seq);
CREATE TABLE folders (
    path TEXT PRIMARY KEY,
    last_used INTEGER NOT NULL
);
";

type Migration = fn(&Transaction) -> Result<()>;
const MIGRATIONS: &[Migration] = &[upgrade_tool_calls, keep_inline_images];

fn migrate(conn: &mut Connection) -> Result<()> {
    let found: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let newest = MIGRATIONS.len() as i64 + 1;
    if found > newest {
        tracing::warn!(
            "the local store is at version {found}, which a newer runner made; this one knows up to {newest}"
        );
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut at = found;
    if at == 0 {
        let empty: bool = tx.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'threads')",
            [],
            |r| r.get(0),
        )?;
        if empty {
            tx.execute_batch(SCHEMA)?;
        }
        at = 1;
    }
    for (migration, to) in MIGRATIONS.iter().zip(2..) {
        if at < to {
            migration(&tx).with_context(|| format!("moving the local store to version {to}"))?;
            at = to;
        }
    }
    if at != found {
        tx.pragma_update(None, "user_version", at)?;
    }
    tx.commit()?;
    Ok(())
}

fn upgrade_tool_calls(tx: &Transaction) -> Result<()> {
    let rows: Vec<(String, i64, String)> = tx
        .prepare(
            "SELECT thread_id, seq, event FROM events
             WHERE (json_extract(event, '$.kind') IN ('item_started', 'item_completed') AND json_extract(event, '$.item.type') = 'tool_call')
                OR (json_extract(event, '$.kind') = 'request' AND json_extract(event, '$.request.type') = 'tool_approval')",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut update = tx.prepare(
        "UPDATE events SET event = json_set(event, ?3, ?4) WHERE thread_id = ?1 AND seq = ?2",
    )?;
    let mut add_subagent = tx.prepare(
        "UPDATE events SET event = json_set(event, '$.item.subagent', json(?3)) WHERE thread_id = ?1 AND seq = ?2",
    )?;
    for (thread, seq, event) in rows {
        let v: serde_json::Value = serde_json::from_str(&event)
            .with_context(|| format!("reading event {seq} of thread {thread}"))?;
        let (path, name) = match v["item"]["name"].as_str() {
            Some(name) => ("$.item.name", name),
            None => (
                "$.request.tool",
                v["request"]["tool"].as_str().unwrap_or_default(),
            ),
        };
        let to = canonical_tool_name(name);
        if to != name {
            update.execute(params![thread, seq, path, to])?;
        }
        if v["item"]["type"] == "tool_call"
            && v["item"]["subagent"].is_null()
            && let Some(sub) = Subagent::of_agent_call(&to, &v["item"]["input"])
        {
            add_subagent.execute(params![thread, seq, serde_json::to_string(&sub)?])?;
        }
    }
    Ok(())
}

fn keep_inline_images(tx: &Transaction) -> Result<()> {
    let shelf = crate::images::Shelf::here();
    let rows: Vec<(String, i64)> = tx
        .prepare("SELECT thread_id, seq FROM events WHERE event LIKE '%\"type\":\"image\"%'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (thread, seq) in rows {
        let event: String = tx.query_row(
            "SELECT event FROM events WHERE thread_id = ?1 AND seq = ?2",
            params![thread, seq],
            |r| r.get(0),
        )?;
        let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&event) else {
            continue;
        };
        let mut kept = 0;
        for slot in corra_proto::inline::inline_images(&mut v) {
            let Some(found) = corra_proto::inline::read(slot) else {
                continue;
            };
            if !found.readable {
                tracing::warn!(
                    thread,
                    seq,
                    "an old inline image isn't base64, so its blob keeps the text exactly as it was"
                );
            }
            let image = crate::images::keep(&found.bytes, &found.media_type, &shelf)?;
            *slot = serde_json::to_value(InputPart::StoredImage(image))?;
            kept += 1;
        }
        if kept > 0 {
            tx.execute(
                "UPDATE events SET event = ?3 WHERE thread_id = ?1 AND seq = ?2",
                params![thread, seq, v.to_string()],
            )?;
        }
    }
    Ok(())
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
        let mut conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )?;
        migrate(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        migrate(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn meta_get(&self, key: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn meta_set(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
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
            tracing::warn!("couldn't save this computer's id in the local store: {e:#}");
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
            tracing::warn!("couldn't save this computer's project id in the local store: {e:#}");
        }
        id
    }

    pub fn upsert_thread(&self, t: &LocalThread) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let settings = serde_json::to_string(&t.settings)?;
        conn.execute(
            "INSERT INTO threads (id, title, agent, cwd, settings, session_id, status, created_at, updated_at, last_seq, synced_thread, pinned_at, settled_at, hidden_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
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
                t.pinned_at,
                t.settled_at,
                t.hidden_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_thread_meta(
        &self,
        id: ThreadId,
        title: Option<String>,
        pinned: Option<bool>,
        settled: Option<bool>,
        hidden: Option<bool>,
        settings: Option<AgentSettings>,
    ) -> Result<Option<LocalThread>> {
        let Some(mut t) = self.get_thread(id)? else {
            return Ok(None);
        };
        let now = now_ms();
        if let Some(title) = title {
            t.title = title;
        }
        if let Some(p) = pinned {
            t.pinned_at = p.then_some(now);
        }
        if let Some(s) = settled {
            t.settled_at = s.then_some(now);
        }
        if let Some(h) = hidden {
            t.hidden_at = h.then_some(now);
        }
        if let Some(s) = settings {
            t.settings.merge(&s);
        }
        t.updated_at = now;
        let conn = self.conn.lock().unwrap();
        let raw_settings = serde_json::to_string(&t.settings)?;
        conn.execute(
            "UPDATE threads SET title = ?2, settings = ?3, updated_at = ?4, pinned_at = ?5, settled_at = ?6, hidden_at = ?7 WHERE id = ?1",
            params![
                id.to_string(),
                t.title,
                raw_settings,
                t.updated_at,
                t.pinned_at,
                t.settled_at,
                t.hidden_at,
            ],
        )?;
        Ok(Some(t))
    }

    pub fn delete_thread(&self, id: ThreadId) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM events WHERE thread_id = ?1", [id.to_string()])?;
        conn.execute("DELETE FROM threads WHERE id = ?1", [id.to_string()])?;
        Ok(())
    }

    pub fn get_thread(&self, id: ThreadId) -> Result<Option<LocalThread>> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT id, title, agent, cwd, settings, session_id, status, created_at, updated_at, last_seq, synced_thread, pinned_at, settled_at, hidden_at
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
            "SELECT id, title, agent, cwd, settings, session_id, status, created_at, updated_at, last_seq, synced_thread, pinned_at, settled_at, hidden_at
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

    pub fn settle_interrupted(&self) -> Result<Vec<ThreadId>> {
        let stuck: Vec<ThreadId> = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare(
                "SELECT id FROM threads WHERE status IN ('starting', 'running', 'waiting')",
            )?;
            stmt.query_map([], |r| r.get::<_, String>(0))?
                .filter_map(|r| r.ok()?.parse().ok())
                .collect()
        };
        for &thread in &stuck {
            let mut turn = None;
            let mut requests: Vec<String> = vec![];
            for e in self.events_after(thread, 0)? {
                match e.event {
                    Event::TurnStarted { turn: t, .. } => {
                        turn = Some(t);
                        requests.clear();
                    }
                    Event::TurnCompleted { .. } => {
                        turn = None;
                        requests.clear();
                    }
                    Event::Request { id, .. } => requests.push(id),
                    Event::RequestResolved { id, .. } => requests.retain(|r| *r != id),
                    _ => {}
                }
            }
            let mut seq = self.get_thread(thread)?.map_or(0, |t| t.last_seq);
            let now = now_ms();
            let mut closing: Vec<Event> = requests
                .into_iter()
                .map(|id| Event::RequestResolved {
                    id,
                    response: RequestResponse::Cancelled,
                })
                .collect();
            if let Some(turn) = turn {
                closing.push(Event::Notice {
                    level: NoticeLevel::Warning,
                    text: "The machine restarted; the agent stopped mid-turn.".into(),
                });
                closing.push(Event::TurnCompleted {
                    turn,
                    outcome: TurnOutcome::Interrupted,
                    usage: None,
                    error: None,
                    resets_at: None,
                    summary: None,
                    anchor: None,
                });
            }
            for event in closing {
                seq += 1;
                self.append_event(thread, seq, now, &event)?;
            }
            self.update_status(thread, ThreadStatus::Idle)?;
        }
        Ok(stuck)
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

    pub fn event_at(&self, thread: ThreadId, seq: i64) -> Result<Option<StoredEvent>> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(i64, String)> = conn
            .query_row(
                "SELECT ts, event FROM events WHERE thread_id = ?1 AND seq = ?2",
                params![thread.to_string(), seq],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.and_then(|(ts, raw)| {
            serde_json::from_str::<Event>(&raw)
                .ok()
                .map(|event| StoredEvent { seq, ts, event })
        }))
    }

    pub fn events_after(&self, thread: ThreadId, after_seq: i64) -> Result<Vec<StoredEvent>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT seq, ts, event FROM events WHERE thread_id = ?1 AND seq > ?2 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map(params![thread.to_string(), after_seq], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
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

    pub fn events_before(&self, thread: ThreadId, before_seq: i64) -> Result<Vec<StoredEvent>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT seq, ts, event FROM events WHERE thread_id = ?1 AND seq < ?2 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map(params![thread.to_string(), before_seq], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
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

    pub fn find(&self, thread: ThreadId, query: &str) -> Result<Found> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Found::default());
        }
        let events = self.events_after(thread, 0)?;
        let mut hits = vec![];
        let mut capped = false;
        for ev in events {
            let text = match &ev.event {
                Event::TurnStarted { input, .. } => input
                    .iter()
                    .filter_map(|p| match p {
                        InputPart::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
                Event::ItemCompleted { item, .. } => match &item.body {
                    ItemBody::AgentMessage { text } => text.clone(),
                    ItemBody::UserMessage { content } => content
                        .iter()
                        .filter_map(|p| match p {
                            InputPart::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => String::new(),
                },
                Event::Notice { text, .. } => text.clone(),
                _ => String::new(),
            };
            let count = text.to_lowercase().matches(&needle).count() as u32;
            if count > 0 {
                hits.push(FindHit {
                    seq: ev.seq,
                    n: count,
                });
                if hits.len() >= 200 {
                    capped = true;
                    break;
                }
            }
        }
        Ok(Found { hits, capped })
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

    pub fn last_seq(&self, thread: ThreadId) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        let id = thread.to_string();
        let seq = conn.query_row(
            "SELECT MAX(COALESCE((SELECT last_seq FROM threads WHERE id = ?1), 0),
                        COALESCE((SELECT MAX(seq) FROM events WHERE thread_id = ?1), 0))",
            [id],
            |r| r.get(0),
        )?;
        Ok(seq)
    }

    pub fn forget_acked(&self, thread: ThreadId, up_to_seq: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM events WHERE thread_id = ?1 AND seq <= ?2",
            params![thread.to_string(), up_to_seq],
        )?;
        Ok(())
    }

    pub fn unsynced_threads(&self) -> Result<Vec<LocalThread>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, title, agent, cwd, settings, session_id, status, created_at, updated_at, last_seq, synced_thread, pinned_at, settled_at, hidden_at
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
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
            ))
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
                OR EXISTS (SELECT 1 FROM events e WHERE e.thread_id = t.id AND e.synced = 0)
             UNION ALL
             SELECT e.thread_id, MAX(e.seq) FROM events e
             WHERE e.synced = 0 AND NOT EXISTS (SELECT 1 FROM threads t WHERE t.id = e.thread_id)
             GROUP BY e.thread_id",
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
    let pinned_at: Option<i64> = r.get(11)?;
    let settled_at: Option<i64> = r.get(12)?;
    let hidden_at: Option<i64> = r.get(13)?;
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
        pinned_at,
        settled_at,
        hidden_at,
    })
}
