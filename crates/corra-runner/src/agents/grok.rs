use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use corra_proto::reply::FoundSession;
use corra_proto::runner::AgentLaunch;
use corra_proto::*;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::process::Command;

use super::acp::{ASKED, AcpAgent, Dialect, Retry};
use super::updates::{Places, Release};
use super::{Harness, Listed, Loaded, SessionCtx, Titled, Wanted};

mod dialect;
mod install;
mod spend;
mod store;
pub mod token;
mod tools;

const KEY: &str = "XAI_API_KEY";
const PLAN: &str = "CORRA_GROK_AUTH";
const BYPASS: &str = "bypassPermissions";

pub struct Grok;

impl Harness for Grok {
    fn kind(&self) -> AgentKind {
        AgentKind::Grok
    }

    fn program(&self) -> &'static str {
        "grok"
    }

    fn own(&self, places: &Places) -> PathBuf {
        places.grok_bin()
    }

    fn ensure_installed(&'static self, say: super::Say) -> BoxFuture<'static, Result<()>> {
        Box::pin(async move { install::install(say).await.map(drop) })
    }

    fn skills_folder(&self) -> Option<PathBuf> {
        Some(crate::paths::home().join(".agents/skills"))
    }

    fn session_base(&self, _cwd: &Path) -> PathBuf {
        store::sessions()
    }

    fn session_files(&self, _cwd: &Path, session: &str) -> Vec<PathBuf> {
        store::files(session)
    }

    fn forget(&self, _cwd: &Path, session: &str) {
        store::forget(session);
    }

    fn run(&'static self, ctx: SessionCtx) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            offer(&ctx.spec.agent_env, ctx.tokens.as_ref());
            super::acp::run(ctx, self).await;
        })
    }

    fn sessions(
        &'static self,
        launch: AgentLaunch,
        tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Vec<FoundSession>>> {
        offer(&launch.env, tokens.as_ref());
        Box::pin(super::acp::found::list(self, launch))
    }

    fn bring_in(&'static self, wanted: Wanted) -> BoxFuture<'static, Result<Loaded>> {
        offer(&wanted.launch.env, wanted.tokens.as_ref());
        Box::pin(super::acp::found::load(self, wanted))
    }

    fn title(
        &'static self,
        prompt: String,
        launch: AgentLaunch,
        tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Titled>> {
        offer(&launch.env, tokens.as_ref());
        Box::pin(super::acp::titled::title(self, prompt, launch))
    }

    fn choices(
        &'static self,
        launch: AgentLaunch,
        tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Listed>> {
        offer(&launch.env, tokens.as_ref());
        Box::pin(super::acp::titled::choices(self, launch))
    }

    fn usage(&'static self) -> BoxFuture<'static, Result<AgentUsage>> {
        Box::pin(plan_usage())
    }

    fn pin(&self) -> &'static str {
        "CORRA_GROK_BIN"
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
        Box::pin(install::update(client, places, &release.version))
    }

    fn install_dirs(&self, places: &Places) -> Vec<PathBuf> {
        vec![places.grok_dir()]
    }
}

impl AcpAgent for Grok {
    fn install<'a>(&'a self, ctx: &'a SessionCtx) -> BoxFuture<'a, Result<PathBuf>> {
        Box::pin(install::install(ctx.out.saying()))
    }

    fn args(&self, cmd: &mut Command, ctx: &SessionCtx, _bypass: bool) {
        cmd.args(["agent", "--no-leader", "stdio"]);
        quiet(cmd);
        cmd.env("GROK_FOLDER_TRUST", "0");
        let Some(shared) = &ctx.spec.shared else {
            return;
        };
        cmd.env("GROK_MEMORY", if shared.memory { "1" } else { "0" });
        if !shared.telemetry {
            private(cmd);
        }
    }

    fn env(&self, cmd: &mut Command, ctx: &SessionCtx) {
        signs_in_with(cmd, &ctx.spec.agent_env);
    }

    fn dialect(&self, ctx: &SessionCtx) -> Option<Box<dyn Dialect>> {
        let env = &ctx.spec.agent_env;
        let size = given(env, AUTO_COMPACT_VAR).and_then(|v| v.parse().ok());
        Some(Box::new(dialect::Grok::new(
            given(env, PLAN).is_some(),
            size,
        )))
    }

    fn bypass_mode(&self) -> Option<&'static str> {
        Some(BYPASS)
    }

    fn auth_method(&self, ctx: &SessionCtx) -> Option<&'static str> {
        let env = &ctx.spec.agent_env;
        (given(env, PLAN).is_none() && given(env, KEY).is_some()).then_some("xai.api-key")
    }

    fn signed_out(&self) -> String {
        "Grok Build isn't signed in. Continue with Grok in Settings › Accounts, or save an xAI API key there"
            .into()
    }

    fn key_refused(&self, _code: i64, _msg: &str) -> String {
        "Grok Build didn't take the xAI API key. Check it in Settings › Accounts".into()
    }

    fn is_steps(&self, u: &Value) -> bool {
        u["name"] == "todo_write"
    }

    fn subagent(&self, name: &str, input: &Value) -> Option<Subagent> {
        tools::subagent(name, input)
    }

    fn wait_of(&self, name: &str, input: &Value) -> Option<Duration> {
        tools::wait_of(name, input)
    }

    fn mcp_call(&self, name: &str, input: &Value) -> Option<(String, Value)> {
        tools::mcp_call(name, input)
    }

    fn known_as(&self, name: &str) -> Option<&'static str> {
        (name == "ask_user_question").then_some(ASKED)
    }

    fn backgrounded(&self, u: &Value) -> Option<String> {
        tools::sent_to_background(u)
    }

    fn stops_children(&self) -> bool {
        true
    }

    fn stop_command(&self, session: &str, task: &str) -> Option<(&'static str, Value)> {
        let what = json!({ "sessionId": session, "taskId": task });
        Some(("_x.ai/task/kill", what))
    }

    fn fork_at(&self, params: &mut Value, message: &str) {
        params["_meta"]["fork"] = json!({ "at": message });
    }

    fn retry(&self, u: &Value) -> Option<Retry> {
        let r = &u["_meta"]["retry"];
        match r["type"].as_str()? {
            "retrying" => Some(Retry::Waits {
                attempt: r["attempt"].as_u64().unwrap_or(1),
                until: None,
                error: r["reason"].as_str().unwrap_or_default().to_string(),
            }),
            _ => Some(Retry::Over),
        }
    }

    fn lists_efforts_by_model(&self) -> bool {
        true
    }
}

fn given<'a>(env: &'a [(String, String)], var: &str) -> Option<&'a str> {
    env.iter()
        .rev()
        .find(|(k, _)| k == var)
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
}

fn offer(env: &[(String, String)], tokens: Option<&crate::agent_token::Client>) {
    if let (Some(account), Some(tokens)) = (given(env, PLAN), tokens)
        && let Err(e) = token::offer(account, tokens)
    {
        tracing::warn!("{e:#}");
    }
}

fn signs_in_with(cmd: &mut Command, env: &[(String, String)]) {
    let plan = given(env, PLAN);
    if plan.is_none() && given(env, KEY).is_none() {
        return;
    }
    cmd.env_remove(PLAN)
        .env_remove("GROK_AUTH")
        .env_remove("GROK_AUTH_PROVIDER_COMMAND")
        .env("GROK_AUTH_PATH", Places::here(false).grok_auth());
    let Some(account) = plan else { return };
    for key in [KEY, "GROK_CODE_XAI_API_KEY", "CURSOR_API_KEY"] {
        cmd.env_remove(key);
    }
    if let Some(command) = token::command(account) {
        cmd.env("GROK_AUTH_PROVIDER_COMMAND", command);
    }
}

fn quiet(cmd: &mut Command) {
    cmd.env("GROK_DISABLE_AUTOUPDATER", "1");
}

fn private(cmd: &mut Command) {
    for off in [
        "GROK_TELEMETRY_ENABLED",
        "GROK_TELEMETRY_TRACE_UPLOAD",
        "GROK_FEEDBACK_ENABLED",
    ] {
        cmd.env(off, "0");
    }
    cmd.env("DISABLE_ERROR_REPORTING", "1");
}

async fn plan_usage() -> Result<AgentUsage> {
    let bin = Grok
        .installed()
        .ok_or_else(|| anyhow!("Grok Build isn't installed on this machine"))?;
    let mut cmd = Command::new(bin);
    cmd.args(["usage", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE")
        .kill_on_drop(true);
    quiet(&mut cmd);
    let output = tokio::time::timeout(Duration::from_secs(20), cmd.output())
        .await
        .map_err(|_| anyhow!("Grok Build's usage check timed out"))??;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        bail!("{}", said.lines().next_back().unwrap_or("it failed").trim());
    }
    let told = serde_json::from_slice(&output.stdout).context("reading Grok Build's usage")?;
    let Some(window) = plan_window(&told) else {
        bail!("Grok Build has no plan usage to report");
    };
    Ok(AgentUsage {
        source: Some("grok".into()),
        account: None,
        agent: AgentKind::Grok,
        updated_at: now_ms(),
        windows: vec![window],
        error: None,
        refreshable: false,
        complete: true,
    })
}

fn plan_window(told: &Value) -> Option<UsageWindow> {
    let used = told["usedPercent"].as_f64().filter(|p| p.is_finite())?;
    let period = told["period"].as_str().unwrap_or("plan");
    let label = match period {
        "weekly" => "Weekly",
        "monthly" => "Monthly",
        _ => "Plan",
    };
    let beyond = matches!(
        told["payAsYouGo"]["mode"].as_str(),
        Some("limited" | "unlimited" | "noPersonalLimit")
    );
    Some(UsageWindow {
        source: None,
        key: period.into(),
        label: label.into(),
        used_pct: Some(used.clamp(0.0, 100.0)),
        resets_at: told["resetsAt"]
            .as_str()
            .and_then(super::antigravity::parse_rfc3339_ms),
        blocked: used >= 100.0 && !beyond,
        detail: told["plan"].as_str().map(String::from),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_used_up_plan_blocks_unless_it_goes_on_as_you_pay() {
        let told = |mode: &str, used: f64| {
            plan_window(&json!({
                "status": "ok",
                "plan": "Pro",
                "period": "weekly",
                "usedPercent": used,
                "resetsAt": "2026-06-08T00:00:00Z",
                "payAsYouGo": { "mode": mode },
                "partialFailure": null
            }))
        };
        let window = told("disabled", 42.5).unwrap();
        assert_eq!(
            (window.used_pct, window.resets_at, window.blocked),
            (Some(42.5), Some(1_780_876_800_000), false)
        );
        assert!(told("disabled", 100.0).unwrap().blocked);
        assert!(!told("limited", 100.0).unwrap().blocked);
        assert!(plan_window(&json!({ "status": "apiKey" })).is_none());
    }
}
