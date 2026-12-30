use std::collections::HashMap;

use corra_proto::Choice;
use serde_json::Value;

use super::permissions::{ASK, BYPASS, EDITS};
use super::server::{Link, Refused};

#[derive(Default, Clone, PartialEq)]
pub(super) struct Lists {
    pub(super) models: Vec<Choice>,
    pub(super) windows: HashMap<String, u64>,
    pub(super) agents: Vec<Value>,
    pub(super) commands: Vec<String>,
    pub(super) skills: Vec<String>,
    pub(super) default: Option<String>,
}

pub(super) fn model_id(m: &Value) -> Option<String> {
    let id = m["id"].as_str()?;
    Some(format!("{}/{id}", m["providerID"].as_str()?))
}

fn rows(v: &Value) -> impl Iterator<Item = &Value> {
    v["data"].as_array().into_iter().flatten()
}

pub(super) async fn read(link: &Link) -> Result<Lists, Refused> {
    let folder = link.folder();
    let at = [("location[directory]", folder.as_str())];
    let s = &link.server;
    let (models, default, providers, agents, commands, skills) = tokio::try_join!(
        s.get("/api/model", &at),
        s.get("/api/model/default", &at),
        s.get("/api/provider", &at),
        s.get("/api/agent", &at),
        s.get("/api/command", &at),
        s.get("/api/skill", &at),
    )?;
    let named: HashMap<&str, &str> = rows(&providers)
        .filter_map(|p| Some((p["id"].as_str()?, p["name"].as_str()?)))
        .collect();
    let offered = rows(&models).filter(|m| m["enabled"] != false);
    let mut out = Lists {
        default: model_id(&default["data"]),
        agents: rows(&agents)
            .filter(|a| a["hidden"] != true && a["mode"] != "subagent")
            .cloned()
            .collect(),
        commands: rows(&commands)
            .filter_map(|c| c["name"].as_str().map(String::from))
            .collect(),
        skills: rows(&skills)
            .filter_map(|c| c["id"].as_str().map(String::from))
            .collect(),
        ..Lists::default()
    };
    for m in offered {
        let Some(id) = model_id(m) else { continue };
        let provider = m["providerID"].as_str().unwrap_or_default();
        let provider = named.get(provider).copied().unwrap_or(provider);
        let efforts: Vec<Choice> = m["variants"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| choice(v["id"].as_str()?))
            .collect();
        if let Some(window) = m["limit"]["context"].as_u64().filter(|w| *w > 0) {
            out.windows.insert(id.clone(), window);
        }
        out.models.push(Choice {
            name: format!("{provider} / {}", m["name"].as_str().unwrap_or(&id)),
            id,
            efforts: (!efforts.is_empty()).then_some(efforts),
            ..Choice::default()
        });
    }
    Ok(out)
}

fn choice(id: &str) -> Option<Choice> {
    (!id.is_empty()).then(|| Choice {
        id: id.to_string(),
        name: id.to_string(),
        ..Choice::default()
    })
}

impl Lists {
    pub(super) fn settled(&self) -> bool {
        self.default.is_some() && !self.agents.is_empty()
    }

    pub(super) fn has(&self, model: &str) -> bool {
        self.models.iter().any(|m| m.id == model)
    }

    pub(super) fn efforts(&self, model: Option<&str>) -> Vec<Choice> {
        self.models
            .iter()
            .find(|m| Some(m.id.as_str()) == model)
            .and_then(|m| m.efforts.clone())
            .unwrap_or_default()
    }

    pub(super) fn agent(&self, id: &str) -> Value {
        let found = self.agents.iter().find(|a| a["id"] == id);
        found.cloned().unwrap_or_default()
    }

    pub(super) fn slash(&self) -> Vec<String> {
        let mut out = vec!["compact".to_string()];
        for name in self.commands.iter().chain(&self.skills) {
            if !out.contains(name) {
                out.push(name.clone());
            }
        }
        out
    }

    pub(super) fn modes(&self) -> Vec<Choice> {
        let ours = corra_proto::HarnessInfo::of(corra_proto::AgentKind::Opencode).modes;
        let ours = |id: &str| ours.iter().find(|m| m.id == id).cloned();
        let mut out: Vec<Choice> = [ASK, EDITS].into_iter().filter_map(ours).collect();
        for a in &self.agents {
            let Some(id) = a["id"].as_str() else { continue };
            let hint = a["description"].as_str().map(String::from);
            let known = ours(id).map(|m| Choice {
                hint: hint.clone(),
                ..m
            });
            out.push(known.unwrap_or_else(|| Choice {
                id: id.to_string(),
                name: a["name"].as_str().unwrap_or(id).to_string(),
                hint,
                ..Choice::default()
            }));
        }
        out.extend(ours(BYPASS));
        out
    }
}
