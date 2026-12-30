use std::collections::hash_map::Entry;
use std::path::PathBuf;
use std::time::Duration;

use corra_core::versions::newer;
use corra_proto::app::HubToApp;
use corra_proto::runner::RunnerMsg;
use corra_proto::*;
use tokio::sync::{mpsc, watch};

use super::{Ending, HeldPrompt, OutTx, Runner, Session, settled, tell};
use crate::agents::{AgentOut, Message, SessionCmd, SessionCtx};
use crate::pull::Workplace;
use crate::{agents, files, git, secrets};

const IGNORED_AFTER: Duration = Duration::from_secs(60);

fn spec_mark(tools: &[ToolDef], env: &[(String, String)]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(&(tools, env)).unwrap_or_default());
    h.finalize().into()
}

impl Session {
    pub(super) fn spec_changed(
        &self,
        next: &StartSpec,
        installed: Option<&AgentAvailability>,
    ) -> bool {
        let cur = &self.spec;
        cur.agent != next.agent
            || files::expand(&cur.cwd) != files::expand(&next.cwd)
            || next.resume_at.is_some()
            || cur.context != next.context
            || cur.shared != next.shared
            || cur.rules != next.rules
            || spec_mark(&cur.tools, &cur.agent_env) != spec_mark(&next.tools, &next.agent_env)
            || self.wants_newer_agent(next, installed)
    }

    fn wants_newer_agent(&self, next: &StartSpec, installed: Option<&AgentAvailability>) -> bool {
        let (Some(wanted), Some(running), Some(installed)) =
            (&next.agent_version, &self.version, installed)
        else {
            return false;
        };
        let can_update = !matches!(installed.update, Some(AgentUpdate::Outdated { .. }));
        self.spec.agent_version != next.agent_version
            && newer(wanted, running)
            && (can_update
                || installed
                    .version
                    .as_ref()
                    .is_some_and(|here| !newer(wanted, here)))
    }
}

fn park_after() -> Duration {
    let minutes = std::env::var("CORRA_PARK_MINUTES")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(30);
    Duration::from_secs(minutes * 60)
}

fn disk_full(e: &anyhow::Error) -> bool {
    e.downcast_ref::<rusqlite::Error>()
        .and_then(rusqlite::Error::sqlite_error_code)
        == Some(rusqlite::ErrorCode::DiskFull)
}

impl Runner {
    pub(super) fn start(
        &mut self,
        mut spec: StartSpec,
        first: Option<HeldPrompt>,
        out: Option<&OutTx>,
    ) {
        let thread = spec.thread;
        self.ended_while_offline.remove(&thread);
        if self.sessions.contains_key(&thread) {
            if let Some(first) = first {
                self.send_to_session(thread, first);
            }
            return;
        }
        let handoff = spec.handoff.take();
        let initial = first.as_ref().map(|m| Message {
            id: m.id.clone(),
            input: m.input.clone(),
            note: handoff,
        });
        if spec
            .resume_session
            .as_deref()
            .is_some_and(|s| !valid_session_id(s))
        {
            spec.resume_session = None;
        }
        if spec
            .fork_of
            .as_ref()
            .is_some_and(|f| !valid_session_id(&f.session))
        {
            spec.fork_of = None;
        }
        spec.next_seq = self.log.next_seq(thread, spec.next_seq);
        let cwd = files::expand(&spec.cwd);
        if let Err(e) = std::fs::create_dir_all(&cwd) {
            tracing::warn!("can't create {}: {e}", cwd.display());
        }
        let mut extra_dirs: Vec<PathBuf> =
            spec.extra_dirs.iter().map(|d| files::expand(d)).collect();
        let uploads = files::upload_dir(thread);
        if std::fs::create_dir_all(&uploads).is_ok() {
            extra_dirs.push(uploads);
        }
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let agent_tx = self.agent_tx.clone();
        tokio::spawn(async move {
            while let Some(o) = ev_rx.recv().await {
                if agent_tx.send((thread, o)).is_err() {
                    break;
                }
            }
        });
        let baseline = git::Baseline::default();
        self.pulls.join(
            thread,
            Workplace {
                root: cwd.clone(),
                repos: spec.repos.clone(),
                baseline: baseline.clone(),
                ours: self.agents.managed(),
            },
        );
        self.sessions.insert(
            thread,
            Session {
                cmds: cmd_tx,
                status: ThreadStatus::Starting,
                next_seq: spec.next_seq,
                agent: spec.agent,
                cwd: cwd.clone(),
                session_id: spec.resume_session.clone(),
                baseline: baseline.clone(),
                spec: spec.clone(),
                idle_since: None,
                background: (0, 0),
                ending: None,
                interrupting: false,
                pending: Default::default(),
                persist_attempts: 0,
                told_disk_full: false,
                held: vec![],
                handed: first.into_iter().collect(),
                returning: vec![],
                turn: None,
                restart: None,
                version: None,
            },
        );
        if let Some(out) = out {
            out.send(RunnerMsg::ThreadStatus {
                thread,
                status: ThreadStatus::Starting,
            });
        }
        self.publish_local_thread(thread);
        let session_out = agents::session::Out::holding(
            ev_tx,
            HarnessInfo::of(spec.agent).images.limits,
            spec.images,
        );
        if self.agents.managed() {
            agents::harness(spec.agent).drop_written_login(&spec.agent_env);
        }
        let ready = self.newer_agent_first(spec.agent, spec.agent_version.as_ref());
        let ctx = SessionCtx {
            baseline,
            pulls: self.pulls.clone(),
            hub_url: self.hub_url.clone(),
            git_token: self.git_token(),
            git_proxy: self.git_proxy_url().map(str::to_string),
            managed: self.agents.managed(),
            hub: self.hub_tx.clone(),
            sync: self.sync.clone(),
            spec,
            cwd,
            extra_dirs,
            out: session_out,
            cmds: cmd_rx,
            initial,
            tokens: Some(self.token_client.clone()),
        };
        agents::spawn(ctx, ready);
    }

    fn checkpoint(&self, thread: ThreadId, turn: String) {
        let Some(s) = self.sessions.get(&thread) else {
            return;
        };
        let baseline = s.baseline.clone();
        let root = s.cwd.clone();
        let tx = self.agent_tx.clone();
        let locked = baseline.clone().try_lock_owned();
        tokio::spawn(async move {
            let mut b = match locked {
                Ok(b) => b,
                Err(_) => baseline.lock_owned().await,
            };
            let repos = git::checkpoint_all(&root, &thread.to_string(), &turn, &b).await;
            if repos.is_empty() {
                return;
            }
            *b = repos
                .iter()
                .map(|r| (r.repo.clone(), r.after.clone()))
                .collect();
            if repos.iter().any(|r| !r.files.is_empty()) {
                let event = Event::Checkpoint { turn, repos };
                if tx.send((thread, AgentOut::Event(event))).is_err() {
                    tracing::debug!(%thread, "the runner stopped before a checkpoint was saved");
                }
            }
        });
    }

    pub(super) fn sync_thread(&self, thread: ThreadId) -> Option<tokio::task::JoinHandle<()>> {
        let s = self.sessions.get(&thread)?;
        let sid = s.session_id.clone()?;
        self.save_session(thread, s.agent, &s.cwd, &sid, false)
    }

    pub(super) fn save_session(
        &self,
        thread: ThreadId,
        agent: AgentKind,
        cwd: &std::path::Path,
        session_id: &str,
        asked: bool,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let out = OutTx(self.bg_tx.clone());
        let unsaved = self.unsaved.clone();
        let counted = self.hub_counts_saves.clone();
        let waiting = self.saves_waiting.clone();
        let key = (thread, session_id.to_string());
        let next = (waiting.clone(), key.clone());
        let saved = move |error: Option<String>| {
            let ok = error.is_none();
            if ok && next.0.lock().unwrap().contains_key(&next.1) {
                return;
            }
            let mut unsaved = unsaved.lock().unwrap();
            if ok {
                unsaved.remove(&thread);
            } else {
                unsaved.insert(thread);
            }
            if counted.load(std::sync::atomic::Ordering::Relaxed) {
                out.send(RunnerMsg::Saved { thread, ok, error });
            }
        };
        if !valid_session_id(session_id) {
            tracing::warn!(%thread, "refusing to save an invalid session id");
            if asked {
                saved(Some("invalid session id".into()));
            }
            return None;
        }
        let Some(sync) = self.sync.clone() else {
            if asked {
                saved(None);
            }
            return None;
        };
        let (done, ends) = watch::channel(false);
        match waiting.lock().unwrap().entry(key.clone()) {
            Entry::Occupied(waiting) => {
                let mut ends = waiting.get().clone();
                return Some(tokio::spawn(async move {
                    if ends.wait_for(|done| *done).await.is_err() {
                        tracing::debug!(%thread, "the save another one joined was dropped");
                    }
                }));
            }
            Entry::Vacant(free) => free.insert(ends),
        };
        self.unsaved.lock().unwrap().insert(thread);
        let harness = agents::harness(agent);
        let base = harness.session_base(cwd);
        let (cwd, session) = (cwd.to_path_buf(), session_id.to_string());
        let turns = self.saves.clone();
        Some(tokio::spawn(async move {
            let _turn = turns.acquire_owned().await.ok();
            let files = async {
                waiting.lock().unwrap().remove(&key);
                let (at, id) = (cwd.clone(), session.clone());
                let files =
                    tokio::task::spawn_blocking(move || harness.session_files(&at, &id)).await?;
                harness.export_session(cwd, session, files).await
            };
            let result = sync.upload_after(agent, thread, &base, files).await;
            if let Err(e) = &result {
                tracing::warn!(%thread, "couldn't save session files to the hub: {e:#}");
            }
            saved(result.err().map(|e| format!("{e:#}")));
            done.send_replace(true);
        }))
    }

    pub(super) fn cmd(&self, thread: ThreadId, cmd: SessionCmd) {
        if let Some(s) = self.sessions.get(&thread) {
            tell(&s.cmds, cmd);
        }
    }

    pub(super) fn park_idle(&mut self, out: Option<&OutTx>) {
        secrets::sweep(&secrets::dir(), secrets::KEPT_FOR);
        if let Some(sync) = &self.sync {
            sync.remember_only(|thread| self.sessions.contains_key(&thread));
        }
        if !self.hub_url.trim().is_empty() {
            match self.log.unsent_images() {
                Ok(keep) => {
                    tokio::task::spawn_blocking(move || {
                        crate::images::Shelf::here().sweep(crate::images::KEPT_FOR, &keep);
                    });
                }
                Err(e) => tracing::warn!(
                    "couldn't read which images unsent events name, so the image shelf wasn't swept: {e:#}"
                ),
            }
        }
        let ignored: Vec<ThreadId> = self
            .sessions
            .iter_mut()
            .filter(|(_, s)| {
                !s.handed.is_empty() && s.idle_since.is_some_and(|t| t.elapsed() >= IGNORED_AFTER)
            })
            .map(|(thread, s)| {
                let handed = std::mem::take(&mut s.handed);
                s.returning.extend(handed);
                *thread
            })
            .collect();
        for thread in ignored {
            tracing::warn!(%thread, "the agent never took a message, so it goes back to its sender");
            self.give_back(thread, out, true);
        }
        let limit = park_after();
        for s in self.sessions.values_mut() {
            if s.ending.is_none()
                && s.pending.is_empty()
                && s.held.is_empty()
                && s.handed.is_empty()
                && settled(s.background, s.idle_since, limit)
            {
                s.ending = Some(Ending::Parking);
                tell(&s.cmds, SessionCmd::Stop);
            }
        }
    }

    pub(super) fn on_agent(&mut self, thread: ThreadId, out: AgentOut, tx: Option<&OutTx>) {
        if matches!(out, AgentOut::RetryPersist) {
            if let Some(s) = self.sessions.get_mut(&thread) {
                let pending = std::mem::take(&mut s.pending);
                for (ts, held) in pending {
                    self.process_output(thread, held, ts, tx);
                }
                self.release_held(thread);
            }
        } else {
            let ready = matches!(
                out,
                AgentOut::Status(ThreadStatus::Idle | ThreadStatus::Error)
            );
            let started = matches!(out, AgentOut::Event(Event::TurnStarted { .. }));
            self.process_output(thread, out, now_ms(), tx);
            if started {
                self.give_back(thread, tx, false);
            }
            if ready {
                self.release_held(thread);
            }
        }
    }

    fn process_output(&mut self, thread: ThreadId, out: AgentOut, ts: i64, tx: Option<&OutTx>) {
        if let Some(s) = self.sessions.get_mut(&thread)
            && !s.pending.is_empty()
        {
            if !matches!(&out, AgentOut::Delta { .. })
                && !matches!(&out, AgentOut::Event(e) if e.is_transient())
            {
                s.pending.push_back((ts, out));
            }
            return;
        }
        match out {
            AgentOut::RetryPersist => {}
            AgentOut::Event(event) if event.is_transient() => self.on_status(thread, event, tx),
            AgentOut::Event(Event::Unread { item }) if self.unseen(thread, &item) => {
                self.give_back(thread, tx, true);
            }
            AgentOut::Event(event) => self.on_event(thread, event, ts, tx),
            AgentOut::Delta {
                turn,
                item,
                parent,
                delta,
            } => {
                let live = LiveDelta {
                    thread,
                    turn,
                    item,
                    parent,
                    delta,
                };
                if let Some(tx) = tx {
                    tx.send(RunnerMsg::Delta {
                        thread,
                        turn: live.turn.clone(),
                        item: live.item.clone(),
                        parent: live.parent.clone(),
                        delta: live.delta.clone(),
                    });
                }
                self.push(HubToApp::Delta { delta: live });
            }
            AgentOut::Status(status) => {
                match status {
                    ThreadStatus::Running | ThreadStatus::Waiting => {
                        self.pulls.in_turn(thread, true);
                    }
                    ThreadStatus::Idle | ThreadStatus::Error => self.pulls.in_turn(thread, false),
                    ThreadStatus::Starting => {}
                }
                if let Some(s) = self.sessions.get_mut(&thread) {
                    s.status = status;
                    s.idle_since = matches!(status, ThreadStatus::Idle | ThreadStatus::Error)
                        .then(std::time::Instant::now);
                    if matches!(status, ThreadStatus::Idle | ThreadStatus::Error) {
                        s.interrupting = false;
                    }
                }
                self.log.status(thread, status);
                self.publish_local_thread(thread);
                if let Some(tx) = tx {
                    tx.send(RunnerMsg::ThreadStatus { thread, status });
                }
            }
            AgentOut::Usage(mut usage) => {
                usage.account = self
                    .sessions
                    .get(&thread)
                    .and_then(|s| s.spec.account.clone());
                if let Some(tx) = tx {
                    tx.send(RunnerMsg::AgentUsage { usage });
                }
            }
            AgentOut::Title(title) => {
                if let Some(tx) = tx {
                    tx.send(RunnerMsg::Titled { thread, title });
                }
            }
            AgentOut::Exited { error } => self.on_exit(thread, error, tx),
        }
    }

    fn unseen(&mut self, thread: ThreadId, item: &str) -> bool {
        let Some(s) = self.sessions.get_mut(&thread) else {
            return false;
        };
        let id = item.strip_suffix(":input");
        let Some(at) = s.handed.iter().position(|m| Some(m.id.as_str()) == id) else {
            return false;
        };
        let prompt = s.handed.remove(at);
        s.returning.push(prompt);
        true
    }

    fn on_status(&mut self, thread: ThreadId, event: Event, tx: Option<&OutTx>) {
        if let Event::Status {
            working, commands, ..
        } = &event
            && let Some(s) = self.sessions.get_mut(&thread)
        {
            s.background = (
                working.unwrap_or(s.background.0),
                commands.unwrap_or(s.background.1),
            );
        }
        let Ok(status) = serde_json::to_value(&event) else {
            return;
        };
        self.push(HubToApp::Status {
            thread,
            status: status.clone(),
        });
        if let Some(tx) = tx {
            tx.send(RunnerMsg::Status { thread, status });
        }
    }

    fn on_event(&mut self, thread: ThreadId, event: Event, ts: i64, tx: Option<&OutTx>) {
        let Some(s) = self.sessions.get_mut(&thread) else {
            return;
        };
        let mut event = super::fit::fit_event(thread, event);
        if let Event::Session { version, .. } = &mut event {
            if s.version.is_none() {
                s.version = self.agents.one(s.agent).and_then(|a| a.version);
                if s.version.is_none() {
                    self.agents.look_for(s.agent, OutTx(self.bg_tx.clone()));
                }
            }
            version.clone_from(&s.version);
        }
        if let Event::Session { session_id, .. } = &event
            && !valid_session_id(session_id)
        {
            tracing::warn!(%thread, "ignoring a session with an invalid id");
            return;
        }
        let seq = s.next_seq;
        if let Err(e) = self.log.append(thread, seq, ts, &event) {
            tracing::warn!(%thread, seq, "couldn't save an event, holding this thread's output: {e:#}");
            s.pending.push_back((ts, AgentOut::Event(event)));
            let wait = Duration::from_millis(250 << s.persist_attempts.min(4));
            s.persist_attempts = s.persist_attempts.saturating_add(1);
            if s.persist_attempts == 4 {
                s.ending.get_or_insert(Ending::Restarting);
                tell(&s.cmds, SessionCmd::Stop);
            }
            if s.persist_attempts >= 4
                && !s.told_disk_full
                && disk_full(&e)
                && let Some(tx) = tx
            {
                tx.send(RunnerMsg::DiskFull { thread });
                s.told_disk_full = true;
            }
            let tx = self.agent_tx.clone();
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                if tx.send((thread, AgentOut::RetryPersist)).is_err() {
                    tracing::debug!(%thread, "runner ended before the event could be saved");
                }
            });
            return;
        }
        s.persist_attempts = 0;
        s.next_seq += 1;
        if let Some(id) = event.message() {
            s.handed.retain(|m| m.id != id);
        }
        if let Event::TurnStarted { turn, .. } = &event {
            s.turn = Some(turn.clone());
        }
        if let Event::TurnCompleted { turn, .. } = &event
            && s.turn.as_ref() == Some(turn)
        {
            s.turn = None;
        }
        if let Event::Session {
            session_id, model, ..
        } = &event
        {
            s.session_id = Some(session_id.clone());
            if s.spec.settings.model.is_none() {
                s.spec.settings.model.clone_from(model);
            }
            self.log.session(thread, session_id);
        }
        let turn_done = if let Event::TurnCompleted { turn, .. } = &event {
            Some(turn.clone())
        } else {
            None
        };
        self.push(HubToApp::Events {
            thread,
            events: vec![StoredEvent {
                seq,
                ts,
                event: event.clone(),
            }],
        });
        if let Some(tx) = tx {
            self.send_event(thread, seq, ts, event, tx);
        }
        if let Some(turn) = turn_done {
            self.sync_thread(thread);
            self.checkpoint(thread, turn);
        }
    }

    fn on_exit(&mut self, thread: ThreadId, error: Option<String>, tx: Option<&OutTx>) {
        if let Some(e) = &error {
            tracing::warn!(%thread, "agent exited: {e}");
        }
        self.pulls.leave(thread);
        let sync_task = self.sync_thread(thread);
        let waiters = self.stop_waiters.remove(&thread).unwrap_or_default();
        if !waiters.is_empty() {
            tokio::spawn(async move {
                if let Some(handle) = sync_task
                    && tokio::time::timeout(Duration::from_secs(8), handle)
                        .await
                        .is_err()
                {
                    tracing::debug!(%thread, "the session files took over 8 seconds to save");
                }
                for w in waiters {
                    if w.send(()).is_err() {
                        tracing::debug!(%thread, "no one waits for the stop any more");
                    }
                }
            });
        }
        self.settle_handed(thread, error.as_deref(), tx);
        self.give_back(thread, tx, true);
        let ended = self.sessions.remove(&thread);
        if ended.as_ref().is_some_and(|s| s.background != (0, 0)) {
            self.on_status(thread, Event::work(vec![]), tx);
        }
        if let Some(s) = ended.filter(|s| {
            s.restart.is_some()
                || !s.held.is_empty()
                || (s.ending == Some(Ending::Parking) && error.is_none())
        }) && !self.upgrade.switching()
            && self.restart(thread, s)
        {
            return;
        }
        if let Some(tx) = tx {
            tx.send(RunnerMsg::ThreadEnded { thread, error });
        } else {
            self.ended_while_offline.insert(thread, error);
        }
    }

    fn settle_handed(&mut self, thread: ThreadId, error: Option<&str>, tx: Option<&OutTx>) {
        let Some(s) = self.sessions.get_mut(&thread) else {
            return;
        };
        let mut handed = std::mem::take(&mut s.handed);
        if s.ending == Some(Ending::Asked) || s.interrupting {
            s.returning.extend(handed);
            return;
        }
        let Some(error) = error else {
            handed.append(&mut s.held);
            s.held = handed;
            return;
        };
        if handed.is_empty() {
            return;
        }
        let first = handed.remove(0);
        s.returning.extend(handed);
        for event in [
            Event::TurnStarted {
                turn: first.id.clone(),
                input: first.input,
                settings: first.settings.unwrap_or_default(),
                cause: None,
            },
            Event::TurnCompleted {
                turn: first.id,
                outcome: TurnOutcome::Failed,
                usage: None,
                error: Some(error.to_string()),
                anchor: None,
                resets_at: None,
                summary: None,
                session_lost: false,
            },
        ] {
            self.on_event(thread, event, now_ms(), tx);
        }
    }

    pub(super) fn next_spec(
        next: Option<StartSpec>,
        fallback: StartSpec,
        session_id: Option<String>,
        next_seq: i64,
    ) -> StartSpec {
        match next {
            Some(mut next) => {
                if next.resume_session.is_none()
                    && next.handoff.is_none()
                    && next.agent == fallback.agent
                {
                    next.resume_session = session_id;
                }
                next.next_seq = next.next_seq.max(next_seq);
                next
            }
            None => {
                let mut spec = fallback;
                spec.resume_session = session_id;
                spec.next_seq = next_seq;
                spec.fork_of = None;
                spec.resume_at = None;
                spec
            }
        }
    }

    fn restart(&mut self, thread: ThreadId, s: Session) -> bool {
        let mut held = s.held.into_iter();
        let Some(mut first) = held.next() else {
            let spec = Self::next_spec(s.restart, s.spec, s.session_id, s.next_seq);
            self.parked.insert(thread, spec);
            return false;
        };
        let mut spec = Self::next_spec(
            first.spec.take().or(s.restart),
            s.spec,
            s.session_id,
            s.next_seq,
        );
        if let Some(settings) = first.settings.clone() {
            spec.settings = settings;
        }
        let rest: Vec<_> = held.collect();
        let out = OutTx(self.bg_tx.clone());
        self.start(spec, Some(first), Some(&out));
        if let Some(session) = self.sessions.get_mut(&thread) {
            session.held = rest;
        }
        true
    }

    fn release_held(&mut self, thread: ThreadId) {
        let Some(s) = self.sessions.get_mut(&thread) else {
            return;
        };
        if !matches!(s.status, ThreadStatus::Idle | ThreadStatus::Error)
            || s.ending.is_some()
            || s.interrupting
            || !s.pending.is_empty()
            || s.held.is_empty()
            || s.cmds.is_closed()
        {
            return;
        }
        if let Some(next) = s.held[0]
            .spec
            .as_ref()
            .filter(|next| s.spec_changed(next, self.agents.one(next.agent).as_ref()))
            .cloned()
        {
            s.ending = Some(Ending::Restarting);
            s.restart = Some(next);
            tell(&s.cmds, SessionCmd::Stop);
            return;
        }
        let next = s.held.remove(0);
        self.send_to_session(thread, next);
    }

    pub(super) fn send_to_session(&mut self, thread: ThreadId, prompt: HeldPrompt) {
        let Some(s) = self.sessions.get_mut(&thread) else {
            return;
        };
        if let Some(spec) = &prompt.spec {
            self.pulls.project_repos(thread, &spec.repos);
        }
        let settings = prompt.settings.clone().map(|now| AgentSettings {
            model: now
                .model
                .filter(|m| s.spec.settings.model.as_ref() != Some(m)),
            ..now
        });
        let sent = s.cmds.send(SessionCmd::Send {
            id: prompt.id.clone(),
            input: prompt.input.clone(),
            settings,
            note: None,
        });
        if sent.is_err() {
            s.held.insert(0, prompt);
            return;
        }
        if let Some(settings) = &prompt.settings {
            s.spec.settings.merge(settings);
        }
        s.handed.push(prompt);
        s.idle_since = None;
        if matches!(s.status, ThreadStatus::Idle | ThreadStatus::Error) {
            s.status = ThreadStatus::Starting;
        }
    }
}
