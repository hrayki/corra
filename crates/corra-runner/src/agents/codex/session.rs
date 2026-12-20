use std::collections::{HashMap, VecDeque};

use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};

use super::super::child::with_output;
use super::super::{SessionCmd, SessionCtx, mcp};
use super::auth::Auth;
use super::client::{self, Rpc};
use super::install;
use super::stream::{Ask, AskKind, State, on_item_completed, tool_view};
use super::{config_for, is_compact, mode_policy, sandbox_policy, thread_params, user_input};

#[derive(Debug)]
struct EndedTurn(String);

impl std::fmt::Display for EndedTurn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EndedTurn {}

enum RpcKind {
    TurnStart,
    Steer { item: String },
    Interrupt,
    Compact,
}

struct Driver {
    thread_id: String,
    codex_turn_id: Option<String>,
    pending: HashMap<u64, RpcKind>,
    held: VecDeque<(String, Vec<InputPart>)>,
    reserved: Option<(String, Vec<InputPart>)>,
    current: mcp::CurrentTurn,
}

pub async fn run(mut ctx: SessionCtx) {
    let failed = drive(&mut ctx).await.err();
    let shown = failed.as_ref().is_some_and(|e| e.is::<EndedTurn>());
    let error = failed.map(|e| format!("{e:#}"));
    if let Some(e) = error.as_ref().filter(|_| !shown) {
        ctx.out.event(Event::Notice {
            level: NoticeLevel::Error,
            text: format!("Codex stopped: {e}"),
        });
    }
    ctx.out.exited(error);
}

async fn drive(ctx: &mut SessionCtx) -> Result<()> {
    let bin = install::install(ctx).await?;
    let turn = mcp::CurrentTurn::default();
    let server = if ctx.spec.tools.is_empty() {
        None
    } else {
        Some(mcp::serve(
            mcp::Tools::new(
                ctx.spec.thread,
                ctx.spec.tools.clone(),
                ctx.hub.clone(),
                mcp::Looks {
                    out: ctx.out.clone(),
                    agent: ctx.spec.agent,
                    model: ctx.spec.settings.model.clone(),
                    shelf: crate::images::Shelf::here(),
                    parks_images: true,
                },
            ),
            turn.clone(),
            &mcp::socket_dir(),
        )?)
    };
    let mcp_servers = server.as_ref().map(|s| {
        json!({
            mcp::SERVER: {
                "command": std::env::current_exe()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| "corra-runner".into()),
                "args": ["mcp-bridge", s.path.to_string_lossy()],
            }
        })
    });
    let telemetry_off = super::telemetry_off(&ctx.spec.agent_env, ctx.spec.shared.as_ref());
    let auth = super::auth::auth_for(&ctx.spec.agent_env, ctx.tokens.clone())?;
    let mut cmd = client::command(&bin, &ctx.cwd, &ctx.spec.agent_env, telemetry_off);
    crate::agents::session_env_with_thread(&mut cmd, ctx, Some(ctx.spec.thread));
    let rec = crate::agents::record::Recorder::open(
        ctx.spec.thread,
        json!({ "agent": "codex", "settings": ctx.spec.settings }),
    );
    let mut rpc = Rpc::spawn(cmd, auth, rec)?;
    let result = talk(ctx, &mut rpc, mcp_servers, turn).await;
    rpc.kill().await;
    drop(server);
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.is::<EndedTurn>() => Err(e),
        Err(e) => {
            let tail = rpc.tail().await;
            Err(anyhow!(with_output(format!("{e:#}"), &tail)))
        }
    }
}

fn account_of(ctx: &SessionCtx, rpc: &Rpc) -> Option<String> {
    if let Some(id) = &rpc.account_id {
        return corra_proto::usage_account(&[("chatgpt_account_id".into(), id.clone())]);
    }
    if let Auth::AccessToken {
        account_id: Some(id),
        ..
    } = &rpc.auth
    {
        return corra_proto::usage_account(&[("chatgpt_account_id".into(), id.clone())]);
    }
    for group in AgentKind::Codex.logins() {
        for key in group.iter().filter(|key| !key.on_hub) {
            if let Some((_, value)) = ctx
                .spec
                .agent_env
                .iter()
                .rev()
                .find(|(name, value)| name == key.var && !value.trim().is_empty())
            {
                return corra_proto::usage_account(&[(key.var.to_string(), value.clone())]);
            }
        }
    }
    None
}

async fn talk(
    ctx: &mut SessionCtx,
    rpc: &mut Rpc,
    mcp_servers: Option<Value>,
    current: mcp::CurrentTurn,
) -> Result<()> {
    let mut st = State::new(ctx);
    let mut driver = Driver {
        thread_id: String::new(),
        codex_turn_id: None,
        pending: HashMap::new(),
        held: VecDeque::new(),
        reserved: None,
        current: current.clone(),
    };
    if let Some(input) = ctx.initial.take() {
        driver.reserved = Some((uuid::Uuid::now_v7().to_string(), input));
    } else {
        ctx.out.status(ThreadStatus::Idle);
    }
    if let Err(e) = start(ctx, rpc, &mut st, &mut driver, mcp_servers).await {
        return start_failed(ctx, &mut st, &mut driver, e).await;
    }
    if let Some((turn, input)) = driver.reserved.take() {
        start_turn(ctx, &mut st, turn, input.clone());
        prompt(ctx, rpc, &mut st, &mut driver, &input).await?;
    }
    while let Some(msg) = rpc.early.pop_front() {
        on_message(ctx, rpc, &mut st, &mut driver, msg).await?;
    }
    loop {
        *driver.current.lock().unwrap() = st.turns.open_or_last();
        if !step(ctx, rpc, &mut st, &mut driver).await? {
            return Ok(());
        }
    }
}

async fn start(
    ctx: &mut SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    mcp_servers: Option<Value>,
) -> Result<()> {
    client::initialize(rpc).await?;
    client::authenticate(rpc).await?;
    let config = config_for(
        &ctx.out,
        &ctx.spec.agent_env,
        ctx.spec.shared.as_ref(),
        mcp_servers,
    );
    let instructions = crate::agents::runtime_context(ctx);
    let params = thread_params(
        &ctx.spec.settings,
        &ctx.cwd,
        &instructions,
        config,
        &ctx.out,
    );
    let label = "Codex";
    let opened: Result<Value> = if let Some(id) = &ctx.spec.resume_session {
        let mut p = params.clone();
        p["threadId"] = json!(id);
        p["excludeTurns"] = json!(true);
        match rpc.call("thread/resume", p).await? {
            Ok(r) => Ok(r),
            Err((_, m)) => bail!(
                "{label} couldn't reopen this conversation ({m}). Your saved conversation was kept, so its history isn't lost. Try sending your message again."
            ),
        }
    } else if let Some(fork) = &ctx.spec.fork_of {
        let mut p = params.clone();
        p["threadId"] = json!(fork.session.clone());
        p["excludeTurns"] = json!(true);
        if let Some(at) = &fork.at_message {
            p["lastTurnId"] = json!(at);
        }
        match rpc.call("thread/fork", p).await? {
            Ok(r) => Ok(r),
            Err((_, m)) => bail!(
                "{label} couldn't fork that conversation ({m}). Your saved conversation was kept, so its history isn't lost. Try sending your message again."
            ),
        }
    } else {
        match rpc.call("thread/start", params).await? {
            Ok(r) => Ok(r),
            Err((_, m)) if m.to_ascii_lowercase().contains("auth") => {
                bail!("{} ({m})", super::SIGN_IN)
            }
            Err((_, m)) => bail!("{label} didn't open a conversation: {m}"),
        }
    };
    let opened = opened?;
    driver.thread_id = opened["thread"]["id"]
        .as_str()
        .ok_or_else(|| anyhow!("Codex opened a conversation without an id"))?
        .to_string();
    if let Some(m) = opened["model"].as_str() {
        st.model = Some(m.to_string());
    }
    if let Ok(Ok(models)) = rpc.call("model/list", json!({})).await {
        st.models = super::stream::models_of(&models);
        if st.model.is_none() {
            st.model = models["data"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|m| m["isDefault"] == true)
                .and_then(|m| m["model"].as_str().map(String::from));
        }
    }
    if let Ok(Ok(limits)) = rpc.call("account/rateLimits/read", json!({})).await
        && let Some(usage) = super::stream::windows_of(&limits, account_of(ctx, rpc))
    {
        ctx.out.usage(usage);
    }
    announce(ctx, rpc, st, driver);
    Ok(())
}

async fn start_failed(
    ctx: &mut SessionCtx,
    st: &mut State,
    driver: &mut Driver,
    e: anyhow::Error,
) -> Result<()> {
    let reserved = driver.reserved.take();
    if reserved.is_none() && !st.turns.is_open() {
        return Err(e);
    }
    let text = format!("{e:#}");
    if let Some((turn, input)) = reserved {
        start_turn(ctx, st, turn, input);
    }
    for (id, _) in driver.held.drain(..) {
        ctx.out.unread(&id);
    }
    finish_turn(ctx, st, TurnOutcome::Failed, Some(text.clone()));
    ctx.out.status(ThreadStatus::Error);
    Err(EndedTurn(text).into())
}

async fn step(
    ctx: &mut SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
) -> Result<bool> {
    tokio::select! {
        msg = rpc.read() => {
            let Some(msg) = msg? else {
                return Err(exited(ctx, st));
            };
            on_message(ctx, rpc, st, driver, msg).await?;
        }
        cmd = ctx.cmds.recv() => {
            let Some(cmd) = cmd else { return Ok(false); };
            return on_command(ctx, rpc, st, driver, cmd).await;
        }
    }
    Ok(true)
}

fn exited(ctx: &SessionCtx, st: &mut State) -> anyhow::Error {
    finish_turn(ctx, st, TurnOutcome::Failed, Some("Codex exited".into()));
    anyhow!("Codex exited")
}

fn announce(ctx: &SessionCtx, rpc: &Rpc, st: &State, driver: &Driver) {
    let current_model = st
        .model
        .clone()
        .filter(|m| !m.is_empty())
        .or_else(|| st.settings.model.clone());
    let efforts = current_model
        .as_ref()
        .and_then(|m| {
            st.models
                .iter()
                .find(|c| &c.id == m)
                .and_then(|c| c.efforts.clone())
        })
        .unwrap_or_default();
    let _ = rpc;
    ctx.out.event(Event::Session {
        session_id: driver.thread_id.clone(),
        model: current_model,
        cwd: ctx.cwd.to_string_lossy().to_string(),
        tools: vec![],
        slash_commands: vec!["compact".into()],
        permission_mode: st.settings.permission_mode.clone(),
        models: st.models.clone(),
        efforts,
        modes: HarnessInfo::of(AgentKind::Codex).modes,
        harness: Some(Box::new(HarnessInfo::of(AgentKind::Codex))),
    });
}

fn start_turn(ctx: &SessionCtx, st: &mut State, turn: String, input: Vec<InputPart>) {
    st.failed = None;
    st.last_usage = None;
    st.began = Some(std::time::Instant::now());
    st.turns.start(&ctx.out, turn, input, &st.settings);
}

async fn prompt(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    input: &[InputPart],
) -> Result<()> {
    if is_compact(input) {
        st.compacting = true;
        let id = rpc
            .request(
                "thread/compact/start",
                json!({ "threadId": driver.thread_id }),
            )
            .await?;
        driver.pending.insert(id, RpcKind::Compact);
        return Ok(());
    }
    let (approval, sandbox, _) = mode_policy(st.settings.permission_mode.as_deref());
    let mut params = json!({
        "threadId": driver.thread_id,
        "input": user_input(input),
        "approvalPolicy": approval,
        "sandboxPolicy": sandbox_policy(sandbox, &ctx.cwd),
    });
    if let Some(m) = &st.settings.model {
        params["model"] = json!(m);
    } else if let Some(m) = &st.model {
        params["model"] = json!(m);
    }
    if let Some(e) = &st.settings.effort {
        params["effort"] = json!(e);
    }
    let id = rpc.request("turn/start", params).await?;
    driver.pending.insert(id, RpcKind::TurnStart);
    Ok(())
}

async fn steer(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    input: Vec<InputPart>,
) -> Result<()> {
    let Some(turn) = st.turns.open().cloned() else {
        return Ok(());
    };
    let item = uuid::Uuid::now_v7().to_string();
    ctx.out.user_message(&turn, &item, input.clone());
    let Some(expected) = driver.codex_turn_id.clone() else {
        ctx.out.unread(&item);
        return Ok(());
    };
    let id = rpc
        .request(
            "turn/steer",
            json!({
                "threadId": driver.thread_id,
                "input": user_input(&input),
                "expectedTurnId": expected,
                "clientUserMessageId": item,
            }),
        )
        .await?;
    driver.pending.insert(id, RpcKind::Steer { item });
    Ok(())
}

async fn on_command(
    ctx: &mut SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    cmd: SessionCmd,
) -> Result<bool> {
    match cmd {
        SessionCmd::Send { input, settings } => {
            if let Some(s) = settings {
                apply_settings(ctx, rpc, st, driver, s).await;
            }
            if st.turns.is_open() && st.asks.is_empty() && !is_compact(&input) {
                steer(ctx, rpc, st, driver, input).await?;
            } else if st.turns.is_open() || !st.asks.is_empty() {
                let id = uuid::Uuid::now_v7().to_string();
                if let Some(turn) = st.turns.open().cloned() {
                    ctx.out.user_message(&turn, &id, input.clone());
                }
                driver.held.push_back((id, input));
            } else {
                start_turn(ctx, st, uuid::Uuid::now_v7().to_string(), input.clone());
                prompt(ctx, rpc, st, driver, &input).await?;
            }
        }
        SessionCmd::Interrupt => {
            for (id, _) in driver.held.drain(..) {
                ctx.out.unread(&id);
            }
            let ids: Vec<String> = st.asks.ids();
            for id in ids {
                answer(ctx, rpc, st, &id, RequestResponse::Cancelled).await?;
            }
            if st.turns.is_open()
                && let (Some(thread), Some(turn)) =
                    (Some(driver.thread_id.clone()), driver.codex_turn_id.clone())
            {
                let id = rpc
                    .request(
                        "turn/interrupt",
                        json!({ "threadId": thread, "turnId": turn }),
                    )
                    .await?;
                driver.pending.insert(id, RpcKind::Interrupt);
            }
        }
        SessionCmd::Respond { request, response } => {
            answer(ctx, rpc, st, &request, response).await?;
            flush_held_as_steers(ctx, rpc, st, driver).await?;
        }
        SessionCmd::Settings(s) => {
            apply_settings(ctx, rpc, st, driver, s).await;
        }
        SessionCmd::Stop => {
            for (id, _) in driver.held.drain(..) {
                ctx.out.unread(&id);
            }
            finish_turn(ctx, st, TurnOutcome::Interrupted, None);
            return Ok(false);
        }
        SessionCmd::StopTask { .. } | SessionCmd::SignIn { .. } => {}
    }
    Ok(true)
}

async fn flush_held_as_steers(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
) -> Result<()> {
    if !st.turns.is_open() || !st.asks.is_empty() {
        return Ok(());
    }
    while let Some((_, input)) = driver.held.front().cloned() {
        if is_compact(&input) {
            break;
        }
        driver.held.pop_front();
        steer(ctx, rpc, st, driver, input).await?;
    }
    Ok(())
}

async fn apply_settings(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    s: AgentSettings,
) {
    let mut changed = AgentSettings::default();
    if let Some(m) = &s.model
        && st.settings.model.as_ref() != Some(m)
    {
        changed.model = Some(m.clone());
        st.model = Some(m.clone());
    }
    if let Some(e) = &s.effort
        && st.settings.effort.as_ref() != Some(e)
    {
        changed.effort = Some(e.clone());
    }
    if let Some(p) = &s.permission_mode
        && st.settings.permission_mode.as_ref() != Some(p)
    {
        changed.permission_mode = Some(p.clone());
    }
    st.settings.merge(&s);
    if changed != AgentSettings::default() {
        ctx.out.event(Event::SettingsChanged { settings: changed });
        announce(ctx, rpc, st, driver);
    }
    if st.settings.permission_mode.as_deref() == Some("bypassPermissions") {
        let ids: Vec<String> = st
            .asks
            .iter()
            .filter(|(_, a)| !matches!(a.kind, AskKind::Question { .. }))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Err(e) = answer(ctx, rpc, st, &id, RequestResponse::Allow { always: true }).await
            {
                tracing::warn!("couldn't auto-approve {id} in bypass mode: {e:#}");
            }
        }
    }
}

async fn answer(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    request: &str,
    response: RequestResponse,
) -> Result<()> {
    let Some(ask) = st.asks.take(request) else {
        return Ok(());
    };
    let result = match (&ask.kind, &response) {
        (AskKind::Question { ids }, RequestResponse::Answers { answers }) => {
            let mut map = serde_json::Map::new();
            for (id, picked) in ids.iter().zip(answers) {
                map.insert(id.clone(), json!({ "answers": picked }));
            }
            json!({ "answers": Value::Object(map) })
        }
        (AskKind::Question { .. }, _) => json!({ "answers": {} }),
        (AskKind::Permissions { permissions }, RequestResponse::Allow { always }) => {
            let mut granted = serde_json::Map::new();
            for key in ["network", "fileSystem"] {
                if !permissions[key].is_null() {
                    granted.insert(key.into(), permissions[key].clone());
                }
            }
            json!({
                "permissions": Value::Object(granted),
                "scope": if *always { "session" } else { "turn" },
            })
        }
        (AskKind::Permissions { .. }, _) => {
            json!({ "permissions": {}, "scope": "turn" })
        }
        (_, RequestResponse::Allow { always }) => {
            json!({ "decision": if *always { "acceptForSession" } else { "accept" } })
        }
        (_, RequestResponse::Deny { .. }) => json!({ "decision": "decline" }),
        (_, RequestResponse::Answers { .. }) => json!({ "answers": {} }),
        (_, RequestResponse::Cancelled) => json!({ "decision": "cancel" }),
    };
    rpc.reply(&ask.rpc, result).await?;
    st.asks
        .resolved(&ctx.out, request, response, st.turns.is_open());
    Ok(())
}

fn finish_turn(ctx: &SessionCtx, st: &mut State, outcome: TurnOutcome, error: Option<String>) {
    st.close_text(ctx);
    let failed = outcome == TurnOutcome::Failed;
    st.complete_open_tools(ctx, failed);
    let usage = st.usage();
    st.turns
        .end(&ctx.out, outcome, Some(usage), error, None, None);
}

async fn next_held(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
) -> Result<()> {
    if st.turns.is_open() || !st.asks.is_empty() {
        return Ok(());
    }
    if let Some((_, input)) = driver.held.pop_front() {
        start_turn(ctx, st, uuid::Uuid::now_v7().to_string(), input.clone());
        prompt(ctx, rpc, st, driver, &input).await?;
    }
    Ok(())
}

async fn on_message(
    ctx: &mut SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    msg: Value,
) -> Result<()> {
    let method = msg["method"].as_str().map(String::from);
    let id = msg.get("id").filter(|v| !v.is_null()).cloned();
    match (method.as_deref(), id) {
        (Some("account/chatgptAuthTokens/refresh"), Some(id)) => match rpc.auth.refresh().await {
            Ok(creds) => {
                if creds.account_id.is_some() {
                    rpc.account_id = creds.account_id.clone();
                }
                rpc.reply(&id, super::auth::refresh_result(&creds)).await?;
            }
            Err(e) => rpc.reply_error(&id, -32000, &e).await?,
        },
        (Some("item/commandExecution/requestApproval"), Some(id)) => {
            on_command_approval(ctx, rpc, st, &id, &msg["params"]).await?;
        }
        (Some("item/fileChange/requestApproval"), Some(id)) => {
            on_file_approval(ctx, rpc, st, &id, &msg["params"]).await?;
        }
        (Some("item/permissions/requestApproval"), Some(id)) => {
            on_permissions(ctx, rpc, st, &id, &msg["params"]).await?;
        }
        (Some("item/tool/requestUserInput"), Some(id)) => {
            on_question(ctx, st, id, &msg["params"]);
        }
        (Some(other), Some(id)) => {
            rpc.reply_error(&id, -32601, &format!("Corra doesn't handle {other}"))
                .await?;
        }
        (Some(m), None) => {
            on_notification(ctx, rpc, st, driver, m, &msg["params"]).await?;
        }
        (None, Some(id)) => {
            let Some(n) = id.as_u64() else {
                return Ok(());
            };
            if let Some(kind) = driver.pending.remove(&n) {
                on_reply(ctx, st, driver, kind, &msg);
                next_held(ctx, rpc, st, driver).await?;
            }
        }
        (None, None) => {}
    }
    Ok(())
}

fn on_reply(ctx: &SessionCtx, st: &mut State, driver: &mut Driver, kind: RpcKind, msg: &Value) {
    if let Some(e) = msg.get("error") {
        let text = e["message"]
            .as_str()
            .unwrap_or("Codex refused the request")
            .to_string();
        let is_compact_kind = matches!(kind, RpcKind::Compact);
        match kind {
            RpcKind::Steer { item } => ctx.out.unread(&item),
            RpcKind::Interrupt => {
                ctx.out.notice(
                    NoticeLevel::Warning,
                    format!("Codex didn't interrupt: {text}"),
                );
            }
            RpcKind::TurnStart | RpcKind::Compact => {
                if is_compact_kind {
                    st.compacting = false;
                }
                st.failed = Some(text);
                if st.turns.is_open() {
                    finish_turn(ctx, st, TurnOutcome::Failed, st.failed.clone());
                    ctx.out.status(ThreadStatus::Error);
                }
            }
        }
        return;
    }
    if let RpcKind::TurnStart = kind
        && let Some(t) = msg["result"]["turn"]["id"].as_str()
    {
        driver.codex_turn_id = Some(t.to_string());
    }
}

async fn turn_completed(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    params: &Value,
) -> Result<()> {
    let turn = &params["turn"];
    if turn["status"] == "inProgress" {
        return Ok(());
    }
    let error = turn["error"]["message"]
        .as_str()
        .map(String::from)
        .or_else(|| st.failed.take());
    let (outcome, error) = match turn["status"].as_str() {
        Some("failed") => (
            TurnOutcome::Failed,
            Some(error.unwrap_or_else(|| "Codex's turn failed".into())),
        ),
        Some("interrupted") => (TurnOutcome::Interrupted, None),
        _ => (TurnOutcome::Completed, None),
    };
    if let Some(d) = turn["durationMs"].as_u64()
        && !st.turns.is_open()
    {
        let _ = d;
    }
    finish_turn(ctx, st, outcome, error.clone());
    ctx.out.status(if error.is_some() {
        ThreadStatus::Error
    } else {
        ThreadStatus::Idle
    });
    st.failed = None;
    st.compacting = false;
    next_held(ctx, rpc, st, driver).await?;
    Ok(())
}

async fn on_notification(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    method: &str,
    params: &Value,
) -> Result<()> {
    match method {
        "turn/started" => {
            if let Some(t) = params["turn"]["id"].as_str() {
                driver.codex_turn_id = Some(t.to_string());
            }
        }
        "turn/completed" => {
            turn_completed(ctx, rpc, st, driver, params).await?;
        }
        "item/started" => {
            on_item_started(ctx, st, &params["item"]);
        }
        "item/completed" => {
            on_item_completed(ctx, st, &params["item"]);
        }
        "item/agentMessage/delta" | "item/plan/delta" => {
            on_delta(ctx, st, params, false);
        }
        "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => {
            on_delta(ctx, st, params, true);
        }
        "item/commandExecution/outputDelta" | "item/fileChange/outputDelta" => {
            if let (Some(id), Some(d)) = (params["itemId"].as_str(), params["delta"].as_str())
                && let Some(t) = st.tools.get_mut(id)
            {
                t.output.push_str(d);
            }
        }
        "thread/name/updated" => {
            if let Some(name) = params["threadName"].as_str().filter(|s| !s.is_empty()) {
                ctx.out.title(name.trim());
            }
        }
        "thread/tokenUsage/updated" => {
            let usage = &params["tokenUsage"];
            st.last_usage = Some(usage["last"].clone());
            ctx.out.context(
                usage["total"]["totalTokens"].as_u64().unwrap_or(0),
                usage["modelContextWindow"].as_u64(),
            );
        }
        "account/rateLimits/updated" => {
            if let Some(usage) = super::stream::windows_of(params, account_of(ctx, rpc)) {
                ctx.out.usage(usage);
            }
        }
        "thread/compacted" => {}
        "error" => {
            let message = params["error"]["message"]
                .as_str()
                .unwrap_or("Codex reported an error")
                .to_string();
            if params["willRetry"] == true {
                ctx.out.notice(NoticeLevel::Warning, message);
            } else {
                st.failed = Some(message);
            }
        }
        "serverRequest/resolved" => {
            let request_id = params["requestId"].clone();
            let found = st
                .asks
                .iter()
                .find(|(_, a)| a.rpc == request_id)
                .map(|(id, _)| id.clone());
            if let Some(id) = found {
                st.asks.take(&id);
                st.asks.resolved(
                    &ctx.out,
                    &id,
                    RequestResponse::Cancelled,
                    st.turns.is_open(),
                );
                flush_held_as_steers(ctx, rpc, st, driver).await?;
            }
        }
        "warning" | "configWarning" => {
            if let Some(summary) = params["summary"].as_str() {
                tracing::debug!("codex: {summary}");
            }
        }
        _ => {}
    }
    Ok(())
}

fn on_item_started(ctx: &SessionCtx, st: &mut State, item: &Value) {
    let id = item["id"].as_str().unwrap_or_default().to_string();
    if id.is_empty() {
        return;
    }
    match item["type"].as_str().unwrap_or("") {
        "agentMessage" | "plan" => {
            st.text.entry(id).or_default();
        }
        "reasoning" => {
            st.reasoning.entry(id).or_default();
        }
        "userMessage" | "hookPrompt" | "contextCompaction" | "subAgentActivity" => {}
        _ => {
            if let Some(view) = tool_view(item) {
                let turn = st.current_turn(ctx);
                st.tools.insert(
                    id.clone(),
                    super::stream::ToolInfo {
                        name: view.name.clone(),
                        input: view.input.clone(),
                        output: view.output.clone(),
                        subagent: view.subagent.clone(),
                    },
                );
                ctx.out.started(
                    turn,
                    Item {
                        id,
                        parent: None,
                        body: ItemBody::ToolCall {
                            name: view.name,
                            input: view.input,
                            output: None,
                            status: ToolStatus::Running,
                            subagent: view.subagent.map(Box::new),
                        },
                    },
                );
            }
        }
    }
}

fn on_delta(ctx: &SessionCtx, st: &mut State, params: &Value, thought: bool) {
    let Some(delta) = params["delta"].as_str().filter(|s| !s.is_empty()) else {
        return;
    };
    let item_id = params["itemId"].as_str().unwrap_or_default().to_string();
    if item_id.is_empty() {
        return;
    }
    let turn = st.current_turn(ctx);
    let slot = if thought {
        st.reasoning.entry(item_id.clone()).or_default()
    } else {
        st.text.entry(item_id.clone()).or_default()
    };
    slot.push_str(delta);
    let delta = if thought {
        Delta::Reasoning {
            text: delta.to_string(),
        }
    } else {
        Delta::Text {
            text: delta.to_string(),
        }
    };
    ctx.out.delta(turn, item_id, None, delta);
}

fn bypassing(st: &State) -> bool {
    st.settings.permission_mode.as_deref() == Some("bypassPermissions")
}

async fn on_command_approval(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    id: &Value,
    params: &Value,
) -> Result<()> {
    if bypassing(st) {
        rpc.reply(id, json!({ "decision": "accept" })).await?;
        return Ok(());
    }
    let item_id = params["itemId"].as_str().unwrap_or_default().to_string();
    let turn = st.current_turn(ctx);
    let request_id = format!("codex-{}", uuid::Uuid::now_v7());
    let mut input = json!({
        "command": params["command"],
        "cwd": params["cwd"],
    });
    if let Some(reason) = params["reason"].as_str().filter(|s| !s.is_empty()) {
        input["description"] = json!(reason);
    }
    if let Some(actions) = params["commandActions"]
        .as_array()
        .filter(|a| !a.is_empty())
    {
        input["commandActions"] = json!(actions);
    }
    st.asks.ask(
        &ctx.out,
        request_id,
        turn,
        AgentRequest::ToolApproval {
            tool: "Bash".into(),
            input,
            reason: None,
            tool_call: (!item_id.is_empty()).then_some(item_id),
        },
        Ask {
            rpc: id.clone(),
            kind: AskKind::Command,
        },
    );
    Ok(())
}

async fn on_file_approval(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    id: &Value,
    params: &Value,
) -> Result<()> {
    if bypassing(st) {
        rpc.reply(id, json!({ "decision": "accept" })).await?;
        return Ok(());
    }
    let item_id = params["itemId"].as_str().unwrap_or_default().to_string();
    let tracked = st.tools.get(&item_id);
    let input = tracked
        .map(|t| t.input.clone())
        .unwrap_or_else(|| json!({ "grantRoot": params["grantRoot"] }));
    let turn = st.current_turn(ctx);
    let request_id = format!("codex-{}", uuid::Uuid::now_v7());
    st.asks.ask(
        &ctx.out,
        request_id,
        turn,
        AgentRequest::ToolApproval {
            tool: "Edit".into(),
            input,
            reason: params["reason"].as_str().map(String::from),
            tool_call: (!item_id.is_empty()).then_some(item_id),
        },
        Ask {
            rpc: id.clone(),
            kind: AskKind::FileChange,
        },
    );
    Ok(())
}

async fn on_permissions(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    id: &Value,
    params: &Value,
) -> Result<()> {
    if bypassing(st) {
        let permissions = params["permissions"].clone();
        let mut granted = serde_json::Map::new();
        for key in ["network", "fileSystem"] {
            if !permissions[key].is_null() {
                granted.insert(key.into(), permissions[key].clone());
            }
        }
        rpc.reply(
            id,
            json!({ "permissions": Value::Object(granted), "scope": "turn" }),
        )
        .await?;
        return Ok(());
    }
    let item_id = params["itemId"].as_str().unwrap_or_default().to_string();
    let turn = st.current_turn(ctx);
    let request_id = format!("codex-{}", uuid::Uuid::now_v7());
    st.asks.ask(
        &ctx.out,
        request_id,
        turn,
        AgentRequest::ToolApproval {
            tool: "Permissions".into(),
            input: json!({
                "cwd": params["cwd"],
                "reason": params["reason"],
                "permissions": params["permissions"],
            }),
            reason: params["reason"].as_str().map(String::from),
            tool_call: (!item_id.is_empty()).then_some(item_id),
        },
        Ask {
            rpc: id.clone(),
            kind: AskKind::Permissions {
                permissions: params["permissions"].clone(),
            },
        },
    );
    Ok(())
}

fn on_question(ctx: &SessionCtx, st: &mut State, id: Value, params: &Value) {
    let questions: Vec<Question> = params["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| Question {
            question: q["question"]
                .as_str()
                .unwrap_or("Codex has a question")
                .to_string(),
            header: q["header"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from),
            options: q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|o| {
                    Some(QuestionOption {
                        label: o["label"].as_str()?.to_string(),
                        description: o["description"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(String::from),
                    })
                })
                .collect(),
            multi_select: false,
        })
        .collect();
    if questions.is_empty() {
        return;
    }
    let ids: Vec<String> = params["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| q["id"].as_str().unwrap_or_default().to_string())
        .collect();
    let turn = st.current_turn(ctx);
    let request_id = format!("codex-{}", uuid::Uuid::now_v7());
    st.asks.ask(
        &ctx.out,
        request_id,
        turn,
        AgentRequest::Question { questions },
        Ask {
            rpc: id,
            kind: AskKind::Question { ids },
        },
    );
}
