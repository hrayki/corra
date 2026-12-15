use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Result, bail};
use corra_proto::*;

pub const TOKEN: &str = "claude.token";
pub const URL_WAIT: Duration = Duration::from_secs(75);
pub const TOKEN_WAIT: Duration = Duration::from_secs(100);
pub const STOP_WAIT: Duration = Duration::from_secs(5);

pub struct Candidate {
    pub machine: Machine,
    pub awake: bool,
    pub cloud: bool,
}

pub fn can_run(m: &Machine) -> bool {
    !m.ephemeral
        && m.status != MachineStatus::Destroyed
        && m.info.as_ref().is_some_and(|i| {
            i.agents
                .iter()
                .any(|a| a.kind == AgentKind::Claude && a.version.is_some())
        })
}

pub fn choose(candidates: Vec<Candidate>) -> Result<(Machine, bool)> {
    let seen = |m: &Machine| m.last_seen.unwrap_or(m.created_at);
    let (awake, asleep): (Vec<_>, Vec<_>) = candidates.into_iter().partition(|c| c.awake);
    if let Some(c) = awake
        .into_iter()
        .max_by_key(|c| (c.cloud, seen(&c.machine)))
    {
        return Ok((c.machine, false));
    }
    let wakeable = asleep.into_iter().filter(|c| {
        c.cloud && c.machine.status == MachineStatus::Asleep && c.machine.project.is_some()
    });
    if let Some(c) = wakeable.max_by_key(|c| seen(&c.machine)) {
        return Ok((c.machine, true));
    }
    bail!(
        "No machine can run the sign-in: none with Claude Code is awake, and none can be woken. Paste a token instead."
    )
}

pub struct ClaudeSignIns(Mutex<Now>);

struct Now {
    view: ClaudeSignIn,
    run: Option<Run>,
}

struct Run {
    id: String,
    machine: MachineId,
    conn: Option<u64>,
    task: Option<tokio::task::AbortHandle>,
}

pub struct Ended {
    pub id: String,
    pub machine: MachineId,
}

impl Default for ClaudeSignIns {
    fn default() -> Self {
        ClaudeSignIns(Mutex::new(Now {
            view: ClaudeSignIn::Idle { error: None },
            run: None,
        }))
    }
}

impl ClaudeSignIns {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.0.lock().unwrap()
    }

    pub fn view(&self) -> ClaudeSignIn {
        self.now().view.clone()
    }

    pub fn failed(&self, error: String) -> ClaudeSignIn {
        let view = ClaudeSignIn::Idle { error: Some(error) };
        self.now().view = view.clone();
        view
    }

    pub fn begin(
        &self,
        id: &str,
        machine: MachineId,
        asleep: bool,
        conn: Option<u64>,
    ) -> ClaudeSignIn {
        let view = if asleep {
            ClaudeSignIn::Waking { machine }
        } else {
            ClaudeSignIn::Starting { machine }
        };
        let mut now = self.now();
        now.view = view.clone();
        now.run = Some(Run {
            id: id.to_string(),
            machine,
            conn,
            task: None,
        });
        view
    }

    pub fn runs_in(&self, id: &str, task: tokio::task::AbortHandle) {
        if let Some(run) = self.now().run.as_mut().filter(|r| r.id == id) {
            run.task = Some(task);
        }
    }

    pub fn advance(&self, id: &str, view: &ClaudeSignIn) -> bool {
        let mut now = self.now();
        if !now.run.as_ref().is_some_and(|r| r.id == id) {
            return false;
        }
        if matches!(view, ClaudeSignIn::Idle { .. }) {
            now.run = None;
        }
        now.view = view.clone();
        true
    }

    pub fn waiting(&self) -> Option<(String, MachineId)> {
        let now = self.now();
        match (&now.view, &now.run) {
            (ClaudeSignIn::Waiting { .. }, Some(run)) => Some((run.id.clone(), run.machine)),
            _ => None,
        }
    }

    pub fn started_by(&self, conn: u64) -> bool {
        self.now()
            .run
            .as_ref()
            .is_some_and(|r| r.conn == Some(conn))
    }

    pub fn end(&self) -> Option<Ended> {
        let run = {
            let mut now = self.now();
            let run = now.run.take()?;
            now.view = ClaudeSignIn::Idle { error: None };
            run
        };
        if let Some(task) = run.task {
            task.abort();
        }
        Some(Ended {
            id: run.id,
            machine: run.machine,
        })
    }
}
