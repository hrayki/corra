use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::app::HubToApp;
use corra_proto::runner::{HubMsg, RunnerRequest, RunningThread};
use corra_proto::*;
use rusqlite::{OptionalExtension, params};
use serde_json::Value;

use super::requests::RequestId;
use super::{Hub, Outbound};
use crate::db::{from_json, json, uuid};

const FINISH_AFTER_AGENTS: Duration = Duration::from_secs(15);
const HELD_AFTER_RESTART: Duration = Duration::from_secs(60);

pub struct LocalThreadSync {
    pub thread: ThreadId,
    pub title: String,
    pub agent: AgentKind,
    pub cwd: String,
    pub settings: AgentSettings,
    pub session_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Hub {
    pub fn runner_connected(&self, machine: MachineId) -> bool {
        self.runners.lock().unwrap().contains_key(&machine)
    }

    pub fn sync_local_thread(&self, machine: MachineId, s: LocalThreadSync) -> Result<i64> {
        let m = self
            .db
            .machine(machine)?
            .ok_or_else(|| anyhow!("no such machine"))?;
        if m.provider != "existing" {
            bail!("local thread sync is only allowed for paired computers");
        }
        if let Some(mut existing) = self.db.thread(s.thread)? {
            if existing.machine != Some(machine) {
                bail!("thread belongs to another machine");
            }
            if existing.session_id.is_none() && s.session_id.is_some() {
                existing.session_id = s.session_id;
                existing.updated_at = existing.updated_at.max(s.updated_at);
                self.db.update_thread(&existing)?;
                self.publish_thread(&existing);
            }
            return self.db.runner_seq(s.thread);
        }
        let project = self.ensure_personal_project(machine)?;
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
            pinned_at: None,
            settled_at: None,
            hidden_at: None,
            started_by: None,
            worker: None,
        };
        self.db.insert_thread(&t)?;
        self.publish_thread(&t);
        Ok(0)
    }

    pub fn send_runner_pub(&self, machine: MachineId, msg: HubMsg) -> Result<()> {
        self.send_runner(machine, msg)
    }

    pub(crate) fn send_runner(&self, machine: MachineId, msg: HubMsg) -> Result<()> {
        let runners = self.runners.lock().unwrap();
        let conn = runners
            .get(&machine)
            .ok_or_else(|| anyhow!("machine is not connected"))?;
        conn.tx
            .send(msg)
            .map_err(|_| anyhow!("machine connection closed"))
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
        let id = self.next_id();
        let rx = self.requests.send_runner(id, machine);
        if let Err(e) = self.send_runner(machine, HubMsg::Request { id, body }) {
            self.requests.drop_runner(id);
            return Err(e);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(anyhow!(e)),
            Ok(Err(_)) => Err(anyhow!("machine disconnected")),
            Err(_) => {
                self.requests.drop_runner(id);
                Err(anyhow!("machine did not answer in time"))
            }
        }
    }

    pub fn resolve_pending(&self, machine: MachineId, id: u64, result: Result<Value, String>) {
        if let Some(tx) = self.requests.runner_answered(machine, id) {
            let _ = tx.send(result);
        }
    }

    pub fn append(
        &self,
        thread: ThreadId,
        runner_seq: Option<i64>,
        ts: i64,
        event: Event,
    ) -> Result<()> {
        let Some(stored) = self.db.append_event(thread, runner_seq, ts, &event)? else {
            return Ok(());
        };
        if let Ok(Some(t)) = self.db.thread(thread)
            && let Some(m) = t.machine
        {
            self.touch_machine(m);
        }
        let mut changed = false;
        let mut drain = false;
        if let Some(mut t) = self.db.thread(thread)? {
            match &event {
                Event::Session {
                    session_id, model, ..
                } => {
                    t.session_id = Some(session_id.clone());
                    if t.settings.model.is_none() {
                        t.settings.model = model.clone();
                    }
                    changed = true;
                }
                Event::SettingsChanged { settings } => {
                    t.settings.merge(settings);
                    changed = true;
                }
                Event::TurnStarted { .. } => {
                    t.status = ThreadStatus::Running;
                    t.settled_at = None;
                    changed = true;
                }
                Event::Request { .. } => {
                    t.status = ThreadStatus::Waiting;
                    changed = true;
                }
                Event::RequestResolved { .. } => {
                    let (settled, outcome) = self.settled_status(thread)?;
                    drain = settled == ThreadStatus::Idle
                        && matches!(t.status, ThreadStatus::Running | ThreadStatus::Waiting)
                        && outcome != Some(TurnOutcome::Failed);
                    if t.status != ThreadStatus::Starting
                        || !matches!(settled, ThreadStatus::Idle | ThreadStatus::Error)
                    {
                        t.status = settled;
                    }
                    changed = true;
                }
                Event::TurnCompleted { outcome, .. } => {
                    t.status = if *outcome == TurnOutcome::Failed {
                        ThreadStatus::Error
                    } else {
                        ThreadStatus::Idle
                    };
                    if *outcome == TurnOutcome::Completed
                        && !crate::schedule::is_quiet_turn(self, thread)
                    {
                        self.db.note_reply(thread, stored.seq)?;
                        t.last_reply_seq = stored.seq;
                    }
                    changed = true;
                }
                _ => {}
            }
            if changed {
                t.last_seq = stored.seq;
                t.updated_at = now_ms();
                self.db.update_thread(&t)?;
                self.publish_thread(&t);
            }
        }
        self.publish(Outbound::Thread(
            thread,
            HubToApp::Events {
                thread,
                events: vec![stored],
            },
        ));
        if matches!(event, Event::TurnStarted { .. }) {
            self.drop_held_finish(thread);
        }
        let held = matches!(
            event,
            Event::TurnCompleted {
                outcome: TurnOutcome::Completed,
                ..
            }
        ) && self.working(thread) > 0
            && self.hold_finish(thread, &event).is_ok();
        if !held {
            crate::notify::on_event(self, thread, &event);
            self.tell_follower(thread, &event);
        }
        if matches!(event, Event::TurnCompleted { .. }) {
            self.waiting_from_now(thread);
        }
        if let Event::TurnCompleted { turn, .. } = &event {
            self.cancel_cards_of(thread, turn)?;
        }
        if drain {
            self.send_next_queued(thread);
        }
        match &event {
            Event::TurnStarted { input, .. } => {
                crate::schedule::cancel_continue(self, thread);
                if !matches!(&input[..], [InputPart::Text { text }] if text == crate::schedule::COMPACT)
                {
                    self.quiet_turns.lock().unwrap().remove(&thread);
                    if let Some(m) = self.machine_of(thread) {
                        self.compact_woke.lock().unwrap().remove(&m);
                    }
                }
            }
            Event::TurnCompleted {
                outcome: TurnOutcome::Completed,
                ..
            } => {
                crate::schedule::reset_resumes(&self.db, thread);
                if let Ok(Some(t)) = self.db.thread(thread) {
                    crate::usage::note_turn_completed(self, t.agent);
                }
                self.note_context(thread);
                self.send_next_queued(thread);
            }
            Event::TurnCompleted {
                outcome: TurnOutcome::Interrupted,
                ..
            } => {
                self.note_context(thread);
                self.send_next_queued(thread);
            }
            Event::TurnCompleted {
                outcome: TurnOutcome::Failed,
                resets_at: Some(at),
                error,
                ..
            } => {
                if let Ok(Some(t)) = self.db.thread(thread) {
                    crate::usage::record_limit_hit(self, t.agent, Some(*at), error.as_deref());
                }
                self.note_context(thread);
                crate::schedule::plan_continue(self, thread, *at)
            }
            Event::TurnCompleted {
                outcome: TurnOutcome::Failed,
                resets_at: None,
                error,
                ..
            } => {
                if crate::usage::is_quota_error(error.as_deref())
                    && let Ok(Some(t)) = self.db.thread(thread)
                {
                    crate::usage::record_limit_hit(self, t.agent, None, error.as_deref());
                }
                self.note_context(thread);
            }
            _ => {}
        }
        Ok(())
    }

    fn settled_status(&self, thread: ThreadId) -> Result<(ThreadStatus, Option<TurnOutcome>)> {
        let outcome = self.db.last_outcome(thread)?;
        let status = if !self.db.open_requests(thread)?.is_empty() {
            ThreadStatus::Waiting
        } else if self.db.open_turn(thread)?.is_some() {
            ThreadStatus::Running
        } else if outcome == Some(TurnOutcome::Failed) {
            ThreadStatus::Error
        } else {
            ThreadStatus::Idle
        };
        Ok((status, outcome))
    }

    fn cancel_cards_of(&self, thread: ThreadId, turn: &str) -> Result<()> {
        for e in self.db.open_requests(thread)? {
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
            if of != turn || action == "git.push" || !self.hub_request_pending(id) {
                continue;
            }
            self.cancel_hub_request(thread, id)?;
        }
        Ok(())
    }

    fn note_context(&self, thread: ThreadId) {
        let Some((tokens, at)) = self.context_seen.lock().unwrap().remove(&thread) else {
            return;
        };
        crate::schedule::note_cache_use(self, thread, tokens, at);
    }

    pub fn answer_secret(&self, thread: ThreadId, request: String, value: String) -> Result<()> {
        if value.is_empty() {
            bail!("the secret is empty");
        }
        let id = RequestId::parse(&request);
        if let RequestId::SignIn(_) = id {
            if !self.request_open(thread, &request)? {
                bail!("that sign-in is no longer waiting");
            }
            let t = self
                .db
                .thread(thread)?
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
            )?;
            return Ok(());
        }
        let RequestId::Hub(id) = id else {
            bail!("that request is no longer waiting");
        };
        self.answer_hub_secret(thread, id, value)
    }

    pub(crate) fn request_open(&self, thread: ThreadId, request: &str) -> Result<bool> {
        Ok(self
            .db
            .open_requests(thread)?
            .iter()
            .any(|e| matches!(&e.event, Event::Request { id, .. } if id == request)))
    }

    pub(crate) fn open_request_ids(&self, thread: ThreadId) -> Result<Vec<String>> {
        Ok(self
            .db
            .open_requests(thread)?
            .into_iter()
            .filter_map(|e| match e.event {
                Event::Request { id, .. } => Some(id),
                _ => None,
            })
            .collect())
    }

    pub fn close_open_turn(&self, thread: ThreadId) -> Result<bool> {
        let open = self.db.open_turn(thread)?;
        for id in self.open_request_ids(thread)? {
            if let Some(hub_id) = RequestId::hub_id(&id) {
                self.cancel_hub_request(thread, hub_id)?;
                continue;
            }
            self.append(
                thread,
                None,
                now_ms(),
                Event::RequestResolved {
                    id,
                    response: RequestResponse::Cancelled,
                },
            )?;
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
            },
        )?;
        Ok(true)
    }

    pub fn runner_status(&self, thread: ThreadId, status: ThreadStatus) -> Result<()> {
        let mut status = status;
        if matches!(status, ThreadStatus::Idle | ThreadStatus::Error) {
            if self.close_stray_turn(thread)? {
                self.hub_notice(
                    thread,
                    NoticeLevel::Warning,
                    "The agent stopped working on this turn without ending it, so corra ended it.",
                );
            }
            if self.db.open_requests(thread)?.iter().any(
                |e| matches!(&e.event, Event::Request { id, .. } if RequestId::parse(id).is_hubs()),
            ) {
                status = ThreadStatus::Waiting;
            }
        }
        self.set_thread_status(thread, status)
    }

    fn close_stray_turn(&self, thread: ThreadId) -> Result<bool> {
        for e in self.db.open_requests(thread)? {
            if let Event::Request { id, .. } = e.event
                && !RequestId::parse(&id).is_hubs()
            {
                self.append(
                    thread,
                    None,
                    now_ms(),
                    Event::RequestResolved {
                        id,
                        response: RequestResponse::Cancelled,
                    },
                )?;
            }
        }
        let Some(turn) = self.db.open_turn(thread)? else {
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
            },
        )?;
        Ok(true)
    }

    pub fn stop_task(&self, thread: ThreadId, tool: String) -> Result<()> {
        let t = self
            .db
            .thread(thread)?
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

    pub fn set_background(&self, thread: ThreadId, agents: Option<u32>, commands: Option<u32>) {
        let busy = self.busy(thread);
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
        });
    }

    fn waiting_from_now(&self, thread: ThreadId) {
        self.change_background(thread, |b| {
            if b.commands > 0 {
                b.since = Some(now_ms());
            }
        });
    }

    fn change_background(&self, thread: ThreadId, change: impl FnOnce(&mut super::Background)) {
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
            (before, after)
        };
        if before == after {
            return;
        }
        self.publish(Outbound::All(working_message(thread, &after)));
        if before.agents > 0
            && after.agents == 0
            && self.holds_finish(thread)
            && let Some(hub) = self.me.upgrade()
        {
            tokio::spawn(async move {
                tokio::time::sleep(FINISH_AFTER_AGENTS).await;
                hub.release_finish(thread);
            });
        }
    }

    fn hold_finish(&self, thread: ThreadId, event: &Event) -> Result<()> {
        self.db.with(|c| {
            c.execute(
                "UPDATE threads SET held_finish = ?2 WHERE id = ?1",
                params![thread.to_string(), json(event)],
            )
            .map(|_| ())
        })
    }

    pub fn holds_finish(&self, thread: ThreadId) -> bool {
        let held = self.db.with(|c| {
            c.query_row(
                "SELECT held_finish IS NOT NULL FROM threads WHERE id = ?1",
                [thread.to_string()],
                |r| r.get(0),
            )
            .optional()
        });
        held.unwrap_or_else(|e| {
            tracing::warn!(%thread, "couldn't check for a held finish: {e:#}");
            None
        })
        .unwrap_or(false)
    }

    pub(crate) fn drop_held_finish(&self, thread: ThreadId) {
        if let Err(e) = self.db.with(|c| {
            c.execute(
                "UPDATE threads SET held_finish = NULL WHERE id = ?1",
                [thread.to_string()],
            )
        }) {
            tracing::warn!(%thread, "couldn't drop a held finish: {e:#}");
        }
    }

    fn release_finish(&self, thread: ThreadId) {
        if self.working(thread) > 0 {
            return;
        }
        let taken = self.db.write(|tx| {
            let held: Option<String> = tx
                .query_row(
                    "SELECT held_finish FROM threads WHERE id = ?1",
                    [thread.to_string()],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            tx.execute(
                "UPDATE threads SET held_finish = NULL WHERE id = ?1",
                [thread.to_string()],
            )?;
            held.map(|s| from_json::<Event>(0, s)).transpose()
        });
        let event = match taken {
            Ok(Some(event)) => event,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(%thread, "couldn't take a held finish: {e:#}");
                return;
            }
        };
        crate::notify::on_event(self, thread, &event);
        self.tell_follower(thread, &event);
    }

    pub fn restore_held_finishes(&self) {
        let held = self.db.with(|c| {
            c.prepare("SELECT id FROM threads WHERE held_finish IS NOT NULL")?
                .query_map([], |r| Ok(uuid(r.get(0)?)))?
                .collect::<rusqlite::Result<Vec<ThreadId>>>()
        });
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
                hub.release_finish(thread);
            }
        });
    }

    pub fn restore_background(&self, threads: &[RunningThread]) {
        for t in threads {
            if t.agents.is_some() || t.commands.is_some() {
                self.set_background(t.thread, t.agents, t.commands);
            }
        }
    }

    pub fn background_gone(&self, thread: ThreadId) {
        self.set_background(thread, Some(0), Some(0));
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
            );
        }
    }

    pub fn interrupt(&self, thread: ThreadId) -> Result<Vec<Queued>> {
        let t = self
            .db
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let m = t.machine.ok_or_else(|| anyhow!("thread has no machine"))?;
        self.send_runner(m, HubMsg::Interrupt { thread })?;
        self.take_queue(thread)
    }

    pub fn respond(
        &self,
        thread: ThreadId,
        request: String,
        response: RequestResponse,
    ) -> Result<()> {
        if let Some(id) = RequestId::hub_id(&request) {
            return self.answer_hub(thread, id, response);
        }
        let t = self
            .db
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let m = t.machine.ok_or_else(|| anyhow!("thread has no machine"))?;
        if !self.request_open(thread, &request)? || !self.requests.answer_once(&request) {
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

    pub async fn open_term(&self, thread: ThreadId, cols: u16, rows: u16) -> Result<String> {
        let (t, m) = self.machine_for_thread(thread).await?;
        self.compact_woke.lock().unwrap().remove(&m);
        let term = format!("t{}", new_id().simple());
        self.terms.lock().unwrap().insert(term.clone(), (thread, m));
        let opened = self
            .runner_request(
                m,
                RunnerRequest::TermOpen {
                    term: term.clone(),
                    cwd: t.cwd,
                    cols,
                    rows,
                },
            )
            .await;
        if let Err(e) = opened {
            self.terms.lock().unwrap().remove(&term);
            return Err(e);
        }
        Ok(term)
    }

    pub fn term_machine(&self, thread: ThreadId, term: &str) -> Result<MachineId> {
        match self.terms.lock().unwrap().get(term) {
            Some((t, m)) if *t == thread => Ok(*m),
            _ => Err(anyhow!("that terminal has closed")),
        }
    }

    pub fn makes_machine(&self, machine: MachineId) -> bool {
        self.db
            .machine(machine)
            .ok()
            .flatten()
            .and_then(|m| self.providers.get(&m.provider))
            .is_some_and(|p| p.creates_machines())
    }

    pub fn runner_agents(&self, machine: MachineId, agents: Vec<AgentAvailability>) -> Result<()> {
        let Some(mut info) = self.db.machine(machine)?.and_then(|m| m.info) else {
            return Ok(());
        };
        info.agents = agents;
        self.db.set_machine_info(machine, &info)?;
        self.publish_machine(machine);
        Ok(())
    }

    pub async fn stop_session(&self, machine: MachineId, thread: ThreadId) {
        let was_live = self
            .runners
            .lock()
            .unwrap()
            .get_mut(&machine)
            .map(|c| c.live.remove(&thread));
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
            let live = self
                .runners
                .lock()
                .unwrap()
                .get_mut(&m)
                .map(|c| c.live.remove(&t.id))
                .unwrap_or(false);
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
