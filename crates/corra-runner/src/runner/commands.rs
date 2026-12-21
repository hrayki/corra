use corra_proto::runner::RunnerMsg;
use corra_proto::*;

use super::{HeldPrompt, OutTx, Runner, tell};
use crate::agents::SessionCmd;

pub(super) struct Send {
    pub(super) thread: ThreadId,
    pub(super) spec: Option<StartSpec>,
    pub(super) input: Vec<InputPart>,
    pub(super) settings: Option<AgentSettings>,
    pub(super) delivery: Option<String>,
}

impl Runner {
    pub(super) fn send(&mut self, m: Send, out: Option<&OutTx>) -> bool {
        let Send {
            thread,
            spec,
            input,
            settings,
            delivery,
        } = m;
        self.upgrade.hold_off();
        if self.seen(&delivery, out) {
            return true;
        }
        let parked = self.parked.remove(&thread);
        if self.held_contains(thread, &delivery) {
            return true;
        }
        let Some(s) = self.sessions.get_mut(&thread) else {
            let spec = match spec {
                Some(spec) => {
                    self.log.mirror(&spec);
                    Some(spec)
                }
                None => parked
                    .map(|mut p| {
                        if let Some(s) = &settings {
                            p.settings = s.clone();
                        }
                        p
                    })
                    .or_else(|| self.stored_spec(thread, settings)),
            };
            let Some(spec) = spec else {
                return false;
            };
            self.start(spec, Some(input), out);
            self.took(delivery, out);
            return true;
        };
        let changed = spec.as_ref().is_some_and(|next| {
            matches!(s.status, ThreadStatus::Idle | ThreadStatus::Error) && s.spec_changed(next)
        });
        let starting = s.status == ThreadStatus::Starting;
        if s.parking || s.stopping {
            if s.held.is_empty() && spec.is_some() {
                s.restart = spec.clone();
            }
            s.held.push(HeldPrompt {
                spec,
                input,
                settings,
                delivery,
            });
        } else if s.interrupting
            || starting
            || !s.pending.is_empty()
            || !s.held.is_empty()
            || s.cmds.is_closed()
        {
            s.held.push(HeldPrompt {
                spec,
                input,
                settings,
                delivery,
            });
        } else if changed {
            s.stopping = true;
            s.parking = false;
            s.restart = spec.clone();
            s.held.push(HeldPrompt {
                spec,
                input,
                settings,
                delivery,
            });
            tell(&s.cmds, SessionCmd::Stop);
        } else {
            self.send_to_session(thread, spec, input, settings, delivery, out);
        }
        true
    }

    pub(super) fn interrupt(&mut self, thread: ThreadId, out: Option<&OutTx>) {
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
        if s.returning.is_empty() {
            return;
        }
        let turn = match (&s.turn, ending) {
            (Some(t), _) => Some(t.clone()),
            (None, true) => s.last_turn.clone(),
            (None, false) => return,
        };
        let Some(turn) = turn else {
            let returning = std::mem::take(&mut s.returning);
            for held in returning {
                let text = held
                    .input
                    .iter()
                    .filter_map(|p| match p {
                        InputPart::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let notice = Event::Notice {
                    level: NoticeLevel::Warning,
                    text: format!("This message was sent before Stop, so it didn't run:\n\n{text}"),
                };
                self.on_agent(thread, crate::agents::AgentOut::Event(notice), out);
                self.took(held.delivery, out);
            }
            return;
        };
        let returning = std::mem::take(&mut s.returning);
        for held in returning {
            let item = format!("{}:input", uuid::Uuid::now_v7());
            let shown = Event::ItemCompleted {
                turn: turn.clone(),
                item: Item {
                    id: item.clone(),
                    parent: None,
                    body: ItemBody::UserMessage {
                        content: held.input,
                    },
                },
            };
            self.on_agent(thread, crate::agents::AgentOut::Event(shown), out);
            self.on_agent(
                thread,
                crate::agents::AgentOut::Event(Event::Unread { item }),
                out,
            );
            self.took(held.delivery, out);
        }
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
        Some(StartSpec {
            thread,
            agent: t.agent,
            cwd: t.cwd,
            extra_dirs: vec![],
            resume_session: session_id,
            settings: settings.unwrap_or(t.settings),
            next_seq: t.last_seq + 1,
            tools: vec![],
            repos: vec![],
            agent_env: vec![],
            fork_of: None,
            resume_at,
            context: None,
            shared: None,
            rules: String::new(),
            github_sign_in: false,
            images: Default::default(),
            project: None,
        })
    }

    pub(super) fn stop(&mut self, thread: ThreadId) {
        if let Some(s) = self.sessions.get_mut(&thread) {
            s.stopping = true;
            s.parking = false;
        }
        self.cmd(thread, SessionCmd::Stop);
    }

    fn held_contains(&self, thread: ThreadId, delivery: &Option<String>) -> bool {
        let Some(d) = delivery else {
            return false;
        };
        self.sessions
            .get(&thread)
            .is_some_and(|s| s.held.iter().any(|h| h.delivery.as_deref() == Some(d)))
    }

    fn seen(&self, delivery: &Option<String>, out: Option<&OutTx>) -> bool {
        let Some(d) = delivery else {
            return false;
        };
        if !self.took.contains(d) {
            return false;
        }
        if let Some(out) = out {
            out.send(RunnerMsg::Took {
                delivery: d.clone(),
            });
        }
        true
    }
}
