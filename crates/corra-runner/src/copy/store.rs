use std::borrow::Borrow;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use corra_core::clock::{Clock, Hlc};
use corra_core::threads::{Applied, ThreadChange};
use corra_proto::app::{AppCall, LastReply};
use corra_proto::runner::{CopiedEvent, CopyChange, CopyItem, RunnerMsg};
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::local::state::{self, Local};
use crate::local::{old, queue};

#[derive(Debug, Clone, PartialEq)]
pub struct Pending {
    pub id: String,
    pub at: String,
    pub change: CopyChange,
    pub made: i64,
}

impl Pending {
    pub fn message(&self) -> RunnerMsg {
        RunnerMsg::Change {
            id: self.id.clone(),
            at: self.at.clone(),
            change: self.change.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tail {
    pub seq: i64,
    pub ts: Option<i64>,
}

#[derive(Debug, Default)]
pub struct Pulled {
    pub seeded: Vec<ThreadId>,
    pub removed: Vec<ThreadId>,
    pub gone: Vec<ThreadId>,
    pub updated: Vec<ThreadId>,
    pub rewound: Vec<ThreadId>,
}

#[derive(Debug, Clone)]
pub struct QueuedSend {
    pub id: String,
    pub thread: ThreadId,
    pub call: AppCall,
    pub made: i64,
}

type Forwarder = Arc<dyn Fn(RunnerMsg) + Send + Sync>;

#[derive(Clone)]
pub struct Copy {
    conn: Arc<Mutex<Connection>>,
    clock: Arc<Mutex<Clock>>,
    forwarder: Arc<Mutex<Option<Forwarder>>>,
}

fn event_kind(event: &Event) -> String {
    serde_json::to_value(event)
        .ok()
        .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_string))
        .unwrap_or_default()
}

fn insert_event(
    tx: &Transaction,
    thread: ThreadId,
    seq: i64,
    ts: i64,
    event: &Event,
    runner_seq: Option<i64>,
) -> rusqlite::Result<()> {
    let id = thread.to_string();
    let kind = event_kind(event);
    let data = corra_core::json(event);
    let existing: Option<(String, Option<i64>)> = tx
        .query_row(
            "SELECT data, runner_seq FROM events WHERE thread = ?1 AND seq = ?2",
            params![id, seq],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if existing.as_ref() == Some(&(data.clone(), runner_seq)) {
        return Ok(());
    }
    if existing.is_some() {
        tx.execute(
            "DELETE FROM event_blobs WHERE thread = ?1 AND seq = ?2",
            params![id, seq],
        )?;
    }
    tx.execute(
        "INSERT INTO events(thread, seq, ts, kind, packed, runner_seq) VALUES (?1, ?2, ?3, ?4, pack(?5), ?6)
         ON CONFLICT(thread, seq) DO UPDATE SET
           ts = excluded.ts,
           kind = excluded.kind,
           packed = excluded.packed,
           runner_seq = excluded.runner_seq",
        params![id, seq, ts, kind, data, runner_seq],
    )?;
    Ok(())
}

fn delete_events_past(tx: &Transaction, thread: ThreadId, seq: i64) -> rusqlite::Result<()> {
    let id = thread.to_string();
    tx.execute(
        "DELETE FROM event_blobs WHERE thread = ?1 AND seq > ?2",
        params![id, seq],
    )?;
    tx.execute(
        "DELETE FROM events WHERE thread = ?1 AND seq > ?2",
        params![id, seq],
    )?;
    tx.execute(
        "DELETE FROM copy_start WHERE thread = ?1 AND start > ?2",
        params![id, seq],
    )?;
    Ok(())
}

fn write_thread(
    tx: &Transaction,
    t: &Thread,
    clocks: &BTreeMap<String, String>,
    resume_at: Option<&str>,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO threads(id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, created_at, updated_at, pinned_at, settled_at, hidden_at, started_by, last_reply_seq, seen_seq, nested, worktree, branch, clocks, resume_at, started_in, rules)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)
         ON CONFLICT(id) DO UPDATE SET
           project = excluded.project,
           title = excluded.title,
           agent = excluded.agent,
           machine = excluded.machine,
           session_id = excluded.session_id,
           cwd = excluded.cwd,
           settings = excluded.settings,
           status = excluded.status,
           last_seq = excluded.last_seq,
           created_at = excluded.created_at,
           updated_at = excluded.updated_at,
           pinned_at = excluded.pinned_at,
           settled_at = excluded.settled_at,
           hidden_at = excluded.hidden_at,
           started_by = excluded.started_by,
           last_reply_seq = excluded.last_reply_seq,
           seen_seq = excluded.seen_seq,
           nested = excluded.nested,
           worktree = excluded.worktree,
           branch = excluded.branch,
           clocks = excluded.clocks,
           resume_at = excluded.resume_at,
           started_in = excluded.started_in,
           rules = excluded.rules",
        params![
            t.id.to_string(),
            t.project.to_string(),
            t.title,
            t.agent.as_str(),
            t.machine.map(|m| m.to_string()),
            t.session_id,
            t.cwd,
            corra_core::json(&t.settings),
            t.status.as_str(),
            t.last_seq,
            t.created_at,
            t.updated_at,
            t.pinned_at,
            t.settled_at,
            t.hidden_at,
            t.started_by.map(|s| s.to_string()),
            t.last_reply_seq,
            t.seen_seq,
            t.nested,
            t.worktree.as_ref().map(|w| w.path.clone()),
            t.worktree.as_ref().map(|w| w.branch.clone()),
            corra_core::json(clocks),
            resume_at,
            t.started_in,
            t.rules,
        ],
    )?;
    Ok(())
}

fn delete_events(tx: &Transaction, thread: ThreadId) -> rusqlite::Result<()> {
    let id = thread.to_string();
    tx.execute("DELETE FROM event_blobs WHERE thread = ?1", [&id])?;
    tx.execute("DELETE FROM events WHERE thread = ?1", [&id])?;
    Ok(())
}

fn delete_copy_rows(tx: &Transaction, thread: ThreadId) -> rusqlite::Result<()> {
    let id = thread.to_string();
    delete_events(tx, thread)?;
    tx.execute("DELETE FROM waits WHERE thread = ?1 OR waiter = ?1", [&id])?;
    tx.execute("DELETE FROM copy_start WHERE thread = ?1", [&id])?;
    tx.execute("DELETE FROM seeded WHERE thread = ?1", [&id])?;
    tx.execute("DELETE FROM threads WHERE id = ?1", [&id])?;
    Ok(())
}

fn delete_thread_rows(tx: &Transaction, thread: ThreadId) -> rusqlite::Result<()> {
    delete_copy_rows(tx, thread)?;
    queue::delete_thread(tx, thread)?;
    tx.execute(
        "DELETE FROM own_state WHERE thread = ?1",
        [thread.to_string()],
    )?;
    Ok(())
}

fn prune_covered(c: &rusqlite::Connection, thread: ThreadId) -> rusqlite::Result<()> {
    c.execute(
        "DELETE FROM event_queue
         WHERE thread = ?1 AND acked = 1
           AND EXISTS (
               SELECT 1 FROM events e
               WHERE e.thread = event_queue.thread AND e.runner_seq = event_queue.seq
           )",
        [thread.to_string()],
    )?;
    Ok(())
}

fn upsert_record(tx: &Transaction, table: &str, id: String, data: &str) -> rusqlite::Result<()> {
    tx.execute(
        &format!(
            "INSERT INTO {table}(id, data) VALUES (?1, ?2) ON CONFLICT(id) DO UPDATE SET data = excluded.data"
        ),
        params![id, data],
    )?;
    Ok(())
}

fn seeded_thread(tx: &Transaction, thread: ThreadId) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM seeded WHERE thread = ?1)",
        [thread.to_string()],
        |r| r.get(0),
    )
}

fn thread_in_copy(tx: &Transaction, thread: ThreadId) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM threads WHERE id = ?1)",
        [thread.to_string()],
        |r| r.get(0),
    )
}

fn apply_pulled_thread(
    tx: &Transaction,
    thread: &Thread,
    clocks: &BTreeMap<String, String>,
    resume_at: Option<&str>,
    last_ts: Option<i64>,
    out: &mut Pulled,
) -> rusqlite::Result<Option<Hlc>> {
    if seeded_thread(tx, thread.id)? {
        delete_events(tx, thread.id)?;
        tx.execute(
            "DELETE FROM seeded WHERE thread = ?1",
            [thread.id.to_string()],
        )?;
        tx.execute(
            "DELETE FROM copy_start WHERE thread = ?1",
            [thread.id.to_string()],
        )?;
        out.seeded.push(thread.id);
    }
    let existing = corra_core::threads::thread(tx, thread.id)?;
    let replaced = corra_core::events::event_ts(tx, thread.id, thread.last_seq)?
        .is_some_and(|ts| last_ts.is_some_and(|last| last != ts));
    if let Some(existing) = &existing
        && (thread.last_seq < existing.last_seq || replaced)
    {
        out.rewound.push(thread.id);
    }
    if thread.session_id.is_none()
        && existing.as_ref().is_some_and(|existing| {
            existing.session_id.is_some() || thread.last_seq < existing.last_seq
        })
    {
        tx.execute(
            "UPDATE own_state SET session_id = NULL WHERE thread = ?1",
            [thread.id.to_string()],
        )?;
    }
    delete_events_past(tx, thread.id, thread.last_seq)?;
    write_thread(tx, thread, clocks, resume_at)?;
    out.updated.push(thread.id);
    Ok(clocks.values().filter_map(|s| s.parse::<Hlc>().ok()).max())
}

fn parse_pending(row: &rusqlite::Row) -> rusqlite::Result<Pending> {
    let change: String = row.get(2)?;
    let change = serde_json::from_str(&change).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(Pending {
        id: row.get(0)?,
        at: row.get(1)?,
        change,
        made: row.get(3)?,
    })
}

impl Copy {
    pub fn open(path: &Path) -> Result<Copy> {
        Ok(Self::open_shared(path)?.0)
    }

    pub(crate) fn open_shared(path: &Path) -> Result<(Copy, Local)> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            corra_host::private::dir(parent)?;
        }
        corra_host::private::database(path)?;
        let mut conn = corra_core::packed::open(path)
            .with_context(|| format!("opening {}", path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = OFF;",
        )?;
        super::schema::migrate(&mut conn)?;
        corra_host::private::database(path)?;
        let conn = Arc::new(Mutex::new(conn));
        let local = Local::new(Arc::clone(&conn));
        let copy = Copy {
            conn,
            clock: Arc::new(Mutex::new(Clock::new("local"))),
            forwarder: Arc::new(Mutex::new(None)),
        };
        let old_path = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join("local.db");
        if old_path.exists() {
            corra_host::private::file(&old_path)?;
            copy.import_old_local(&old_path)?;
        }
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            for suffix in ["local.db.old", "local.db.old-wal", "local.db.old-shm"] {
                corra_host::private::file(&parent.join(suffix))?;
            }
        }
        let machine = local.machine_id();
        let saved = copy.saved_max_clock()?;
        {
            let mut clock = copy.clock.lock().unwrap_or_else(|e| e.into_inner());
            let next = Clock::new(machine.to_string());
            if let Some(max) = saved {
                next.admit(&max, now_ms(), i64::MAX);
            }
            *clock = next;
        }
        Ok((copy, local))
    }

    pub fn in_memory() -> Result<Copy> {
        let mut conn = corra_core::packed::open(":memory:")?;
        super::schema::migrate(&mut conn)?;
        Ok(Copy {
            conn: Arc::new(Mutex::new(conn)),
            clock: Arc::new(Mutex::new(Clock::new("local"))),
            forwarder: Arc::new(Mutex::new(None)),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn import_synced_thread(
        &self,
        tx: &Transaction,
        t: &old::OldThread,
        current: Option<&Thread>,
        machine: MachineId,
        project: ProjectId,
        untouched: bool,
    ) -> Result<()> {
        if current.is_none() && !untouched {
            return Ok(());
        }
        let now = now_ms();
        let at = Clock::new(machine.to_string()).now(t.updated_at.min(now));
        let title = (!t.title.trim().is_empty()).then(|| t.title.clone());
        let pinned = t.pinned_at.is_some();
        let settled = t.settled_at.is_some();
        let hidden = t.hidden_at.is_some();
        if let Some(current) = current {
            let change = ThreadChange {
                title: title.filter(|value| value != &current.title),
                pinned: (pinned && current.pinned_at.is_none()).then_some(true),
                settled: (settled && current.settled_at.is_none()).then_some(true),
                hidden: (hidden && current.hidden_at.is_none()).then_some(true),
                settings: (t.settings != current.settings).then(|| t.settings.clone()),
            };
            if change.title.is_none()
                && change.pinned.is_none()
                && change.settled.is_none()
                && change.hidden.is_none()
                && change.settings.is_none()
            {
                return Ok(());
            }
            let applied = corra_core::threads::apply_change(tx, t.id, &change, &at, now)?;
            if applied.is_gone() || applied.is_missing() {
                return Ok(());
            }
            let wire = CopyChange::Update {
                thread: t.id,
                title: change.title,
                pinned: change.pinned,
                settled: change.settled,
                hidden: change.hidden,
                settings: change.settings,
            };
            self.add_outbox(tx, &at, wire, now)?;
            return Ok(());
        }
        let thread = t.to_thread(project, machine);
        write_thread(tx, &thread, &BTreeMap::new(), None)?;
        let wire = CopyChange::Update {
            thread: t.id,
            title,
            pinned: pinned.then_some(true),
            settled: settled.then_some(true),
            hidden: hidden.then_some(true),
            settings: Some(t.settings.clone()),
        };
        self.add_outbox(tx, &at, wire, now)?;
        Ok(())
    }

    fn import_old_threads(
        &self,
        tx: &Transaction,
        threads: &[old::OldThread],
        machine: MachineId,
        project: ProjectId,
        gone: &HashSet<ThreadId>,
    ) -> Result<()> {
        let untouched: bool = tx.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM threads)
                AND NOT EXISTS (SELECT 1 FROM seeded)
                AND NOT EXISTS (SELECT 1 FROM outbox)
                AND NOT EXISTS (SELECT 1 FROM copy_projects)
                AND NOT EXISTS (SELECT 1 FROM copy_machines)
                AND (SELECT cursor FROM copy_cursor) = 0",
            [],
            |r| r.get(0),
        )?;
        for t in threads {
            if gone.contains(&t.id) {
                continue;
            }
            if !t.synced_thread {
                if thread_in_copy(tx, t.id)? {
                    continue;
                }
                let thread = t.to_thread(project, machine);
                write_thread(tx, &thread, &BTreeMap::new(), None)?;
                tx.execute(
                    "INSERT OR IGNORE INTO seeded(thread) VALUES (?1)",
                    [t.id.to_string()],
                )?;
                continue;
            }
            let current = corra_core::threads::thread(tx, t.id)?;
            self.import_synced_thread(tx, t, current.as_ref(), machine, project, untouched)?;
        }
        Ok(())
    }

    fn import_old_local(&self, old_path: &Path) -> Result<()> {
        let data = old::read(old_path)?;
        let meta: BTreeMap<String, String> = data.meta.iter().cloned().collect();
        {
            let mut conn = self.lock();
            let tx = conn.transaction()?;
            let existing = |key: &str| -> Result<Option<String>> {
                Ok(tx
                    .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
                    .optional()?)
            };
            let machine = meta
                .get("machine_id")
                .and_then(|v| v.parse::<MachineId>().ok())
                .or_else(|| {
                    existing("machine_id")
                        .ok()
                        .flatten()
                        .and_then(|v| v.parse().ok())
                })
                .unwrap_or_else(new_id);
            let project = meta
                .get("project_id")
                .and_then(|v| v.parse::<ProjectId>().ok())
                .or_else(|| {
                    existing("project_id")
                        .ok()
                        .flatten()
                        .and_then(|v| v.parse().ok())
                })
                .unwrap_or_else(new_id);
            let gone: HashSet<ThreadId> = tx
                .prepare("SELECT thread FROM thread_gone")?
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .filter_map(|raw| raw.parse().ok())
                .collect();
            self.import_old_threads(&tx, &data.threads, machine, project, &gone)?;
            for (thread, seq, ts, event) in &data.events {
                if gone.contains(thread) {
                    continue;
                }
                queue::append_raw(&tx, *thread, *seq, *ts, &corra_core::json(event))?;
            }
            for t in data.threads.iter().filter(|t| !gone.contains(&t.id)) {
                tx.execute(
                    "INSERT OR IGNORE INTO own_state(thread, status, session_id) VALUES (?1, ?2, ?3)",
                    params![t.id.to_string(), t.status.as_str(), t.session_id],
                )?;
            }
            for (key, value) in &data.meta {
                tx.execute(
                    "INSERT OR IGNORE INTO meta(key, value) VALUES (?1, ?2)",
                    params![key, value],
                )?;
            }
            tx.execute(
                "INSERT OR IGNORE INTO meta(key, value) VALUES ('machine_id', ?1)",
                [machine.to_string()],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO meta(key, value) VALUES ('project_id', ?1)",
                [project.to_string()],
            )?;
            for (path, last_used) in &data.folders {
                tx.execute(
                    "INSERT INTO folders(path, last_used) VALUES (?1, ?2)
                     ON CONFLICT(path) DO UPDATE SET last_used = MAX(folders.last_used, excluded.last_used)",
                    params![path, last_used],
                )?;
            }
            tx.commit()?;
        }
        old::finish_move(old_path)?;
        Ok(())
    }

    pub fn mark_acked(&self, thread: ThreadId, up_to: i64) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        queue::mark_acked(&tx, thread, up_to)?;
        prune_covered(&tx, thread)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn place_acked(
        &self,
        thread: ThreadId,
        runner_seq: i64,
        hub_seq: i64,
    ) -> Result<bool> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let row: Option<(i64, String)> = tx
            .query_row(
                "SELECT ts, event FROM event_queue WHERE thread = ?1 AND seq = ?2",
                params![thread.to_string(), runner_seq],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let in_copy = thread_in_copy(&tx, thread)?;
        let newest: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread = ?1",
            [thread.to_string()],
            |r| r.get(0),
        )?;
        if let Some((ts, raw)) = row
            && in_copy
            && hub_seq <= newest + 1
            && let Ok(event) = serde_json::from_str::<Event>(&raw)
        {
            insert_event(&tx, thread, hub_seq, ts, &event, Some(runner_seq))?;
            tx.execute(
                "UPDATE threads SET last_seq = MAX(last_seq, ?2) WHERE id = ?1",
                params![thread.to_string(), hub_seq],
            )?;
        }
        queue::mark_acked(&tx, thread, runner_seq)?;
        if in_copy {
            prune_covered(&tx, thread)?;
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn settle_interrupted(&self) -> Result<Vec<ThreadId>> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let stuck: Vec<ThreadId> = tx
            .prepare("SELECT thread FROM own_state WHERE status IN ('starting', 'running', 'waiting') ORDER BY thread ASC")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|raw| raw.parse().ok())
            .collect();
        for &thread in &stuck {
            let mut events: Vec<Event> =
                corra_core::events::events_after(&tx, thread, 0, i64::MAX)?
                    .into_iter()
                    .map(|e| e.event)
                    .collect();
            let placed = state::newest_runner_seq(&tx, thread)?;
            let after = placed.unwrap_or(0);
            events.extend(
                queue::events_after(&tx, thread, after)?
                    .into_iter()
                    .map(|(_, _, e)| e),
            );
            let mut turn = None;
            let mut requests: Vec<String> = vec![];
            for e in events {
                match e {
                    Event::TurnStarted { turn: t, .. } => {
                        turn = Some(t);
                        requests.clear();
                    }
                    Event::TurnCompleted { .. } => {
                        turn = None;
                        requests.clear();
                    }
                    Event::Request { id, .. } if !id.starts_with(HUB_REQUEST) => requests.push(id),
                    Event::RequestResolved { id, .. } => requests.retain(|r| *r != id),
                    Event::Request { .. }
                    | Event::Session { .. }
                    | Event::ItemStarted { .. }
                    | Event::ItemCompleted { .. }
                    | Event::SettingsChanged { .. }
                    | Event::Checkpoint { .. }
                    | Event::Status { .. }
                    | Event::Compacted { .. }
                    | Event::Notice { .. }
                    | Event::Unread { .. } => {}
                }
            }
            let mut seq = queue::max_seq(&tx, thread)?.max(placed.unwrap_or(0));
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
                    text: "The agent was cut off mid-turn. Send a message to carry on.".into(),
                });
                closing.push(Event::TurnCompleted {
                    turn,
                    outcome: TurnOutcome::Interrupted,
                    usage: None,
                    error: None,
                    resets_at: None,
                    summary: None,
                    anchor: None,
                    session_lost: false,
                });
            }
            for event in closing {
                seq += 1;
                queue::append(&tx, thread, seq, now, &event)?;
            }
            tx.execute(
                "UPDATE own_state SET status = 'idle' WHERE thread = ?1",
                [thread.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(stuck)
    }

    fn saved_max_clock(&self) -> Result<Option<Hlc>> {
        let conn = self.lock();
        let raw: Vec<String> = conn
            .prepare("SELECT clocks FROM threads UNION ALL SELECT at FROM outbox")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut max: Option<Hlc> = None;
        for text in raw {
            let parsed = if let Ok(hlc) = text.parse::<Hlc>() {
                Some(hlc)
            } else if let Ok(map) = serde_json::from_str::<BTreeMap<String, String>>(&text) {
                map.values().filter_map(|s| s.parse::<Hlc>().ok()).max()
            } else {
                None
            };
            if let Some(hlc) = parsed
                && max.as_ref().is_none_or(|m| &hlc > m)
            {
                max = Some(hlc);
            }
        }
        Ok(max)
    }

    fn observe(&self, hlc: &Hlc) {
        let clock = self.clock.lock().unwrap_or_else(|e| e.into_inner());
        clock.admit(hlc, now_ms(), i64::MAX);
    }

    pub fn set_forwarder(&self, forwarder: Option<Box<dyn Fn(RunnerMsg) + Send + Sync>>) {
        let mut slot = self.forwarder.lock().unwrap_or_else(|e| e.into_inner());
        *slot = forwarder.map(Arc::from);
    }

    fn forward(&self, msg: RunnerMsg) {
        let forwarder = self
            .forwarder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(forwarder) = forwarder {
            forwarder(msg);
        }
    }

    pub fn set_machine(&self, machine: MachineId) {
        if let Err(e) = {
            let conn = self.lock();
            state::set_meta(&conn, "machine_id", &machine.to_string())
        } {
            tracing::warn!("couldn't save this computer's id in the copy: {e:#}");
        }
        let saved = self.saved_max_clock().ok().flatten();
        let mut clock = self.clock.lock().unwrap_or_else(|e| e.into_inner());
        let next = Clock::new(machine.to_string());
        if let Some(max) = saved {
            next.admit(&max, now_ms(), i64::MAX);
        }
        *clock = next;
    }

    fn next_at(&self, now: i64) -> Hlc {
        let clock = self.clock.lock().unwrap_or_else(|e| e.into_inner());
        clock.now(now)
    }

    pub fn cursor(&self) -> Result<i64> {
        let conn = self.lock();
        Ok(conn.query_row("SELECT cursor FROM copy_cursor", [], |r| r.get(0))?)
    }

    pub fn threads(&self) -> Result<Vec<Thread>> {
        let conn = self.lock();
        Ok(corra_core::threads::select_threads(&conn)?)
    }

    pub fn thread(&self, id: ThreadId) -> Result<Option<Thread>> {
        let conn = self.lock();
        Ok(corra_core::threads::thread(&conn, id)?)
    }

    pub fn event_at(&self, thread: ThreadId, seq: i64) -> Result<Option<StoredEvent>> {
        let conn = self.lock();
        Ok(corra_core::events::event_at(&conn, thread, seq)?)
    }

    pub fn events_after(&self, thread: ThreadId, after: i64) -> Result<Vec<StoredEvent>> {
        let conn = self.lock();
        Ok(corra_core::events::events_after(
            &conn,
            thread,
            after,
            i64::MAX,
        )?)
    }

    pub fn events(&self, thread: ThreadId) -> Result<Vec<StoredEvent>> {
        self.events_after(thread, 0)
    }

    pub fn last_replies(&self, threads: &[ThreadId]) -> Result<Vec<LastReply>> {
        let conn = self.lock();
        let mut out = vec![];
        for thread in threads {
            out.extend(corra_core::events::last_reply(&conn, *thread)?);
        }
        Ok(out)
    }

    pub fn resume_at(&self, thread: ThreadId) -> Result<Option<String>> {
        let conn = self.lock();
        Ok(corra_core::threads::resume_at(&conn, thread)?)
    }

    pub fn newest_runner_seq(&self, thread: ThreadId) -> Result<Option<i64>> {
        let conn = self.lock();
        Ok(state::newest_runner_seq(&conn, thread)?)
    }

    pub fn seed_thread(&self, thread: &Thread) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        write_thread(&tx, thread, &BTreeMap::new(), None)?;
        tx.execute(
            "INSERT INTO seeded(thread) VALUES (?1) ON CONFLICT(thread) DO NOTHING",
            [thread.id.to_string()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn queued_sends(&self, only: Option<ThreadId>) -> Result<Vec<QueuedSend>> {
        let conn = self.lock();
        let wanted: Vec<String> = only.map(|t| t.to_string()).into_iter().collect();
        let sql = if only.is_some() {
            "SELECT id, thread, call, made FROM queued_sends WHERE thread = ?1 ORDER BY made ASC, rowid ASC"
        } else {
            "SELECT id, thread, call, made FROM queued_sends ORDER BY made ASC, rowid ASC"
        };
        let rows = conn
            .prepare(sql)?
            .query_map(rusqlite::params_from_iter(wanted), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::new();
        for (id, thread, call, made) in rows {
            let thread = corra_core::uuid(thread);
            let call: AppCall =
                serde_json::from_str(&call).context("reading a queued send from the copy")?;
            out.push(QueuedSend {
                id,
                thread,
                call,
                made,
            });
        }
        Ok(out)
    }

    pub fn enqueue_send(
        &self,
        id: &str,
        thread: ThreadId,
        call: &AppCall,
        made: i64,
    ) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO queued_sends(id, thread, call, made) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(id) DO NOTHING",
            params![id, thread.to_string(), corra_core::json(call), made],
        )?;
        Ok(())
    }

    pub fn remove_queued_send(&self, id: &str) -> Result<bool> {
        let conn = self.lock();
        Ok(conn.execute("DELETE FROM queued_sends WHERE id = ?1", [id])? > 0)
    }

    pub fn newest_seq(&self, thread: ThreadId) -> Result<i64> {
        let conn = self.lock();
        Ok(conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread = ?1",
            [thread.to_string()],
            |r| r.get(0),
        )?)
    }

    pub fn copy_start(&self, thread: ThreadId) -> Result<Option<i64>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                "SELECT start FROM copy_start WHERE thread = ?1",
                [thread.to_string()],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        let conn = self.lock();
        let rows: Vec<String> = conn
            .prepare("SELECT data FROM copy_projects ORDER BY id")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter()
            .map(|raw| serde_json::from_str(&raw).context("reading a copied project"))
            .collect()
    }

    pub fn machines(&self) -> Result<Vec<Machine>> {
        let conn = self.lock();
        let rows: Vec<String> = conn
            .prepare("SELECT data FROM copy_machines ORDER BY id")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter()
            .map(|raw| serde_json::from_str(&raw).context("reading a copied machine"))
            .collect()
    }

    pub fn outbox(&self) -> Result<Vec<Pending>> {
        let conn = self.lock();
        let rows = conn
            .prepare("SELECT id, at, change, made FROM outbox ORDER BY made ASC, rowid ASC")?
            .query_map([], parse_pending)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn seeded(&self) -> Result<Vec<ThreadId>> {
        let conn = self.lock();
        let rows = conn
            .prepare("SELECT thread FROM seeded ORDER BY thread")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows.into_iter().map(corra_core::uuid).collect())
    }

    pub(crate) fn seeded_threads(&self) -> Result<Vec<Thread>> {
        let conn = self.lock();
        let ids: Vec<String> = conn
            .prepare(
                "SELECT t.id FROM seeded s JOIN threads t ON t.id = s.thread ORDER BY t.created_at ASC, t.id ASC",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = vec![];
        for raw in ids {
            let id = corra_core::uuid(raw);
            if let Some(t) = corra_core::threads::thread(&conn, id)? {
                out.push(t);
            }
        }
        Ok(out)
    }

    pub fn is_seeded(&self, thread: ThreadId) -> Result<bool> {
        let conn = self.lock();
        Ok(conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM seeded WHERE thread = ?1)",
            [thread.to_string()],
            |r| r.get(0),
        )?)
    }

    pub fn is_thread(&self, thread: ThreadId) -> Result<bool> {
        let conn = self.lock();
        Ok(conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM threads WHERE id = ?1)",
            [thread.to_string()],
            |r| r.get(0),
        )?)
    }

    pub fn remove_outbox(&self, id: &str) -> Result<bool> {
        let conn = self.lock();
        Ok(conn.execute("DELETE FROM outbox WHERE id = ?1", [id])? > 0)
    }

    pub fn tail(&self, thread: ThreadId) -> Result<Tail> {
        let conn = self.lock();
        let seq = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread = ?1",
            [thread.to_string()],
            |r| r.get(0),
        )?;
        let ts = corra_core::events::event_ts(&conn, thread, seq)?;
        Ok(Tail { seq, ts })
    }

    pub fn threads_needing_fetch(&self) -> Result<Vec<ThreadId>> {
        let conn = self.lock();
        let rows = conn
            .prepare(
                "SELECT t.id FROM threads t
                 WHERE t.last_seq > COALESCE((SELECT MAX(e.seq) FROM events e WHERE e.thread = t.id), 0)
                 ORDER BY t.updated_at, t.id",
            )?
            .query_map([], |r| Ok(corra_core::uuid(r.get(0)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    fn add_outbox(
        &self,
        tx: &Transaction,
        at: &Hlc,
        change: CopyChange,
        made: i64,
    ) -> Result<Pending> {
        let change_text = serde_json::to_string(&change)?;
        let pending = Pending {
            id: new_id().to_string(),
            at: at.to_string(),
            change,
            made,
        };
        tx.execute(
            "INSERT INTO outbox(id, at, change, made) VALUES (?1, ?2, ?3, ?4)",
            params![pending.id, pending.at, change_text, pending.made],
        )?;
        Ok(pending)
    }

    pub fn change_recorded(
        &self,
        thread: ThreadId,
        change: impl Borrow<ThreadChange>,
        at: Option<Hlc>,
    ) -> Result<(Applied, Pending)> {
        let change = change.borrow();
        let now = now_ms();
        let at = at.unwrap_or_else(|| self.next_at(now));
        let wire = CopyChange::Update {
            thread,
            title: change.title.clone(),
            pinned: change.pinned,
            settled: change.settled,
            hidden: change.hidden,
            settings: change.settings.clone(),
        };
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let applied = corra_core::threads::apply_change(&tx, thread, change, &at, now)?;
        let pending = self.add_outbox(&tx, &at, wire, now)?;
        tx.commit()?;
        drop(conn);
        self.forward(pending.message());
        Ok((applied, pending))
    }

    pub fn change(&self, thread: ThreadId, change: impl Borrow<ThreadChange>) -> Result<Applied> {
        Ok(self.change_recorded(thread, change, None)?.0)
    }

    pub fn change_at(
        &self,
        thread: ThreadId,
        change: impl Borrow<ThreadChange>,
        at: Hlc,
    ) -> Result<Applied> {
        Ok(self.change_recorded(thread, change, Some(at))?.0)
    }

    pub fn delete_recorded(&self, thread: ThreadId, at: Option<Hlc>) -> Result<Pending> {
        let now = now_ms();
        let at = at.unwrap_or_else(|| self.next_at(now));
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        match corra_core::threads::thread(&tx, thread)? {
            None => anyhow::bail!("no such thread"),
            Some(t) if t.hidden_at.is_none() => anyhow::bail!("move the thread to the trash first"),
            Some(_) => {}
        }
        corra_core::threads::delete_thread(&tx, thread, &at, now)?;
        delete_thread_rows(&tx, thread)?;
        let pending = self.add_outbox(&tx, &at, CopyChange::Delete { thread }, now)?;
        tx.commit()?;
        drop(conn);
        self.forward(pending.message());
        Ok(pending)
    }

    pub fn delete(&self, thread: ThreadId) -> Result<()> {
        self.delete_recorded(thread, None)?;
        Ok(())
    }

    pub fn delete_at(&self, thread: ThreadId, at: Hlc) -> Result<()> {
        self.delete_recorded(thread, Some(at))?;
        Ok(())
    }

    pub(crate) fn apply_pulled(&self, items: &[CopyItem], last: i64) -> Result<Pulled> {
        let mut out = Pulled::default();
        let mut observed = Vec::new();
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        for item in items {
            match item {
                CopyItem::Thread {
                    n: _,
                    thread,
                    clocks,
                    resume_at,
                    last_ts,
                } => {
                    let resume_at = resume_at.as_deref();
                    if let Some(max) =
                        apply_pulled_thread(&tx, thread, clocks, resume_at, *last_ts, &mut out)?
                    {
                        observed.push(max);
                    }
                }
                CopyItem::ThreadGone { n: _, thread } => {
                    let now = now_ms();
                    let at = self.next_at(now);
                    tx.execute(
                        "INSERT INTO thread_gone(thread, hlc, at) VALUES (?1, ?2, ?3)
                         ON CONFLICT(thread) DO UPDATE SET hlc = excluded.hlc, at = excluded.at
                         WHERE excluded.hlc > thread_gone.hlc",
                        params![thread.to_string(), at.to_string(), now],
                    )?;
                    delete_thread_rows(&tx, *thread)?;
                    out.removed.push(*thread);
                    out.gone.push(*thread);
                }
                CopyItem::ThreadOut { n: _, thread } => {
                    delete_copy_rows(&tx, *thread)?;
                    out.removed.push(*thread);
                }
                CopyItem::Project { n: _, project } => {
                    upsert_record(
                        &tx,
                        "copy_projects",
                        project.id.to_string(),
                        &corra_core::json(project),
                    )?;
                }
                CopyItem::ProjectGone { n: _, project } => {
                    tx.execute(
                        "DELETE FROM copy_projects WHERE id = ?1",
                        [project.to_string()],
                    )?;
                }
                CopyItem::Machine { n: _, machine } => {
                    upsert_record(
                        &tx,
                        "copy_machines",
                        machine.id.to_string(),
                        &corra_core::json(machine),
                    )?;
                }
                CopyItem::MachineGone { n: _, machine } => {
                    tx.execute(
                        "DELETE FROM copy_machines WHERE id = ?1",
                        [machine.to_string()],
                    )?;
                }
            }
        }
        tx.execute("UPDATE copy_cursor SET cursor = ?1", [last])?;
        tx.commit()?;
        drop(conn);
        for hlc in observed {
            self.observe(&hlc);
        }
        Ok(out)
    }

    pub(crate) fn apply_fetched(
        &self,
        thread: ThreadId,
        start: i64,
        after: i64,
        events: &[CopiedEvent],
        last_seq: i64,
    ) -> Result<bool> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        if !thread_in_copy(&tx, thread)? {
            tx.commit()?;
            return Ok(false);
        }
        if after == 0 || start != after.saturating_add(1) {
            delete_events(&tx, thread)?;
            tx.execute(
                "DELETE FROM copy_start WHERE thread = ?1",
                [thread.to_string()],
            )?;
            if start > 1 {
                tx.execute(
                    "INSERT INTO copy_start(thread, start) VALUES (?1, ?2)",
                    params![thread.to_string(), start],
                )?;
            }
        }
        for event in events {
            insert_event(
                &tx,
                thread,
                event.seq,
                event.ts,
                &event.event,
                event.runner_seq,
            )?;
        }
        tx.execute(
            "UPDATE threads SET last_seq = MAX(last_seq, ?2) WHERE id = ?1",
            params![thread.to_string(), last_seq],
        )?;
        prune_covered(&tx, thread)?;
        tx.commit()?;
        Ok(true)
    }
}
