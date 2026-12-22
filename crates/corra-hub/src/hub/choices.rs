use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use corra_core::versions::newest_first;
use corra_core::{from_json, json};
use corra_proto::app::HubToApp;
use corra_proto::runner::RunnerRequest;
use corra_proto::*;
use futures_util::future::join_all;
use rusqlite::{Connection, params};

use super::{Hub, Outbound};

const ASKING_FOR: Duration = Duration::from_secs(90);
const CHECKING_FOR: Duration = Duration::from_secs(45);
const ASK_AGAIN: Duration = Duration::from_secs(24 * 60 * 60);
const VERSIONS_KEPT: usize = 30;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Listed {
    pub version: String,
    pub model: Option<String>,
    pub models: Vec<Choice>,
    pub modes: Vec<Choice>,
    pub extra: Vec<Choice>,
}

impl Listed {
    pub fn of(event: &Event) -> Option<Listed> {
        let Event::Session {
            version: Some(version),
            model,
            models,
            modes,
            ..
        } = event
        else {
            return None;
        };
        Some(Listed {
            version: version.clone(),
            model: model.clone(),
            models: models.clone(),
            modes: modes.clone(),
            extra: vec![],
        })
    }

    pub fn all(&self) -> Vec<Choice> {
        joined(&self.models, &self.extra)
    }

    fn for_app(&self, agent: AgentKind) -> AgentChoices {
        AgentChoices {
            agent,
            version: self.version.clone(),
            model: self.model.clone(),
            models: self.all(),
            modes: self.modes.clone(),
        }
    }
}

pub(super) fn joined(first: &[Choice], then: &[Choice]) -> Vec<Choice> {
    let missing = then.iter().filter(|c| !first.iter().any(|f| f.id == c.id));
    first.iter().chain(missing).cloned().collect()
}

fn same_model(a: Option<&Choice>, b: &Choice) -> bool {
    a.is_some_and(|a| a.id == b.id && a.resolved_model == b.resolved_model)
}

fn first_version_with(versions: &[Listed], model: &str) -> Option<String> {
    let (newest, older) = versions.split_first()?;
    let wanted = settings::model_of(Some(model), &newest.models)?;
    let mut since = &newest.version;
    for l in older {
        if !same_model(settings::model_of(Some(model), &l.models), wanted) {
            return Some(since.clone());
        }
        since = &l.version;
    }
    None
}

fn versions(c: &Connection, agent: AgentKind) -> rusqlite::Result<Vec<Listed>> {
    let mut found = c
        .prepare_cached(
            "SELECT version, model, models, modes, extra FROM agent_choices WHERE agent = ?1",
        )?
        .query_map([agent.as_str()], |r| {
            Ok(Listed {
                version: r.get(0)?,
                model: r.get(1)?,
                models: from_json(2, r.get(2)?)?,
                modes: from_json(3, r.get(3)?)?,
                extra: from_json(4, r.get(4)?)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    found.sort_by(|a, b| newest_first(&a.version, &b.version));
    Ok(found)
}

fn save(c: &Connection, agent: AgentKind, l: &Listed) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO agent_choices (agent, version, at, model, models, modes, extra)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(agent, version) DO UPDATE SET at = excluded.at, model = excluded.model,
           models = excluded.models, modes = excluded.modes, extra = excluded.extra",
        params![
            agent.as_str(),
            l.version,
            now_ms(),
            l.model,
            json(&l.models),
            json(&l.modes),
            json(&l.extra)
        ],
    )?;
    for old in versions(c, agent)?.iter().skip(VERSIONS_KEPT) {
        c.execute(
            "DELETE FROM agent_choices WHERE agent = ?1 AND version = ?2",
            params![agent.as_str(), old.version],
        )?;
    }
    Ok(())
}

fn with_session(known: Option<Listed>, seen: Listed) -> Option<Listed> {
    let Some(known) = known else {
        return (!seen.models.is_empty()).then_some(seen);
    };
    let extra: Vec<Choice> = seen
        .models
        .into_iter()
        .filter(|m| !known.models.iter().any(|k| k.id == m.id))
        .collect();
    (!extra.is_empty() && extra != known.extra).then_some(Listed { extra, ..known })
}

impl Hub {
    pub(super) async fn newest_choices(&self, agent: AgentKind) -> Option<Listed> {
        match self.db.read(move |c| versions(c, agent)).await {
            Ok(found) => found.into_iter().next(),
            Err(e) => {
                tracing::warn!("couldn't read {}'s models: {e:#}", agent.name());
                None
            }
        }
    }

    pub(super) async fn version_for(
        &self,
        agent: AgentKind,
        model: Option<&String>,
    ) -> Option<String> {
        let model = model?.clone();
        if !HarnessInfo::of(agent).versions_bring_models {
            return None;
        }
        let found = self.db.read(move |c| versions(c, agent)).await;
        first_version_with(&found.ok()?, &model)
    }

    pub async fn agent_choices(&self) -> Vec<AgentChoices> {
        let read = self.db.read(|c| -> rusqlite::Result<_> {
            let machines = crate::db::select_machines(c, "status != 'destroyed'")?;
            let stuck: HashSet<(AgentKind, String)> = machines
                .into_iter()
                .filter_map(|m| m.info)
                .flat_map(|i| i.agents)
                .filter(|a| matches!(a.update, Some(AgentUpdate::Outdated { .. })))
                .filter_map(|a| Some((a.kind, a.version?)))
                .collect();
            let mut out = vec![];
            for agent in AgentKind::ALL {
                let found = versions(c, agent)?;
                out.extend(
                    found
                        .iter()
                        .enumerate()
                        .filter(|(i, l)| *i == 0 || stuck.contains(&(agent, l.version.clone())))
                        .map(|(_, l)| l.for_app(agent)),
                );
            }
            Ok(out)
        });
        read.await.unwrap_or_else(|e| {
            tracing::warn!("couldn't read the agents' models: {e:#}");
            vec![]
        })
    }

    async fn publish_choices(&self) {
        let choices = self.agent_choices().await;
        self.publish(Outbound::All(HubToApp::Choices { choices }));
    }

    pub(super) async fn saw_choices(&self, agent: AgentKind, seen: Listed) {
        let saved = self
            .db
            .write(move |c| -> rusqlite::Result<bool> {
                let known = versions(c, agent)?
                    .into_iter()
                    .find(|l| l.version == seen.version);
                let Some(next) = with_session(known, seen) else {
                    return Ok(false);
                };
                save(c, agent, &next)?;
                Ok(true)
            })
            .await;
        match saved {
            Ok(true) => self.publish_choices().await,
            Ok(false) => {}
            Err(e) => tracing::warn!("couldn't save {}'s models: {e:#}", agent.name()),
        }
    }

    pub(super) fn learn_choices(self: &Arc<Self>, machine: MachineId) {
        let hub = self.clone();
        tokio::spawn(async move {
            if let Err(e) = hub.ask_for_choices(machine).await {
                tracing::warn!(%machine, "couldn't learn the machine's models: {e:#}");
            }
        });
    }

    async fn ask_for_choices(&self, machine: MachineId) -> Result<()> {
        let Some(info) = self.db.machine(machine).await?.and_then(|m| m.info) else {
            return Ok(());
        };
        let build = info.runner_build.unwrap_or_default();
        let mut learned = false;
        for a in info.agents {
            let Some(version) = a.version else {
                continue;
            };
            let (agent, wanted) = (a.kind, version.clone());
            let known = self
                .db
                .read(move |c| versions(c, agent))
                .await?
                .iter()
                .any(|l| l.version == wanted);
            if known || !self.may_ask(format!("{machine} {} {version} {build}", agent.as_str())) {
                continue;
            }
            match self.ask_choices(machine, agent).await {
                Ok(()) => learned = true,
                Err(e) => {
                    tracing::info!(%machine, "{} {version} didn't list its models: {e:#}", agent.name());
                }
            }
        }
        if learned {
            self.publish_choices().await;
        }
        Ok(())
    }

    fn may_ask(&self, key: String) -> bool {
        let mut asked = self.asked_choices.lock().unwrap();
        asked.retain(|_, at| at.elapsed() < ASK_AGAIN);
        if asked.contains_key(&key) {
            return false;
        }
        asked.insert(key, Instant::now());
        true
    }

    async fn ask_choices(&self, machine: MachineId, agent: AgentKind) -> Result<()> {
        let env = self.agent_env_for_machine(agent, machine).await?;
        let got = self
            .runner_request_timeout(
                machine,
                RunnerRequest::AgentModels { agent, env },
                ASKING_FOR,
            )
            .await?;
        let got: AgentChoices = serde_json::from_value(got)?;
        if got.models.is_empty() {
            anyhow::bail!("it listed none");
        }
        self.db
            .write(move |c| {
                save(
                    c,
                    got.agent,
                    &Listed {
                        version: got.version,
                        model: got.model,
                        models: got.models,
                        modes: got.modes,
                        extra: vec![],
                    },
                )
            })
            .await?;
        Ok(())
    }

    pub(crate) async fn check_agents(&self) {
        let asked = self.connected_runners().into_iter().map(|m| async move {
            let r = self
                .runner_request_timeout(m, RunnerRequest::CheckAgents, CHECKING_FOR)
                .await;
            if let Err(e) = r {
                tracing::info!(machine = %m, "couldn't check the machine's agents: {e:#}");
            }
        });
        join_all(asked).await;
    }

    fn connected_runners(&self) -> Vec<MachineId> {
        let runners = self.runners.lock().unwrap();
        runners
            .iter()
            .filter(|(_, c)| c.open())
            .map(|(m, _)| *m)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(id: &str, resolved: &str) -> Choice {
        Choice {
            id: id.into(),
            name: id.into(),
            resolved_model: Some(resolved.into()),
            ..Default::default()
        }
    }

    fn listed(version: &str, models: &[(&str, &str)]) -> Listed {
        Listed {
            version: version.into(),
            model: None,
            models: models.iter().map(|(id, r)| choice(id, r)).collect(),
            modes: vec![],
            extra: vec![],
        }
    }

    #[test]
    fn a_model_names_the_first_version_that_runs_it() {
        let versions = [
            listed("2.1.10", &[("opus", "opus-5-6"), ("haiku", "haiku-5-5")]),
            listed("2.1.9", &[("opus", "opus-5-6"), ("haiku", "haiku-5-5")]),
            listed("2.1.8", &[("opus", "opus-5-5"), ("haiku", "haiku-5-5")]),
        ];
        let first = |m: &str| first_version_with(&versions, m);
        assert_eq!(first("opus").as_deref(), Some("2.1.9"));
        assert_eq!(first("opus-5-6").as_deref(), Some("2.1.9"));
        assert_eq!(first("haiku"), None);
        assert_eq!(first("someone-s-own-model"), None);
    }

    #[test]
    fn a_session_only_adds_the_models_its_project_brings() {
        let known = listed("2.1.10", &[("opus", "opus-5-6")]);
        let session = listed("2.1.10", &[("opus", "another"), ("mine", "mine-1")]);
        let next = with_session(Some(known.clone()), session.clone()).unwrap();
        assert_eq!(next.models, known.models);
        assert_eq!(next.extra, vec![choice("mine", "mine-1")]);
        assert_eq!(with_session(Some(next), session), None);
        assert_eq!(with_session(Some(known.clone()), known.clone()), None);
        assert_eq!(with_session(None, known.clone()), Some(known));
        assert_eq!(with_session(None, listed("2.1.10", &[])), None);
    }
}
