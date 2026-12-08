use std::path::PathBuf;

use corra_proto::Subagent;
use serde_json::Value;
use tokio::process::Command;

pub const MISSING: &str =
    "OpenCode isn't installed on this machine. Install it with `npm install -g @opencode/cli`.";

pub const SIGN_IN: &str = "OpenCode needs a provider sign-in on this machine: run `opencode auth login` there, or add the provider's API key to the project's env vars.";

const CHILD: &str = "opencode/child-session";

pub fn installed() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CORRA_OPENCODE_BIN") {
        return Some(PathBuf::from(p));
    }
    super::on_path("opencode")
}

pub fn args(cmd: &mut Command) {
    cmd.arg("acp");
}

pub fn store_dir() -> PathBuf {
    crate::files::home().join(".local/share/opencode")
}

pub fn subagent(name: &str, input: &Value) -> Option<Subagent> {
    if !matches!(name, "subagent" | "task") {
        return None;
    }
    let s = |k: &str| {
        input[k]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(String::from)
    };
    Some(Subagent {
        description: s("description").unwrap_or_else(|| "Subagent".into()),
        prompt: s("prompt").unwrap_or_default(),
        kind: s("subagent_type").or_else(|| s("agent")),
        model: s("model"),
        effort: None,
        background: false,
        session: None,
    })
}

pub fn child_of(u: &Value) -> Option<(String, Option<String>)> {
    let c = &u["_meta"][CHILD];
    Some((
        c["id"].as_str()?.to_string(),
        c["title"].as_str().map(String::from),
    ))
}
