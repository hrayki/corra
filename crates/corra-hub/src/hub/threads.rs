use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::app::HubToApp;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;

use rusqlite::{OptionalExtension, params};

use super::runner::Session;
use super::{Delivery, Hub, Outbound, title_from};
use corra_core::clock::Hlc;
use corra_core::threads::Applied;
use corra_core::{Readable, from_json, json, opt_uuid, uuid};

mod landing;
mod titles;
mod window;

pub(crate) use landing::Landing;
pub use landing::{Approved, UploadTarget};
pub use window::{TAIL_MAX_EVENTS, slim_events};

const STRAY_AFTER_MS: i64 = 60_000;
const TAKEN_HOLD: Duration = Duration::from_secs(10);

pub enum Cwd {
    Project,
    Picked(String),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Fresh {
    pub max_hours: Option<u32>,
}

pub struct NewThread {
    pub id: ThreadId,
    pub project: ProjectId,
    pub agent: AgentKind,
    pub machine: Option<MachineId>,
    pub cwd: Cwd,
    pub settings: AgentSettings,
    pub fresh: Option<Fresh>,
    pub started_by: Option<ThreadId>,
    pub nested: bool,
    pub worktree: Option<Worktree>,
}

impl NewThread {
    pub fn new(project: ProjectId, agent: AgentKind) -> Self {
        NewThread {
            id: new_id(),
            project,
            agent,
            machine: None,
            cwd: Cwd::Project,
            settings: AgentSettings::default(),
            fresh: None,
            started_by: None,
            nested: false,
            worktree: None,
        }
    }
}

impl Hub {
    pub async fn mark_seen(&self, thread: ThreadId, seq: i64) -> Result<()> {
        if self.db.mark_seen(thread, seq).await? {
            self.publish_read(thread).await?;
        }
        Ok(())
    }

    pub async fn mark_unread(&self, thread: ThreadId) -> Result<()> {
        if self.db.mark_unread(thread).await? {
            self.publish_read(thread).await?;
        }
        Ok(())
    }

    async fn publish_read(&self, thread: ThreadId) -> Result<()> {
        if let Some(t) = self.db.thread(thread).await? {
            self.publish_thread(&t);
        }
        Ok(())
    }

    pub async fn follower(&self, thread: ThreadId) -> Option<ThreadId> {
        self.db.follower(thread).await.ok().flatten()
    }

    pub async fn set_follower(&self, thread: ThreadId, follower: Option<ThreadId>) {
        let _ = self.db.set_follower(thread, follower).await;
    }

    pub async fn unfollow(&self, thread: ThreadId, follower: ThreadId) {
        if let Err(e) = self.db.unfollow(thread, follower).await {
            tracing::warn!(%thread, "couldn't stop following the thread: {e:#}");
        }
        self.stop_waiting(thread, follower).await;
    }

    async fn followed(&self, thread: ThreadId) -> Option<(ThreadId, Thread, String)> {
        let follower = self.follower(thread).await.filter(|f| *f != thread)?;
        let t = self.db.thread(thread).await.ok()??;
        let project = self.db.project(t.project).await.ok()??.name;
        Some((follower, t, project))
    }

    pub async fn tell_follower(&self, thread: ThreadId, event: &Event) {
        if let Some((waiter, text)) = self.waiter_news(thread, event).await {
            self.say_to(thread, waiter, text).await;
        }
        if !matches!(event, Event::TurnCompleted { .. } | Event::Request { .. }) {
            return;
        }
        let Some((follower, t, project)) = self.followed(thread).await else {
            return;
        };
        let same_project = self
            .db
            .thread(follower)
            .await
            .ok()
            .flatten()
            .is_some_and(|f| f.project == t.project);
        if let Event::TurnCompleted { outcome, turn, .. } = event {
            if crate::schedule::take_quiet_turn(self, thread) {
                return;
            }
            let command = t.agent.harness().compaction.command;
            if self
                .db
                .compact_turn(thread, command, turn)
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!(%thread, "couldn't tell whether the turn compacted: {e:#}");
                    false
                })
            {
                return;
            }
            let asked = self.quiet_stops.lock().unwrap().remove(&thread);
            if *outcome == TurnOutcome::Interrupted
                && asked.is_some_and(|at| at.elapsed() < Duration::from_secs(60))
            {
                return;
            }
        }
        let text = if same_project {
            let last = match event {
                Event::TurnCompleted { turn, .. } => self
                    .db
                    .events_tail(thread, 200)
                    .await
                    .ok()
                    .and_then(|tail| crate::follow::last_message(&tail, turn)),
                _ => None,
            };
            crate::follow::note(&t, &project, event, last.as_deref())
        } else {
            crate::follow::status_note(&t, &project, event)
        };
        if let Some(text) = text {
            self.say_to(thread, follower, text).await;
        }
    }

    pub async fn tell_follower_text(&self, thread: ThreadId, what: &str) {
        if let Some((waiter, text)) = self.waiter_news_failed(thread, what).await {
            self.say_to(thread, waiter, text).await;
        }
        if let Some((follower, t, project)) = self.followed(thread).await {
            self.say_to(thread, follower, crate::follow::line(&t, &project, what))
                .await;
        }
    }

    pub(crate) async fn say_to(&self, thread: ThreadId, follower: ThreadId, text: String) {
        match self.db.thread(follower).await {
            Ok(Some(f)) if f.hidden_at.is_none() => {}
            _ => {
                self.unfollow(thread, follower).await;
                return;
            }
        }
        let Some(hub) = self.me.upgrade() else {
            return;
        };
        tokio::spawn(async move {
            let input = vec![InputPart::Text { text }];
            if let Err(e) = hub.send(follower, input, None, false).await {
                tracing::warn!(%thread, %follower, "couldn't tell the follower: {e:#}");
            }
        });
    }

    pub async fn delivering(&self, thread: ThreadId) -> bool {
        self.delivering.lock().unwrap().contains_key(&thread)
            || self
                .db
                .read(move |c| {
                    c.query_row(
                        "SELECT EXISTS (SELECT 1 FROM deliveries WHERE thread = ?1)",
                        [thread.to_string()],
                        |r| r.get(0),
                    )
                })
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!(%thread, "couldn't check for messages on their way: {e:#}");
                    false
                })
            || self.taken_unshown(thread)
    }

    fn taken_unshown(&self, thread: ThreadId) -> bool {
        let mut taken = self.taken.lock().unwrap();
        let held = taken
            .get(&thread)
            .is_some_and(|until| tokio::time::Instant::now() < *until);
        if !held {
            taken.remove(&thread);
        }
        held
    }

    pub(crate) fn status_moved(&self, thread: ThreadId) {
        self.taken.lock().unwrap().remove(&thread);
    }

    pub async fn start_pending(&self, t: &Thread) -> Result<bool> {
        Ok(t.status == ThreadStatus::Starting
            && self.delivering.lock().unwrap().contains_key(&t.id)
            && self.db.open_turn(t.id).await?.is_none())
    }

    pub async fn deliveries(&self) -> Vec<(String, Delivery)> {
        let found = self
            .db
            .read(move |c| {
                c.prepare(
                    "SELECT id, thread, input, settings, at, approved FROM deliveries ORDER BY at",
                )?
                .query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        Delivery {
                            thread: uuid(r.get(1)?),
                            input: from_json(2, r.get(2)?)?,
                            settings: r
                                .get::<_, Option<String>>(3)?
                                .map(|s| from_json(3, s))
                                .transpose()?,
                            at: r.get(4)?,
                            approved: r
                                .get::<_, Option<String>>(5)?
                                .map(|s| from_json(5, s))
                                .transpose()?,
                        },
                    ))
                })?
                .readable("the messages on their way")
            })
            .await;
        found.unwrap_or_else(|e| {
            tracing::warn!("couldn't read the messages on their way: {e:#}");
            vec![]
        })
    }

    pub async fn took(&self, delivery: &str) {
        let id = delivery.to_string();
        let found = id.clone();
        let thread = self
            .db
            .read(move |c| {
                c.query_row(
                    "SELECT d.thread, t.status FROM deliveries d JOIN threads t ON t.id = d.thread WHERE d.id = ?1",
                    [found],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()
            })
            .await;
        if let Ok(Some((thread, status))) = &thread {
            let id = uuid(thread.clone());
            let now = tokio::time::Instant::now();
            let until = now + TAKEN_HOLD;
            let mut holds = self.taken.lock().unwrap();
            holds.retain(|_, until| now < *until);
            holds.insert(id, until);
            drop(holds);
            if matches!(
                ThreadStatus::parse(status),
                ThreadStatus::Idle | ThreadStatus::Starting | ThreadStatus::Error
            ) {
                self.starting.lock().unwrap().insert(id, until);
            }
        }
        let taken = self
            .db
            .write(move |tx| -> rusqlite::Result<()> {
                let thread: Option<String> = tx
                    .query_row(
                        "DELETE FROM deliveries WHERE id = ?1 RETURNING thread",
                        [id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(thread) = thread {
                    let n = tx.execute(
                        "UPDATE threads SET resume_at = NULL WHERE id = ?1",
                        [&thread],
                    )?;
                    if n > 0 {
                        corra_core::changes::note(
                            tx,
                            corra_core::changes::ChangeKind::Thread,
                            &thread,
                        )?;
                    }
                }
                Ok(())
            })
            .await;
        if let Err(e) = taken {
            tracing::warn!(
                delivery,
                "couldn't record that a runner took a message: {e:#}"
            );
        }
    }

    pub async fn redeliver_to(self: &Arc<Self>, machine: MachineId) {
        for (id, d) in self.deliveries().await {
            if self.machine_of(d.thread).await == Some(machine) {
                self.redeliver(id, d);
            }
        }
    }

    pub async fn redeliver_unconnected(self: &Arc<Self>) {
        for (id, d) in self.deliveries().await {
            if !self
                .machine_of(d.thread)
                .await
                .is_some_and(|m| self.runner_connected(m))
            {
                self.redeliver(id, d);
            }
        }
    }

    pub(crate) async fn machine_of(&self, thread: ThreadId) -> Option<MachineId> {
        self.db
            .thread(thread)
            .await
            .ok()
            .flatten()
            .and_then(|t| t.machine)
    }

    fn redeliver(self: &Arc<Self>, id: String, d: Delivery) {
        let hub = self.clone();
        tokio::spawn(async move {
            let thread = d.thread;
            if let Err(e) = hub.deliver_tracked(id, d).await {
                hub.hub_notice(thread, NoticeLevel::Error, format!("Couldn't send: {e:#}"))
                    .await;
                let _ = hub.set_thread_status(thread, ThreadStatus::Error).await;
            }
        });
    }

    pub async fn forget_deliveries_before(&self, at: i64) {
        if let Err(e) = self
            .db
            .write(move |c| c.execute("DELETE FROM deliveries WHERE at < ?1", [at]))
            .await
        {
            tracing::warn!("couldn't forget old messages on their way: {e:#}");
        }
    }

    pub async fn settle_strays(&self, now: i64) -> Result<()> {
        for t in self.db.threads().await? {
            if self.delivering(t.id).await || now - t.updated_at < STRAY_AFTER_MS {
                continue;
            }
            match t.status {
                ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting => {
                    let gone = match t.machine.map(|m| self.session_on(m, t.id)) {
                        Some(Session::Live | Session::Unknown) => false,
                        Some(Session::Gone) => true,
                        Some(Session::NoRunner) | None => {
                            if t.status == ThreadStatus::Starting {
                                true
                            } else if let Some(machine) = t.machine {
                                match self.db.machine(machine).await? {
                                    Some(machine) => self
                                        .providers
                                        .get(&machine.provider)
                                        .is_some_and(|p| !p.creates_machines()),
                                    None => false,
                                }
                            } else {
                                false
                            }
                        }
                    };
                    if gone {
                        self.runner_status_from(t.id, Some(t.status), ThreadStatus::Idle)
                            .await?;
                    }
                }
                ThreadStatus::Idle
                    if t.hidden_at.is_none()
                        && !self.queued(t.id).await.is_empty()
                        && self.db.last_outcome(t.id).await? != Some(TurnOutcome::Failed) =>
                {
                    self.send_next_queued(t.id).await;
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn stopping(&self, thread: ThreadId) -> bool {
        self.stopping.lock().unwrap().contains(&thread)
    }

    pub async fn interrupt(&self, thread: ThreadId) -> Result<Vec<Queued>> {
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let m = t.machine.ok_or_else(|| anyhow!("thread has no machine"))?;
        let stopping = matches!(
            t.status,
            ThreadStatus::Starting | ThreadStatus::Running | ThreadStatus::Waiting
        ) || self.db.open_turn(thread).await?.is_some()
            || self.delivering(thread).await
            || self.is_starting(thread);
        if stopping {
            self.stopping.lock().unwrap().insert(thread);
        }
        if let Err(e) = self.send_runner(m, HubMsg::Interrupt { thread }) {
            if stopping {
                self.stopping.lock().unwrap().remove(&thread);
            }
            return Err(e);
        }
        self.take_queue(thread).await
    }

    pub async fn stop_task(&self, thread: ThreadId, tool: String) -> Result<()> {
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let m = t.machine.ok_or_else(|| anyhow!("thread has no machine"))?;
        self.send_runner(m, HubMsg::StopTask { thread, tool })
    }

    pub(super) fn stop_ended(&self, thread: ThreadId) {
        self.stopping.lock().unwrap().remove(&thread);
    }

    pub(super) fn is_starting(&self, thread: ThreadId) -> bool {
        let mut starting = self.starting.lock().unwrap();
        let held = starting
            .get(&thread)
            .is_some_and(|until| tokio::time::Instant::now() < *until);
        if !held {
            starting.remove(&thread);
        }
        held
    }

    pub(super) fn start_ended(&self, thread: ThreadId) {
        self.starting.lock().unwrap().remove(&thread);
    }

    pub async fn change_status_from(
        &self,
        thread: ThreadId,
        was: ThreadStatus,
        status: ThreadStatus,
    ) -> Result<()> {
        let changed = self
            .db
            .modify_thread(thread, move |t| {
                if t.status != was || t.status == status {
                    return false;
                }
                t.status = status;
                t.updated_at = now_ms();
                true
            })
            .await?;
        if let Some(t) = changed {
            self.status_moved(thread);
            if matches!(status, ThreadStatus::Idle | ThreadStatus::Error) {
                self.stop_ended(thread);
                self.start_ended(thread);
            }
            self.publish_thread(&t);
        }
        Ok(())
    }

    pub async fn set_thread_status(&self, thread: ThreadId, status: ThreadStatus) -> Result<()> {
        let changed = self
            .db
            .modify_thread(thread, move |t| {
                if t.status == status {
                    return false;
                }
                t.status = status;
                t.updated_at = now_ms();
                true
            })
            .await?;
        if let Some(t) = changed {
            self.status_moved(thread);
            if matches!(status, ThreadStatus::Idle | ThreadStatus::Error) {
                self.stop_ended(thread);
                self.start_ended(thread);
            }
            self.publish_thread(&t);
        }
        Ok(())
    }

    pub async fn hub_notice(&self, thread: ThreadId, level: NoticeLevel, text: impl Into<String>) {
        let notice = Event::Notice {
            level,
            text: text.into(),
        };
        if let Err(e) = Box::pin(self.append(thread, None, now_ms(), notice)).await {
            tracing::warn!(%thread, "couldn't add a notice to the thread: {e:#}");
        }
    }

    pub async fn create_thread(
        self: &Arc<Self>,
        n: NewThread,
        input: Vec<InputPart>,
    ) -> Result<Thread> {
        let t = self.add_thread(n, &input).await?;
        self.start_thread(&t, input, None);
        Ok(t)
    }

    pub async fn create_thread_once(
        self: &Arc<Self>,
        mut n: NewThread,
        input: Vec<InputPart>,
        client_id: Option<String>,
    ) -> Result<Thread> {
        let Some(cid) = client_id else {
            return self.create_thread(n, input).await;
        };
        let tid: ThreadId = cid
            .parse()
            .map_err(|_| anyhow!("client_id must be a v7 UUID"))?;
        if tid.get_version() != Some(uuid::Version::SortRand)
            || tid.get_variant() != uuid::Variant::RFC4122
        {
            bail!("client_id must be a v7 UUID");
        }
        if let Some(existing) = self.db.thread(tid).await? {
            return Ok(existing);
        }
        let key = format!("create:{tid}");
        let seen_key = key.clone();
        let seen: bool = self
            .db
            .read(move |c| {
                c.query_row(
                    "SELECT EXISTS (SELECT 1 FROM client_sends WHERE id = ?1)",
                    [seen_key],
                    |r| r.get(0),
                )
            })
            .await?;
        if seen {
            return self
                .db
                .thread(tid)
                .await?
                .ok_or_else(|| anyhow!("no such thread"));
        }
        n.id = tid;
        let t = match self.add_thread(n, &input).await {
            Ok(t) => t,
            Err(e) if Self::is_pk_conflict(&e) => {
                if let Some(existing) = self.db.thread(tid).await? {
                    return Ok(existing);
                }
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        if !self.first_send(&key).await {
            tracing::debug!(%tid, "duplicate create_thread client key");
        }
        self.start_thread(&t, input, None);
        Ok(t)
    }

    pub async fn add_thread(self: &Arc<Self>, n: NewThread, input: &[InputPart]) -> Result<Thread> {
        let p = self
            .db
            .project(n.project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        let cwd = match n.cwd {
            Cwd::Picked(c) if !c.trim().is_empty() => c.trim().to_string(),
            Cwd::Picked(_) | Cwd::Project => Self::project_cwd(&p),
        };
        let mut settings = match self.pick(n.agent).await {
            Some(k) => AgentSettings {
                permission_mode: None,
                ..k.settings
            },
            None if n.agent == AgentKind::Claude => AgentSettings {
                permission_mode: None,
                ..p.settings.clone()
            },
            None => AgentSettings::default(),
        };
        settings.merge(&n.settings);
        let now = now_ms();
        let t = Thread {
            id: n.id,
            project: p.id,
            title: title_from(input),
            agent: n.agent,
            machine: n.machine,
            session_id: None,
            cwd,
            settings,
            status: ThreadStatus::Starting,
            last_seq: 0,
            last_reply_seq: 0,
            seen_seq: 0,
            created_at: now,
            updated_at: now,
            pinned_at: None,
            settled_at: None,
            hidden_at: None,
            started_by: n.started_by,
            nested: n.nested,
            worktree: n.worktree,
        };
        self.admit_thread(t, n.fresh).await
    }

    pub(crate) async fn admit_thread(&self, mut t: Thread, fresh: Option<Fresh>) -> Result<Thread> {
        let p = self
            .db
            .project(t.project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        let _reserving = match fresh {
            Some(f) => {
                let (m, reserving) = self
                    .providers
                    .reserve_ephemeral(self, &p, t.id, f.max_hours)
                    .await?;
                t.machine = Some(m.id);
                Some(reserving)
            }
            None => {
                t.machine = t.machine.or(p.default_machine);
                if let Some(m) = t.machine {
                    self.keep_apart(p.id, p.trusted, m).await?;
                }
                None
            }
        };
        if let Err(e) = self.db.insert_thread(&t).await {
            if fresh.is_some()
                && let Some(m) = t.machine
                && let Err(e) = self
                    .db
                    .retire_machine(m, &super::hash_token(&super::new_token("removed")))
                    .await
            {
                tracing::warn!(machine = %m, "couldn't drop a temporary machine no thread took: {e:#}");
            }
            return Err(e);
        }
        self.publish_thread(&t);
        self.github_recheck().await;
        Ok(t)
    }

    pub fn start_thread(
        self: &Arc<Self>,
        t: &Thread,
        input: Vec<InputPart>,
        approved: Option<Approved>,
    ) {
        let hub = self.clone();
        let id = t.id;
        tokio::spawn(async move {
            if input.is_empty() {
                if let Err(e) = hub.set_thread_status(id, ThreadStatus::Idle).await {
                    tracing::warn!(%id, "couldn't leave the new thread idle: {e:#}");
                }
                return;
            }
            match hub.offline_computer(id).await {
                Ok(Some(m)) => {
                    let queued = hub
                        .enqueue_checked(id, input, None, approved, Some(m.id))
                        .await;
                    if let Err(e) = queued.and(hub.set_thread_status(id, ThreadStatus::Idle).await)
                    {
                        tracing::warn!(%id, "couldn't keep the new thread's message for its computer: {e:#}");
                    }
                    return;
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(%id, "couldn't check the new thread's computer: {e:#}"),
            }
            let first = input.clone();
            match hub.deliver(id, input, None, approved).await {
                Ok(()) => hub.name_thread(id, &first).await,
                Err(e) => {
                    hub.hub_notice(id, NoticeLevel::Error, format!("Couldn't start: {e:#}"))
                        .await;
                    let _ = hub.set_thread_status(id, ThreadStatus::Error).await;
                    hub.tell_follower_text(id, &format!("couldn't start: {e:#}"))
                        .await;
                }
            }
        });
    }
}

impl Hub {
    pub async fn queued(&self, thread: ThreadId) -> Vec<Queued> {
        self.db
            .read(move |c| queue_of(c, thread))
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(%thread, "couldn't read the queue: {e:#}");
                vec![]
            })
    }

    fn publish_queue(&self, thread: ThreadId, items: Vec<Queued>) {
        self.publish(Outbound::Thread(thread, HubToApp::Queue { thread, items }));
    }

    pub(crate) async fn take_queue(&self, thread: ThreadId) -> Result<Vec<Queued>> {
        let items = self
            .db
            .write(move |tx| -> rusqlite::Result<_> {
                let items = queue_of(tx, thread)?;
                tx.execute("DELETE FROM queue WHERE thread = ?1", [thread.to_string()])?;
                Ok(items)
            })
            .await?;
        if !items.is_empty() {
            self.publish_queue(thread, vec![]);
        }
        Ok(items)
    }

    async fn take_queued(
        &self,
        thread: ThreadId,
        id: Option<&str>,
    ) -> Result<Option<(Queued, Option<Approved>)>> {
        let id = id.map(str::to_string);
        let taken = self
            .db
            .write(move |tx| -> rusqlite::Result<_> {
                let mut items = queue_of(tx, thread)?;
                let Some(at) = items
                    .iter()
                    .position(|q| id.as_deref().is_none_or(|id| q.id == id))
                else {
                    return Ok(None);
                };
                let item = items.remove(at);
                let approved: Option<String> = tx.query_row(
                    "DELETE FROM queue WHERE thread = ?1 AND id = ?2 RETURNING approved",
                    params![thread.to_string(), item.id],
                    |r| r.get(0),
                )?;
                let approved = approved.map(|a| from_json(0, a)).transpose()?;
                Ok(Some((item, approved, items)))
            })
            .await?;
        Ok(taken.map(|(item, approved, items)| {
            self.publish_queue(thread, items);
            (item, approved)
        }))
    }

    pub async fn busy(&self, thread: ThreadId) -> bool {
        matches!(
            self.db.thread(thread).await,
            Ok(Some(t)) if matches!(
                t.status,
                ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
            )
        )
    }

    pub async fn enqueue(
        &self,
        thread: ThreadId,
        input: Vec<InputPart>,
        id: Option<String>,
    ) -> Result<Queued> {
        self.enqueue_checked(thread, input, id, None, None).await
    }

    async fn enqueue_checked(
        &self,
        thread: ThreadId,
        input: Vec<InputPart>,
        id: Option<String>,
        approved: Option<Approved>,
        waits_for: Option<MachineId>,
    ) -> Result<Queued> {
        let approved = approved.as_ref().map(json);
        let item = Queued {
            id: id.unwrap_or_else(|| new_id().to_string()),
            input,
            at: now_ms(),
            waits_for,
        };
        let row = (
            item.id.clone(),
            json(&item.input),
            item.at,
            waits_for.map(|m| m.to_string()),
        );
        let items = self
            .db
            .write(move |tx| {
                tx.execute(
                    "INSERT INTO queue (thread, id, input, at, approved, waits_for) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![thread.to_string(), row.0, row.1, row.2, approved, row.3],
                )?;
                queue_of(tx, thread)
            })
            .await?;
        self.publish_queue(thread, items);
        Ok(item)
    }

    pub(crate) async fn waiting_on(&self, machine: MachineId) -> Result<Vec<(ThreadId, String)>> {
        let mut first = vec![];
        for t in self.db.threads_on_machine(machine).await? {
            if self.busy(t.id).await || self.delivering(t.id).await {
                continue;
            }
            if let Some(q) = self
                .queued(t.id)
                .await
                .into_iter()
                .find(|q| q.waits_for == Some(machine))
            {
                first.push((t.id, q.id));
            }
        }
        Ok(first)
    }

    pub(crate) async fn computer_back(
        self: &Arc<Self>,
        machine: MachineId,
        first: Vec<(ThreadId, String)>,
    ) {
        match self.stop_waiting_for(machine).await {
            Ok(threads) => {
                for thread in threads {
                    self.publish_queue(thread, self.queued(thread).await);
                }
            }
            Err(e) => {
                tracing::warn!(%machine, "couldn't send the messages that waited for the computer: {e:#}");
                return;
            }
        }
        for (thread, id) in first {
            if let Err(e) = self.send_waited(thread, &id).await {
                tracing::warn!(%thread, "couldn't send a message that waited for the computer: {e:#}");
            }
        }
    }

    async fn stop_waiting_for(&self, machine: MachineId) -> Result<HashSet<ThreadId>> {
        self.db
            .write(move |tx| {
                tx.prepare(
                    "UPDATE queue SET waits_for = NULL WHERE waits_for = ?1 RETURNING thread",
                )?
                .query_map([machine.to_string()], |r| Ok(uuid(r.get(0)?)))?
                .collect::<rusqlite::Result<HashSet<_>>>()
            })
            .await
    }

    async fn send_waited(self: &Arc<Self>, thread: ThreadId, id: &str) -> Result<()> {
        if let Some((next, approved)) = self.take_queued(thread, Some(id)).await? {
            self.send_inner(thread, next.input, None, false, None, approved)
                .await?;
        }
        Ok(())
    }

    pub async fn first_send(&self, id: &str) -> bool {
        self.db.first_send(id, now_ms()).await.unwrap_or(true)
    }

    pub async fn unqueue(&self, thread: ThreadId, id: &str) -> Result<Option<Queued>> {
        Ok(self.take_queued(thread, Some(id)).await?.map(|(q, _)| q))
    }

    pub(crate) async fn send_next_queued(&self, thread: ThreadId) {
        if matches!(self.offline_computer(thread).await, Ok(Some(_)))
            || matches!(self.removed_computer(thread).await, Ok(Some(_)))
        {
            return;
        }
        let (next, approved) = match self.take_queued(thread, None).await {
            Ok(Some(next)) => next,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(%thread, "couldn't take the next queued message: {e:#}");
                return;
            }
        };
        let Some(hub) = self.me.upgrade() else {
            return;
        };
        tokio::spawn(async move {
            let _ = hub
                .send_inner(thread, next.input, None, false, None, approved)
                .await;
        });
    }

    pub async fn send(
        self: &Arc<Self>,
        thread: ThreadId,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
        queue: bool,
    ) -> Result<()> {
        self.send_once(thread, input, settings, queue, None)
            .await
            .map(|_| ())
    }

    pub async fn send_checked(
        self: &Arc<Self>,
        thread: ThreadId,
        input: Vec<InputPart>,
        queue: bool,
        approved: Option<Approved>,
    ) -> Result<()> {
        self.send_inner(thread, input, None, queue, None, approved)
            .await
            .map(|_| ())
    }

    pub fn send_once(
        self: &Arc<Self>,
        thread: ThreadId,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
        queue: bool,
        client_id: Option<String>,
    ) -> futures_util::future::BoxFuture<'_, Result<bool>> {
        self.send_inner(thread, input, settings, queue, client_id, None)
    }

    fn send_inner(
        self: &Arc<Self>,
        thread: ThreadId,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
        queue: bool,
        client_id: Option<String>,
        approved: Option<Approved>,
    ) -> futures_util::future::BoxFuture<'_, Result<bool>> {
        Box::pin(async move {
            if let Some(id) = &client_id
                && !self.first_send(id).await
            {
                return Ok(self.queued(thread).await.iter().any(|q| q.id == *id));
            }
            if !matches!(&input[..], [InputPart::Text { text }] if text == crate::schedule::COMPACT)
                && let Some(m) = self.machine_of(thread).await
            {
                self.used_beyond_compacting(m);
            }
            if let Some(m) = self.removed_computer(thread).await? {
                bail!(
                    "{} was removed from Corra, so this thread has nowhere to run",
                    m.name
                );
            }
            if let Some(m) = self.offline_computer(thread).await? {
                self.enqueue_checked(thread, input, client_id, approved, Some(m.id))
                    .await?;
                return Ok(true);
            }
            let status = self
                .db
                .thread(thread)
                .await
                .ok()
                .flatten()
                .map(|t| t.status);
            let delivering = self.delivering(thread).await;
            let busy = matches!(
                status,
                Some(ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting)
            );
            let starting =
                matches!(status, Some(ThreadStatus::Starting)) || self.is_starting(thread);
            if self.stopping(thread)
                || starting
                || (queue && (busy || delivering))
                || !self.claim_delivery(thread, queue)
            {
                self.enqueue_checked(thread, input, client_id, approved, None)
                    .await?;
                return Ok(true);
            }
            let first = self.unstarted(thread, &input).await.then(|| input.clone());
            let hub = self.clone();
            tokio::spawn(async move {
                if let Some(first) = &first {
                    hub.title_from_first(thread, first).await;
                }
                let delivered = hub.deliver_claimed(thread, input, settings, approved).await;
                if let (Ok(()), Some(first)) = (&delivered, &first) {
                    hub.name_thread(thread, first).await;
                }
                if let Err(e) = delivered {
                    hub.not_delivered(thread, client_id, &e).await;
                }
            });
            Ok(false)
        })
    }

    async fn not_delivered(&self, thread: ThreadId, client_id: Option<String>, e: &anyhow::Error) {
        self.hub_notice(thread, NoticeLevel::Error, format!("Couldn't send: {e:#}"))
            .await;
        let _ = self.set_thread_status(thread, ThreadStatus::Error).await;
        self.tell_follower_text(thread, &format!("couldn't take a message: {e:#}"))
            .await;
        if let Some(client_id) = client_id {
            self.publish(Outbound::Thread(
                thread,
                HubToApp::NotSent { thread, client_id },
            ));
        }
    }

    fn claim_delivery(&self, thread: ThreadId, only_if_free: bool) -> bool {
        let mut d = self.delivering.lock().unwrap();
        let n = d.entry(thread).or_default();
        if only_if_free && *n > 0 {
            return false;
        }
        *n += 1;
        true
    }

    fn release_delivery(&self, thread: ThreadId) {
        let mut d = self.delivering.lock().unwrap();
        if let Some(n) = d.get_mut(&thread) {
            *n -= 1;
            if *n == 0 {
                d.remove(&thread);
            }
        }
    }

    async fn deliver(
        self: &Arc<Self>,
        thread: ThreadId,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
        approved: Option<Approved>,
    ) -> Result<()> {
        self.claim_delivery(thread, false);
        self.deliver_claimed(thread, input, settings, approved)
            .await
    }

    async fn deliver_claimed(
        self: &Arc<Self>,
        thread: ThreadId,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
        approved: Option<Approved>,
    ) -> Result<()> {
        let id = new_id().to_string();
        let d = Delivery {
            thread,
            input,
            settings,
            at: now_ms(),
            approved,
        };
        let row = (
            id.clone(),
            json(&d.input),
            d.settings.as_ref().map(json),
            d.at,
            d.approved.as_ref().map(json),
        );
        let saved = self.db.write(move |c| {
            c.execute(
                "INSERT INTO deliveries (id, thread, input, settings, at, approved) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![row.0, thread.to_string(), row.1, row.2, row.3, row.4],
            )
        }).await;
        if let Err(e) = saved {
            self.release_delivery(thread);
            return Err(e);
        }
        self.deliver_tracked_claimed(id, d).await
    }

    async fn deliver_tracked(self: &Arc<Self>, id: String, d: Delivery) -> Result<()> {
        self.claim_delivery(d.thread, false);
        self.deliver_tracked_claimed(id, d).await
    }

    async fn deliver_tracked_claimed(self: &Arc<Self>, id: String, d: Delivery) -> Result<()> {
        let thread = d.thread;
        let r = self
            .deliver_now(thread, d.input, d.settings, Some(id.clone()), d.approved)
            .await;
        if r.is_err()
            && let Err(e) = self
                .db
                .write(move |c| c.execute("DELETE FROM deliveries WHERE id = ?1", [&id]))
                .await
        {
            tracing::warn!(%thread, "couldn't drop a message that failed to go: {e:#}");
        }
        self.release_delivery(thread);
        r
    }

    async fn reopen_to_deliver(
        &self,
        thread: ThreadId,
        settings: Option<AgentSettings>,
    ) -> Result<Thread> {
        let before = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if let Some(m) = before.machine {
            self.keep_thread_apart(&before, m).await?;
        }
        let changed = self
            .db
            .modify_thread(thread, move |t| {
                let unsettled = t.settled_at.take().is_some();
                if let Some(s) = &settings {
                    t.settings.merge(s);
                }
                unsettled || settings.is_some()
            })
            .await?;
        match changed {
            Some(t) => {
                self.publish_thread(&t);
                Ok(t)
            }
            None => self
                .db
                .thread(thread)
                .await?
                .ok_or_else(|| anyhow!("no such thread")),
        }
    }

    async fn deliver_now(
        self: &Arc<Self>,
        thread: ThreadId,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
        delivery: Option<String>,
        approved: Option<Approved>,
    ) -> Result<()> {
        let mut t = self.reopen_to_deliver(thread, settings.clone()).await?;
        if let Some(m) = t.machine
            && self.going_to_sleep(m)
        {
            self.set_thread_status(thread, ThreadStatus::Starting)
                .await?;
            self.wait_for_sleep(m).await;
        }
        if !t
            .machine
            .is_some_and(|m| self.runner_connected(m) && !self.runner_behind(m))
        {
            self.set_thread_status(thread, ThreadStatus::Starting)
                .await?;
        }
        let machine = self.ensure_machine(&mut t, approved.as_ref()).await?;
        self.github_recheck().await;
        self.current_runner(machine, t.project).await?;
        self.touch_machine(machine);
        let input = self.hand_over_copies(machine, thread, input).await?;
        if let Some(log) = self.take_setup_failed(t.project).await? {
            self.hub_notice(
                thread,
                NoticeLevel::Warning,
                format!("The machine's setup failed, so it may be missing tools. The end of its log:\n\n```\n{log}\n```"),
            ).await;
        }
        let p = self
            .db
            .project(t.project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        let tools = crate::tools::defs_for_async(self, &p).await;
        let given = self.project_env(&p).await;
        let context = self.runtime_context(&p, &given);
        let agent_env = {
            let mut env = self.agent_env_for_machine(t.agent, machine).await?;
            env.extend(given);
            env
        };
        let notes = self.launch_notes(thread).await?;
        let spec = StartSpec {
            thread,
            project: Some(t.project),
            agent: t.agent,
            cwd: t.cwd.clone(),
            extra_dirs: vec![],
            resume_session: t.session_id.clone(),
            settings: t.settings.clone(),
            next_seq: self.db.runner_seq(thread).await? + 1,
            tools,
            repos: p.repos.clone(),
            agent_env,
            fork_of: notes.fork_of,
            resume_at: notes.resume_at,
            context: Some(context),
            shared: Some(self.shared_session()),
            rules: p.rules.clone(),
            github_sign_in: p.trusted,
            images: self.db.held_images(thread).await?,
        };
        self.send_runner(
            machine,
            HubMsg::Prompt {
                spec: Box::new(spec),
                input,
                settings,
                delivery,
            },
        )?;
        self.now_live(machine, thread);
        Ok(())
    }

    pub(crate) async fn prepare_paired(
        &self,
        project: ProjectId,
        machine: MachineId,
    ) -> Result<()> {
        if self.makes_machine(machine).await || self.prepared(machine, project) {
            return Ok(());
        }
        let p = self
            .db
            .project(project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        self.prepare_setup(&p, machine).await?;
        self.mark_prepared(machine, project);
        Ok(())
    }

    pub async fn change_thread(
        self: &Arc<Self>,
        thread: ThreadId,
        c: super::ThreadChange,
    ) -> Result<()> {
        self.change_thread_at(thread, c, None).await
    }

    pub(crate) async fn change_thread_at(
        self: &Arc<Self>,
        thread: ThreadId,
        mut c: super::ThreadChange,
        at: Option<Hlc>,
    ) -> Result<()> {
        if c.settled == Some(false) || c.hidden == Some(false) {
            let t = self
                .db
                .thread(thread)
                .await?
                .ok_or_else(|| anyhow!("no such thread"))?;
            if let Some(m) = t.machine {
                self.keep_thread_apart(&t, m).await?;
            }
        }
        let settings = c.settings.take();
        if c.title.is_some() || c.pinned.is_some() || c.settled.is_some() || c.hidden.is_some() {
            let t = match self.db.apply_thread_change(thread, &c, at.clone()).await? {
                Applied::Changed { thread: t, fields } => Some((t, fields)),
                Applied::Unchanged(_) => None,
                Applied::Gone | Applied::Missing => bail!("no such thread"),
            };
            if let Some((t, fields)) = t {
                self.after_thread_change(thread, &c, &t, &fields).await;
            }
        }
        if let Some(s) = settings {
            self.update_settings_at(thread, s, at).await?;
        }
        Ok(())
    }

    async fn after_thread_change(
        self: &Arc<Self>,
        thread: ThreadId,
        c: &super::ThreadChange,
        t: &Thread,
        fields: &[String],
    ) {
        let changed = |field: &str| fields.iter().any(|f| f == field);
        if changed("hidden") && c.hidden == Some(true) {
            crate::reminders::clear_thread(self, thread).await;
        }
        self.publish_thread(t);
        if changed("settled") || changed("hidden") {
            self.github_recheck().await;
        }
        if (changed("settled") && c.settled == Some(true))
            || (changed("hidden") && c.hidden == Some(true))
        {
            let hub = self.clone();
            tokio::spawn(async move {
                crate::lifecycle::retire_thread_ephemeral(&hub, thread).await;
            });
        }
    }

    pub async fn update_settings(&self, thread: ThreadId, settings: AgentSettings) -> Result<()> {
        self.update_settings_at(thread, settings, None).await
    }

    async fn update_settings_at(
        &self,
        thread: ThreadId,
        settings: AgentSettings,
        at: Option<Hlc>,
    ) -> Result<()> {
        let change = super::ThreadChange {
            settings: Some(settings.clone()),
            ..Default::default()
        };
        let applied = self.db.apply_thread_change(thread, &change, at).await?;
        let t = match applied {
            Applied::Changed { thread: t, .. } => t,
            Applied::Unchanged(_) => return Ok(()),
            Applied::Gone | Applied::Missing => bail!("no such thread"),
        };
        self.publish_thread(&t);
        if let Some(m) = t.machine
            && self.session_on(m, thread) == Session::Live
        {
            self.send_runner(m, HubMsg::Settings { thread, settings })?;
        }
        Ok(())
    }

    pub async fn machine_for_thread(&self, thread: ThreadId) -> Result<(Thread, MachineId)> {
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let m = t
            .machine
            .ok_or_else(|| anyhow!("This thread has no machine yet."))?;
        if self.runner_connected(m) {
            return Ok((t, m));
        }
        let Some(machine) = self.db.machine(m).await? else {
            bail!("This thread's machine is gone. Send a message to carry on on a new one.");
        };
        if !self.makes_machine(m).await {
            bail!("{} is offline.", machine.name);
        }
        match machine.status {
            MachineStatus::Asleep => {
                bail!("This thread's machine is asleep. Send a message to wake it.")
            }
            MachineStatus::Creating => {
                bail!("This thread's machine is starting. Try again in a moment.")
            }
            MachineStatus::Connected | MachineStatus::Offline => {
                bail!("This thread's machine isn't answering. Try again in a moment.")
            }
            MachineStatus::Destroying | MachineStatus::Destroyed | MachineStatus::Failed => {
                bail!("This thread's machine is gone. Send a message to carry on on a new one.")
            }
        }
    }

    pub async fn machine_for_upload(self: &Arc<Self>, thread: ThreadId) -> Result<MachineId> {
        let mut t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if let Some(m) = t.machine
            && self.going_to_sleep(m)
        {
            self.wait_for_sleep(m).await;
        }
        let m = self.ensure_machine(&mut t, None).await?;
        self.touch_machine(m);
        Ok(m)
    }

    pub async fn sweep_hidden(self: &Arc<Self>, now: i64) -> Result<usize> {
        let Some(days) = self.retention_days() else {
            return Ok(0);
        };
        let threads = self.db.threads().await?;
        let needed: HashSet<ThreadId> = self.db.read(move |c| {
            c.prepare("SELECT fork_thread FROM threads WHERE session_id IS NULL AND fork_thread IS NOT NULL")?
                .query_map([], |r| Ok(uuid(r.get(0)?)))?
                .collect()
        }).await?;
        let mut n = 0;
        for t in threads {
            let old = t.hidden_at.is_some_and(|at| now - at > days * 86_400_000);
            if old
                && t.pinned_at.is_none()
                && !needed.contains(&t.id)
                && self.db.thread(t.id).await?.is_some()
            {
                self.delete_thread(t.id).await?;
                n += 1;
            }
        }
        Ok(n)
    }

    pub async fn delete_thread(self: &Arc<Self>, thread: ThreadId) -> Result<()> {
        self.delete_thread_at(thread, None).await
    }

    pub(crate) async fn delete_thread_at(
        self: &Arc<Self>,
        thread: ThreadId,
        at: Option<Hlc>,
    ) -> Result<()> {
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if t.hidden_at.is_none() {
            bail!("move the thread to the trash first");
        }
        self.delete_with_nested_at(&t, at).await
    }

    pub(crate) async fn delete_with_nested(self: &Arc<Self>, t: &Thread) -> Result<()> {
        self.delete_with_nested_at(t, None).await
    }

    async fn delete_with_nested_at(self: &Arc<Self>, t: &Thread, at: Option<Hlc>) -> Result<()> {
        let mut gone: Vec<Thread> = self
            .db
            .threads()
            .await?
            .into_iter()
            .filter(|n| n.nested && n.started_by == Some(t.id))
            .collect();
        gone.push(t.clone());
        let own_root = match t.started_by {
            Some(s) => self.db.thread(s).await?.map(|s| s.cwd),
            None => None,
        };
        let removals = gone.iter().map(|n| {
            let root = if n.id == t.id {
                own_root.clone()
            } else {
                Some(t.cwd.clone())
            };
            async move {
                self.stop_live(n);
                let (Some(w), Some(root)) = (&n.worktree, root) else {
                    return;
                };
                let Some(machine) = n.machine.filter(|m| self.runner_connected(*m)) else {
                    return;
                };
                if let Err(e) = self.remove_worktree(machine, &root, w, false).await {
                    tracing::info!(thread = %n.id, "kept a deleted thread's worktree: {e:#}");
                }
            }
        });
        futures_util::future::join_all(removals).await;
        for n in &gone {
            self.discard_thread_at(n, at.clone()).await?;
        }
        Ok(())
    }

    pub(crate) async fn remove_worktree(
        &self,
        machine: MachineId,
        root: &str,
        w: &Worktree,
        discard: bool,
    ) -> Result<serde_json::Value> {
        self.runner_request_timeout(
            machine,
            RunnerRequest::WorktreeRemove {
                cwd: root.to_string(),
                dest: w.path.clone(),
                branch: w.branch.clone(),
                delete_branch: discard,
                force: discard,
            },
            Duration::from_secs(60),
        )
        .await
    }

    async fn discard_thread_at(self: &Arc<Self>, t: &Thread, at: Option<Hlc>) -> Result<()> {
        crate::reminders::clear_thread(self, t.id).await;
        self.stop_live(t);
        self.cleanup_uploads(t);
        crate::lifecycle::retire_thread_ephemeral(self, t.id).await;
        self.remove_thread_at(t.id, at).await
    }

    pub(crate) fn cleanup_uploads(&self, t: &Thread) {
        if let Some(m) = t.machine
            && self.runner_connected(m)
        {
            let _ = self.send_runner(m, HubMsg::CleanupUploads { thread: t.id });
        }
    }

    pub async fn auto_settle(&self, now: i64) -> Result<usize> {
        let Some(days) = self.auto_settle_days() else {
            return Ok(0);
        };
        let cutoff = days * 86_400_000;
        let mut n = 0;
        for t in self.db.threads().await? {
            if t.hidden_at.is_some()
                || t.settled_at.is_some()
                || t.pinned_at.is_some()
                || t.status != ThreadStatus::Idle
                || self.delivering(t.id).await
                || !self.queued(t.id).await.is_empty()
            {
                continue;
            }
            if now - t.updated_at >= cutoff
                && let Some(t) = self
                    .db
                    .modify_thread(t.id, move |t| {
                        let idle = t.settled_at.is_none()
                            && t.pinned_at.is_none()
                            && t.hidden_at.is_none()
                            && t.status == ThreadStatus::Idle;
                        if idle {
                            t.settled_at = Some(now);
                        }
                        idle
                    })
                    .await?
            {
                self.publish_thread(&t);
                n += 1;
            }
        }
        if n > 0 {
            self.github_recheck().await;
        }
        Ok(n)
    }

    pub async fn remove_thread(&self, thread: ThreadId) -> Result<()> {
        self.remove_thread_at(thread, None).await
    }

    async fn remove_thread_at(&self, thread: ThreadId, at: Option<Hlc>) -> Result<()> {
        if let Some((waiter, text)) = self.member_deleted(thread).await {
            self.say_to(thread, waiter, text).await;
        }
        crate::phone::turn_ended(self, thread).await;
        self.close_tunnels(crate::tunnels::tunnels().release_thread(thread));
        self.db.delete_thread_at(thread, at).await?;
        self.stop_ended(thread);
        self.start_ended(thread);
        self.live_status.lock().unwrap().remove(&thread);
        self.working.lock().unwrap().remove(&thread);
        self.publish(Outbound::All(HubToApp::ThreadRemoved { thread }));
        self.github_recheck().await;
        Ok(())
    }

    pub async fn fork_thread(
        self: &Arc<Self>,
        thread: ThreadId,
        turn: Option<String>,
    ) -> Result<Thread> {
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let session = t
            .session_id
            .clone()
            .ok_or_else(|| anyhow!("this thread hasn't started a session yet"))?;
        let marks = self.db.turn_marks(thread).await?;
        let (seq, anchor) = turn_end(&marks, turn.as_deref())
            .ok_or_else(|| anyhow!("that turn hasn't finished"))?;
        let now = now_ms();
        let n = Thread {
            id: new_id(),
            title: format!("{} (fork)", t.title.trim_end_matches(" (fork)")),
            session_id: None,
            status: ThreadStatus::Idle,
            last_seq: 0,
            last_reply_seq: 0,
            seen_seq: 0,
            created_at: now,
            updated_at: now,
            pinned_at: None,
            settled_at: None,
            hidden_at: None,
            started_by: None,
            nested: false,
            worktree: None,
            ..t.clone()
        };
        self.thread_ready(thread).await?;
        let n = self.admit_thread(n, None).await?;
        self.db.copy_events(thread, n.id, seq).await?;
        let fork_id = n.id;
        self.db.write(move |c| -> rusqlite::Result<()> {
            let changed = c.execute(
                "UPDATE threads SET fork_session = ?2, fork_message = ?3, fork_thread = ?4 WHERE id = ?1",
                params![fork_id.to_string(), session, anchor, thread.to_string()],
            )?;
            if changed > 0 {
                corra_core::changes::note(
                    c,
                    corra_core::changes::ChangeKind::Thread,
                    fork_id,
                )?;
            }
            Ok(())
        }).await?;
        let n = self
            .db
            .thread(n.id)
            .await?
            .ok_or_else(|| anyhow!("fork failed"))?;
        self.publish_thread(&n);
        Ok(n)
    }

    pub async fn rewind_point(
        &self,
        thread: ThreadId,
        turn: &str,
    ) -> Result<(i64, Option<String>, Vec<String>)> {
        let marks = self.db.turn_marks(thread).await?;
        let (seq, anchor) =
            turn_before(&marks, turn).ok_or_else(|| anyhow!("can't rewind to that turn"))?;
        let turns = marks
            .iter()
            .filter(|e| e.seq > seq)
            .filter_map(|e| match &e.event {
                Event::TurnStarted { turn, .. } => Some(turn.clone()),
                _ => None,
            })
            .collect();
        Ok((seq, anchor, turns))
    }

    pub async fn rewind_thread(self: &Arc<Self>, thread: ThreadId, turn: String) -> Result<()> {
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if matches!(
            t.status,
            ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
        ) {
            bail!("stop the agent first");
        }
        let (seq, anchor, turns) = self.rewind_point(thread, &turn).await?;
        let mut t = t;
        let machine = match t.machine {
            Some(m) if self.runner_connected(m) => m,
            _ => self.ensure_machine(&mut t, None).await?,
        };
        self.stop_session(machine, thread).await;
        self.runner_request_timeout(
            machine,
            RunnerRequest::Rewind {
                cwd: t.cwd.clone(),
                thread,
                turn: turn.clone(),
                turns,
            },
            Duration::from_secs(60),
        )
        .await?;
        self.db.delete_events_after(thread, seq).await?;
        match anchor {
            Some(a) => self.set_resume_at(thread, &a).await?,
            None => {
                self.db
                    .modify_thread(thread, move |t| t.session_id.take().is_some())
                    .await?;
            }
        }
        if let Some(t2) = self.db.thread(thread).await? {
            self.publish_thread(&t2);
        }
        self.publish(Outbound::All(HubToApp::Reset { thread }));
        Ok(())
    }
}

fn turn_end(events: &[StoredEvent], turn: Option<&str>) -> Option<(i64, Option<String>)> {
    events.iter().rev().find_map(|e| match &e.event {
        Event::TurnCompleted {
            turn: t, anchor, ..
        } if turn.is_none() || turn == Some(t.as_str()) => Some((e.seq, anchor.clone())),
        _ => None,
    })
}

fn turn_before(events: &[StoredEvent], turn: &str) -> Option<(i64, Option<String>)> {
    let start = events
        .iter()
        .find(|e| matches!(&e.event, Event::TurnStarted { turn: t, .. } if t == turn))?
        .seq;
    let prev = events.iter().rev().find_map(|e| match &e.event {
        Event::TurnCompleted { anchor, .. } if e.seq < start => Some(anchor.clone()),
        _ => None,
    });
    Some((start - 1, prev.flatten()))
}

pub struct LaunchNotes {
    pub fork_of: Option<ForkSource>,
    pub resume_at: Option<String>,
}

impl Hub {
    pub async fn launch_notes(&self, thread: ThreadId) -> Result<LaunchNotes> {
        self.db.read(move |c| {
            c.query_row(
                "SELECT fork_session, fork_message, fork_thread, resume_at FROM threads WHERE id = ?1",
                [thread.to_string()],
                |r| {
                    let fork_of = match r.get::<_, Option<String>>(0)? {
                        Some(session) => Some(ForkSource {
                            session,
                            at_message: r.get(1)?,
                            thread: opt_uuid(r.get(2)?),
                        }),
                        None => None,
                    };
                    Ok(LaunchNotes {
                        fork_of,
                        resume_at: r.get(3)?,
                    })
                },
            )
        }).await
    }

    pub async fn set_resume_at(&self, thread: ThreadId, message: &str) -> Result<()> {
        let message = message.to_string();
        self.db
            .write(move |c| -> rusqlite::Result<()> {
                let changed = c.execute(
                    "UPDATE threads SET resume_at = ?2 WHERE id = ?1",
                    params![thread.to_string(), message],
                )?;
                if changed > 0 {
                    corra_core::changes::note(c, corra_core::changes::ChangeKind::Thread, thread)?;
                }
                Ok(())
            })
            .await
    }
    fn is_pk_conflict(err: &anyhow::Error) -> bool {
        err.downcast_ref::<rusqlite::Error>().is_some_and(|e| {
            matches!(
                e,
                rusqlite::Error::SqliteFailure(f, _)
                    if f.code == rusqlite::ErrorCode::ConstraintViolation
                        && matches!(
                            f.extended_code,
                            rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY
                                | rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
                        )
            )
        })
    }
}

fn row_queued(r: &rusqlite::Row) -> rusqlite::Result<Queued> {
    Ok(Queued {
        id: r.get(0)?,
        input: from_json(1, r.get(1)?)?,
        at: r.get(2)?,
        waits_for: opt_uuid(r.get(3)?),
    })
}

fn queue_of(c: &rusqlite::Connection, thread: ThreadId) -> rusqlite::Result<Vec<Queued>> {
    c.prepare("SELECT id, input, at, waits_for FROM queue WHERE thread = ?1 ORDER BY seq")?
        .query_map([thread.to_string()], row_queued)?
        .readable("a thread's queue")
}
