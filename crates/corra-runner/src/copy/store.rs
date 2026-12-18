use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use corra_core::clock::{Clock, Hlc};
use corra_core::threads::{Applied, ThreadChange};
use corra_proto::app::AppCall;
use corra_proto::runner::{CopiedEvent, CopyChange, CopyItem, RunnerMsg};
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::local::store::LocalStore;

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

#[derive(Debug, Default)]
pub struct Pulled {
    pub seeded: Vec<ThreadId>,
    pub removed: Vec<ThreadId>,
    pub gone: Vec<ThreadId>,
    pub updated: Vec<ThreadId>,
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
) -> rusqlite::Result<usize> {
    tx.execute(
        "INSERT OR IGNORE INTO events(thread, seq, ts, kind, data, runner_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            thread.to_string(),
            seq,
            ts,
            event_kind(event),
            corra_core::json(event),
            runner_seq
        ],
    )
}

fn write_thread(
    tx: &Transaction,
    t: &Thread,
    clocks: &BTreeMap<String, String>,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO threads(id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, created_at, updated_at, pinned_at, settled_at, hidden_at, started_by, last_reply_seq, seen_seq, nested, worktree, branch, clocks)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)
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
           clocks = excluded.clocks",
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

fn delete_thread_rows(tx: &Transaction, thread: ThreadId) -> rusqlite::Result<()> {
    let id = thread.to_string();
    delete_events(tx, thread)?;
    tx.execute("DELETE FROM waits WHERE thread = ?1 OR waiter = ?1", [&id])?;
    tx.execute("DELETE FROM copy_start WHERE thread = ?1", [&id])?;
    tx.execute("DELETE FROM seeded WHERE thread = ?1", [&id])?;
    tx.execute("DELETE FROM threads WHERE id = ?1", [&id])?;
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
        let local_path = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join("local.db");
        if local_path.exists() {
            let local = LocalStore::open(&local_path)?;
            return Copy::open_with_local(path, &local);
        }
        Copy::open_inner(path, None)
    }

    pub fn open_with_local(path: &Path, local: &LocalStore) -> Result<Copy> {
        Copy::open_inner(path, Some(local))
    }

    pub fn at_local(local_db: &Path) -> Result<Copy> {
        let path = super::db_path(local_db);
        let local = LocalStore::open(local_db)?;
        Copy::open_with_local(&path, &local)
    }

    fn open_inner(path: &Path, local: Option<&LocalStore>) -> Result<Copy> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn =
            Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = OFF;",
        )?;
        super::schema::migrate(&mut conn)?;
        let node = local
            .map(|l| l.machine_id().to_string())
            .unwrap_or_else(|| "local".into());
        let copy = Copy {
            conn: Arc::new(Mutex::new(conn)),
            clock: Arc::new(Mutex::new(Clock::new(node))),
            forwarder: Arc::new(Mutex::new(None)),
        };
        if let Some(local) = local {
            copy.seed_from(local)?;
        }
        copy.observe_saved_clock()?;
        Ok(copy)
    }

    pub fn in_memory() -> Result<Copy> {
        let mut conn = Connection::open_in_memory()?;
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

    fn seed_from(&self, local: &LocalStore) -> Result<()> {
        let machine = local.machine_id();
        let project = local.project_id();
        let threads = local.list_threads()?;
        let mut gone = Vec::new();
        {
            let mut conn = self.lock();
            let tx = conn.transaction()?;
            for lt in threads {
                let is_gone: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM thread_gone WHERE thread = ?1)",
                    [lt.id.to_string()],
                    |r| r.get(0),
                )?;
                if is_gone {
                    delete_thread_rows(&tx, lt.id)?;
                    gone.push(lt.id);
                    continue;
                }
                if lt.synced_thread || thread_in_copy(&tx, lt.id)? {
                    continue;
                }
                let t = lt.to_thread(project, machine);
                write_thread(&tx, &t, &BTreeMap::new())?;
                for event in local.events_after(lt.id, 0)? {
                    insert_event(
                        &tx,
                        lt.id,
                        event.seq,
                        event.ts,
                        &event.event,
                        Some(event.seq),
                    )?;
                }
                tx.execute(
                    "INSERT OR IGNORE INTO seeded(thread) VALUES (?1)",
                    [lt.id.to_string()],
                )?;
            }
            tx.commit()?;
        }
        for thread in gone {
            local.delete_thread(thread)?;
        }
        Ok(())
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

    fn observe_saved_clock(&self) -> Result<()> {
        if let Some(max) = self.saved_max_clock()? {
            self.observe(&max);
        }
        Ok(())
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
        let mut clock = self.clock.lock().unwrap_or_else(|e| e.into_inner());
        let next = Clock::new(machine.to_string());
        if let Ok(Some(max)) = self.saved_max_clock() {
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

    pub fn newest_runner_seq(&self, thread: ThreadId) -> Result<Option<i64>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                "SELECT runner_seq FROM (SELECT runner_seq FROM events WHERE thread = ?1 ORDER BY seq DESC LIMIT 200) WHERE runner_seq IS NOT NULL LIMIT 1",
                [thread.to_string()],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn seed_thread(&self, thread: &Thread) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        write_thread(&tx, thread, &BTreeMap::new())?;
        tx.execute(
            "INSERT INTO seeded(thread) VALUES (?1) ON CONFLICT(thread) DO NOTHING",
            [thread.id.to_string()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn queued_sends(&self, only: Option<ThreadId>) -> Result<Vec<QueuedSend>> {
        let conn = self.lock();
        let rows = conn
            .prepare(
                "SELECT id, thread, call, made FROM queued_sends ORDER BY made ASC, rowid ASC",
            )?
            .query_map([], |r| {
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
            if only.is_some_and(|wanted| wanted != thread) {
                continue;
            }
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

    pub fn threads_needing_fetch(&self) -> Result<Vec<(ThreadId, i64)>> {
        let conn = self.lock();
        let rows = conn
            .prepare(
                "SELECT t.id, COALESCE((SELECT MAX(e.seq) FROM events e WHERE e.thread = t.id), 0)
                 FROM threads t
                 WHERE t.last_seq > COALESCE((SELECT MAX(e.seq) FROM events e WHERE e.thread = t.id), 0)
                 ORDER BY t.updated_at, t.id",
            )?
            .query_map([], |r| Ok((corra_core::uuid(r.get(0)?), r.get(1)?)))?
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
                } => {
                    if seeded_thread(&tx, thread.id)? {
                        delete_events(&tx, thread.id)?;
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
                    write_thread(&tx, thread, clocks)?;
                    out.updated.push(thread.id);
                    if let Some(max) = clocks.values().filter_map(|s| s.parse::<Hlc>().ok()).max() {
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
                    delete_thread_rows(&tx, *thread)?;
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
        if start > after.saturating_add(1) {
            let id = thread.to_string();
            tx.execute(
                "DELETE FROM event_blobs WHERE thread = ?1 AND seq < ?2",
                params![&id, start],
            )?;
            tx.execute(
                "DELETE FROM events WHERE thread = ?1 AND seq < ?2",
                params![&id, start],
            )?;
            tx.execute(
                "INSERT INTO copy_start(thread, start) VALUES (?1, ?2)
                 ON CONFLICT(thread) DO UPDATE SET start = excluded.start",
                params![&id, start],
            )?;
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
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn place_acked(
        &self,
        local: &LocalStore,
        thread: ThreadId,
        runner_seq: i64,
        hub_seq: i64,
    ) -> Result<bool> {
        let Some(stored) = local.event_at(thread, runner_seq)? else {
            return Ok(true);
        };
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        if !thread_in_copy(&tx, thread)? {
            tx.commit()?;
            return Ok(true);
        }
        insert_event(
            &tx,
            thread,
            hub_seq,
            stored.ts,
            &stored.event,
            Some(runner_seq),
        )?;
        tx.execute(
            "UPDATE threads SET last_seq = MAX(last_seq, ?2) WHERE id = ?1",
            params![thread.to_string(), hub_seq],
        )?;
        tx.commit()?;
        Ok(true)
    }
}
