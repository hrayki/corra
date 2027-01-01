use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::app::HubToApp;
use corra_proto::runner::{
    GhSignIn, GithubAccount, HubMsg, LocalSession, RunnerMsg, RunnerRequest, RunningThread,
    WaitingCall,
};
use corra_proto::*;
use rusqlite::{OptionalExtension, params};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use super::access::is_access;
use super::approvals::HeldUp;
use super::choices::Listed;
use super::requests::RequestId;
use super::{Hub, Outbound};
use corra_core::{from_json, json, uuid};

const FINISH_AFTER_AGENTS: Duration = Duration::from_secs(15);
const HELD_AFTER_RESTART: Duration = Duration::from_secs(60);
pub(crate) const KNOCK_ANSWERED_WITHIN: Duration = Duration::from_secs(5);
const KNOCK_WAITS: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NoAnswer {
    Gone,
    TooLong,
}

impl std::fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            NoAnswer::Gone => "The machine disconnected. Try again once it's back.",
            NoAnswer::TooLong => "The machine is taking too long to answer. Try again in a moment.",
        })
    }
}

impl std::error::Error for NoAnswer {}

const OLDER_RUNNER: &str = "This machine can't do that until its runner updates, which it does once its threads and terminal commands finish.";

pub struct LocalThreadSync {
    pub thread: ThreadId,
    pub project: Option<ProjectId>,
    pub title: String,
    pub agent: AgentKind,
    pub cwd: String,
    pub settings: AgentSettings,
    pub session_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub pinned_at: Option<i64>,
    pub settled_at: Option<i64>,
    pub hidden_at: Option<i64>,
}

impl LocalThreadSync {
    fn of(msg: RunnerMsg) -> Option<Self> {
        let RunnerMsg::SyncLocalThread {
            thread,
            project,
            title,
            agent,
            cwd,
            settings,
            session_id,
            created_at,
            updated_at,
            pinned_at,
            settled_at,
            hidden_at,
        } = msg
        else {
            return None;
        };
        Some(Self {
            thread,
            project,
            title,
            agent,
            cwd,
            settings,
            session_id,
            created_at,
            updated_at,
            pinned_at,
            settled_at,
            hidden_at,
        })
    }
}

impl Hub {
    pub async fn sync_local_thread(&self, machine: MachineId, s: LocalThreadSync) -> Result<i64> {
        let m = self
            .db
            .machine(machine)
            .await?
            .ok_or_else(|| anyhow!("no such machine"))?;
        if m.provider != "existing" {
            bail!("local thread sync is only allowed for paired computers");
        }
        if let Some(session) = &s.session_id
            && !valid_session_id(session)
        {
            bail!("invalid session id");
        }
        if let Some(existing) = self.db.thread(s.thread).await? {
            if existing.machine != Some(machine) {
                bail!("thread belongs to another machine");
            }
            if let Some(session) = s.session_id {
                let updated = s.updated_at;
                if let Some(t) = self
                    .db
                    .modify_thread(s.thread, move |t| {
                        if t.machine != Some(machine) || t.session_id.is_some() {
                            return false;
                        }
                        t.session_id = Some(session);
                        t.updated_at = t.updated_at.max(updated);
                        true
                    })
                    .await?
                {
                    self.publish_thread(t.id).await;
                }
            }
            return self.db.runner_seq(s.thread).await;
        }
        let (project, notice) = self.offline_project(machine, s.project).await?;
        let title = if s.title.trim().is_empty() {
            "Local thread".to_string()
        } else {
            s.title.trim().chars().take(120).collect()
        };
        let t = Thread {
            id: s.thread,
            project: project.id,
            title,
            agent: s.agent,
            machine: Some(machine),
            session_id: s.session_id,
            cwd: if s.cwd.trim().is_empty() {
                "~".into()
            } else {
                s.cwd.trim().to_string()
            },
            settings: s.settings,
            status: ThreadStatus::Idle,
            last_seq: 0,
            last_reply_seq: 0,
            seen_seq: 0,
            created_at: s.created_at,
            updated_at: s.updated_at,
            pinned_at: s.pinned_at,
            settled_at: s.settled_at,
            hidden_at: s.hidden_at,
            started_by: None,
            started_in: None,
            nested: false,
            worktree: None,
        };
        self.db.insert_thread(&t).await?;
        self.publish_thread(t.id).await;
        if let Some(notice) = notice {
            self.hub_notice(t.id, NoticeLevel::Info, notice).await;
        }
        Ok(0)
    }

    async fn offline_project(
        &self,
        machine: MachineId,
        asked: Option<ProjectId>,
    ) -> Result<(Project, Option<String>)> {
        let asked = match asked {
            Some(id) => self.db.project(id).await?,
            None => None,
        };
        let Some(asked) = asked else {
            return Ok((self.computer_project(machine).await?, None));
        };
        let on_this_computer =
            asked.computer == Some(machine) || asked.default_machine == Some(machine);
        let anywhere = asked.provider == EXISTING_PROVIDER
            && asked.computer.is_none()
            && asked.default_machine.is_none();
        let ran_here = async || -> Result<bool> {
            let threads = self.db.threads_on_machine(machine).await?;
            Ok(threads.iter().any(|t| t.project == asked.id))
        };
        if on_this_computer || (!asked.trusted && (anywhere || ran_here().await?)) {
            return Ok((asked, None));
        }
        let own = self.computer_project(machine).await?;
        let notice = format!(
            "This thread was started offline in {}, which has never run on this computer, so it's in {} instead.",
            asked.name, own.name
        );
        Ok((own, Some(notice)))
    }

    pub fn send_runner_pub(&self, machine: MachineId, msg: HubMsg) -> Result<()> {
        self.send_runner(machine, msg)
    }

    pub(crate) fn send_runner(&self, machine: MachineId, msg: HubMsg) -> Result<()> {
        let runners = self.runners.lock().unwrap();
        runners.get(&machine).ok_or(NoAnswer::Gone)?.send(msg)
    }

    pub(super) fn send_on(&self, machine: MachineId, conn_id: u64, msg: HubMsg) -> Result<()> {
        let runners = self.runners.lock().unwrap();
        let conn = runners.get(&machine).filter(|c| c.conn_id == conn_id);
        conn.ok_or(NoAnswer::Gone)?.send(msg)
    }

    pub async fn runner_request(&self, machine: MachineId, body: RunnerRequest) -> Result<Value> {
        self.runner_request_timeout(machine, body, Duration::from_secs(30))
            .await
    }

    pub async fn runner_request_timeout(
        &self,
        machine: MachineId,
        body: RunnerRequest,
        timeout: Duration,
    ) -> Result<Value> {
        self.runner_request_until(machine, body, tokio::time::sleep(timeout))
            .await
    }

    pub(super) fn ask_runner(
        &self,
        machine: MachineId,
        body: RunnerRequest,
    ) -> Result<(u64, tokio::sync::oneshot::Receiver<Result<Value, String>>)> {
        let id = self.next_id();
        let rx = self.requests.send_runner(id, machine);
        if let Err(e) = self.send_runner(machine, HubMsg::Request { id, body }) {
            self.requests.drop_runner(id);
            return Err(e);
        }
        Ok((id, rx))
    }

    pub async fn runner_request_until(
        &self,
        machine: MachineId,
        body: RunnerRequest,
        give_up: impl std::future::Future<Output = ()>,
    ) -> Result<Value> {
        let (id, rx) = self.ask_runner(machine, body)?;
        tokio::select! {
            answer = rx => match answer {
                Ok(Ok(v)) => Ok(v),
                Ok(Err(e)) => Err(anyhow!(e)),
                Err(_) => Err(NoAnswer::Gone.into()),
            },
            () = give_up => {
                self.requests.drop_runner(id);
                Err(NoAnswer::TooLong.into())
            }
        }
    }

    pub fn resolve_pending(&self, machine: MachineId, id: u64, result: Result<Value, String>) {
        if let Some(tx) = self.requests.runner_answered(machine, id) {
            let _ = tx.send(result);
        }
    }

    pub async fn append(
        &self,
        thread: ThreadId,
        runner_seq: Option<i64>,
        ts: i64,
        event: Event,
    ) -> Result<()> {
        self.append_with_seq(thread, runner_seq, ts, event)
            .await
            .map(|_| ())
    }

    pub(crate) async fn append_with_seq(
        &self,
        thread: ThreadId,
        runner_seq: Option<i64>,
        ts: i64,
        event: Event,
    ) -> Result<Option<i64>> {
        let mut event = event;
        self.confirm_images(&mut event).await?;
        let quiet = crate::schedule::is_quiet_turn(self, thread);
        let replied = matches!(
            &event,
            Event::TurnCompleted {
                outcome: TurnOutcome::Completed,
                ..
            }
        ) && !quiet;
        let at = self.db.clock().now(ts.min(now_ms()));
        let appended = self
            .db
            .append_event_with(thread, runner_seq, ts, &event, move |tx, stored| {
                if !quiet {
                    super::news::to_tell(tx, thread, stored.seq, &stored.event)?;
                }
                follow_event(tx, thread, stored, replied, &at)
            })
            .await?;
        let Some((stored, changed)) = appended else {
            return match runner_seq {
                Some(rs) => self.db.event_seq_for_runner_seq(thread, rs).await,
                None => Ok(None),
            };
        };
        let hub_seq = stored.seq;
        self.appended(thread, stored, changed).await?;
        Ok(Some(hub_seq))
    }

    pub(super) async fn appended(
        &self,
        thread: ThreadId,
        stored: StoredEvent,
        changed: Followed,
    ) -> Result<()> {
        let ts = stored.ts;
        let (seq, event) = (stored.seq, stored.event.clone());
        if let Ok(Some(t)) = self.db.thread(thread).await {
            if let Some(m) = t.machine {
                self.touch_machine(m);
                if matches!(event, Event::Session { .. })
                    && let Some(hub) = self.me()
                {
                    crate::import::agent_ready(&hub, m, t.agent);
                }
            }
            if let Some(seen) = Listed::of(&event, ts) {
                self.saw_choices(t.agent, seen).await;
            }
        }
        if let Event::RequestResolved { id, .. } = &event {
            self.requests.unanswer(id);
        }
        let mut drain = false;
        if let Some((t, (drains, moved))) = changed {
            drain = drains;
            if moved && matches!(t.status, ThreadStatus::Idle | ThreadStatus::Error) {
                self.clear_stopping(thread);
            }
            self.publish_thread(t.id).await;
        }
        if let Some(id) = event.message() {
            self.took(id).await;
        }
        self.doing(thread, &event);
        self.publish(Outbound::Thread(
            thread,
            HubToApp::Events {
                thread,
                events: vec![stored],
            },
        ));
        self.pass_on(thread, seq, &event, drain).await?;
        self.after_turn(thread, &event).await;
        Ok(())
    }

    async fn pass_on(&self, thread: ThreadId, seq: i64, event: &Event, drain: bool) -> Result<()> {
        if matches!(event, Event::TurnStarted { .. }) {
            self.drop_held_finish(thread).await;
        }
        if matches!(event, Event::TurnCompleted { .. }) {
            self.clear_stopping(thread);
        }
        let held = matches!(
            event,
            Event::TurnCompleted {
                outcome: TurnOutcome::Completed,
                ..
            }
        ) && self.working(thread) > 0
            && self.hold_finish(thread, seq, event).await.is_ok();
        if !held {
            crate::notify::on_event(self, thread, event).await;
            self.tell_follower(thread, seq, event).await;
        }
        if matches!(event, Event::TurnCompleted { .. }) {
            self.waiting_from_now(thread).await;
        }
        if let Event::TurnCompleted { turn, .. } = event {
            self.cancel_cards_of(thread, turn).await?;
        }
        if drain {
            self.send_next_queued(thread).await;
        }
        Ok(())
    }

    async fn after_turn_started(&self, thread: ThreadId, input: &[InputPart]) {
        crate::schedule::cancel_continue(self, thread).await;
        if matches!(input, [InputPart::Text { text }] if corra_core::notes::compacts(text)) {
            self.compacting.lock().unwrap().insert(thread);
        } else {
            self.compacting.lock().unwrap().remove(&thread);
            self.quiet_turns.lock().unwrap().remove(&thread);
            if let Some(m) = self.machine_of(thread).await {
                self.used_beyond_compacting(m);
            }
        }
    }

    async fn after_turn(&self, thread: ThreadId, event: &Event) {
        if matches!(event, Event::TurnCompleted { .. }) {
            crate::phone::turn_ended(self, thread).await;
        }
        if let Some(hub) = self.me() {
            let done = if let Event::TurnStarted { turn, .. } = event {
                hub.notes_heard(thread, Some(turn)).await
            } else if let Event::TurnCompleted { outcome, .. } = event {
                let heard = match outcome {
                    TurnOutcome::Completed => hub.notes_heard(thread, None).await,
                    TurnOutcome::Interrupted | TurnOutcome::Failed => Ok(()),
                };
                match heard {
                    Ok(()) => Box::pin(hub.turn_ended_access(thread)).await,
                    Err(e) => Err(e),
                }
            } else if let Event::Unread { item } = event {
                let id = item.strip_suffix(":input").unwrap_or(item);
                hub.hold_note(id).await.map(drop)
            } else {
                Ok(())
            };
            if let Err(e) = done {
                tracing::warn!(%thread, "couldn't keep the hub's notes to the thread in step: {e:#}");
            }
        }
        match event {
            Event::TurnStarted { input, .. } => {
                self.after_turn_started(thread, input).await;
                if let Some(hub) = self.me()
                    && let Err(e) = hub.tell_running(thread).await
                {
                    tracing::warn!(%thread, "couldn't tell the agent the hub's notes: {e:#}");
                }
                if let Some(hub) = self.me() {
                    hub.send_what_waited_for_the_start(thread);
                }
            }
            Event::TurnCompleted {
                outcome: TurnOutcome::Completed,
                ..
            } => {
                crate::schedule::reset_resumes(&self.db, thread).await;
                if let Ok(Some(t)) = self.db.thread(thread).await {
                    crate::usage::note_turn_completed(self, &t).await;
                }
                self.note_context(thread).await;
                self.send_next_queued(thread).await;
            }
            Event::TurnCompleted {
                outcome: TurnOutcome::Interrupted,
                ..
            } => {
                self.note_context(thread).await;
                self.send_next_queued(thread).await;
            }
            Event::TurnCompleted {
                outcome: TurnOutcome::Failed,
                resets_at: Some(at),
                error,
                ..
            } => {
                if let Ok(Some(t)) = self.db.thread(thread).await {
                    crate::usage::record_limit_hit(self, &t, Some(*at), error.as_deref()).await;
                }
                self.note_context(thread).await;
                crate::schedule::plan_continue(self, thread, *at).await
            }
            Event::TurnCompleted {
                outcome: TurnOutcome::Failed,
                resets_at: None,
                error,
                ..
            } => {
                if error
                    .as_deref()
                    .is_some_and(corra_proto::turn_error::hits_a_limit)
                    && let Ok(Some(t)) = self.db.thread(thread).await
                {
                    crate::usage::record_limit_hit(self, &t, None, error.as_deref()).await;
                }
                self.note_context(thread).await;
            }
            _ => {}
        }
    }

    async fn cancel_cards_of(&self, thread: ThreadId, turn: &str) -> Result<()> {
        for e in self.db.open_requests(thread).await? {
            let Event::Request {
                id,
                turn: of,
                request: AgentRequest::HubAction { action, .. },
            } = e.event
            else {
                continue;
            };
            let Some(id) = RequestId::hub_id(&id) else {
                continue;
            };
            if of != turn
                || HeldUp::by(&action) != HeldUp::Call
                || !self.hub_request_pending(id).await
            {
                continue;
            }
            self.cancel_hub_request(thread, id).await?;
        }
        Ok(())
    }

    async fn note_context(&self, thread: ThreadId) {
        let compacted = self.compacting.lock().unwrap().remove(&thread);
        let seen = self.context_seen.lock().unwrap().remove(&thread);
        if let Some((tokens, at)) = seen {
            crate::schedule::note_cache_use(self, thread, tokens, at).await;
        }
        if compacted {
            crate::schedule::note_compacted(self, thread).await;
        }
    }

    pub async fn answer_secret(
        &self,
        thread: ThreadId,
        request: String,
        value: String,
    ) -> Result<()> {
        if value.is_empty() {
            bail!("the secret is empty");
        }
        let id = RequestId::parse(&request);
        if let RequestId::SignIn(_) = id {
            if !self.request_open(thread, &request).await? {
                bail!("that sign-in is no longer waiting");
            }
            let t = self
                .db
                .thread(thread)
                .await?
                .ok_or_else(|| anyhow!("no such thread"))?;
            let m = t.machine.ok_or_else(|| anyhow!("thread has no machine"))?;
            self.send_runner(
                m,
                HubMsg::SignIn {
                    thread,
                    request: request.clone(),
                    code: value,
                },
            )?;
            self.append(
                thread,
                None,
                now_ms(),
                Event::RequestResolved {
                    id: request,
                    response: RequestResponse::Allow { always: false },
                },
            )
            .await?;
            return Ok(());
        }
        let RequestId::Hub(id) = id else {
            bail!("that request is no longer waiting");
        };
        self.answer_hub_secret(thread, id, value).await
    }

    pub(crate) async fn request_open(&self, thread: ThreadId, request: &str) -> Result<bool> {
        Ok(self
            .db
            .open_requests(thread)
            .await?
            .iter()
            .any(|e| matches!(&e.event, Event::Request { id, .. } if id == request)))
    }

    pub(crate) async fn open_request_ids(&self, thread: ThreadId) -> Result<Vec<String>> {
        Ok(self
            .db
            .open_requests(thread)
            .await?
            .into_iter()
            .filter_map(|e| match e.event {
                Event::Request { id, .. } => Some(id),
                _ => None,
            })
            .collect())
    }

    pub async fn close_open_turn(&self, thread: ThreadId) -> Result<bool> {
        self.end_turn(thread, true).await
    }

    pub(super) async fn end_turn(&self, thread: ThreadId, with_hub_cards: bool) -> Result<bool> {
        let open = self.db.open_turn(thread).await?;
        for e in self.db.open_requests(thread).await? {
            if is_access(&e.event) {
                continue;
            }
            let Event::Request { id, .. } = e.event else {
                continue;
            };
            match RequestId::hub_id(&id) {
                Some(hub_id) if with_hub_cards => self.cancel_hub_request(thread, hub_id).await?,
                Some(_) => {}
                None => {
                    self.append(
                        thread,
                        None,
                        now_ms(),
                        Event::RequestResolved {
                            id,
                            response: RequestResponse::CANCELLED,
                        },
                    )
                    .await?;
                }
            }
        }
        let Some(turn) = open else {
            return Ok(false);
        };
        self.append(
            thread,
            None,
            now_ms(),
            Event::TurnCompleted {
                turn,
                outcome: TurnOutcome::Interrupted,
                usage: None,
                error: None,
                anchor: None,
                resets_at: None,
                summary: None,
                session_lost: false,
            },
        )
        .await?;
        Ok(true)
    }

    pub async fn runner_status(&self, thread: ThreadId, status: ThreadStatus) -> Result<()> {
        if self.starts_unknown_to_runner(thread).await? {
            return Ok(());
        }
        self.runner_status_from(thread, None, status).await
    }

    pub(crate) async fn runner_status_from(
        &self,
        thread: ThreadId,
        was: Option<ThreadStatus>,
        status: ThreadStatus,
    ) -> Result<()> {
        let mut status = status;
        let was_stopping = self.is_stopping(thread);
        if status == ThreadStatus::Running {
            let open = self.db.open_requests(thread).await?;
            if open.iter().any(
                |e| matches!(&e.event, Event::Request { id, .. } if !RequestId::parse(id).is_hubs()),
            ) {
                status = ThreadStatus::Waiting;
            }
        }
        if matches!(status, ThreadStatus::Idle | ThreadStatus::Error) {
            if self.end_turn(thread, false).await? {
                self.hub_notice(
                    thread,
                    NoticeLevel::Warning,
                    "The agent stopped working on this turn without ending it, so Corra ended it.",
                )
                .await;
            }
            if self.db.open_requests(thread).await?.iter().any(|e| {
                matches!(&e.event, Event::Request { id, .. } if RequestId::parse(id).is_hubs())
                    && !is_access(&e.event)
            }) {
                status = ThreadStatus::Waiting;
            }
        }
        let stopped = was_stopping
            && matches!(status, ThreadStatus::Idle | ThreadStatus::Error)
            && self.take_stopping(thread);
        match was {
            Some(was) => self.change_status_from(thread, was, status).await?,
            None => self.set_thread_status(thread, status).await?,
        }
        if stopped && status == ThreadStatus::Idle {
            self.send_next_queued(thread).await;
        } else if status == ThreadStatus::Idle {
            self.send_left_queued(thread).await?;
        } else if matches!(status, ThreadStatus::Running | ThreadStatus::Waiting)
            && let Some(hub) = self.me()
        {
            hub.send_what_waited_for_the_start(thread);
        }
        Ok(())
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

    pub fn working(&self, thread: ThreadId) -> u32 {
        self.background(thread).agents
    }

    pub fn background(&self, thread: ThreadId) -> super::Background {
        self.working
            .lock()
            .unwrap()
            .get(&thread)
            .copied()
            .unwrap_or_default()
    }

    pub fn working_messages(&self) -> Vec<HubToApp> {
        self.working
            .lock()
            .unwrap()
            .iter()
            .map(|(thread, b)| working_message(*thread, b))
            .collect()
    }

    pub async fn set_background(
        &self,
        thread: ThreadId,
        agents: Option<u32>,
        commands: Option<u32>,
    ) {
        let busy = self.busy(thread).await;
        self.change_background(thread, |b| {
            if let Some(a) = agents {
                b.agents = a;
            }
            if let Some(c) = commands {
                if b.commands == 0 && c > 0 && !busy {
                    b.since = Some(now_ms());
                }
                b.commands = c;
            }
        })
        .await;
    }

    async fn waiting_from_now(&self, thread: ThreadId) {
        self.change_background(thread, |b| {
            if b.commands > 0 {
                b.since = Some(now_ms());
            }
        })
        .await;
    }

    async fn change_background(
        &self,
        thread: ThreadId,
        change: impl FnOnce(&mut super::Background),
    ) {
        let (before, after) = {
            let mut w = self.working.lock().unwrap();
            let before = w.get(&thread).copied().unwrap_or_default();
            let mut after = before;
            change(&mut after);
            if after.commands == 0 {
                after.since = None;
            }
            if after.agents == 0 && after.commands == 0 {
                w.remove(&thread);
            } else {
                w.insert(thread, after);
            }
            if before != after {
                self.publish(Outbound::All(working_message(thread, &after)));
            }
            (before, after)
        };
        if before.agents > 0
            && after.agents == 0
            && self.holds_finish(thread).await
            && let Some(hub) = self.me.upgrade()
        {
            tokio::spawn(async move {
                tokio::time::sleep(FINISH_AFTER_AGENTS).await;
                hub.release_finish(thread).await;
            });
        }
    }

    async fn hold_finish(&self, thread: ThreadId, seq: i64, event: &Event) -> Result<()> {
        let held = json(event);
        self.db
            .write(move |c| -> rusqlite::Result<()> {
                let n = c.execute(
                    "UPDATE threads SET held_finish = ?2 WHERE id = ?1",
                    params![thread.to_string(), held],
                )?;
                super::news::told_of(c, thread, seq)?;
                if n > 0 {
                    corra_core::changes::note(c, corra_core::changes::ChangeKind::Thread, thread)?;
                }
                Ok(())
            })
            .await
    }

    pub async fn holds_finish(&self, thread: ThreadId) -> bool {
        let held = self
            .db
            .read(move |c| {
                c.query_row(
                    "SELECT held_finish IS NOT NULL FROM threads WHERE id = ?1",
                    [thread.to_string()],
                    |r| r.get(0),
                )
                .optional()
            })
            .await;
        held.unwrap_or_else(|e| {
            tracing::warn!(%thread, "couldn't check for a held finish: {e:#}");
            None
        })
        .unwrap_or(false)
    }

    pub(crate) async fn drop_held_finish(&self, thread: ThreadId) {
        if let Err(e) = self
            .db
            .write(move |c| -> rusqlite::Result<()> {
                let n = c.execute(
                    "UPDATE threads SET held_finish = NULL WHERE id = ?1",
                    [thread.to_string()],
                )?;
                if n > 0 {
                    corra_core::changes::note(c, corra_core::changes::ChangeKind::Thread, thread)?;
                }
                Ok(())
            })
            .await
        {
            tracing::warn!(%thread, "couldn't drop a held finish: {e:#}");
        }
    }

    async fn release_finish(&self, thread: ThreadId) {
        if self.working(thread) > 0 {
            return;
        }
        let taken = self
            .db
            .write(move |tx| -> rusqlite::Result<Option<(i64, Event)>> {
                let held: Option<String> = tx
                    .query_row(
                        "SELECT held_finish FROM threads WHERE id = ?1",
                        [thread.to_string()],
                        |r| r.get(0),
                    )
                    .optional()?
                    .flatten();
                let n = tx.execute(
                    "UPDATE threads SET held_finish = NULL WHERE id = ?1",
                    [thread.to_string()],
                )?;
                if n > 0 {
                    corra_core::changes::note(tx, corra_core::changes::ChangeKind::Thread, thread)?;
                }
                let Some(event) = held.map(|s| from_json::<Event>(0, s)).transpose()? else {
                    return Ok(None);
                };
                let seq: i64 = tx.query_row(
                    "SELECT COALESCE(MAX(seq), 0) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_completed'",
                    [thread.to_string()],
                    |r| r.get(0),
                )?;
                super::news::to_tell(tx, thread, seq, &event)?;
                Ok(Some((seq, event)))
            })
            .await;
        let (seq, event) = match taken {
            Ok(Some(held)) => held,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(%thread, "couldn't take a held finish: {e:#}");
                return;
            }
        };
        crate::notify::on_event(self, thread, &event).await;
        self.tell_follower(thread, seq, &event).await;
    }

    pub async fn restore_held_finishes(&self) {
        let held = self
            .db
            .read(move |c| {
                c.prepare("SELECT id FROM threads WHERE held_finish IS NOT NULL")?
                    .query_map([], |r| Ok(uuid(r.get(0)?)))?
                    .collect::<rusqlite::Result<Vec<ThreadId>>>()
            })
            .await;
        let held = held.unwrap_or_else(|e| {
            tracing::warn!("couldn't read the held finishes: {e:#}");
            vec![]
        });
        if held.is_empty() {
            return;
        }
        let Some(hub) = self.me.upgrade() else {
            return;
        };
        tokio::spawn(async move {
            tokio::time::sleep(HELD_AFTER_RESTART).await;
            for thread in held {
                hub.release_finish(thread).await;
            }
        });
    }

    pub(super) async fn forget_live(&self, thread: ThreadId) {
        self.doing_nothing(thread);
        self.set_background(thread, Some(0), Some(0)).await;
        self.live_status.lock().unwrap().remove(&thread);
        self.left_context
            .lock()
            .unwrap()
            .retain(|(t, _), _| *t != thread);
        self.status_paces.lock().unwrap().remove(&thread);
        self.status_locks.lock().unwrap().remove(&thread);
    }

    pub async fn restore_background(&self, threads: &[RunningThread]) {
        for t in threads {
            if t.agents.is_some() || t.commands.is_some() {
                self.set_background(t.thread, t.agents, t.commands).await;
            }
        }
    }

    pub async fn background_gone(&self, thread: ThreadId) {
        self.doing_nothing(thread);
        self.set_background(thread, Some(0), Some(0)).await;
        let running = self
            .live_status
            .lock()
            .unwrap()
            .get(&thread)
            .is_some_and(|s| {
                s.get("agents")
                    .and_then(|a| a.as_array())
                    .is_some_and(|a| !a.is_empty())
                    || s.get("background").and_then(|b| b.as_i64()).unwrap_or(0) > 0
            });
        if running {
            self.set_live_status(
                thread,
                serde_json::json!({ "agents": [], "background": 0, "work": [] }),
            )
            .await;
        }
    }

    pub async fn respond(
        &self,
        thread: ThreadId,
        request: String,
        response: RequestResponse,
    ) -> Result<()> {
        self.respond_to_shown(thread, request, response, None).await
    }

    pub async fn respond_to_shown(
        &self,
        thread: ThreadId,
        request: String,
        response: RequestResponse,
        shown: Option<AccessAsk>,
    ) -> Result<()> {
        if let Some(id) = RequestId::hub_id(&request) {
            return self.answer_hub(thread, id, response, shown).await;
        }
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let m = t.machine.ok_or_else(|| anyhow!("thread has no machine"))?;
        let conn = self.runner_conn(m).ok_or(NoAnswer::Gone)?;
        if !self.request_open(thread, &request).await?
            || !self.requests.answer_once(&request, thread, &response, conn)
        {
            bail!("That request is no longer waiting.");
        }
        let sent = self.send_runner(
            m,
            HubMsg::Respond {
                thread,
                request: request.clone(),
                response,
            },
        );
        if sent.is_err() {
            self.requests.unanswer(&request);
        }
        sent
    }

    async fn press_again(&self, machine: MachineId, thread: ThreadId) -> Result<()> {
        let Some(conn) = self.runner_conn(machine) else {
            return Ok(());
        };
        for (request, response) in self.requests.answers_before(thread, conn) {
            if self.request_open(thread, &request).await? {
                self.send_runner(
                    machine,
                    HubMsg::Respond {
                        thread,
                        request,
                        response,
                    },
                )?;
            }
        }
        if let Some(stop) = self.stop_to_repeat(thread, conn) {
            self.send_runner(machine, stop)?;
        }
        Ok(())
    }

    pub async fn open_term(&self, thread: ThreadId, cols: u16, rows: u16) -> Result<String> {
        let (t, m) = self.machine_for_thread(thread).await?;
        self.used_beyond_compacting(m);
        let manager = self.db.project(t.project).await?.is_some_and(|p| p.trusted);
        self.github_recheck().await;
        let term = terminal_of(thread);
        self.runner_request(
            m,
            RunnerRequest::TermOpen {
                term: term.clone(),
                cwd: t.cwd,
                cols,
                rows,
                project: Some(t.project),
                github_sign_in: manager,
            },
        )
        .await?;
        Ok(term)
    }

    pub async fn term_machine(&self, thread: ThreadId, term: &str) -> Result<MachineId> {
        let machine = self.machine_of(thread).await;
        machine
            .filter(|_| term == terminal_of(thread))
            .ok_or_else(|| anyhow!("That terminal has closed."))
    }

    pub(super) fn close_term(&self, t: &Thread) {
        if let Some(m) = t.machine
            && let Err(e) = self.send_runner(
                m,
                HubMsg::TermClose {
                    term: terminal_of(t.id),
                },
            )
        {
            tracing::debug!(thread = %t.id, "couldn't close the thread's terminal: {e:#}");
        }
    }

    async fn sort_terminals(&self, machine: MachineId, open: Vec<String>) -> Result<()> {
        let threads = self.db.threads_on_machine(machine).await?;
        for t in &threads {
            let term = terminal_of(t.id);
            if !open.contains(&term) && self.watched(&[t]) {
                let thread = t.id;
                self.publish(Outbound::Thread(
                    thread,
                    HubToApp::TermExit { thread, term },
                ));
            }
        }
        for term in open {
            if !self.keeps_terminal(machine, &term).await? {
                self.send_runner(machine, HubMsg::TermClose { term })?;
            }
        }
        Ok(())
    }

    async fn keeps_terminal(&self, machine: MachineId, term: &str) -> Result<bool> {
        let Some(thread) = thread_of_terminal(term) else {
            return Ok(false);
        };
        Ok(match self.db.thread(thread).await? {
            Some(t) => t.machine == Some(machine) && t.is_open(),
            None => !self.db.thread_deleted(thread).await?,
        })
    }

    pub async fn makes_machine(&self, machine: MachineId) -> bool {
        self.db
            .machine(machine)
            .await
            .ok()
            .flatten()
            .and_then(|m| self.providers.get(&m.provider))
            .is_some_and(|p| p.creates_machines())
    }

    pub async fn runner_agents(
        self: &Arc<Self>,
        machine: MachineId,
        agents: Vec<AgentAvailability>,
    ) -> Result<()> {
        if self
            .db
            .change_machine_info(machine, move |info| info.agents = agents)
            .await?
        {
            self.publish_machine(machine).await;
            self.learn_choices(machine);
        }
        Ok(())
    }

    pub(super) async fn stop_and_save(&self, t: &Thread) {
        if let Some(m) = t.machine
            && matches!(self.session_on(m, t.id), Session::Live)
        {
            self.stop_session(m, t.id).await;
        }
    }

    pub async fn stop_session(&self, machine: MachineId, thread: ThreadId) {
        let was_live = self.no_longer_live(machine, thread);
        if was_live.is_none() {
            return;
        }
        let _ = self
            .runner_request_timeout(
                machine,
                RunnerRequest::Stop { thread },
                Duration::from_secs(12),
            )
            .await;
    }

    pub fn stop_live(&self, t: &Thread) {
        if let Some(m) = t.machine {
            let live = self.no_longer_live(m, t.id).unwrap_or(false);
            if live {
                let _ = self.send_runner(m, HubMsg::Stop { thread: t.id });
            }
        }
    }
}
fn working_message(thread: ThreadId, b: &super::Background) -> HubToApp {
    HubToApp::Working {
        thread,
        agents: b.agents,
        commands: b.commands,
        since: b.since,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Session {
    Live,
    Gone,
    NoRunner,
    Unknown,
}

struct Holding {
    threads: Vec<RunningThread>,
    waiting: Vec<WaitingCall>,
    terms: Vec<String>,
}

pub struct RunnerConn {
    tx: mpsc::UnboundedSender<HubMsg>,
    live: HashSet<ThreadId>,
    prepared: HashSet<ProjectId>,
    pub(super) conn_id: u64,
    pub(super) ready: bool,
    pub(super) copy: bool,
    api: u32,
    github: Option<GhSignIn>,
}

pub(crate) type Knock = oneshot::Sender<()>;

impl RunnerConn {
    pub(super) fn welcomed(&self) -> bool {
        self.ready
    }

    pub(super) fn send(&self, mut msg: HubMsg) -> Result<()> {
        msg.fit_runner(self.api);
        if msg.since() > self.api {
            if !self.ready {
                bail!(NoAnswer::Gone);
            }
            bail!(OLDER_RUNNER);
        }
        Ok(self.tx.send(msg).map_err(|_| NoAnswer::Gone)?)
    }

    pub(super) fn open(&self) -> bool {
        !self.tx.is_closed()
    }
}

impl Hub {
    pub fn runner_connected(&self, machine: MachineId) -> bool {
        self.runners
            .lock()
            .unwrap()
            .get(&machine)
            .is_some_and(|c| c.ready)
    }

    pub(super) fn runner_conn(&self, machine: MachineId) -> Option<u64> {
        self.runners
            .lock()
            .unwrap()
            .get(&machine)
            .map(|c| c.conn_id)
    }

    pub(super) fn runner_api(&self, machine: MachineId) -> Option<u32> {
        self.runners
            .lock()
            .unwrap()
            .get(&machine)
            .filter(|c| c.ready)
            .map(|c| c.api)
    }

    pub fn runner_attached(&self, machine: MachineId) -> bool {
        self.runners
            .lock()
            .unwrap()
            .get(&machine)
            .is_some_and(RunnerConn::open)
    }

    pub(crate) fn knocks_on(&self, conn_id: u64) -> mpsc::UnboundedReceiver<Knock> {
        let (knock, knocks) = mpsc::unbounded_channel();
        let mut doors = self.doors.lock().unwrap();
        doors.retain(|_, door| !door.is_closed());
        doors.insert(conn_id, knock);
        knocks
    }

    pub async fn runner_answers(&self, machine: MachineId) -> bool {
        if !self.runner_attached(machine) {
            return false;
        }
        let door = self
            .runner_conn(machine)
            .and_then(|conn_id| self.doors.lock().unwrap().get(&conn_id).cloned());
        let (answer, answered) = oneshot::channel();
        if door.is_none_or(|door| door.send(answer).is_err()) {
            return self.runner_attached(machine);
        }
        if let Ok(answer) = tokio::time::timeout(KNOCK_WAITS, answered).await {
            return answer.is_ok();
        }
        self.runner_attached(machine)
    }

    pub async fn attach_runner(
        &self,
        machine: MachineId,
        tx: mpsc::UnboundedSender<HubMsg>,
        live: HashSet<ThreadId>,
    ) -> u64 {
        let _connecting = self.connecting.lock().await;
        let conn_id = self.next_id();
        let _handing = self.github_out.lock().await;
        let standing = self.github_standing_or_none().await.get(&machine).copied();
        let github = self.github_for(standing).await;
        self.runners.lock().unwrap().insert(
            machine,
            RunnerConn {
                tx,
                live,
                prepared: HashSet::new(),
                conn_id,
                ready: true,
                copy: false,
                api: RUNNER_API,
                github: Some(github),
            },
        );
        self.runner_up.notify_waiters();
        conn_id
    }

    pub fn mark_prepared(&self, machine: MachineId, project: ProjectId) {
        if let Some(c) = self.runners.lock().unwrap().get_mut(&machine) {
            c.prepared.insert(project);
        }
    }

    pub(super) fn prepared(&self, machine: MachineId, project: ProjectId) -> bool {
        self.runners
            .lock()
            .unwrap()
            .get(&machine)
            .is_some_and(|c| c.prepared.contains(&project))
    }

    pub(super) fn forget_prepared(&self, machine: MachineId) {
        if let Some(c) = self.runners.lock().unwrap().get_mut(&machine) {
            c.prepared.clear();
        }
    }

    pub(super) fn now_live(&self, machine: MachineId, thread: ThreadId) {
        if let Some(c) = self.runners.lock().unwrap().get_mut(&machine) {
            c.live.insert(thread);
        }
    }

    pub(super) fn session_on(&self, machine: MachineId, thread: ThreadId) -> Session {
        match self.runners.lock().unwrap().get(&machine) {
            None => Session::NoRunner,
            Some(c) if !c.ready => Session::Unknown,
            Some(c) if c.live.contains(&thread) => Session::Live,
            Some(_) => Session::Gone,
        }
    }

    pub(super) fn no_longer_live(&self, machine: MachineId, thread: ThreadId) -> Option<bool> {
        self.runners
            .lock()
            .unwrap()
            .get_mut(&machine)
            .map(|c| c.live.remove(&thread))
    }

    pub fn detach_runner(&self, machine: MachineId) {
        self.runners.lock().unwrap().remove(&machine);
        self.requests.drop_machine(machine);
    }

    fn claim_runner(
        &self,
        machine: MachineId,
        conn_id: u64,
        tx: &mpsc::UnboundedSender<HubMsg>,
    ) -> bool {
        let mut runners = self.runners.lock().unwrap();
        if runners.get(&machine).is_some_and(RunnerConn::open) {
            return false;
        }
        runners.insert(
            machine,
            RunnerConn {
                tx: tx.clone(),
                live: HashSet::new(),
                prepared: HashSet::new(),
                conn_id,
                ready: false,
                copy: false,
                api: RELEASED_RUNNER_API,
                github: None,
            },
        );
        self.handed
            .lock()
            .unwrap()
            .retain(|_, on| runners.values().any(|c| c.conn_id == *on));
        true
    }

    async fn ack_stray(
        &self,
        machine: MachineId,
        thread: ThreadId,
        seq: i64,
        tx: &mpsc::UnboundedSender<HubMsg>,
    ) {
        match self.db.thread(thread).await {
            Ok(t) if t.as_ref().is_none_or(|t| t.machine != Some(machine)) => {
                tell(
                    tx,
                    HubMsg::Ack {
                        thread,
                        seq,
                        hub_seq: None,
                    },
                );
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(%machine, %thread, "couldn't read the thread of an event: {e:#}");
            }
        }
    }

    pub(crate) async fn owns(&self, machine: MachineId, thread: ThreadId) -> bool {
        matches!(self.db.thread(thread).await, Ok(Some(t)) if t.machine == Some(machine))
    }

    pub async fn runner_hello(
        self: &Arc<Self>,
        machine: MachineId,
        conn_id: u64,
        tx: &mpsc::UnboundedSender<HubMsg>,
        hello: RunnerMsg,
    ) -> Result<()> {
        self.machine_log.connected(machine);
        let r = self.greet(machine, conn_id, tx, hello).await;
        if let Err(e) = &r {
            self.machine_log.dropped(machine, Some(format!("{e:#}")));
        }
        r
    }

    async fn greet(
        self: &Arc<Self>,
        machine: MachineId,
        conn_id: u64,
        tx: &mpsc::UnboundedSender<HubMsg>,
        hello: RunnerMsg,
    ) -> Result<()> {
        let RunnerMsg::Hello {
            protocol,
            info,
            threads,
            waiting,
            unsaved,
            fresh,
            copy,
            terms,
        } = hello
        else {
            bail!("expected hello");
        };
        if protocol != PROTOCOL_VERSION {
            bail!("runner speaks protocol {protocol}, hub {PROTOCOL_VERSION}");
        }
        let copy = copy
            && self
                .db
                .machine(machine)
                .await?
                .is_some_and(|m| self.paired(&m));
        if !self.claim_runner_gated(machine, conn_id, tx).await {
            bail!("this machine is already connected");
        }
        let left_unsaved = !unsaved.is_empty();
        self.hello_unsaved(machine, unsaved);
        if let Err(e) = self
            .welcome(
                machine,
                conn_id,
                tx,
                info,
                Holding {
                    threads,
                    waiting,
                    terms,
                },
            )
            .await
        {
            self.release_runner(machine, conn_id);
            return Err(e);
        }
        self.learn_choices(machine);
        crate::import::computer_connected(self, machine);
        if copy {
            self.copy_runner_connected(machine, conn_id, tx).await;
        }
        if (fresh || left_unsaved)
            && !self.runner_behind(machine)
            && let Err(e) = self.save_sessions(machine, tx).await
        {
            tracing::warn!(%machine, "couldn't ask the runner to save its sessions: {e:#}");
        }
        Ok(())
    }

    async fn welcome(
        self: &Arc<Self>,
        machine: MachineId,
        conn_id: u64,
        tx: &mpsc::UnboundedSender<HubMsg>,
        info: MachineInfo,
        holding: Holding,
    ) -> Result<()> {
        let Holding {
            threads,
            waiting,
            terms,
        } = holding;
        {
            let _connecting = self.connecting.lock().await;
            if !self.runner_is_current(machine, conn_id) {
                bail!("the runner went away before it was welcomed");
            }
            if !self
                .db
                .move_machine(machine, MachineStatus::Connected)
                .await?
            {
                bail!("the machine was removed");
            }
        }
        self.db.set_machine_info(machine, &info).await?;
        let api = info.api();
        let reported: Vec<ThreadId> = threads.iter().map(|t| t.thread).collect();
        let (threads, acks) = self.adopt(machine, threads).await?;
        let live: HashSet<ThreadId> = threads.iter().map(|t| t.thread).collect();
        let working: Vec<ThreadId> = threads
            .iter()
            .filter(|t| matches!(t.status, ThreadStatus::Running | ThreadStatus::Waiting))
            .map(|t| t.thread)
            .collect();
        self.end_turns_left_behind(machine, &live).await?;
        self.restore_background(&threads).await;
        self.resume_calls(machine, waiting, tx).await?;
        let handing = self.github_out.lock().await;
        let standing = self.github_standing_or_none().await.get(&machine).copied();
        let github = self.github_for(standing).await;
        tx.send(HubMsg::Welcome {
            machine,
            acks,
            runner: crate::files::runner_build(),
            git_token: self.git_token(machine).await,
            managed: self.makes_machine(machine).await,
            api: Some(RUNNER_API),
            github: Some(github.clone()),
            access: Some(self.access_files(machine).await?),
        })
        .map_err(|_| anyhow!("the runner went away before it was welcomed"))?;
        if let Some(c) = self
            .runners
            .lock()
            .unwrap()
            .get_mut(&machine)
            .filter(|c| c.conn_id == conn_id)
        {
            c.live = live;
            c.ready = true;
            c.api = api;
            c.github = Some(github);
        }
        drop(handing);
        self.stop_strays(machine, tx, reported).await?;
        self.stop_turns_the_hub_ended(conn_id, tx, working).await?;
        self.runner_up.notify_waiters();
        if !self.runner_outdated(machine)
            && let Err(e) = self.sort_terminals(machine, terms).await
        {
            tracing::warn!(%machine, "couldn't sort out the machine's terminals: {e:#}");
        }
        self.welcomed(machine).await;
        Ok(())
    }

    async fn welcomed(self: &Arc<Self>, machine: MachineId) {
        self.redeliver_if_current(machine).await;
        let hub = self.clone();
        tokio::spawn(async move {
            if let Err(e) = hub.place_missed(machine).await {
                tracing::warn!(%machine, "couldn't place what the user allowed: {e:#}");
            }
        });
        self.computer_back(machine).await;
        self.touch_welcomed_machine(machine).await;
        self.publish_machine(machine).await;
        if !self.makes_machine(machine).await
            && let Err(e) = self.computer_project(machine).await
        {
            tracing::warn!(%machine, "couldn't give the computer its project: {e:#}");
        }
    }

    async fn adopt(
        &self,
        machine: MachineId,
        threads: Vec<RunningThread>,
    ) -> Result<(Vec<RunningThread>, Vec<(ThreadId, i64)>)> {
        let mut owned = Vec::with_capacity(threads.len());
        let mut acks = vec![];
        for t in threads {
            if self.owns(machine, t.thread).await {
                acks.push((t.thread, self.db.runner_seq(t.thread).await?));
                owned.push(t);
            }
        }
        Ok((owned, acks))
    }

    async fn stop_strays(
        &self,
        machine: MachineId,
        tx: &mpsc::UnboundedSender<HubMsg>,
        reported: Vec<ThreadId>,
    ) -> Result<()> {
        for thread in reported {
            match self.db.thread(thread).await? {
                Some(t) if t.machine == Some(machine) => continue,
                Some(_) => {}
                None if self.db.thread_deleted(thread).await? => {
                    tell(tx, HubMsg::CleanupUploads { thread });
                }
                None => continue,
            }
            tell(tx, HubMsg::Stop { thread });
        }
        Ok(())
    }

    async fn stop_turns_the_hub_ended(
        &self,
        conn_id: u64,
        tx: &mpsc::UnboundedSender<HubMsg>,
        working: Vec<ThreadId>,
    ) -> Result<()> {
        for thread in working {
            if let Some(turn) = self.db.turn_the_hub_ended(thread).await? {
                tell(tx, self.stop_again(thread, conn_id, turn));
            }
        }
        Ok(())
    }

    async fn claim_runner_gated(
        &self,
        machine: MachineId,
        conn_id: u64,
        tx: &mpsc::UnboundedSender<HubMsg>,
    ) -> bool {
        let _connecting = self.connecting.lock().await;
        self.claim_runner(machine, conn_id, tx)
    }

    async fn end_turns_left_behind(
        self: &Arc<Self>,
        machine: MachineId,
        live: &HashSet<ThreadId>,
    ) -> Result<()> {
        for t in self.db.threads_on_machine(machine).await? {
            if live.contains(&t.id) {
                continue;
            }
            self.background_gone(t.id).await;
            if matches!(
                t.status,
                ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
            ) && !self.start_pending(&t).await?
            {
                self.hub_notice(t.id, NoticeLevel::Warning, super::threads::AGENT_GONE)
                    .await;
                if !self.close_open_turn(t.id).await? {
                    self.tell_follower_text(t.id, "stopped mid-turn because its machine restarted")
                        .await;
                }
                self.change_status_from(t.id, t.status, ThreadStatus::Idle)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn offline_if_gone(&self, machine: MachineId) -> Result<bool> {
        let _connecting = self.connecting.lock().await;
        self.offline_if_gone_locked(machine).await
    }

    pub(crate) async fn offline_if_gone_locked(&self, machine: MachineId) -> Result<bool> {
        if self
            .runners
            .lock()
            .unwrap()
            .get(&machine)
            .is_some_and(RunnerConn::open)
        {
            return Ok(false);
        }
        self.db.move_machine(machine, MachineStatus::Offline).await
    }

    pub async fn from_runner(
        self: &Arc<Self>,
        machine: MachineId,
        tx: &mpsc::UnboundedSender<HubMsg>,
        msg: RunnerMsg,
    ) -> Result<()> {
        match msg {
            RunnerMsg::Hello { .. } => {}
            RunnerMsg::TunnelOpen { id, port } => crate::tunnels::open(self, machine, tx, id, port),
            RunnerMsg::TunnelData { id, data } => crate::tunnels::data(self, machine, tx, id, data),
            RunnerMsg::TunnelTook { id, bytes } => crate::tunnels::took(self, machine, id, bytes),
            RunnerMsg::TunnelClose { id } => crate::tunnels::close(self, machine, id),
            RunnerMsg::PhoneVideo { width, height } => {
                if self.accepts_phone_frames(machine).await {
                    crate::phone::video(self, machine, width, height);
                }
            }
            RunnerMsg::PhoneFrame { data, config, key } => {
                if self.accepts_phone_frames(machine).await {
                    crate::phone::frame(self, machine, data, config, key);
                }
            }
            sync @ RunnerMsg::SyncLocalThread { .. } => {
                if let Some(sync) = LocalThreadSync::of(sync) {
                    self.answer_local_sync(machine, tx, sync).await;
                }
            }
            msg @ (RunnerMsg::Event { .. }
            | RunnerMsg::Delta { .. }
            | RunnerMsg::ThreadStatus { .. }
            | RunnerMsg::Status { .. }
            | RunnerMsg::ThreadEnded { .. }
            | RunnerMsg::Agents { .. }
            | RunnerMsg::TermOutput { .. }
            | RunnerMsg::TermExit { .. }
            | RunnerMsg::Took { .. }
            | RunnerMsg::Saved { .. }
            | RunnerMsg::DiskFull { .. }
            | RunnerMsg::Reply { .. }
            | RunnerMsg::Pull { .. }
            | RunnerMsg::Fetch { .. }
            | RunnerMsg::Change { .. }) => self.from_runner_events(machine, tx, msg).await?,
            RunnerMsg::AgentUsage { .. }
            | RunnerMsg::AgentToken { .. }
            | RunnerMsg::Call { .. }
            | RunnerMsg::Titled { .. } => {}
        }
        Ok(())
    }

    async fn from_runner_events(
        self: &Arc<Self>,
        machine: MachineId,
        tx: &mpsc::UnboundedSender<HubMsg>,
        msg: RunnerMsg,
    ) -> Result<()> {
        let owned = if let RunnerMsg::Event { thread, .. }
        | RunnerMsg::Delta { thread, .. }
        | RunnerMsg::ThreadStatus { thread, .. }
        | RunnerMsg::Status { thread, .. }
        | RunnerMsg::ThreadEnded { thread, .. } = &msg
        {
            self.owns(machine, *thread).await
        } else {
            false
        };
        match msg {
            RunnerMsg::Event {
                thread,
                seq,
                ts,
                event,
            } if owned => {
                if matches!(event, Event::TurnCompleted { .. }) {
                    self.session_saved(machine, thread, false);
                }
                let hub_seq = if answers_for_hub(&event) {
                    tracing::warn!(%machine, %thread, "a machine sent one of the hub's own requests or answers, so it was dropped");
                    None
                } else {
                    self.append_with_seq(thread, Some(seq), ts, event).await?
                };
                tell(
                    tx,
                    HubMsg::Ack {
                        thread,
                        seq,
                        hub_seq,
                    },
                );
            }
            RunnerMsg::Delta {
                thread,
                turn,
                item,
                parent,
                delta,
            } if owned => {
                let delta = LiveDelta {
                    thread,
                    turn,
                    item,
                    parent,
                    delta,
                };
                self.publish(Outbound::Thread(thread, HubToApp::Delta { delta }));
            }
            RunnerMsg::ThreadStatus { thread, status } if owned => {
                self.runner_status(thread, status).await?;
                if !matches!(status, ThreadStatus::Idle | ThreadStatus::Error) {
                    self.press_again(machine, thread).await?;
                }
            }
            RunnerMsg::Status { thread, status } if owned => {
                match serde_json::from_value::<Event>(status) {
                    Ok(status @ Event::Status { .. }) => {
                        let status = serde_json::to_value(status)?;
                        self.machine_status(thread, status).await;
                    }
                    Ok(_) | Err(_) => {
                        tracing::warn!(%machine, %thread, "a machine sent a status the hub doesn't know, so it was dropped");
                    }
                }
                if !self.owns(machine, thread).await {
                    self.forget_live(thread).await;
                }
            }
            RunnerMsg::Event { thread, seq, .. } => self.ack_stray(machine, thread, seq, tx).await,
            RunnerMsg::Delta { .. } | RunnerMsg::ThreadStatus { .. } | RunnerMsg::Status { .. } => {
            }
            RunnerMsg::Agents { agents } => self.runner_agents(machine, agents).await?,
            RunnerMsg::TermOutput { term, data } => self.term_output(machine, term, data).await,
            RunnerMsg::TermExit { term } => self.term_exit(machine, term).await,
            RunnerMsg::Took { delivery } => self.took(&delivery).await,
            RunnerMsg::DiskFull { thread } => self.disk_full(machine, thread).await?,
            RunnerMsg::Saved { thread, ok, error } => self.saved(machine, thread, ok, error).await,
            RunnerMsg::ThreadEnded { thread, error } => {
                self.no_longer_live(machine, thread);
                if owned {
                    self.background_gone(thread).await;
                    let status = if error.is_some() {
                        ThreadStatus::Error
                    } else {
                        ThreadStatus::Idle
                    };
                    self.runner_status(thread, status).await?;
                }
            }
            RunnerMsg::Reply { id, ok, err } => {
                let answer = err.map_or_else(|| Ok(ok.unwrap_or(Value::Null)), Err);
                self.resolve_pending(machine, id, answer);
            }
            RunnerMsg::Pull { after } => self.copy_pull(machine, tx, after).await,
            RunnerMsg::Fetch {
                thread,
                after,
                after_ts,
            } => {
                self.copy_fetch(machine, tx, thread, after, after_ts).await;
            }
            RunnerMsg::Change { id, at, change } => {
                self.copy_change(machine, tx, id, at, change).await;
            }
            RunnerMsg::Hello { .. }
            | RunnerMsg::TunnelOpen { .. }
            | RunnerMsg::TunnelData { .. }
            | RunnerMsg::TunnelTook { .. }
            | RunnerMsg::TunnelClose { .. }
            | RunnerMsg::PhoneVideo { .. }
            | RunnerMsg::PhoneFrame { .. }
            | RunnerMsg::SyncLocalThread { .. }
            | RunnerMsg::AgentUsage { .. }
            | RunnerMsg::AgentToken { .. }
            | RunnerMsg::Call { .. }
            | RunnerMsg::Titled { .. } => {}
        }
        Ok(())
    }

    async fn answer_local_sync(
        self: &Arc<Self>,
        machine: MachineId,
        tx: &mpsc::UnboundedSender<HubMsg>,
        sync: LocalThreadSync,
    ) {
        let thread = sync.thread;
        match self.sync_local_thread(machine, sync).await {
            Ok(seq) => tell(
                tx,
                HubMsg::Ack {
                    thread,
                    seq,
                    hub_seq: None,
                },
            ),
            Err(e) => tracing::warn!(%machine, %thread, "local thread sync refused: {e:#}"),
        }
    }

    async fn thread_of_term(&self, machine: MachineId, term: &str) -> Option<ThreadId> {
        let thread = thread_of_terminal(term)?;
        self.owns(machine, thread).await.then_some(thread)
    }

    async fn term_output(&self, machine: MachineId, term: String, data: String) {
        if let Some(thread) = self.thread_of_term(machine, &term).await {
            self.touch_machine(machine);
            self.publish(Outbound::Thread(
                thread,
                HubToApp::TermOutput { thread, term, data },
            ));
        }
    }

    async fn term_exit(&self, machine: MachineId, term: String) {
        if let Some(thread) = self.thread_of_term(machine, &term).await {
            self.publish(Outbound::Thread(
                thread,
                HubToApp::TermExit { thread, term },
            ));
        }
    }
}

fn answers_for_hub(event: &Event) -> bool {
    matches!(event, Event::Request { id, .. } | Event::RequestResolved { id, .. } if RequestId::parse(id).is_hubs())
        || matches!(
            event,
            Event::Request { request: AgentRequest::HubAction { action, .. }, .. } if action != "agent.sign_in"
        )
}

pub(super) type Followed = Option<(Thread, (bool, bool))>;

pub(super) fn follow_event(
    tx: &rusqlite::Transaction,
    thread: ThreadId,
    stored: &StoredEvent,
    replied: bool,
    at: &corra_core::clock::Hlc,
) -> rusqlite::Result<Followed> {
    let event = &stored.event;
    let settled = if let Event::RequestResolved { id, .. } = event
        && !super::access::asked_access(tx, thread, id)?
    {
        Some(settled_status(tx, thread)?)
    } else {
        None
    };
    if replied {
        corra_core::threads::note_reply(tx, thread, stored.seq)?;
    }
    super::switch::handed_over(tx, thread, event)?;
    let change = |t: &mut Thread| {
        if let Event::Session {
            session_id, model, ..
        } = event
        {
            if valid_session_id(session_id) {
                t.session_id = Some(session_id.clone());
                if t.settings.model.is_none() {
                    t.settings.model.clone_from(model);
                }
            }
        } else if let Event::SettingsChanged { settings } = event {
            t.settings.merge(settings);
        } else if matches!(event, Event::TurnStarted { .. }) {
            t.settled_at = None;
        } else if replied {
            t.last_reply_seq = stored.seq;
        }
        let Some(next) = status_after(t.status, event, settled) else {
            return matches!(event, Event::Session { .. } | Event::SettingsChanged { .. })
                .then_some((false, false));
        };
        let moved = t.status != next.status;
        t.status = next.status;
        t.last_seq = stored.seq;
        t.updated_at = now_ms();
        Some((next.drain, moved))
    };
    corra_core::threads::change_thread_with_clock(tx, thread, change, at)
}

fn settled_status(
    c: &rusqlite::Connection,
    thread: ThreadId,
) -> rusqlite::Result<(ThreadStatus, Option<TurnOutcome>)> {
    let outcome = corra_core::events::last_outcome(c, thread)?;
    let open = corra_core::events::open_requests(c, thread)?;
    let status = if open.iter().any(|e| !is_access(&e.event)) {
        ThreadStatus::Waiting
    } else if corra_core::events::open_turn(c, thread)?.is_some() {
        ThreadStatus::Running
    } else if outcome == Some(TurnOutcome::Failed) {
        ThreadStatus::Error
    } else {
        ThreadStatus::Idle
    };
    Ok((status, outcome))
}

pub(crate) struct NextStatus {
    pub(super) status: ThreadStatus,
    pub(super) drain: bool,
}

pub(crate) fn status_after(
    now: ThreadStatus,
    event: &Event,
    settled: Option<(ThreadStatus, Option<TurnOutcome>)>,
) -> Option<NextStatus> {
    let status = if matches!(event, Event::TurnStarted { .. }) {
        ThreadStatus::Running
    } else if matches!(event, Event::Request { .. }) && !is_access(event) {
        ThreadStatus::Waiting
    } else if let Event::TurnCompleted { outcome, .. } = event {
        match outcome {
            TurnOutcome::Failed => ThreadStatus::Error,
            TurnOutcome::Completed | TurnOutcome::Interrupted => ThreadStatus::Idle,
        }
    } else if matches!(event, Event::RequestResolved { .. }) {
        let (settled, outcome) = settled?;
        let drain = settled == ThreadStatus::Idle
            && matches!(now, ThreadStatus::Running | ThreadStatus::Waiting)
            && outcome != Some(TurnOutcome::Failed);
        let keep_starting = now == ThreadStatus::Starting
            && matches!(settled, ThreadStatus::Idle | ThreadStatus::Error);
        return Some(NextStatus {
            status: if keep_starting { now } else { settled },
            drain,
        });
    } else {
        return None;
    };
    Some(NextStatus {
        status,
        drain: false,
    })
}

pub(crate) fn tell(tx: &mpsc::UnboundedSender<HubMsg>, msg: HubMsg) {
    if tx.send(msg).is_err() {
        tracing::debug!("a runner went away before the hub's answer reached it");
    }
}

const GITHUB_SHARED: &str = "gh has no GitHub sign-in here: this machine also runs threads of projects that aren't managers, and Corra gives the hub's GitHub sign-in only to a machine whose open threads are all manager threads. Settle those threads and let their turns end, or move them to another machine.";
const GITHUB_NO_MANAGER: &str = "gh has no GitHub sign-in here: Corra gives the hub's GitHub sign-in only to a machine whose open threads are all manager threads, and no open manager thread runs on this machine.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    Holds,
    Shares,
    Lacks,
}

const SAVES_WITHIN: Duration = Duration::from_secs(20);
const SAVES_AT_MOST: Duration = Duration::from_secs(5 * 60);
const SAVES_IN_ALL: Duration = Duration::from_secs(10 * 60);
const CHUNKS_A_SECOND: u64 = 16;
const SAVE_AGAIN_AFTER: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub(super) struct Unsaved {
    threads: std::sync::Mutex<HashMap<MachineId, HashSet<ThreadId>>>,
    failing: std::sync::Mutex<HashSet<(MachineId, ThreadId)>>,
    holding: std::sync::Mutex<HashMap<MachineId, Holds>>,
    answered: tokio::sync::Notify,
    moves_until: std::sync::Mutex<HashMap<MachineId, tokio::time::Instant>>,
}

struct Holds {
    asked: tokio::time::Instant,
    told: HashSet<ThreadId>,
}

impl Unsaved {
    pub(super) fn gone(&self) {
        self.answered.notify_waiters();
    }
}

impl Hub {
    async fn github_standing(&self) -> Result<HashMap<MachineId, Standing>> {
        self.db
            .read(|c| {
                c.prepare(
                    "SELECT t.machine, MAX(p.trusted), MIN(p.trusted) FROM threads t
                       JOIN projects p ON p.id = t.project
                      WHERE t.machine IS NOT NULL
                        AND (t.settled_at IS NULL AND t.hidden_at IS NULL
                             OR t.status IN ('starting', 'running', 'waiting'))
                      GROUP BY t.machine",
                )?
                .query_map([], |r| {
                    let standing = match (r.get(1)?, r.get(2)?) {
                        (true, true) => Standing::Holds,
                        (true, false) => Standing::Shares,
                        (false, _) => Standing::Lacks,
                    };
                    Ok((uuid(r.get(0)?), standing))
                })?
                .collect()
            })
            .await
    }

    pub async fn holds_github(&self, machine: MachineId) -> Result<bool> {
        Ok(self.github_standing().await?.get(&machine) == Some(&Standing::Holds))
    }

    async fn github_for(&self, standing: Option<Standing>) -> GhSignIn {
        let why = match standing {
            Some(Standing::Holds) => match crate::github_auth::current(self).await {
                Some(t) => {
                    return GhSignIn::Given(GithubAccount {
                        login: t.login,
                        token: t.access_token,
                    });
                }
                None => crate::github_auth::SIGNED_OUT,
            },
            Some(Standing::Shares) => GITHUB_SHARED,
            Some(Standing::Lacks) | None => GITHUB_NO_MANAGER,
        };
        GhSignIn::Withheld { why: why.into() }
    }

    async fn github_standing_or_none(&self) -> HashMap<MachineId, Standing> {
        self.github_standing().await.unwrap_or_else(|e| {
            tracing::warn!(
                "couldn't tell which machines hold the hub's GitHub sign-in, so none does: {e:#}"
            );
            HashMap::new()
        })
    }

    pub(crate) async fn github_recheck(&self) {
        let mine = self.github_asked.fetch_add(1, Ordering::SeqCst) + 1;
        let _one = self.github_out.lock().await;
        if self.github_checked.load(Ordering::SeqCst) >= mine {
            return;
        }
        let covers = self.github_asked.load(Ordering::SeqCst);
        let standing = self.github_standing_or_none().await;
        let machines: Vec<MachineId> = self
            .runners
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, c)| c.ready)
            .map(|(m, _)| *m)
            .collect();
        for m in machines {
            let sign_in = self.github_for(standing.get(&m).copied()).await;
            if let Some(c) = self.runners.lock().unwrap().get_mut(&m)
                && c.github.as_ref() != Some(&sign_in)
            {
                if c.send(HubMsg::Github {
                    sign_in: sign_in.clone(),
                })
                .is_ok()
                {
                    c.github = Some(sign_in);
                } else {
                    tracing::debug!(machine = %m, "a runner left before it got the hub's GitHub sign-in");
                }
            }
        }
        self.github_checked.store(covers, Ordering::SeqCst);
    }

    async fn redeliver_if_current(self: &Arc<Self>, machine: MachineId) {
        if !self.runner_behind(machine) {
            self.redeliver_to(machine).await;
        }
        self.update_after_connecting(machine).await;
    }

    pub(crate) fn hello_unsaved(&self, machine: MachineId, threads: Vec<ThreadId>) {
        self.unsaved
            .threads
            .lock()
            .unwrap()
            .insert(machine, threads.into_iter().collect());
    }

    pub(crate) fn session_saved(&self, machine: MachineId, thread: ThreadId, ok: bool) {
        let mut unsaved = self.unsaved.threads.lock().unwrap();
        let threads = unsaved.entry(machine).or_default();
        if ok {
            threads.remove(&thread);
            if threads.is_empty() {
                self.unsaved.holding.lock().unwrap().remove(&machine);
            }
        } else {
            threads.insert(thread);
        }
    }

    async fn disk_full(&self, machine: MachineId, thread: ThreadId) -> Result<()> {
        if self.owns(machine, thread).await
            && let Some(m) = self.db.machine(machine).await?
        {
            let text = format!(
                "The disk of {} is full, so the agent can't go on. Free some space there, then send a message.",
                m.name
            );
            self.hub_notice(thread, NoticeLevel::Warning, text).await;
        }
        Ok(())
    }

    async fn saved(&self, machine: MachineId, thread: ThreadId, ok: bool, error: Option<String>) {
        self.session_saved(machine, thread, ok);
        {
            let mut failing = self.unsaved.failing.lock().unwrap();
            match &error {
                Some(_) => failing.insert((machine, thread)),
                None => failing.remove(&(machine, thread)),
            };
        }
        if let Some(e) = error
            && self.owns(machine, thread).await
        {
            tracing::warn!(%machine, %thread, "a machine couldn't save a session: {e}");
            if self.first_told(machine, thread) {
                self.hub_notice(
                    thread,
                    NoticeLevel::Warning,
                    format!(
                        "Couldn't save this session to the hub, so its machine stays on until it can: {e}"
                    ),
                )
                .await;
            }
        }
        self.saves_move(machine, 0);
        self.unsaved.answered.notify_waiters();
    }

    fn first_told(&self, machine: MachineId, thread: ThreadId) -> bool {
        let mut holding = self.unsaved.holding.lock().unwrap();
        holding
            .get_mut(&machine)
            .is_some_and(|h| h.told.insert(thread))
    }

    pub(crate) async fn save_to_let_go(&self, machine: MachineId) {
        {
            let now = tokio::time::Instant::now();
            let mut holding = self.unsaved.holding.lock().unwrap();
            match holding.get_mut(&machine) {
                Some(h) if now - h.asked < SAVE_AGAIN_AFTER => return,
                Some(h) => h.asked = now,
                None => {
                    let told = HashSet::new();
                    holding.insert(machine, Holds { asked: now, told });
                }
            }
        }
        self.save_again(machine).await;
    }

    pub(super) async fn save_again(&self, machine: MachineId) {
        if self.runner_behind(machine) {
            return;
        }
        let asked = self.ask_to_save(machine).await;
        if let Err(e) = asked.and_then(|ask| self.send_runner(machine, ask)) {
            tracing::debug!(%machine, "couldn't ask a machine to save its sessions again: {e:#}");
        }
    }

    pub async fn save_what_isnt(&self, m: &Machine) -> Result<Vec<Thread>> {
        let left = self.unsaved_threads(m).await?;
        if left.is_empty() || !self.runner_connected(m.id) {
            return Ok(left);
        }
        let asked: Vec<_> = left.iter().map(|t| (m.id, t.id)).collect();
        self.unsaved
            .failing
            .lock()
            .unwrap()
            .retain(|f| !asked.contains(f));
        let ask = self.ask_to_save(m.id).await?;
        self.send_runner(m.id, ask)?;
        self.saves_move(m.id, 0);
        let end = tokio::time::Instant::now() + SAVES_IN_ALL;
        loop {
            let answered = self.unsaved.answered.notified();
            tokio::pin!(answered);
            answered.as_mut().enable();
            let left = self.unsaved_threads(m).await?;
            let waits = {
                let failing = self.unsaved.failing.lock().unwrap();
                left.iter().any(|t| !failing.contains(&(m.id, t.id)))
            };
            let until = self.unsaved.moves_until.lock().unwrap().get(&m.id).copied();
            let until = until.map(|at| at.min(end));
            let Some(until) = until.filter(|at| waits && *at > tokio::time::Instant::now()) else {
                return Ok(left);
            };
            if !self.runner_connected(m.id) {
                return Ok(left);
            }
            tokio::select! {
                () = answered => {}
                () = tokio::time::sleep_until(until) => {}
            }
        }
    }

    pub fn saves_move(&self, machine: MachineId, chunks_left: u64) {
        let left = Duration::from_secs(chunks_left / CHUNKS_A_SECOND);
        let until = tokio::time::Instant::now() + (SAVES_WITHIN + left).min(SAVES_AT_MOST);
        let mut moves = self.unsaved.moves_until.lock().unwrap();
        let known = moves.entry(machine).or_insert(until);
        *known = until.max(*known);
    }

    async fn unsaved_threads(&self, m: &Machine) -> Result<Vec<Thread>> {
        let mut threads = self.db.threads_on_machine(m.id).await?;
        threads.retain(|t| t.hidden_at.is_none() && t.session_id.is_some());
        let tells = m.info.as_ref().is_none_or(|i| i.takes_work());
        if self.runner_connected(m.id) && tells {
            let unsaved = self.unsaved.threads.lock().unwrap();
            let unsaved = unsaved.get(&m.id);
            threads.retain(|t| unsaved.is_some_and(|u| u.contains(&t.id)));
        } else {
            let saved = self.db.sessions_saved_since_their_turn(m.id).await?;
            threads.retain(|t| !saved.contains(&t.id));
        }
        Ok(threads)
    }

    pub async fn holds_files(&self, m: &Machine) -> bool {
        if m.info.as_ref().is_some_and(|i| !i.takes_work()) {
            return true;
        }
        let unsaved = self.unsaved.threads.lock().unwrap().get(&m.id).cloned();
        let Some(unsaved) = unsaved.filter(|threads| !threads.is_empty()) else {
            return false;
        };
        match self.db.threads_on_machine(m.id).await {
            Ok(threads) => threads.iter().any(|t| unsaved.contains(&t.id)),
            Err(e) => {
                tracing::warn!(machine = %m.name, "couldn't read the machine's threads, so it's kept: {e:#}");
                true
            }
        }
    }

    pub(crate) async fn save_sessions(
        &self,
        machine: MachineId,
        tx: &mpsc::UnboundedSender<HubMsg>,
    ) -> anyhow::Result<()> {
        tell(tx, self.ask_to_save(machine).await?);
        Ok(())
    }

    async fn ask_to_save(&self, machine: MachineId) -> anyhow::Result<HubMsg> {
        let saved = self.db.sessions_saved_since_their_turn(machine).await?;
        let unsaved = self.unsaved.threads.lock().unwrap().get(&machine).cloned();
        let unsaved = unsaved.unwrap_or_default();
        let sessions: Vec<LocalSession> = self
            .db
            .threads_on_machine(machine)
            .await?
            .into_iter()
            .filter(|t| t.hidden_at.is_none())
            .filter(|t| !saved.contains(&t.id) || unsaved.contains(&t.id))
            .filter_map(|t| {
                Some(LocalSession {
                    thread: t.id,
                    agent: t.agent,
                    session_id: t.session_id?,
                    cwd: t.cwd,
                })
            })
            .collect();
        for s in &sessions {
            self.session_saved(machine, s.thread, false);
        }
        Ok(HubMsg::SaveSessions { sessions })
    }
}
