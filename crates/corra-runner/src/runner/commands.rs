use corra_proto::runner::RunnerMsg;
use corra_proto::*;

use super::{Ending, HeldPrompt, OutTx, Runner, tell};
use crate::agents::SessionCmd;

pub(super) struct Send {
    pub(super) thread: ThreadId,
    pub(super) id: String,
    pub(super) spec: Option<StartSpec>,
    pub(super) input: Vec<InputPart>,
    pub(super) settings: Option<AgentSettings>,
}

impl Runner {
    pub(super) fn send(&mut self, m: Send, out: Option<&OutTx>) -> bool {
        let Send {
            thread,
            id,
            spec,
            input,
            settings,
        } = m;
        self.upgrade.hold_off();
        if self.has_message(thread, &id, out) {
            return true;
        }
        if let Some(spec) = &spec {
            self.log.keep_servers(spec);
        }
        let parked = self.parked.remove(&thread);
        let Some(s) = self.sessions.get_mut(&thread) else {
            let spec = match spec {
                Some(spec) => {
                    self.log.mirror(&spec);
                    Some(spec)
                }
                None => parked
                    .map(|mut p| {
                        if let Some(s) = settings.clone().or_else(|| self.copied_settings(thread)) {
                            p.settings = s;
                        }
                        p
                    })
                    .or_else(|| self.stored_spec(thread, settings.clone())),
            };
            let Some(spec) = spec else {
                return false;
            };
            let first = HeldPrompt {
                id,
                spec: Some(spec.clone()),
                input,
                settings,
            };
            self.start(spec, Some(first), out);
            return true;
        };
        let changed = spec.as_ref().is_some_and(|next| {
            matches!(s.status, ThreadStatus::Idle | ThreadStatus::Error)
                && s.spec_changed(next, self.agents.one(next.agent).as_ref())
        });
        let starting = s.status == ThreadStatus::Starting;
        let prompt = HeldPrompt {
            id,
            spec,
            input,
            settings,
        };
        if s.ending.is_some() {
            if s.held.is_empty() && prompt.spec.is_some() {
                s.restart.clone_from(&prompt.spec);
            }
            s.held.push(prompt);
        } else if s.interrupting
            || starting
            || !s.pending.is_empty()
            || !s.held.is_empty()
            || s.cmds.is_closed()
        {
            s.held.push(prompt);
        } else if changed {
            s.ending = Some(Ending::Restarting);
            s.restart.clone_from(&prompt.spec);
            s.held.push(prompt);
            tell(&s.cmds, SessionCmd::Stop);
        } else {
            self.send_to_session(thread, prompt);
        }
        true
    }

    fn works_on_another(&self, thread: ThreadId, turn: &str) -> bool {
        self.sessions.get(&thread).is_some_and(|s| match &s.turn {
            Some(now) => now != turn,
            None => {
                let mut given = s.handed.iter().chain(&s.held).peekable();
                given.peek().is_some() && !given.any(|m| m.id == turn)
            }
        })
    }

    pub(super) fn interrupt(&mut self, thread: ThreadId, turn: Option<&str>, out: Option<&OutTx>) {
        if turn.is_some_and(|turn| self.works_on_another(thread, turn)) {
            return;
        }
        let active = self.sessions.get_mut(&thread).and_then(|s| {
            if matches!(
                s.status,
                ThreadStatus::Starting | ThreadStatus::Running | ThreadStatus::Waiting
            ) {
                s.interrupting = true;
                let held = std::mem::take(&mut s.held);
                s.returning.extend(held);
                None
            } else {
                Some(s.status)
            }
        });
        match (self.sessions.contains_key(&thread), active) {
            (true, None) => {
                self.cmd(thread, SessionCmd::Interrupt);
                self.give_back(thread, out, false);
            }
            (_, status) => {
                if let Some(out) = out {
                    out.send(RunnerMsg::ThreadStatus {
                        thread,
                        status: status.unwrap_or(ThreadStatus::Idle),
                    });
                }
            }
        }
    }

    pub(super) fn give_back(&mut self, thread: ThreadId, out: Option<&OutTx>, ending: bool) {
        let Some(s) = self.sessions.get_mut(&thread) else {
            return;
        };
        if s.returning.is_empty() || (s.turn.is_none() && !ending) {
            return;
        }
        let turn = s.turn.clone();
        let returning = std::mem::take(&mut s.returning);
        for held in returning {
            let id = held.id;
            let item = format!("{id}:input");
            let mut events = vec![];
            let own = turn.clone().unwrap_or_else(|| {
                events.push(Event::TurnStarted {
                    turn: id.clone(),
                    input: held.input.clone(),
                    settings: held.settings.clone().unwrap_or_default(),
                    cause: None,
                });
                id.clone()
            });
            events.push(Event::ItemCompleted {
                turn: own.clone(),
                item: Item {
                    id: item.clone(),
                    parent: None,
                    body: ItemBody::UserMessage {
                        content: held.input,
                    },
                },
            });
            events.push(Event::Unread { item });
            if turn.is_none() {
                events.push(Event::TurnCompleted {
                    turn: own,
                    outcome: TurnOutcome::Interrupted,
                    usage: None,
                    error: None,
                    anchor: None,
                    resets_at: None,
                    summary: None,
                    session_lost: false,
                });
            }
            for event in events {
                self.on_agent(thread, crate::agents::AgentOut::Event(event), out);
            }
        }
    }

    fn copied_settings(&self, thread: ThreadId) -> Option<AgentSettings> {
        let copied = self.copy.as_ref()?.thread(thread);
        copied.ok().flatten().map(|t| t.settings)
    }

    pub(super) fn change_settings(&mut self, thread: ThreadId, settings: AgentSettings) {
        if let Some(parked) = self.parked.get_mut(&thread) {
            parked.settings.merge(&settings);
        }
        if let Some(s) = self.sessions.get_mut(&thread) {
            s.spec.settings.merge(&settings);
            let held = s.held.iter_mut().flat_map(|h| {
                let spec = h.spec.as_mut().map(|spec| &mut spec.settings);
                spec.into_iter().chain(h.settings.as_mut())
            });
            let next = s.restart.as_mut().map(|spec| &mut spec.settings);
            for waiting in held.chain(next) {
                waiting.merge(&settings);
            }
        }
        self.cmd(thread, SessionCmd::Settings(settings));
    }

    fn stored_spec(&self, thread: ThreadId, settings: Option<AgentSettings>) -> Option<StartSpec> {
        let (t, resume_at) = match self
            .copy
            .as_ref()
            .map(|copy| (copy.thread(thread), copy.resume_at(thread)))
        {
            Some((Ok(Some(t)), Ok(resume_at))) => (t, resume_at),
            Some((Ok(None), _)) => return None,
            Some((Err(e), _)) | Some((_, Err(e))) => {
                tracing::warn!(%thread, "couldn't read the thread from the copy: {e:#}");
                return None;
            }
            None => return None,
        };
        let session_id = self
            .log
            .own_thread(thread)
            .and_then(|own| own.session_id)
            .or(t.session_id);
        let spec = self.offline_spec(
            thread,
            t.project,
            t.agent,
            t.cwd,
            settings.unwrap_or(t.settings),
        );
        Some(StartSpec {
            resume_session: session_id,
            next_seq: t.last_seq + 1,
            resume_at,
            rules: t.rules.unwrap_or(spec.rules),
            ..spec
        })
    }

    pub(super) fn offline_spec(
        &self,
        thread: ThreadId,
        project: ProjectId,
        agent: AgentKind,
        cwd: String,
        settings: AgentSettings,
    ) -> StartSpec {
        let projects = self.copy.as_ref().map(|copy| copy.projects());
        let rules = match projects {
            Some(Ok(all)) => all.into_iter().find(|p| p.id == project).map(|p| p.rules),
            Some(Err(e)) => {
                tracing::warn!(%thread, "couldn't read the project's rules from the copy: {e:#}");
                None
            }
            None => None,
        };
        StartSpec {
            thread,
            agent,
            cwd,
            extra_dirs: vec![],
            resume_session: None,
            settings,
            next_seq: 1,
            tools: vec![],
            mcp: self.log.servers_away(project),
            repos: vec![],
            agent_env: vec![],
            fork_of: None,
            account: None,
            resume_at: None,
            context: None,
            shared: self.log.shared(),
            rules: rules.unwrap_or_default(),
            github_sign_in: false,
            images: Default::default(),
            agent_version: None,
            handoff: None,
            project: None,
        }
    }

    pub(super) fn stop(&mut self, thread: ThreadId) {
        self.parked.remove(&thread);
        if let Some(s) = self.sessions.get_mut(&thread) {
            s.ending = Some(Ending::Asked);
            s.held.clear();
            s.restart = None;
        }
        self.cmd(thread, SessionCmd::Stop);
    }

    pub(super) fn has_message(&self, thread: ThreadId, id: &str, out: Option<&OutTx>) -> bool {
        let here = self.sessions.get(&thread).is_some_and(|s| {
            [&s.held, &s.handed, &s.returning]
                .into_iter()
                .flatten()
                .any(|m| m.id == id)
        });
        if here {
            return true;
        }
        let saved = self.log.has_message(id);
        if saved && let Some(out) = out {
            out.send(RunnerMsg::Took {
                delivery: id.to_string(),
            });
        }
        saved
    }
}
