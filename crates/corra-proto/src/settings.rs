use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

use crate::{AgentSettings, Choice, HarnessInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum Access {
    Read,
    Edits,
    Workspace,
    Reviewed,
    Unchecked,
    Full,
}

pub const BYPASS_EVERYTHING: &str = "bypassEverything";

pub const EFFORTS: [&str; 9] = [
    "none",
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "ultra",
    "persistent",
];

pub fn effort_rank(id: &str) -> Option<usize> {
    EFFORTS.iter().position(|e| e.eq_ignore_ascii_case(id))
}

pub fn effort_name(id: &str) -> String {
    match id {
        "xhigh" => "xHigh".into(),
        _ => {
            let mut c = id.chars();
            match c.next() {
                Some(first) => first.to_uppercase().chain(c).collect(),
                None => String::new(),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Models<'a> {
    pub current: Option<&'a str>,
    pub list: &'a [Choice],
    pub modes: &'a [Choice],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    OtherHarness,
    Unknown,
    NotOnModel,
    NotOffered,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Mode {
        from: String,
        from_name: String,
        to: String,
        to_name: String,
        source: String,
        target: String,
        model: Option<String>,
        why: Why,
    },
    Effort {
        from: String,
        to: String,
        by: String,
    },
    Model {
        from: String,
        to: Option<String>,
        source: String,
        target: String,
    },
}

impl Change {
    fn field(&self) -> u8 {
        match self {
            Change::Mode { .. } => 0,
            Change::Effort { .. } => 1,
            Change::Model { .. } => 2,
        }
    }

    fn unchanged(&self) -> bool {
        match self {
            Change::Mode { from, to, .. } | Change::Effort { from, to, .. } => from == to,
            Change::Model { .. } => false,
        }
    }

    fn after(self, next: Change) -> Change {
        match (self, next) {
            (
                Change::Mode {
                    from,
                    from_name,
                    source,
                    why,
                    ..
                },
                Change::Mode {
                    to,
                    to_name,
                    target,
                    model,
                    ..
                },
            ) => Change::Mode {
                from,
                from_name,
                to,
                to_name,
                source,
                target,
                model,
                why,
            },
            (Change::Effort { from, .. }, Change::Effort { to, by, .. }) => {
                Change::Effort { from, to, by }
            }
            (_, next) => next,
        }
    }

    pub fn text(&self) -> String {
        match self {
            Change::Mode {
                to_name,
                from,
                from_name,
                source,
                target,
                model,
                why,
                ..
            } => match why {
                Why::OtherHarness => format!(
                    "Runs in {to_name}, the {target} mode closest to {source}'s {from_name} that allows no more."
                ),
                Why::Unknown => format!(
                    "Runs in {to_name}, {target}'s mode with the least access, because {target} has no mode called {from}."
                ),
                Why::NotOnModel => format!(
                    "Runs in {to_name}, because {from_name} isn't available on {}.",
                    model.as_deref().unwrap_or("this model")
                ),
                Why::NotOffered => {
                    format!("Runs in {to_name}, because {target} doesn't offer {from_name} here.")
                }
            },
            Change::Effort { from, to, by } => format!(
                "Runs at {} effort, because {by} doesn't offer {}.",
                effort_name(to),
                effort_name(from)
            ),
            Change::Model {
                from,
                to: Some(to),
                source,
                ..
            } => format!("Uses {to}, because {source}'s model {from} doesn't carry over."),
            Change::Model {
                from,
                to: None,
                source,
                target,
            } => format!(
                "Uses {target}'s default model, because {source}'s model {from} doesn't carry over."
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fitted {
    pub settings: AgentSettings,
    pub changes: Vec<Change>,
}

impl Fitted {
    pub fn then(self, next: Fitted) -> Fitted {
        let mut changes = self.changes;
        for c in next.changes {
            match changes.iter().position(|old| old.field() == c.field()) {
                Some(i) => {
                    let merged = changes.remove(i).after(c);
                    changes.insert(i, merged);
                }
                None => changes.push(c),
            }
        }
        changes.retain(|c| !c.unchanged());
        Fitted {
            settings: next.settings,
            changes,
        }
    }

    pub fn notices(&self) -> Vec<String> {
        self.changes.iter().map(Change::text).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoMode {
    pub target: String,
    pub source: String,
    pub mode: String,
}

impl std::fmt::Display for NoMode {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "{} has no mode that allows no more than {}'s {}, so it can't start from these settings",
            self.target, self.source, self.mode
        )
    }
}

impl std::error::Error for NoMode {}

pub fn model_of<'a>(id: Option<&str>, list: &'a [Choice]) -> Option<&'a Choice> {
    let id = id?;
    list.iter().find(|c| c.id == id).or_else(|| {
        list.iter()
            .find(|c| c.resolved_model.as_deref() == Some(id))
    })
}

fn gated(target: &HarnessInfo, mode: &Choice, model: Option<&Choice>) -> bool {
    target.auto_mode_per_model
        && mode.auto_mode == Some(true)
        && model.is_some_and(|m| m.supports_auto_mode != Some(true))
}

fn missing(mode: &Choice, offered: &[Choice]) -> bool {
    mode.if_offered == Some(true) && !offered.iter().any(|m| m.id == mode.id)
}

fn closest<'a>(
    target: &'a HarnessInfo,
    level: Access,
    model: Option<&Choice>,
    offered: &[Choice],
) -> Option<&'a Choice> {
    let fits = |m: &&Choice| {
        m.access.is_some_and(|a| a <= level) && !gated(target, m, model) && !missing(m, offered)
    };
    let best = target
        .modes
        .iter()
        .filter(fits)
        .filter_map(|m| m.access)
        .max()?;
    let tied = || {
        target
            .modes
            .iter()
            .filter(fits)
            .filter(move |m| m.access == Some(best))
    };
    tied()
        .find(|m| m.id == target.default_mode)
        .or_else(|| tied().next())
}

fn elsewhere(id: &str) -> Option<(String, Choice)> {
    crate::AgentKind::ALL
        .into_iter()
        .map(HarnessInfo::of)
        .filter_map(|h| {
            let m = h.mode(id)?.clone();
            m.access?;
            Some((h.name, m))
        })
        .min_by_key(|(_, m)| m.access)
}

fn fit_mode(
    target: &HarnessInfo,
    wanted: Option<&str>,
    from: &HarnessInfo,
    model: Option<&Choice>,
    offered: &[Choice],
) -> Result<(String, Option<Change>), NoMode> {
    let foreign = from.kind != target.kind;
    let id = match wanted {
        Some(id) => id.to_string(),
        None if foreign => from.default_mode.clone(),
        None => target.default_mode.clone(),
    };
    let named = |m: Option<&Choice>| m.map_or_else(|| id.clone(), |m| m.name.clone());
    let (level, why, source, from_name) = if foreign {
        match from.mode(&id).and_then(|m| m.access) {
            Some(level) => (
                level,
                Why::OtherHarness,
                from.name.clone(),
                named(from.mode(&id)),
            ),
            None => (Access::Read, Why::Unknown, from.name.clone(), id.clone()),
        }
    } else if let Some(m) = target.mode(&id) {
        let why = if missing(m, offered) {
            Why::NotOffered
        } else if gated(target, m, model) {
            Why::NotOnModel
        } else {
            return Ok((id, None));
        };
        (
            m.access.unwrap_or(Access::Read),
            why,
            target.name.clone(),
            m.name.clone(),
        )
    } else if let Some((harness, m)) = elsewhere(&id) {
        (
            m.access.unwrap_or(Access::Read),
            Why::OtherHarness,
            harness,
            m.name,
        )
    } else if target.custom_modes {
        return Ok((id, None));
    } else {
        (Access::Read, Why::Unknown, target.name.clone(), id.clone())
    };
    let same = target
        .mode(&id)
        .filter(|m| m.access.is_some_and(|a| a <= level && a < Access::Full))
        .filter(|m| !gated(target, m, model) && !missing(m, offered));
    let to = same
        .or_else(|| closest(target, level, model, offered))
        .ok_or_else(|| NoMode {
            target: target.name.clone(),
            source: source.clone(),
            mode: from_name.clone(),
        })?;
    if level == Access::Full && to.access == Some(Access::Full) {
        return Ok((to.id.clone(), None));
    }
    let change = Change::Mode {
        from: id.clone(),
        from_name,
        to: to.id.clone(),
        to_name: to.name.clone(),
        source,
        target: target.name.clone(),
        model: model.map(|m| m.name.clone()),
        why,
    };
    Ok((to.id.clone(), (to.id != id).then_some(change)))
}

pub fn nearest_effort(effort: &str, offered: &[String]) -> Option<String> {
    if offered.is_empty() || offered.iter().any(|e| e == effort) {
        return None;
    }
    let ranked: Vec<(usize, &String)> = offered
        .iter()
        .filter_map(|e| Some((effort_rank(e)?, e)))
        .collect();
    let below = effort_rank(effort).and_then(|want| {
        ranked
            .iter()
            .filter(|(r, _)| *r <= want)
            .max_by_key(|(r, _)| *r)
    });
    below
        .or_else(|| ranked.iter().min_by_key(|(r, _)| *r))
        .map(|(_, e)| (*e).clone())
        .or_else(|| offered.first().cloned())
}

pub fn fit(
    target: &HarnessInfo,
    wanted: &AgentSettings,
    from: &HarnessInfo,
    models: Models,
) -> Result<Fitted, NoMode> {
    let mut changes = vec![];
    let mut model = wanted.model.clone();
    if from.kind != target.kind
        && let Some(m) = model.take()
    {
        changes.push(Change::Model {
            from: m,
            to: None,
            source: from.name.clone(),
            target: target.name.clone(),
        });
    }
    let running = model_of(
        model
            .as_deref()
            .or(models.current)
            .or(target.default_model.as_deref()),
        models.list,
    );
    let (mode, changed) = fit_mode(
        target,
        wanted.permission_mode.as_deref(),
        from,
        running,
        models.modes,
    )?;
    changes.extend(changed);
    let mut effort = wanted.effort.clone();
    if let Some(e) = &effort {
        let (offered, by) = match running.and_then(|m| m.efforts.as_ref()) {
            Some(list) if !list.is_empty() => (
                list.iter().map(|c| c.id.clone()).collect(),
                running.map_or_else(|| target.name.clone(), |m| m.name.clone()),
            ),
            _ => (target.efforts.clone(), target.name.clone()),
        };
        if let Some(to) = nearest_effort(e, &offered) {
            changes.push(Change::Effort {
                from: e.clone(),
                to: to.clone(),
                by,
            });
            effort = Some(to);
        }
    }
    Ok(Fitted {
        settings: AgentSettings {
            model,
            effort,
            permission_mode: Some(mode),
            account: wanted.account.clone().filter(|_| from.kind == target.kind),
        },
        changes,
    })
}

pub fn refusal(harness: &HarnessInfo, mode: &str, offered: &[String]) -> Option<String> {
    if offered.iter().any(|m| m == mode) {
        return None;
    }
    Some(format!(
        "{} doesn't offer the permission mode {mode}, so this message didn't run. Pick one of its modes and send it again.",
        harness.name
    ))
}

#[cfg(test)]
mod tests;
