use std::path::PathBuf;
use std::time::Duration;

use corra_proto::app::HubToApp;
use corra_proto::runner::RunnerMsg;
use corra_proto::*;
use tokio::sync::mpsc;

use super::{OutTx, Runner, Session, settled, tell};
use crate::agents::{AgentOut, SessionCmd, SessionCtx};
use crate::{agents, files, git, secrets};

fn park_after() -> Duration {
    let minutes = std::env::var("CORRA_PARK_MINUTES")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(30);
    Duration::from_secs(minutes * 60)
}

impl Runner {
    pub(super) fn start(
        &mut self,
        mut spec: StartSpec,
        input: Option<Vec<InputPart>>,
        out: Option<&OutTx>,
    ) {
        let thread = spec.thread;
        self.ended_while_offline.remove(&thread);
        if let Some(s) = self.sessions.get(&thread) {
            if let Some(input) = input {
                tell(
                    &s.cmds,
                    SessionCmd::Send {
                        input,
                        settings: Some(spec.settings.clone()),
                    },
                );
            }
            return;
        }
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
        let baseline = std::sync::Arc::default();
        self.sessions.insert(
            thread,
            Session {
                cmds: cmd_tx,
                status: ThreadStatus::Starting,
                next_seq: spec.next_seq,
                agent: spec.agent,
                cwd: cwd.clone(),
                session_id: spec.resume_session.clone(),
                baseline: std::sync::Arc::clone(&baseline),
                spec: spec.clone(),
                idle_since: None,
                background: (0, 0),
                parking: false,
                stopping: false,
                ending: false,
                held: vec![],
                next_turn: vec![],
                restart: None,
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
        agents::spawn(SessionCtx {
            baseline,
            hub_url: self.hub_url.clone(),
            git_token: self.git_token(),
            git_proxy: self.git_proxy_url().map(str::to_string),
            hub: self.hub_tx.clone(),
            sync: self.sync.clone(),
            spec,
            cwd,
            extra_dirs,
            out: session_out,
            cmds: cmd_rx,
            initial: input,
        });
    }

    fn checkpoint(&self, thread: ThreadId, turn: String) {
        let Some(s) = self.sessions.get(&thread) else {
            return;
        };
        let baseline = s.baseline.clone();
        let root = s.cwd.clone();
        let tx = self.agent_tx.clone();
        tokio::spawn(async move {
            let mut b = baseline.lock().await;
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
        let saved = move |error: Option<String>| {
            let ok = error.is_none();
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
        let harness = agents::harness(agent);
        let (base, files) = (
            harness.session_base(cwd),
            harness.session_files(cwd, session_id),
        );
        let sync = self.sync.clone();
        if files.is_empty() || sync.is_none() {
            if asked {
                saved(None);
            }
            return None;
        }
        let sync = sync?;
        self.unsaved.lock().unwrap().insert(thread);
        let (cwd, session) = (cwd.to_path_buf(), session_id.to_string());
        Some(tokio::spawn(async move {
            let exported = harness.export_session(cwd, session, files);
            let result = sync.upload_after(thread, &base, exported).await;
            if let Err(e) = &result {
                tracing::warn!(%thread, "couldn't save session files to the hub: {e:#}");
            }
            saved(result.err().map(|e| format!("{e:#}")));
        }))
    }

    pub(super) fn flush_next(&mut self, thread: ThreadId, tx: Option<&OutTx>) {
        let next = {
            let Some(s) = self.sessions.get_mut(&thread) else {
                return;
            };
            if s.parking || s.stopping || s.next_turn.is_empty() || s.cmds.is_closed() {
                return;
            }
            let (input, settings, delivery) = s.next_turn.remove(0);
            s.idle_since = None;
            tell(&s.cmds, SessionCmd::Send { input, settings });
            delivery
        };
        self.took(next, tx);
    }

    pub(super) fn stop_settled(&mut self, thread: ThreadId, tx: Option<&OutTx>, flush: bool) {
        if let Some(s) = self.sessions.get_mut(&thread) {
            s.ending = false;
        }
        if flush {
            self.flush_next(thread, tx);
        }
    }

    pub(super) fn cmd(&self, thread: ThreadId, cmd: SessionCmd) {
        if let Some(s) = self.sessions.get(&thread) {
            tell(&s.cmds, cmd);
        }
    }

    pub(super) fn took(&mut self, delivery: Option<String>, out: Option<&OutTx>) {
        let Some(d) = delivery else {
            return;
        };
        if self.took.len() >= 500 {
            self.took.pop_front();
        }
        self.took.push_back(d.clone());
        if let Some(out) = out {
            out.send(RunnerMsg::Took { delivery: d });
        }
    }

    pub(super) fn park_idle(&mut self) {
        secrets::sweep(&secrets::dir(), secrets::KEPT_FOR);
        if !self.hub_url.trim().is_empty() {
            match self.log.unsent_images() {
                Ok(keep) => crate::images::Shelf::here().sweep(crate::images::KEPT_FOR, &keep),
                Err(e) => tracing::warn!(
                    "couldn't read which images unsent events name, so the image shelf wasn't swept: {e:#}"
                ),
            }
        }
        let limit = park_after();
        for s in self.sessions.values_mut() {
            if !s.parking && settled(s.background, s.idle_since, limit) {
                s.parking = true;
                tell(&s.cmds, SessionCmd::Stop);
            }
        }
    }

    pub(super) fn on_agent(&mut self, thread: ThreadId, out: AgentOut, tx: Option<&OutTx>) {
        match out {
            AgentOut::Event(event) if event.is_transient() => self.on_status(thread, event, tx),
            AgentOut::Event(event) => self.on_event(thread, event, tx),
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
                if let Some(s) = self.sessions.get_mut(&thread) {
                    s.status = status;
                    s.idle_since = matches!(status, ThreadStatus::Idle | ThreadStatus::Error)
                        .then(std::time::Instant::now);
                }
                self.log.status(thread, status);
                self.publish_local_thread(thread);
                if let Some(tx) = tx {
                    tx.send(RunnerMsg::ThreadStatus { thread, status });
                }
                if matches!(status, ThreadStatus::Idle | ThreadStatus::Error) {
                    self.stop_settled(thread, tx, status == ThreadStatus::Idle);
                }
            }
            AgentOut::Usage(usage) => {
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

    fn on_event(&mut self, thread: ThreadId, event: Event, tx: Option<&OutTx>) {
        let Some(s) = self.sessions.get_mut(&thread) else {
            return;
        };
        let event = super::fit::fit_event(thread, event);
        if let Event::Session { session_id, .. } = &event {
            if !valid_session_id(session_id) {
                tracing::warn!(%thread, "ignoring a session with an invalid id");
                return;
            }
            s.session_id = Some(session_id.clone());
            self.log.session(thread, session_id);
        }
        let seq = s.next_seq;
        s.next_seq += 1;
        let ts = now_ms();
        self.log.append(thread, seq, ts, &event);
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
        let mut ended = self.sessions.remove(&thread);
        if let Some(s) = &mut ended {
            if !s.next_turn.is_empty() {
                let next = std::mem::take(&mut s.next_turn);
                s.held.splice(0..0, next);
            }
            s.ending = false;
        }
        if let Some(s) = ended
            .filter(|s| s.restart.is_some() || !s.held.is_empty() || (s.parking && error.is_none()))
            && !self.upgrade.switching()
            && self.restart(thread, s, tx)
        {
            return;
        }
        if let Some(tx) = tx {
            tx.send(RunnerMsg::ThreadEnded { thread, error });
        } else {
            self.ended_while_offline.insert(thread, error);
        }
    }

    fn restart(&mut self, thread: ThreadId, s: Session, tx: Option<&OutTx>) -> bool {
        let mut spec = match s.restart {
            Some(mut next) => {
                if next.resume_session.is_none() {
                    next.resume_session = s.session_id;
                }
                next.next_seq = next.next_seq.max(s.next_seq);
                next
            }
            None => {
                let mut spec = s.spec;
                spec.resume_session = s.session_id;
                spec.next_seq = s.next_seq;
                spec.fork_of = None;
                spec.resume_at = None;
                spec
            }
        };
        let mut held = s.held.into_iter();
        let Some((input, settings, delivery)) = held.next() else {
            self.parked.insert(thread, spec);
            return false;
        };
        if let Some(settings) = settings {
            spec.settings = settings;
        }
        let out = OutTx(self.bg_tx.clone());
        self.start(spec, Some(input), Some(&out));
        self.took(delivery, tx);
        for (input, settings, delivery) in held {
            self.cmd(thread, SessionCmd::Send { input, settings });
            self.took(delivery, tx);
        }
        true
    }
}
