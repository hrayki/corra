use std::path::PathBuf;

use tokio::process::Command;

use super::SessionCtx;

pub const MISSING: &str = "Codex isn't installed on this machine. Install its ACP server with `npm install -g @agentclientprotocol/codex-acp`.";

pub const SIGN_IN: &str = "Codex needs a sign-in on this machine: add CODEX_API_KEY or OPENAI_API_KEY to the project's env vars, or run `codex login` there.";

const KEYS: [&str; 2] = ["CODEX_API_KEY", "OPENAI_API_KEY"];

pub fn installed() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CORRA_CODEX_ACP_BIN") {
        return Some(PathBuf::from(p));
    }
    super::on_path("codex-acp")
}

pub fn args(cmd: &mut Command) {
    cmd.env("NO_BROWSER", "1");
}

pub fn auth_method(ctx: &SessionCtx) -> Option<&'static str> {
    let given = ctx
        .spec
        .agent_env
        .iter()
        .any(|(k, v)| KEYS.contains(&k.as_str()) && !v.is_empty())
        || KEYS
            .iter()
            .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()));
    given.then_some("api-key")
}

pub fn store_dir() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::files::home().join(".codex"))
}

pub fn session_files(session: &str) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut stack = vec![store_dir().join("sessions")];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.contains(session))
            {
                out.push(p);
            }
        }
    }
    out
}
