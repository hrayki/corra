use anyhow::{Result, anyhow, bail};
use corra_proto::AgentKind;
use corra_proto::settings::EFFORTS;
use serde_json::{Map, Value};

pub const MAX_THREADS: usize = 12;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Workspace {
    Folder,
    Worktree,
    Fresh,
}

impl Workspace {
    pub fn as_str(&self) -> &'static str {
        match self {
            Workspace::Folder => "folder",
            Workspace::Worktree => "worktree",
            Workspace::Fresh => "fresh",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    Each,
    All,
    Never,
}

impl Wake {
    pub fn as_str(&self) -> &'static str {
        match self {
            Wake::Each => "each",
            Wake::All => "all",
            Wake::Never => "never",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct One {
    pub prompt: String,
    pub agent: Option<AgentKind>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Start {
    pub threads: Vec<One>,
    pub project: Option<String>,
    pub on: Option<String>,
    pub workspace: Workspace,
    pub max_hours: Option<u32>,
    pub under_me: bool,
    pub wake: Wake,
    pub mcp: Vec<String>,
}

fn text(obj: &Map<String, Value>, key: &str) -> Result<Option<String>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.trim().to_string())),
        Some(_) => bail!("{key} must be a string"),
    }
}

fn flag(obj: &Map<String, Value>, key: &str) -> Result<Option<bool>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => bail!("{key} must be true or false"),
    }
}

fn names(obj: &Map<String, Value>, key: &str) -> Result<Vec<String>> {
    let Some(list) = obj.get(key).filter(|v| !v.is_null()) else {
        return Ok(vec![]);
    };
    let names = list.as_array().into_iter().flatten();
    let names: Option<Vec<String>> = names.map(|n| n.as_str().map(String::from)).collect();
    names
        .filter(|_| list.is_array())
        .ok_or_else(|| anyhow!("{key} must be a list of names"))
}

fn agent(obj: &Map<String, Value>) -> Result<Option<AgentKind>> {
    match text(obj, "agent")? {
        None => Ok(None),
        Some(a) => Ok(Some(AgentKind::parse(&a).ok_or_else(|| {
            anyhow!(
                "unknown agent {a}; choose one of {}",
                crate::manage::agent_names().join(", ")
            )
        })?)),
    }
}

fn effort(obj: &Map<String, Value>) -> Result<Option<String>> {
    let effort = text(obj, "effort")?;
    if let Some(e) = &effort
        && !EFFORTS.contains(&e.as_str())
    {
        bail!("unknown effort {e}; choose {}", EFFORTS.join(", "));
    }
    Ok(effort)
}

fn one(v: &Value, n: usize) -> Result<One> {
    let obj = v
        .as_object()
        .ok_or_else(|| anyhow!("threads[{n}] must be an object"))?;
    Ok(One {
        prompt: text(obj, "prompt")?.ok_or_else(|| anyhow!("threads[{n}] needs a prompt"))?,
        agent: agent(obj)?,
        model: text(obj, "model")?,
        effort: effort(obj)?,
    })
}

pub fn start(input: &Value) -> Result<Start> {
    let obj = input
        .as_object()
        .ok_or_else(|| anyhow!("the input must be an object"))?;
    let shared = One {
        prompt: String::new(),
        agent: agent(obj)?,
        model: text(obj, "model")?,
        effort: effort(obj)?,
    };
    let threads = match (text(obj, "prompt")?, obj.get("threads")) {
        (Some(_), Some(_)) => bail!("give either prompt or threads, not both"),
        (Some(prompt), None) => vec![One {
            prompt,
            ..shared.clone()
        }],
        (None, Some(list)) => {
            let list = list
                .as_array()
                .ok_or_else(|| anyhow!("threads must be a list of {{ prompt }}"))?;
            if list.is_empty() || list.len() > MAX_THREADS {
                bail!("give 1 to {MAX_THREADS} threads at a time");
            }
            list.iter()
                .enumerate()
                .map(|(n, v)| {
                    one(v, n).map(|t| One {
                        prompt: t.prompt,
                        agent: t.agent.or(shared.agent),
                        model: t.model.or(shared.model.clone()),
                        effort: t.effort.or(shared.effort.clone()),
                    })
                })
                .collect::<Result<Vec<_>>>()?
        }
        (None, None) => bail!("prompt is required, or threads for several"),
    };
    let workspace = match text(obj, "workspace")?.as_deref() {
        None | Some("folder") => Workspace::Folder,
        Some("worktree") => Workspace::Worktree,
        Some("fresh") => Workspace::Fresh,
        Some(other) => bail!("unknown workspace {other}; choose folder, worktree or fresh"),
    };
    let max_hours = match obj.get("max_hours") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_u64()
                .filter(|h| (1..=24).contains(h))
                .ok_or_else(|| anyhow!("max_hours must be a whole number from 1 to 24"))?
                as u32,
        ),
    };
    if max_hours.is_some() && workspace != Workspace::Fresh {
        bail!("max_hours is for a fresh machine; set workspace to fresh or leave it out");
    }
    let on = text(obj, "on")?;
    let wake = match text(obj, "wake")?.as_deref() {
        None if threads.len() > 1 => Wake::All,
        None | Some("each") => Wake::Each,
        Some("all") => Wake::All,
        Some("never") => Wake::Never,
        Some(other) => bail!("unknown wake {other}; choose each, all or never"),
    };
    Ok(Start {
        threads,
        project: text(obj, "project")?,
        on,
        workspace,
        max_hours,
        under_me: flag(obj, "under_me")?.unwrap_or(false),
        wake,
        mcp: names(obj, "mcp")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn input_corra_would_otherwise_ignore_or_overrun_is_refused() {
        let many: Vec<Value> = (0..13).map(|_| json!({ "prompt": "x" })).collect();
        for bad in [
            json!({}),
            json!({ "prompt": "  " }),
            json!({ "prompt": "a", "threads": [{ "prompt": "b" }] }),
            json!({ "threads": [] }),
            json!({ "threads": many }),
            json!({ "prompt": "x", "max_hours": 3 }),
            json!({ "prompt": "x", "workspace": "fresh", "max_hours": 30 }),
        ] {
            assert!(start(&bad).is_err(), "{bad}");
        }
    }
}
