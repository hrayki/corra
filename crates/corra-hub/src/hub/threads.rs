use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::app::HubToApp;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;

use rusqlite::{OptionalExtension, params};

use super::{Delivery, History, Hub, Outbound, title_from};
use crate::db::{Readable, from_json, json, opt_uuid, uuid};

const STRAY_AFTER_MS: i64 = 60_000;

pub enum Cwd {
    Project,
    Picked(String),
    Swarm(String),
}

impl Hub {
    pub fn history_before(&self, thread: ThreadId, before: i64, turns: i64) -> Result<History> {
        let starts = self.db.turn_starts_before(thread, before, turns + 1)?;
        let (from, earlier) = match starts.get(turns as usize) {
            Some(_) => (starts[turns as usize - 1], true),
            None => (0, false),
        };
        let mut events = self.db.events_between(thread, from, before)?;
        if earlier
            && before == i64::MAX
            && let Some(s) = self.db.last_of_kind_before(thread, "session", from)?
        {
            events.insert(0, s);
        }
        Ok(History {
            events,
            from_seq: from,
            earlier,
        })
    }

    pub fn tail_start(&self, thread: ThreadId, turns: i64) -> Result<(i64, bool)> {
        let starts = self.db.turn_starts_before(thread, i64::MAX, turns + 1)?;
        Ok(match starts.get(turns as usize) {
            Some(_) => (starts[turns as usize - 1], true),
            None => (0, false),
        })
    }

    pub fn mark_seen(&self, thread: ThreadId, seq: i64) -> Result<()> {
        if self.db.mark_seen(thread, seq)? {
            self.publish_read(thread)?;
        }
        Ok(())
    }

    pub fn mark_unread(&self, thread: ThreadId) -> Result<()> {
        if self.db.mark_unread(thread)? {
            self.publish_read(thread)?;
        }
        Ok(())
    }

    fn publish_read(&self, thread: ThreadId) -> Result<()> {
        if let Some(t) = self.db.thread(thread)? {
            self.publish_thread(&t);
        }
        Ok(())
    }

    pub fn follower(&self, thread: ThreadId) -> Option<ThreadId> {
        self.db.follower(thread).ok().flatten()
    }

    pub fn set_follower(&self, thread: ThreadId, follower: Option<ThreadId>) {
        let _ = self.db.set_follower(thread, follower);
    }

    fn followed(&self, thread: ThreadId) -> Option<(ThreadId, Thread, String)> {
        let follower = self.follower(thread).filter(|f| *f != thread)?;
        let t = self.db.thread(thread).ok()??;
        let project = self.db.project(t.project).ok()??.name;
        Some((follower, t, project))
    }

    pub fn tell_follower(&self, thread: ThreadId, event: &Event) {
        crate::swarm::on_event(self, thread, event);
        if !matches!(event, Event::TurnCompleted { .. } | Event::Request { .. }) {
            return;
        }
        let Some((follower, t, project)) = self.followed(thread) else {
            return;
        };
        let same_project = self
            .db
            .thread(follower)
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
                    .ok()
                    .and_then(|tail| crate::follow::last_message(&tail, turn)),
                _ => None,
            };
            crate::follow::note(&t, &project, event, last.as_deref())
        } else {
            crate::follow::status_note(&t, &project, event)
        };
        if let Some(text) = text {
            self.say_to(thread, follower, text);
        }
    }

    pub fn tell_follower_text(&self, thread: ThreadId, what: &str) {
        crate::swarm::on_failure(self, thread, what);
        if let Some((follower, t, project)) = self.followed(thread) {
            self.say_to(thread, follower, crate::follow::line(&t, &project, what));
        }
    }

    pub(crate) fn say_to(&self, thread: ThreadId, follower: ThreadId, text: String) {
        match self.db.thread(follower) {
            Ok(Some(f)) if f.hidden_at.is_none() => {}
            _ => {
                self.set_follower(thread, None);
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

    pub fn delivering(&self, thread: ThreadId) -> bool {
        self.delivering.lock().unwrap().contains_key(&thread)
            || self
                .db
                .with(|c| {
                    c.query_row(
                        "SELECT EXISTS (SELECT 1 FROM deliveries WHERE thread = ?1)",
                        [thread.to_string()],
                        |r| r.get(0),
                    )
                })
                .unwrap_or_else(|e| {
                    tracing::warn!(%thread, "couldn't check for messages on their way: {e:#}");
                    false
                })
    }

    pub fn start_pending(&self, t: &Thread) -> Result<bool> {
        Ok(t.status == ThreadStatus::Starting
            && self.delivering.lock().unwrap().contains_key(&t.id)
            && self.db.open_turn(t.id)?.is_none())
    }

    pub fn deliveries(&self) -> Vec<(String, Delivery)> {
        let found = self.db.with(|c| {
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
        });
        found.unwrap_or_else(|e| {
            tracing::warn!("couldn't read the messages on their way: {e:#}");
            vec![]
        })
    }

    pub fn took(&self, delivery: &str) {
        let taken = self.db.write(|tx| {
            let thread: Option<String> = tx
                .query_row(
                    "DELETE FROM deliveries WHERE id = ?1 RETURNING thread",
                    [delivery],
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
        });
        if let Err(e) = taken {
            tracing::warn!(
                delivery,
                "couldn't record that a runner took a message: {e:#}"
            );
        }
    }

    pub fn redeliver_to(self: &Arc<Self>, machine: MachineId) {
        for (id, d) in self.deliveries() {
            if self.machine_of(d.thread) == Some(machine) {
                self.redeliver(id, d);
            }
        }
    }

    pub fn redeliver_unconnected(self: &Arc<Self>) {
        for (id, d) in self.deliveries() {
            if !self
                .machine_of(d.thread)
                .is_some_and(|m| self.runner_connected(m))
            {
                self.redeliver(id, d);
            }
        }
    }

    pub(crate) fn machine_of(&self, thread: ThreadId) -> Option<MachineId> {
        self.db
            .thread(thread)
            .ok()
            .flatten()
            .and_then(|t| t.machine)
    }

    fn redeliver(self: &Arc<Self>, id: String, d: Delivery) {
        let hub = self.clone();
        tokio::spawn(async move {
            let thread = d.thread;
            if let Err(e) = hub.deliver_tracked(id, d).await {
                hub.hub_notice(thread, NoticeLevel::Error, format!("Couldn't send: {e:#}"));
                let _ = hub.set_thread_status(thread, ThreadStatus::Error);
            }
        });
    }

    pub fn forget_deliveries_before(&self, at: i64) {
        if let Err(e) = self
            .db
            .with(|c| c.execute("DELETE FROM deliveries WHERE at < ?1", [at]))
        {
            tracing::warn!("couldn't forget old messages on their way: {e:#}");
        }
    }

    pub fn settle_strays(&self, now: i64) -> Result<()> {
        for t in self.db.threads()? {
            if self.delivering(t.id) || now - t.updated_at < STRAY_AFTER_MS {
                continue;
            }
            match t.status {
                ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting => {
                    let live = t.machine.and_then(|m| {
                        self.runners
                            .lock()
                            .unwrap()
                            .get(&m)
                            .map(|c| c.live.contains(&t.id))
                    });
                    let gone = match live {
                        Some(live) => !live,
                        None => t.status == ThreadStatus::Starting,
                    };
                    if gone {
                        self.runner_status(t.id, ThreadStatus::Idle)?;
                    }
                }
                ThreadStatus::Idle
                    if t.hidden_at.is_none()
                        && !self.queued(t.id).is_empty()
                        && self.db.last_outcome(t.id)? != Some(TurnOutcome::Failed) =>
                {
                    self.send_next_queued(t.id);
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn set_thread_status(&self, thread: ThreadId, status: ThreadStatus) -> Result<()> {
        if let Some(mut t) = self.db.thread(thread)?
            && t.status != status
        {
            t.status = status;
            t.updated_at = now_ms();
            self.db.update_thread(&t)?;
            self.publish_thread(&t);
        }
        Ok(())
    }

    pub fn hub_notice(&self, thread: ThreadId, level: NoticeLevel, text: impl Into<String>) {
        let _ = self.append(
            thread,
            None,
            now_ms(),
            Event::Notice {
                level,
                text: text.into(),
            },
        );
    }

    pub async fn create_thread(
        self: &Arc<Self>,
        project: ProjectId,
        agent: AgentKind,
        machine: Option<MachineId>,
        settings: AgentSettings,
        input: Vec<InputPart>,
    ) -> Result<Thread> {
        self.create_thread_full(
            Some(project),
            agent,
            machine,
            Cwd::Project,
            settings,
            input,
            false,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_thread_with_options(
        self: &Arc<Self>,
        project: ProjectId,
        agent: AgentKind,
        machine: Option<MachineId>,
        settings: AgentSettings,
        input: Vec<InputPart>,
        fresh: bool,
        max_hours: Option<u32>,
    ) -> Result<Thread> {
        self.create_thread_full(
            Some(project),
            agent,
            machine,
            Cwd::Project,
            settings,
            input,
            fresh,
            max_hours,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_thread_full(
        self: &Arc<Self>,
        project: Option<ProjectId>,
        agent: AgentKind,
        machine: Option<MachineId>,
        cwd: Cwd,
        settings: AgentSettings,
        input: Vec<InputPart>,
        fresh: bool,
        max_hours: Option<u32>,
    ) -> Result<Thread> {
        let t = self.add_thread(
            project, agent, machine, cwd, settings, &input, fresh, max_hours,
        )?;
        self.start_thread(&t, input);
        Ok(t)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_thread(
        self: &Arc<Self>,
        project: Option<ProjectId>,
        agent: AgentKind,
        machine: Option<MachineId>,
        cwd: Cwd,
        settings: AgentSettings,
        input: &[InputPart],
        fresh: bool,
        max_hours: Option<u32>,
    ) -> Result<Thread> {
        let p = match project {
            Some(pid) => self
                .db
                .project(pid)?
                .ok_or_else(|| anyhow!("no such project"))?,
            None => {
                let m = machine
                    .ok_or_else(|| anyhow!("choose a project or a computer to start a thread"))?;
                self.ensure_personal_project(m)?
            }
        };
        let target_machine = machine.or(p.default_machine);
        let personal_target = target_machine
            .and_then(|id| self.db.machine(id).ok().flatten())
            .is_some_and(|m| m.provider == "existing")
            || p.provider == "existing";
        let resolved_cwd = match cwd {
            Cwd::Swarm(c) => c,
            Cwd::Picked(c) if !c.trim().is_empty() && personal_target => c.trim().to_string(),
            Cwd::Picked(c) if !c.trim().is_empty() => {
                bail!("custom folders are only supported on paired computers")
            }
            Cwd::Picked(_) | Cwd::Project if p.personal => "~".into(),
            Cwd::Picked(_) | Cwd::Project => Self::project_cwd(&p),
        };
        let mut s = match self.pick(agent) {
            Some(k) => AgentSettings {
                permission_mode: None,
                ..k.settings
            },
            None if agent == AgentKind::Claude => AgentSettings {
                permission_mode: None,
                ..p.settings.clone()
            },
            None => AgentSettings::default(),
        };
        s.merge(&settings);
        let id = new_id();
        let resolved_machine = if fresh {
            let m = self.providers.reserve_ephemeral(self, &p, id, max_hours)?;
            Some(m.id)
        } else {
            machine.or(p.default_machine)
        };
        let now = now_ms();
        let t = Thread {
            id,
            project: p.id,
            title: title_from(input),
            agent,
            machine: resolved_machine,
            session_id: None,
            cwd: resolved_cwd,
            settings: s,
            status: ThreadStatus::Starting,
            last_seq: 0,
            last_reply_seq: 0,
            seen_seq: 0,
            created_at: now,
            updated_at: now,
            pinned_at: None,
            settled_at: None,
            hidden_at: None,
            started_by: None,
            worker: None,
        };
        if let Err(e) = self.db.insert_thread(&t) {
            if fresh
                && let Some(m) = resolved_machine
                && let Err(e) = self
                    .db
                    .retire_machine(m, &super::hash_token(&super::new_token("removed")))
            {
                tracing::warn!(machine = %m, "couldn't drop a temporary machine no thread took: {e:#}");
            }
            return Err(e);
        }
        self.publish_thread(&t);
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
                    hub.hub_notice(id, NoticeLevel::Error, format!("Couldn't start: {e:#}"));
                    let _ = hub.set_thread_status(id, ThreadStatus::Error);
                    hub.tell_follower_text(id, &format!("couldn't start: {e:#}"));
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
        let Some(machine) = self.db.thread(id).ok().flatten().and_then(|t| t.machine) else {
            return;
        };
        let local_claude = matches!(
            self.db.machine(machine),
            Ok(Some(m)) if m.provider == "existing" && !m.use_hub_claude
        );
        let env = match self.agent_env_for_machine(AgentKind::Claude, machine) {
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
        let Ok(Some(mut t)) = self.db.thread(id) else {
            return;
        };
        if t.title != seed {
            return;
        }
        t.title = title;
        if self.db.update_thread(&t).is_ok() {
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
    pub fn queued(&self, thread: ThreadId) -> Vec<Queued> {
        self.db.with(|c| queue_of(c, thread)).unwrap_or_else(|e| {
            tracing::warn!(%thread, "couldn't read the queue: {e:#}");
            vec![]
        })
    }

    fn publish_queue(&self, thread: ThreadId, items: Vec<Queued>) {
        self.publish(Outbound::Thread(thread, HubToApp::Queue { thread, items }));
    }

    pub(crate) fn take_queue(&self, thread: ThreadId) -> Result<Vec<Queued>> {
        let items = self.db.write(|tx| {
            let items = queue_of(tx, thread)?;
            tx.execute("DELETE FROM queue WHERE thread = ?1", [thread.to_string()])?;
            Ok(items)
        })?;
        if !items.is_empty() {
            self.publish_queue(thread, vec![]);
        }
        Ok(items)
    }

    fn take_queued(&self, thread: ThreadId, id: Option<&str>) -> Result<Option<Queued>> {
        let taken = self.db.write(|tx| {
            let mut items = queue_of(tx, thread)?;
            let Some(at) = items.iter().position(|q| id.is_none_or(|id| q.id == id)) else {
                return Ok(None);
            };
            let item = items.remove(at);
            tx.execute(
                "DELETE FROM queue WHERE thread = ?1 AND id = ?2",
                params![thread.to_string(), item.id],
            )?;
            Ok(Some((item, items)))
        })?;
        Ok(taken.map(|(item, items)| {
            self.publish_queue(thread, items);
            item
        }))
    }

    pub fn busy(&self, thread: ThreadId) -> bool {
        matches!(
            self.db.thread(thread),
            Ok(Some(t)) if matches!(
                t.status,
                ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
            )
        )
    }

    pub fn enqueue(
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
        let items = self.db.write(|tx| {
            tx.execute(
                "INSERT INTO queue (thread, id, input, at) VALUES (?1, ?2, ?3, ?4)",
                params![thread.to_string(), item.id, json(&item.input), item.at],
            )?;
            queue_of(tx, thread)
        })?;
        self.publish_queue(thread, items);
        Ok(item)
    }

    pub fn first_send(&self, id: &str) -> bool {
        self.db.first_send(id, now_ms()).unwrap_or(true)
    }

    pub fn unqueue(&self, thread: ThreadId, id: &str) -> Result<Option<Queued>> {
        self.take_queued(thread, Some(id))
    }

    pub(crate) fn send_next_queued(&self, thread: ThreadId) {
        let next = match self.take_queued(thread, None) {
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

    pub async fn send_once(
        self: &Arc<Self>,
        thread: ThreadId,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
        queue: bool,
        client_id: Option<String>,
    ) -> Result<bool> {
        if let Some(id) = &client_id
            && !self.first_send(id)
        {
            return Ok(self.queued(thread).iter().any(|q| q.id == *id));
        }
        if !matches!(&input[..], [InputPart::Text { text }] if text == crate::schedule::COMPACT)
            && let Some(m) = self.machine_of(thread)
        {
            self.compact_woke.lock().unwrap().remove(&m);
        }
        if queue && self.busy(thread) {
            self.enqueue(thread, input, client_id)?;
            return Ok(true);
        }
        let hub = self.clone();
        tokio::spawn(async move {
            if let Err(e) = hub.deliver(thread, input, settings).await {
                hub.hub_notice(thread, NoticeLevel::Error, format!("Couldn't send: {e:#}"));
                let _ = hub.set_thread_status(thread, ThreadStatus::Error);
                hub.tell_follower_text(thread, &format!("couldn't take a message: {e:#}"));
                if let Some(client_id) = client_id {
                    hub.publish(Outbound::Thread(
                        thread,
                        HubToApp::NotSent { thread, client_id },
                    ));
                }
            }
        });
        Ok(false)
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
        self.db.with(|c| {
            c.execute(
                "INSERT INTO deliveries (id, thread, input, settings, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    id,
                    thread.to_string(),
                    json(&d.input),
                    d.settings.as_ref().map(json),
                    d.at
                ],
            )
        })?;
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
                .with(|c| c.execute("DELETE FROM deliveries WHERE id = ?1", [&id]))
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

    async fn deliver_now(
        self: &Arc<Self>,
        thread: ThreadId,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
        delivery: Option<String>,
    ) -> Result<()> {
        let mut t = self
            .db
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let mut dirty = false;
        if t.settled_at.is_some() {
            t.settled_at = None;
            dirty = true;
        }
        if let Some(s) = &settings {
            t.settings.merge(s);
            dirty = true;
        }
        if dirty {
            self.db.update_thread(&t)?;
            self.publish_thread(&t);
        }
        if let Some(m) = t.machine
            && self.going_to_sleep(m)
        {
            self.set_thread_status(thread, ThreadStatus::Starting)?;
            self.wait_for_sleep(m).await;
        }
        if !t.machine.is_some_and(|m| self.runner_connected(m)) {
            self.set_thread_status(thread, ThreadStatus::Starting)?;
        }
        let machine = self.ensure_machine(&mut t).await?;
        self.touch_machine(machine);
        if let Some(log) = self.take_setup_failed(t.project)? {
            self.hub_notice(
                thread,
                NoticeLevel::Warning,
                format!("The machine's setup failed, so it may be missing tools. The end of its log:\n\n```\n{log}\n```"),
            );
        }
        let p = self
            .db
            .project(t.project)?
            .ok_or_else(|| anyhow!("no such project"))?;
        let tools = crate::tools::defs_for_async(self, &p, machine).await;
        let given = self.given_env(&p);
        let context = self.runtime_context(&p, &given);
        let agent_env = {
            let mut env = self.agent_env_for_machine(t.agent, machine)?;
            env.extend(given);
            env
        };
        let notes = self.launch_notes(thread)?;
        let spec = StartSpec {
            thread,
            agent: t.agent,
            cwd: t.cwd.clone(),
            extra_dirs: vec![],
            resume_session: t.session_id.clone(),
            settings: t.settings.clone(),
            next_seq: self.db.runner_seq(thread)? + 1,
            tools,
            repos: p.repos.clone(),
            agent_env,
            moved_from: notes.moved_from,
            fork_of: notes.fork_of,
            resume_at: notes.resume_at,
            context: Some(context),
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
        if let Some(c) = self.runners.lock().unwrap().get_mut(&machine) {
            c.live.insert(thread);
        }
        Ok(())
    }

    pub(crate) async fn ensure_machine(self: &Arc<Self>, t: &mut Thread) -> Result<MachineId> {
        if let Some(m) = t.machine {
            if self.is_ephemeral(m) {
                let p = self
                    .db
                    .project(t.project)?
                    .ok_or_else(|| anyhow!("no such project"))?;
                return self.providers.ensure_ephemeral(self, &p, m).await;
            }
            if self.runner_connected(m) && !self.providers.is_starting(m) {
                self.prepare_paired(t.project, m).await?;
                return Ok(m);
            }
            let machine = self.db.machine(m)?;
            if let Some(machine) = machine
                && machine.provider == "existing"
                && machine.status != MachineStatus::Destroyed
            {
                bail!("{} is offline", machine.name);
            }
        }
        let p = self
            .db
            .project(t.project)?
            .ok_or_else(|| anyhow!("no such project"))?;
        let m = self.providers.start_for_project(self, &p).await?;
        self.prepare_paired(p.id, m).await?;
        if t.machine != Some(m) {
            t.machine = Some(m);
            self.db.reset_runner_seq(t.id)?;
            self.db.update_thread(t)?;
            self.publish_thread(t);
        }
        Ok(m)
    }

    pub(crate) async fn prepare_paired(
        &self,
        project: ProjectId,
        machine: MachineId,
    ) -> Result<()> {
        if !matches!(self.db.machine(machine)?, Some(m) if m.provider == "existing") {
            return Ok(());
        }
        if !self.machine_prefs(machine).apply_kit {
            if let Some(c) = self.runners.lock().unwrap().get_mut(&machine) {
                c.prepared.insert(project);
            }
            return Ok(());
        }
        let done = self
            .runners
            .lock()
            .unwrap()
            .get(&machine)
            .is_some_and(|c| c.prepared.contains(&project));
        if done {
            return Ok(());
        }
        let p = self
            .db
            .project(project)?
            .ok_or_else(|| anyhow!("no such project"))?;
        crate::kit::prepare(self, &p, machine).await?;
        if let Some(c) = self.runners.lock().unwrap().get_mut(&machine) {
            c.prepared.insert(project);
        }
        Ok(())
    }

    pub fn change_thread(self: &Arc<Self>, thread: ThreadId, c: super::ThreadChange) -> Result<()> {
        let mut t = self
            .db
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let now = now_ms();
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
            if h {
                crate::reminders::clear_thread(self, thread);
            }
        }
        self.db.update_thread(&t)?;
        self.publish_thread(&t);
        if c.settled == Some(true) || c.hidden == Some(true) {
            let hub = self.clone();
            tokio::spawn(async move {
                crate::lifecycle::retire_thread_ephemeral(&hub, thread).await;
            });
        }
        if let Some(s) = c.settings {
            self.update_settings(thread, s)?;
        }
        Ok(())
    }

    pub fn update_settings(&self, thread: ThreadId, settings: AgentSettings) -> Result<()> {
        let mut t = self
            .db
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        t.settings.merge(&settings);
        self.db.update_thread(&t)?;
        self.publish_thread(&t);
        if let Some(m) = t.machine {
            let live = self
                .runners
                .lock()
                .unwrap()
                .get(&m)
                .map(|c| c.live.contains(&thread))
                .unwrap_or(false);
            if live {
                self.send_runner(m, HubMsg::Settings { thread, settings })?;
            }
        }
        Ok(())
    }

    pub async fn machine_for_thread(&self, thread: ThreadId) -> Result<(Thread, MachineId)> {
        let t = self
            .db
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let m = t
            .machine
            .ok_or_else(|| anyhow!("This thread has no machine yet."))?;
        if self.runner_connected(m) {
            return Ok((t, m));
        }
        let Some(machine) = self.db.machine(m)? else {
            bail!("This thread's machine is gone. Send a message to carry on on a new one.");
        };
        if !self.makes_machine(m) {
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
            .thread(thread)?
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

    pub fn mark_started_by(&self, thread: ThreadId, parent: ThreadId) {
        let _ = self.db.set_started_by(thread, parent);
        if let Ok(Some(t)) = self.db.thread(thread) {
            self.publish_thread(&t);
        }
    }

    pub async fn sweep_hidden(self: &Arc<Self>, now: i64) -> Result<usize> {
        let Some(days) = self.retention_days() else {
            return Ok(0);
        };
        let threads = self.db.threads()?;
        let needed: HashSet<ThreadId> = self.db.with(|c| {
            c.prepare("SELECT fork_thread FROM threads WHERE session_id IS NULL AND fork_thread IS NOT NULL")?
                .query_map([], |r| Ok(uuid(r.get(0)?)))?
                .collect()
        })?;
        let mut n = 0;
        for t in threads {
            let old = t.hidden_at.is_some_and(|at| now - at > days * 86_400_000);
            if old
                && t.pinned_at.is_none()
                && !needed.contains(&t.id)
                && self.db.thread(t.id)?.is_some()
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
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if t.hidden_at.is_none() {
            bail!("move the thread to the trash first");
        }
        crate::swarm::delete_workers(self, &t).await?;
        self.discard_thread(&t).await
    }

    pub(crate) async fn discard_thread(self: &Arc<Self>, t: &Thread) -> Result<()> {
        crate::reminders::clear_thread(self, t.id);
        self.stop_live(t);
        self.cleanup_uploads(t);
        crate::lifecycle::retire_thread_ephemeral(self, t.id).await;
        self.remove_thread(t.id)
    }

    pub(crate) fn cleanup_uploads(&self, t: &Thread) {
        if let Some(m) = t.machine
            && self.runner_connected(m)
        {
            let _ = self.send_runner(m, HubMsg::CleanupUploads { thread: t.id });
        }
    }

    pub fn auto_settle(&self, now: i64) -> Result<usize> {
        let Some(days) = self.auto_settle_days() else {
            return Ok(0);
        };
        let cutoff = days * 86_400_000;
        let mut n = 0;
        for mut t in self.db.threads()? {
            if t.hidden_at.is_some()
                || t.settled_at.is_some()
                || t.pinned_at.is_some()
                || t.status != ThreadStatus::Idle
                || self.delivering(t.id)
                || !self.queued(t.id).is_empty()
            {
                continue;
            }
            if now - t.updated_at >= cutoff {
                t.settled_at = Some(now);
                self.db.update_thread(&t)?;
                self.publish_thread(&t);
                n += 1;
            }
        }
        Ok(n)
    }

    pub fn remove_thread(&self, thread: ThreadId) -> Result<()> {
        self.db.delete_thread(thread)?;
        self.live_status.lock().unwrap().remove(&thread);
        self.working.lock().unwrap().remove(&thread);
        self.publish(Outbound::All(HubToApp::ThreadRemoved { thread }));
        Ok(())
    }

    pub async fn move_thread(
        self: &Arc<Self>,
        thread: ThreadId,
        target: Option<MachineId>,
    ) -> Result<Thread> {
        let mut t = self
            .db
            .thread(thread)?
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
            .project(t.project)?
            .ok_or_else(|| anyhow!("no such project"))?;
        if let Some(m) = target {
            let tm = self
                .db
                .machine(m)?
                .ok_or_else(|| anyhow!("no such machine"))?;
            if !self.runner_connected(m) {
                bail!("{} is offline", tm.name);
            }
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
        t = self
            .db
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        t.machine = target;
        t.status = ThreadStatus::Idle;
        t.updated_at = now_ms();
        t.cwd = match target {
            Some(m) if p.default_machine == Some(m) => Self::project_cwd(&p),
            _ => format!("~/projects/{}", p.name),
        };
        self.db.reset_runner_seq(thread)?;
        self.db.update_thread(&t)?;
        self.publish_thread(&t);
        if from_cwd != t.cwd {
            self.set_moved_from(thread, &from_cwd)?;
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
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let session = t
            .session_id
            .clone()
            .ok_or_else(|| anyhow!("this thread hasn't started a session yet"))?;
        let marks = self.db.turn_marks(thread)?;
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
            worker: None,
            ..t.clone()
        };
        self.db.insert_thread(&n)?;
        self.db.copy_events(thread, n.id, seq)?;
        self.db.with(|c| {
            c.execute(
                "UPDATE threads SET fork_session = ?2, fork_message = ?3, fork_thread = ?4 WHERE id = ?1",
                params![n.id.to_string(), session, anchor, thread.to_string()],
            )
        })?;
        let n = self
            .db
            .thread(n.id)?
            .ok_or_else(|| anyhow!("fork failed"))?;
        self.publish_thread(&n);
        Ok(n)
    }

    pub fn rewind_point(
        &self,
        thread: ThreadId,
        turn: &str,
    ) -> Result<(i64, Option<String>, Vec<String>)> {
        let marks = self.db.turn_marks(thread)?;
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
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if matches!(
            t.status,
            ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
        ) {
            bail!("stop the agent first");
        }
        let (seq, anchor, turns) = self.rewind_point(thread, &turn)?;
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
        self.db.delete_events_after(thread, seq)?;
        match anchor {
            Some(a) => self.set_resume_at(thread, &a)?,
            None => {
                let mut t2 = self
                    .db
                    .thread(thread)?
                    .ok_or_else(|| anyhow!("no such thread"))?;
                t2.session_id = None;
                self.db.update_thread(&t2)?;
            }
        }
        if let Some(t2) = self.db.thread(thread)? {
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
    pub fn launch_notes(&self, thread: ThreadId) -> Result<LaunchNotes> {
        self.db.with(|c| {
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
        })
    }

    pub fn set_moved_from(&self, thread: ThreadId, from: &str) -> Result<()> {
        self.db.with(|c| {
            c.execute(
                "UPDATE threads SET moved_from = ?2 WHERE id = ?1",
                params![thread.to_string(), from],
            )
            .map(|_| ())
        })
    }

    pub fn set_resume_at(&self, thread: ThreadId, message: &str) -> Result<()> {
        self.db.with(|c| {
            c.execute(
                "UPDATE threads SET resume_at = ?2 WHERE id = ?1",
                params![thread.to_string(), message],
            )
            .map(|_| ())
        })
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
