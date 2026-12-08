use anyhow::{Result, anyhow, bail};
use corra_proto::{AgentKind, Workspace};
use serde_json::{Map, Value};

use super::wake::Wake;

pub const MAX_WORKERS: usize = 12;
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const WORKER_KEYS: [&str; 7] = [
    "role",
    "prompt",
    "agent",
    "model",
    "effort",
    "workspace",
    "fresh",
];

#[derive(Debug, Clone, PartialEq)]
pub struct WorkerSpec {
    pub role: String,
    pub prompt: String,
    pub agent: Option<AgentKind>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub workspace: Workspace,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Spawn {
    pub workers: Vec<WorkerSpec>,
    pub wake: Wake,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finish {
    pub remove_worktrees: bool,
    pub delete_branches: bool,
    pub force: bool,
}

pub fn role_ok(role: &str) -> bool {
    let mut chars = role.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && role.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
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

fn object<'a>(v: &'a Value, what: &str) -> Result<&'a Map<String, Value>> {
    v.as_object()
        .ok_or_else(|| anyhow!("{what} must be an object"))
}

fn worker(v: &Value, n: usize) -> Result<WorkerSpec> {
    let obj = object(v, &format!("workers[{n}]"))?;
    if let Some(k) = obj.keys().find(|k| !WORKER_KEYS.contains(&k.as_str())) {
        bail!(
            "workers[{n}] has an unknown field {k}; a worker takes {}",
            WORKER_KEYS.join(", ")
        );
    }
    let role = text(obj, "role")?.ok_or_else(|| anyhow!("workers[{n}] needs a role"))?;
    if !role_ok(&role) {
        bail!(
            "role {role:?} must be 1 to 32 lowercase letters, digits or '-', starting with a letter or digit"
        );
    }
    let prompt = text(obj, "prompt")?.ok_or_else(|| anyhow!("worker {role} needs a prompt"))?;
    let agent = match text(obj, "agent")? {
        None => None,
        Some(a) => Some(AgentKind::parse(&a).ok_or_else(|| {
            anyhow!(
                "unknown agent {a}; choose one of {}",
                crate::manage::agent_names().join(", ")
            )
        })?),
    };
    let effort = text(obj, "effort")?;
    if let Some(e) = &effort
        && !EFFORTS.contains(&e.as_str())
    {
        bail!("unknown effort {e}; choose {}", EFFORTS.join(", "));
    }
    let fresh = flag(obj, "fresh")?.unwrap_or(false);
    let workspace = match (text(obj, "workspace")?.as_deref(), fresh) {
        (None, true) => Workspace::Fresh,
        (Some(_), true) => {
            bail!("worker {role}: a fresh worker gets its own machine, so leave workspace out")
        }
        (None | Some("worktree"), false) => Workspace::Worktree,
        (Some("inherit"), false) => Workspace::Inherit,
        (Some(other), false) => {
            bail!("worker {role}: unknown workspace {other}; choose worktree or inherit")
        }
    };
    Ok(WorkerSpec {
        role,
        prompt,
        agent,
        model: text(obj, "model")?,
        effort,
        workspace,
    })
}

pub fn spawn(input: &Value) -> Result<Spawn> {
    let obj = object(input, "the input")?;
    let list = obj
        .get("workers")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("workers is required: a list of {{ role, prompt }}"))?;
    if list.is_empty() || list.len() > MAX_WORKERS {
        bail!("give 1 to {MAX_WORKERS} workers at a time");
    }
    let workers = list
        .iter()
        .enumerate()
        .map(|(n, v)| worker(v, n))
        .collect::<Result<Vec<_>>>()?;
    for (i, w) in workers.iter().enumerate() {
        if workers[..i].iter().any(|o| o.role == w.role) {
            bail!("two workers are called {}; give each its own role", w.role);
        }
    }
    let wake = match text(obj, "wake")? {
        None if workers.len() > 1 => Wake::Batch,
        None => Wake::Each,
        Some(w) => {
            Wake::parse(&w).ok_or_else(|| anyhow!("unknown wake {w}; choose batch or each"))?
        }
    };
    Ok(Spawn { workers, wake })
}

pub fn finish(input: &Value) -> Result<Finish> {
    let empty = Map::new();
    let obj = input.as_object().unwrap_or(&empty);
    let f = Finish {
        remove_worktrees: flag(obj, "remove_worktrees")?.unwrap_or(true),
        delete_branches: flag(obj, "delete_branches")?.unwrap_or(false),
        force: flag(obj, "force")?.unwrap_or(false),
    };
    if f.delete_branches && !f.remove_worktrees {
        bail!("a branch can't be deleted while its worktree stays; set remove_worktrees too");
    }
    Ok(f)
}

pub fn required(input: &Value, key: &str) -> Result<String> {
    let empty = Map::new();
    text(input.as_object().unwrap_or(&empty), key)?.ok_or_else(|| anyhow!("{key} is required"))
}

pub fn optional(input: &Value, key: &str) -> Result<Option<String>> {
    let empty = Map::new();
    text(input.as_object().unwrap_or(&empty), key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn err(v: Value) -> String {
        spawn(&v).unwrap_err().to_string()
    }

    #[test]
    fn a_batch_parses_with_its_defaults() {
        let s = spawn(&json!({ "workers": [
            { "role": "api", "prompt": " Add the endpoint " },
            { "role": "review-2", "prompt": "Review it", "agent": "antigravity", "model": "gemini-3-pro", "effort": "low", "workspace": "inherit" },
            { "role": "e2e", "prompt": "Run the suite", "fresh": true },
            { "role": "port", "prompt": "Port it", "agent": "codex" },
            { "role": "docs", "prompt": "Document it", "agent": "opencode" }
        ]}))
        .unwrap();
        assert_eq!(s.wake, Wake::Batch);
        assert_eq!(s.workers[0].prompt, "Add the endpoint");
        assert_eq!(s.workers[0].workspace, Workspace::Worktree);
        assert_eq!(s.workers[0].agent, None);
        assert_eq!(s.workers[1].agent, Some(AgentKind::Antigravity));
        assert_eq!(s.workers[1].model.as_deref(), Some("gemini-3-pro"));
        assert_eq!(s.workers[1].workspace, Workspace::Inherit);
        assert_eq!(s.workers[2].workspace, Workspace::Fresh);
        assert_eq!(s.workers[3].agent, Some(AgentKind::Codex));
        assert_eq!(s.workers[4].agent, Some(AgentKind::Opencode));

        let one = spawn(&json!({ "workers": [{ "role": "solo", "prompt": "x" }] })).unwrap();
        assert_eq!(one.wake, Wake::Each);
        let each = spawn(&json!({ "wake": "each", "workers": [
            { "role": "a", "prompt": "x" }, { "role": "b", "prompt": "y" }
        ]}))
        .unwrap();
        assert_eq!(each.wake, Wake::Each);
    }

    #[test]
    fn bad_workers_are_refused_with_a_reason_the_agent_can_act_on() {
        assert!(err(json!({})).contains("workers is required"));
        assert!(err(json!({ "workers": [] })).contains("1 to 12"));
        let many: Vec<Value> = (0..13)
            .map(|i| json!({ "role": format!("w{i}"), "prompt": "x" }))
            .collect();
        assert!(err(json!({ "workers": many })).contains("1 to 12"));
        assert!(err(json!({ "workers": [{ "prompt": "x" }] })).contains("needs a role"));
        assert!(err(json!({ "workers": [{ "role": "a" }] })).contains("needs a prompt"));
        assert!(
            err(json!({ "workers": [{ "role": "a", "prompt": "  " }] })).contains("needs a prompt")
        );
        for bad in ["Reviewer", "-a", "a/b", "a b", "a..b", &"x".repeat(33)] {
            assert!(
                err(json!({ "workers": [{ "role": bad, "prompt": "x" }] })).contains("lowercase"),
                "{bad}"
            );
        }
        assert!(
            err(json!({ "workers": [{ "role": "a", "prompt": "x" }, { "role": "a", "prompt": "y" }] }))
                .contains("two workers are called a")
        );
        assert!(
            err(json!({ "workers": [{ "role": "a", "prompt": "x", "agent": "cursor" }] }))
                .contains("choose one of claude, antigravity, codex, opencode")
        );
        assert!(
            err(json!({ "workers": [{ "role": "a", "prompt": "x", "effort": "huge" }] }))
                .contains("unknown effort")
        );
        assert!(
            err(json!({ "workers": [{ "role": "a", "prompt": "x", "workspace": "fresh" }] }))
                .contains("worktree or inherit")
        );
        assert!(err(json!({ "workers": [{ "role": "a", "prompt": "x", "workspace": "inherit", "fresh": true }] })).contains("leave workspace out"));
        assert!(
            err(json!({ "workers": [{ "role": "a", "prompt": "x", "fresh": "yes" }] }))
                .contains("true or false")
        );
        assert!(
            err(json!({ "workers": [{ "role": "a", "task": "x" }] }))
                .contains("unknown field task")
        );
        assert!(
            err(json!({ "workers": [{ "role": "a", "prompt": "x" }], "wake": "all" }))
                .contains("batch or each")
        );
        assert!(err(json!({ "workers": ["do it"] })).contains("must be an object"));
    }

    #[test]
    fn finish_keeps_branches_unless_asked_and_wont_delete_a_checked_out_one() {
        let f = finish(&json!({})).unwrap();
        assert_eq!(
            f,
            Finish {
                remove_worktrees: true,
                delete_branches: false,
                force: false
            }
        );
        assert!(
            finish(&json!({ "delete_branches": true }))
                .unwrap()
                .delete_branches
        );
        assert!(
            finish(&json!({ "remove_worktrees": false, "delete_branches": true }))
                .unwrap_err()
                .to_string()
                .contains("remove_worktrees")
        );
        assert!(finish(&json!({ "force": 1 })).is_err());
    }
}
