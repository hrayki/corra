use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::process::Command;

use super::Harness;
use super::child::{JsonlChild, with_output};
use super::mcp::{self};
use super::session::{Asks, Turns};
use super::updates::{Found, Places, Release};
use super::{Brought, Env, Titled, Wanted};
use super::{SessionCmd, SessionCtx};
use corra_proto::reply::FoundSession;

mod control;
mod files;
mod import;
mod install;
mod proxy;
mod stream;
mod system;
mod title;
mod turns;

const UNENDED_TURN: std::time::Duration = std::time::Duration::from_secs(3);

use control::{on_control_request, resolve_permission};
use files::session_files;
pub use files::{config_dir, session_base};
use stream::{on_assistant, on_stream, on_user};
use system::{drop_queued, models_of, on_lifecycle, on_system};
use turns::{
    apply_settings, close_running_tools, close_tools, finish_open_turn, next_or_idle, on_result,
    send_user,
};

pub struct Claude;

impl Harness for Claude {
    fn kind(&self) -> AgentKind {
        AgentKind::Claude
    }

    fn installed(&self) -> Option<PathBuf> {
        Some(PathBuf::from(claude_bin())).filter(|b| b.is_absolute() && b.is_file())
    }

    fn pinned(&self) -> bool {
        std::env::var_os("CORRA_CLAUDE_BIN").is_some()
    }

    fn session_base(&self, cwd: &Path) -> PathBuf {
        session_base(cwd)
    }

    fn session_files(&self, cwd: &Path, session: &str) -> Vec<PathBuf> {
        session_files(cwd, session)
    }

    fn run(&'static self, ctx: SessionCtx) -> BoxFuture<'static, ()> {
        Box::pin(run(ctx))
    }

    fn sessions(&'static self, _env: Env) -> BoxFuture<'static, Result<Vec<FoundSession>>> {
        Box::pin(async { Ok(tokio::task::spawn_blocking(import::found).await?) })
    }

    fn bring_in(&'static self, wanted: Wanted) -> BoxFuture<'static, Result<Brought>> {
        Box::pin(
            async move { tokio::task::spawn_blocking(move || import::bring_in(wanted)).await? },
        )
    }

    fn title(&'static self, prompt: String, env: Env) -> BoxFuture<'static, Result<Titled>> {
        Box::pin(async move { title::title(&prompt, env).await })
    }

    fn usage(&'static self) -> BoxFuture<'static, Result<AgentUsage>> {
        Box::pin(async { bail!("Claude usage updates automatically during turns") })
    }

    fn owns(&self, places: &Places, found: &Found) -> bool {
        install::owns(places, found)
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
        vec![places.claude_root()]
    }
}

async fn run(mut ctx: SessionCtx) {
    let result = drive(&mut ctx).await;
    finish(&ctx, result);
}

fn finish(ctx: &SessionCtx, result: Result<()>) {
    let error = result.err().map(|e| format!("{e:#}"));
    if let Some(e) = &error {
        ctx.out
            .notice(NoticeLevel::Error, format!("Claude Code stopped: {e}"));
    }
    ctx.out.exited(error);
}

struct Proc {
    io: JsonlChild,
    next_req: u64,
}

fn exit_text(status: std::process::ExitStatus, tail: &str) -> String {
    with_output(format!("claude exited ({status})"), tail)
}

impl Proc {
    #[cfg(test)]
    fn piped(reader: super::child::Reader, writer: super::child::Writer) -> Proc {
        Proc {
            io: JsonlChild::piped(reader, writer),
            next_req: 0,
        }
    }

    async fn wait(&mut self) -> Result<std::process::ExitStatus> {
        self.io.wait().await
    }

    async fn kill(&mut self) {
        self.io.kill().await
    }

    async fn write(&mut self, v: &Value) -> Result<()> {
        self.io.write_json(v).await
    }

    async fn stderr_tail(&mut self) -> String {
        self.io.stderr_tail().await
    }

    async fn control(&mut self, request: Value) -> Result<String> {
        self.next_req += 1;
        let id = format!("corra-{}", self.next_req);
        self.write(&json!({ "type": "control_request", "request_id": id, "request": request }))
            .await?;
        Ok(id)
    }
}

fn session_args(cmd: &mut Command, ctx: &SessionCtx, session: &SessionRef) {
    match session {
        SessionRef::New(id) => {
            cmd.arg("--session-id").arg(id);
        }
        SessionRef::Resume(id) => {
            cmd.arg("--resume").arg(id);
            if let Some(at) = &ctx.spec.resume_at {
                cmd.arg("--resume-session-at").arg(at);
            }
        }
        SessionRef::Fork(f) => {
            cmd.arg("--resume").arg(&f.session).arg("--fork-session");
            if let Some(at) = &f.at_message {
                cmd.arg("--resume-session-at").arg(at);
            }
        }
    }
}

fn mcp_args(cmd: &mut Command, ctx: &SessionCtx) {
    let mut servers = serde_json::Map::new();
    let mut allowed = vec![];
    if !ctx.spec.tools.is_empty() {
        servers.insert(
            mcp::SERVER.into(),
            json!({ "type": "sdk", "name": mcp::SERVER, "alwaysLoad": true }),
        );
        allowed.push(format!("mcp__{}__*", mcp::SERVER));
    }
    if !servers.is_empty() {
        cmd.arg("--mcp-config")
            .arg(json!({ "mcpServers": servers }).to_string());
        cmd.arg("--allowedTools").arg(allowed.join(","));
    }
}

fn shared_args(cmd: &mut Command, ctx: &SessionCtx) {
    let Some(s) = &ctx.spec.shared else { return };
    cmd.env(
        "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
        if s.memory { "0" } else { "1" },
    );
    if !s.attribution {
        cmd.arg("--settings")
            .arg(json!({ "attribution": { "commit": "", "pr": "" } }).to_string());
    }
    if !s.telemetry {
        cmd.env("DISABLE_TELEMETRY", "1")
            .env("DISABLE_ERROR_REPORTING", "1");
    }
    if crate::paths::shared_skills().is_dir() {
        cmd.arg("--add-dir").arg(crate::paths::shared_folder());
    }
}

fn claude_var<'a>(k: &'a str, v: &'a str) -> (&'a str, &'a str) {
    match (k, v) {
        (AUTO_COMPACT_VAR, "off") => ("DISABLE_AUTO_COMPACT", "1"),
        (AUTO_COMPACT_VAR, tokens) => ("CLAUDE_CODE_AUTO_COMPACT_WINDOW", tokens),
        _ => (k, v),
    }
}

fn spawn_claude(
    ctx: &SessionCtx,
    settings: &AgentSettings,
    session: &SessionRef,
    proxy_url: Option<&str>,
) -> Result<Proc> {
    let mut cmd = Command::new(claude_bin());
    cmd.arg("-p")
        .arg("--output-format")
        .arg("stream-json")
        .arg("--input-format")
        .arg("stream-json")
        .arg("--verbose")
        .arg("--include-partial-messages")
        .arg("--permission-prompt-tool")
        .arg("stdio")
        .arg("--thinking")
        .arg("adaptive")
        .arg("--thinking-display")
        .arg("summarized");
    session_args(&mut cmd, ctx, session);
    if let Some(m) = &settings.model {
        cmd.arg("--model").arg(m);
    }
    if let Some(e) = &settings.effort {
        cmd.arg("--effort").arg(e);
    }
    let mode = settings.permission_mode.as_deref().unwrap_or("default");
    cmd.arg("--permission-mode").arg(mode);
    if mode == "bypassPermissions" {
        cmd.arg("--allow-dangerously-skip-permissions");
    }
    for d in &ctx.extra_dirs {
        cmd.arg("--add-dir").arg(d);
    }
    cmd.arg("--append-system-prompt")
        .arg(super::runtime_context(ctx));
    mcp_args(&mut cmd, ctx);
    shared_args(&mut cmd, ctx);
    cmd.current_dir(&ctx.cwd)
        .env_remove("CLAUDECODE")
        .env_remove("NODE_OPTIONS")
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE")
        .env_remove("CLAUDE_CODE_AUTO_COMPACT_WINDOW")
        .env_remove("DISABLE_AUTO_COMPACT")
        .env("CLAUDE_CODE_ENTRYPOINT", "sdk-ts")
        .env("CLAUDE_CODE_FORWARD_SUBAGENT_TEXT", "1")
        .env("CLAUDE_CODE_DISABLE_TERMINAL_TITLE", "1")
        .env("CLAUDE_CODE_ENABLE_TODO_TOOLS", "1")
        .env("DISABLE_AUTOUPDATER", "1");
    for (k, v) in &ctx.spec.agent_env {
        let (k, v) = claude_var(k, v);
        cmd.env(k, v);
    }
    super::session_env(&mut cmd, ctx);
    if let Some(url) = proxy_url {
        cmd.env("ANTHROPIC_BASE_URL", url);
    }
    let rec = super::record::Recorder::open(
        ctx.spec.thread,
        json!({
            "session": match session {
                SessionRef::New(_) => "new",
                SessionRef::Resume(_) => "resume",
                SessionRef::Fork(_) => "fork",
            },
            "settings": settings,
            "tools": ctx.spec.tools,
        }),
    );
    let io = JsonlChild::spawn(cmd, "claude", "claude", rec)?;
    Ok(Proc { io, next_req: 0 })
}

fn claude_bin() -> String {
    if let Ok(b) = std::env::var("CORRA_CLAUDE_BIN") {
        return b;
    }
    let path = std::env::var("PATH").unwrap_or_default();
    for dir in path.split(':').filter(|d| !d.is_empty()) {
        let c = std::path::Path::new(dir).join("claude");
        if c.is_file() {
            return c.to_string_lossy().to_string();
        }
    }
    for c in [
        crate::paths::home().join(".local/bin/claude"),
        "/root/.local/bin/claude".into(),
        "/usr/local/bin/claude".into(),
    ] {
        if c.is_file() {
            return c.to_string_lossy().to_string();
        }
    }
    "claude".into()
}

enum SessionRef {
    New(String),
    Resume(String),
    Fork(ForkSource),
}

struct PendingPermission {
    request_id: String,
    tool: String,
    input: Value,
    suggestions: Value,
}

struct ToolInfo {
    turn: String,
    name: String,
    input: Value,
    parent: Option<String>,
}

#[derive(Default)]
struct StreamState {
    message_id: Option<String>,
    parent: Option<String>,
    blocks: HashMap<u64, (String, String)>,
    block_count: usize,
}

#[derive(Default)]
struct AgentMeta {
    turn: String,
    background: bool,
    model: Option<String>,
    kind: Option<String>,
    tokens: Option<u64>,
    tool_uses: Option<u64>,
    duration_ms: Option<u64>,
    shown: Option<std::time::Instant>,
}

struct Compacting {
    id: String,
    turn: String,
    began: std::time::Instant,
    trigger: Option<String>,
    pre_tokens: Option<u64>,
    duration_ms: Option<u64>,
    done: bool,
}

struct BackgroundTask {
    id: String,
    turn: String,
    kind: String,
    description: String,
}

struct State {
    turns: Turns,
    ended: Option<(String, TurnOutcome, tokio::time::Instant)>,
    user_turn: bool,
    turn_began: bool,
    knows_users: bool,
    knows_lifecycle: bool,
    background_said: Option<std::time::Instant>,
    background_tasks: HashMap<String, BackgroundTask>,
    wake_causes: Vec<String>,
    queued_turns: VecDeque<(String, Vec<InputPart>)>,
    after_stop: VecDeque<Vec<InputPart>>,
    ran: std::collections::HashSet<String>,
    taken: std::collections::HashSet<String>,
    interrupting: bool,
    tasks: Vec<(String, Todo)>,
    context_window: Option<u64>,
    unclaimed_usage: Option<Usage>,
    deferred: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    anchor: Option<String>,
    permissions: Asks<PendingPermission>,
    mcp: mcp::Tools,
    tools: HashMap<String, ToolInfo>,
    streams: HashMap<Option<String>, StreamState>,
    message_blocks: HashMap<String, usize>,
    settings: AgentSettings,
    init_request: Option<String>,
    models: Vec<Choice>,
    session_id: String,
    session_announced: bool,
    api_error: Option<(String, String)>,
    limit_resets: Option<i64>,
    foreground_tasks: std::collections::HashSet<String>,
    task_ids: HashMap<String, String>,
    running_tasks: Vec<String>,
    working: u32,
    commands: u32,
    agents: HashMap<String, AgentMeta>,
    compaction: Option<Compacting>,
}

fn new_state(ctx: &SessionCtx) -> (State, SessionRef) {
    let mut st = State {
        turns: Turns::default(),
        ended: None,
        user_turn: false,
        turn_began: false,
        knows_users: false,
        knows_lifecycle: false,
        background_said: None,
        background_tasks: HashMap::new(),
        wake_causes: vec![],
        queued_turns: VecDeque::new(),
        after_stop: VecDeque::new(),
        ran: Default::default(),
        taken: Default::default(),
        interrupting: false,
        tasks: Vec::new(),
        unclaimed_usage: None,
        context_window: None,
        deferred: None,
        anchor: None,
        permissions: Asks::default(),
        mcp: mcp::Tools::new(
            ctx.spec.thread,
            ctx.spec.tools.clone(),
            ctx.hub.clone(),
            mcp::Looks {
                out: ctx.out.clone(),
                agent: ctx.spec.agent,
                model: ctx.spec.settings.model.clone(),
                shelf: crate::images::Shelf::here(),
                parks_images: false,
            },
        ),
        tools: HashMap::new(),
        streams: HashMap::new(),
        message_blocks: HashMap::new(),
        settings: ctx.spec.settings.clone(),
        init_request: None,
        models: vec![],
        session_id: String::new(),
        session_announced: false,
        api_error: None,
        limit_resets: None,
        foreground_tasks: Default::default(),
        task_ids: HashMap::new(),
        running_tasks: vec![],
        working: 0,
        commands: 0,
        agents: HashMap::new(),
        compaction: None,
    };
    let session = match (&ctx.spec.resume_session, &ctx.spec.fork_of) {
        (Some(id), _) => SessionRef::Resume(id.clone()),
        (None, Some(f)) => SessionRef::Fork(f.clone()),
        (None, None) => SessionRef::New(uuid::Uuid::now_v7().to_string()),
    };
    st.session_id = match &session {
        SessionRef::New(id) | SessionRef::Resume(id) => id.clone(),
        SessionRef::Fork(_) => String::new(),
    };
    (st, session)
}

async fn drive(ctx: &mut SessionCtx) -> Result<()> {
    let (mut st, session) = new_state(ctx);
    let has_custom_base = ctx
        .spec
        .agent_env
        .iter()
        .any(|(k, v)| k == "ANTHROPIC_BASE_URL" && !v.is_empty())
        || std::env::var_os("ANTHROPIC_BASE_URL").is_some_and(|v| !v.is_empty());
    let proxy = if has_custom_base {
        None
    } else {
        match proxy::ClaudeProxy::start_default(ctx.out.clone()).await {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!("couldn't start claude usage proxy: {e:#}");
                None
            }
        }
    };
    let mut proc = spawn_claude(ctx, &st.settings, &session, proxy.as_ref().map(|p| p.url()))?;
    let res = talk(ctx, &mut st, &mut proc).await;
    drop(proxy);
    res
}

#[cfg(test)]
pub(super) async fn replay(
    mut ctx: SessionCtx,
    reader: super::child::Reader,
    writer: super::child::Writer,
) {
    let (mut st, _) = new_state(&ctx);
    let mut proc = Proc::piped(reader, writer);
    let result = talk(&mut ctx, &mut st, &mut proc).await;
    finish(&ctx, result);
}

async fn talk(ctx: &mut SessionCtx, st: &mut State, proc: &mut Proc) -> Result<()> {
    let result = converse(ctx, st, proc).await;
    close_tools(ctx, st.tools.drain());
    match result {
        Ok(()) => Ok(()),
        Err(e) => {
            let tail = proc.stderr_tail().await;
            Err(anyhow!(with_output(format!("{e:#}"), &tail)))
        }
    }
}

async fn converse(ctx: &mut SessionCtx, st: &mut State, proc: &mut Proc) -> Result<()> {
    let mut init = json!({ "subtype": "initialize", "perTaskStopAffordance": true });
    if !ctx.spec.tools.is_empty() {
        init["sdkMcpServers"] = json!([mcp::SERVER]);
    }
    st.init_request = Some(proc.control(init).await?);
    ctx.out.event(Event::Status {
        context: None,
        rate_limit: None,
        background: Some(0),
        agents: Some(vec![]),
        working: Some(0),
        commands: Some(0),
        work: None,
    });
    let (deferred_tx, mut deferred_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    st.deferred = Some(deferred_tx);

    if let Some(input) = ctx.initial.take() {
        if let Some(r) = &mut proc.io.rec {
            r.app(
                &SessionCmd::Send {
                    input: input.clone(),
                    settings: None,
                },
                true,
            );
        }
        send_user(ctx, st, proc, input).await?;
    } else {
        ctx.out.status(ThreadStatus::Idle);
    }

    loop {
        tokio::select! {
            biased;
            msg = proc.io.next_json() => {
                let Some(msg) = msg? else {
                    let status = proc.wait().await?;
                    if let Some(r) = &mut proc.io.rec {
                        r.exit(status.code());
                    }
                    let why = exit_text(status, &proc.stderr_tail().await);
                    finish_open_turn(ctx, st, TurnOutcome::Failed, Some(why.clone()));
                    if status.success() { return Ok(()); }
                    return Err(anyhow!(why));
                };
                on_message(ctx, st, proc, msg).await?;
            }
            _ = async { tokio::time::sleep_until(st.ended.as_ref().map(|e| e.2).unwrap()).await }, if st.ended.is_some() => {
                let (turn, outcome, _) = st.ended.take().unwrap();
                if st.turns.open() == Some(&turn) {
                    close_running_tools(ctx, st);
                    st.turns.end(&ctx.out, outcome, None, None, st.anchor.clone(), None);
                    st.interrupting = false;
                    next_or_idle(ctx, st, outcome);
                }
            }
            Some(v) = deferred_rx.recv() => {
                proc.write(&v).await?;
            }
            cmd = ctx.cmds.recv() => {
                let Some(cmd) = cmd else { proc.kill().await; return Ok(()); };
                if let Some(r) = &mut proc.io.rec {
                    r.app(&cmd, false);
                }
                if !on_command(ctx, st, proc, cmd).await? {
                    return Ok(());
                }
            }
        }
    }
}

async fn on_command(
    ctx: &mut SessionCtx,
    st: &mut State,
    proc: &mut Proc,
    cmd: SessionCmd,
) -> Result<bool> {
    match cmd {
        SessionCmd::Send { input, settings } => {
            if let Some(s) = settings {
                apply_settings(ctx, st, proc, s).await?;
            }
            if st.interrupting {
                st.after_stop.push_back(input);
            } else {
                send_user(ctx, st, proc, input).await?;
            }
        }
        SessionCmd::StopTask { tool } => {
            if let Some(id) = st.task_ids.get(&tool) {
                proc.control(json!({ "subtype": "stop_task", "task_id": id }))
                    .await?;
            }
        }
        SessionCmd::Interrupt => {
            st.interrupting = st.turns.is_open();
            proc.control(json!({ "subtype": "interrupt", "cancel_queued": true }))
                .await?;
            for id in st.permissions.ids() {
                resolve_permission(ctx, st, proc, &id, RequestResponse::Cancelled).await?;
            }
        }
        SessionCmd::Respond { request, response } => {
            resolve_permission(ctx, st, proc, &request, response).await?;
        }
        SessionCmd::Settings(s) => apply_settings(ctx, st, proc, s).await?,
        SessionCmd::SignIn { .. } => {}
        SessionCmd::Stop => {
            proc.kill().await;
            finish_open_turn(ctx, st, TurnOutcome::Interrupted, None);
            return Ok(false);
        }
    }
    Ok(true)
}

async fn on_result_message(
    ctx: &SessionCtx,
    st: &mut State,
    proc: &mut Proc,
    msg: &Value,
) -> Result<()> {
    on_result(ctx, st, msg);
    if st.turns.open().is_none()
        && st.queued_turns.is_empty()
        && let Some(input) = st.after_stop.pop_front()
    {
        send_user(ctx, st, proc, input).await?;
    }
    Ok(())
}

async fn on_message(ctx: &SessionCtx, st: &mut State, proc: &mut Proc, msg: Value) -> Result<()> {
    let ty = msg["type"].as_str().unwrap_or("");
    if msg["user_message_uuids"].is_array() {
        st.knows_users = true;
    }
    match ty {
        "command_lifecycle" => {
            st.knows_lifecycle = true;
            on_lifecycle(ctx, st, &msg)
        }
        "system" => on_system(ctx, st, &msg),
        "stream_event" => on_stream(ctx, st, &msg),
        "assistant" => on_assistant(ctx, st, &msg),
        "user" => on_user(ctx, st, &msg),
        "result" => on_result_message(ctx, st, proc, &msg).await?,
        "control_request" => on_control_request(ctx, st, proc, &msg).await?,
        "control_response" => {
            let r = &msg["response"];
            if r["subtype"] == "success"
                && r["request_id"].as_str().is_some()
                && r["request_id"].as_str() == st.init_request.as_deref()
            {
                st.models = models_of(&r["response"]);
            }
            if r["subtype"] == "error"
                && r["request_id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("corra-"))
            {
                tracing::warn!("claude control error: {}", r["error"]);
            }
            for id in r["response"]["cancelled"].as_array().into_iter().flatten() {
                drop_queued(ctx, st, id.as_str().unwrap_or_default());
            }
        }
        "control_cancel_request" => {
            if let Some(id) = msg["request_id"].as_str()
                && st.permissions.take(id).is_some()
            {
                ctx.out.event(Event::RequestResolved {
                    id: id.to_string(),
                    response: RequestResponse::Cancelled,
                });
            }
        }
        "rate_limit_event" => {
            let info = &msg["rate_limit_info"];
            st.limit_resets = match (info["status"].as_str(), info["resetsAt"].as_i64()) {
                (Some("rejected"), Some(at)) => Some(if at < 1_000_000_000_000 {
                    at * 1000
                } else {
                    at
                }),
                _ => None,
            };
            ctx.out.event(Event::Status {
                context: None,
                rate_limit: Some(msg.clone()),
                background: None,
                agents: None,
                working: None,
                commands: None,
                work: None,
            });
        }
        _ => tracing::debug!("unhandled claude message type {ty}"),
    }
    Ok(())
}

#[cfg(test)]
mod env_tests {
    use super::*;

    fn test_ctx() -> SessionCtx {
        let (out_tx, _out_rx) = tokio::sync::mpsc::unbounded_channel();
        let (hub_tx, _hub_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        SessionCtx {
            baseline: Default::default(),
            hub_url: String::new(),
            git_token: String::new(),
            git_proxy: None,
            hub: hub_tx,
            sync: None,
            spec: StartSpec {
                thread: new_id(),
                project: None,
                agent: AgentKind::Claude,
                cwd: "/tmp".into(),
                extra_dirs: vec![],
                resume_session: None,
                settings: AgentSettings::default(),
                next_seq: 1,
                tools: vec![],
                repos: vec![],
                agent_env: vec![],
                fork_of: None,
                resume_at: None,
                context: None,
                shared: None,
                rules: String::new(),
                github_sign_in: false,
                images: Default::default(),
            },
            cwd: std::path::PathBuf::from("/tmp"),
            extra_dirs: vec![],
            out: super::super::session::Out::new(out_tx),
            cmds: cmd_rx,
            initial: None,
        }
    }

    #[tokio::test]
    async fn a_message_sent_after_an_interrupt_runs_once_the_result_ends_the_turn() {
        use tokio::io::AsyncBufReadExt;
        let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = test_ctx();
        ctx.out = super::super::session::Out::new(out_tx);
        let (mut st, _) = new_state(&ctx);
        turns::start_turn(
            &ctx,
            &mut st,
            "t1".into(),
            vec![InputPart::Text {
                text: "first".into(),
            }],
        );
        st.user_turn = true;
        st.knows_users = true;
        st.interrupting = true;
        st.after_stop.push_back(vec![InputPart::Text {
            text: "after the stop".into(),
        }]);
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (runner_reads, runner_writes) = tokio::io::split(theirs);
        let (claude_reads, _claude_writes) = tokio::io::split(ours);
        let mut proc = Proc::piped(Box::new(runner_reads), Box::new(runner_writes));
        on_message(
            &ctx,
            &mut st,
            &mut proc,
            json!({
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "errors": ["aborted"],
                "terminal_reason": "aborted_streaming",
                "user_message_uuids": ["t1"],
                "uuid": "r1",
            }),
        )
        .await
        .unwrap();
        let mut lines = tokio::io::BufReader::new(claude_reads).lines();
        let line = tokio::time::timeout(std::time::Duration::from_secs(1), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("the next message wasn't written to Claude");
        let written: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(written["type"], "user");
        assert_eq!(written["message"]["content"][0]["text"], "after the stop");
        let mut started = vec![];
        let mut outcomes = vec![];
        while let Ok(o) = out_rx.try_recv() {
            if let crate::agents::AgentOut::Event(Event::TurnStarted { input, .. }) = &o {
                started.push(
                    input
                        .iter()
                        .find_map(|p| {
                            if let InputPart::Text { text } = p {
                                Some(text.clone())
                            } else {
                                None
                            }
                        })
                        .unwrap_or_default(),
                );
            }
            if let crate::agents::AgentOut::Event(Event::TurnCompleted { outcome, .. }) = &o {
                outcomes.push(*outcome);
            }
        }
        assert_eq!(started, ["first", "after the stop"]);
        assert_eq!(outcomes, [TurnOutcome::Interrupted]);
    }

    #[test]
    fn the_hubs_auto_compact_setting_becomes_claude_codes_own_variables() {
        assert_eq!(
            claude_var(AUTO_COMPACT_VAR, "off"),
            ("DISABLE_AUTO_COMPACT", "1")
        );
        assert_eq!(
            claude_var(AUTO_COMPACT_VAR, "600000"),
            ("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "600000")
        );
        assert_eq!(
            claude_var("ANTHROPIC_API_KEY", "sk"),
            ("ANTHROPIC_API_KEY", "sk")
        );
    }
}
