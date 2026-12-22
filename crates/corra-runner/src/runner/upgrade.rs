use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use corra_core::versions::newer;
use corra_proto::runner::RunnerMsg;
use corra_proto::*;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::{Ending, OutTx, Runner, settled, tell};
use crate::agents::SessionCmd;
use crate::agents::updates::Ask;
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

const UPDATE_FIRST_FOR: Duration = Duration::from_secs(5 * 60);

pub(super) struct Updating {
    pub(super) checked: oneshot::Receiver<()>,
    done: oneshot::Receiver<()>,
}

pub(super) struct AgentWatch {
    known: Arc<Mutex<Option<Vec<AgentAvailability>>>>,
    keep: bool,
    managed: bool,
    jobs: Vec<JoinHandle<()>>,
    at: Option<Instant>,
}

impl AgentWatch {
    pub(super) fn new(keep: bool) -> AgentWatch {
        AgentWatch {
            known: Arc::default(),
            keep,
            managed: false,
            jobs: vec![],
            at: None,
        }
    }

    pub(super) fn managed(&self) -> bool {
        self.managed
    }

    pub(super) fn keeps(&self) -> bool {
        self.keep
    }

    pub(super) fn known(&self) -> Option<Vec<AgentAvailability>> {
        self.known.lock().unwrap().clone()
    }

    pub(super) fn one(&self, kind: AgentKind) -> Option<AgentAvailability> {
        self.known
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .find(|a| a.kind == kind)
            .cloned()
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
        self.jobs.iter().any(|j| !j.is_finished())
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
        if agents::updates::due(agents::updates::Record::load(&places).checked_at, now_ms()) {
            self.update_agents(Ask::Hourly);
        }
    }

    pub(super) fn update_agents(&mut self, ask: Ask) -> Updating {
        let (checked, when_checked) = oneshot::channel();
        let (done, when_done) = oneshot::channel();
        let places = agents::updates::Places::here(self.agents.managed);
        let shared = self.agents.known.clone();
        let out = OutTx(self.bg_tx.clone());
        self.agents.jobs.retain(|j| !j.is_finished());
        self.agents.jobs.push(tokio::spawn(async move {
            let Ok(found) = tokio::task::spawn_blocking(agents::found).await else {
                return;
            };
            let known = || shared.lock().unwrap().clone().unwrap_or_default();
            let checked = Mutex::new(Some(checked));
            agents::updates::run(
                &places,
                &found,
                known,
                ask,
                |now: &[AgentAvailability]| {
                    *shared.lock().unwrap() = Some(now.to_vec());
                    out.send(RunnerMsg::Agents {
                        agents: now.to_vec(),
                    });
                    if let Some(checked) = checked.lock().unwrap().take() {
                        checked.send(()).ok();
                    }
                },
            )
            .await;
            done.send(()).ok();
        }));
        Updating {
            checked: when_checked,
            done: when_done,
        }
    }

    pub(super) fn newer_agent_first(
        &mut self,
        kind: AgentKind,
        wanted: Option<&String>,
    ) -> Option<agents::Ready> {
        let wanted = wanted?.clone();
        let here = self.agents.one(kind)?;
        let version = here.version.filter(|v| newer(&wanted, v))?;
        let name = kind.name();
        if !self.agents.keep || matches!(here.update, Some(AgentUpdate::Outdated { .. })) {
            let text = format!(
                "{name} {version} on this machine is older than the {wanted} this model came with, so it may run another model. Update it from the Update button."
            );
            return Some(agents::Ready {
                saying: None,
                done: Box::pin(async { Some(text) }),
            });
        }
        let updating = self.update_agents(Ask::Before(kind));
        let known = self.agents.known.clone();
        Some(agents::Ready {
            saying: Some(format!(
                "Updating {name} first: this model needs a newer version than {version}."
            )),
            done: Box::pin(async move {
                tokio::time::timeout(UPDATE_FIRST_FOR, updating.done)
                    .await
                    .ok();
                let now = known
                    .lock()
                    .unwrap()
                    .iter()
                    .flatten()
                    .find(|a| a.kind == kind)
                    .cloned();
                let old = now.filter(|a| a.version.as_ref().is_some_and(|v| newer(&wanted, v)))?;
                let why = match old.update {
                    Some(AgentUpdate::Failed { error, .. }) => error,
                    _ => "it took too long".into(),
                };
                Some(format!(
                    "Couldn't update {name}, so this runs on {version}: {why}"
                ))
            }),
        })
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
