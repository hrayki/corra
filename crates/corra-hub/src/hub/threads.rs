use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::app::HubToApp;
use corra_proto::reply::History;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;

use rusqlite::{OptionalExtension, params};

use super::runner::Session;
use super::{Delivery, Hub, Outbound, title_from};
use crate::db::{Readable, from_json, json, opt_uuid, uuid};

const STRAY_AFTER_MS: i64 = 60_000;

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
    pub async fn history_before(
        &self,
        thread: ThreadId,
        before: i64,
        turns: i64,
    ) -> Result<History> {
        let starts = self
            .db
            .turn_starts_before(thread, before, turns + 1)
            .await?;
        let (from, earlier) = match starts.get(turns as usize) {
            Some(_) => (starts[turns as usize - 1], true),
            None => (0, false),
        };
        let mut events = self.db.events_between(thread, from, before).await?;
        if earlier
            && before == i64::MAX
            && let Some(s) = self.db.last_of_kind_before(thread, "session", from).await?
        {
            events.insert(0, s);
        }
        Ok(History {
            events,
            from_seq: from,
            earlier,
        })
    }

    pub async fn tail_start(&self, thread: ThreadId, turns: i64) -> Result<(i64, bool)> {
        let starts = self
            .db
            .turn_starts_before(thread, i64::MAX, turns + 1)
            .await?;
        Ok(match starts.get(turns as usize) {
            Some(_) => (starts[turns as usize - 1], true),
            None => (0, false),
        })
    }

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
        if let Event::TurnCompleted { outcome, .. } = event {
            if crate::schedule::take_quiet_turn(self, thread) {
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
                c.prepare("SELECT id, thread, input, settings, at FROM deliveries ORDER BY at")?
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
                    tx.execute(
                        "UPDATE threads SET moved_from = NULL, resume_at = NULL WHERE id = ?1",
                        [thread],
                    )?;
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
                        Some(Session::NoRunner) | None => t.status == ThreadStatus::Starting,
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
        self.start_thread(&t, input);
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

    pub fn start_thread(self: &Arc<Self>, t: &Thread, input: Vec<InputPart>) {
        let hub = self.clone();
        let id = t.id;
        let seed = t.title.clone();
        tokio::spawn(async move {
            let first = input.clone();
            match hub.deliver(id, input, None).await {
                Ok(()) => hub.name_thread(id, &seed, &first).await,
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

    async fn name_thread(self: &Arc<Self>, id: ThreadId, seed: &str, input: &[InputPart]) {
        let text = input
            .iter()
            .filter_map(|p| match p {
                InputPart::Text { text } => Some(text.trim()),
                _ => None,
            })
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        if text.is_empty() || text.starts_with('/') {
            return;
        }
        let Some(machine) = self
            .db
            .thread(id)
            .await
            .ok()
            .flatten()
            .and_then(|t| t.machine)
        else {
            return;
        };
        let local_claude = matches!(
            self.db.machine(machine).await,
            Ok(Some(m)) if m.provider == "existing" && !m.use_hub_logins
        );
        let env = match self.agent_env_for_machine(AgentKind::Claude, machine).await {
            Ok(env) if !env.is_empty() || local_claude => env,
            _ => return,
        };
        let text: String = text.chars().take(4000).collect();
        let asked = self
            .runner_request_timeout(
                machine,
                RunnerRequest::Title {
                    prompt: title_prompt(&text),
                    env,
                },
                std::time::Duration::from_secs(120),
            )
            .await;
        let title = match asked {
            Ok(v) => v["title"]
                .as_str()
                .map(str::trim)
                .unwrap_or_default()
                .to_string(),
            Err(e) => {
                tracing::info!(%id, "no title from Claude: {e:#}");
                return;
            }
        };
        if title.is_empty() || title.chars().count() > 80 {
            return;
        }
        let seed = seed.to_string();
        let named = self
            .db
            .modify_thread(id, move |t| {
                if t.title != seed {
                    return false;
                }
                t.title = title;
                true
            })
            .await;
        if let Ok(Some(t)) = named {
            self.publish_thread(&t);
        }
    }
}

fn title_prompt(text: &str) -> String {
    format!(
        "Write a short title for a coding agent's thread, from the first message below, so its owner can find it again weeks later.\n\n\
         - 3 to 7 words, under 40 characters, in sentence case.\n\
         - Name what it's about and what the person wants, not how the agent should work.\n\
         - Don't say the work is done, and don't copy the start of the message.\n\
         - Reply with the title alone: no quotes, no full stop.\n\n\
         <message>\n{text}\n</message>"
    )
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

    async fn take_queued(&self, thread: ThreadId, id: Option<&str>) -> Result<Option<Queued>> {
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
                tx.execute(
                    "DELETE FROM queue WHERE thread = ?1 AND id = ?2",
                    params![thread.to_string(), item.id],
                )?;
                Ok(Some((item, items)))
            })
            .await?;
        Ok(taken.map(|(item, items)| {
            self.publish_queue(thread, items);
            item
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
        let item = Queued {
            id: id.unwrap_or_else(|| new_id().to_string()),
            input,
            at: now_ms(),
        };
        let (queued_id, queued_input, queued_at) = (item.id.clone(), json(&item.input), item.at);
        let items = self
            .db
            .write(move |tx| {
                tx.execute(
                    "INSERT INTO queue (thread, id, input, at) VALUES (?1, ?2, ?3, ?4)",
                    params![thread.to_string(), queued_id, queued_input, queued_at],
                )?;
                queue_of(tx, thread)
            })
            .await?;
        self.publish_queue(thread, items);
        Ok(item)
    }

    pub async fn first_send(&self, id: &str) -> bool {
        self.db.first_send(id, now_ms()).await.unwrap_or(true)
    }

    pub async fn unqueue(&self, thread: ThreadId, id: &str) -> Result<Option<Queued>> {
        self.take_queued(thread, Some(id)).await
    }

    pub(crate) async fn send_next_queued(&self, thread: ThreadId) {
        let next = match self.take_queued(thread, None).await {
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
            let _ = hub.send(thread, next.input, None, false).await;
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

    pub fn send_once(
        self: &Arc<Self>,
        thread: ThreadId,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
        queue: bool,
        client_id: Option<String>,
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
            if queue && self.busy(thread).await {
                self.enqueue(thread, input, client_id).await?;
                return Ok(true);
            }
            let hub = self.clone();
            tokio::spawn(async move {
                if let Err(e) = hub.deliver(thread, input, settings).await {
                    hub.hub_notice(thread, NoticeLevel::Error, format!("Couldn't send: {e:#}"))
                        .await;
                    let _ = hub.set_thread_status(thread, ThreadStatus::Error).await;
                    hub.tell_follower_text(thread, &format!("couldn't take a message: {e:#}"))
                        .await;
                    if let Some(client_id) = client_id {
                        hub.publish(Outbound::Thread(
                            thread,
                            HubToApp::NotSent { thread, client_id },
                        ));
                    }
                }
            });
            Ok(false)
        })
    }

    async fn deliver(
        self: &Arc<Self>,
        thread: ThreadId,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
    ) -> Result<()> {
        let id = new_id().to_string();
        let d = Delivery {
            thread,
            input,
            settings,
            at: now_ms(),
        };
        let row = (
            id.clone(),
            json(&d.input),
            d.settings.as_ref().map(json),
            d.at,
        );
        self.db.write(move |c| {
            c.execute(
                "INSERT INTO deliveries (id, thread, input, settings, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![row.0, thread.to_string(), row.1, row.2, row.3],
            )
        }).await?;
        self.deliver_tracked(id, d).await
    }

    async fn deliver_tracked(self: &Arc<Self>, id: String, d: Delivery) -> Result<()> {
        let thread = d.thread;
        *self.delivering.lock().unwrap().entry(thread).or_default() += 1;
        let r = self
            .deliver_now(thread, d.input, d.settings, Some(id.clone()))
            .await;
        if r.is_err()
            && let Err(e) = self
                .db
                .write(move |c| c.execute("DELETE FROM deliveries WHERE id = ?1", [&id]))
                .await
        {
            tracing::warn!(%thread, "couldn't drop a message that failed to go: {e:#}");
        }
        let mut d = self.delivering.lock().unwrap();
        if let Some(n) = d.get_mut(&thread) {
            *n -= 1;
            if *n == 0 {
                d.remove(&thread);
            }
        }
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
        let machine = self.ensure_machine(&mut t).await?;
        self.github_recheck().await;
        self.current_runner(machine, t.project).await?;
        self.touch_machine(machine);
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
            moved_from: notes.moved_from,
            fork_of: notes.fork_of,
            resume_at: notes.resume_at,
            context: Some(context),
            shared: Some(self.shared_session()),
            rules: p.rules.clone(),
            github_sign_in: p.trusted,
        };
        let mut input = input;
        self.resolve_images(&mut input).await?;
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

    pub(crate) async fn ensure_machine(self: &Arc<Self>, t: &mut Thread) -> Result<MachineId> {
        if let Some(m) = t.machine {
            if self.is_ephemeral(m).await {
                let p = self
                    .db
                    .project(t.project)
                    .await?
                    .ok_or_else(|| anyhow!("no such project"))?;
                return self.providers.ensure_ephemeral(self, &p, m).await;
            }
            if self.runner_connected(m) && !self.providers.is_starting(m) {
                self.prepare_paired(t.project, m).await?;
                return Ok(m);
            }
            let machine = self.db.machine(m).await?;
            if let Some(machine) = machine
                && machine.provider == "existing"
                && machine.status != MachineStatus::Destroyed
            {
                bail!("{} is offline", machine.name);
            }
        }
        let p = self
            .db
            .project(t.project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        let m = self.providers.start_for_project(self, &p).await?;
        if t.machine != Some(m) {
            self.keep_apart(p.id, p.trusted, m).await?;
        }
        self.prepare_paired(p.id, m).await?;
        if t.machine != Some(m) {
            let moved = self
                .db
                .rehome_thread(t.id, move |row| {
                    row.machine = Some(m);
                    Some(())
                })
                .await?
                .ok_or_else(|| anyhow!("no such thread"))?
                .0;
            self.publish_thread(&moved);
            *t = moved;
        }
        Ok(m)
    }

    pub async fn machines_for_work(&self, t: &Thread, p: &Project) -> Result<Vec<MachineId>> {
        if let Some(m) = t.machine
            && (self.runner_connected(m) || self.is_ephemeral(m).await)
        {
            return Ok(vec![m]);
        }
        let mut machines: Vec<MachineId> = t.machine.into_iter().collect();
        machines.extend(self.project_machine(p).await?);
        Ok(machines)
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
        let now = now_ms();
        let t = self
            .db
            .modify_thread(thread, move |t| {
                if let Some(title) = c.title {
                    t.title = title;
                }
                if let Some(p) = c.pinned {
                    t.pinned_at = p.then_some(now);
                }
                if let Some(s) = c.settled {
                    t.settled_at = s.then_some(now);
                }
                if let Some(h) = c.hidden {
                    t.hidden_at = h.then_some(now);
                }
                true
            })
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if c.hidden == Some(true) {
            crate::reminders::clear_thread(self, thread).await;
        }
        self.publish_thread(&t);
        if c.settled.is_some() || c.hidden.is_some() {
            self.github_recheck().await;
        }
        if c.settled == Some(true) || c.hidden == Some(true) {
            let hub = self.clone();
            tokio::spawn(async move {
                crate::lifecycle::retire_thread_ephemeral(&hub, thread).await;
            });
        }
        if let Some(s) = c.settings {
            self.update_settings(thread, s).await?;
        }
        Ok(())
    }

    pub async fn update_settings(&self, thread: ThreadId, settings: AgentSettings) -> Result<()> {
        let t = self
            .db
            .modify_thread(thread, {
                let settings = settings.clone();
                move |t| {
                    t.settings.merge(&settings);
                    true
                }
            })
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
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
        let m = self.ensure_machine(&mut t).await?;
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
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if t.hidden_at.is_none() {
            bail!("move the thread to the trash first");
        }
        self.delete_with_nested(&t).await
    }

    pub(crate) async fn delete_with_nested(self: &Arc<Self>, t: &Thread) -> Result<()> {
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
            self.discard_thread(n).await?;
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

    pub(crate) async fn discard_thread(self: &Arc<Self>, t: &Thread) -> Result<()> {
        crate::reminders::clear_thread(self, t.id).await;
        self.stop_live(t);
        self.cleanup_uploads(t);
        crate::lifecycle::retire_thread_ephemeral(self, t.id).await;
        self.remove_thread(t.id).await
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
        self.db.delete_thread(thread).await?;
        self.live_status.lock().unwrap().remove(&thread);
        self.working.lock().unwrap().remove(&thread);
        self.publish(Outbound::All(HubToApp::ThreadRemoved { thread }));
        self.github_recheck().await;
        Ok(())
    }

    pub async fn move_thread(
        self: &Arc<Self>,
        thread: ThreadId,
        target: Option<MachineId>,
    ) -> Result<Thread> {
        let mut t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if matches!(
            t.status,
            ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
        ) {
            bail!("the agent is working; stop it or wait for it to finish, then move the thread");
        }
        if target.is_some() && target == t.machine {
            return Ok(t);
        }
        let p = self
            .db
            .project(t.project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        if let Some(m) = target {
            let tm = self
                .db
                .machine(m)
                .await?
                .ok_or_else(|| anyhow!("no such machine"))?;
            if !self.runner_connected(m) {
                bail!("{} is offline", tm.name);
            }
            self.keep_apart(p.id, p.trusted, m).await?;
        } else {
            let provider = self
                .providers
                .get(&p.provider)
                .ok_or_else(|| anyhow!("unknown provider {}", p.provider))?;
            if !provider.creates_machines() {
                bail!(
                    "project {} has no provider that makes machines; pick one in Settings, or choose a machine",
                    p.name
                );
            }
        }
        let from_cwd = t.cwd.clone();
        if let Some(m) = t.machine
            && self.runner_connected(m)
        {
            self.stop_session(m, thread).await;
            self.runner_request_timeout(
                m,
                RunnerRequest::SaveWork {
                    cwd: t.cwd.clone(),
                    thread,
                },
                Duration::from_secs(120),
            )
            .await
            .map_err(|e| {
                anyhow!("couldn't save the thread's work on its machine, so it stayed there: {e:#}")
            })?;
        }
        let cwd = match target {
            Some(m) if p.default_machine == Some(m) => Self::project_cwd(&p),
            _ => format!("~/projects/{}", p.name),
        };
        t = self
            .db
            .rehome_thread(thread, move |t| {
                t.machine = target;
                t.status = ThreadStatus::Idle;
                t.updated_at = now_ms();
                t.cwd = cwd;
                Some(())
            })
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?
            .0;
        self.publish_thread(&t);
        self.github_recheck().await;
        if from_cwd != t.cwd {
            self.set_moved_from(thread, &from_cwd).await?;
        }
        Ok(t)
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
        self.db.insert_thread(&n).await?;
        self.db.copy_events(thread, n.id, seq).await?;
        self.db.write(move |c| {
            c.execute(
                "UPDATE threads SET fork_session = ?2, fork_message = ?3, fork_thread = ?4 WHERE id = ?1",
                params![n.id.to_string(), session, anchor, thread.to_string()],
            )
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
            _ => self.ensure_machine(&mut t).await?,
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

const SLIM_OUTPUT_BYTES: usize = 1024;
const SLIM_INPUT_BYTES: usize = 2048;
const SLIM_FIELD_BYTES: usize = 512;
const SUMMARY_INPUT_KEYS: &[&str] = &[
    "file_path",
    "path",
    "Path",
    "AbsolutePath",
    "TargetFile",
    "command",
    "CommandLine",
    "pattern",
    "query",
    "Query",
    "description",
    "title",
    "url",
    "Url",
    "glob",
    "name",
    "subagent_type",
];

fn keep_tool_verbatim(name: &str) -> bool {
    matches!(name, "Agent" | "Task" | "corra.threads_start")
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

fn slim_tool_input(input: &mut serde_json::Value) -> bool {
    let serialized_len = serde_json::to_string(input).map(|s| s.len()).unwrap_or(0);
    if serialized_len <= SLIM_INPUT_BYTES {
        return false;
    }
    match input {
        serde_json::Value::Object(map) => {
            let mut slim = serde_json::Map::new();
            for &key in SUMMARY_INPUT_KEYS {
                if let Some(v) = map.get(key) {
                    let kept = match v {
                        serde_json::Value::String(s) => {
                            serde_json::Value::String(truncate_utf8(s, SLIM_FIELD_BYTES))
                        }
                        other => other.clone(),
                    };
                    slim.insert(key.to_string(), kept);
                }
            }
            *map = slim;
            true
        }
        _ => {
            *input = serde_json::Value::Null;
            true
        }
    }
}

pub fn slim_events(events: &mut [StoredEvent]) {
    for ev in events {
        match &mut ev.event {
            Event::ItemStarted { item, .. } => {
                if let ItemBody::ToolCall { name, input, .. } = &mut item.body
                    && !keep_tool_verbatim(name)
                {
                    slim_tool_input(input);
                }
            }
            Event::ItemCompleted { item, .. } => {
                if let ItemBody::ToolCall {
                    name,
                    input,
                    output,
                    ..
                } = &mut item.body
                    && !keep_tool_verbatim(name)
                {
                    let trimmed_input = slim_tool_input(input);
                    let heavy_output = output
                        .as_ref()
                        .is_some_and(|o| o.text.len() > SLIM_OUTPUT_BYTES || !o.images.is_empty());
                    if trimmed_input || heavy_output {
                        match output {
                            Some(out) => {
                                if heavy_output {
                                    out.text.clear();
                                    out.images.clear();
                                }
                                out.deferred = Some(true);
                            }
                            None => {
                                *output = Some(ToolOutput {
                                    text: String::new(),
                                    is_error: false,
                                    images: vec![],
                                    deferred: Some(true),
                                });
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

pub struct LaunchNotes {
    pub moved_from: Option<String>,
    pub fork_of: Option<ForkSource>,
    pub resume_at: Option<String>,
}

impl Hub {
    pub async fn launch_notes(&self, thread: ThreadId) -> Result<LaunchNotes> {
        self.db.read(move |c| {
            c.query_row(
                "SELECT moved_from, fork_session, fork_message, fork_thread, resume_at FROM threads WHERE id = ?1",
                [thread.to_string()],
                |r| {
                    let fork_of = match r.get::<_, Option<String>>(1)? {
                        Some(session) => Some(ForkSource {
                            session,
                            at_message: r.get(2)?,
                            thread: opt_uuid(r.get(3)?),
                        }),
                        None => None,
                    };
                    Ok(LaunchNotes {
                        moved_from: r.get(0)?,
                        fork_of,
                        resume_at: r.get(4)?,
                    })
                },
            )
        }).await
    }

    pub async fn set_moved_from(&self, thread: ThreadId, from: &str) -> Result<()> {
        let from = from.to_string();
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE threads SET moved_from = ?2 WHERE id = ?1",
                    params![thread.to_string(), from],
                )
                .map(|_| ())
            })
            .await
    }

    pub async fn set_resume_at(&self, thread: ThreadId, message: &str) -> Result<()> {
        let message = message.to_string();
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE threads SET resume_at = ?2 WHERE id = ?1",
                    params![thread.to_string(), message],
                )
                .map(|_| ())
            })
            .await
    }
}

fn row_queued(r: &rusqlite::Row) -> rusqlite::Result<Queued> {
    Ok(Queued {
        id: r.get(0)?,
        input: from_json(1, r.get(1)?)?,
        at: r.get(2)?,
    })
}

fn queue_of(c: &rusqlite::Connection, thread: ThreadId) -> rusqlite::Result<Vec<Queued>> {
    c.prepare("SELECT id, input, at FROM queue WHERE thread = ?1 ORDER BY seq")?
        .query_map([thread.to_string()], row_queued)?
        .readable("a thread's queue")
}
