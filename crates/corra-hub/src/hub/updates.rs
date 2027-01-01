use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::runner::{HubMsg, RunnerRequest, RunnerUpdateReply};
use corra_proto::*;
use rusqlite::params;
use tokio::time::Instant;

use super::runner::NoAnswer;
use super::{Background, Hub};

const NUDGE_EVERY: Duration = Duration::from_secs(15);
const LOOK_AGAIN: Duration = Duration::from_secs(5);
const RECONNECT_WAIT: Duration = Duration::from_secs(120);
const TRY_AGAIN_IN: Duration = Duration::from_secs(10 * 60);
const TRY_AGAIN_MAX: Duration = Duration::from_secs(6 * 60 * 60);
const CHECKING_FOR: Duration = Duration::from_secs(45);
const NOTHING_NEWER: &str = "it has no update to install; restarting it tries again";
const NOT_CONNECTED: &str = "This machine isn't connected right now. Try again once it's back.";

#[derive(Default)]
pub(super) struct Updates {
    machines: Mutex<HashMap<MachineId, Update>>,
    asked: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Update {
    step: Option<UpdateStep>,
    agents: Vec<AgentKind>,
    runner: bool,
    driving: Driving,
    failures: u32,
    again_at: Option<Instant>,
}

#[derive(Default, PartialEq, Eq)]
enum Driving {
    #[default]
    No,
    Yes,
    Again,
}

impl Updates {
    fn of<T>(&self, machine: MachineId, f: impl FnOnce(&mut Update) -> T) -> T {
        f(self.machines.lock().unwrap().entry(machine).or_default())
    }

    fn start(&self, machine: MachineId) -> bool {
        self.of(machine, |u| {
            let idle = u.driving == Driving::No;
            u.driving = if idle { Driving::Yes } else { Driving::Again };
            idle
        })
    }

    fn stop(&self, machine: MachineId) -> bool {
        self.of(machine, |u| {
            let again = u.driving == Driving::Again;
            u.driving = if again { Driving::Yes } else { Driving::No };
            !again
        })
    }

    fn put_off(&self, machine: MachineId) {
        self.of(machine, |u| {
            let wait = TRY_AGAIN_IN * 2u32.saturating_pow(u.failures.min(16));
            u.again_at = Some(Instant::now() + wait.min(TRY_AGAIN_MAX));
            u.failures += 1;
        });
    }

    fn settled(&self, machine: MachineId) {
        self.of(machine, |u| {
            u.failures = 0;
            u.again_at = None;
        });
    }

    fn due(&self, now: Instant) -> Vec<MachineId> {
        let mut machines = self.machines.lock().unwrap();
        machines
            .iter_mut()
            .filter_map(|(id, u)| u.again_at.take_if(|at| *at <= now).map(|_| *id))
            .collect()
    }

    fn wants(&self, machine: MachineId) -> (bool, Vec<AgentKind>) {
        self.of(machine, |u| (u.runner, u.agents.clone()))
    }

    pub(super) fn decorate(&self, m: &mut Machine) {
        if let Some(u) = self.machines.lock().unwrap().get(&m.id) {
            m.updating.clone_from(&u.step);
            m.agents_wanted.clone_from(&u.agents);
        }
    }
}

impl Hub {
    pub(crate) fn runner_behind(&self, machine: MachineId) -> bool {
        self.runner_api(machine).is_some_and(|api| !takes_work(api))
    }

    pub(super) fn runner_behind_for(&self, machine: MachineId, agent: Option<AgentKind>) -> bool {
        let needs = agent.map_or(0, |a| a.since());
        self.runner_api(machine)
            .is_some_and(|api| !takes_work(api) || api < needs)
    }

    pub(super) fn runner_outdated(&self, machine: MachineId) -> bool {
        self.runner_api(machine)
            .is_some_and(|api| api != RUNNER_API)
    }

    pub(crate) fn runner_knows(&self, machine: MachineId, asked: &RunnerRequest) -> bool {
        self.runner_api(machine)
            .is_some_and(|api| asked.since() <= api)
    }

    pub(crate) fn runner_hears(&self, machine: MachineId, msg: &HubMsg) -> bool {
        self.runner_api(machine)
            .is_some_and(|api| msg.since() <= api)
    }

    pub async fn update_runner(self: &Arc<Self>, machine: MachineId) -> Result<()> {
        if !self.runner_connected(machine) {
            bail!(NOT_CONNECTED);
        }
        let step = self.ask_update(machine).await;
        self.step_to(machine, step.clone()).await;
        match step {
            None if self.build_differs(machine).await? => bail!("Couldn't update: {NOTHING_NEWER}"),
            None => return Ok(()),
            Some(UpdateStep::Failed { error }) => bail!("Couldn't update: {error}"),
            Some(UpdateStep::Updating | UpdateStep::Waiting { .. }) => {}
        }
        self.updates.of(machine, |u| u.runner = true);
        self.drive_update(machine);
        Ok(())
    }

    pub async fn update_agent(
        self: &Arc<Self>,
        machine: MachineId,
        agent: AgentKind,
    ) -> Result<()> {
        if !self.runner_connected(machine) {
            bail!(NOT_CONNECTED);
        }
        if !self.runner_outdated(machine) && !self.build_differs(machine).await? {
            return self.ask_agent_update(machine, agent).await;
        }
        self.want_agent(machine, agent).await?;
        self.publish_machine(machine).await;
        self.drive_update(machine);
        Ok(())
    }

    async fn build_differs(&self, machine: MachineId) -> Result<bool> {
        let Some(mut m) = self.db.machine(machine).await? else {
            return Ok(false);
        };
        self.decorate_machine(&mut m);
        Ok(m.update_pending)
    }

    async fn ask_agent_update(&self, machine: MachineId, agent: AgentKind) -> Result<()> {
        let asked = self
            .runner_request_timeout(machine, RunnerRequest::UpdateAgent { agent }, CHECKING_FOR)
            .await;
        match asked {
            Err(e) if e.downcast_ref() == Some(&NoAnswer::TooLong) => {
                tracing::info!(%machine, "{} is still looking for its update", agent.name());
                Ok(())
            }
            other => other.map(drop),
        }
    }

    async fn want_agent(&self, machine: MachineId, agent: AgentKind) -> Result<()> {
        let _asked = self.updates.asked.lock().await;
        self.db
            .write(move |c| {
                c.execute(
                    "INSERT OR IGNORE INTO agent_updates_wanted (machine, agent) VALUES (?1, ?2)",
                    params![machine.to_string(), agent.as_str()],
                )
            })
            .await?;
        self.updates.of(machine, |u| {
            if !u.agents.contains(&agent) {
                u.agents.push(agent);
            }
        });
        Ok(())
    }

    async fn unwant_agent(&self, machine: MachineId, agent: AgentKind) -> Result<()> {
        let asked = self.updates.asked.lock().await;
        self.db
            .write(move |c| {
                c.execute(
                    "DELETE FROM agent_updates_wanted WHERE machine = ?1 AND agent = ?2",
                    params![machine.to_string(), agent.as_str()],
                )
            })
            .await?;
        self.updates
            .of(machine, |u| u.agents.retain(|a| *a != agent));
        drop(asked);
        self.publish_machine(machine).await;
        Ok(())
    }

    async fn recall_wanted(&self, machine: MachineId) -> Result<()> {
        let _asked = self.updates.asked.lock().await;
        let agents = self
            .db
            .read(move |c| {
                c.prepare_cached("SELECT agent FROM agent_updates_wanted WHERE machine = ?1")?
                    .query_map([machine.to_string()], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .await?;
        let agents = AgentKind::ALL
            .into_iter()
            .filter(|a| agents.iter().any(|s| s == a.as_str()))
            .collect();
        self.updates.of(machine, |u| u.agents = agents);
        Ok(())
    }

    pub(super) async fn update_after_connecting(self: &Arc<Self>, machine: MachineId) {
        if let Err(e) = self.recall_wanted(machine).await {
            tracing::warn!(%machine, "couldn't read the updates asked for: {e:#}");
        }
        let (runner, agents) = self.updates.wants(machine);
        if !self.runner_outdated(machine) {
            self.updates.settled(machine);
        }
        if self.runner_outdated(machine) || runner || !agents.is_empty() {
            self.drive_update(machine);
        } else {
            self.step_to(machine, None).await;
        }
    }

    pub fn retry_updates(self: &Arc<Self>, now: Instant) {
        for machine in self.updates.due(now) {
            if self.runner_outdated(machine) {
                self.drive_update(machine);
            }
        }
    }

    fn drive_update(self: &Arc<Self>, machine: MachineId) {
        if self.updates.start(machine) {
            let hub = self.clone();
            tokio::spawn(async move { hub.drive(machine).await });
        }
    }

    async fn drive(&self, machine: MachineId) {
        let mut gone_since: Option<Instant> = None;
        loop {
            let up = self.runner_up();
            tokio::pin!(up);
            up.as_mut().enable();
            let restarting = self.step_of(machine) == Some(UpdateStep::Updating)
                && gone_since.is_none_or(|t| t.elapsed() < RECONNECT_WAIT);
            let going = if self.runner_connected(machine) {
                gone_since = None;
                let step = self.next_step(machine).await;
                self.step_to(machine, step.clone()).await;
                if matches!(step, Some(UpdateStep::Failed { .. })) && self.runner_outdated(machine)
                {
                    self.updates.put_off(machine);
                }
                matches!(
                    step,
                    Some(UpdateStep::Updating | UpdateStep::Waiting { .. })
                )
            } else if restarting {
                gone_since.get_or_insert_with(Instant::now);
                true
            } else {
                self.step_to(machine, None).await;
                false
            };
            if !going && self.updates.stop(machine) {
                return;
            }
            if going {
                tokio::select! {
                    () = up => {}
                    () = tokio::time::sleep(LOOK_AGAIN) => {}
                }
            }
        }
    }

    fn step_of(&self, machine: MachineId) -> Option<UpdateStep> {
        self.updates.of(machine, |u| u.step.clone())
    }

    async fn step_to(&self, machine: MachineId, step: Option<UpdateStep>) {
        let changed = self.updates.of(machine, |u| {
            let changed = u.step != step;
            u.step = step;
            changed
        });
        if changed {
            self.publish_machine(machine).await;
        }
    }

    async fn next_step(&self, machine: MachineId) -> Option<UpdateStep> {
        let (runner, agents) = self.updates.wants(machine);
        let differs = self.build_differs(machine).await.unwrap_or(true);
        let mut step = None;
        if self.runner_outdated(machine) || (differs && (runner || !agents.is_empty())) {
            step = self.runner_step(machine).await;
        }
        match &step {
            Some(UpdateStep::Updating | UpdateStep::Waiting { .. }) => return step,
            Some(UpdateStep::Failed { .. }) | None => {}
        }
        self.updates.of(machine, |u| u.runner = false);
        for agent in agents {
            if !self.runner_knows(machine, &RunnerRequest::UpdateAgent { agent }) {
                continue;
            }
            let asked = self.ask_agent_update(machine, agent).await;
            if !self.runner_connected(machine) {
                return None;
            }
            if let Err(e) = asked {
                tracing::warn!(%machine, "couldn't update {}: {e:#}", agent.name());
                step = Some(UpdateStep::Failed {
                    error: format!("{e:#}"),
                });
            }
            if let Err(e) = self.unwant_agent(machine, agent).await {
                tracing::warn!(%machine, "couldn't clear an update that was asked for: {e:#}");
            }
        }
        step
    }

    async fn runner_step(&self, machine: MachineId) -> Option<UpdateStep> {
        let on_the_way = self.step_of(machine) == Some(UpdateStep::Updating);
        if !on_the_way && self.works_in_background(machine).await {
            return Some(UpdateStep::Waiting {
                on: UpdateWait::Threads,
            });
        }
        let step = self.ask_update(machine).await;
        if step.is_none() && self.runner_outdated(machine) {
            return Some(UpdateStep::Failed {
                error: NOTHING_NEWER.into(),
            });
        }
        step
    }

    async fn works_in_background(&self, machine: MachineId) -> bool {
        let threads = self.db.threads_on_machine(machine).await;
        threads
            .unwrap_or_default()
            .iter()
            .any(|t| self.background(t.id) != Background::default())
    }

    async fn ask_update(&self, machine: MachineId) -> Option<UpdateStep> {
        let threads = UpdateStep::Waiting {
            on: UpdateWait::Threads,
        };
        let reply = self
            .runner_request_timeout(machine, RunnerRequest::UpdateRunner, NUDGE_EVERY)
            .await;
        match reply.map(serde_json::from_value::<RunnerUpdateReply>) {
            Ok(Ok(RunnerUpdateReply::Updating)) => Some(UpdateStep::Updating),
            Ok(Ok(RunnerUpdateReply::Waiting { on })) => Some(UpdateStep::Waiting { on }),
            Ok(Ok(RunnerUpdateReply::UpToDate { failed })) => {
                failed.map(|error| UpdateStep::Failed { error })
            }
            Err(e) if e.is::<NoAnswer>() && self.busy_titles(machine).await.is_empty() => {
                Some(UpdateStep::Updating)
            }
            Ok(Err(_)) | Err(_) => Some(threads),
        }
    }

    async fn busy_titles(&self, machine: MachineId) -> Vec<String> {
        let threads = self.db.threads_on_machine(machine).await;
        threads
            .unwrap_or_default()
            .into_iter()
            .filter(|t| matches!(t.status, ThreadStatus::Running | ThreadStatus::Waiting))
            .map(|t| t.title)
            .collect()
    }

    pub(crate) async fn current_runner(
        &self,
        machine: MachineId,
        project: ProjectId,
        agent: Option<AgentKind>,
    ) -> Result<()> {
        if !self.runner_behind_for(machine, agent) {
            return Ok(());
        }
        let name = self
            .db
            .machine(machine)
            .await?
            .map(|m| m.name)
            .unwrap_or_default();
        let waited = self.wait_for_update(machine, project, agent, &name).await;
        self.set_project_stage(project, None).await;
        waited
    }

    async fn wait_for_update(
        &self,
        machine: MachineId,
        project: ProjectId,
        agent: Option<AgentKind>,
        name: &str,
    ) -> Result<()> {
        let mut behind_at = Instant::now();
        let mut asked: Option<Instant> = None;
        loop {
            let up = self.runner_up();
            tokio::pin!(up);
            up.as_mut().enable();
            if self.runner_behind_for(machine, agent) {
                behind_at = Instant::now();
                if asked.is_none_or(|a| a.elapsed() >= NUDGE_EVERY) {
                    asked = Some(Instant::now());
                    let stage = self.update_stage(machine, name).await?;
                    self.set_project_stage(project, Some(stage)).await;
                }
            } else if self.runner_connected(machine) || behind_at.elapsed() >= RECONNECT_WAIT {
                return Ok(());
            }
            tokio::select! {
                () = up => {}
                () = tokio::time::sleep(LOOK_AGAIN) => {}
            }
        }
    }

    async fn update_stage(&self, machine: MachineId, name: &str) -> Result<String> {
        let failed = |error: String| {
            anyhow!(
                "The runner on {name} couldn't update to this hub's version, so it can't take work: {error}"
            )
        };
        Ok(match self.ask_update(machine).await {
            None => return Err(failed(NOTHING_NEWER.into())),
            Some(UpdateStep::Failed { error }) => return Err(failed(error)),
            Some(UpdateStep::Updating) => format!("Updating the runner on {name}"),
            Some(UpdateStep::Waiting {
                on: UpdateWait::Terminal { thread },
            }) => {
                let title = self.db.thread(thread).await?.map(|t| t.title);
                format!(
                    "Waiting for the command in the terminal of “{}” to finish, so the runner on {name} can update",
                    title.unwrap_or_default()
                )
            }
            Some(UpdateStep::Waiting {
                on: UpdateWait::Threads,
            }) => match &self.busy_titles(machine).await[..] {
                [] => {
                    format!("Waiting for its threads to finish, so the runner on {name} can update")
                }
                [one] => format!(
                    "Waiting for “{one}” to end its turn, so the runner on {name} can update"
                ),
                [first, rest @ ..] => format!(
                    "Waiting for “{first}” and {} more to end their turns, so the runner on {name} can update",
                    rest.len()
                ),
            },
        })
    }

    pub(crate) fn nudge_update(&self, machine: MachineId) {
        let request = HubMsg::Request {
            id: self.next_id(),
            body: RunnerRequest::UpdateRunner,
        };
        if let Err(e) = self.send_runner(machine, request) {
            tracing::debug!(%machine, "couldn't ask the runner to update: {e:#}");
        }
    }
}
