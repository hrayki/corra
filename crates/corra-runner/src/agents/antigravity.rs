use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use corra_proto::runner::AgentLaunch;
use corra_proto::*;
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::mpsc;

use futures_util::future::BoxFuture;

use super::Harness;
use super::SessionCtx;
use super::acp::login::{Asks, Login};
use super::acp::{ASKED, AcpAgent, Side, Task, Watch, WatchCall};
use super::pictures::saved_at;
use super::session::{AboutAgent, add_usage};
use super::updates::{
    Download, MAX_DOWNLOAD, PART, Places, Release, fetch_checked, try_binary, unpack_one,
};
use super::{Listed, Loaded, Titled, Wanted};
use corra_proto::reply::FoundSession;

mod tasks;

pub struct Antigravity;

const COMPACT_AT: &str = "AGY_CLI_AUTO_COMPACT_OVERRIDE";
const FORKS_AT_A_MESSAGE: &str = "1.5.28";

const IN_PLACE: &str = "-from-corra";

fn has_server(file: &Path, name: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(file) else {
        return false;
    };
    let config: Value = serde_json::from_str(&text).unwrap_or_default();
    config["mcpServers"].get(name).is_some()
}

impl Harness for Antigravity {
    fn kind(&self) -> AgentKind {
        AgentKind::Antigravity
    }

    fn program(&self) -> &'static str {
        "agy"
    }

    fn server_name(&self, cwd: &Path, name: &str) -> String {
        let own = crate::paths::home().join(".gemini/config/mcp_config.json");
        let taken = [own, cwd.join(".agents/mcp_config.json")];
        if taken.iter().any(|file| has_server(file, name)) {
            format!("{name}{IN_PLACE}")
        } else {
            name.to_string()
        }
    }

    fn own(&self, places: &Places) -> PathBuf {
        places.agy_bin()
    }

    fn ensure_installed(&'static self, say: super::Say) -> BoxFuture<'static, Result<()>> {
        Box::pin(async move { install(say).await.map(drop) })
    }

    fn skills_folder(&self) -> Option<PathBuf> {
        Some(crate::paths::home().join(".gemini/skills"))
    }

    fn session_base(&self, _cwd: &Path) -> PathBuf {
        store_dir()
    }

    fn session_files(&self, _cwd: &Path, session: &str) -> Vec<PathBuf> {
        session_files(session)
    }

    fn forget(&self, _cwd: &Path, session: &str) {
        if !valid_session_id(session) {
            return;
        }
        let base = store_dir();
        let mut gone: Vec<PathBuf> = ["", "-wal", "-shm", "-journal"]
            .iter()
            .map(|s| base.join(format!("conversations/{session}.db{s}")))
            .collect();
        gone.push(base.join("brain").join(session));
        for p in gone {
            let removed = if p.is_dir() {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            };
            if let Err(e) = removed
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("couldn't remove {}: {e}", p.display());
            }
        }
    }

    fn run(&'static self, ctx: SessionCtx) -> BoxFuture<'static, ()> {
        Box::pin(super::acp::run(ctx, self))
    }

    fn sessions(
        &'static self,
        launch: AgentLaunch,
        _tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Vec<FoundSession>>> {
        Box::pin(super::acp::found::list(self, launch))
    }

    fn bring_in(&'static self, wanted: Wanted) -> BoxFuture<'static, Result<Loaded>> {
        Box::pin(super::acp::found::load(self, wanted))
    }

    fn signs_in_here(&self) -> bool {
        true
    }

    fn sign_in(
        &'static self,
        launch: AgentLaunch,
    ) -> BoxFuture<'static, Result<Option<(Login, Asks)>>> {
        Box::pin(super::acp::found::sign_in(self, launch))
    }

    fn title(
        &'static self,
        prompt: String,
        launch: AgentLaunch,
        _tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Titled>> {
        Box::pin(super::acp::titled::title(self, prompt, launch))
    }

    fn choices(
        &'static self,
        launch: AgentLaunch,
        _tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Listed>> {
        Box::pin(super::acp::titled::choices(self, launch))
    }

    fn usage(&'static self) -> BoxFuture<'static, Result<AgentUsage>> {
        Box::pin(fetch_usage())
    }

    fn pin(&self) -> &'static str {
        "CORRA_AGY_BIN"
    }

    fn latest<'a>(
        &'a self,
        client: &'a reqwest::Client,
        places: &'a Places,
    ) -> BoxFuture<'a, Result<Release>> {
        Box::pin(latest(client, places))
    }

    fn update<'a>(
        &'a self,
        client: &'a reqwest::Client,
        places: &'a Places,
        release: &'a Release,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(update(client, places, release))
    }

    fn install_dirs(&self, places: &Places) -> Vec<PathBuf> {
        vec![places.agy_dir()]
    }
}

impl AcpAgent for Antigravity {
    fn install<'a>(&'a self, ctx: &'a SessionCtx) -> BoxFuture<'a, Result<PathBuf>> {
        Box::pin(install(ctx.out.saying()))
    }

    fn args(&self, cmd: &mut Command, ctx: &SessionCtx, bypass: bool) {
        args(cmd, ctx, bypass)
    }

    fn bypass_flag(&self) -> bool {
        true
    }

    fn reply_ends_with_usage(&self) -> bool {
        true
    }

    fn auth_method(&self, ctx: &SessionCtx) -> Option<&'static str> {
        Some(auth_method(ctx))
    }

    fn login(&self, bin: &Path, ctx: &SessionCtx) -> Option<Command> {
        Some(login(bin, ctx))
    }

    fn signed_out(&self) -> String {
        "Antigravity needs a Google sign-in on this machine".into()
    }

    fn key_refused(&self, code: i64, msg: &str) -> String {
        format!("Antigravity didn't take the Gemini API key ({code}): {msg}")
    }

    fn is_steps(&self, u: &Value) -> bool {
        (u["title"] == "Run update_steps" || u["name"] == "update_steps")
            && u["kind"].as_str().is_none_or(|k| k == "other")
    }

    fn background_after(&self, input: &Value) -> Option<Duration> {
        let ms = input["WaitMsBeforeAsync"]
            .as_u64()
            .or_else(|| input["WaitMsBeforeAsync"].as_str()?.parse().ok())?;
        Some(Duration::from_millis(ms))
    }

    fn wait_of(&self, name: &str, input: &Value) -> Option<Duration> {
        if name != "schedule" {
            return None;
        }
        let s = input["DurationSeconds"]
            .as_u64()
            .or_else(|| input["DurationSeconds"].as_str()?.parse().ok())?;
        Some(Duration::from_secs(s))
    }

    fn subagent(&self, name: &str, input: &Value) -> Option<Subagent> {
        subagent(name, input)
    }

    fn mcp_call(&self, name: &str, input: &Value) -> Option<(String, Value)> {
        mcp_call(name, input)
    }

    fn known_as(&self, name: &str) -> Option<&'static str> {
        known(name)
    }

    fn spent_so_far(&self, usage: &Value) -> u64 {
        let turn = &usage["_meta"]["antigravity"]["turnUsage"];
        turn["totalTokens"].as_u64().unwrap_or(0)
    }

    fn failure_in_reply(&self, reply: &str) -> Option<String> {
        let said = reply.trim().strip_prefix('⚠')?.trim();
        let said = said.strip_prefix(EXECUTOR_ERROR).unwrap_or(said);
        (!said.is_empty()).then(|| in_short(said))
    }

    fn pictures_in(&self, output: &str) -> Vec<String> {
        pictures_in(output)
    }

    fn processes(&self, task: &Task) -> Vec<u32> {
        tasks::processes(task)
    }

    fn stops_children(&self) -> bool {
        true
    }

    fn fork_at(&self, params: &mut Value, message: &str) {
        params["_meta"]["jetbrains"] = json!({ "air": { "fork": { "messageId": message } } });
    }

    fn reports_compactions(&self) -> bool {
        false
    }

    fn can(&self, init: &Value, harness: HarnessInfo) -> HarnessInfo {
        let version = init["agentInfo"]["version"].as_str().unwrap_or_default();
        let known = !corra_core::versions::newer(FORKS_AT_A_MESSAGE, version);
        HarnessInfo {
            supports_fork_at_turn: harness.supports_fork_at_turn && known,
            supports_rewind: harness.supports_rewind && known,
            ..harness
        }
    }

    fn watch(&self, session: &str) -> Option<Watch> {
        Some(watch(session))
    }

    fn limit_in_reply(&self, reply: &str, now: i64) -> Option<(String, Option<i64>)> {
        let last = reply.lines().map(str::trim).rfind(|l| !l.is_empty())?;
        last.starts_with('⚠')
            .then(|| quota_reached(last, now))
            .flatten()
    }

    fn approval_warning(&self, options: &[Value]) -> Option<String> {
        let warned = options
            .iter()
            .filter(|o| o["kind"] == "allow_once")
            .map(|o| &o["_meta"]["agy.security.warning"])
            .find(|w| w.is_object())?;
        warned["message"]
            .as_str()
            .or_else(|| warned["title"].as_str())
            .filter(|m| !m.trim().is_empty())
            .map(|m| m.chars().take(512).collect())
    }

    fn asks_question(&self, tool_call: &str) -> bool {
        tool_call.starts_with("interaction_")
    }
}

pub fn installed() -> Option<PathBuf> {
    Antigravity.installed()
}

pub fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let dt = time::OffsetDateTime::parse(s.trim(), &time::format_description::well_known::Rfc3339)
        .ok()?;
    let ms = (dt.unix_timestamp_nanos() / 1_000_000) as i64;
    (ms > 0).then_some(ms)
}

fn agy_window_label(id: &str, group_name: Option<&str>, window: Option<&str>) -> String {
    match id {
        "gemini-5h" => "Gemini · 5-hour".into(),
        "gemini-weekly" => "Gemini · Weekly".into(),
        "3p-5h" => "Claude/GPT · 5-hour".into(),
        "3p-weekly" => "Claude/GPT · Weekly".into(),
        _ => {
            let w = match window {
                Some("5h") => "5-hour",
                Some("weekly") => "Weekly",
                Some(other) => other,
                None => id,
            };
            match group_name {
                Some(g) if !g.is_empty() => format!("{g} · {w}"),
                _ => w.to_string(),
            }
        }
    }
}

fn agy_window_order(id: &str) -> (u8, &str) {
    let rank = match id {
        "gemini-5h" => 0,
        "gemini-weekly" => 1,
        "3p-5h" => 2,
        "3p-weekly" => 3,
        _ => 4,
    };
    (rank, id)
}

pub fn parse_agy_usage(raw: &Value) -> Vec<UsageWindow> {
    let Some(groups) = raw["command"]["data"]["groups"].as_array() else {
        return vec![];
    };
    let single_group = groups.len() == 1;
    let mut out = Vec::new();
    for group in groups {
        let group_name = group["name"].as_str();
        let Some(buckets) = group["buckets"].as_array() else {
            continue;
        };
        for bucket in buckets {
            let Some(id) = bucket["id"].as_str() else {
                continue;
            };
            let Some(rem) = bucket["remaining_fraction"].as_f64() else {
                continue;
            };
            if !rem.is_finite() {
                continue;
            }
            let used_pct = (((1.0 - rem) * 100.0).clamp(0.0, 100.0) * 10.0).round() / 10.0;
            let resets_at = bucket["reset_time"].as_str().and_then(parse_rfc3339_ms);
            let is_primary = single_group || id.starts_with("gemini-");
            if !is_primary && used_pct == 0.0 && resets_at.is_none() {
                continue;
            }
            out.push(UsageWindow {
                source: None,
                key: id.to_string(),
                label: agy_window_label(id, group_name, bucket["window"].as_str()),
                used_pct: Some(used_pct),
                resets_at,
                blocked: used_pct >= 100.0,
                detail: None,
            });
        }
    }
    out.sort_by(|a, b| agy_window_order(&a.key).cmp(&agy_window_order(&b.key)));
    out
}

pub async fn fetch_usage() -> Result<AgentUsage> {
    let bin =
        installed().ok_or_else(|| anyhow!("Antigravity CLI isn't installed on this machine"))?;
    let mut cmd = Command::new(bin);
    cmd.args(["--print", "/usage", "--output-format", "json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE")
        .env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(20), cmd.output())
        .await
        .map_err(|_| anyhow!("Antigravity usage check timed out"))??;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let line = stderr
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("Antigravity usage command failed");
        bail!("{line}");
    }
    let raw: Value =
        serde_json::from_slice(&output.stdout).context("parsing Antigravity /usage output")?;
    let windows = parse_agy_usage(&raw);
    if windows.is_empty() {
        bail!("Antigravity returned no usage windows");
    }
    Ok(AgentUsage {
        source: Some("antigravity".into()),
        account: None,
        agent: AgentKind::Antigravity,
        updated_at: now_ms(),
        windows,
        error: None,
        refreshable: false,
        complete: true,
    })
}

async fn install(say: super::Say) -> Result<PathBuf> {
    if let Some(p) = installed() {
        return Ok(p);
    }
    let places = super::updates::Places::here(false);
    let client = super::updates::client();
    let release = latest(&client, &places).await?;
    say(format!(
        "Installing Antigravity CLI {} on this machine.",
        release.version
    ));
    install_missing(&client, &places, &release).await
}

fn args(cmd: &mut Command, ctx: &SessionCtx, bypass: bool) {
    cmd.arg("acp");
    if bypass {
        cmd.arg("--dangerously-skip-permissions");
    }
    for d in &ctx.extra_dirs {
        cmd.arg("--add-dir").arg(d);
    }
    telemetry_arg(cmd, ctx);
    env(cmd);
    let given = ctx.spec.agent_env.iter().rev();
    let size = given
        .filter(|(k, _)| k == AUTO_COMPACT_VAR)
        .find_map(|(_, v)| v.parse::<u64>().ok());
    if let Some(size) = size {
        let most = AgentKind::Antigravity.harness().compaction.auto_window_max;
        cmd.env(COMPACT_AT, size.min(most.unwrap_or(size)).to_string());
    }
}

fn telemetry_arg(cmd: &mut Command, ctx: &SessionCtx) {
    if ctx.spec.shared.as_ref().is_some_and(|s| !s.telemetry) {
        cmd.arg("--disable-telemetry");
    }
}

pub fn env(cmd: &mut Command) {
    cmd.env_remove("GEMINI_API_KEY")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
}

fn has_key(ctx: &SessionCtx) -> bool {
    ctx.spec
        .agent_env
        .iter()
        .any(|(k, v)| k == "GEMINI_API_KEY" && !v.is_empty())
}

fn auth_method(ctx: &SessionCtx) -> &'static str {
    if has_key(ctx) {
        "gemini-api-key"
    } else {
        "oauth-personal"
    }
}

pub fn store_dir() -> PathBuf {
    crate::paths::home().join(".gemini/antigravity-cli")
}

pub fn session_files(session: &str) -> Vec<PathBuf> {
    if !valid_session_id(session) {
        return vec![];
    }
    let base = store_dir();
    let mut out = vec![];
    for suffix in ["", "-wal", "-journal"] {
        let p = base.join(format!("conversations/{session}.db{suffix}"));
        if p.exists() {
            out.push(p);
        }
    }
    let brain = base.join("brain").join(session);
    let mut stack = vec![brain];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out
}

const EXECUTOR_ERROR: &str = "agent executor error: generating and executing: ";

fn in_short(error: &str) -> String {
    let parts = || {
        let (code, rest) = error.strip_prefix("Error ")?.split_once(", Message: ")?;
        let (message, rest) = rest.rsplit_once(", Status: ")?;
        let status = rest.split(", Details: ").next()?;
        Some(format!("{} ({code} {status})", message.trim()))
    };
    parts().unwrap_or_else(|| error.to_string())
}

fn known(name: &str) -> Option<&'static str> {
    Some(match name {
        "ask_question" => ASKED,
        "search_web" => "WebSearch",
        "generate_image" => "GenerateImage",
        "schedule" => "Schedule",
        "manage_task" => "ManageCommands",
        "manage_subagents" => "ManageAgents",
        "define_subagent" => "DefineAgent",
        "send_message" => "MessageAgent",
        "list_resources" => "ListResources",
        "read_resource" => "ReadResource",
        _ => return None,
    })
}

fn pictures_in(output: &str) -> Vec<String> {
    let of_line = |line: &str| {
        let offloaded = line
            .strip_prefix("[Resource offloaded to file://")
            .and_then(|rest| rest.strip_suffix(']'));
        let made = line
            .strip_prefix("Generated image is saved at ")
            .and_then(|rest| rest.strip_suffix('.'));
        offloaded.or(made).map(String::from)
    };
    output.lines().filter_map(|l| of_line(l.trim())).collect()
}

fn arg(v: &Value) -> Value {
    match v {
        Value::String(s) => serde_json::from_str(s).unwrap_or_else(|_| v.clone()),
        other => other.clone(),
    }
}

pub fn decode_args(args: &Value) -> Value {
    match args {
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), arg(v))).collect()),
        _ => json!({}),
    }
}

fn first<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().map(|k| &input[*k]).find(|v| !v.is_null())
}

fn mcp_call(name: &str, input: &Value) -> Option<(String, Value)> {
    if name != "call_mcp_tool" {
        return None;
    }
    let (server, tool) = (input["ServerName"].as_str()?, input["ToolName"].as_str()?);
    let args = arg(&input["Arguments"]);
    let args = if args.is_object() { args } else { json!({}) };
    let server = server.strip_suffix(IN_PLACE).unwrap_or(server);
    Some((mcp_tool_name(server, tool), args))
}

pub fn tool(name: &str, args: &Value) -> (String, Value) {
    let a = decode_args(args);
    if let Some(call) = mcp_call(name, &a) {
        return call;
    }
    let mut input = a.clone();
    let mut set = |k: &str, v: Option<&Value>| {
        if let Some(v) = v {
            input[k] = v.clone();
        }
    };
    let canonical = match name {
        "run_command" => {
            set("command", first(&a, &["CommandLine", "Command"]));
            set("description", a.get("toolSummary"));
            "Bash".to_string()
        }
        "read_file" | "view_file" => {
            set("file_path", first(&a, &["AbsolutePath", "Path", "File"]));
            "Read".to_string()
        }
        "edit_file" | "replace_file_content" | "multi_replace_file_content" => {
            set(
                "file_path",
                first(&a, &["TargetFile", "Path", "AbsolutePath"]),
            );
            set("old_string", first(&a, &["Target", "TargetContent"]));
            set(
                "new_string",
                first(&a, &["Replacement", "ReplacementContent"]),
            );
            match a["Edits"].as_array().filter(|e| !e.is_empty()) {
                Some(edits) => {
                    let edits: Vec<Value> = edits
                        .iter()
                        .map(|e| json!({ "old_string": e["Target"], "new_string": e["Replacement"] }))
                        .collect();
                    set("edits", Some(&json!(edits)));
                    "MultiEdit".to_string()
                }
                None => "Edit".to_string(),
            }
        }
        "write_file" | "write_to_file" => {
            set(
                "file_path",
                first(&a, &["TargetFile", "Path", "AbsolutePath"]),
            );
            set("content", first(&a, &["CodeContent", "Content"]));
            "Write".to_string()
        }
        "search_web" => {
            set("query", first(&a, &["query", "Query"]));
            "WebSearch".to_string()
        }
        "grep_search" => {
            set("pattern", first(&a, &["Query", "Pattern"]));
            set("path", a.get("SearchPath"));
            "Grep".to_string()
        }
        "read_url_content" => {
            set("url", first(&a, &["Url", "URL"]));
            "WebFetch".to_string()
        }
        other => known(other).map_or_else(|| canonical_tool_name(other), String::from),
    };
    (canonical, input)
}

fn subagent(name: &str, input: &Value) -> Option<Subagent> {
    if name != "invoke_subagent" {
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
        description: s("Role").unwrap_or_else(|| "Subagent".into()),
        prompt: s("Prompt").unwrap_or_default(),
        kind: s("TypeName"),
        model: s("Model"),
        effort: None,
        background: true,
        session: None,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Thought(String),
    Text(String),
    Call(String, Value),
    Output {
        text: String,
        running: bool,
        pictures: Vec<String>,
    },
    Failed(String),
}

fn output_body(content: &str) -> String {
    let mut lines = content.lines().peekable();
    while lines
        .peek()
        .is_some_and(|l| l.starts_with("Created At:") || l.starts_with("Completed At:"))
    {
        lines.next();
    }
    lines.collect::<Vec<_>>().join("\n").trim().to_string()
}

pub fn parse_step(line: &str) -> Option<(u64, Vec<Step>)> {
    let v: Value = serde_json::from_str(line).ok()?;
    let index = v["step_index"].as_u64()?;
    let text = |k: &str| {
        v[k].as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let mut out = vec![];
    match v["type"].as_str()? {
        "PLANNER_RESPONSE" => {
            if let Some(t) = text("thinking") {
                out.push(Step::Thought(t));
            }
            if let Some(t) = text("content") {
                out.push(Step::Text(t));
            }
            for c in v["tool_calls"].as_array().into_iter().flatten() {
                if let Some(n) = c["name"].as_str() {
                    out.push(Step::Call(n.to_string(), c["args"].clone()));
                }
            }
        }
        "GENERIC" => {
            let body = output_body(v["content"].as_str().unwrap_or_default());
            let media = v["media"].as_array().into_iter().flatten();
            let pictures = media
                .filter(|m| {
                    m["mime_type"]
                        .as_str()
                        .is_some_and(|t| t.starts_with("image/"))
                })
                .filter_map(|m| m["uri"].as_str().map(String::from));
            out.push(match v["status"].as_str() {
                Some("ERROR") => Step::Failed(body),
                status => Step::Output {
                    pictures: pictures.chain(pictures_in(&body)).collect(),
                    text: body,
                    running: status == Some("RUNNING"),
                },
            });
        }
        "ERROR_MESSAGE" => out.push(Step::Failed(
            text("error")
                .or_else(|| text("content"))
                .unwrap_or_default(),
        )),
        _ => {}
    }
    Some((index, out))
}

fn exit_code(output: &str) -> i64 {
    output
        .strip_prefix("Command exited with code ")
        .and_then(|rest| rest.lines().next()?.trim_end_matches('.').parse().ok())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Meter {
    usage: Usage,
    model: Option<String>,
    used: u64,
    steps: u64,
}

impl Meter {
    fn read(&mut self, line: &str) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let n = |k: &str| v[k].as_u64().unwrap_or(0);
        self.steps += v["tool_calls"].as_array().map_or(0, |c| c.len() as u64);
        let Some(model) = v["model"].as_str().filter(|_| n("output_tokens") > 0) else {
            return;
        };
        let level = ["-low", "-medium", "-high", "-xhigh"];
        let model = level
            .iter()
            .find_map(|l| model.strip_suffix(l))
            .unwrap_or(model);
        let step = ModelUsage {
            model: model.to_string(),
            input_tokens: n("input_tokens"),
            output_tokens: n("output_tokens"),
            cache_read_tokens: n("cache_read_tokens"),
            ..ModelUsage::default()
        };
        self.used = step.input_tokens + step.cache_read_tokens + step.output_tokens;
        self.model = Some(model.to_string());
        let usage = Usage {
            input_tokens: step.input_tokens,
            output_tokens: step.output_tokens,
            cache_read_tokens: step.cache_read_tokens,
            models: vec![step],
            ..Usage::default()
        };
        self.usage = add_usage(std::mem::take(&mut self.usage), usage);
    }
}

#[derive(Default)]
pub struct Transcript {
    meter: Meter,
    open: VecDeque<(String, String, Value)>,
    left: Vec<(String, u64, Option<String>)>,
    tail: Tail,
}

#[derive(Default)]
struct Tail {
    offset: u64,
    rest: String,
}

impl Tail {
    fn from_the_end(path: &Path) -> Tail {
        Tail {
            offset: std::fs::metadata(path).map_or(0, |m| m.len()),
            rest: String::new(),
        }
    }

    fn lines(&mut self, path: &Path) -> Vec<String> {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(mut f) = std::fs::File::open(path) else {
            return vec![];
        };
        if f.seek(SeekFrom::Start(self.offset)).is_err() {
            return vec![];
        }
        let mut buf = String::new();
        let Ok(n) = f.read_to_string(&mut buf) else {
            return vec![];
        };
        self.offset += n as u64;
        self.rest.push_str(&buf);
        let mut out = vec![];
        while let Some(end) = self.rest.find('\n') {
            let line: String = self.rest.drain(..=end).collect();
            out.push(line.trim().to_string());
        }
        out
    }
}

impl Transcript {
    pub fn feed(&mut self, parent: &str, line: &str) -> Vec<(Item, bool)> {
        let Some((index, steps)) = parse_step(line) else {
            return vec![];
        };
        let mut out = vec![];
        for (k, step) in steps.into_iter().enumerate() {
            let id = format!("{parent}:s{index}:{k}");
            let item = |body| Item {
                id: id.clone(),
                parent: Some(parent.to_string()),
                body,
            };
            match step {
                Step::Thought(text) => out.push((item(ItemBody::Reasoning { text }), true)),
                Step::Text(text) => out.push((item(ItemBody::AgentMessage { text }), true)),
                Step::Call(name, args) => {
                    let (name, input) = tool(&name, &args);
                    out.push((
                        item(ItemBody::ToolCall {
                            name: name.clone(),
                            input: input.clone(),
                            output: None,
                            status: ToolStatus::Running,
                            subagent: None,
                        }),
                        false,
                    ));
                    self.open.push_back((id.clone(), name, input));
                }
                Step::Output {
                    text,
                    running,
                    pictures,
                } => {
                    if let Some((call, name, input)) = self.open.pop_front() {
                        let failed = name == "Bash" && exit_code(&text) != 0;
                        if running && name == "Bash" {
                            let command = input["command"].as_str().map(String::from);
                            self.left.push((call.clone(), index, command));
                        }
                        out.push((
                            Item {
                                id: call,
                                parent: Some(parent.to_string()),
                                body: ItemBody::ToolCall {
                                    name,
                                    input,
                                    output: Some(ToolOutput {
                                        text,
                                        is_error: failed,
                                        images: pictures.iter().map(|p| saved_at(p)).collect(),
                                        parts: vec![],
                                        deferred: running.then_some(true),
                                    }),
                                    status: if failed {
                                        ToolStatus::Failed
                                    } else {
                                        ToolStatus::Completed
                                    },
                                    subagent: None,
                                },
                            },
                            true,
                        ));
                    }
                }
                Step::Failed(text) => {
                    if let Some((call, name, input)) = self.open.pop_front() {
                        out.push((
                            Item {
                                id: call,
                                parent: Some(parent.to_string()),
                                body: ItemBody::ToolCall {
                                    name,
                                    input,
                                    output: Some(ToolOutput {
                                        text,
                                        is_error: true,
                                        images: vec![],
                                        parts: vec![],
                                        deferred: None,
                                    }),
                                    status: ToolStatus::Failed,
                                    subagent: None,
                                },
                            },
                            true,
                        ));
                    }
                }
            }
        }
        out
    }

    fn read(&mut self, parent: &str, path: &Path) -> Vec<(Item, bool)> {
        let lines = self.tail.lines(path);
        for line in &lines {
            self.meter.read(line);
        }
        lines
            .iter()
            .flat_map(|line| self.feed(parent, line))
            .collect()
    }
}

fn is_checkpoint(line: &str) -> bool {
    serde_json::from_str::<Value>(line)
        .is_ok_and(|v| v["type"] == "CHECKPOINT" && v["status"] != "RUNNING")
}

const LAST_REPLY: &str = "This was the subagent's most recent response: ";

#[derive(Debug, Clone, PartialEq)]
pub struct Spawned {
    pub conversation: String,
    pub role: Option<String>,
    pub type_name: Option<String>,
}

pub fn parse_spawned(json: &str) -> Option<Spawned> {
    let v: Value = serde_json::from_str(json).ok()?;
    Some(Spawned {
        conversation: v["conversationId"].as_str()?.to_string(),
        role: v["subagentDescriptor"]["role"].as_str().map(String::from),
        type_name: v["subagentDescriptor"]["typeName"]
            .as_str()
            .map(String::from),
    })
}

pub fn parse_message(json: &str) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(json).ok()?;
    let from = &v["sourceMetadata"];
    if v["sender"] == "system" && from["contentKind"] == "CONTENT_KIND_CONVERSATION" {
        let said = v["content"].as_str().unwrap_or_default();
        let reply = said.split_once(LAST_REPLY).map_or(said, |(_, reply)| reply);
        return Some((from["conversationId"].as_str()?.into(), reply.into()));
    }
    Some((
        v["sender"].as_str()?.to_string(),
        v["content"].as_str().unwrap_or_default().to_string(),
    ))
}

pub fn claim(calls: &mut Vec<WatchCall>, s: &Spawned) -> Option<WatchCall> {
    let fits = |c: &WatchCall| {
        s.role
            .as_deref()
            .is_none_or(|r| c.subagent.description == r)
            && s.type_name
                .as_deref()
                .is_none_or(|t| c.subagent.kind.as_deref().is_none_or(|k| k == t))
    };
    let at = calls.iter().position(fits)?;
    Some(calls.remove(at))
}

struct Running {
    tool: String,
    kind: Option<String>,
    since: i64,
    log: Transcript,
}

const TRANSCRIPT: &str = ".system_generated/logs/transcript.jsonl";

fn send(to: &mpsc::UnboundedSender<Side>, side: Side) {
    if to.send(side).is_err() {
        tracing::debug!("nobody listens to this conversation any more");
    }
}

impl Running {
    fn tell(&mut self, conversation: &str, tx: &mpsc::UnboundedSender<Side>) {
        let log = brain(conversation).join(TRANSCRIPT);
        for (item, done) in self.log.read(&self.tool, &log) {
            let tool = self.tool.clone();
            send(tx, Side::Item { tool, item, done });
        }
        let usage = std::mem::take(&mut self.log.meter.usage);
        if usage != Usage::default() {
            let about = AboutAgent {
                background: true,
                model: self.log.meter.model.clone(),
                kind: self.kind.clone(),
                tokens: Some(self.log.meter.used),
                tool_uses: Some(self.log.meter.steps),
                duration_ms: Some((now_ms() - self.since).max(0) as u64),
            };
            let tool = self.tool.clone();
            send(tx, Side::Spent { tool, usage, about });
        }
        for (item, step, command) in std::mem::take(&mut self.log.left) {
            let conversation = conversation.to_string();
            send(
                tx,
                Side::Left {
                    item,
                    task: Task::Step { conversation, step },
                    command,
                },
            );
        }
    }
}

fn brain(session: &str) -> PathBuf {
    store_dir().join("brain").join(session)
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    out.sort();
    out
}

fn watch(session: &str) -> Watch {
    let (calls_tx, mut calls_rx) = mpsc::unbounded_channel::<WatchCall>();
    let (tx, rx) = mpsc::unbounded_channel::<Side>();
    let root = brain(session);
    let task = tokio::spawn(async move {
        let generated = root.join(".system_generated");
        let mut calls: Vec<WatchCall> = vec![];
        let mut seen: HashSet<PathBuf> = files(&generated.join("subagents")).into_iter().collect();
        let mut read: HashSet<PathBuf> = files(&generated.join("messages")).into_iter().collect();
        let mut running: HashMap<String, Running> = HashMap::new();
        let mut waiting: Vec<Spawned> = vec![];
        let own = root.join(TRANSCRIPT);
        let mut said = Tail::from_the_end(&own);
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            for _ in said.lines(&own).iter().filter(|l| is_checkpoint(l)) {
                send(&tx, Side::Compacted);
            }
            loop {
                match calls_rx.try_recv() {
                    Ok(c) => calls.push(c),
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => return,
                }
            }
            for p in files(&generated.join("subagents")) {
                if seen.insert(p.clone())
                    && let Some(s) = std::fs::read_to_string(&p)
                        .ok()
                        .and_then(|j| parse_spawned(&j))
                {
                    waiting.push(s);
                }
            }
            waiting.retain(|s| match claim(&mut calls, s) {
                Some(c) => {
                    send(
                        &tx,
                        Side::Started {
                            tool: c.tool.clone(),
                            session: s.conversation.clone(),
                        },
                    );
                    running.insert(
                        s.conversation.clone(),
                        Running {
                            tool: c.tool,
                            kind: c.subagent.kind,
                            since: now_ms(),
                            log: Transcript::default(),
                        },
                    );
                    false
                }
                None => true,
            });
            for (conv, r) in running.iter_mut() {
                r.tell(conv, &tx);
            }
            for p in files(&generated.join("messages")) {
                if !read.insert(p.clone()) {
                    continue;
                }
                let Some((sender, text)) = std::fs::read_to_string(&p)
                    .ok()
                    .and_then(|j| parse_message(&j))
                else {
                    continue;
                };
                if let Some(mut r) = running.remove(&sender) {
                    r.tell(&sender, &tx);
                    send(
                        &tx,
                        Side::Finished {
                            tool: r.tool,
                            text,
                            failed: false,
                        },
                    );
                }
            }
        }
    });
    Watch::new(calls_tx, rx, task)
}

fn login(bin: &Path, ctx: &SessionCtx) -> Command {
    let mut cmd = Command::new(bin);
    cmd.args(["acp", "--login"])
        .current_dir(&ctx.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE");
    telemetry_arg(&mut cmd, ctx);
    env(&mut cmd);
    for (k, v) in &ctx.spec.agent_env {
        cmd.env(k, v);
    }
    cmd
}

fn quota_reached(line: &str, now: i64) -> Option<(String, Option<i64>)> {
    let text = line.trim_start_matches('⚠').trim();
    let lower = text.to_ascii_lowercase();
    if !(lower.contains("quota")
        || lower.contains("resource_exhausted")
        || lower.contains("(code 429)"))
    {
        return None;
    }
    let resets_at = text
        .find("quotaResetTimeStamp:")
        .and_then(|i| {
            let rest = &text[i + "quotaResetTimeStamp:".len()..];
            let end = rest
                .find(|c: char| c.is_whitespace() || c == ']')
                .unwrap_or(rest.len());
            parse_rfc3339_ms(&rest[..end])
        })
        .or_else(|| {
            let i = text.find("Resets in ")?;
            go_duration_ms(&text[i + "Resets in ".len()..]).map(|ms| now + ms)
        });
    Some((text.to_string(), resets_at))
}

fn go_duration_ms(s: &str) -> Option<i64> {
    let mut total = 0f64;
    let mut rest = s;
    let mut any = false;
    while rest.starts_with(|c: char| c.is_ascii_digit()) {
        let num_len = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let n: f64 = rest[..num_len].parse().ok()?;
        rest = &rest[num_len..];
        let (unit, ms) = [
            ("ms", 1.0),
            ("us", 0.001),
            ("µs", 0.001),
            ("ns", 0.000_001),
            ("h", 3_600_000.0),
            ("m", 60_000.0),
            ("s", 1000.0),
        ]
        .into_iter()
        .find(|(u, _)| rest.starts_with(u))?;
        total += n * ms;
        rest = &rest[unit.len()..];
        any = true;
    }
    any.then_some(total.round() as i64)
}

static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn latest(client: &reqwest::Client, places: &Places) -> Result<Release> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        a => bail!("Antigravity CLI has no build for {a}"),
    };
    let manifest: Value = client
        .get(format!(
            "{}/linux_{arch}.json",
            places.agy_manifests.trim_end_matches('/')
        ))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await
        .context("reading the Antigravity CLI release manifest")?;
    let (Some(url), Some(sha512)) = (manifest["url"].as_str(), manifest["sha512"].as_str()) else {
        bail!("the Antigravity CLI release manifest has no download");
    };
    Ok(Release {
        version: manifest["version"].as_str().unwrap_or_default().to_string(),
        download: Some(Download {
            url: url.to_string(),
            sha512: sha512.to_string(),
        }),
    })
}

async fn update(client: &reqwest::Client, places: &Places, rel: &Release) -> Result<String> {
    let _one = INSTALL.lock().await;
    put(client, places, rel).await
}

async fn install_missing(
    client: &reqwest::Client,
    places: &Places,
    rel: &Release,
) -> Result<PathBuf> {
    let _one = INSTALL.lock().await;
    if !places.agy_bin().is_file() {
        put(client, places, rel).await?;
    }
    Ok(places.agy_bin())
}

async fn put(client: &reqwest::Client, places: &Places, rel: &Release) -> Result<String> {
    let Some(d) = &rel.download else {
        bail!("the Antigravity CLI release has no download");
    };
    let dir = places.agy_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let archive = dir.join(format!("agy.tar.gz.{PART}"));
    fetch_checked::<sha2::Sha512>(client, &d.url, &archive, MAX_DOWNLOAD, &d.sha512).await?;
    let part = dir.join(format!("agy.{PART}"));
    unpack_one(&archive, &part, "the Antigravity CLI", |p| {
        p.file_name().is_some_and(|n| n == "antigravity")
    })
    .await?;
    let reported = try_binary(&part).await?;
    tokio::fs::rename(&part, places.agy_bin()).await?;
    Ok(reported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_quota_warnings_count_as_a_limit_and_their_resets_parse() {
        assert_eq!(
            quota_reached("⚠ NOT_FOUND (code 404): Requested entity was not found.", 0),
            None
        );
        assert_eq!(
            quota_reached(
                "⚠ RESOURCE_EXHAUSTED (code 429): Individual quota reached. Resets in 40s.",
                1000
            ),
            Some((
                "RESOURCE_EXHAUSTED (code 429): Individual quota reached. Resets in 40s.".into(),
                Some(41_000)
            ))
        );
        assert_eq!(
            quota_reached("⚠ Error 429, Message: x, Status: RESOURCE_EXHAUSTED, Details: [map[metadata:map[quotaResetDelay:3600s quotaResetTimeStamp:2026-11-09T01:05:00Z] reason:QUOTA_EXHAUSTED]]", 0).and_then(|q| q.1),
            parse_rfc3339_ms("2026-11-09T01:05:00Z")
        );
        assert_eq!(
            go_duration_ms("102h19m11s."),
            Some((102 * 3600 + 19 * 60 + 11) * 1000)
        );
    }

    const PARENT: &str = "call_7135488447863728285";

    #[test]
    fn a_subagent_transcript_streams_its_thoughts_tool_calls_and_outputs() {
        let lines = [
            r#"{"step_index":0,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","created_at":"2026-12-07T19:31:48Z","content":"The following is a <SYSTEM_MESSAGE> not actually sent by the user.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-07T19:31:48Z sender=0e296c20 priority=MESSAGE_PRIORITY_HIGH content=Count the files.\n</SYSTEM_MESSAGE>"}"#,
            r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-07T19:31:48Z","model":"gemini-4-neon-high","input_tokens":10430,"cache_read_tokens":0,"output_tokens":170,"thinking":"List the folder first.","tool_calls":[{"name":"run_command","args":{"CommandLine":"\"ls\"","WaitMsBeforeAsync":"5000","toolSummary":"\"List current directory\""}},{"name":"mcp_corra_threads_list","args":{"project":"\"demo\""}}]}"#,
            r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-07T19:31:52Z","content":"Created At: 2026-12-07T19:31:52Z\nCompleted At: 2026-12-07T19:31:52Z\nCommand exited with code 0.\n\nNo output from the command."}"#,
            r#"{"step_index":3,"source":"MODEL","type":"GENERIC","status":"RUNNING","created_at":"2026-12-07T19:31:52Z","content":"Created At: 2026-12-07T19:31:52Z\nTool is running as a background task with task id: 0e296c20/task-3","truncated_fields":["content"]}"#,
            r#"{"step_index":4,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-07T19:31:56Z","model":"gemini-4-neon-high","input_tokens":2225,"cache_read_tokens":8585,"output_tokens":18,"content":"Done. Reported file count (0) to caller."}"#,
            r#"{"step_index":5,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-07T19:31:57Z","tool_calls":[{"name":"edit_file","args":{"TargetFile":"\"/tmp/a.rs\"","TargetContent":"\"old\"","ReplacementContent":"\"new\""}}]}"#,
            r#"{"step_index":6,"source":"MODEL","type":"ERROR_MESSAGE","status":"ERROR","error":"edit failed: target not found","created_at":"2026-12-07T19:31:58Z"}"#,
        ];
        let mut t = Transcript::default();
        let items: Vec<(Item, bool)> = lines.iter().flat_map(|l| t.feed(PARENT, l)).collect();
        assert!(
            items
                .iter()
                .all(|(i, _)| i.parent.as_deref() == Some(PARENT))
        );
        let kinds: Vec<(&str, &str, bool)> = items
            .iter()
            .map(|(i, done)| match &i.body {
                ItemBody::Reasoning { text } => ("thought", text.as_str(), *done),
                ItemBody::AgentMessage { text } => ("text", text.as_str(), *done),
                ItemBody::ToolCall { name, status, .. } => (
                    name.as_str(),
                    match status {
                        ToolStatus::Running => "running",
                        ToolStatus::Completed => "completed",
                        _ => "failed",
                    },
                    *done,
                ),
                _ => ("other", "", *done),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                ("thought", "List the folder first.", true),
                ("Bash", "running", false),
                ("corra.threads_list", "running", false),
                ("Bash", "completed", true),
                ("corra.threads_list", "completed", true),
                ("text", "Done. Reported file count (0) to caller.", true),
                ("Edit", "running", false),
                ("Edit", "failed", true),
            ]
        );
        lines.iter().for_each(|l| t.meter.read(l));
        assert_eq!(t.meter.used, 2225 + 8585 + 18);
        assert_eq!(t.meter.steps, 3);
        let spent = &t.meter.usage.models;
        assert_eq!(spent.len(), 1);
        assert_eq!(spent[0].model, "gemini-4-neon");
        assert_eq!(
            (
                spent[0].input_tokens,
                spent[0].cache_read_tokens,
                spent[0].output_tokens
            ),
            (12_655, 8585, 188)
        );
        let bash = &items[3].0;
        assert_eq!(bash.id, items[1].0.id);
        let ItemBody::ToolCall { input, output, .. } = &bash.body else {
            panic!()
        };
        assert_eq!(input["command"], "ls");
        assert_eq!(input["description"], "List current directory");
        assert_eq!(
            output.as_ref().unwrap().text,
            "Command exited with code 0.\n\nNo output from the command."
        );
        let ItemBody::ToolCall { input, output, .. } = &items[4].0.body else {
            panic!()
        };
        assert_eq!(input["project"], "demo");
        assert_eq!(output.as_ref().unwrap().deferred, Some(true));
        let ItemBody::ToolCall { input, output, .. } = &items[7].0.body else {
            panic!()
        };
        assert_eq!(
            (input["file_path"].as_str(), input["new_string"].as_str()),
            (Some("/tmp/a.rs"), Some("new"))
        );
        assert_eq!(
            output.as_ref().unwrap().text,
            "edit failed: target not found"
        );
    }

    #[test]
    fn a_picture_antigravity_saved_is_found_by_the_line_that_names_it() {
        let made = "Duration: 12s\nGenerated image is saved at /w/brain/fox_1.jpg.";
        let shot = "The page.\n[Resource offloaded to file:///w/steps/2/media_0.png]";
        assert_eq!(pictures_in(made), ["/w/brain/fox_1.jpg"]);
        assert_eq!(pictures_in(shot), ["/w/steps/2/media_0.png"]);
        assert!(pictures_in("See file:///etc/a.png for more").is_empty());
        let line = json!({ "step_index": 2, "type": "GENERIC", "status": "DONE", "content": made,
            "media": [{ "mime_type": "text/plain", "uri": "/w/a.txt" }, { "mime_type": "image/png", "uri": "/w/b.png" }] });
        let (_, steps) = parse_step(&line.to_string()).unwrap();
        assert!(
            matches!(&steps[..], [Step::Output { pictures, .. }] if *pictures == ["/w/b.png", "/w/brain/fox_1.jpg"])
        );
    }

    #[test]
    fn a_transcript_read_in_pieces_keeps_partial_lines_for_the_next_read() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("transcript.jsonl");
        let line = r#"{"step_index":4,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"Half way."}"#;
        let (a, b) = line.split_at(40);
        std::fs::write(&log, a).unwrap();
        let mut t = Transcript::default();
        assert!(t.read(PARENT, &log).is_empty());
        std::fs::write(&log, format!("{a}{b}\n")).unwrap();
        let got = t.read(PARENT, &log);
        assert!(matches!(&got[0].0.body, ItemBody::AgentMessage { text } if text == "Half way."));
        assert!(t.read(PARENT, &log).is_empty());
    }

    #[test]
    fn a_spawned_subagent_is_matched_to_the_invoke_subagent_call_with_its_role() {
        let raw = json!({"Prompt":"Run the shell command 'ls' in the current directory and report the file count.","Role":"File Counter","TypeName":"self"});
        let sub = subagent("invoke_subagent", &raw).unwrap();
        assert_eq!(sub.description, "File Counter");
        assert_eq!(sub.kind.as_deref(), Some("self"));
        assert!(sub.background);
        assert!(subagent("run_command", &raw).is_none());
        let mut calls = vec![
            WatchCall {
                tool: "call_a".into(),
                subagent: Subagent {
                    description: "Reviewer".into(),
                    ..Default::default()
                },
            },
            WatchCall {
                tool: PARENT.into(),
                subagent: sub,
            },
        ];
        let spawned = parse_spawned(r#"{"conversationId":"634410bb-d92a-4fb2-b766-5c010d8fc954", "subagentDescriptor":{"typeName":"self", "role":"File Counter"}, "state":"SUBAGENT_STATE_ALIVE", "spawnStepIndex":3, "workspaceUris":["file:///tmp/w"]}"#).unwrap();
        assert_eq!(spawned.conversation, "634410bb-d92a-4fb2-b766-5c010d8fc954");
        assert_eq!(claim(&mut calls, &spawned).unwrap().tool, PARENT);
        assert_eq!(calls.len(), 1);
        assert!(claim(&mut calls, &spawned).is_none());
        let (sender, text) = parse_message(r#"{"id":"6ea35812", "recipient":"0e296c20", "sender":"634410bb-d92a-4fb2-b766-5c010d8fc954", "priority":"MESSAGE_PRIORITY_HIGH", "timestamp":"2026-12-07T19:31:56.201794991Z", "renderDetails":{"messageTitle":"Message from File Counter (self)"}, "content":"Ran `ls`: 0 files (empty directory)."}"#).unwrap();
        assert_eq!(sender, "634410bb-d92a-4fb2-b766-5c010d8fc954");
        assert_eq!(text, "Ran `ls`: 0 files (empty directory).");
        let idle = r#"{"id":"c5dc335c", "recipient":"0e296c20", "sender":"system", "priority":"MESSAGE_PRIORITY_HIGH", "hideFromUser":true, "content":"Subagent 634410bb-d92a-4fb2-b766-5c010d8fc954 has gone idle. This was the subagent's most recent response: 4 files.", "sourceMetadata":{"conversationId":"634410bb-d92a-4fb2-b766-5c010d8fc954", "stepIndex":3, "rootConversationId":"0e296c20", "contentKind":"CONTENT_KIND_CONVERSATION"}}"#;
        assert_eq!(parse_message(idle).unwrap(), (sender, "4 files.".into()));
    }

    #[test]
    fn parse_agy_usage_extracts_windows_and_skips_untouched_third_party() {
        let raw = json!({
            "type": "command_result",
            "command": {
                "name": "/usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "window": "weekly",
                                    "remaining_fraction": 0.9,
                                    "reset_time": "2026-12-03T12:00:00Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "window": "5h",
                                    "remaining_fraction": 0.72,
                                    "reset_time": "2026-11-28T14:00:00Z"
                                }
                            ]
                        },
                        {
                            "name": "Third Party",
                            "buckets": [
                                {
                                    "id": "3p-weekly",
                                    "window": "weekly",
                                    "remaining_fraction": 1.0,
                                    "reset_time": "1970-01-01T00:00:00Z"
                                },
                                {
                                    "id": "3p-5h",
                                    "window": "5h",
                                    "remaining_fraction": 0.5,
                                    "reset_time": "2026-11-28T13:00:00Z"
                                }
                            ]
                        }
                    ]
                }
            }
        });
        let windows = parse_agy_usage(&raw);
        let read = windows.iter();
        assert_eq!(
            read.map(|w| (w.key.as_str(), w.used_pct, w.resets_at.is_some()))
                .collect::<Vec<_>>(),
            [
                ("gemini-5h", Some(28.0), true),
                ("gemini-weekly", Some(10.0), true),
                ("3p-5h", Some(50.0), true)
            ]
        );
    }
}
