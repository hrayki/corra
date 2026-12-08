use std::path::PathBuf;

use anyhow::Result;
use corra_proto::{Event, NoticeLevel};
use tokio::process::Command;

use super::SessionCtx;

pub const NO_NPM: &str = "Codex installs with npm, and npm isn't on this machine. Install Node.js there, or install Codex's ACP server yourself with `npm install -g @agentclientprotocol/codex-acp`.";

pub const SIGN_IN: &str = "Codex needs a sign-in on this machine: add an OpenAI API key or a Codex access token in Settings › Keys, or run `codex login --device-auth` there.";

pub const REFUSED: &str = "Codex couldn't sign in to OpenAI: check the OpenAI API key or Codex access token in Settings › Keys, or run `codex login --device-auth` on this machine.";

const KEYS: [&str; 2] = ["CODEX_API_KEY", "OPENAI_API_KEY"];

const TOKEN: &str = "CODEX_ACCESS_TOKEN";

pub fn installed() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CORRA_CODEX_ACP_BIN") {
        return Some(PathBuf::from(p));
    }
    let own = super::updates::Places::here(false).codex_bin();
    if own.is_file() {
        return Some(own);
    }
    super::on_path("codex-acp")
}

pub async fn install(ctx: &SessionCtx) -> Result<PathBuf> {
    if let Some(p) = installed() {
        return Ok(p);
    }
    let places = super::updates::Places::here(false);
    let version = super::updates::codex_latest(&super::updates::client(), &places).await?;
    let _ = ctx.out.send(super::AgentOut::Event(Event::Notice {
        level: NoticeLevel::Info,
        text: format!("Installing Codex {version} on this machine."),
    }));
    super::updates::install_missing_codex(&places, &version).await
}

pub fn args(cmd: &mut Command) {
    cmd.env("NO_BROWSER", "1");
}

fn given(ctx: &SessionCtx, names: &[&str]) -> bool {
    ctx.spec
        .agent_env
        .iter()
        .any(|(k, v)| names.contains(&k.as_str()) && !v.is_empty())
        || names
            .iter()
            .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

pub fn auth_method(ctx: &SessionCtx) -> Option<&'static str> {
    if given(ctx, &[TOKEN]) {
        return None;
    }
    given(ctx, &KEYS).then_some("api-key")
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
