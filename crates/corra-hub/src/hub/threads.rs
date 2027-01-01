use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::app::HubToApp;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;

use rusqlite::{OptionalExtension, params};

use super::moving::{free_lock_of, lock_of};
use super::runner::{NoAnswer, Session};
use super::{Hub, Outbound, title_from};
use corra_core::clock::Hlc;
use corra_core::threads::Applied;
use corra_core::{Readable, from_json, opt_uuid, uuid};
use messages::{By, Take};

mod fitting;
mod landing;
mod messages;
mod rehome;
mod stopping;
mod titles;
mod window;

pub(crate) use landing::Landing;
pub use landing::{Approved, UploadTarget};
use messages::Accepted;
pub use messages::Delivery;
pub use stopping::Press;
pub(crate) use stopping::Pressed;
pub use window::{TAIL_MAX_EVENTS, slim_events};

const STRAY_AFTER_MS: i64 = 60_000;
const MACHINES_PER_MESSAGE: i64 = 3;
const TIME_TO_UNDO: Duration = Duration::from_secs(15);
pub(super) const AGENT_GONE: &str = "The agent was cut off mid-turn. Send a message to carry on.";

pub enum Cwd {
    Project,
    Picked(String),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Fresh {
    pub max_hours: Option<u32>,
    pub server: Option<ServerId>,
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
    pub started_in: Option<String>,
    pub nested: bool,
    pub worktree: Option<Worktree>,
    pub carried: Vec<corra_proto::settings::Change>,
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
            started_in: None,
            nested: false,
            worktree: None,
            carried: vec![],
        }
    }
}

pub(crate) fn in_trash_for_good(t: &Thread, now: i64) -> bool {
    t.hidden_at
        .is_some_and(|at| now - at >= TIME_TO_UNDO.as_millis() as i64)
}

fn maybe_stray(c: &rusqlite::Connection, quiet_since: i64) -> rusqlite::Result<Vec<Thread>> {
    let ids = c
        .prepare(
            "SELECT id FROM threads WHERE updated_at <= ?1
                AND (status IN ('starting', 'running', 'waiting')
                     OR status = 'idle' AND id IN (SELECT thread FROM queue))",
        )?
        .query_map([quiet_since], |r| Ok(uuid(r.get(0)?)))?
        .collect::<rusqlite::Result<Vec<ThreadId>>>()?;
    let found = ids.into_iter().map(|id| corra_core::threads::thread(c, id));
    found.filter_map(Result::transpose).collect()
}

struct Waiting {
    id: String,
    may_go: bool,
}

enum Go {
    On(u64),
    Went,
    After(String, Delivery),
}

struct Forked {
    thread: ThreadId,
    session: String,
    seq: i64,
    anchor: Option<String>,
    since: i64,
}

impl Hub {
    pub async fn mark_seen(&self, thread: ThreadId, seq: i64) -> Result<()> {
        if self.db.mark_seen(thread, seq).await? {
            self.publish_thread(thread).await;
        }
        Ok(())
    }

    pub async fn mark_unread(&self, thread: ThreadId) -> Result<()> {
        if self.db.mark_unread(thread).await? {
            self.publish_thread(thread).await;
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

    pub async fn delivering(&self, thread: ThreadId) -> bool {
        self.handing_over(thread) || self.delivery_recorded(thread).await
    }

    pub(crate) async fn on_their_way(&self, thread: ThreadId) -> Result<Vec<String>> {
        self.db
            .read(move |c| {
                c.prepare("SELECT id FROM deliveries WHERE thread = ?1 ORDER BY at")?
                    .query_map([thread.to_string()], |r| r.get(0))?
                    .collect()
            })
            .await
    }

    fn publish_taken_back(&self, thread: ThreadId, messages: Vec<String>) {
        if !messages.is_empty() {
            self.publish(Outbound::Thread(
                thread,
                HubToApp::TakenBack { thread, messages },
            ));
        }
    }

    async fn delivery_recorded(&self, thread: ThreadId) -> bool {
        self.db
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
                true
            })
    }

    pub async fn start_pending(&self, t: &Thread) -> Result<bool> {
        Ok(t.status == ThreadStatus::Starting
            && self.delivering.lock().unwrap().contains_key(&t.id)
            && self.db.open_turn(t.id).await?.is_none())
    }

    pub(super) async fn starts_unknown_to_runner(&self, thread: ThreadId) -> Result<bool> {
        if self.unhanded_of(thread).is_empty() || self.db.open_turn(thread).await?.is_some() {
            return Ok(false);
        }
        Ok(self
            .db
            .thread(thread)
            .await?
            .is_some_and(|t| t.status == ThreadStatus::Starting))
    }

    pub async fn deliveries(&self) -> Vec<(String, Delivery)> {
        let found = self
            .db
            .read(move |c| {
                c.prepare("SELECT id, thread, input, at, approved FROM deliveries ORDER BY rowid")?
                    .query_map([], |r| {
                        Ok((
                            r.get(0)?,
                            Delivery {
                                thread: uuid(r.get(1)?),
                                input: from_json(2, r.get(2)?)?,
                                at: r.get(3)?,
                                approved: r
                                    .get::<_, Option<String>>(4)?
                                    .map(|s| from_json(4, s))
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
        self.handed.lock().unwrap().remove(delivery);
        let id = delivery.to_string();
        let taken = self
            .db
            .write(move |tx| -> rusqlite::Result<()> {
                super::notes::read(tx, &id)?;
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
        let mut here = vec![];
        for (id, d) in self.deliveries().await {
            if self.machine_of(d.thread).await == Some(machine) {
                here.push((id, d));
            }
        }
        self.redeliver(here);
    }

    async fn untaken_on(&self, machine: MachineId) -> Vec<(String, Delivery)> {
        let mut untaken = vec![];
        for (id, d) in self.deliveries().await {
            let going = self.unhanded.lock().unwrap().contains_key(&id);
            if !going && self.machine_of(d.thread).await == Some(machine) {
                untaken.push((id, d));
            }
        }
        untaken
    }

    pub(crate) async fn redeliver_untaken(self: &Arc<Self>, machine: MachineId) {
        self.redeliver(self.untaken_on(machine).await);
    }

    pub(crate) async fn redeliver_after_loss(self: &Arc<Self>, machine: MachineId) {
        let mut again = vec![];
        for (id, d) in self.untaken_on(machine).await {
            match self.cost_a_machine(&id).await {
                Ok(true) => {
                    let e = anyhow!(
                        "{MACHINES_PER_MESSAGE} machines in a row stopped before the agent took this message, so Corra won't start another for it. Send it again to try once more."
                    );
                    self.give_up(id, d, &e).await;
                }
                Ok(false) => again.push((id, d)),
                Err(e) => {
                    tracing::warn!(thread = %d.thread, "couldn't count what a message cost, so it waits: {e:#}");
                }
            }
        }
        self.redeliver(again);
    }

    async fn cost_a_machine(&self, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.db
            .write(move |c| -> rusqlite::Result<bool> {
                let lost: Option<i64> = c
                    .query_row(
                        "UPDATE deliveries SET machines_lost = machines_lost + 1 WHERE id = ?1 RETURNING machines_lost",
                        [&id],
                        |r| r.get(0),
                    )
                    .optional()?;
                let spent = lost.is_some_and(|n| n >= MACHINES_PER_MESSAGE);
                if spent {
                    c.execute("DELETE FROM deliveries WHERE id = ?1", [&id])?;
                }
                Ok(spent)
            })
            .await
    }

    async fn give_up(&self, id: String, d: Delivery, e: &anyhow::Error) {
        let from_app = !self.sent_by_thread(d.thread, &id).await;
        self.not_delivered(d.thread, from_app.then_some(id), d.input, e)
            .await;
    }

    pub async fn redeliver_left(self: &Arc<Self>) {
        let mut left = vec![];
        for (id, d) in self.deliveries().await {
            let going = self.unhanded.lock().unwrap().contains_key(&id);
            let handed = self.handed.lock().unwrap().contains_key(&id);
            if !going && !handed {
                left.push((id, d));
            }
        }
        self.redeliver(left);
    }

    pub(crate) async fn machine_of(&self, thread: ThreadId) -> Option<MachineId> {
        self.db
            .thread(thread)
            .await
            .ok()
            .flatten()
            .and_then(|t| t.machine)
    }

    fn redeliver(self: &Arc<Self>, deliveries: Vec<(String, Delivery)>) {
        let mut of_threads: HashMap<ThreadId, Vec<(String, Delivery)>> = HashMap::new();
        for (id, d) in deliveries {
            self.claim_delivery(d.thread);
            self.unhanded.lock().unwrap().insert(id.clone(), d.thread);
            of_threads.entry(d.thread).or_default().push((id, d));
        }
        for in_order in of_threads.into_values() {
            let hub = self.clone();
            tokio::spawn(async move {
                for (id, d) in in_order {
                    let _unhanded = Unhanded {
                        hub: &hub,
                        id: id.clone(),
                    };
                    if let Err(e) = hub.deliver_tracked_claimed(id.clone(), d.clone()).await {
                        hub.give_up(id, d, &e).await;
                    }
                }
            });
        }
    }

    async fn sent_by_thread(&self, thread: ThreadId, message: &str) -> bool {
        let message = message.to_string();
        self.db
            .read(move |c| {
                crate::search::index::sent_by_thread(c, &thread.to_string(), Some(&message))
            })
            .await
            .unwrap_or(false)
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
        for t in self
            .db
            .read(move |c| maybe_stray(c, now - STRAY_AFTER_MS))
            .await?
        {
            if self.delivering(t.id).await {
                continue;
            }
            match t.status {
                ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting => {
                    let gone = match t.machine.map(|m| self.session_on(m, t.id)) {
                        Some(Session::Live | Session::Unknown) => false,
                        Some(Session::Gone) => true,
                        Some(Session::NoRunner) | None => {
                            t.status == ThreadStatus::Starting || self.computer_removed(&t).await?
                        }
                    };
                    if gone {
                        self.runner_status_from(t.id, Some(t.status), ThreadStatus::Idle)
                            .await?;
                    }
                }
                ThreadStatus::Idle => self.send_left_queued(t.id).await?,
                ThreadStatus::Error => {}
            }
        }
        Ok(())
    }

    async fn computer_removed(&self, t: &Thread) -> Result<bool> {
        let machine = match t.machine {
            Some(m) => self.db.machine(m).await?,
            None => None,
        };
        let Some(computer) = machine.filter(|m| {
            let provider = self.providers.get(&m.provider);
            provider.is_some_and(|p| !p.creates_machines())
        }) else {
            return Ok(false);
        };
        crate::phone::turn_ended(self, t.id).await;
        Ok(computer.status == MachineStatus::Destroyed)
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
            if matches!(status, ThreadStatus::Idle | ThreadStatus::Error) {
                self.clear_stopping(thread);
            }
            self.publish_thread(t.id).await;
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
            if matches!(status, ThreadStatus::Idle | ThreadStatus::Error) {
                self.clear_stopping(thread);
            }
            self.publish_thread(t.id).await;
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
        self.create_with_input(n, input, None).await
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
        let tid = client_thread(&cid).map_err(anyhow::Error::msg)?;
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
        let t = match self.create_with_input(n, input, Some(key)).await {
            Ok(t) => t,
            Err(e) if Self::is_pk_conflict(&e) => {
                if let Some(existing) = self.db.thread(tid).await? {
                    return Ok(existing);
                }
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        Ok(t)
    }

    async fn create_with_input(
        self: &Arc<Self>,
        n: NewThread,
        input: Vec<InputPart>,
        key: Option<String>,
    ) -> Result<Thread> {
        let fresh = n.fresh;
        let (t, notices) = self.new_thread_row(n, &input).await?;
        let initial = Delivery {
            thread: t.id,
            input,
            approved: None,
            at: t.created_at,
        };
        let t = self.admit_with(t, fresh, Some(initial), key, false).await?;
        self.tell_fitted(t.id, &notices).await;
        Ok(t)
    }

    pub async fn add_thread(self: &Arc<Self>, n: NewThread, input: &[InputPart]) -> Result<Thread> {
        Ok(self.add_thread_with(n, input, false).await?.0)
    }

    pub(crate) async fn add_thread_with(
        self: &Arc<Self>,
        n: NewThread,
        input: &[InputPart],
        locked: bool,
    ) -> Result<(Thread, Vec<String>)> {
        let fresh = n.fresh;
        let (t, notices) = self.new_thread_row(n, input).await?;
        let t = self.admit_thread_with(t, fresh, locked).await?;
        self.tell_fitted(t.id, &notices).await;
        Ok((t, notices))
    }

    async fn new_thread_row(
        &self,
        n: NewThread,
        input: &[InputPart],
    ) -> Result<(Thread, Vec<String>)> {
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
                account: self.still_there(n.agent, k.settings.account).await,
                ..k.settings
            },
            None => Self::project_defaults(&p, n.agent),
        };
        settings.merge(&n.settings);
        let fitted = self.fit_after(n.agent, settings, n.carried, None).await?;
        let notices = fitted.notices();
        let settings = fitted.settings;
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
            started_in: n.started_in,
            nested: n.nested,
            worktree: n.worktree,
        };
        Ok((t, notices))
    }

    pub(crate) async fn admit_thread(
        self: &Arc<Self>,
        t: Thread,
        fresh: Option<Fresh>,
    ) -> Result<Thread> {
        self.admit_thread_with(t, fresh, false).await
    }

    async fn admit_thread_with(
        self: &Arc<Self>,
        t: Thread,
        fresh: Option<Fresh>,
        locked: bool,
    ) -> Result<Thread> {
        self.admit_with(t, fresh, None, None, locked).await
    }

    async fn assign_machine_for_admit<'a>(
        self: &'a Arc<Self>,
        t: &mut Thread,
        p: &Project,
        fresh: Option<Fresh>,
        locked: bool,
    ) -> Result<Option<tokio::sync::MutexGuard<'a, ()>>> {
        match fresh {
            Some(f) => {
                let (m, guard) = if locked {
                    (
                        self.providers
                            .reserve_ephemeral_held(self, p, t.id, f)
                            .await?,
                        None,
                    )
                } else {
                    let (m, guard) = self.providers.reserve_ephemeral(self, p, t.id, f).await?;
                    (m, Some(guard))
                };
                t.machine = Some(m.id);
                Ok(guard)
            }
            None => {
                t.machine = t.machine.or(p.default_machine);
                if let Some(m) = t.machine {
                    self.keep_apart(p.id, p.trusted, m).await?;
                }
                Ok(None)
            }
        }
    }

    async fn admit_with(
        self: &Arc<Self>,
        mut t: Thread,
        fresh: Option<Fresh>,
        initial: Option<Delivery>,
        key: Option<String>,
        locked: bool,
    ) -> Result<Thread> {
        let p = self.project_of(&t).await?;
        let _reserving = self
            .assign_machine_for_admit(&mut t, &p, fresh, locked)
            .await?;
        let waits_for = if initial.is_some() && fresh.is_none() {
            match self.landing(t.machine).await? {
                Landing::Own(m) if self.offline_paired(&m) => Some(m.id),
                Landing::Own(_) | Landing::Fresh(_) | Landing::Project => None,
            }
        } else {
            None
        };
        if waits_for.is_some() || initial.as_ref().is_some_and(|d| d.input.is_empty()) {
            t.status = ThreadStatus::Idle;
        }
        let saved = self
            .db
            .insert_thread_with(&t, move |tx| {
                if let Some(key) = key {
                    tx.execute(
                        "INSERT INTO client_sends (id, at) VALUES (?1, ?2)",
                        params![key, now_ms()],
                    )?;
                }
                initial
                    .filter(|d| !d.input.is_empty())
                    .map(|d| {
                        super::access::note_user_wrote(tx, d.thread)?;
                        let id = d.thread.to_string();
                        d.accept(tx, Some(id), false, waits_for.is_some(), waits_for, true)
                    })
                    .transpose()
                    .map_err(Into::into)
            })
            .await;
        let saved = match saved {
            Ok(saved) => saved,
            Err(e) => {
                if fresh.is_some()
                    && let Some(m) = t.machine
                {
                    self.forget_setup_locks_for_machine(m);
                    if let Err(e) = self
                        .db
                        .retire_machine(m, &super::hash_token(&super::new_token("removed")))
                        .await
                    {
                        tracing::warn!(machine = %m, "couldn't drop a temporary machine no thread took: {e:#}");
                    }
                    self.publish_machine(m).await;
                }
                return Err(e);
            }
        };
        self.publish_thread(t.id).await;
        self.back_already(waits_for);
        match saved {
            Some(Accepted::Now(id, d, _)) => drop(self.dispatch(id, d, None)),
            Some(saved @ (Accepted::Duplicate(_) | Accepted::Queued)) => {
                self.accepted(t.id, saved).await;
            }
            None => {}
        }
        self.github_recheck().await;
        Ok(t)
    }

    pub async fn start_thread(
        self: &Arc<Self>,
        t: &Thread,
        input: Vec<InputPart>,
        approved: Option<Approved>,
    ) -> Result<()> {
        let thread = t.id;
        let _guard = lock_of(&self.sends, thread).await;
        let waits_for = self.offline_computer(thread).await?.map(|m| m.id);
        let d = Delivery {
            thread,
            input,
            approved,
            at: now_ms(),
        };
        let saved = self
            .db
            .write(move |tx| d.accept(tx, None, true, waits_for.is_some(), waits_for, true))
            .await?;
        if self.accepted(thread, saved).await {
            self.set_thread_status(thread, ThreadStatus::Idle).await?;
        }
        self.back_already(waits_for);
        Ok(())
    }
}

impl Hub {
    pub(crate) fn project_defaults(p: &Project, agent: AgentKind) -> AgentSettings {
        if agent == AgentKind::Claude {
            AgentSettings {
                permission_mode: None,
                ..p.settings.clone()
            }
        } else {
            AgentSettings::default()
        }
    }

    pub async fn busy(&self, thread: ThreadId) -> bool {
        let Ok(Some(t)) = self.db.thread(thread).await else {
            return false;
        };
        matches!(
            t.status,
            ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
        )
    }

    pub(crate) async fn computer_back(self: &Arc<Self>, machine: MachineId) {
        let waited = match self.stop_waiting_for(machine).await {
            Ok(waited) => waited,
            Err(e) => {
                tracing::warn!(%machine, "couldn't send the messages that waited for the computer: {e:#}");
                return;
            }
        };
        for thread in waited.keys() {
            self.publish_queue(*thread).await;
        }
        for (thread, first) in waited {
            if let Err(e) = self.promote_waited(thread, &first).await {
                tracing::warn!(%thread, "couldn't send a message that waited for the computer: {e:#}");
            }
            self.send_what_waited_for_the_start(thread);
        }
    }

    async fn promote_waited(self: &Arc<Self>, thread: ThreadId, first: &str) -> Result<()> {
        let held = self.db.last_outcome(thread).await? == Some(TurnOutcome::Failed);
        self.promote_queued(thread, held.then_some(first)).await
    }

    fn back_already(self: &Arc<Self>, waits_for: Option<MachineId>) {
        if let Some(machine) = waits_for.filter(|m| self.runner_connected(*m)) {
            let hub = self.clone();
            tokio::spawn(async move { hub.computer_back(machine).await });
        }
    }

    async fn stop_waiting_for(&self, machine: MachineId) -> Result<HashMap<ThreadId, String>> {
        self.db
            .write(move |tx| -> rusqlite::Result<_> {
                let waited = tx
                    .prepare(
                        "SELECT thread, id FROM queue q
                          WHERE waits_for = ?1
                             OR (for_this_turn = 1 AND EXISTS (SELECT 1 FROM queue w WHERE w.thread = q.thread AND w.waits_for = ?1))
                          ORDER BY seq DESC",
                    )?
                    .query_map([machine.to_string()], |r| Ok((uuid(r.get(0)?), r.get(1)?)))?
                    .collect::<rusqlite::Result<HashMap<_, _>>>()?;
                tx.execute(
                    "UPDATE queue SET waits_for = NULL WHERE waits_for = ?1",
                    [machine.to_string()],
                )?;
                Ok(waited)
            })
            .await
    }

    async fn wait_for_computer(
        self: &Arc<Self>,
        thread: ThreadId,
        machine: MachineId,
    ) -> Result<()> {
        let waiting = self
            .db
            .write(move |c| {
                c.execute(
                    "UPDATE queue SET waits_for = ?1 WHERE thread = ?2 AND waits_for IS NULL",
                    params![machine.to_string(), thread.to_string()],
                )
            })
            .await?;
        if waiting > 0 {
            self.publish_queue(thread).await;
            self.back_already(Some(machine));
        }
        Ok(())
    }

    async fn promote_queued(self: &Arc<Self>, thread: ThreadId, id: Option<&str>) -> Result<()> {
        let sending = lock_of(&self.sends, thread).await;
        self.promote_while(sending, thread, id).await
    }

    async fn promote_while(
        self: &Arc<Self>,
        _sending: tokio::sync::OwnedMutexGuard<()>,
        thread: ThreadId,
        id: Option<&str>,
    ) -> Result<()> {
        if let Some(away) = self.offline_computer(thread).await? {
            return self.wait_for_computer(thread, away.id).await;
        }
        if self.removed_computer(thread).await?.is_some()
            || self.busy(thread).await
            || self.delivering(thread).await
            || self.is_stopping(thread)
        {
            return Ok(());
        }
        if let Some((next, (delivery, d))) = self.next_delivery(thread, id).await? {
            drop(self.dispatch(delivery, d, Some(next.id)));
        }
        Ok(())
    }

    pub async fn first_send(&self, id: &str) -> bool {
        self.db.first_send(id, now_ms()).await.unwrap_or(true)
    }

    pub async fn unqueue(&self, thread: ThreadId, id: &str) -> Result<Option<Queued>> {
        let taken = self.take_queued(thread, Some(id)).await?;
        if taken.is_some() {
            self.drop_note(id).await?;
        }
        Ok(taken)
    }

    pub async fn send_queued_now(self: &Arc<Self>, thread: ThreadId, id: &str) -> Result<bool> {
        if self.note(id).await?.is_some() {
            let taken = self.take_queued(thread, Some(id)).await?;
            if taken.is_some() && self.note_due_again(id).await? {
                self.send_due_notes(thread).await;
            }
            return Ok(taken.is_some());
        }
        let _guard = lock_of(&self.sends, thread).await;
        self.refuse_nowhere_to_run(thread).await?;
        let waits = self.offline_computer(thread).await?.is_some();
        if waits || self.holds_messages(thread, false).await? {
            let mark = !self.is_stopping(thread);
            let queued = if mark {
                self.mark_for_this_turn(thread, id).await?
            } else {
                self.queued(thread).await.iter().any(|q| q.id == id)
            };
            if queued && mark && !self.holds_messages(thread, false).await? {
                self.send_what_waited_for_the_start(thread);
            }
            return Ok(queued);
        }
        if let Some(m) = self.machine_of(thread).await {
            self.used_beyond_compacting(m);
        }
        let taken = self.take_queued_as(thread, Some(id), Take::ByUser).await?;
        let Some((next, Some((delivery, d)))) = taken else {
            return Ok(false);
        };
        drop(self.dispatch(delivery, d, Some(next.id)));
        Ok(true)
    }

    async fn refuse_nowhere_to_run(&self, thread: ThreadId) -> Result<()> {
        if let Some(t) = self.db.thread(thread).await? {
            self.project_of(&t).await?;
        }
        if let Some(m) = self.removed_computer(thread).await? {
            bail!(
                "{} was removed from Corra, so this thread has nowhere to run",
                m.name
            );
        }
        Ok(())
    }

    async fn holds_messages(&self, thread: ThreadId, queue: bool) -> Result<bool> {
        let status = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?
            .status;
        let active = matches!(status, ThreadStatus::Running | ThreadStatus::Waiting);
        let delivering = self.delivering(thread).await;
        Ok(self.is_stopping(thread)
            || status == ThreadStatus::Starting
            || (queue && active)
            || (delivering && (queue || !active)))
    }

    pub(crate) async fn send_next_queued(&self, thread: ThreadId) {
        let Some(hub) = self.me.upgrade() else {
            return;
        };
        let told = move |sent: Result<()>| {
            if let Err(e) = sent {
                tracing::warn!(%thread, "couldn't deliver a queued message: {e:#}");
            }
        };
        match free_lock_of(&self.sends, thread) {
            Some(sending) => told(hub.promote_while(sending, thread, None).await),
            None => {
                tokio::spawn(async move { told(hub.promote_queued(thread, None).await) });
            }
        }
    }

    pub(crate) async fn send_left_queued(&self, thread: ThreadId) -> Result<()> {
        if !self.queued(thread).await.is_empty()
            && let Some(t) = self.db.thread(thread).await?
            && t.status == ThreadStatus::Idle
            && t.hidden_at.is_none()
            && self.db.last_outcome(thread).await? != Some(TurnOutcome::Failed)
        {
            self.send_next_queued(thread).await;
        }
        Ok(())
    }

    async fn taken_back(&self, delivery: &str) -> Result<()> {
        loop {
            let taken = self.moved_on.notified();
            tokio::pin!(taken);
            taken.as_mut().enable();
            if !self.pending_delivery(delivery).await? {
                return Ok(());
            }
            taken.await;
        }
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
        self.send_inner(thread, input, None, queue, None, By::Thread(approved))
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
        self.send_inner(thread, input, settings, queue, client_id, By::User)
    }

    fn send_inner(
        self: &Arc<Self>,
        thread: ThreadId,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
        queue: bool,
        client_id: Option<String>,
        by: By,
    ) -> futures_util::future::BoxFuture<'_, Result<bool>> {
        let (by_thread, approved) = match &by {
            By::User | By::Hub { .. } | By::Reminder(..) => (false, None),
            By::Thread(approved) => (true, approved.clone()),
        };
        let by_hub = matches!(by, By::Hub { .. } | By::Reminder(..));
        Box::pin(async move {
            let _guard = lock_of(&self.sends, thread).await;
            if !matches!(&input[..], [InputPart::Text { text }] if text == crate::schedule::COMPACT)
                && let Some(m) = self.machine_of(thread).await
            {
                self.used_beyond_compacting(m);
            }
            self.refuse_nowhere_to_run(thread).await?;
            if let Some(s) = settings {
                self.save_settings(thread, &s, None).await?;
            }
            let waits_for = self.offline_computer(thread).await?.map(|m| m.id);
            let t = self
                .db
                .thread(thread)
                .await?
                .ok_or_else(|| anyhow!("no such thread"))?;
            if let By::Hub { reopens: false } = by
                && (t.settled_at.is_some() || t.hidden_at.is_some())
            {
                bail!("the thread is settled");
            }
            let hold = waits_for.is_some()
                || self.holds_messages(thread, queue).await?
                || self.first_for_this_turn(thread).await?.is_some();
            let for_this_turn = hold && !queue && !self.is_stopping(thread);
            let d = Delivery {
                thread,
                input,
                at: now_ms(),
                approved,
            };
            let saved = self
                .db
                .write(move |tx| -> rusqlite::Result<_> {
                    if let By::Reminder(id, note) = &by {
                        if !crate::reminders::take(tx, id)? {
                            return Ok(None);
                        }
                        note.keep(tx, super::notes::When::Now)?;
                    }
                    if let Some(id) = client_id.as_ref().filter(|_| by_hub) {
                        super::notes::sent(tx, id)?;
                    }
                    d.accept(tx, client_id, by_thread, hold, waits_for, for_this_turn)
                        .map(Some)
                })
                .await?;
            let catch_up = matches!(&saved, Some(Accepted::Queued))
                && !self.holds_messages(thread, false).await?;
            let queued = match saved {
                Some(saved) => self.accepted(thread, saved).await,
                None => false,
            };
            if catch_up {
                self.send_what_waited_for_the_start(thread);
            }
            self.back_already(waits_for);
            Ok(queued)
        })
    }

    pub(crate) async fn send_reminder(
        self: &Arc<Self>,
        thread: ThreadId,
        text: String,
        reminder: String,
    ) -> Result<()> {
        let note = super::notes::Note::that_reopens(thread, text.clone());
        let id = Some(note.id.clone());
        let input = vec![InputPart::Text { text }];
        self.send_inner(thread, input, None, false, id, By::Reminder(reminder, note))
            .await
            .map(|_| ())
    }

    async fn accepted(self: &Arc<Self>, thread: ThreadId, saved: Accepted) -> bool {
        match saved {
            Accepted::Duplicate(queued) => queued,
            Accepted::Queued => {
                self.publish_queue(thread).await;
                true
            }
            Accepted::Now(id, d, client_id) => {
                drop(self.dispatch(id, d, client_id));
                false
            }
        }
    }

    async fn mark_for_this_turn(&self, thread: ThreadId, id: &str) -> Result<bool> {
        let id = id.to_owned();
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE queue SET for_this_turn = 1 WHERE thread = ?1 AND id = ?2",
                    params![thread.to_string(), id],
                )
                .map(|n| n > 0)
            })
            .await
    }

    pub(crate) fn send_what_waited_for_the_start(self: &Arc<Self>, thread: ThreadId) {
        {
            let mut active = self.draining_for_turn.lock().unwrap();
            if let Some(again) = active.get_mut(&thread) {
                *again = true;
                return;
            }
            active.insert(thread, false);
        }
        let hub = self.clone();
        tokio::spawn(async move {
            struct Clear(Arc<Hub>, Option<ThreadId>);
            impl Drop for Clear {
                fn drop(&mut self) {
                    if let Some(thread) = self.1.take() {
                        self.0.draining_for_turn.lock().unwrap().remove(&thread);
                    }
                }
            }
            let mut clear = Clear(hub.clone(), Some(thread));
            loop {
                match hub.send_next_for_this_turn(thread).await {
                    Ok(Some(going)) => {
                        if let Err(e) = going.await {
                            tracing::warn!(%thread, "sending a message into the turn stopped: {e}");
                        }
                    }
                    Ok(None) => {
                        let mut active = hub.draining_for_turn.lock().unwrap();
                        if active.get(&thread).copied() == Some(true) {
                            active.insert(thread, false);
                            continue;
                        }
                        active.remove(&thread);
                        clear.1 = None;
                        return;
                    }
                    Err(e) => {
                        tracing::warn!(%thread, "couldn't send a message into the turn: {e:#}");
                        return;
                    }
                }
            }
        });
    }

    async fn send_next_for_this_turn(
        self: &Arc<Self>,
        thread: ThreadId,
    ) -> Result<Option<tokio::task::JoinHandle<()>>> {
        let _guard = lock_of(&self.sends, thread).await;
        let compacting = self.compacting.lock().unwrap().contains(&thread);
        if compacting
            || self.handing_over(thread)
            || self.offline_computer(thread).await?.is_some()
            || self.holds_messages(thread, false).await?
        {
            return Ok(None);
        }
        let Some(first) = self.first_for_this_turn(thread).await?.filter(|w| w.may_go) else {
            return Ok(None);
        };
        let going = self.next_delivery(thread, Some(&first.id)).await?;
        Ok(Some(match going {
            Some((item, (delivery, d))) => self.dispatch(delivery, d, Some(item.id)),
            None => tokio::spawn(async {}),
        }))
    }

    async fn first_for_this_turn(&self, thread: ThreadId) -> Result<Option<Waiting>> {
        self.db
            .read(move |c| {
                c.query_row(
                    "SELECT q.id, q.waits_for IS NULL FROM queue q JOIN threads t ON t.id = q.thread
                      WHERE q.thread = ?1 AND q.for_this_turn = 1
                        AND (q.waits_for IS NULL OR q.waits_for = t.machine)
                      ORDER BY q.seq LIMIT 1",
                    [thread.to_string()],
                    |r| {
                        Ok(Waiting {
                            id: r.get(0)?,
                            may_go: r.get(1)?,
                        })
                    },
                )
                .optional()
            })
            .await
    }

    fn dispatch(
        self: &Arc<Self>,
        id: String,
        d: Delivery,
        client_id: Option<String>,
    ) -> tokio::task::JoinHandle<()> {
        let hub = self.clone();
        let thread = d.thread;
        self.claim_delivery(thread);
        self.unhanded.lock().unwrap().insert(id.clone(), thread);
        tokio::spawn(async move {
            let unhanded = Unhanded {
                hub: &hub,
                id: id.clone(),
            };
            let input = d.input.clone();
            let first = hub
                .unstarted(thread, &d.input)
                .await
                .then(|| d.input.clone());
            if let Some(first) = &first {
                hub.title_from_first(thread, first).await;
            }
            let delivered = hub.deliver_tracked_claimed(id, d).await;
            drop(unhanded);
            match delivered {
                Ok(true) => {
                    if let Some(first) = first {
                        hub.name_thread(thread, &first).await;
                    }
                }
                Ok(false) => {}
                Err(e) => hub.not_delivered(thread, client_id, input, &e).await,
            }
        })
    }

    async fn not_delivered(
        &self,
        thread: ThreadId,
        client_id: Option<String>,
        input: Vec<InputPart>,
        e: &anyhow::Error,
    ) {
        self.hub_notice(thread, NoticeLevel::Error, format!("Couldn't send: {e:#}"))
            .await;
        let _ = self.set_thread_status(thread, ThreadStatus::Error).await;
        self.tell_follower_text(thread, &format!("couldn't take a message: {e:#}"))
            .await;
        if let Some(id) = &client_id
            && self.hold_note(id).await.unwrap_or(false)
        {
            return;
        }
        if let Some(client_id) = client_id {
            self.publish(Outbound::Thread(
                thread,
                HubToApp::NotSent {
                    thread,
                    client_id,
                    input,
                },
            ));
        }
    }

    fn handing_over(&self, thread: ThreadId) -> bool {
        self.delivering.lock().unwrap().contains_key(&thread)
    }

    fn claim_delivery(&self, thread: ThreadId) {
        *self.delivering.lock().unwrap().entry(thread).or_default() += 1;
    }

    fn release_delivery(&self, thread: ThreadId) {
        {
            let mut d = self.delivering.lock().unwrap();
            if let Some(n) = d.get_mut(&thread) {
                *n -= 1;
                if *n == 0 {
                    d.remove(&thread);
                }
            }
        }
        self.moved_on.notify_waiters();
    }

    async fn deliver_tracked_claimed(self: &Arc<Self>, id: String, d: Delivery) -> Result<bool> {
        let thread = d.thread;
        let delivered = self.deliver_claimed(id, d).await;
        let active = |t: Thread| matches!(t.status, ThreadStatus::Running | ThreadStatus::Waiting);
        if self.db.thread(thread).await?.is_some_and(active) {
            self.send_what_waited_for_the_start(thread);
        }
        delivered
    }

    async fn deliver_claimed(self: &Arc<Self>, id: String, d: Delivery) -> Result<bool> {
        let thread = d.thread;
        let r = self
            .deliver_now(thread, d.input, id.clone(), d.approved)
            .await;
        if let Err(e) = &r
            && self.waits_for_its_machine(thread, e).await
            && self.pending_delivery(&id).await?
        {
            tracing::info!(%thread, "a message waits for its machine, which went away as it was sent: {e:#}");
            self.release_delivery(thread);
            return Ok(true);
        }
        if r.is_err() && !self.pending_delivery(&id).await.unwrap_or(true) {
            self.release_delivery(thread);
            if !self.delivering(thread).await {
                self.change_status_from(thread, ThreadStatus::Starting, ThreadStatus::Idle)
                    .await?;
            }
            self.send_next_queued(thread).await;
            return Ok(false);
        }
        if r.is_err()
            && let Err(e) = self
                .db
                .write(move |c| c.execute("DELETE FROM deliveries WHERE id = ?1", [&id]))
                .await
        {
            tracing::warn!(%thread, "couldn't drop a message that failed to go: {e:#}");
        }
        self.release_delivery(thread);
        if matches!(r, Ok(false)) {
            self.send_next_queued(thread).await;
        }
        r
    }

    async fn waits_for_its_machine(&self, thread: ThreadId, e: &anyhow::Error) -> bool {
        if self
            .offline_computer(thread)
            .await
            .is_ok_and(|away| away.is_some())
        {
            let idle = self.change_status_from(thread, ThreadStatus::Starting, ThreadStatus::Idle);
            if let Err(e) = idle.await {
                tracing::warn!(%thread, "couldn't show that a message waits for its computer: {e:#}");
            }
            return true;
        }
        matches!(e.downcast_ref(), Some(NoAnswer::Gone))
    }

    async fn pending_delivery(&self, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.db
            .read(move |c| {
                c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM deliveries WHERE id = ?1)",
                    [id],
                    |r| r.get(0),
                )
            })
            .await
    }

    async fn reopen_to_deliver(&self, thread: ThreadId) -> Result<Thread> {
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
            .modify_thread(thread, |t| t.settled_at.take().is_some())
            .await?;
        match changed {
            Some(t) => {
                self.publish_thread(t.id).await;
                Ok(t)
            }
            None => self
                .db
                .thread(thread)
                .await?
                .ok_or_else(|| anyhow!("no such thread")),
        }
    }

    async fn still_delivering(&self, thread: ThreadId, delivery: &str) -> Result<bool> {
        if self.pending_delivery(delivery).await? {
            return Ok(true);
        }
        let sole = self
            .delivering
            .lock()
            .unwrap()
            .get(&thread)
            .copied()
            .unwrap_or(0)
            <= 1;
        if sole && !self.delivery_recorded(thread).await {
            self.change_status_from(thread, ThreadStatus::Starting, ThreadStatus::Idle)
                .await?;
        }
        Ok(false)
    }

    async fn build_start_spec(
        self: &Arc<Self>,
        thread: ThreadId,
        machine: MachineId,
        t: &Thread,
    ) -> Result<StartSpec> {
        let p = self.project_of(t).await?;
        let tools = crate::tools::defs_for_async(self, &p).await;
        let given = self.project_env(&p).await?;
        let context = self.runtime_context(&p, machine, &given, &tools).await?;
        let mut agent_env = self
            .agent_env_on(t.agent, machine, t.settings.other_account())
            .await?;
        agent_env.extend(given);
        let account = self
            .session_account(t.agent, Some(machine), &agent_env)
            .await;
        let notes = self.launch_notes(thread).await?;
        let handoff = match self.epoch(thread).await?.handoff_from {
            Some(from) => self.handoff(t, from).await?,
            None => None,
        };
        Ok(StartSpec {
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
            account: Some(account),
            fork_of: notes.fork_of,
            resume_at: notes.resume_at,
            context: Some(context),
            shared: Some(self.shared_session()),
            rules: p.rules.clone(),
            github_sign_in: p.trusted,
            images: self.db.held_images(thread).await?,
            agent_version: None,
            handoff,
        })
    }

    fn machine_for_delivery(
        self: Arc<Self>,
        mut t: Thread,
        approved: Option<Approved>,
    ) -> tokio::task::JoinHandle<Result<(Thread, MachineId)>> {
        tokio::spawn(async move {
            let machine = self.ensure_machine(&mut t, approved.as_ref()).await?;
            self.github_recheck().await;
            self.current_runner(machine, t.project).await?;
            Ok((t, machine))
        })
    }

    async fn deliver_now(
        self: &Arc<Self>,
        thread: ThreadId,
        input: Vec<InputPart>,
        delivery: String,
        approved: Option<Approved>,
    ) -> Result<bool> {
        let guard = lock_of(&self.sends, thread).await;
        if !self.still_delivering(thread, &delivery).await?
            || !self.note_goes(thread, &delivery).await?
        {
            return Ok(false);
        }
        let unhanded = Unhanded::new(self, delivery.clone(), thread);
        let t = self.reopen_to_deliver(thread).await?;
        let here = t.machine.is_some_and(|m| self.runner_connected(m));
        let left_open = match t.status {
            ThreadStatus::Running | ThreadStatus::Waiting if here => None,
            ThreadStatus::Running
            | ThreadStatus::Waiting
            | ThreadStatus::Starting
            | ThreadStatus::Idle
            | ThreadStatus::Error => self.db.open_turn(thread).await?,
        };
        drop(guard);
        if let Some(m) = t.machine
            && self.going_to_sleep(m)
        {
            self.set_thread_status(thread, ThreadStatus::Starting)
                .await?;
            if self
                .unless_taken_back(thread, &delivery, self.wait_for_sleep(m))
                .await?
                .is_none()
            {
                return Ok(false);
            }
            let _guard = lock_of(&self.sends, thread).await;
            if !self.still_delivering(thread, &delivery).await? {
                return Ok(false);
            }
        }
        if !t
            .machine
            .is_some_and(|m| self.runner_connected(m) && !self.runner_behind(m))
        {
            self.set_thread_status(thread, ThreadStatus::Starting)
                .await?;
        }
        let ready = self.clone().machine_for_delivery(t, approved);
        let Some(ready) = self.unless_taken_back(thread, &delivery, ready).await? else {
            return Ok(false);
        };
        let (t, machine) = ready??;
        self.touch_machine(machine);
        let handing = self.hand_over_copies(machine, thread, input);
        let Some(input) = self.unless_taken_back(thread, &delivery, handing).await? else {
            return Ok(false);
        };
        let input = input?;
        let note = self.note(&delivery).await?;
        let input = match self.place_access(thread, machine, note.as_ref()).await? {
            Some(text) => vec![InputPart::Text { text }],
            None => input,
        };
        if left_open.is_some()
            && self.session_on(machine, thread) == Session::Gone
            && self.db.open_turn(thread).await? == left_open
            && self.end_turn(thread, false).await?
        {
            self.hub_notice(thread, NoticeLevel::Warning, AGENT_GONE)
                .await;
        }
        let mut spec = self.build_start_spec(thread, machine, &t).await?;
        let (_guard, conn) = loop {
            let moved_on = self.moved_on.notified();
            tokio::pin!(moved_on);
            moved_on.as_mut().enable();
            let guard = lock_of(&self.sends, thread).await;
            if !self.still_delivering(thread, &delivery).await?
                || !self.note_goes(thread, &delivery).await?
            {
                return Ok(false);
            }
            match self.turn_to_go(thread, machine, &delivery).await? {
                Go::On(conn) => break (guard, conn),
                Go::Went => return Ok(true),
                Go::After(id, d) => {
                    if !self.unhanded.lock().unwrap().contains_key(&id) {
                        self.redeliver(vec![(id, d)]);
                    }
                }
            }
            drop(guard);
            moved_on.await;
        };
        self.tell_unsaid(&t).await?;
        if let Some(now) = self.db.thread(thread).await? {
            spec.settings = now.settings;
        }
        spec.agent_version = self
            .version_for(spec.agent, spec.settings.model.as_ref())
            .await;
        drop(unhanded);
        self.send_on(
            machine,
            conn,
            HubMsg::Prompt {
                spec: Box::new(spec),
                input,
                delivery: delivery.clone(),
            },
        )?;
        self.handed.lock().unwrap().insert(delivery, conn);
        self.moved_on.notify_waiters();
        self.now_live(machine, thread);
        if let Some(hub) = self.me() {
            hub.tell_running(thread).await?;
        }
        Ok(true)
    }

    async fn turn_to_go(&self, thread: ThreadId, machine: MachineId, delivery: &str) -> Result<Go> {
        let conn = self.runner_conn(machine).ok_or(NoAnswer::Gone)?;
        let went = |id: &str| self.handed.lock().unwrap().get(id) == Some(&conn);
        if went(delivery) {
            return Ok(Go::Went);
        }
        let recorded = self.deliveries().await.into_iter();
        let mut left = recorded.filter(|(id, d)| d.thread == thread && !went(id));
        Ok(match left.next() {
            Some((id, d)) if id != delivery => Go::After(id, d),
            Some(_) | None => Go::On(conn),
        })
    }

    async fn unless_taken_back<T>(
        &self,
        thread: ThreadId,
        delivery: &str,
        work: impl std::future::Future<Output = T>,
    ) -> Result<Option<T>> {
        tokio::select! {
            done = work => Ok(Some(done)),
            taken_back = self.taken_back(delivery) => {
                taken_back?;
                let _guard = lock_of(&self.sends, thread).await;
                self.still_delivering(thread, delivery).await?;
                Ok(None)
            }
        }
    }

    async fn note_goes(&self, thread: ThreadId, delivery: &str) -> Result<bool> {
        let Some(note) = self.note(delivery).await? else {
            return Ok(true);
        };
        let open = self
            .db
            .thread(thread)
            .await?
            .is_some_and(|t| t.settled_at.is_none() && t.hidden_at.is_none());
        if self.note_stands(&note).await? && (note.reopens || open) {
            return Ok(true);
        }
        if open {
            self.drop_note(&note.id).await?;
        } else {
            self.hold_note(&note.id).await?;
        }
        let id = delivery.to_string();
        self.db
            .write(move |c| c.execute("DELETE FROM deliveries WHERE id = ?1", [id]))
            .await?;
        self.change_status_from(thread, ThreadStatus::Starting, ThreadStatus::Idle)
            .await?;
        Ok(false)
    }

    pub(super) async fn send_note(
        self: &Arc<Self>,
        note: &super::notes::Note,
        queue: bool,
    ) -> Result<()> {
        let input = vec![InputPart::Text {
            text: note.text.clone(),
        }];
        let by = By::Hub {
            reopens: note.reopens,
        };
        self.send_inner(note.thread, input, None, queue, Some(note.id.clone()), by)
            .await
            .map(drop)
    }

    async fn ensure_set_up(&self, project: ProjectId, machine: MachineId) -> Result<bool> {
        if self.set_up(machine, project).await {
            return Ok(true);
        }
        let lock = self.setup_lock(machine, project);
        let _setup = lock.lock().await;
        if self.set_up(machine, project).await {
            return Ok(true);
        }
        let p = self
            .db
            .project(project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        let (_, ran) = self.prepare_setup_locked(&p, machine, false).await?;
        if ran {
            self.mark_prepared(machine, project);
        }
        Ok(ran)
    }

    async fn set_up(&self, machine: MachineId, project: ProjectId) -> bool {
        match self.makes_machine(machine).await {
            true => !self.providers.owes_setup(machine),
            false => self.prepared(machine, project),
        }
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
        c: super::ThreadChange,
        at: Option<Hlc>,
    ) -> Result<()> {
        let opens_or_ends = c.settled.is_some() || c.hidden.is_some();
        let changed = self.change_thread_before_recheck(thread, c, at).await;
        if opens_or_ends {
            self.github_recheck().await;
        }
        changed
    }

    pub(crate) async fn change_thread_before_recheck(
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
            if c.settled == Some(false) {
                self.project_of(&t).await?;
            }
            if let Some(m) = t.machine {
                self.keep_thread_apart(&t, m).await?;
            }
        }
        let settings = c.settings.take();
        if c.title.is_some() || c.pinned.is_some() || c.settled.is_some() || c.hidden.is_some() {
            let guard = lock_of(&self.sends, thread).await;
            let dropped = match c.settled {
                Some(true) => self.on_their_way(thread).await?,
                _ => vec![],
            };
            let t = match self.db.apply_thread_change(thread, &c, at.clone()).await? {
                Applied::Changed { thread: t, fields } => Some((t, fields)),
                Applied::Unchanged(_) => None,
                Applied::Gone | Applied::Missing => bail!("no such thread"),
            };
            if let Some((t, fields)) = &t
                && c.settled == Some(true)
                && fields.iter().any(|s| s == "settled")
            {
                self.publish_queue(thread).await;
                self.publish_taken_back(thread, dropped);
                let live = t
                    .machine
                    .is_some_and(|m| self.session_on(m, thread) == Session::Live);
                if !live && !self.delivering(thread).await {
                    self.change_status_from(thread, ThreadStatus::Starting, ThreadStatus::Idle)
                        .await?;
                }
            }
            drop(guard);
            if let Some((t, fields)) = t {
                self.after_thread_change(thread, &c, &t, &fields).await;
            }
            if c.settled == Some(true) {
                self.settle_nested(thread).await?;
            }
        }
        if let Some(s) = settings {
            self.update_settings_at(thread, s, at).await?;
        }
        Ok(())
    }

    pub(crate) async fn open_nested(&self, parent: ThreadId) -> Result<Vec<Thread>> {
        let mut nested = self.db.nested_threads(parent).await?;
        nested.retain(|t| t.settled_at.is_none() && t.hidden_at.is_none());
        Ok(nested)
    }

    async fn settle_nested(self: &Arc<Self>, parent: ThreadId) -> Result<()> {
        for t in self.open_nested(parent).await? {
            if self.busy(t.id).await
                && let Err(e) = self.interrupt(t.id).await
            {
                tracing::warn!(thread = %t.id, "settled a nested thread that couldn't be stopped: {e:#}");
            }
            let settled = super::ThreadChange {
                settled: Some(true),
                ..Default::default()
            };
            Box::pin(self.change_thread_before_recheck(t.id, settled, None)).await?;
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
        self.publish_thread(t.id).await;
        let settled = changed("settled") && c.settled == Some(true);
        let trashed = changed("hidden") && c.hidden == Some(true);
        if (settled || trashed)
            && let Err(e) = self.drop_access(thread).await
        {
            tracing::warn!(%thread, "couldn't end the thread's access: {e:#}");
        }
        if settled {
            self.close_term(t);
            let hub = self.clone();
            tokio::spawn(async move {
                crate::lifecycle::retire_thread_ephemeral(&hub, thread).await;
            });
        } else if trashed {
            let hub = Arc::downgrade(self);
            tokio::spawn(async move {
                tokio::time::sleep(TIME_TO_UNDO).await;
                if let Some(hub) = hub.upgrade() {
                    hub.let_go_of_trashed(thread, now_ms()).await;
                }
            });
        }
    }

    pub async fn let_go_of_trashed(self: &Arc<Self>, thread: ThreadId, now: i64) {
        let t = match self.db.thread(thread).await {
            Ok(Some(t)) if in_trash_for_good(&t, now) => t,
            Ok(_) => return,
            Err(e) => {
                tracing::warn!(%thread, "couldn't look at a trashed thread: {e:#}");
                return;
            }
        };
        crate::reminders::clear_thread(self, thread).await;
        self.close_term(&t);
        crate::lifecycle::retire_thread_ephemeral(self, thread).await;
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
        let _guard = lock_of(&self.sends, thread).await;
        self.save_settings(thread, &settings, at).await
    }

    async fn save_settings(
        &self,
        thread: ThreadId,
        settings: &AgentSettings,
        at: Option<Hlc>,
    ) -> Result<()> {
        let (settings, notices) = self.fit_change(thread, settings).await?;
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
        if settings.account.is_some()
            && t.session_id.is_some()
            && !t.agent.harness().sessions_change_account
        {
            self.start_over(thread).await?;
        }
        if settings.account.is_some() {
            crate::schedule::cancel_continue(self, thread).await;
        }
        self.publish_thread(t.id).await;
        self.say_with_next(thread, notices).await?;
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
            MachineStatus::Failed if !self.machine_gone(&machine).await? => {
                bail!("This thread's machine didn't wake. Send a message to try again.")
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
        let mut gone = self.db.nested_threads(t.id).await?;
        gone.push(t.clone());
        let own_root = match t.started_by {
            Some(s) => self.db.thread(s).await?.map(|s| s.cwd),
            None => None,
        };
        let mut worktrees = vec![];
        for n in &gone {
            self.stop_live(n);
            let root = if n.id == t.id {
                own_root.clone()
            } else {
                Some(t.cwd.clone())
            };
            worktrees.push((n.clone(), root.unwrap_or_else(|| n.cwd.clone())));
        }
        let now = now_ms();
        crate::worktrees::remove_later(self, worktrees, now).await?;
        for n in &gone {
            self.discard_thread_at(n, at.clone()).await?;
        }
        if gone.iter().any(|n| n.worktree.is_some()) {
            crate::worktrees::tidy_soon(self, now);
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
        self.drop_access(t.id).await?;
        self.stop_live(t);
        self.close_term(t);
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
        let all = self.db.threads().await?;
        let parents: HashSet<ThreadId> = all
            .iter()
            .filter(|t| t.nested && t.settled_at.is_none() && t.hidden_at.is_none())
            .filter_map(|t| t.started_by)
            .collect();
        for t in all {
            if t.hidden_at.is_some()
                || t.settled_at.is_some()
                || t.pinned_at.is_some()
                || t.status != ThreadStatus::Idle
                || now - t.updated_at < cutoff
                || self.delivering(t.id).await
                || !self.queued(t.id).await.is_empty()
                || parents.contains(&t.id)
            {
                continue;
            }
            if let Some(t) = self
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
                self.close_term(&t);
                self.publish_thread(t.id).await;
                if let Some(hub) = self.me() {
                    hub.drop_access(t.id).await?;
                }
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

    pub(super) async fn release_phone(&self, thread: ThreadId) {
        crate::phone::turn_ended(self, thread).await;
        self.close_tunnels(crate::tunnels::tunnels().release_thread(thread));
    }

    async fn remove_thread_at(&self, thread: ThreadId, at: Option<Hlc>) -> Result<()> {
        self.tell_deleted(thread).await;
        self.release_phone(thread).await;
        self.clear_stopping(thread);
        self.requests.forget_answers(thread);
        let guard = lock_of(&self.sends, thread).await;
        let last = self.db.thread(thread).await?;
        let started = self.db.delete_thread_at(thread, at).await?;
        drop(guard);
        if let Some(t) = last {
            self.stop_live(&t);
            self.cleanup_uploads(&t);
        }
        self.forget_live(thread).await;
        self.sends.lock().unwrap().remove(&thread);
        self.publish_gone(HubToApp::ThreadRemoved { thread }).await;
        for t in started {
            self.publish_thread(t).await;
        }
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
        let h = self.reported_harness(&t).await?;
        if !h.supports_fork {
            bail!("{} can't fork a thread", h.name);
        }
        let session = t
            .session_id
            .clone()
            .ok_or_else(|| anyhow!("this thread hasn't started a session yet"))?;
        let since = self.epoch(thread).await?.since;
        let marks = self.db.turn_marks(thread).await?;
        let (seq, anchor) = turn_end(&marks, turn.as_deref())
            .ok_or_else(|| anyhow!("that turn hasn't finished"))?;
        if seq <= since {
            bail!(
                "another agent ran that turn; fork from a turn {} ran since the switch",
                h.name
            );
        }
        let last = turn_end(&marks, None).map(|(s, _)| s);
        if last != Some(seq) {
            if !h.supports_fork_at_turn {
                bail!("{} can fork only from the last turn", h.name);
            }
            if anchor.is_none() {
                bail!(
                    "{} has no point to fork from at that turn; fork from the last turn instead",
                    h.name
                );
            }
        }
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
            started_in: None,
            nested: false,
            worktree: None,
            ..t.clone()
        };
        self.thread_ready(thread).await?;
        let n = self.admit_thread(n, None).await?;
        let from = Forked {
            thread,
            session,
            seq,
            anchor,
            since,
        };
        if let Err(e) = self.fill_fork(n.id, from).await {
            if let Err(left) = self.delete_with_nested(&n).await {
                tracing::warn!(thread = %n.id, "couldn't delete a fork that failed halfway: {left:#}");
            }
            return Err(e);
        }
        let n = self
            .db
            .thread(n.id)
            .await?
            .ok_or_else(|| anyhow!("fork failed"))?;
        self.publish_thread(n.id).await;
        self.publish(Outbound::All(HubToApp::Reset { thread: n.id }));
        Ok(n)
    }

    async fn fill_fork(&self, fork: ThreadId, from: Forked) -> Result<()> {
        let Forked {
            thread,
            session,
            seq,
            anchor,
            since,
        } = from;
        self.keep_visit_limits(thread, fork).await?;
        self.db.copy_events(thread, fork, seq).await?;
        self.leave_access_behind(fork).await?;
        self.db.write(move |c| -> rusqlite::Result<()> {
            let changed = c.execute(
                "UPDATE threads SET fork_session = ?2, fork_message = ?3, fork_thread = ?4 WHERE id = ?1",
                params![fork.to_string(), session, anchor, thread.to_string()],
            )?;
            if since > 0 {
                super::switch::begin_epoch(c, fork, since, None)?;
            }
            if changed > 0 {
                corra_core::changes::note(
                    c,
                    corra_core::changes::ChangeKind::Thread,
                    fork,
                )?;
            }
            Ok(())
        }).await
    }

    pub async fn rewind_point(
        &self,
        thread: ThreadId,
        turn: &str,
    ) -> Result<(i64, Option<String>, Vec<String>)> {
        let since = self.epoch(thread).await?.since;
        let mut marks = self.db.turn_marks(thread).await?;
        if turn_before(&marks, turn).is_some_and(|(seq, _)| seq < since) {
            bail!("another agent ran that turn, so it can't be rewound");
        }
        marks.retain(|e| e.seq > since);
        let (seq, anchor) =
            turn_before(&marks, turn).ok_or_else(|| anyhow!("can't rewind to that turn"))?;
        if anchor.is_none() && answered_before(&marks, seq) {
            bail!("the agent has no point to go back to before that turn");
        }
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

    pub(super) async fn refuse_while_busy(&self, thread: ThreadId) -> Result<()> {
        if self.busy(thread).await || self.delivering(thread).await {
            bail!("stop the agent first");
        }
        Ok(())
    }

    pub async fn rewind_thread(self: &Arc<Self>, thread: ThreadId, turn: String) -> Result<()> {
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let h = self.reported_harness(&t).await?;
        if !h.supports_rewind {
            bail!("{} can't rewind a thread", h.name);
        }
        self.refuse_while_busy(thread).await?;
        self.rewind_point(thread, &turn).await?;
        let mut t = t;
        let machine = match t.machine {
            Some(m) if self.runner_connected(m) => m,
            _ => self.ensure_machine(&mut t, None).await?,
        };
        let guard = lock_of(&self.sends, thread).await;
        self.refuse_while_busy(thread).await?;
        let (seq, anchor, turns) = self.rewind_point(thread, &turn).await?;
        self.stop_session(machine, thread).await;
        self.runner_request_timeout(
            machine,
            RunnerRequest::Rewind {
                cwd: t.cwd.clone(),
                thread,
                turn: turn.clone(),
                turns,
                agent: Some(t.agent),
                session: t.session_id.clone().filter(|_| anchor.is_some()),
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
                self.hand_over_again(thread).await?;
            }
        }
        drop(guard);
        self.rewound_access(thread).await?;
        self.publish_thread(thread).await;
        self.forget_context(thread).await;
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
    let anchor = events.iter().rev().find_map(|e| match &e.event {
        Event::TurnCompleted { anchor, .. } if e.seq < start => anchor.clone(),
        _ => None,
    });
    Some((start - 1, anchor))
}

fn answered_before(events: &[StoredEvent], seq: i64) -> bool {
    events.iter().any(|e| {
        let done = matches!(
            e.event,
            Event::TurnCompleted {
                outcome: TurnOutcome::Completed,
                ..
            }
        );
        done && e.seq <= seq
    })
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

struct Unhanded<'a> {
    hub: &'a Hub,
    id: String,
}

impl<'a> Unhanded<'a> {
    fn new(hub: &'a Hub, id: String, thread: ThreadId) -> Unhanded<'a> {
        hub.unhanded.lock().unwrap().insert(id.clone(), thread);
        Unhanded { hub, id }
    }
}

impl Drop for Unhanded<'_> {
    fn drop(&mut self) {
        self.hub.unhanded.lock().unwrap().remove(&self.id);
    }
}
