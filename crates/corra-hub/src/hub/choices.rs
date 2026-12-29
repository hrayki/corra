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
const ONCE_THE_WAKE_IS_OVER: Duration = Duration::from_secs(60);
const LISTS_AGE_AFTER_MS: i64 = 24 * 60 * 60 * 1000;
const VERSIONS_KEPT: usize = 30;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Listed {
    pub version: String,
    pub at: i64,
    pub model: Option<String>,
    pub models: Vec<Choice>,
    pub modes: Vec<Choice>,
    pub extra: Vec<Choice>,
}

impl Listed {
    pub fn of(event: &Event, at: i64) -> Option<Listed> {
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
            at: at.min(now_ms()),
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
            "SELECT version, model, models, modes, extra, at FROM agent_choices WHERE agent = ?1",
        )?
        .query_map([agent.as_str()], |r| {
            Ok(Listed {
                version: r.get(0)?,
                model: r.get(1)?,
                models: from_json(2, r.get(2)?)?,
                modes: from_json(3, r.get(3)?)?,
                extra: from_json(4, r.get(4)?)?,
                at: r.get(5)?,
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
            l.at,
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

fn version_of(c: &Connection, agent: AgentKind, version: &str) -> rusqlite::Result<Option<Listed>> {
    let found = versions(c, agent)?;
    Ok(found.into_iter().find(|l| l.version == version))
}

fn from_machine(known: Option<Listed>, asked: Listed) -> Listed {
    let brought = known.map(|k| k.extra).unwrap_or_default();
    let extra = brought
        .into_iter()
        .filter(|m| !asked.models.iter().any(|a| a.id == m.id))
        .collect();
    Listed { extra, ..asked }
}

fn renewed(known: &[Choice], seen: &[Choice]) -> Vec<Choice> {
    let now = |k: &Choice| seen.iter().find(|s| s.id == k.id).unwrap_or(k).clone();
    known.iter().map(now).collect()
}

fn renewed_modes(agent: AgentKind, known: &[Choice], seen: &[Choice]) -> Vec<Choice> {
    let mut out = renewed(known, seen);
    if seen.is_empty() {
        return out;
    }
    let harness = HarnessInfo::of(agent);
    let sometimes = |id: &str| harness.mode(id).is_some_and(|m| m.if_offered == Some(true));
    out.retain(|k| !sometimes(&k.id) || seen.iter().any(|s| s.id == k.id));
    for (i, s) in seen.iter().enumerate() {
        if sometimes(&s.id) && !out.iter().any(|k| k.id == s.id) {
            out.insert(i.min(out.len()), s.clone());
        }
    }
    out
}

fn with_session(agent: AgentKind, known: Option<Listed>, seen: Listed) -> Option<Listed> {
    if seen.models.is_empty() {
        return None;
    }
    let Some(known) = known else {
        return Some(seen);
    };
    if seen.at < known.at {
        return None;
    }
    let brought: Vec<Choice> = seen
        .models
        .iter()
        .filter(|m| !known.models.iter().any(|k| k.id == m.id))
        .cloned()
        .collect();
    let next = Listed {
        models: renewed(&known.models, &seen.models),
        modes: renewed_modes(agent, &known.modes, &seen.modes),
        extra: if brought.is_empty() {
            known.extra.clone()
        } else {
            brought
        },
        ..known.clone()
    };
    (next != known).then_some(Listed {
        at: seen.at,
        ..next
    })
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
                let known = version_of(c, agent, &seen.version)?;
                let Some(next) = with_session(agent, known, seen) else {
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
            for renew in [false, true] {
                if renew {
                    tokio::time::sleep(ONCE_THE_WAKE_IS_OVER).await;
                }
                if let Err(e) = hub.ask_for_choices(machine, renew).await {
                    tracing::warn!(%machine, "couldn't learn the machine's models: {e:#}");
                }
            }
        });
    }

    async fn ask_for_choices(&self, machine: MachineId, renew: bool) -> Result<()> {
        if !self.runner_connected(machine) {
            return Ok(());
        }
        let Some(info) = self.db.machine(machine).await?.and_then(|m| m.info) else {
            return Ok(());
        };
        let asks = |agent| RunnerRequest::AgentModels {
            agent,
            launch: Default::default(),
        };
        if !self.runner_knows(machine, &asks(AgentKind::Claude)) {
            return Ok(());
        }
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
                .any(|l| l.version == wanted && (!renew || now_ms() - l.at < LISTS_AGE_AFTER_MS));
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
        let launch = self.agent_launch(agent, machine, None).await?;
        let got = self
            .runner_request_timeout(
                machine,
                RunnerRequest::AgentModels { agent, launch },
                ASKING_FOR,
            )
            .await?;
        let got: AgentChoices = serde_json::from_value(got)?;
        if got.models.is_empty() {
            anyhow::bail!("it listed none");
        }
        let asked = Listed {
            version: got.version,
            at: now_ms(),
            model: got.model,
            models: got.models,
            modes: got.modes,
            extra: vec![],
        };
        self.db
            .write(move |c| {
                let known = version_of(c, agent, &asked.version)?;
                save(c, agent, &from_machine(known, asked))
            })
            .await?;
        Ok(())
    }

    pub(crate) async fn check_agents(&self) {
        let asks = RunnerRequest::CheckAgents;
        let runners = self.connected_runners().into_iter();
        let asked = runners
            .filter(|m| self.runner_knows(*m, &asks))
            .map(|m| async move {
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
            at: 0,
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

    fn at(at: i64, l: Listed) -> Listed {
        Listed { at, ..l }
    }

    #[test]
    fn a_mode_only_some_accounts_get_comes_and_goes_with_what_sessions_offer() {
        let with = |at: i64, modes: &[&str]| Listed {
            at,
            modes: modes.iter().map(|m| choice(m, m)).collect(),
            ..listed("1.6.5", &[("neon", "neon")])
        };
        let agent = AgentKind::Antigravity;
        let ids = |l: &Listed| l.modes.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
        let known = with(1, &["default", "plan", "bypassPermissions"]);
        let offered = with(2, &["default", "plan", "auto", "bypassPermissions"]);
        let next = with_session(agent, Some(known.clone()), offered).unwrap();
        assert_eq!(ids(&next), ["default", "plan", "auto", "bypassPermissions"]);
        let gone = with_session(agent, Some(next), at(3, known.clone())).unwrap();
        assert_eq!(ids(&gone), ids(&known));
    }

    #[test]
    fn the_newest_report_names_a_model_and_an_older_one_changes_nothing() {
        let agent = AgentKind::Claude;
        let known = at(
            5,
            listed("2.1.10", &[("opus", "opus-5-5"), ("haiku", "haiku-5-5")]),
        );
        let report = listed("2.1.10", &[("opus", "opus-5-6"), ("mine", "mine-1")]);
        assert_eq!(
            with_session(agent, Some(known.clone()), at(4, report.clone())),
            None
        );

        let next = with_session(agent, Some(known.clone()), at(6, report.clone())).unwrap();
        assert_eq!(
            next.models,
            [choice("opus", "opus-5-6"), choice("haiku", "haiku-5-5")]
        );
        assert_eq!(next.extra, [choice("mine", "mine-1")]);
        assert_eq!(with_session(agent, Some(next.clone()), at(7, report)), None);

        let asked = at(8, listed("2.1.10", &[("opus", "opus-6")]));
        let next = from_machine(Some(next), asked);
        assert_eq!(
            next.all(),
            [choice("opus", "opus-6"), choice("mine", "mine-1")]
        );

        assert_eq!(
            with_session(agent, None, known.clone()),
            Some(known.clone())
        );
        assert_eq!(
            with_session(agent, Some(known), at(9, listed("2.1.10", &[]))),
            None
        );
    }
}
