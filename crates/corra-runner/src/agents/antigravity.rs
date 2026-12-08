use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use super::child::{JsonlChild, with_output};
use super::{AgentOut, SessionCmd, SessionCtx, mcp};

#[cfg(not(test))]
const WAKE_QUIET: Duration = Duration::from_secs(5);
#[cfg(test)]
const WAKE_QUIET: Duration = Duration::from_millis(150);
const WAKE_MID_REPLY: Duration = Duration::from_secs(120);
const WAKE_TOOL_HOLD: Duration = Duration::from_secs(30 * 60);
const BYPASS: &str = "bypassPermissions";

pub async fn run(mut ctx: SessionCtx) {
    let error = drive(&mut ctx).await.err().map(|e| format!("{e:#}"));
    if let Some(e) = &error {
        emit(
            &ctx,
            Event::Notice {
                level: NoticeLevel::Error,
                text: format!("Antigravity stopped: {e}"),
            },
        );
    }
    let _ = ctx.out.send(AgentOut::Exited { error });
}

fn emit(ctx: &SessionCtx, e: Event) {
    let _ = ctx.out.send(AgentOut::Event(e));
}

pub fn installed() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CORRA_AGY_BIN") {
        return Some(PathBuf::from(p));
    }
    let own = super::updates::Places::here(false).agy_bin();
    if own.exists() {
        return Some(own);
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join("agy"))
        .find(|p| p.is_file())
}

fn parse_rfc3339_ms(s: &str) -> Option<i64> {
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
        .env("AGY_ACP_FORCE_FILE_STORAGE", "1")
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
        agent: AgentKind::Antigravity,
        updated_at: now_ms(),
        windows,
        error: None,
        refreshable: false,
    })
}

async fn install(ctx: &SessionCtx) -> Result<PathBuf> {
    if let Some(p) = installed() {
        return Ok(p);
    }
    let places = super::updates::Places::here(false);
    let client = super::updates::client();
    let release = super::updates::agy_latest(&client, &places).await?;
    emit(
        ctx,
        Event::Notice {
            level: NoticeLevel::Info,
            text: format!(
                "Installing Antigravity CLI {} on this machine.",
                release.version
            ),
        },
    );
    super::updates::install_missing_agy(&client, &places, &release).await
}

fn env_for(cmd: &mut Command, ctx: &SessionCtx) {
    cmd.env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE")
        .env_remove("GEMINI_API_KEY")
        .env("AGY_ACP_FORCE_FILE_STORAGE", "1")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    for (k, v) in &ctx.spec.agent_env {
        cmd.env(k, v);
    }
    crate::git::apply_git_env(
        cmd,
        &ctx.hub_url,
        ctx.git_proxy.as_deref(),
        Some(ctx.spec.thread),
    );
}

fn has_key(ctx: &SessionCtx) -> bool {
    ctx.spec
        .agent_env
        .iter()
        .any(|(k, v)| k == "GEMINI_API_KEY" && !v.is_empty())
}

struct Acp {
    io: JsonlChild,
    next: u64,
    early: VecDeque<Value>,
    bypass_flag: bool,
    can_respawn: bool,
    prompt_append: Option<String>,
}

impl Acp {
    fn spawn(bin: &Path, ctx: &SessionCtx, bypass: bool) -> Result<Acp> {
        let mut cmd = Command::new(bin);
        cmd.arg("acp");
        if bypass {
            cmd.arg("--dangerously-skip-permissions");
        }
        for d in &ctx.extra_dirs {
            cmd.arg("--add-dir").arg(d);
        }
        cmd.current_dir(&ctx.cwd);
        env_for(&mut cmd, ctx);
        let rec = super::record::Recorder::open(
            ctx.spec.thread,
            json!({ "agent": "antigravity", "settings": ctx.spec.settings, "bypass": bypass }),
        );
        let io = JsonlChild::spawn(cmd, "agy acp", "antigravity", rec)?;
        Ok(Acp {
            io,
            next: 0,
            early: VecDeque::new(),
            bypass_flag: bypass,
            can_respawn: true,
            prompt_append: None,
        })
    }

    #[cfg(test)]
    fn piped(reader: super::child::Reader, writer: super::child::Writer) -> Acp {
        Acp {
            io: JsonlChild::piped(reader, writer),
            next: 0,
            early: VecDeque::new(),
            bypass_flag: false,
            can_respawn: false,
            prompt_append: None,
        }
    }

    async fn write(&mut self, v: &Value) -> Result<()> {
        self.io.write_json(v).await
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        self.next += 1;
        let id = self.next;
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        Ok(id)
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.write(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
            .await
    }

    async fn reply(&mut self, id: &Value, result: Value) -> Result<()> {
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            .await
    }

    async fn read(&mut self) -> Result<Option<Value>> {
        loop {
            let Some(line) = self.io.next_line().await? else {
                return Ok(None);
            };
            if line.trim().is_empty() {
                continue;
            }
            if let Some(r) = &mut self.io.rec {
                r.claude(&line);
            }
            match serde_json::from_str::<Value>(&line) {
                Ok(v) => return Ok(Some(v)),
                Err(_) => tracing::debug!("non-json from agy: {line}"),
            }
        }
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Result<Value, (i64, String)>> {
        self.call_filtered(method, params, |_| false).await
    }

    async fn call_filtered(
        &mut self,
        method: &str,
        params: Value,
        drop_msg: impl Fn(&Value) -> bool,
    ) -> Result<Result<Value, (i64, String)>> {
        let id = self.request(method, params).await?;
        loop {
            let Some(msg) = self.read().await? else {
                bail!("agy closed before answering {method}");
            };
            if msg["id"].as_u64() == Some(id) && msg.get("method").is_none() {
                if let Some(e) = msg.get("error") {
                    return Ok(Err((
                        e["code"].as_i64().unwrap_or(0),
                        e["message"].as_str().unwrap_or("").to_string(),
                    )));
                }
                return Ok(Ok(msg["result"].clone()));
            }
            if !drop_msg(&msg) {
                self.early.push_back(msg);
            }
        }
    }

    async fn tail(&mut self) -> String {
        self.io.stderr_tail().await
    }

    async fn wait_code(&mut self) -> Option<i32> {
        self.io.wait().await.ok().and_then(|s| s.code())
    }

    async fn kill(&mut self) {
        self.io.kill().await
    }
}

#[derive(Default)]
struct Choices {
    model: Option<(String, Vec<Choice>, String)>,
    effort: Option<(String, Vec<Choice>, String)>,
    mode: Option<(String, Vec<Choice>, String)>,
    modes: Vec<Choice>,
    mode_now: Option<String>,
    variants: Vec<Choice>,
    effort_names: HashMap<String, String>,
}

fn flat(options: &Value) -> Vec<Choice> {
    let mut out = vec![];
    for o in options.as_array().into_iter().flatten() {
        if let Some(inner) = o.get("options") {
            out.extend(flat(inner));
        } else if let Some(v) = o["value"].as_str().or(o["id"].as_str()) {
            out.push(Choice {
                id: v.to_string(),
                name: o["name"].as_str().unwrap_or(v).to_string(),
                hint: o["description"].as_str().map(String::from),
                ..Default::default()
            });
        }
    }
    out
}

impl Choices {
    fn read(&mut self, result: &Value) {
        if let Some(opts) = result["configOptions"].as_array() {
            for o in opts {
                let id = o["id"].as_str().unwrap_or_default().to_string();
                let cat = o["category"].as_str().unwrap_or_default();
                let entry = (
                    id.clone(),
                    flat(&o["options"]),
                    o["currentValue"].as_str().unwrap_or_default().to_string(),
                );
                if id == "model" || cat == "model" {
                    self.model = Some(entry);
                } else if cat == "thought_level"
                    || id.contains("thought")
                    || id.contains("thinking")
                {
                    for c in &entry.1 {
                        self.effort_names.insert(c.id.clone(), c.name.clone());
                    }
                    self.effort = Some(entry);
                } else if cat == "mode" {
                    self.mode = Some(entry);
                }
            }
        }
        if let Some(modes) = result["modes"]["availableModes"].as_array() {
            self.modes = modes
                .iter()
                .filter_map(|m| {
                    Some(Choice {
                        id: m["id"].as_str()?.to_string(),
                        name: m["name"].as_str().unwrap_or_default().to_string(),
                        hint: m["description"].as_str().map(String::from),
                        ..Default::default()
                    })
                })
                .collect();
            self.mode_now = result["modes"]["currentModeId"].as_str().map(String::from);
        }
        if let Some(list) = result["models"]["availableModels"].as_array() {
            self.variants = list
                .iter()
                .filter_map(|m| {
                    Some(Choice {
                        id: m["modelId"].as_str()?.to_string(),
                        name: m["name"].as_str().unwrap_or_default().to_string(),
                        ..Default::default()
                    })
                })
                .collect();
        }
    }

    fn efforts_of(&self, model: &str) -> Vec<Choice> {
        if let (Some((_, _, now)), Some((_, list, _))) = (&self.model, &self.effort)
            && now == model
        {
            return list.clone();
        }
        let Some(name) = self
            .model
            .as_ref()
            .and_then(|(_, l, _)| l.iter().find(|c| c.id == model))
            .map(|c| c.name.clone())
        else {
            return vec![];
        };
        let mut out: Vec<Choice> = self
            .variants
            .iter()
            .filter_map(|v| {
                let id = v.id.strip_prefix(model)?.strip_prefix('-')?;
                let label = v
                    .name
                    .strip_prefix(name.as_str())?
                    .strip_prefix(" (")?
                    .strip_suffix(')')?;
                Some(Choice {
                    id: id.to_string(),
                    name: self
                        .effort_names
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| label.to_string()),
                    ..Default::default()
                })
            })
            .collect();
        out.sort_by_key(|c| rank(&c.id).unwrap_or(usize::MAX));
        out
    }

    fn mode_list(&self) -> Vec<Choice> {
        let raw = match &self.mode {
            Some((_, list, _)) => list.clone(),
            None => self.modes.clone(),
        };
        let mut out: Vec<Choice> = raw
            .into_iter()
            .map(|mut c| {
                c.id = mode_to_corra(&c.id);
                c
            })
            .collect();
        if !out.iter().any(|c| c.id == BYPASS) {
            out.push(Choice {
                id: BYPASS.into(),
                name: "Bypass Permissions".into(),
                hint: Some("Approve all tool calls without asking.".into()),
                ..Default::default()
            });
        }
        out
    }

    fn mode_is(&mut self, now: Option<String>) -> bool {
        if let (Some(m), Some((_, _, cur))) = (&now, self.mode.as_mut()) {
            *cur = m.clone();
        }
        let changed = now != self.mode_now;
        self.mode_now = now;
        changed
    }

    fn mode_current(&self) -> Option<String> {
        match &self.mode {
            Some((_, _, now)) if !now.is_empty() => Some(now.clone()),
            _ => self.mode_now.clone(),
        }
    }

    fn mode_ids(&self) -> Vec<String> {
        match &self.mode {
            Some((_, c, _)) => c.iter().map(|c| c.id.clone()).collect(),
            None => self.modes.iter().map(|c| c.id.clone()).collect(),
        }
    }
}

fn mode_to_corra(id: &str) -> String {
    match id {
        "accept-edits" => "acceptEdits".into(),
        other => other.to_string(),
    }
}

fn mode_for(permission: &str, available: &[String]) -> Option<String> {
    if permission == BYPASS {
        return None;
    }
    if let Some(found) = available.iter().find(|a| *a == permission) {
        return Some(found.clone());
    }
    let alt = match permission {
        "acceptEdits" => Some("accept-edits"),
        "accept-edits" => Some("acceptEdits"),
        _ => None,
    }?;
    available.iter().find(|a| a.as_str() == alt).cloned()
}

const RANKS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

fn rank(id: &str) -> Option<usize> {
    RANKS.iter().position(|r| r.eq_ignore_ascii_case(id))
}

fn effort_for(effort: &str, available: &[Choice]) -> Option<String> {
    if let Some(c) = available
        .iter()
        .find(|c| c.id.eq_ignore_ascii_case(effort) || c.name.eq_ignore_ascii_case(effort))
    {
        return Some(c.id.clone());
    }
    let want = rank(effort)?;
    let ranked: Vec<(usize, &Choice)> = available
        .iter()
        .filter_map(|c| Some((rank(&c.id)?, c)))
        .collect();
    ranked
        .iter()
        .filter(|(r, _)| *r <= want)
        .max_by_key(|(r, _)| *r)
        .or_else(|| ranked.iter().min_by_key(|(r, _)| *r))
        .map(|(_, c)| c.id.clone())
}

struct Tool {
    kind: String,
    name: String,
    input: Value,
    output: String,
}

struct Ask {
    rpc: Value,
    options: Vec<Value>,
    question: bool,
    form: Option<Vec<FormField>>,
}

struct FormField {
    key: String,
    multi: bool,
    options: Vec<(String, String)>,
    other: Option<String>,
}

struct State {
    session: String,
    settings: AgentSettings,
    choices: Choices,
    bypass: bool,
    needs_respawn: bool,
    turn: Option<String>,
    last_turn: Option<String>,
    prompts: Vec<u64>,
    steers: HashMap<u64, String>,
    stop: Option<String>,
    failed: Option<String>,
    text: Option<(String, String)>,
    thought: Option<(String, String)>,
    n: u64,
    tools: HashMap<String, Tool>,
    asks: HashMap<String, Ask>,
    pending: HashMap<u64, Value>,
    held: VecDeque<(String, Vec<InputPart>)>,
    usage: Option<ContextUse>,
    wake_until: Option<tokio::time::Instant>,
    slash: Vec<String>,
    step_calls: HashSet<String>,
    warning: Option<String>,
    saw_usage: bool,
    reply_open: bool,
    turn_usage: Option<Usage>,
    turn_began: Option<tokio::time::Instant>,
}

pub fn store_dir() -> PathBuf {
    crate::files::home().join(".gemini/antigravity-cli")
}

pub fn session_files(session: &str) -> Vec<PathBuf> {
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

async fn drive(ctx: &mut SessionCtx) -> Result<()> {
    let bin = install(ctx).await?;
    let turn = mcp::CurrentTurn::default();
    let server = if ctx.spec.tools.is_empty() {
        None
    } else {
        Some(mcp::serve(
            ctx.spec.thread,
            ctx.spec.tools.clone(),
            ctx.hub.clone(),
            turn.clone(),
        )?)
    };
    let mut servers = vec![];
    if let Some(s) = &server {
        servers.push(json!({
            "name": "corra",
            "command": std::env::current_exe()?.to_string_lossy(),
            "args": ["mcp-bridge", s.path.to_string_lossy()],
            "env": [],
        }));
    }
    servers.extend(mcp::acp_shared_servers(&mcp::shared_mcp_path()));
    let start_bypass = ctx.spec.settings.permission_mode.as_deref() == Some(BYPASS);
    let mut acp = Acp::spawn(&bin, ctx, start_bypass)?;
    let result = talk(ctx, &mut acp, &bin, servers, turn).await;
    acp.kill().await;
    drop(server);
    match result {
        Ok(()) => Ok(()),
        Err(e) => {
            let tail = acp.tail().await;
            Err(anyhow!(with_output(format!("{e:#}"), &tail)))
        }
    }
}

async fn initialize_acp(acp: &mut Acp, context: Option<&str>) -> Result<()> {
    let init = acp
        .call(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
                "clientInfo": { "name": "corra", "version": env!("CARGO_PKG_VERSION") },
            }),
        )
        .await?
        .map_err(|(_, m)| anyhow!("agy didn't start: {m}"))?;
    tracing::info!(
        "agy {}",
        init["agentInfo"]["version"].as_str().unwrap_or("?")
    );
    acp.prompt_append = context
        .filter(|_| {
            init["agentCapabilities"]["_meta"]["antigravity"]["systemPrompt"]["append"] == true
        })
        .map(String::from);
    Ok(())
}

fn with_prompt_append(acp: &Acp, mut params: Value) -> Value {
    if let Some(text) = &acp.prompt_append {
        params["_meta"] = json!({ "antigravity": { "systemPrompt": { "append": text } } });
    }
    params
}

fn is_replay_update(msg: &Value) -> bool {
    if msg["method"].as_str() != Some("session/update") {
        return false;
    }
    !matches!(
        msg["params"]["update"]["sessionUpdate"].as_str(),
        Some(
            "available_commands_update"
                | "current_mode_update"
                | "config_option_update"
                | "config_options_update"
        )
    )
}

async fn reopen_session(
    acp: &mut Acp,
    id: &str,
    cwd: &str,
    servers: &[Value],
    dirs: &[String],
) -> Result<Result<Value, (i64, String)>> {
    let params = with_prompt_append(
        acp,
        json!({
            "sessionId": id,
            "cwd": cwd,
            "mcpServers": servers,
            "additionalDirectories": dirs,
        }),
    );
    match acp.call("session/resume", params.clone()).await? {
        Ok(r) => return Ok(Ok(r)),
        Err((code, msg)) if code == -32002 => return Ok(Err((code, msg))),
        Err(_) => {}
    }
    if acp.can_respawn {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    match acp.call("session/resume", params.clone()).await? {
        Ok(r) => return Ok(Ok(r)),
        Err((code, msg)) if code == -32002 => return Ok(Err((code, msg))),
        Err(_) => {}
    }
    acp.call_filtered("session/load", params, is_replay_update)
        .await
}

fn absorb_choice_updates(acp: &mut Acp, st: &mut State) {
    let mut keep = VecDeque::with_capacity(acp.early.len());
    while let Some(msg) = acp.early.pop_front() {
        if msg["method"].as_str() == Some("session/update") {
            let u = &msg["params"]["update"];
            match u["sessionUpdate"].as_str().unwrap_or("") {
                "available_commands_update" => {
                    st.slash = u["availableCommands"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|c| c["name"].as_str().map(String::from))
                        .collect();
                    continue;
                }
                "current_mode_update" => {
                    st.choices
                        .mode_is(u["currentModeId"].as_str().map(String::from));
                    continue;
                }
                "config_option_update" | "config_options_update" => {
                    st.choices.read(u);
                    continue;
                }
                _ => {}
            }
        }
        keep.push_back(msg);
    }
    acp.early = keep;
}

async fn respawn_without_bypass(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    bin: &Path,
    servers: &[Value],
    st: &mut State,
) -> Result<()> {
    st.needs_respawn = false;
    if !acp.can_respawn || !acp.bypass_flag || st.bypass || st.session.is_empty() {
        return Ok(());
    }
    acp.kill().await;
    st.pending.clear();
    *acp = Acp::spawn(bin, ctx, false)?;
    initialize_acp(acp, ctx.spec.context.as_deref()).await?;
    authenticate(ctx, acp, bin, st).await?;
    let dirs: Vec<String> = ctx
        .extra_dirs
        .iter()
        .map(|d| d.to_string_lossy().to_string())
        .collect();
    let cwd = ctx.cwd.to_string_lossy().to_string();
    match reopen_session(acp, &st.session, &cwd, servers, &dirs).await? {
        Ok(r) => {
            st.choices.read(&r);
            absorb_choice_updates(acp, st);
        }
        Err((_, m)) => {
            bail!("Antigravity couldn't reopen the session after leaving bypass mode: {m}")
        }
    }
    apply_settings(ctx, acp, st, st.settings.clone(), true).await?;
    announce(ctx, st);
    Ok(())
}

async fn talk(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    bin: &Path,
    servers: Vec<Value>,
    current: mcp::CurrentTurn,
) -> Result<()> {
    initialize_acp(acp, ctx.spec.context.as_deref()).await?;
    let mut st = State {
        session: String::new(),
        settings: ctx.spec.settings.clone(),
        choices: Choices::default(),
        bypass: ctx.spec.settings.permission_mode.as_deref() == Some(BYPASS),
        needs_respawn: false,
        turn: None,
        last_turn: None,
        prompts: vec![],
        steers: HashMap::new(),
        stop: None,
        failed: None,
        text: None,
        thought: None,
        n: 0,
        tools: HashMap::new(),
        asks: HashMap::new(),
        pending: HashMap::new(),
        held: VecDeque::new(),
        usage: None,
        wake_until: None,
        slash: vec![],
        step_calls: HashSet::new(),
        warning: None,
        saw_usage: false,
        reply_open: false,
        turn_usage: None,
        turn_began: None,
    };
    let initial = ctx.initial.take();
    if let Some(input) = &initial {
        start_turn(
            ctx,
            &mut st,
            uuid::Uuid::now_v7().to_string(),
            input.clone(),
        );
        *current.lock().unwrap() = st.turn.clone();
    } else {
        let _ = ctx.out.send(AgentOut::Status(ThreadStatus::Idle));
    }
    authenticate(ctx, acp, bin, &mut st).await?;
    open_session(ctx, acp, &mut st, &servers).await?;
    apply_settings(ctx, acp, &mut st, ctx.spec.settings.clone(), true).await?;
    announce(ctx, &st);
    while let Some(msg) = acp.early.pop_front() {
        on_message(ctx, acp, bin, &servers, &mut st, msg).await?;
    }
    if let Some(input) = initial {
        prompt(acp, &mut st, &input).await?;
    } else if st.turn.is_none()
        && let Some((id, input)) = st.held.pop_front()
    {
        start_turn(ctx, &mut st, id, input.clone());
        prompt(acp, &mut st, &input).await?;
    }
    loop {
        *current.lock().unwrap() = st.turn.clone().or_else(|| st.last_turn.clone());
        let quiet = st.wake_until;
        tokio::select! {
            biased;
            msg = acp.read() => {
                let Some(msg) = msg? else {
                    let code = acp.wait_code().await;
                    drop_held(ctx, &mut st);
                    finish_turn(ctx, &mut st, TurnOutcome::Failed, Some(format!("agy exited ({})", code.map(|c| c.to_string()).unwrap_or_else(|| "killed".into()))));
                    bail!("agy exited");
                };
                on_message(ctx, acp, bin, &servers, &mut st, msg).await?;
            }
            cmd = ctx.cmds.recv() => {
                let Some(cmd) = cmd else { return Ok(()); };
                if let Some(r) = &mut acp.io.rec {
                    r.app(&cmd, false);
                }
                if !on_command(ctx, acp, bin, &servers, &mut st, cmd).await? {
                    return Ok(());
                }
            }
            _ = async { tokio::time::sleep_until(quiet.unwrap()).await }, if quiet.is_some() => {
                st.wake_until = None;
                if st.prompts.is_empty() && st.turn.is_some() {
                    finish_turn(ctx, &mut st, TurnOutcome::Completed, None);
                    idle(ctx, &st);
                    if st.needs_respawn {
                        respawn_without_bypass(ctx, acp, bin, &servers, &mut st).await?;
                    }
                }
            }
        }
    }
}

async fn authenticate(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    bin: &Path,
    st: &mut State,
) -> Result<()> {
    let method = if has_key(ctx) {
        "gemini-api-key"
    } else {
        "oauth-personal"
    };
    loop {
        match acp
            .call("authenticate", json!({ "methodId": method }))
            .await?
        {
            Ok(_) => return Ok(()),
            Err((code, msg)) if method == "gemini-api-key" => {
                bail!("Antigravity didn't take the Gemini API key ({code}): {msg}")
            }
            Err(_) => {
                if !sign_in(ctx, bin, st).await? {
                    bail!("Antigravity needs a Google sign-in on this machine");
                }
            }
        }
    }
}

async fn sign_in(ctx: &mut SessionCtx, bin: &Path, st: &mut State) -> Result<bool> {
    let mut cmd = Command::new(bin);
    cmd.args(["acp", "--login"])
        .current_dir(&ctx.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    env_for(&mut cmd, ctx);
    let mut child = cmd.spawn().context("starting agy acp --login")?;
    let mut stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
    let mut out = BufReader::new(child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?).lines();
    let url = tokio::time::timeout(Duration::from_secs(60), async {
        while let Ok(Some(l)) = out.next_line().await {
            if let Some(u) = l.split_whitespace().find(|w| w.starts_with("https://")) {
                return Some(u.to_string());
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
    .ok_or_else(|| anyhow!("agy didn't print a sign-in link"))?;
    let turn = match &st.turn {
        Some(t) => t.clone(),
        None => {
            start_wake(ctx, st, Some("Antigravity needs you to sign in.".into()));
            st.turn.clone().unwrap()
        }
    };
    let request = format!("signin-{}", uuid::Uuid::now_v7());
    emit(
        ctx,
        Event::Request {
            id: request.clone(),
            turn,
            request: AgentRequest::HubAction {
                action: "agent.sign_in".into(),
                input: json!({ "agent": "Antigravity", "url": url }),
            },
        },
    );
    let _ = ctx.out.send(AgentOut::Status(ThreadStatus::Waiting));
    loop {
        let Some(cmd) = ctx.cmds.recv().await else {
            return Ok(false);
        };
        match cmd {
            SessionCmd::SignIn { request: r, code } if r == request => {
                stdin
                    .write_all(format!("{}\n", code.trim()).as_bytes())
                    .await?;
                stdin.flush().await?;
                let status = tokio::time::timeout(Duration::from_secs(90), child.wait()).await;
                let _ = ctx.out.send(AgentOut::Status(ThreadStatus::Running));
                let mut err = String::new();
                if let Some(mut e) = child.stderr.take() {
                    let _ =
                        tokio::time::timeout(Duration::from_secs(2), e.read_to_string(&mut err))
                            .await;
                }
                return match status {
                    Ok(Ok(s)) if s.success() => {
                        emit(
                            ctx,
                            Event::Notice {
                                level: NoticeLevel::Info,
                                text: "Signed in to Antigravity on this machine.".into(),
                            },
                        );
                        Ok(true)
                    }
                    _ => {
                        let _ = child.kill().await;
                        emit(
                            ctx,
                            Event::Notice {
                                level: NoticeLevel::Warning,
                                text: format!(
                                    "That sign-in didn't work{}. Try again with a new link.",
                                    err.lines()
                                        .last()
                                        .map(|l| l.trim().trim_end_matches('.'))
                                        .filter(|l| !l.is_empty())
                                        .map(|l| format!(": {l}"))
                                        .unwrap_or_default()
                                ),
                            },
                        );
                        Box::pin(sign_in(ctx, bin, st)).await
                    }
                };
            }
            SessionCmd::Respond {
                request: r,
                response,
            } if r == request && !matches!(response, RequestResponse::Allow { .. }) => {
                let _ = child.kill().await;
                emit(
                    ctx,
                    Event::RequestResolved {
                        id: request,
                        response,
                    },
                );
                drop_held(ctx, st);
                finish_turn(ctx, st, TurnOutcome::Interrupted, None);
                return Ok(false);
            }
            SessionCmd::Interrupt | SessionCmd::Stop => {
                let _ = child.kill().await;
                emit(
                    ctx,
                    Event::RequestResolved {
                        id: request,
                        response: RequestResponse::Cancelled,
                    },
                );
                drop_held(ctx, st);
                finish_turn(ctx, st, TurnOutcome::Interrupted, None);
                return Ok(false);
            }
            SessionCmd::Send { input, .. } => hold(ctx, st, input),
            SessionCmd::Settings(s) => st.settings.merge(&s),
            _ => {}
        }
    }
}

async fn open_session(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    servers: &[Value],
) -> Result<()> {
    let dirs: Vec<String> = ctx
        .extra_dirs
        .iter()
        .map(|d| d.to_string_lossy().to_string())
        .collect();
    let cwd = ctx.cwd.to_string_lossy().to_string();
    if let Some(id) = &ctx.spec.resume_session {
        match reopen_session(acp, id, &cwd, servers, &dirs).await? {
            Ok(r) => {
                st.session = id.clone();
                st.choices.read(&r);
                absorb_choice_updates(acp, st);
                return Ok(());
            }
            Err((_, m)) => emit(
                ctx,
                Event::Notice {
                    level: NoticeLevel::Warning,
                    text: format!(
                        "Antigravity couldn't reopen this conversation ({m}), so it starts a new one."
                    ),
                },
            ),
        }
    }
    let r = acp
        .call(
            "session/new",
            with_prompt_append(
                acp,
                json!({ "cwd": cwd, "mcpServers": servers, "additionalDirectories": dirs }),
            ),
        )
        .await?
        .map_err(|(_, m)| anyhow!("Antigravity didn't open a conversation: {m}"))?;
    st.session = r["sessionId"].as_str().unwrap_or_default().to_string();
    if st.session.is_empty() {
        bail!("Antigravity opened a conversation without an id");
    }
    st.choices.read(&r);
    absorb_choice_updates(acp, st);
    Ok(())
}

fn announce(ctx: &SessionCtx, st: &State) {
    let pick = |c: &Option<(String, Vec<Choice>, String)>| {
        c.as_ref().map(|(_, l, _)| l.clone()).unwrap_or_default()
    };
    let models = pick(&st.choices.model)
        .into_iter()
        .map(|c| {
            let efforts = st.choices.efforts_of(&c.id);
            Choice {
                efforts: (!efforts.is_empty()).then_some(efforts),
                ..c
            }
        })
        .collect();
    emit(
        ctx,
        Event::Session {
            session_id: st.session.clone(),
            model: st
                .choices
                .model
                .as_ref()
                .map(|(_, _, v)| v.clone())
                .filter(|v| !v.is_empty()),
            cwd: ctx.cwd.to_string_lossy().to_string(),
            tools: vec![],
            slash_commands: st.slash.clone(),
            permission_mode: if st.bypass {
                Some(BYPASS.into())
            } else {
                st.choices.mode_current().map(|m| mode_to_corra(&m))
            },
            models,
            efforts: pick(&st.choices.effort),
            modes: st.choices.mode_list(),
        },
    );
}

async fn set_option(acp: &mut Acp, st: &mut State, config: &str, value: &str) -> Result<()> {
    let id = acp
        .request(
            "session/set_config_option",
            json!({ "sessionId": st.session, "configId": config, "value": value }),
        )
        .await?;
    st.pending.insert(id, json!({ "config": config }));
    Ok(())
}

async fn set_option_wait(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    config: &str,
    value: &str,
    first: bool,
) -> Result<bool> {
    match acp
        .call(
            "session/set_config_option",
            json!({ "sessionId": st.session, "configId": config, "value": value }),
        )
        .await?
    {
        Ok(r) => {
            st.choices.read(&r);
            absorb_choice_updates(acp, st);
            Ok(true)
        }
        Err((_, m)) => {
            if first {
                tracing::warn!("agy didn't set {config} to {value}: {m}");
            } else {
                emit(
                    ctx,
                    Event::Notice {
                        level: NoticeLevel::Warning,
                        text: format!("Antigravity didn't change {config}: {m}"),
                    },
                );
            }
            Ok(false)
        }
    }
}

async fn apply_settings(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    s: AgentSettings,
    first: bool,
) -> Result<()> {
    let await_reply = first || st.turn.is_none();
    let mut changed = AgentSettings::default();
    let mut switched = None;
    if let (Some(m), Some((id, list, now))) = (&s.model, st.choices.model.clone())
        && (first || Some(m) != st.settings.model.as_ref())
        && m != &now
        && list.iter().any(|c| &c.id == m)
    {
        let ok = if await_reply {
            set_option_wait(ctx, acp, st, &id, m, first).await?
        } else {
            set_option(acp, st, &id, m).await?;
            true
        };
        if ok {
            changed.model = Some(m.clone());
            switched = Some(m.clone());
        }
    }
    if let (Some(e), Some((id, list, now))) = (&s.effort, st.choices.effort.clone()) {
        let effort_refreshed = switched.as_deref().is_some_and(|m| {
            st.choices
                .model
                .as_ref()
                .is_some_and(|(_, _, cur)| cur == m)
        });
        let list = match &switched {
            Some(m) if !effort_refreshed => st.choices.efforts_of(m),
            _ => list,
        };
        let needs_effort = if effort_refreshed {
            true
        } else {
            first || switched.is_some() || Some(e) != st.settings.effort.as_ref()
        };
        if needs_effort
            && let Some(v) = effort_for(e, &list)
            && ((!effort_refreshed && switched.is_some()) || v != now)
        {
            let ok = if await_reply {
                set_option_wait(ctx, acp, st, &id, &v, first).await?
            } else {
                set_option(acp, st, &id, &v).await?;
                true
            };
            if ok {
                changed.effort = Some(e.clone());
            }
        }
    }
    let mut mode_changed = false;
    if let Some(p) = &s.permission_mode {
        let norm = mode_to_corra(p);
        let cur = st.settings.permission_mode.as_deref().map(mode_to_corra);
        if norm == BYPASS {
            if first || !st.bypass {
                st.bypass = true;
                st.needs_respawn = false;
                if st.choices.mode_current().as_deref() == Some("plan") {
                    let target = mode_for("acceptEdits", &st.choices.mode_ids())
                        .or_else(|| mode_for("default", &st.choices.mode_ids()));
                    if let Some(mode) = target {
                        set_acp_mode(ctx, acp, st, &mode, await_reply, first).await?;
                    }
                }
                if !first {
                    let open_tools: Vec<String> = st
                        .asks
                        .iter()
                        .filter(|(_, a)| !a.question)
                        .map(|(id, _)| id.clone())
                        .collect();
                    for id in open_tools {
                        answer(ctx, acp, st, &id, RequestResponse::Allow { always: true }).await?;
                    }
                }
                changed.permission_mode = Some(BYPASS.into());
                mode_changed = true;
            }
        } else if first || st.bypass || cur.as_deref() != Some(norm.as_str()) {
            let was_bypass = st.bypass;
            if was_bypass {
                st.bypass = false;
                if acp.bypass_flag {
                    st.needs_respawn = true;
                }
            }
            if let Some(mode) = mode_for(&norm, &st.choices.mode_ids()) {
                if set_acp_mode(ctx, acp, st, &mode, await_reply, first).await? {
                    changed.permission_mode = Some(norm);
                    mode_changed = true;
                }
            } else if was_bypass {
                changed.permission_mode = st.choices.mode_current().map(|m| mode_to_corra(&m));
                mode_changed = true;
            }
        }
    }
    let mut normalized = s;
    if let Some(p) = normalized.permission_mode.take() {
        normalized.permission_mode = Some(mode_to_corra(&p));
    }
    st.settings.merge(&normalized);
    if !first && changed != AgentSettings::default() {
        emit(ctx, Event::SettingsChanged { settings: changed });
        if mode_changed {
            announce(ctx, st);
        }
    }
    Ok(())
}

async fn set_acp_mode(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    mode: &str,
    await_reply: bool,
    first: bool,
) -> Result<bool> {
    match st.choices.mode.clone() {
        Some((id, _, now)) if now != mode => {
            if await_reply {
                let ok = set_option_wait(ctx, acp, st, &id, mode, first).await?;
                if ok {
                    st.choices.mode_is(Some(mode.to_string()));
                }
                Ok(ok)
            } else {
                set_option(acp, st, &id, mode).await?;
                Ok(true)
            }
        }
        None if st.choices.mode_now.as_deref() != Some(mode) => {
            if await_reply {
                match acp
                    .call(
                        "session/set_mode",
                        json!({ "sessionId": st.session, "modeId": mode }),
                    )
                    .await?
                {
                    Ok(r) => {
                        st.choices.read(&r);
                        absorb_choice_updates(acp, st);
                        st.choices.mode_is(Some(mode.to_string()));
                        Ok(true)
                    }
                    Err((_, m)) => {
                        if first {
                            tracing::warn!("agy didn't set mode to {mode}: {m}");
                        } else {
                            emit(
                                ctx,
                                Event::Notice {
                                    level: NoticeLevel::Warning,
                                    text: format!("Antigravity didn't change mode: {m}"),
                                },
                            );
                        }
                        Ok(false)
                    }
                }
            } else {
                let rid = acp
                    .request(
                        "session/set_mode",
                        json!({ "sessionId": st.session, "modeId": mode }),
                    )
                    .await?;
                st.pending.insert(rid, json!({ "mode": mode }));
                Ok(true)
            }
        }
        _ => Ok(true),
    }
}

fn content(input: &[InputPart]) -> Vec<Value> {
    input
        .iter()
        .map(|p| match p {
            InputPart::Text { text } => json!({ "type": "text", "text": text }),
            InputPart::Image { media_type, data } => {
                json!({ "type": "image", "mimeType": media_type, "data": data })
            }
            InputPart::File {
                name, path, size, ..
            } => {
                json!({ "type": "text", "text": format!("Attached file {name} ({size} bytes): {path}") })
            }
        })
        .collect()
}

async fn prompt(acp: &mut Acp, st: &mut State, input: &[InputPart]) -> Result<u64> {
    let id = acp
        .request(
            "session/prompt",
            json!({ "sessionId": st.session, "prompt": content(input) }),
        )
        .await?;
    st.prompts.push(id);
    st.wake_until = None;
    Ok(id)
}

fn start_turn(ctx: &SessionCtx, st: &mut State, turn: String, input: Vec<InputPart>) {
    emit(
        ctx,
        Event::TurnStarted {
            turn: turn.clone(),
            input: input.clone(),
            settings: st.settings.clone(),
            cause: None,
        },
    );
    emit(
        ctx,
        Event::ItemCompleted {
            turn: turn.clone(),
            item: Item {
                id: format!("{turn}:input"),
                parent: None,
                body: ItemBody::UserMessage { content: input },
            },
        },
    );
    st.last_turn = Some(turn.clone());
    st.turn = Some(turn);
    st.turn_began = Some(tokio::time::Instant::now());
    st.stop = None;
    st.failed = None;
    let _ = ctx.out.send(AgentOut::Status(ThreadStatus::Running));
}

fn start_wake(ctx: &SessionCtx, st: &mut State, cause: Option<String>) {
    let turn = format!("t{}-{}", now_ms(), st.n);
    st.n += 1;
    emit(
        ctx,
        Event::TurnStarted {
            turn: turn.clone(),
            input: vec![],
            settings: st.settings.clone(),
            cause,
        },
    );
    st.last_turn = Some(turn.clone());
    st.turn = Some(turn);
    st.turn_began = Some(tokio::time::Instant::now());
    st.stop = None;
    st.failed = None;
    let _ = ctx.out.send(AgentOut::Status(ThreadStatus::Running));
}

fn current(ctx: &SessionCtx, st: &mut State) -> String {
    if st.turn.is_none() {
        start_wake(ctx, st, Some("Continued on its own.".into()));
    }
    st.reply_open = true;
    rearm_wake(st);
    st.turn.clone().unwrap()
}

fn rearm_wake(st: &mut State) {
    if st.turn.is_none() || !st.prompts.is_empty() {
        return;
    }
    if !st.asks.is_empty() {
        st.wake_until = None;
        return;
    }
    let wait = if !st.tools.is_empty() {
        WAKE_TOOL_HOLD
    } else if st.saw_usage && st.reply_open {
        WAKE_MID_REPLY
    } else {
        WAKE_QUIET
    };
    st.wake_until = Some(tokio::time::Instant::now() + wait);
}

fn close_text(ctx: &SessionCtx, st: &mut State) {
    close_slot(ctx, st, false);
    close_slot(ctx, st, true);
}

fn close_slot(ctx: &SessionCtx, st: &mut State, thought: bool) {
    let Some(turn) = st.turn.clone().or_else(|| st.last_turn.clone()) else {
        return;
    };
    let slot = if thought {
        &mut st.thought
    } else {
        &mut st.text
    };
    let Some((id, text)) = slot.take() else {
        return;
    };
    if !thought {
        st.warning = text
            .lines()
            .map(str::trim)
            .rfind(|l| !l.is_empty())
            .filter(|l| l.starts_with('⚠'))
            .map(String::from);
    }
    let body = if thought {
        ItemBody::Reasoning { text }
    } else {
        ItemBody::AgentMessage { text }
    };
    emit(
        ctx,
        Event::ItemCompleted {
            turn,
            item: Item {
                id,
                parent: None,
                body,
            },
        },
    );
}

fn finish_turn(ctx: &SessionCtx, st: &mut State, outcome: TurnOutcome, error: Option<String>) {
    close_text(ctx, st);
    let Some(turn) = st.turn.take() else {
        return;
    };
    let limit = st
        .warning
        .take()
        .and_then(|w| quota_reached(&w, now_ms()))
        .filter(|_| outcome == TurnOutcome::Completed);
    let (outcome, error, resets_at) = match limit {
        Some((text, resets_at)) => (TurnOutcome::Failed, Some(text), resets_at),
        None => (outcome, error, None),
    };
    let usage = turn_usage(st);
    st.reply_open = false;
    for (id, t) in st.tools.drain() {
        emit(
            ctx,
            Event::ItemCompleted {
                turn: turn.clone(),
                item: Item {
                    id,
                    parent: None,
                    body: ItemBody::ToolCall {
                        name: t.name,
                        input: t.input,
                        output: (!t.output.is_empty()).then(|| ToolOutput {
                            text: t.output,
                            is_error: false,
                            images: vec![],
                            deferred: None,
                        }),
                        status: if outcome == TurnOutcome::Completed {
                            ToolStatus::Completed
                        } else {
                            ToolStatus::Failed
                        },
                    },
                },
            },
        );
    }
    emit(
        ctx,
        Event::TurnCompleted {
            turn,
            outcome,
            usage: Some(usage),
            error,
            anchor: None,
            resets_at,
        },
    );
    st.wake_until = None;
}

fn turn_usage(st: &mut State) -> Usage {
    let mut usage = st.turn_usage.take().unwrap_or_default();
    usage.duration_ms = st
        .turn_began
        .take()
        .map(|at| at.elapsed().as_millis() as u64);
    let model = st
        .choices
        .model
        .as_ref()
        .map(|(_, _, now)| now.clone())
        .filter(|m| !m.is_empty())
        .or_else(|| st.settings.model.clone());
    if let Some(model) = model {
        usage.models = vec![ModelUsage {
            model,
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cache_read_tokens,
            cache_write_tokens: usage.cache_write_tokens,
            cost_usd: None,
        }];
    }
    usage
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

fn show_message(ctx: &SessionCtx, turn: &str, id: &str, input: &[InputPart]) {
    emit(
        ctx,
        Event::ItemCompleted {
            turn: turn.to_string(),
            item: Item {
                id: format!("{id}:input"),
                parent: None,
                body: ItemBody::UserMessage {
                    content: input.to_vec(),
                },
            },
        },
    );
}

fn hold(ctx: &SessionCtx, st: &mut State, input: Vec<InputPart>) {
    let id = uuid::Uuid::now_v7().to_string();
    if let Some(turn) = st.turn.clone() {
        close_text(ctx, st);
        show_message(ctx, &turn, &id, &input);
    }
    st.held.push_back((id, input));
}

fn drop_held(ctx: &SessionCtx, st: &mut State) {
    for (id, _) in st.held.drain(..) {
        emit(
            ctx,
            Event::Unread {
                item: format!("{id}:input"),
            },
        );
    }
}

fn idle(ctx: &SessionCtx, st: &State) {
    let status = if st.failed.is_some() {
        ThreadStatus::Error
    } else {
        ThreadStatus::Idle
    };
    let _ = ctx.out.send(AgentOut::Status(status));
}

async fn on_command(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    bin: &Path,
    servers: &[Value],
    st: &mut State,
    cmd: SessionCmd,
) -> Result<bool> {
    match cmd {
        SessionCmd::Send { input, settings } => {
            if let Some(s) = settings {
                apply_settings(ctx, acp, st, s, false).await?;
                if st.needs_respawn && st.turn.is_none() {
                    respawn_without_bypass(ctx, acp, bin, servers, st).await?;
                }
                while let Some(msg) = acp.early.pop_front() {
                    on_message(ctx, acp, bin, servers, st, msg).await?;
                }
            }
            match st.turn.clone() {
                None => {
                    start_turn(ctx, st, uuid::Uuid::now_v7().to_string(), input.clone());
                    prompt(acp, st, &input).await?;
                }
                Some(_) if !st.asks.is_empty() => hold(ctx, st, input),
                Some(running) => {
                    close_text(ctx, st);
                    let item = uuid::Uuid::now_v7().to_string();
                    show_message(ctx, &running, &item, &input);
                    let rpc = prompt(acp, st, &input).await?;
                    st.steers.insert(rpc, item);
                }
            }
        }
        SessionCmd::Interrupt => {
            acp.notify("session/cancel", json!({ "sessionId": st.session }))
                .await?;
            drop_held(ctx, st);
            let open: Vec<String> = st.asks.keys().cloned().collect();
            for id in open {
                answer(ctx, acp, st, &id, RequestResponse::Cancelled).await?;
            }
            if st.prompts.is_empty() && st.turn.is_some() {
                finish_turn(ctx, st, TurnOutcome::Interrupted, None);
                idle(ctx, st);
                if st.needs_respawn {
                    respawn_without_bypass(ctx, acp, bin, servers, st).await?;
                }
            }
        }
        SessionCmd::Respond { request, response } => {
            answer(ctx, acp, st, &request, response).await?
        }
        SessionCmd::Settings(s) => {
            apply_settings(ctx, acp, st, s, false).await?;
            if st.needs_respawn && st.turn.is_none() {
                respawn_without_bypass(ctx, acp, bin, servers, st).await?;
            }
            while let Some(msg) = acp.early.pop_front() {
                on_message(ctx, acp, bin, servers, st, msg).await?;
            }
        }
        SessionCmd::Stop => {
            drop_held(ctx, st);
            finish_turn(ctx, st, TurnOutcome::Interrupted, None);
            return Ok(false);
        }
        SessionCmd::StopTask { .. } | SessionCmd::SignIn { .. } => {}
    }
    Ok(true)
}

async fn answer(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    request: &str,
    response: RequestResponse,
) -> Result<()> {
    let Some(ask) = st.asks.remove(request) else {
        return Ok(());
    };
    if let Some(fields) = &ask.form {
        let reply = match &response {
            RequestResponse::Answers { answers } => {
                json!({ "action": "accept", "content": form_content(fields, answers) })
            }
            _ => json!({ "action": "cancel" }),
        };
        acp.reply(&ask.rpc, reply).await?;
        return resolved(ctx, acp, st, request, response).await;
    }
    let pick = |kinds: &[&str]| {
        kinds.iter().find_map(|k| {
            ask.options
                .iter()
                .find(|o| o["kind"] == *k)
                .and_then(|o| o["optionId"].as_str())
                .map(String::from)
        })
    };
    let chosen = match &response {
        RequestResponse::Allow { always } if *always => pick(&["allow_always", "allow_once"]),
        RequestResponse::Allow { .. } => pick(&["allow_once", "allow_always"]),
        RequestResponse::Deny { .. } => pick(&["reject_once", "reject_always"]),
        RequestResponse::Answers { answers } if ask.question => {
            answers.first().and_then(|a| a.first()).and_then(|label| {
                ask.options
                    .iter()
                    .find(|o| o["name"].as_str() == Some(label.as_str()))
                    .and_then(|o| o["optionId"].as_str())
                    .map(String::from)
            })
        }
        _ => None,
    };
    let outcome = match chosen {
        Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    };
    acp.reply(&ask.rpc, outcome).await?;
    resolved(ctx, acp, st, request, response).await
}

async fn resolved(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    request: &str,
    response: RequestResponse,
) -> Result<()> {
    emit(
        ctx,
        Event::RequestResolved {
            id: request.to_string(),
            response,
        },
    );
    if st.asks.is_empty() {
        if st.turn.is_some() {
            let _ = ctx.out.send(AgentOut::Status(ThreadStatus::Running));
        }
        while let Some((item, input)) = st.held.pop_front() {
            let rpc = prompt(acp, st, &input).await?;
            st.steers.insert(rpc, item);
        }
    }
    Ok(())
}

fn tool_name(kind: &str, call: &Value) -> String {
    match kind {
        "execute" => "Bash".into(),
        "read" => "Read".into(),
        "edit" => "Edit".into(),
        "delete" => "Delete".into(),
        "move" => "Move".into(),
        "search" => "Grep".into(),
        "fetch" => "WebFetch".into(),
        "think" => "Think".into(),
        "switch_mode" => "SwitchMode".into(),
        _ => call["title"]
            .as_str()
            .filter(|t| !t.is_empty())
            .unwrap_or("Tool")
            .to_string(),
    }
}

fn tool_input(kind: &str, call: &Value) -> Value {
    let mut input = match &call["rawInput"] {
        Value::Object(o) => Value::Object(o.clone()),
        _ => json!({}),
    };
    let title = call["title"].as_str().filter(|t| !t.is_empty());
    if let Some(t) = title {
        input["title"] = json!(t);
    }
    let loc_path = call["locations"][0]["path"]
        .as_str()
        .filter(|p| !p.is_empty());
    if let Some(p) = loc_path {
        input["path"] = json!(p);
    }
    match kind {
        "execute" => {
            let cmd = input["command"]
                .as_str()
                .or_else(|| input["CommandLine"].as_str())
                .or(title)
                .map(String::from);
            if let Some(c) = cmd {
                if let Some(t) = title
                    && t != c
                    && input["description"].is_null()
                {
                    input["description"] = json!(t);
                }
                input["command"] = json!(c);
            }
        }
        "read" | "edit" | "delete" | "move" => {
            let fp = input["file_path"]
                .as_str()
                .or(loc_path)
                .or_else(|| input["path"].as_str())
                .or_else(|| input["Path"].as_str())
                .or_else(|| input["AbsolutePath"].as_str())
                .or_else(|| input["TargetFile"].as_str())
                .or(title)
                .map(String::from);
            if let Some(fp) = fp {
                input["file_path"] = json!(fp);
            }
            if input["old_string"].is_null()
                && let Some(old) = input["TargetContent"].as_str().map(String::from)
            {
                input["old_string"] = json!(old);
            }
            if input["new_string"].is_null()
                && let Some(new) = input["ReplacementContent"].as_str().map(String::from)
            {
                input["new_string"] = json!(new);
            }
        }
        "search" => {
            let pat = input["pattern"]
                .as_str()
                .or_else(|| input["query"].as_str())
                .or_else(|| input["Query"].as_str())
                .or(title)
                .map(String::from);
            if let Some(pat) = pat {
                input["pattern"] = json!(pat);
            }
        }
        "fetch" => {
            let url = input["url"]
                .as_str()
                .or_else(|| input["Url"].as_str())
                .or(title)
                .map(String::from);
            if let Some(url) = url {
                input["url"] = json!(url);
            }
        }
        _ => {}
    }
    if input["description"].is_null() {
        let body = output_text(call);
        if !body.is_empty() && Some(body.as_str()) != title {
            input["description"] = json!(body);
        }
    }
    input
}

fn output_text(update: &Value) -> String {
    let mut out = vec![];
    for c in update["content"].as_array().into_iter().flatten() {
        match c["type"].as_str() {
            Some("content") => {
                if let Some(t) = c["content"]["text"].as_str() {
                    out.push(t.to_string());
                }
            }
            Some("diff") => out.push(format!(
                "Changed {}",
                c["path"].as_str().unwrap_or("a file")
            )),
            _ => {}
        }
    }
    if out.is_empty()
        && let Some(raw) = update.get("rawOutput").filter(|v| !v.is_null())
    {
        out.push(match raw {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        });
    }
    out.join("\n")
}

async fn on_message(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    bin: &Path,
    servers: &[Value],
    st: &mut State,
    msg: Value,
) -> Result<()> {
    let method = msg["method"].as_str().map(String::from);
    match (method.as_deref(), msg.get("id").filter(|v| !v.is_null())) {
        (Some("session/update"), _) => on_update(ctx, st, &msg["params"]["update"]),
        (Some("session/request_permission"), Some(id)) => {
            on_permission(ctx, acp, st, id.clone(), &msg["params"]).await?;
        }
        (Some("elicitation/create"), Some(id)) if form_fields(&msg["params"]).is_some() => {
            on_form(ctx, st, id.clone(), &msg["params"]);
        }
        (Some("elicitation/create"), Some(id)) => {
            acp.reply(id, json!({ "action": "decline" })).await?;
            emit(
                ctx,
                Event::Notice {
                    level: NoticeLevel::Info,
                    text: format!(
                        "Antigravity asked something corra can't show yet: {}",
                        msg["params"]["message"].as_str().unwrap_or("")
                    ),
                },
            );
        }
        (Some(other), Some(id)) => {
            acp.write(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("corra doesn't handle {other}") } }))
                .await?;
        }
        (Some(_), None) => {}
        (None, Some(id)) => {
            let Some(id) = id.as_u64() else {
                return Ok(());
            };
            if let Some(pos) = st.prompts.iter().position(|p| *p == id) {
                st.prompts.remove(pos);
                let steer = st.steers.remove(&id);
                if let Some(e) = msg.get("error") {
                    let text = e["message"]
                        .as_str()
                        .unwrap_or("the prompt failed")
                        .to_string();
                    if let Some(item) = steer {
                        emit(
                            ctx,
                            Event::Unread {
                                item: format!("{item}:input"),
                            },
                        );
                    }
                    if st.prompts.is_empty() {
                        st.failed = Some(text);
                    } else {
                        emit(
                            ctx,
                            Event::Notice {
                                level: NoticeLevel::Warning,
                                text: format!("Antigravity didn't take a message: {text}"),
                            },
                        );
                    }
                } else if let Some(r) = msg["result"]["stopReason"].as_str() {
                    st.stop = Some(r.to_string());
                }
                if let Some(u) = msg["result"]["usage"].as_object() {
                    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
                    let total = st.turn_usage.get_or_insert_default();
                    total.input_tokens += n("inputTokens");
                    total.output_tokens += n("outputTokens");
                    total.cache_read_tokens += n("cachedReadTokens");
                    total.cache_write_tokens += n("cachedWriteTokens");
                }
                if st.prompts.is_empty() && st.asks.is_empty() {
                    let (outcome, error) = match (st.stop.as_deref(), st.failed.clone()) {
                        (_, Some(e)) => (TurnOutcome::Failed, Some(e)),
                        (Some("cancelled"), _) => (TurnOutcome::Interrupted, None),
                        (Some("refusal"), _) => (
                            TurnOutcome::Failed,
                            Some(
                                "Antigravity refused or ran out of quota for this request.".into(),
                            ),
                        ),
                        (Some("max_tokens"), _) => (
                            TurnOutcome::Failed,
                            Some("Antigravity hit its output limit.".into()),
                        ),
                        _ => (TurnOutcome::Completed, None),
                    };
                    finish_turn(ctx, st, outcome, error);
                    idle(ctx, st);
                    st.failed = None;
                    if st.needs_respawn {
                        respawn_without_bypass(ctx, acp, bin, servers, st).await?;
                    }
                    if let Some((id, next)) = st.held.pop_front() {
                        start_turn(ctx, st, id, next.clone());
                        prompt(acp, st, &next).await?;
                    }
                }
            } else if let Some(what) = st.pending.remove(&id) {
                if let Some(e) = msg.get("error") {
                    emit(
                        ctx,
                        Event::Notice {
                            level: NoticeLevel::Warning,
                            text: format!(
                                "Antigravity didn't change {what}: {}",
                                e["message"].as_str().unwrap_or("")
                            ),
                        },
                    );
                } else {
                    st.choices.read(&msg["result"]);
                    if let Some(m) = what["mode"].as_str() {
                        st.choices.mode_is(Some(m.to_string()));
                    }
                }
            }
        }
        (None, None) => {}
    }
    Ok(())
}

fn on_update(ctx: &SessionCtx, st: &mut State, u: &Value) {
    match u["sessionUpdate"].as_str().unwrap_or("") {
        "agent_message_chunk" | "agent_thought_chunk" => {
            let Some(text) = u["content"]["text"].as_str() else {
                return;
            };
            let thought = u["sessionUpdate"] == "agent_thought_chunk";
            close_slot(ctx, st, !thought);
            let turn = current(ctx, st);
            let slot = if thought {
                &mut st.thought
            } else {
                &mut st.text
            };
            if slot.is_none() {
                st.n += 1;
                let id = format!("{turn}:{}{}", if thought { "r" } else { "m" }, st.n);
                let slot = if thought {
                    &mut st.thought
                } else {
                    &mut st.text
                };
                *slot = Some((id, String::new()));
            }
            let slot = if thought {
                &mut st.thought
            } else {
                &mut st.text
            };
            let (id, acc) = slot.as_mut().unwrap();
            acc.push_str(text);
            let _ = ctx.out.send(AgentOut::Delta {
                turn,
                item: id.clone(),
                parent: None,
                delta: if thought {
                    Delta::Reasoning {
                        text: text.to_string(),
                    }
                } else {
                    Delta::Text {
                        text: text.to_string(),
                    }
                },
            });
        }
        "tool_call" | "tool_call_update"
            if is_steps(u)
                || u["toolCallId"]
                    .as_str()
                    .is_some_and(|id| st.step_calls.contains(id)) =>
        {
            let id = u["toolCallId"].as_str().unwrap_or_default().to_string();
            if let Some(steps) = u["rawInput"]["steps"].as_array() {
                close_text(ctx, st);
                let todos = steps
                    .iter()
                    .map(|e| Todo {
                        content: e["title"].as_str().unwrap_or_default().to_string(),
                        status: match e["status"].as_str() {
                            Some("done" | "completed") => "completed",
                            Some("in_progress") => "in_progress",
                            _ => "pending",
                        }
                        .to_string(),
                        active_form: None,
                    })
                    .collect();
                show_todos(ctx, st, todos);
            }
            if matches!(u["status"].as_str(), Some("completed" | "failed")) {
                st.step_calls.remove(&id);
            } else {
                st.step_calls.insert(id);
            }
        }
        "tool_call" => {
            let Some(id) = u["toolCallId"].as_str() else {
                return;
            };
            close_text(ctx, st);
            st.warning = None;
            let turn = current(ctx, st);
            let kind = u["kind"].as_str().unwrap_or("").to_string();
            let name = tool_name(&kind, u);
            let input = tool_input(&kind, u);
            let status = u["status"].as_str().unwrap_or("pending");
            st.tools.insert(
                id.to_string(),
                Tool {
                    kind,
                    name: name.clone(),
                    input: input.clone(),
                    output: output_text(u),
                },
            );
            emit(
                ctx,
                Event::ItemStarted {
                    turn: turn.clone(),
                    item: Item {
                        id: id.to_string(),
                        parent: None,
                        body: ItemBody::ToolCall {
                            name,
                            input,
                            output: None,
                            status: ToolStatus::Running,
                        },
                    },
                },
            );
            if matches!(status, "completed" | "failed") {
                complete_tool(ctx, st, &turn, id, status == "failed");
            }
        }
        "tool_call_update" => {
            let Some(id) = u["toolCallId"].as_str() else {
                return;
            };
            let turn = current(ctx, st);
            let Some(t) = st.tools.get_mut(id) else {
                return;
            };
            let kind = u["kind"].as_str().unwrap_or(&t.kind);
            if let Value::Object(more) = tool_input(kind, u)
                && let Value::Object(have) = &mut t.input
            {
                for (k, v) in more {
                    have.insert(k, v);
                }
            }
            let out = output_text(u);
            if !out.is_empty() {
                t.output = out;
            }
            match u["status"].as_str() {
                Some("completed") => complete_tool(ctx, st, &turn, id, false),
                Some("failed") => complete_tool(ctx, st, &turn, id, true),
                _ => {}
            }
            rearm_wake(st);
        }
        "plan" => {
            let todos = u["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|e| Todo {
                    content: e["content"].as_str().unwrap_or_default().to_string(),
                    status: e["status"].as_str().unwrap_or("pending").to_string(),
                    active_form: None,
                })
                .collect();
            show_todos(ctx, st, todos);
        }
        "usage_update" => {
            st.saw_usage = true;
            st.reply_open = false;
            rearm_wake(st);
            if let Some(used) = u["used"].as_u64() {
                st.usage = Some(ContextUse {
                    used_tokens: used,
                    window_tokens: u["size"].as_u64(),
                });
                emit(
                    ctx,
                    Event::Status {
                        context: st.usage.clone(),
                        rate_limit: None,
                        background: None,
                        agents: None,
                        working: None,
                        commands: None,
                    },
                );
            }
        }
        "available_commands_update" => {
            st.slash = u["availableCommands"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["name"].as_str().map(String::from))
                .collect();
            announce(ctx, st);
        }
        "current_mode_update" => {
            if st
                .choices
                .mode_is(u["currentModeId"].as_str().map(String::from))
            {
                announce(ctx, st);
            }
        }
        "config_option_update" | "config_options_update" => {
            st.choices.read(u);
            announce(ctx, st);
        }
        _ => {}
    }
}

fn is_steps(u: &Value) -> bool {
    u["title"] == "Run update_steps" && u["kind"].as_str().is_none_or(|k| k == "other")
}

fn show_todos(ctx: &SessionCtx, st: &mut State, todos: Vec<Todo>) {
    let turn = current(ctx, st);
    emit(
        ctx,
        Event::ItemCompleted {
            turn: turn.clone(),
            item: Item {
                id: format!("{turn}:todos"),
                parent: None,
                body: ItemBody::Todos { todos },
            },
        },
    );
}

fn complete_tool(ctx: &SessionCtx, st: &mut State, turn: &str, id: &str, failed: bool) {
    let Some(t) = st.tools.remove(id) else {
        return;
    };
    emit(
        ctx,
        Event::ItemCompleted {
            turn: turn.to_string(),
            item: Item {
                id: id.to_string(),
                parent: None,
                body: ItemBody::ToolCall {
                    name: t.name,
                    input: t.input,
                    output: Some(ToolOutput {
                        text: t.output,
                        is_error: failed,
                        images: vec![],
                        deferred: None,
                    }),
                    status: if failed {
                        ToolStatus::Failed
                    } else {
                        ToolStatus::Completed
                    },
                },
            },
        },
    );
}

fn security_warning(options: &[Value]) -> Option<String> {
    let warned = options
        .iter()
        .find(|o| o["kind"] == "allow_always")
        .into_iter()
        .chain(options.iter())
        .map(|o| &o["_meta"]["agy.security.warning"])
        .find(|w| w.is_object())?;
    warned["message"]
        .as_str()
        .or_else(|| warned["title"].as_str())
        .filter(|m| !m.trim().is_empty())
        .map(|m| m.chars().take(512).collect())
}

fn form_fields(params: &Value) -> Option<Vec<(FormField, Question)>> {
    let props = params["requestedSchema"]["properties"].as_object()?;
    let mut keys: Vec<(u64, &String)> = props
        .keys()
        .filter_map(|k| Some((k.strip_prefix('q')?.parse().ok()?, k)))
        .collect();
    keys.sort();
    let out: Vec<(FormField, Question)> = keys
        .into_iter()
        .map(|(_, key)| {
            let f = &props[key];
            let multi = f["type"] == "array";
            let choices = if multi {
                &f["items"]["anyOf"]
            } else {
                &f["oneOf"]
            };
            let options: Vec<(String, String)> = choices
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    let value = c["const"].as_str()?.to_string();
                    let title = c["title"]
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| value.clone());
                    Some((value, title))
                })
                .collect();
            let other = format!("{key}_other");
            let question = Question {
                question: f["title"]
                    .as_str()
                    .or_else(|| f["description"].as_str())
                    .unwrap_or("Antigravity has a question")
                    .to_string(),
                header: None,
                options: options
                    .iter()
                    .map(|(_, title)| QuestionOption {
                        label: title.clone(),
                        description: None,
                    })
                    .collect(),
                multi_select: multi,
            };
            (
                FormField {
                    key: key.clone(),
                    multi,
                    options,
                    other: props.contains_key(&other).then_some(other),
                },
                question,
            )
        })
        .collect();
    (!out.is_empty()).then_some(out)
}

fn form_content(fields: &[FormField], answers: &[Vec<String>]) -> Value {
    let mut content = serde_json::Map::new();
    for (f, picked) in fields.iter().zip(answers) {
        let mut values = vec![];
        let mut typed = vec![];
        for a in picked.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
            match f.options.iter().find(|(_, title)| title == a) {
                Some((value, _)) => values.push(value.clone()),
                None => typed.push(a.to_string()),
            }
        }
        if f.multi {
            if !values.is_empty() {
                content.insert(f.key.clone(), json!(values));
            }
        } else if let Some(v) = values.first() {
            content.insert(f.key.clone(), json!(v));
        }
        if !typed.is_empty() {
            let key = f.other.clone().unwrap_or_else(|| f.key.clone());
            if f.other.is_some() || (values.is_empty() && f.options.is_empty()) {
                content.insert(key, json!(typed.join("\n")));
            }
        }
    }
    Value::Object(content)
}

fn on_form(ctx: &SessionCtx, st: &mut State, rpc: Value, params: &Value) {
    let Some(parsed) = form_fields(params) else {
        return;
    };
    let (fields, questions): (Vec<FormField>, Vec<Question>) = parsed.into_iter().unzip();
    close_text(ctx, st);
    let turn = current(ctx, st);
    st.wake_until = None;
    let id = format!("acp-{}", uuid::Uuid::now_v7());
    st.asks.insert(
        id.clone(),
        Ask {
            rpc,
            options: vec![],
            question: true,
            form: Some(fields),
        },
    );
    emit(
        ctx,
        Event::Request {
            id,
            turn,
            request: AgentRequest::Question { questions },
        },
    );
    let _ = ctx.out.send(AgentOut::Status(ThreadStatus::Waiting));
}

async fn on_permission(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    rpc: Value,
    p: &Value,
) -> Result<()> {
    let call = &p["toolCall"];
    let tool_call = call["toolCallId"].as_str().unwrap_or_default().to_string();
    let options: Vec<Value> = p["options"].as_array().cloned().unwrap_or_default();
    let question = tool_call.starts_with("interaction_");
    if st.bypass && !question {
        let chosen = ["allow_always", "allow_once"].into_iter().find_map(|k| {
            options
                .iter()
                .find(|o| o["kind"] == k)
                .and_then(|o| o["optionId"].as_str())
                .map(String::from)
        });
        if let Some(id) = chosen {
            acp.reply(
                &rpc,
                json!({ "outcome": { "outcome": "selected", "optionId": id } }),
            )
            .await?;
            return Ok(());
        }
    }
    close_text(ctx, st);
    let turn = current(ctx, st);
    st.wake_until = None;
    let tracked = st.tools.get(&tool_call);
    let call_kind = call["kind"].as_str().filter(|s| !s.is_empty());
    let eff_kind = call_kind
        .or_else(|| tracked.map(|t| t.kind.as_str()).filter(|s| !s.is_empty()))
        .unwrap_or("");
    let id = format!("acp-{}", uuid::Uuid::now_v7());
    let request = if question {
        AgentRequest::Question {
            questions: vec![Question {
                question: call["title"]
                    .as_str()
                    .unwrap_or("Antigravity has a question")
                    .to_string(),
                header: None,
                options: options
                    .iter()
                    .filter_map(|o| {
                        Some(QuestionOption {
                            label: o["name"].as_str()?.to_string(),
                            description: None,
                        })
                    })
                    .collect(),
                multi_select: false,
            }],
        }
    } else {
        let has_call_title = call["title"].as_str().is_some_and(|t| !t.is_empty());
        let tool = if call_kind.is_some() || has_call_title {
            tool_name(eff_kind, call)
        } else if let Some(prev) = tracked
            && !prev.name.is_empty()
        {
            prev.name.clone()
        } else {
            tool_name(eff_kind, call)
        };
        let mut input = tracked
            .map(|t| t.input.clone())
            .filter(|v| v.is_object())
            .unwrap_or_else(|| json!({}));
        if let Value::Object(more) = tool_input(eff_kind, call)
            && let Value::Object(base) = &mut input
        {
            for (k, v) in more {
                if !v.is_null() {
                    base.insert(k, v);
                }
            }
        }
        if input["description"].is_null()
            && let Some(d) = call["description"]
                .as_str()
                .or_else(|| p["description"].as_str())
                .filter(|s| !s.is_empty())
        {
            input["description"] = json!(d);
        }
        AgentRequest::ToolApproval {
            tool,
            input,
            reason: security_warning(&options),
            tool_call: Some(tool_call),
        }
    };
    st.asks.insert(
        id.clone(),
        Ask {
            rpc,
            options,
            question,
            form: None,
        },
    );
    emit(ctx, Event::Request { id, turn, request });
    let _ = ctx.out.send(AgentOut::Status(ThreadStatus::Waiting));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::sync::mpsc;

    fn real_session() -> Value {
        json!({
            "sessionId": "s",
            "models": { "currentModelId": "gemini-3.1-pro-low", "availableModels": [
                { "modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)" },
                { "modelId": "gemini-4-neon-xhigh", "name": "Gemini 4 Neon (XHigh)" },
                { "modelId": "gemini-4-neon-medium", "name": "Gemini 4 Neon (Medium)" },
                { "modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon (Low)" },
                { "modelId": "gemini-3.1-pro-high", "name": "Gemini 3.1 Pro (High)" },
                { "modelId": "gemini-3.1-pro-low", "name": "Gemini 3.1 Pro (Low)" }
            ]},
            "modes": { "currentModeId": "default", "availableModes": [
                { "id": "default", "name": "Default", "description": "Ask before edits and commands, per your permission settings." },
                { "id": "accept-edits", "name": "Accept edits", "description": "Approve file edits in the workspace without asking." },
                { "id": "plan", "name": "Plan", "description": "Plan carefully before executing a task." }
            ]},
            "configOptions": [
                { "id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": "gemini-3.1-pro", "options": [
                    { "value": "gemini-4-neon", "name": "Gemini 4 Neon" },
                    { "value": "gemini-3.1-pro", "name": "Gemini 3.1 Pro" },
                    { "value": "gpt-oss-120b-medium", "name": "GPT-OSS 120B (Medium)" }
                ]},
                { "id": "thought_level", "name": "Thinking Level", "category": "thought_level", "type": "select", "currentValue": "low", "options": [
                    { "value": "low", "name": "Low" }, { "value": "high", "name": "High" }
                ]},
                { "id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": "default", "options": [
                    { "value": "default", "name": "Default", "description": "Ask before edits and commands, per your permission settings." },
                    { "value": "accept-edits", "name": "Accept edits", "description": "Approve file edits in the workspace without asking." },
                    { "value": "plan", "name": "Plan", "description": "Plan carefully before executing a task." }
                ]}
            ]
        })
    }

    #[test]
    fn each_model_gets_the_efforts_agy_lists_for_it() {
        let mut c = Choices::default();
        c.read(&real_session());
        let ids = |l: Vec<Choice>| l.into_iter().map(|c| (c.id, c.name)).collect::<Vec<_>>();
        assert_eq!(
            ids(c.efforts_of("gemini-4-neon")),
            [
                ("low", "Low"),
                ("medium", "Medium"),
                ("high", "High"),
                ("xhigh", "XHigh")
            ]
            .map(|(a, b)| (a.to_string(), b.to_string()))
        );
        assert_eq!(ids(c.efforts_of("gemini-3.1-pro")).len(), 2);
        assert!(c.efforts_of("gpt-oss-120b-medium").is_empty());
        let modes = c.mode_list();
        assert_eq!(modes[1].id, "acceptEdits");
        assert_eq!(
            modes[1].hint.as_deref(),
            Some("Approve file edits in the workspace without asking.")
        );
        assert!(modes.iter().any(|m| m.id == "bypassPermissions"));
        let pro = c.efforts_of("gemini-3.1-pro");
        assert_eq!(effort_for("xhigh", &pro).as_deref(), Some("high"));
        assert_eq!(effort_for("medium", &pro).as_deref(), Some("low"));
        assert_eq!(
            mode_for("accept-edits", &c.mode_ids()).as_deref(),
            Some("accept-edits")
        );
        assert_eq!(
            mode_for("acceptEdits", &c.mode_ids()).as_deref(),
            Some("accept-edits")
        );
        assert_eq!(mode_for("bypassPermissions", &c.mode_ids()), None);
        assert_eq!(mode_for("auto", &c.mode_ids()), None);
    }

    struct Agy {
        lines: tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
        out: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    }

    impl Agy {
        async fn next(&mut self) -> Value {
            let l = tokio::time::timeout(Duration::from_secs(5), self.lines.next_line())
                .await
                .expect("the runner went quiet")
                .unwrap()
                .expect("the runner closed");
            serde_json::from_str(&l).unwrap()
        }
        async fn expect(&mut self, method: &str) -> Value {
            loop {
                let m = self.next().await;
                if m["method"] == method {
                    return m;
                }
            }
        }
        async fn send(&mut self, v: Value) {
            let mut l = v.to_string();
            l.push('\n');
            self.out.write_all(l.as_bytes()).await.unwrap();
        }
        async fn answer(&mut self, req: &Value, result: Value) {
            self.send(json!({ "jsonrpc": "2.0", "id": req["id"], "result": result }))
                .await;
        }
        async fn update(&mut self, u: Value) {
            self.send(json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s1", "update": u } })).await;
        }
    }

    fn start(
        settings: AgentSettings,
    ) -> (
        Agy,
        mpsc::UnboundedReceiver<AgentOut>,
        mpsc::UnboundedSender<SessionCmd>,
    ) {
        start_with(settings, None)
    }

    fn start_with(
        settings: AgentSettings,
        resume_session: Option<String>,
    ) -> (
        Agy,
        mpsc::UnboundedReceiver<AgentOut>,
        mpsc::UnboundedSender<SessionCmd>,
    ) {
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let (our_r, our_w) = tokio::io::split(ours);
        let (their_r, their_w) = tokio::io::split(theirs);
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (hub_tx, _hub_rx) = mpsc::unbounded_channel();
        let mut ctx = SessionCtx {
            baseline: Default::default(),
            hub_url: String::new(),
            git_token: String::new(),
            git_proxy: None,
            hub: hub_tx,
            sync: None,
            spec: StartSpec {
                thread: new_id(),
                agent: AgentKind::Antigravity,
                cwd: "/tmp".into(),
                extra_dirs: vec![],
                resume_session,
                settings,
                next_seq: 1,
                tools: vec![],
                repos: vec![],
                agent_env: vec![],
                moved_from: None,
                resume_at: None,
                fork_of: None,
                context: None,
            },
            cwd: "/tmp".into(),
            extra_dirs: vec![],
            out: out_tx,
            cmds: cmd_rx,
            initial: Some(vec![InputPart::Text {
                text: "fix the build".into(),
            }]),
        };
        tokio::spawn(async move {
            let mut acp = Acp::piped(Box::new(our_r), Box::new(our_w));
            let _ = talk(
                &mut ctx,
                &mut acp,
                &PathBuf::from("agy"),
                vec![],
                Default::default(),
            )
            .await;
        });
        (
            Agy {
                lines: BufReader::new(their_r).lines(),
                out: their_w,
            },
            out_rx,
            cmd_tx,
        )
    }

    async fn open(agy: &mut Agy) {
        let init = agy.expect("initialize").await;
        agy.answer(&init, json!({ "protocolVersion": 1, "agentInfo": { "name": "Antigravity ACP Server", "version": "1.5.18" } })).await;
        let auth = agy.expect("authenticate").await;
        assert_eq!(auth["params"]["methodId"], "oauth-personal");
        agy.answer(&auth, json!({})).await;
        let new = agy.expect("session/new").await;
        agy.answer(&new, json!({
            "sessionId": "s1",
            "models": { "currentModelId": "gemini-4-neon-high", "availableModels": [
                { "modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)" },
                { "modelId": "gemini-4-neon-xhigh", "name": "Gemini 4 Neon (XHigh)" },
                { "modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon (Low)" },
                { "modelId": "gemini-4-carbon-high", "name": "Gemini 4 Carbon (High)" },
                { "modelId": "gemini-4-carbon-medium", "name": "Gemini 4 Carbon (Medium)" },
                { "modelId": "gemini-4-carbon-low", "name": "Gemini 4 Carbon (Low)" } ] },
            "configOptions": [
                { "id": "model", "name": "Model", "category": "model", "currentValue": "gemini-4-neon", "options": [
                    { "value": "gemini-4-neon", "name": "Gemini 4 Neon" }, { "value": "gemini-4-carbon", "name": "Gemini 4 Carbon" } ] },
                { "id": "thought_level", "name": "Thinking", "category": "thought_level", "currentValue": "high", "options": [
                    { "value": "low", "name": "Low" }, { "value": "high", "name": "High" }, { "value": "xhigh", "name": "Extra" } ] }
            ]
        })).await;
    }

    async fn drain(
        rx: &mut mpsc::UnboundedReceiver<AgentOut>,
        until: impl Fn(&AgentOut) -> bool,
    ) -> Vec<AgentOut> {
        let mut seen = vec![];
        loop {
            let o = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("the driver went quiet")
                .expect("the driver stopped");
            let done = until(&o);
            seen.push(o);
            if done {
                return seen;
            }
        }
    }

    fn ended(o: &AgentOut) -> bool {
        matches!(o, AgentOut::Event(Event::TurnCompleted { .. }))
    }

    #[tokio::test]
    async fn a_turn_streams_text_tools_and_a_plan_and_reports_the_models_on_offer() {
        let (mut agy, mut rx, _cmd) = start(AgentSettings {
            model: Some("gemini-4-carbon".into()),
            effort: Some("xhigh".into()),
            ..Default::default()
        });
        open(&mut agy).await;
        let set1 = agy.expect("session/set_config_option").await;
        assert_eq!(
            (
                set1["params"]["configId"].as_str(),
                set1["params"]["value"].as_str()
            ),
            (Some("model"), Some("gemini-4-carbon"))
        );
        agy.answer(&set1, json!({})).await;
        let set2 = agy.expect("session/set_config_option").await;
        assert_eq!(
            (
                set2["params"]["configId"].as_str(),
                set2["params"]["value"].as_str()
            ),
            (Some("thought_level"), Some("high"))
        );
        agy.answer(&set2, json!({})).await;
        let p = agy.expect("session/prompt").await;
        assert_eq!(p["params"]["prompt"][0]["text"], "fix the build");
        agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Looking " } })).await;
        agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "at it." } })).await;
        agy.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "cargo build", "kind": "execute", "status": "pending", "rawInput": { "command": "cargo build" } })).await;
        agy.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "Finished" } }] })).await;
        agy.update(json!({ "sessionUpdate": "plan", "entries": [{ "content": "Fix the build", "priority": "high", "status": "completed" }] })).await;
        agy.update(json!({ "sessionUpdate": "usage_update", "used": 1200, "size": 1048576 }))
            .await;
        agy.update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Done, say so." } })).await;
        agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Fixed." } })).await;
        agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
        let out = drain(&mut rx, ended).await;
        let events: Vec<&Event> = out
            .iter()
            .filter_map(|o| match o {
                AgentOut::Event(e) => Some(e),
                _ => None,
            })
            .collect();
        let models = events.iter().find_map(|e| match e {
            Event::Session {
                models, efforts, ..
            } => Some((models.len(), efforts.len())),
            _ => None,
        });
        assert_eq!(models, Some((2, 3)));
        let done: Vec<&Item> = events
            .iter()
            .filter_map(|e| match e {
                Event::ItemCompleted { item, .. } => Some(item),
                _ => None,
            })
            .collect();
        let texts: Vec<&str> = done
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::AgentMessage { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["Looking at it.", "Fixed."]);
        let order: Vec<&str> = done
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::Reasoning { .. } => Some("thought"),
                ItemBody::AgentMessage { .. } => Some("text"),
                _ => None,
            })
            .collect();
        assert_eq!(order, ["text", "thought", "text"]);
        assert!(done.iter().any(|i| matches!(&i.body, ItemBody::ToolCall { name, status: ToolStatus::Completed, output: Some(o), input, .. }
            if name == "Bash" && o.text == "Finished" && input["command"] == "cargo build" && input["title"] == "cargo build")));
        assert!(done.iter().any(
            |i| matches!(&i.body, ItemBody::Todos { todos } if todos[0].status == "completed")
        ));
        assert!(matches!(
            events.last(),
            Some(Event::TurnCompleted {
                outcome: TurnOutcome::Completed,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn an_approval_goes_to_the_app_and_its_answer_back_to_antigravity() {
        let (mut agy, mut rx, cmd) = start(AgentSettings::default());
        open(&mut agy).await;
        let p = agy.expect("session/prompt").await;
        agy.send(json!({ "jsonrpc": "2.0", "id": 77, "method": "session/request_permission", "params": {
            "sessionId": "s1",
            "toolCall": { "toolCallId": "c9", "title": "rm -rf target", "kind": "execute", "rawInput": { "command": "rm -rf target" } },
            "options": [{ "optionId": "a1", "name": "Allow", "kind": "allow_once" }, { "optionId": "a2", "name": "Always", "kind": "allow_always" }, { "optionId": "r1", "name": "Deny", "kind": "reject_once" }]
        } })).await;
        let out = drain(&mut rx, |o| {
            matches!(o, AgentOut::Event(Event::Request { .. }))
        })
        .await;
        let Some(AgentOut::Event(Event::Request {
            id,
            request: AgentRequest::ToolApproval { tool, .. },
            ..
        })) = out.last()
        else {
            panic!()
        };
        assert_eq!(tool, "Bash");
        cmd.send(SessionCmd::Respond {
            request: id.clone(),
            response: RequestResponse::Allow { always: true },
        })
        .unwrap();
        let reply = agy.next().await;
        assert_eq!(
            (
                reply["id"].as_u64(),
                reply["result"]["outcome"]["optionId"].as_str()
            ),
            (Some(77), Some("a2"))
        );
        agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
        drain(&mut rx, ended).await;
    }

    #[tokio::test]
    async fn a_message_held_behind_an_approval_is_marked_unread_when_stopped() {
        let (mut agy, mut rx, cmd) = start(AgentSettings::default());
        open(&mut agy).await;
        let p = agy.expect("session/prompt").await;
        agy.send(json!({ "jsonrpc": "2.0", "id": 78, "method": "session/request_permission", "params": {
            "sessionId": "s1",
            "toolCall": { "toolCallId": "c1", "title": "ls", "kind": "execute", "rawInput": { "command": "ls" } },
            "options": [{ "optionId": "a1", "name": "Allow", "kind": "allow_once" }, { "optionId": "r1", "name": "Deny", "kind": "reject_once" }]
        } })).await;
        drain(&mut rx, |o| {
            matches!(o, AgentOut::Event(Event::Request { .. }))
        })
        .await;
        cmd.send(SessionCmd::Send {
            input: vec![InputPart::Text {
                text: "and this".into(),
            }],
            settings: None,
        })
        .unwrap();
        cmd.send(SessionCmd::Interrupt).unwrap();
        agy.expect("session/cancel").await;
        agy.answer(&p, json!({ "stopReason": "cancelled" })).await;
        let out = drain(&mut rx, ended).await;
        let shown: Vec<&str> = out
            .iter()
            .filter_map(|o| match o {
                AgentOut::Event(Event::ItemCompleted {
                    item:
                        Item {
                            id,
                            body: ItemBody::UserMessage { .. },
                            ..
                        },
                    ..
                }) => Some(id.as_str()),
                _ => None,
            })
            .collect();
        let unread: Vec<&str> = out
            .iter()
            .filter_map(|o| match o {
                AgentOut::Event(Event::Unread { item }) => Some(item.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(shown.len(), 1, "{out:?}");
        assert_eq!(unread, shown);
    }

    #[tokio::test]
    async fn modes_normalize_and_unsupported_modes_leave_agy_as_it_is() {
        for (stored, set) in [
            ("auto", None),
            ("accept-edits", Some("accept-edits")),
            ("acceptEdits", Some("accept-edits")),
        ] {
            let (mut agy, mut rx, _cmd) = start(AgentSettings {
                permission_mode: Some(stored.into()),
                ..Default::default()
            });
            let init = agy.expect("initialize").await;
            agy.answer(&init, json!({ "protocolVersion": 1 })).await;
            let auth = agy.expect("authenticate").await;
            agy.answer(&auth, json!({})).await;
            let new = agy.expect("session/new").await;
            agy.answer(&new, real_session()).await;
            let next = agy.next().await;
            let p = match set {
                Some(mode) => {
                    assert_eq!(
                        (
                            next["method"].as_str(),
                            next["params"]["configId"].as_str(),
                            next["params"]["value"].as_str()
                        ),
                        (Some("session/set_config_option"), Some("mode"), Some(mode))
                    );
                    agy.answer(&next, json!({})).await;
                    agy.expect("session/prompt").await
                }
                None => {
                    assert_eq!(
                        next["method"], "session/prompt",
                        "agy was asked to change its mode"
                    );
                    next
                }
            };
            for (n, kind) in ["edit", "read", "execute"].into_iter().enumerate() {
                agy.send(json!({ "jsonrpc": "2.0", "id": 80 + n, "method": "session/request_permission", "params": {
                    "sessionId": "s",
                    "toolCall": {
                        "toolCallId": format!("c{n}"),
                        "title": kind,
                        "kind": kind,
                        "locations": [{ "path": "src/lib.rs" }],
                        "rawInput": if kind == "edit" { json!({ "TargetContent": "old", "ReplacementContent": "new" }) } else { json!({}) }
                    },
                    "options": [{ "optionId": "a1", "name": "Allow", "kind": "allow_once" }, { "optionId": "r1", "name": "Deny", "kind": "reject_once" }]
                } })).await;
            }
            let out = drain(&mut rx, |o| {
                matches!(o, AgentOut::Event(Event::Request { request: AgentRequest::ToolApproval { tool, .. }, .. }) if tool == "Bash")
            })
            .await;
            let asked: Vec<&str> = out
                .iter()
                .filter_map(|o| match o {
                    AgentOut::Event(Event::Request {
                        request: AgentRequest::ToolApproval { tool, .. },
                        ..
                    }) => Some(tool.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(asked, ["Edit", "Read", "Bash"], "in {stored}");
            let edit_input = out.iter().find_map(|o| match o {
                AgentOut::Event(Event::Request {
                    request: AgentRequest::ToolApproval { tool, input, .. },
                    ..
                }) if tool == "Edit" => Some(input),
                _ => None,
            });
            let edit_input = edit_input.expect("Edit approval");
            assert_eq!(edit_input["file_path"], "src/lib.rs");
            assert_eq!(edit_input["old_string"], "old");
            assert_eq!(edit_input["new_string"], "new");
            let shown = out.iter().find_map(|o| match o {
                AgentOut::Event(Event::Session {
                    permission_mode, ..
                }) => Some(permission_mode.clone()),
                _ => None,
            });
            if set.is_none() {
                assert_eq!(shown, Some(Some("default".to_string())));
            }
            agy.answer(&p, json!({ "stopReason": "cancelled" })).await;
        }
    }

    #[tokio::test]
    async fn bypass_mode_auto_approves_tools_but_still_surfaces_questions_and_toggles_live() {
        let (mut agy, mut rx, cmd) = start(AgentSettings {
            permission_mode: Some("bypassPermissions".into()),
            ..Default::default()
        });
        let init = agy.expect("initialize").await;
        agy.answer(&init, json!({ "protocolVersion": 1 })).await;
        let auth = agy.expect("authenticate").await;
        agy.answer(&auth, json!({})).await;
        let new = agy.expect("session/new").await;
        agy.answer(&new, real_session()).await;
        let p = agy.expect("session/prompt").await;

        agy.send(
            json!({ "jsonrpc": "2.0", "id": 90, "method": "session/request_permission", "params": {
            "sessionId": "s",
            "toolCall": { "toolCallId": "c0", "title": "cargo test", "kind": "execute" },
            "options": [
                { "optionId": "a1", "name": "Allow", "kind": "allow_once" },
                { "optionId": "a2", "name": "Always", "kind": "allow_always" },
                { "optionId": "r1", "name": "Deny", "kind": "reject_once" }
            ]
        } }),
        )
        .await;
        let auto_reply = agy.next().await;
        assert_eq!(
            (
                auto_reply["id"].as_u64(),
                auto_reply["result"]["outcome"]["optionId"].as_str()
            ),
            (Some(90), Some("a2"))
        );

        agy.send(json!({ "jsonrpc": "2.0", "id": 91, "method": "session/request_permission", "params": {
            "sessionId": "s",
            "toolCall": { "toolCallId": "interaction_1", "title": "Which database?", "kind": "other" },
            "options": [{ "optionId": "o1", "name": "SQLite" }, { "optionId": "o2", "name": "Postgres" }]
        } })).await;
        let out = drain(&mut rx, |o| {
            matches!(o, AgentOut::Event(Event::Request { .. }))
        })
        .await;
        let session_mode = out.iter().find_map(|o| match o {
            AgentOut::Event(Event::Session {
                permission_mode, ..
            }) => Some(permission_mode.clone()),
            _ => None,
        });
        assert_eq!(session_mode, Some(Some("bypassPermissions".to_string())));
        let q_id = match out.last() {
            Some(AgentOut::Event(Event::Request {
                id,
                request: AgentRequest::Question { questions },
                ..
            })) => {
                assert_eq!(questions[0].question, "Which database?");
                id.clone()
            }
            other => panic!("expected Question request, got {other:?}"),
        };
        assert!(
            !out.iter().any(|o| matches!(
                o,
                AgentOut::Event(Event::Request {
                    request: AgentRequest::ToolApproval { .. },
                    ..
                })
            )),
            "tool approval should not have been sent to the app in bypass mode"
        );
        cmd.send(SessionCmd::Respond {
            request: q_id,
            response: RequestResponse::Answers {
                answers: vec![vec!["SQLite".into()]],
            },
        })
        .unwrap();
        let q_reply = agy.next().await;
        assert_eq!(
            (
                q_reply["id"].as_u64(),
                q_reply["result"]["outcome"]["optionId"].as_str()
            ),
            (Some(91), Some("o1"))
        );

        cmd.send(SessionCmd::Settings(AgentSettings {
            permission_mode: Some("default".into()),
            ..Default::default()
        }))
        .unwrap();
        drain(&mut rx, |o| {
            matches!(o, AgentOut::Event(Event::SettingsChanged { .. }))
        })
        .await;
        agy.send(json!({ "jsonrpc": "2.0", "id": 92, "method": "session/request_permission", "params": {
            "sessionId": "s",
            "toolCall": { "toolCallId": "c2", "title": "git status", "kind": "execute" },
            "options": [{ "optionId": "a1", "name": "Allow", "kind": "allow_once" }, { "optionId": "r1", "name": "Deny", "kind": "reject_once" }]
        } })).await;
        drain(&mut rx, |o| {
            matches!(
                o,
                AgentOut::Event(Event::Request {
                    request: AgentRequest::ToolApproval { .. },
                    ..
                })
            )
        })
        .await;

        cmd.send(SessionCmd::Settings(AgentSettings {
            permission_mode: Some("bypassPermissions".into()),
            ..Default::default()
        }))
        .unwrap();
        let live_reply = agy.next().await;
        assert_eq!(
            (
                live_reply["id"].as_u64(),
                live_reply["result"]["outcome"]["optionId"].as_str()
            ),
            (Some(92), Some("a1"))
        );
        agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
        drain(&mut rx, ended).await;
    }

    #[tokio::test]
    async fn a_message_sent_mid_turn_steers_it_and_the_turn_ends_once_after_both_prompts() {
        let (mut agy, mut rx, cmd) = start(AgentSettings::default());
        open(&mut agy).await;
        let first = agy.expect("session/prompt").await;
        agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Working on it." } })).await;
        drain(&mut rx, |o| matches!(o, AgentOut::Delta { .. })).await;
        cmd.send(SessionCmd::Send {
            input: vec![InputPart::Text {
                text: "also update the docs".into(),
            }],
            settings: None,
        })
        .unwrap();
        let second = agy.expect("session/prompt").await;
        assert_eq!(
            second["params"]["prompt"][0]["text"],
            "also update the docs"
        );
        agy.answer(&first, json!({ "stopReason": "end_turn" }))
            .await;
        agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Docs too." } })).await;
        agy.answer(&second, json!({ "stopReason": "end_turn" }))
            .await;
        let out = drain(&mut rx, ended).await;
        let turns: Vec<&String> = out
            .iter()
            .filter_map(|o| match o {
                AgentOut::Event(Event::TurnStarted { turn, .. }) => Some(turn),
                _ => None,
            })
            .collect();
        assert!(turns.is_empty(), "the steer started a turn of its own");
        let said: Vec<&str> = out
            .iter()
            .filter_map(|o| match o {
                AgentOut::Event(Event::ItemCompleted {
                    item:
                        Item {
                            body: ItemBody::AgentMessage { text },
                            ..
                        },
                    ..
                }) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            said,
            ["Working on it.", "Docs too."],
            "the turn ended before the second prompt finished"
        );
    }

    #[tokio::test]
    async fn a_message_agy_refuses_mid_turn_is_marked_not_read_and_the_turn_goes_on() {
        let (mut agy, mut rx, cmd) = start(AgentSettings::default());
        open(&mut agy).await;
        let first = agy.expect("session/prompt").await;
        cmd.send(SessionCmd::Send {
            input: vec![InputPart::Text {
                text: "also update the docs".into(),
            }],
            settings: None,
        })
        .unwrap();
        let second = agy.expect("session/prompt").await;
        agy.send(json!({ "jsonrpc": "2.0", "id": second["id"], "error": { "code": -32603, "message": "a prompt is already running" } }))
            .await;
        agy.answer(&first, json!({ "stopReason": "end_turn" }))
            .await;
        let out = drain(&mut rx, ended).await;
        let shown = out
            .iter()
            .find_map(|o| match o {
                AgentOut::Event(Event::ItemCompleted {
                    item:
                        Item {
                            id,
                            body: ItemBody::UserMessage { content },
                            ..
                        },
                    ..
                }) if matches!(&content[..], [InputPart::Text { text }] if text == "also update the docs") => {
                    Some(id.clone())
                }
                _ => None,
            })
            .expect("the message wasn't shown");
        assert!(
            out.iter()
                .any(|o| matches!(o, AgentOut::Event(Event::Unread { item }) if *item == shown)),
            "the refused message wasn't marked not read"
        );
        assert!(out.iter().any(|o| matches!(
            o,
            AgentOut::Event(Event::TurnCompleted {
                outcome: TurnOutcome::Completed,
                ..
            })
        )));
    }

    fn request_of(out: &[AgentOut]) -> (String, AgentRequest) {
        out.iter()
            .rev()
            .find_map(|o| match o {
                AgentOut::Event(Event::Request { id, request, .. }) => {
                    Some((id.clone(), request.clone()))
                }
                _ => None,
            })
            .expect("no request reached the app")
    }

    #[tokio::test]
    async fn a_form_of_questions_is_asked_in_order_and_answered_with_its_values() {
        let (mut agy, mut rx, cmd) = start(AgentSettings::default());
        open(&mut agy).await;
        let p = agy.expect("session/prompt").await;
        agy.send(json!({ "jsonrpc": "2.0", "id": 88, "method": "elicitation/create", "params": {
            "sessionId": "s1", "mode": "form", "message": "The agent has 3 questions.",
            "requestedSchema": { "type": "object", "properties": {
                "q1": { "type": "string", "title": "Which deploy target?", "oneOf": [{ "const": "1", "title": "staging" }, { "const": "2", "title": "production" }] },
                "q1_other": { "type": "string", "title": "Other" },
                "q10": { "type": "string", "title": "Ship it today?", "oneOf": [{ "const": "1", "title": "Yes" }, { "const": "2", "title": "No" }] },
                "q2": { "type": "array", "title": "Which checks?", "items": { "anyOf": [{ "const": "1", "title": "Type checking" }, { "const": "2", "title": "Unit tests" }, { "const": "3", "title": "E2E" }] } },
                "q2_other": { "type": "string", "title": "Other" }
            } }
        } })).await;
        let out = drain(&mut rx, |o| {
            matches!(o, AgentOut::Event(Event::Request { .. }))
        })
        .await;
        let (id, AgentRequest::Question { questions }) = request_of(&out) else {
            panic!("not a question")
        };
        let asked: Vec<(&str, bool, usize)> = questions
            .iter()
            .map(|q| (q.question.as_str(), q.multi_select, q.options.len()))
            .collect();
        assert_eq!(
            asked,
            [
                ("Which deploy target?", false, 2),
                ("Which checks?", true, 3),
                ("Ship it today?", false, 2)
            ]
        );
        cmd.send(SessionCmd::Respond {
            request: id,
            response: RequestResponse::Answers {
                answers: vec![
                    vec!["Use canary".into()],
                    vec!["Type checking".into(), "E2E".into(), "lint".into()],
                    vec!["No".into()],
                ],
            },
        })
        .unwrap();
        let reply = agy.next().await;
        assert_eq!(reply["id"], 88);
        assert_eq!(
            reply["result"],
            json!({ "action": "accept", "content": {
                "q1_other": "Use canary",
                "q2": ["1", "3"],
                "q2_other": "lint",
                "q10": "2"
            } })
        );
        agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
        drain(&mut rx, ended).await;
    }

    #[tokio::test]
    async fn steps_show_as_the_todo_list_and_not_as_a_tool() {
        let (mut agy, mut rx, _cmd) = start(AgentSettings::default());
        open(&mut agy).await;
        let p = agy.expect("session/prompt").await;
        agy.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "st1", "title": "Run update_steps", "kind": "other", "status": "in_progress",
            "rawInput": { "steps": [{ "title": "Create a.txt", "status": "done" }, { "title": "Create b.txt", "status": "in_progress" }, { "title": "Test", "status": "pending" }] } })).await;
        agy.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "st1", "status": "completed" })).await;
        agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
        let out = drain(&mut rx, ended).await;
        let todos = out
            .iter()
            .rev()
            .find_map(|o| match o {
                AgentOut::Event(Event::ItemCompleted {
                    item:
                        Item {
                            body: ItemBody::Todos { todos },
                            ..
                        },
                    ..
                }) => Some(
                    todos
                        .iter()
                        .map(|t| (t.content.clone(), t.status.clone()))
                        .collect::<Vec<_>>(),
                ),
                _ => None,
            })
            .expect("no todo list");
        assert_eq!(
            todos,
            [
                ("Create a.txt".to_string(), "completed".to_string()),
                ("Create b.txt".to_string(), "in_progress".to_string()),
                ("Test".to_string(), "pending".to_string())
            ]
        );
        assert!(
            !out.iter().any(|o| matches!(
                o,
                AgentOut::Event(Event::ItemStarted {
                    item: Item {
                        body: ItemBody::ToolCall { .. },
                        ..
                    },
                    ..
                })
            )),
            "the steps showed as a tool call too"
        );
    }

    #[tokio::test]
    async fn a_quota_warning_fails_the_turn_with_its_reset_and_the_turn_keeps_its_tokens() {
        let (mut agy, mut rx, _cmd) = start(AgentSettings::default());
        open(&mut agy).await;
        let p = agy.expect("session/prompt").await;
        agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. " } })).await;
        agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Resets in 4h33m33s.\n" } })).await;
        let asked = now_ms();
        agy.answer(&p, json!({ "stopReason": "end_turn", "usage": { "inputTokens": 600, "outputTokens": 60, "totalTokens": 760, "cachedReadTokens": 100, "cachedWriteTokens": 0, "thoughtTokens": 20 } })).await;
        let out = drain(&mut rx, ended).await;
        let Some(AgentOut::Event(Event::TurnCompleted {
            outcome,
            error,
            resets_at,
            usage,
            ..
        })) = out.last()
        else {
            panic!()
        };
        assert_eq!(*outcome, TurnOutcome::Failed);
        assert!(
            error
                .as_deref()
                .is_some_and(|e| e.starts_with("Individual quota reached")),
            "{error:?}"
        );
        let expected = asked + (4 * 3600 + 33 * 60 + 33) * 1000;
        assert!(
            resets_at.is_some_and(|r| (r - expected).abs() < 5000),
            "{resets_at:?}"
        );
        let usage = usage.clone().expect("no tokens on the turn");
        assert_eq!(
            (
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_read_tokens
            ),
            (600, 60, 100)
        );
        assert!(usage.duration_ms.is_some(), "the turn has no duration");
        assert_eq!(
            usage
                .models
                .iter()
                .map(|m| (m.model.as_str(), m.input_tokens, m.output_tokens))
                .collect::<Vec<_>>(),
            [("gemini-4-neon", 600, 60)]
        );
    }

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

    #[tokio::test]
    async fn an_approval_shows_the_warning_agy_puts_on_allow_always() {
        let (mut agy, mut rx, _cmd) = start(AgentSettings::default());
        open(&mut agy).await;
        agy.expect("session/prompt").await;
        agy.send(json!({ "jsonrpc": "2.0", "id": 79, "method": "session/request_permission", "params": {
            "sessionId": "s1",
            "toolCall": { "toolCallId": "command-1", "kind": "execute", "title": "Run command" },
            "options": [
                { "optionId": "run-this-time", "name": "Allow", "kind": "allow_once" },
                { "optionId": "remember-this-command", "name": "Allow Always (risky)", "kind": "allow_always",
                  "_meta": { "agy.security.warning": { "severity": "high", "title": "Allowing always can be risky", "message": "Untrusted files could re-run this action without asking." } } },
                { "optionId": "stop-this-command", "name": "Deny", "kind": "reject_once" }
            ]
        } })).await;
        let out = drain(&mut rx, |o| {
            matches!(o, AgentOut::Event(Event::Request { .. }))
        })
        .await;
        let (_, AgentRequest::ToolApproval { reason, .. }) = request_of(&out) else {
            panic!("not an approval")
        };
        assert_eq!(
            reason.as_deref(),
            Some("Untrusted files could re-run this action without asking.")
        );
    }

    #[tokio::test]
    async fn a_wake_waits_out_a_long_reply_and_ends_after_its_usage_update() {
        let (mut agy, mut rx, _cmd) = start(AgentSettings::default());
        open(&mut agy).await;
        let p = agy.expect("session/prompt").await;
        agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "started it" } })).await;
        agy.update(json!({ "sessionUpdate": "usage_update", "used": 9000, "size": 1048576 }))
            .await;
        agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
        drain(&mut rx, ended).await;

        agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "The build finished; " } })).await;
        drain(&mut rx, |o| {
            matches!(o, AgentOut::Event(Event::TurnStarted { .. }))
        })
        .await;
        let early = tokio::time::timeout(WAKE_QUIET + Duration::from_millis(200), async {
            while let Some(o) = rx.recv().await {
                if ended(&o) {
                    return;
                }
            }
        })
        .await;
        assert!(early.is_err(), "a wake ended mid-reply");
        agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "all green." } })).await;
        agy.update(json!({ "sessionUpdate": "usage_update", "used": 9500, "size": 1048576 }))
            .await;
        let at = tokio::time::Instant::now();
        let mut out = vec![];
        tokio::time::timeout(WAKE_QUIET + Duration::from_secs(1), async {
            while let Some(o) = rx.recv().await {
                let done = ended(&o);
                out.push(o);
                if done {
                    return;
                }
            }
        })
        .await
        .expect("the wake didn't end after its usage update");
        assert!(at.elapsed() <= WAKE_QUIET + Duration::from_secs(1));
        assert!(out.iter().any(|o| matches!(o, AgentOut::Event(Event::ItemCompleted { item: Item { body: ItemBody::AgentMessage { text }, .. }, .. }) if text == "The build finished; all green.")));
    }

    #[tokio::test]
    async fn resume_retries_and_falls_back_to_session_load_without_replaying_history() {
        let (mut agy, mut rx, _cmd) = start_with(
            AgentSettings {
                permission_mode: Some("auto".into()),
                ..Default::default()
            },
            Some("old-sid".into()),
        );
        let init = agy.expect("initialize").await;
        agy.answer(&init, json!({ "protocolVersion": 1 })).await;
        let auth = agy.expect("authenticate").await;
        agy.answer(&auth, json!({})).await;

        let r1 = agy.expect("session/resume").await;
        assert_eq!(r1["params"]["sessionId"], "old-sid");
        agy.send(json!({
            "jsonrpc": "2.0",
            "id": r1["id"],
            "error": { "code": -32603, "message": "Failed to read session old-sid; retry, or load it with session/load" }
        }))
        .await;

        let r2 = agy.expect("session/resume").await;
        assert_eq!(r2["params"]["sessionId"], "old-sid");
        agy.send(json!({
            "jsonrpc": "2.0",
            "id": r2["id"],
            "error": { "code": -32603, "message": "Failed to read session old-sid; retry, or load it with session/load" }
        }))
        .await;

        let load = agy.expect("session/load").await;
        assert_eq!(load["params"]["sessionId"], "old-sid");
        agy.update(json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "old question" } })).await;
        agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "old answer" } })).await;
        agy.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "old-tool", "title": "old cmd", "kind": "execute", "status": "completed" })).await;
        agy.answer(
            &load,
            json!({
                "modes": { "currentModeId": "default", "availableModes": [
                    { "id": "default", "name": "Default" },
                    { "id": "auto", "name": "Auto" }
                ] },
                "configOptions": [
                    { "id": "mode", "name": "Mode", "category": "mode", "currentValue": "default", "options": [
                        { "value": "default", "name": "Default" },
                        { "value": "auto", "name": "Auto" }
                    ] }
                ]
            }),
        )
        .await;

        let set_mode = agy.next().await;
        assert_eq!(
            (
                set_mode["method"].as_str(),
                set_mode["params"]["configId"].as_str(),
                set_mode["params"]["value"].as_str(),
            ),
            (
                Some("session/set_config_option"),
                Some("mode"),
                Some("auto")
            )
        );
        agy.answer(&set_mode, json!({})).await;

        let p = agy.next().await;
        assert_eq!(p["method"], "session/prompt");
        assert_eq!(p["params"]["sessionId"], "old-sid");
        agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "fresh answer" } })).await;
        agy.answer(&p, json!({ "stopReason": "end_turn" })).await;

        let out = drain(&mut rx, ended).await;
        let session = out.iter().find_map(|o| match o {
            AgentOut::Event(Event::Session {
                session_id,
                permission_mode,
                ..
            }) => Some((session_id.clone(), permission_mode.clone())),
            _ => None,
        });
        assert_eq!(
            session,
            Some(("old-sid".to_string(), Some("auto".to_string())))
        );
        let texts: Vec<&str> = out
            .iter()
            .filter_map(|o| match o {
                AgentOut::Event(Event::ItemCompleted {
                    item:
                        Item {
                            body: ItemBody::AgentMessage { text },
                            ..
                        },
                    ..
                }) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["fresh answer"]);
        assert!(!out.iter().any(|o| matches!(
            o,
            AgentOut::Event(Event::ItemStarted {
                item: Item {
                    body: ItemBody::ToolCall { .. },
                    ..
                },
                ..
            })
        )));
    }

    #[tokio::test]
    async fn startup_awaits_model_effort_and_mode_before_first_prompt() {
        let (mut agy, mut rx, _cmd) = start(AgentSettings {
            model: Some("gemini-4-neon".into()),
            effort: Some("xhigh".into()),
            permission_mode: Some("auto".into()),
        });
        let init = agy.expect("initialize").await;
        agy.answer(&init, json!({ "protocolVersion": 1 })).await;
        let auth = agy.expect("authenticate").await;
        agy.answer(&auth, json!({})).await;
        let new = agy.expect("session/new").await;
        agy.answer(
            &new,
            json!({
                "sessionId": "s2",
                "configOptions": [
                    { "id": "model", "name": "Model", "category": "model", "currentValue": "gemini-3.1-pro", "options": [
                        { "value": "gemini-3.1-pro", "name": "Gemini 3.1 Pro" },
                        { "value": "gemini-4-neon", "name": "Gemini 4 Neon" }
                    ] },
                    { "id": "thought_level", "name": "Thinking", "category": "thought_level", "currentValue": "high", "options": [
                        { "value": "low", "name": "Low" },
                        { "value": "high", "name": "High" }
                    ] },
                    { "id": "mode", "name": "Mode", "category": "mode", "currentValue": "default", "options": [
                        { "value": "default", "name": "Default" },
                        { "value": "auto", "name": "Auto" }
                    ] }
                ]
            }),
        )
        .await;

        let req_model = agy.next().await;
        assert_eq!(
            (
                req_model["method"].as_str(),
                req_model["params"]["configId"].as_str(),
                req_model["params"]["value"].as_str(),
            ),
            (
                Some("session/set_config_option"),
                Some("model"),
                Some("gemini-4-neon")
            )
        );
        agy.answer(
            &req_model,
            json!({
                "configOptions": [
                    { "id": "model", "name": "Model", "category": "model", "currentValue": "gemini-4-neon", "options": [
                        { "value": "gemini-3.1-pro", "name": "Gemini 3.1 Pro" },
                        { "value": "gemini-4-neon", "name": "Gemini 4 Neon" }
                    ] },
                    { "id": "thought_level", "name": "Thinking", "category": "thought_level", "currentValue": "high", "options": [
                        { "value": "low", "name": "Low" },
                        { "value": "high", "name": "High" },
                        { "value": "xhigh", "name": "XHigh" }
                    ] },
                    { "id": "mode", "name": "Mode", "category": "mode", "currentValue": "default", "options": [
                        { "value": "default", "name": "Default" },
                        { "value": "auto", "name": "Auto" }
                    ] }
                ]
            }),
        )
        .await;

        let req_effort = agy.next().await;
        assert_eq!(
            (
                req_effort["method"].as_str(),
                req_effort["params"]["configId"].as_str(),
                req_effort["params"]["value"].as_str(),
            ),
            (
                Some("session/set_config_option"),
                Some("thought_level"),
                Some("xhigh")
            )
        );
        agy.answer(&req_effort, json!({})).await;

        let req_mode = agy.next().await;
        assert_eq!(
            (
                req_mode["method"].as_str(),
                req_mode["params"]["configId"].as_str(),
                req_mode["params"]["value"].as_str(),
            ),
            (
                Some("session/set_config_option"),
                Some("mode"),
                Some("auto")
            )
        );
        agy.answer(&req_mode, json!({})).await;

        let p = agy.next().await;
        assert_eq!(p["method"], "session/prompt");
        agy.answer(&p, json!({ "stopReason": "end_turn" })).await;

        let out = drain(&mut rx, ended).await;
        let session = out.iter().find_map(|o| match o {
            AgentOut::Event(Event::Session {
                model,
                permission_mode,
                ..
            }) => Some((model.clone(), permission_mode.clone())),
            _ => None,
        });
        assert_eq!(
            session,
            Some((Some("gemini-4-neon".to_string()), Some("auto".to_string())))
        );
    }

    #[tokio::test]
    async fn permission_inherits_tracked_tool_call_details_when_sparse() {
        let (mut agy, mut rx, cmd) = start(AgentSettings::default());
        open(&mut agy).await;
        let p = agy.expect("session/prompt").await;
        agy.send(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "c42",
                    "kind": "execute",
                    "title": "Run tests",
                    "rawInput": { "command": "cargo test" },
                    "status": "pending"
                }
            }
        }))
        .await;
        agy.send(json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "session/request_permission",
            "params": {
                "sessionId": "s1",
                "toolCall": { "toolCallId": "c42" },
                "options": [
                    { "optionId": "a1", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "r1", "name": "Deny", "kind": "reject_once" }
                ]
            }
        }))
        .await;
        let out = drain(&mut rx, |o| {
            matches!(o, AgentOut::Event(Event::Request { .. }))
        })
        .await;
        let Some(AgentOut::Event(Event::Request {
            id,
            request: AgentRequest::ToolApproval { tool, input, .. },
            ..
        })) = out.last()
        else {
            panic!("expected ToolApproval")
        };
        assert_eq!(tool, "Bash");
        assert_eq!(input["command"], "cargo test");
        assert_eq!(input["description"], "Run tests");
        cmd.send(SessionCmd::Respond {
            request: id.clone(),
            response: RequestResponse::Allow { always: false },
        })
        .unwrap();
        let _ = agy.next().await;
        agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
        drain(&mut rx, ended).await;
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
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0].key, "gemini-5h");
        assert_eq!(windows[0].label, "Gemini · 5-hour");
        assert_eq!(windows[0].used_pct, Some(28.0));
        assert!(windows[0].resets_at.is_some());
        assert_eq!(windows[1].key, "gemini-weekly");
        assert_eq!(windows[1].label, "Gemini · Weekly");
        assert_eq!(windows[1].used_pct, Some(10.0));
        assert_eq!(windows[2].key, "3p-5h");
        assert_eq!(windows[2].label, "Claude/GPT · 5-hour");
        assert_eq!(windows[2].used_pct, Some(50.0));
    }
}
