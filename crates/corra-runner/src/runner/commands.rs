use corra_proto::runner::RunnerMsg;
use corra_proto::*;

use super::{OutTx, Runner, tell};
use crate::agents::SessionCmd;
use crate::files;

fn spec_mark(tools: &[ToolDef], env: &[(String, String)]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(&(tools, env)).unwrap_or_default());
    h.finalize().into()
}

fn spec_changed(cur: &StartSpec, next: &StartSpec) -> bool {
    cur.agent != next.agent
        || files::expand(&cur.cwd) != files::expand(&next.cwd)
        || next.resume_at.is_some()
        || cur.context != next.context
        || cur.shared != next.shared
        || cur.rules != next.rules
        || spec_mark(&cur.tools, &cur.agent_env) != spec_mark(&next.tools, &next.agent_env)
}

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
            matches!(s.status, ThreadStatus::Idle | ThreadStatus::Error)
                && spec_changed(&s.spec, next)
        });
        let starting = s.status == ThreadStatus::Starting;
        if s.parking || s.stopping {
            s.held.push((input, settings, delivery));
            if spec.is_some() {
                s.restart = spec;
            }
        } else if s.interrupting || starting || s.cmds.is_closed() {
            s.held.push((input, settings, delivery));
        } else if changed {
            s.stopping = true;
            s.parking = false;
            s.held.push((input, settings, delivery));
            s.restart = spec;
            tell(&s.cmds, SessionCmd::Stop);
        } else {
            s.idle_since = None;
            tell(&s.cmds, SessionCmd::Send { input, settings });
            self.took(delivery, out);
        }
        true
    }

    pub(super) fn interrupt(&mut self, thread: ThreadId) {
        let active = if let Some(s) = self.sessions.get_mut(&thread) {
            if matches!(
                s.status,
                ThreadStatus::Starting | ThreadStatus::Running | ThreadStatus::Waiting
            ) {
                s.interrupting = true;
                true
            } else {
                false
            }
        } else {
            false
        };
        if active {
            self.cmd(thread, SessionCmd::Interrupt);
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
            .is_some_and(|s| s.held.iter().any(|(_, _, h)| h.as_deref() == Some(d)))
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
