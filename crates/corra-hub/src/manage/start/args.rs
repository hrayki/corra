use anyhow::{Result, anyhow, bail};
use corra_proto::AgentKind;
use serde_json::{Map, Value};

pub const MAX_THREADS: usize = 12;
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const KEYS: [&str; 11] = [
    "prompt",
    "threads",
    "project",
    "agent",
    "on",
    "model",
    "effort",
    "workspace",
    "max_hours",
    "under_me",
    "wake",
];
const THREAD_KEYS: [&str; 4] = ["prompt", "agent", "model", "effort"];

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
    if let Some(k) = obj.keys().find(|k| !THREAD_KEYS.contains(&k.as_str())) {
        bail!(
            "threads[{n}] has an unknown field {k}; each thread takes {}, and the other fields apply to all of them",
            THREAD_KEYS.join(", ")
        );
    }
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
    if let Some(k) = obj.keys().find(|k| !KEYS.contains(&k.as_str())) {
        bail!("unknown field {k}; threads.start takes {}", KEYS.join(", "));
    }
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
    if on.is_some() && workspace == Workspace::Fresh {
        bail!("a fresh thread gets its own machine, so leave on out");
    }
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn err(v: Value) -> String {
        start(&v).unwrap_err().to_string()
    }

    #[test]
    fn one_thread_or_several_parse_with_their_defaults() {
        let s = start(&json!({ "prompt": " Add the endpoint ", "agent": "codex" })).unwrap();
        assert_eq!(s.threads.len(), 1);
        assert_eq!(s.threads[0].prompt, "Add the endpoint");
        assert_eq!(s.threads[0].agent, Some(AgentKind::Codex));
        assert_eq!(
            (s.workspace, s.wake, s.under_me),
            (Workspace::Folder, Wake::Each, false)
        );

        let s = start(&json!({
            "agent": "antigravity", "effort": "low", "under_me": true, "workspace": "worktree",
            "threads": [
                { "prompt": "Review the parser" },
                { "prompt": "Port it", "agent": "opencode", "model": "zen/big", "effort": "high" }
            ]
        }))
        .unwrap();
        assert_eq!(
            (s.workspace, s.wake, s.under_me),
            (Workspace::Worktree, Wake::All, true)
        );
        assert_eq!(s.threads[0].agent, Some(AgentKind::Antigravity));
        assert_eq!(s.threads[0].effort.as_deref(), Some("low"));
        assert_eq!(s.threads[1].agent, Some(AgentKind::Opencode));
        assert_eq!(s.threads[1].model.as_deref(), Some("zen/big"));
        assert_eq!(s.threads[1].effort.as_deref(), Some("high"));

        let s =
            start(&json!({ "prompt": "x", "workspace": "fresh", "max_hours": 2, "wake": "never" }))
                .unwrap();
        assert_eq!(
            (s.workspace, s.max_hours, s.wake),
            (Workspace::Fresh, Some(2), Wake::Never)
        );
        let s =
            start(&json!({ "threads": [{ "prompt": "a" }, { "prompt": "b" }], "wake": "each" }))
                .unwrap();
        assert_eq!(s.wake, Wake::Each);
    }

    #[test]
    fn bad_input_is_refused_with_a_reason_the_agent_can_act_on() {
        assert!(err(json!({})).contains("prompt is required"));
        assert!(err(json!({ "prompt": "  " })).contains("prompt is required"));
        assert!(err(json!({ "prompt": "a", "threads": [] })).contains("not both"));
        assert!(err(json!({ "threads": [] })).contains("1 to 12"));
        let many: Vec<Value> = (0..13).map(|_| json!({ "prompt": "x" })).collect();
        assert!(err(json!({ "threads": many })).contains("1 to 12"));
        assert!(err(json!({ "threads": [{ "agent": "codex" }] })).contains("needs a prompt"));
        assert!(err(json!({ "threads": ["do it"] })).contains("must be an object"));
        assert!(
            err(json!({ "threads": [{ "prompt": "x", "on": "box" }] }))
                .contains("unknown field on")
        );
        assert!(err(json!({ "prompt": "x", "role": "api" })).contains("unknown field role"));
        assert!(
            err(json!({ "prompt": "x", "agent": "cursor" }))
                .contains("choose one of claude, antigravity, codex, opencode")
        );
        assert!(err(json!({ "prompt": "x", "effort": "huge" })).contains("unknown effort"));
        assert!(
            err(json!({ "prompt": "x", "workspace": "inherit" }))
                .contains("folder, worktree or fresh")
        );
        assert!(
            err(json!({ "prompt": "x", "workspace": "fresh", "on": "box" }))
                .contains("leave on out")
        );
        assert!(err(json!({ "prompt": "x", "max_hours": 3 })).contains("fresh machine"));
        assert!(
            err(json!({ "prompt": "x", "workspace": "fresh", "max_hours": 30 }))
                .contains("1 to 24")
        );
        assert!(err(json!({ "prompt": "x", "follow": false })).contains("unknown field follow"));
        assert!(err(json!({ "prompt": "x", "wake": "batch" })).contains("each, all or never"));
        assert!(err(json!({ "prompt": "x", "under_me": "yes" })).contains("true or false"));
    }
}
