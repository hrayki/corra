use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use corra_proto::runner::RunnerMsg;
use corra_proto::*;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::{Ending, OutTx, Runner, settled, tell};
use crate::agents::SessionCmd;
use crate::{agents, update};

const AGENTS_AFTER_CONNECT: Duration = Duration::from_secs(10);

pub(super) struct Upgrade {
    own_build: Option<String>,
    newer: Option<String>,
    fetching: Option<JoinHandle<Result<PathBuf>>>,
    fetched: Option<PathBuf>,
    pub(super) switch_at: Option<Instant>,
    soon: bool,
    failed: Option<String>,
}

impl Upgrade {
    pub(super) fn new(enabled: bool) -> Upgrade {
        Upgrade {
            own_build: if enabled { update::own_build() } else { None },
            newer: None,
            fetching: None,
            fetched: None,
            switch_at: None,
            soon: false,
            failed: None,
        }
    }

    pub(super) fn own_build(&self) -> Option<String> {
        self.own_build.clone()
    }

    pub(super) fn offered(&mut self, build: Option<String>) {
        self.newer = build.filter(|b| self.own_build.as_ref().is_some_and(|own| own != b));
        self.failed = None;
    }

    pub(super) fn failed(&self) -> Option<String> {
        self.failed.clone()
    }

    pub(super) fn has_newer(&self) -> bool {
        self.newer.is_some()
    }

    pub(super) fn soon(&mut self) {
        self.soon = true;
    }

    pub(super) fn hold_off(&mut self) {
        self.switch_at = None;
    }

    pub(super) fn switching(&self) -> bool {
        self.switch_at.is_some()
    }

    pub(super) fn switch_at(&self) -> Option<Instant> {
        self.switch_at
    }

    pub(super) fn fetching(&self) -> bool {
        self.fetching.is_some()
    }

    pub(super) async fn fetched_next(
        &mut self,
    ) -> std::result::Result<Result<PathBuf>, tokio::task::JoinError> {
        match self.fetching.as_mut() {
            Some(job) => job.await,
            None => std::future::pending().await,
        }
    }

    pub(super) fn landed(
        &mut self,
        fetched: std::result::Result<Result<PathBuf>, tokio::task::JoinError>,
    ) -> bool {
        self.fetching = None;
        match fetched {
            Ok(Ok(next)) => {
                self.fetched = Some(next);
                true
            }
            Ok(Err(e)) => {
                tracing::warn!("couldn't update the runner: {e:#}");
                self.failed = Some(format!("{e:#}"));
                self.newer = None;
                self.soon = false;
                false
            }
            Err(e) => {
                tracing::warn!("the runner's update stopped: {e}");
                self.failed = Some(e.to_string());
                self.soon = false;
                false
            }
        }
    }
}

pub(super) struct AgentWatch {
    known: Arc<Mutex<Option<Vec<AgentAvailability>>>>,
    keep: bool,
    managed: bool,
    job: Option<JoinHandle<()>>,
    at: Option<Instant>,
}

impl AgentWatch {
    pub(super) fn new(keep: bool) -> AgentWatch {
        AgentWatch {
            known: Arc::default(),
            keep,
            managed: false,
            job: None,
            at: None,
        }
    }

    pub(super) fn managed(&self) -> bool {
        self.managed
    }

    pub(super) fn known(&self) -> Option<Vec<AgentAvailability>> {
        self.known.lock().unwrap().clone()
    }

    pub(super) fn set_known(&self, agents: Vec<AgentAvailability>) {
        *self.known.lock().unwrap() = Some(agents);
    }

    pub(super) fn welcomed(&mut self, managed: bool) {
        self.managed = managed;
        if self.keep {
            self.at = Some(Instant::now() + AGENTS_AFTER_CONNECT);
        }
    }

    pub(super) fn due(&self) -> Option<Instant> {
        self.at
    }

    pub(super) fn ran(&mut self) {
        self.at = None;
    }

    fn busy(&self) -> bool {
        self.job.as_ref().is_some_and(|j| !j.is_finished())
    }
}

impl Runner {
    fn ready_to_update(&self) -> bool {
        if self.upgrade.soon {
            let busy = self.sessions.values().any(|s| s.busy());
            return self.upgrade.newer.is_some() && !busy;
        }
        self.upgrade.newer.is_some()
            && self.terms.is_empty()
            && !self.agents.busy()
            && self.sessions.values().all(|s| {
                s.pending.is_empty()
                    && s.held.is_empty()
                    && (s.ending == Some(Ending::Parking)
                        || settled(s.background, s.idle_since, Duration::from_secs(120)))
            })
    }

    pub(super) fn update(&mut self) {
        if self.upgrade.switch_at.is_some() || !self.ready_to_update() {
            return;
        }
        let Some(want) = self.upgrade.newer.clone() else {
            return;
        };
        if self.upgrade.fetched.is_none() {
            if self.upgrade.fetching.is_none() {
                let (hub, token) = (self.hub_url.clone(), self.hub_token.clone());
                self.upgrade.fetching = Some(tokio::spawn(async move {
                    update::fetch(&hub, &token, &want).await
                }));
            }
            return;
        }
        for s in self.sessions.values_mut() {
            s.ending = Some(Ending::Parking);
            tell(&s.cmds, SessionCmd::Stop);
        }
        let delay = if self.upgrade.soon {
            Duration::from_millis(600)
        } else {
            Duration::from_secs(2)
        };
        self.upgrade.switch_at = Some(Instant::now() + delay);
    }

    pub(super) fn keep_agents_current(&mut self) {
        if !self.agents.keep || self.agents.busy() {
            return;
        }
        let places = agents::updates::Places::here(self.agents.managed);
        let checked = agents::updates::Record::load(&places).checked_at;
        if !agents::updates::may_start(self.sessions.values().map(|s| s.status), checked, now_ms())
        {
            return;
        }
        let shared = self.agents.known.clone();
        let out = OutTx(self.bg_tx.clone());
        self.agents.job = Some(tokio::spawn(async move {
            let Ok(found) = tokio::task::spawn_blocking(agents::found).await else {
                return;
            };
            let start = shared.lock().unwrap().clone().unwrap_or_default();
            agents::updates::run(&places, &found, start, |now: &[AgentAvailability]| {
                *shared.lock().unwrap() = Some(now.to_vec());
                out.send(RunnerMsg::Agents {
                    agents: now.to_vec(),
                });
            })
            .await;
        }));
    }

    pub(super) fn switch(&mut self) {
        self.upgrade.switch_at = None;
        self.upgrade.soon = false;
        let Some(next) = self.upgrade.fetched.take() else {
            return;
        };
        let e = update::switch(next);
        tracing::warn!("couldn't restart into the newer runner: {e:#}");
        self.upgrade.failed = Some(format!("{e:#}"));
        self.upgrade.newer = None;
    }
}
