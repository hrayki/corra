pub mod auth;
mod children;
pub mod client;
mod commands;
mod edits;
mod found;
mod install;
mod listed;
mod rewind;
mod session;
mod sign_in;
mod skills;
mod spend;
mod stream;
mod titled;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use corra_proto::runner::AgentLaunch;
use corra_proto::settings::BYPASS_EVERYTHING;
use corra_proto::{AgentKind, valid_session_id};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::updates::{Places, Release};
use super::{Env, Harness, Listed, Loaded, SessionCtx, Titled, Wanted};
use corra_proto::reply::FoundSession;

pub struct Codex;

pub const SIGN_IN: &str = "Codex isn't signed in here. Sign in with ChatGPT or add an OpenAI API key in Settings › Accounts. A paired computer that keeps its own logins asks for its own sign-in when you send a message.";

pub const REFUSED: &str =
    "Codex couldn't sign in to OpenAI: check the OpenAI API key in Settings › Accounts.";

pub const CHATGPT_AUTH: &str = "CORRA_CHATGPT_AUTH";
pub const CODEX_ACCESS_TOKEN: &str = "CODEX_ACCESS_TOKEN";
pub const OPENAI_API_KEY: &str = "OPENAI_API_KEY";
const CONFIG: &str = "CODEX_CONFIG";

impl Harness for Codex {
    fn kind(&self) -> AgentKind {
        AgentKind::Codex
    }

    fn program(&self) -> &'static str {
        "codex"
    }

    fn own(&self, places: &Places) -> PathBuf {
        places.codex_bin()
    }

    fn ensure_installed(&'static self, say: super::Say) -> BoxFuture<'static, Result<()>> {
        Box::pin(async move { install::install(say).await.map(drop) })
    }

    fn skills_folder(&self) -> Option<PathBuf> {
        Some(crate::paths::home().join(".agents/skills"))
    }

    fn session_base(&self, _cwd: &Path) -> PathBuf {
        store_dir()
    }

    fn session_files(&self, _cwd: &Path, session: &str) -> Vec<PathBuf> {
        session_files(session)
    }

    fn run(&'static self, ctx: SessionCtx) -> BoxFuture<'static, ()> {
        Box::pin(session::run(ctx))
    }

    fn refuses_rewind(&self, session: &str) -> Option<String> {
        rewind::refusal(session)
    }
    fn drop_written_login(&self, given: &Env) {
        auth::drop_written_key(&store_dir(), given);
    }

    fn sessions(
        &'static self,
        launch: AgentLaunch,
        tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Vec<FoundSession>>> {
        Box::pin(found::list(launch, tokens))
    }

    fn bring_in(&'static self, wanted: Wanted) -> BoxFuture<'static, Result<Loaded>> {
        Box::pin(found::load(wanted))
    }

    fn signs_in_here(&self) -> bool {
        true
    }

    fn sign_in(
        &'static self,
        launch: AgentLaunch,
    ) -> BoxFuture<'static, Result<Option<(super::acp::login::Login, super::acp::login::Asks)>>>
    {
        Box::pin(async move { sign_in::on_this_machine(launch).await.map(Some) })
    }

    fn title(
        &'static self,
        prompt: String,
        launch: AgentLaunch,
        tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Titled>> {
        Box::pin(titled::title(prompt, launch, tokens))
    }

    fn choices(
        &'static self,
        launch: AgentLaunch,
        tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Listed>> {
        Box::pin(listed::choices(launch, tokens))
    }

    fn ours(&self, places: &Places, bin: &Path) -> bool {
        let root = places.codex_root();
        bin.starts_with(&root)
            || std::fs::canonicalize(bin)
                .is_ok_and(|b| std::fs::canonicalize(&root).is_ok_and(|r| b.starts_with(r)))
    }

    fn pin(&self) -> &'static str {
        "CORRA_CODEX_BIN"
    }

    fn latest<'a>(
        &'a self,
        client: &'a reqwest::Client,
        places: &'a Places,
    ) -> BoxFuture<'a, Result<Release>> {
        Box::pin(install::latest(client, places))
    }

    fn update<'a>(
        &'a self,
        client: &'a reqwest::Client,
        places: &'a Places,
        release: &'a Release,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(install::update(client, places, release))
    }

    fn install_dirs(&self, places: &Places) -> Vec<PathBuf> {
        vec![places.codex_root()]
    }
}

pub fn given_var(env: &[(String, String)], name: &str) -> Option<String> {
    if let Some((_, v)) = env.iter().rev().find(|(k, _)| k == name) {
        return (!v.trim().is_empty()).then(|| v.clone());
    }
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn store_dir() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::paths::home().join(".codex"))
}

fn session_files(session: &str) -> Vec<PathBuf> {
    session_files_in(&store_dir().join("sessions"), session)
}

fn session_files_in(sessions: &Path, session: &str) -> Vec<PathBuf> {
    if !valid_session_id(session) {
        return vec![];
    }
    let mut out = vec![];
    let mut later = vec![];
    let mut stack = vec![sessions.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if name.contains(session) {
                out.push(p);
            } else if let Some(id) = rollout_id(&name).filter(|id| id.as_str() > session)
                && let Some(parent) = parent_of(&p)
            {
                later.push((id, parent, p));
            }
        }
    }
    later.sort();
    let mut family = std::collections::HashSet::from([session.to_string()]);
    for (id, parent, path) in later {
        if family.contains(&parent) {
            family.insert(id);
            out.push(path);
        }
    }
    out
}

fn rollout_id(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".jsonl")?;
    let id = stem.get(stem.len().checked_sub(36)?..)?;
    valid_session_id(id).then(|| id.to_string())
}

fn parent_of(rollout: &Path) -> Option<String> {
    use std::io::Read;
    let mut head = vec![];
    std::fs::File::open(rollout)
        .ok()?
        .take(4096)
        .read_to_end(&mut head)
        .ok()?;
    let head = String::from_utf8_lossy(&head);
    let (_, rest) = head.split_once("\"parent_thread_id\":\"")?;
    rest.split('"').next().map(String::from)
}

#[derive(Default)]
struct Made<'a> {
    shared: Option<&'a corra_proto::SharedSession>,
    compact_at: Option<u64>,
    mcp_servers: Option<Value>,
}

fn with_config(existing: Option<&str>, made: &Made) -> (Value, bool) {
    let (mut config, ignored) = match existing.map(str::trim).filter(|s| !s.is_empty()) {
        None => (json!({}), false),
        Some(e) => match serde_json::from_str::<Value>(e)
            .ok()
            .filter(Value::is_object)
        {
            Some(v) => (v, false),
            None => (json!({}), true),
        },
    };
    if let Some(n) = made.compact_at {
        if n > 244_800 && config.get("model_context_window").is_none() {
            let window = n.saturating_mul(10).div_ceil(9).min(872_000);
            config["model_context_window"] = window.into();
            let most = AgentKind::Codex.harness().compaction.auto_window_max;
            config["model_auto_compact_token_limit"] = n.min(most.unwrap_or(n)).into();
        } else {
            config["model_auto_compact_token_limit"] = n.into();
        }
    }
    if let Some(s) = made.shared {
        if !config["features"].is_object() {
            config["features"] = json!({});
        }
        config["features"]["memories"] = s.memory.into();
    }
    if let Some(servers) = &made.mcp_servers {
        if !config["mcp_servers"].is_object() {
            config["mcp_servers"] = json!({});
        }
        if let Some(entries) = servers.as_object() {
            for (name, server) in entries {
                config["mcp_servers"][name] = server.clone();
            }
        }
    }
    (config, ignored)
}

fn config_for(
    out: &crate::agents::session::Out,
    env: &[(String, String)],
    shared: Option<&corra_proto::SharedSession>,
    mcp_servers: Option<Value>,
) -> Value {
    let compact_at =
        given_var(env, corra_proto::AUTO_COMPACT_VAR).and_then(|v| v.parse::<u64>().ok());
    let (config, ignored) = with_config(
        given_var(env, CONFIG).as_deref(),
        &Made {
            shared,
            compact_at,
            mcp_servers,
        },
    );
    if ignored {
        out.notice(
            corra_proto::NoticeLevel::Warning,
            format!(
                "{CONFIG} isn't a JSON object, so it was ignored. Corra's memory and compaction settings were still applied."
            ),
        );
    }
    config
}

fn telemetry_off(env: &[(String, String)], telemetry: bool) -> bool {
    !telemetry || given_var(env, "CODEX_TELEMETRY_OFF").is_some()
}

pub(super) const ACCEPT_EDITS: &str = "acceptEdits";

pub(super) struct Policy {
    pub approval: &'static str,
    pub sandbox: &'static str,
    pub reviewer: &'static str,
}

fn mode_policy(permission_mode: Option<&str>) -> Option<Policy> {
    let codex = corra_proto::HarnessInfo::of(corra_proto::AgentKind::Codex);
    let (approval, sandbox, reviewer) = match permission_mode.unwrap_or(&codex.default_mode) {
        "bypassPermissions" => ("never", "danger-full-access", "user"),
        BYPASS_EVERYTHING => ("on-request", "danger-full-access", "user"),
        "agent" => ("on-request", "workspace-write", "auto_review"),
        "workspace-write" => ("on-request", "workspace-write", "user"),
        "read-only" | "plan" | ACCEPT_EDITS => ("on-request", "read-only", "user"),
        _ => return None,
    };
    Some(Policy {
        approval,
        sandbox,
        reviewer,
    })
}

fn refused_mode(permission_mode: Option<&str>) -> Option<String> {
    let codex = corra_proto::HarnessInfo::of(corra_proto::AgentKind::Codex);
    let mode = permission_mode?;
    let offered: Vec<String> = codex.modes.iter().map(|m| m.id.clone()).collect();
    corra_proto::settings::refusal(&codex, mode, &offered)
}

fn sandbox_policy(sandbox: &str, cwd: &Path, extra_dirs: &[PathBuf]) -> Value {
    let writable: Vec<_> = std::iter::once(cwd)
        .chain(extra_dirs.iter().map(PathBuf::as_path))
        .map(Path::to_string_lossy)
        .collect();
    match sandbox {
        "danger-full-access" => json!({ "type": "dangerFullAccess" }),
        "read-only" => json!({ "type": "readOnly", "networkAccess": false }),
        _ => json!({
            "type": "workspaceWrite",
            "writableRoots": writable,
            "networkAccess": true,
            "excludeTmpdirEnvVar": false,
            "excludeSlashTmp": false,
        }),
    }
}

fn thread_params(
    ctx_settings: &corra_proto::AgentSettings,
    cwd: &Path,
    instructions: &str,
    config: Value,
) -> Result<Value> {
    let policy = mode_policy(ctx_settings.permission_mode.as_deref()).ok_or_else(|| {
        anyhow::anyhow!(
            "{}",
            refused_mode(ctx_settings.permission_mode.as_deref()).unwrap_or_default()
        )
    })?;
    let mut params = json!({
        "cwd": cwd.to_string_lossy(),
        "developerInstructions": instructions,
        "config": config,
        "approvalPolicy": policy.approval,
        "sandbox": policy.sandbox,
        "approvalsReviewer": policy.reviewer,
    });
    if let Some(m) = &ctx_settings.model {
        params["model"] = json!(m);
    }
    Ok(params)
}

fn user_input(
    note: Option<&str>,
    input: &[corra_proto::InputPart],
    shelf: &crate::images::Shelf,
    skills: &[skills::Skill],
) -> Vec<Value> {
    let mut out = super::session::content(note, input, shelf, |i, shelf| {
        let path = shelf
            .path(&i.sha256)
            .filter(|p| p.is_file())
            .with_context(|| format!("no image {}", i.sha256))?;
        Ok(json!({ "type": "localImage", "path": path.to_string_lossy() }))
    });
    if out.is_empty() {
        out.push(json!({ "type": "text", "text": "" }));
    }
    for block in out.iter_mut().filter(|b| b["type"] == "text") {
        block["text_elements"] = json!([]);
    }
    skills::named(&mut out, skills);
    out
}

fn is_compact(input: &[corra_proto::InputPart]) -> bool {
    matches!(input, [corra_proto::InputPart::Text { text }] if text.trim() == "/compact")
}

#[cfg(test)]
mod tests;
