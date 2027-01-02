use std::collections::{HashMap, VecDeque};

use anyhow::{Result, anyhow, bail};
use corra_proto::settings::BYPASS_EVERYTHING;
use corra_proto::{forms, *};
use serde_json::{Value, json};

use super::super::child::{EndedTurn, GaveUp, stopped, with_output};
use super::super::session::{Lasts, ModelSwitch};
use super::super::{Message, SessionCmd, SessionCtx, SessionLost, SignedOut, mcp};
use super::children::{self, Kids, Next, Running};
use super::client::{self, Rpc};
use super::commands::Place;
use super::install;
use super::skills::Skill;
use super::stream::{
    Ask, AskKind, State, close_plan, complete_tool, on_item_completed, tool_view, windows_of,
};
use super::{
    config_for, is_compact, mode_policy, refused_mode, sandbox_policy, thread_params, user_input,
};

const AFTER_PLAN: &str = "workspace-write";
const GO: &str = "Implement the plan.";
const KEEP_PLANNING: RequestResponse = RequestResponse::Deny { message: None };
const NOW_HOLDS: &str = "These are your instructions for this thread as they are now. Where earlier ones in this conversation differ, follow these.";
const OUTPUT_KEPT: usize = 1 << 20;
const LIMITS_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

enum RpcKind {
    TurnStart,
    Steer {
        msg: Msg,
        stopped: bool,
    },
    Interrupt {
        thread: String,
        turn: String,
        keep: Vec<String>,
    },
    Compact,
    Limits,
    Terminals {
        thread: String,
        keep: Option<Vec<String>>,
    },
    Terminate,
    Answer {
        text: String,
    },
}

#[derive(Clone)]
pub(super) struct Msg {
    pub(super) id: String,
    seq: u64,
    pub(super) input: Vec<InputPart>,
    note: Option<String>,
    shown: bool,
}

#[derive(PartialEq)]
enum Native {
    None,
    Awaiting,
    Active(String),
}

pub(super) struct Driver {
    thread_id: String,
    native: Native,
    ended: VecDeque<String>,
    kept: bool,
    stop_asked: bool,
    stopping: bool,
    early: Vec<Msg>,
    pending: HashMap<u64, RpcKind>,
    held: VecDeque<Msg>,
    pub(super) reserved: Option<Msg>,
    after: Option<ThreadStatus>,
    seq: u64,
    kids: Kids,
    current: mcp::CurrentTurn,
    instructions: Option<String>,
    last: Option<String>,
    look: Vec<(String, Option<Vec<String>>)>,
    answers: Vec<String>,
}

impl Driver {
    pub(super) fn msg(&mut self, msg: Message) -> Msg {
        let Message { id, input, note } = msg;
        self.seq += 1;
        Msg {
            id,
            seq: self.seq,
            input,
            note,
            shown: false,
        }
    }

    pub(super) fn hold(&mut self, msg: Msg) {
        let at = self
            .held
            .iter()
            .position(|m| m.seq > msg.seq)
            .unwrap_or(self.held.len());
        self.held.insert(at, msg);
    }

    fn steering(&self) -> bool {
        self.pending
            .values()
            .any(|k| matches!(k, RpcKind::Steer { .. }))
    }

    fn has_ended(&self, turn: &str) -> bool {
        self.ended.iter().any(|t| t == turn)
    }

    fn ran(&self, turn: &str) -> bool {
        self.has_ended(turn) || matches!(&self.native, Native::Active(a) if a == turn)
    }

    fn end(&mut self, turn: &str) {
        if self.ended.len() >= 64 {
            self.ended.pop_front();
        }
        self.ended.push_back(turn.to_string());
    }

    fn owns(&self, params: &Value) -> bool {
        match params["turnId"].as_str() {
            None => true,
            Some(t) => match &self.native {
                Native::Active(a) => a == t,
                Native::Awaiting => !self.has_ended(t),
                Native::None => false,
            },
        }
    }

    fn child_of<'a>(&self, params: &'a Value) -> Option<&'a str> {
        params["threadId"]
            .as_str()
            .filter(|t| !self.thread_id.is_empty() && *t != self.thread_id)
    }
}

pub async fn run(mut ctx: SessionCtx) {
    let failed = drive(&mut ctx).await.err().filter(|e| !e.is::<GaveUp>());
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
    let bin = install::install(ctx.out.saying()).await?;
    let turn = mcp::CurrentTurn::default();
    let servers = mcp::serve_all(ctx, &turn)?;
    let mcp_servers = (!servers.is_empty())
        .then(|| mcp_servers(&servers))
        .transpose()?;
    let telemetry_off = super::telemetry_off(
        &ctx.spec.agent_env,
        ctx.spec.shared.as_ref().is_none_or(|s| s.telemetry),
    );
    let auth = super::auth::auth_for(&ctx.spec.agent_env, ctx.tokens.clone())?;
    let mut cmd = client::command(&bin, &ctx.cwd, &ctx.spec.agent_env, &auth, telemetry_off);
    crate::agents::session_env(&mut cmd, ctx);
    let rec = crate::agents::record::Recorder::open(
        ctx.spec.thread,
        json!({ "agent": "codex", "settings": ctx.spec.settings }),
    );
    let mut rpc = Rpc::spawn(cmd, auth, rec)?;
    let result = talk(ctx, &mut rpc, mcp_servers, turn).await;
    rpc.kill().await;
    drop(servers);
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.is::<EndedTurn>() || e.is::<GaveUp>() => Err(e),
        Err(e) => {
            let tail = rpc.tail().await;
            Err(anyhow!(with_output(format!("{e:#}"), &tail)))
        }
    }
}

fn mcp_servers(servers: &[mcp::Socket]) -> Result<Value> {
    let mut all = serde_json::Map::new();
    for s in servers {
        let (command, args) = s.command()?;
        let mut config = json!({
            "command": command,
            "args": args,
            "tool_timeout_sec": mcp::LONGEST_CALL.as_secs(),
        });
        if !s.asks_first {
            config["default_tools_approval_mode"] = json!("approve");
        }
        all.insert(s.name.clone(), config);
    }
    Ok(Value::Object(all))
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
        native: Native::None,
        ended: VecDeque::new(),
        kept: false,
        stop_asked: false,
        stopping: false,
        early: vec![],
        pending: HashMap::new(),
        held: VecDeque::new(),
        reserved: None,
        after: None,
        seq: 0,
        kids: Kids::default(),
        current: current.clone(),
        instructions: None,
        last: None,
        look: vec![],
        answers: vec![],
    };
    if let Some(msg) = ctx.initial.take() {
        driver.reserved = Some(driver.msg(msg));
    } else {
        ctx.out.status(ThreadStatus::Idle);
    }
    if let Err(e) = start(ctx, rpc, &mut st, &mut driver, mcp_servers).await {
        return start_failed(ctx, &mut st, &mut driver, e).await;
    }
    if let Some(msg) = driver.reserved.take() {
        if st.turns.is_open() {
            prompt(
                ctx,
                rpc,
                &mut st,
                &mut driver,
                msg.note.as_deref(),
                &msg.input,
            )
            .await?;
        } else {
            begin(ctx, rpc, &mut st, &mut driver, msg).await?;
        }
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
    if let Err(e) = client::authenticate(rpc).await {
        if ctx.managed || driver.reserved.is_none() || !e.is::<SignedOut>() {
            return Err(e);
        }
        super::sign_in::in_the_thread(ctx, rpc, st, driver).await?;
    }
    let config = config_for(
        &ctx.out,
        &ctx.spec.agent_env,
        ctx.spec.shared.as_ref(),
        mcp_servers,
    );
    let instructions = crate::agents::runtime_context(ctx);
    let params = thread_params(&ctx.spec.settings, &ctx.cwd, &instructions, config)?;
    let label = "Codex";
    let opened: Result<Value> = if let Some(id) = &ctx.spec.resume_session {
        let mut p = params.clone();
        p["threadId"] = json!(id);
        p["excludeTurns"] = json!(true);
        match rpc.call("thread/resume", p).await? {
            Ok(r) => Ok(r),
            Err((_, m)) => return Err(SessionLost(format!("{label} couldn't reopen this conversation ({m}). Your saved conversation was kept, so its history isn't lost. Try sending your message again.")).into()),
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
            Err((_, m)) => return Err(SessionLost(format!("{label} couldn't fork that conversation ({m}). Your saved conversation was kept, so its history isn't lost. Try sending your message again.")).into()),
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
    if let (Some(_), Some(last)) = (&ctx.spec.resume_session, &ctx.spec.resume_at) {
        super::rewind::back_to(rpc, &driver.thread_id, last).await?;
        driver.last = Some(last.clone());
    }
    if let Some(m) = opened["model"].as_str() {
        st.model = Some(m.to_string());
    }
    if let Ok(Ok(models)) = rpc.call("model/list", json!({})).await {
        st.models = super::stream::models_of(&models);
        if st.model.is_none() {
            st.model = super::listed::default_model(&models);
        }
    }
    if let Ok(Ok(found)) = rpc.call("skills/list", json!({ "cwds": [ctx.cwd] })).await {
        st.skills = super::skills::listed(&found);
    }
    let limits = rpc.request("account/rateLimits/read", json!({})).await?;
    driver.pending.insert(limits, RpcKind::Limits);
    driver.kept = ctx.spec.resume_session.is_some() || ctx.spec.fork_of.is_some();
    driver.instructions = driver.kept.then_some(instructions);
    announce(ctx, st, driver);
    Ok(())
}

async fn read_limits(ctx: &SessionCtx, rpc: &mut Rpc, st: &mut State) -> Result<()> {
    if let Ok(limits) = rpc.call("account/rateLimits/read", json!({})).await? {
        show_limits(ctx, st, &limits, true);
    }
    Ok(())
}

fn show_limits(ctx: &SessionCtx, st: &mut State, snapshot: &Value, complete: bool) {
    if let Some(usage) = windows_of(snapshot, complete) {
        st.limits.read(&usage.windows, complete);
        ctx.out.usage(usage);
    }
}

async fn start_failed(
    ctx: &mut SessionCtx,
    st: &mut State,
    driver: &mut Driver,
    e: anyhow::Error,
) -> Result<()> {
    let reserved = driver.reserved.take().filter(|_| !st.turns.is_open());
    if e.is::<GaveUp>() || reserved.is_none() && !st.turns.is_open() {
        return Err(e);
    }
    let lost = e.is::<SessionLost>();
    let text = format!("{e:#}");
    if let Some(msg) = reserved {
        start_turn(ctx, st, msg.id, msg.input);
    }
    give_back_all(ctx, st, driver);
    st.turns.session_lost = lost;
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
                return Err(exited(ctx, rpc, st, driver).await);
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

async fn exited(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
) -> anyhow::Error {
    give_back_all(ctx, st, driver);
    let open = st.turns.is_open();
    let text = stopped("Codex", rpc.how_it_ended().await.trim());
    st.commands.lose_unfinished();
    finish_turn(ctx, st, TurnOutcome::Failed, Some(text.clone()));
    nothing_runs(ctx, st);
    if open {
        EndedTurn(text).into()
    } else {
        anyhow!("it exited")
    }
}

fn give_back(ctx: &SessionCtx, st: &State, msg: Msg) {
    if !msg.shown
        && let Some(turn) = st.turns.open_or_last()
    {
        ctx.out.user_message(&turn, &msg.id, msg.input);
    }
    ctx.out.unread(&msg.id);
}

pub(super) fn give_back_all(ctx: &SessionCtx, st: &State, driver: &mut Driver) {
    let mut msgs = std::mem::take(&mut driver.early);
    msgs.extend(driver.held.drain(..));
    let steering: Vec<u64> = driver
        .pending
        .iter()
        .filter(|(_, k)| matches!(k, RpcKind::Steer { .. }))
        .map(|(id, _)| *id)
        .collect();
    for id in steering {
        if let Some(RpcKind::Steer { msg, .. }) = driver.pending.remove(&id) {
            msgs.push(msg);
        }
    }
    msgs.sort_by_key(|m| m.seq);
    for msg in msgs {
        give_back(ctx, st, msg);
    }
}

fn announce(ctx: &SessionCtx, st: &State, driver: &Driver) {
    if !driver.kept {
        return;
    }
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
    ctx.out.event(Event::Session {
        session_id: driver.thread_id.clone(),
        model: current_model,
        cwd: ctx.cwd.to_string_lossy().to_string(),
        tools: vec![],
        slash_commands: std::iter::once("compact".to_string())
            .chain(st.skills.iter().map(|s| s.name.clone()))
            .collect(),
        permission_mode: st.settings.permission_mode.clone(),
        models: st.models.clone(),
        efforts,
        modes: HarnessInfo::of(AgentKind::Codex).modes,
        harness: Some(Box::new(HarnessInfo::of(AgentKind::Codex))),
        version: None,
    });
}

pub(super) fn start_turn(ctx: &SessionCtx, st: &mut State, turn: String, input: Vec<InputPart>) {
    st.failed = None;
    st.limited = false;
    st.began = Some(std::time::Instant::now());
    st.turns.start(&ctx.out, turn, input, &st.settings);
}

async fn begin(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    msg: Msg,
) -> Result<()> {
    driver.after = None;
    driver.kids.resume();
    start_turn(ctx, st, msg.id, msg.input.clone());
    prompt(ctx, rpc, st, driver, msg.note.as_deref(), &msg.input).await
}

async fn prompt(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    note: Option<&str>,
    input: &[InputPart],
) -> Result<()> {
    driver.native = Native::Awaiting;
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
    let policy = mode_policy(st.settings.permission_mode.as_deref()).ok_or_else(|| {
        anyhow!(
            "{}",
            refused_mode(st.settings.permission_mode.as_deref()).unwrap_or_default()
        )
    })?;
    let mut params = json!({
        "threadId": driver.thread_id,
        "input": user_input(note, input, &crate::images::Shelf::here(), &st.skills),
        "approvalPolicy": policy.approval,
        "approvalsReviewer": policy.reviewer,
        "sandboxPolicy": sandbox_policy(policy.sandbox, &ctx.cwd, &ctx.extra_dirs),
    });
    if let Some(text) = &driver.instructions {
        params["additionalContext"] = json!({
            "corra": { "kind": "application", "value": format!("{NOW_HOLDS}\n\n{text}") }
        });
    }
    let model = st.settings.model.clone().or_else(|| st.model.clone());
    if let Some(m) = &model {
        params["model"] = json!(m);
        st.model = Some(m.clone());
    }
    let mut effort = None;
    if let Some(e) = &st.settings.effort {
        let offered: Vec<String> = model
            .as_ref()
            .and_then(|m| st.models.iter().find(|c| &c.id == m))
            .and_then(|c| c.efforts.as_ref())
            .map(|list| list.iter().map(|c| c.id.clone()).collect())
            .unwrap_or_default();
        let nearest = corra_proto::settings::nearest_effort(e, &offered);
        params["effort"] = json!(effort.insert(nearest.unwrap_or_else(|| e.clone())));
    }
    if let Some(m) = &model {
        params["collaborationMode"] = json!({
            "mode": if st.planning() { "plan" } else { "default" },
            "settings": { "model": m, "reasoning_effort": effort, "developer_instructions": null },
        });
    }
    let id = rpc.request("turn/start", params).await?;
    driver.pending.insert(id, RpcKind::TurnStart);
    Ok(())
}

fn show(ctx: &SessionCtx, st: &State, msg: &mut Msg) {
    if msg.shown {
        return;
    }
    if let Some(turn) = st.turns.open() {
        ctx.out.user_message(turn, &msg.id, msg.input.clone());
        msg.shown = true;
    }
}

async fn steer(
    rpc: &mut Rpc,
    skills: &[Skill],
    driver: &mut Driver,
    msg: Msg,
    expected: String,
) -> Result<()> {
    let id = rpc
        .request(
            "turn/steer",
            json!({
                "threadId": driver.thread_id,
                "input": user_input(msg.note.as_deref(), &msg.input, &crate::images::Shelf::here(), skills),
                "expectedTurnId": expected,
                "clientUserMessageId": msg.id,
            }),
        )
        .await?;
    driver.pending.insert(
        id,
        RpcKind::Steer {
            msg,
            stopped: false,
        },
    );
    Ok(())
}

async fn terminate(rpc: &mut Rpc, driver: &mut Driver, thread: &str, process: &str) -> Result<()> {
    let id = rpc
        .request(
            "thread/backgroundTerminals/terminate",
            json!({ "threadId": thread, "processId": process }),
        )
        .await?;
    driver.pending.insert(id, RpcKind::Terminate);
    Ok(())
}

async fn interrupt(
    rpc: &mut Rpc,
    st: &State,
    driver: &mut Driver,
    thread: String,
    turn: String,
) -> Result<()> {
    let id = rpc
        .request(
            "turn/interrupt",
            json!({ "threadId": thread, "turnId": turn }),
        )
        .await?;
    let keep = st.commands.left_in(&thread);
    driver
        .pending
        .insert(id, RpcKind::Interrupt { thread, turn, keep });
    Ok(())
}

async fn on_send(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    msg: Message,
) -> Result<()> {
    let msg = driver.msg(msg);
    if let Some(request) = plan_asked(st) {
        decide_plan(ctx, rpc, st, driver, &request, KEEP_PLANNING).await?;
    }
    for request in wondered(st) {
        hear(ctx, rpc, st, driver, &request, RequestResponse::Cancelled).await?;
    }
    if !st.turns.is_open() {
        if st.asks.is_empty() && driver.held.is_empty() && !driver.steering() {
            return begin(ctx, rpc, st, driver, msg).await;
        }
        driver.hold(msg);
        return Ok(());
    }
    if is_compact(&msg.input) || !st.asks.is_empty() || st.compacting || driver.stopping {
        driver.hold(msg);
        return Ok(());
    }
    match &driver.native {
        Native::Active(turn) => {
            let turn = turn.clone();
            steer(rpc, &st.skills, driver, msg, turn).await
        }
        Native::Awaiting => {
            driver.early.push(msg);
            Ok(())
        }
        Native::None => {
            driver.hold(msg);
            Ok(())
        }
    }
}

async fn on_interrupt(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
) -> Result<()> {
    let mut msgs = std::mem::take(&mut driver.early);
    msgs.extend(driver.held.drain(..));
    for msg in msgs {
        give_back(ctx, st, msg);
    }
    for kind in driver.pending.values_mut() {
        if let RpcKind::Steer { stopped, .. } = kind {
            *stopped = true;
        }
    }
    let ids: Vec<String> = st.asks.ids();
    for id in ids {
        answer(ctx, rpc, st, &id, RequestResponse::Cancelled).await?;
    }
    for (child, turn) in driver.kids.stop_all() {
        interrupt(rpc, st, driver, child, turn).await?;
    }
    if st.turns.is_open() {
        driver.stopping = true;
        match &driver.native {
            Native::Active(turn) => {
                let (thread, turn) = (driver.thread_id.clone(), turn.clone());
                interrupt(rpc, st, driver, thread, turn).await?;
            }
            Native::Awaiting => driver.stop_asked = true,
            Native::None => {
                let last = driver.last.clone();
                finish_turn_at(ctx, st, TurnOutcome::Interrupted, None, last, None);
                driver.stopping = false;
                driver.after = Some(ThreadStatus::Idle);
            }
        }
    } else {
        driver.after = Some(ThreadStatus::Idle);
    }
    settle(ctx, rpc, st, driver).await
}

async fn on_command(
    ctx: &mut SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    cmd: SessionCmd,
) -> Result<bool> {
    match cmd {
        SessionCmd::Send {
            id,
            input,
            settings,
        } => {
            let msg = Message {
                id,
                input,
                note: None,
            };
            if let Some(text) = settings
                .as_ref()
                .and_then(|s| refused_mode(s.permission_mode.as_deref()))
            {
                refuse(ctx, st, driver, msg, text);
                return Ok(true);
            }
            if let Some(s) = settings {
                apply_settings(ctx, rpc, st, driver, s).await;
            }
            on_send(ctx, rpc, st, driver, msg).await?;
        }
        SessionCmd::Interrupt => on_interrupt(ctx, rpc, st, driver).await?,
        SessionCmd::Respond { request, response } => {
            if plan_asked(st).as_ref() == Some(&request) {
                decide_plan(ctx, rpc, st, driver, &request, response).await?;
            } else if wondered(st).contains(&request) {
                hear(ctx, rpc, st, driver, &request, response).await?;
            } else {
                answer(ctx, rpc, st, &request, response).await?;
            }
            asks_moved(ctx, rpc, st, driver).await?;
        }
        SessionCmd::Settings(s) => {
            if let Some(text) = refused_mode(s.permission_mode.as_deref()) {
                ctx.out.notice(NoticeLevel::Error, text);
                return Ok(true);
            }
            apply_settings(ctx, rpc, st, driver, s).await;
            asks_moved(ctx, rpc, st, driver).await?;
        }
        SessionCmd::Stop => {
            give_back_all(ctx, st, driver);
            st.commands.lose_unfinished();
            finish_turn(ctx, st, TurnOutcome::Interrupted, None);
            nothing_runs(ctx, st);
            return Ok(false);
        }
        SessionCmd::StopTask { tool } => stop_task(rpc, st, driver, &tool).await?,
        SessionCmd::SignIn { .. } => {}
    }
    Ok(true)
}

fn nothing_runs(ctx: &SessionCtx, st: &mut State) {
    st.commands.clear(&ctx.out, &mut st.work);
    st.work.set(&ctx.out, vec![]);
}

async fn stop_task(rpc: &mut Rpc, st: &State, driver: &mut Driver, tool: &str) -> Result<()> {
    for (child, turn) in driver.kids.running_under(tool) {
        interrupt(rpc, st, driver, child, turn).await?;
    }
    if let Some((thread, process)) = st.commands.process(tool) {
        terminate(rpc, driver, &thread, &process).await?;
    }
    Ok(())
}

async fn look(rpc: &mut Rpc, driver: &mut Driver) -> Result<()> {
    for (thread, keep) in std::mem::take(&mut driver.look) {
        let id = rpc
            .request(
                "thread/backgroundTerminals/list",
                json!({ "threadId": thread }),
            )
            .await?;
        driver
            .pending
            .insert(id, RpcKind::Terminals { thread, keep });
    }
    Ok(())
}

fn refuse(ctx: &SessionCtx, st: &mut State, driver: &mut Driver, msg: Message, text: String) {
    let msg = driver.msg(msg);
    if st.turns.is_open() {
        ctx.out.notice(NoticeLevel::Error, text);
        give_back(ctx, st, msg);
        return;
    }
    start_turn(ctx, st, msg.id, msg.input);
    finish_turn(ctx, st, TurnOutcome::Failed, Some(text));
    ctx.out.status(ThreadStatus::Error);
}

async fn asks_moved(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
) -> Result<()> {
    if !st.asks.is_empty() {
        return Ok(());
    }
    if !st.turns.is_open() {
        driver.after.get_or_insert(ThreadStatus::Idle);
        return settle(ctx, rpc, st, driver).await;
    }
    if driver.stopping || st.compacting {
        return Ok(());
    }
    while let Some(front) = driver.held.front() {
        if is_compact(&front.input) {
            break;
        }
        match &driver.native {
            Native::Active(turn) => {
                let turn = turn.clone();
                let msg = driver.held.pop_front().unwrap();
                steer(rpc, &st.skills, driver, msg, turn).await?;
            }
            Native::Awaiting => {
                let msg = driver.held.pop_front().unwrap();
                driver.early.push(msg);
            }
            Native::None => break,
        }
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
        announce(ctx, st, driver);
    }
    if bypassing(st) {
        let ids: Vec<String> = st
            .asks
            .iter()
            .filter(|(_, a)| {
                !matches!(
                    a.kind,
                    AskKind::Question { .. }
                        | AskKind::Plan { .. }
                        | AskKind::Wonder { .. }
                        | AskKind::Form { .. }
                )
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Err(e) =
                answer(ctx, rpc, st, &id, RequestResponse::Allow { always: false }).await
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
        (AskKind::Plan { item }, _) => {
            let status = if matches!(response, RequestResponse::Allow { .. }) {
                ToolStatus::Completed
            } else {
                ToolStatus::Denied
            };
            close_plan(ctx, st, item.clone(), status);
            st.asks
                .resolved(&ctx.out, request, response, st.turns.is_open());
            return Ok(());
        }
        (AskKind::Wonder { .. }, _) => {
            st.asks
                .resolved(&ctx.out, request, response, st.turns.is_open());
            return Ok(());
        }
        (AskKind::Form { form }, _) => form.reply(&response),
        (AskKind::McpTool, RequestResponse::Allow { always }) => {
            let mut reply = json!({ "action": "accept", "content": {} });
            if *always {
                reply["_meta"] = json!({ "persist": "session" });
            }
            reply
        }
        (AskKind::McpTool, RequestResponse::Cancelled) => json!({ "action": "cancel" }),
        (AskKind::McpTool, _) => json!({ "action": "decline" }),
        (AskKind::Question { ids }, RequestResponse::Answers { answers }) => {
            let mut map = serde_json::Map::new();
            for (id, picked) in ids.iter().zip(answers) {
                map.insert(id.clone(), json!({ "answers": picked }));
            }
            json!({ "answers": Value::Object(map) })
        }
        (AskKind::Question { .. }, _) => json!({ "answers": {} }),
        (AskKind::Permissions { permissions }, RequestResponse::Allow { always }) => {
            json!({
                "permissions": granted(permissions),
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
        (_, RequestResponse::Cancelled) => {
            json!({ "decision": "cancel" })
        }
    };
    rpc.reply(&ask.rpc, result).await?;
    st.asks
        .resolved(&ctx.out, request, response, st.turns.is_open());
    Ok(())
}

fn wondered(st: &State) -> Vec<String> {
    st.asks
        .iter()
        .filter(|(_, a)| matches!(a.kind, AskKind::Wonder { .. }))
        .map(|(id, _)| id.clone())
        .collect()
}

async fn hear(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    request: &str,
    response: RequestResponse,
) -> Result<()> {
    let asked = st.asks.iter().find(|(id, _)| *id == request);
    if let Some((_, Ask { kind, .. })) = asked
        && let (AskKind::Wonder { questions }, RequestResponse::Answers { answers }) =
            (kind, &response)
    {
        let said = questions.iter().zip(answers);
        let lines: Vec<String> = said
            .map(|(question, picked)| format!("{question}\n{}", picked.join(", ")))
            .collect();
        driver.answers.push(lines.join("\n\n"));
    }
    answer(ctx, rpc, st, request, response).await?;
    tell_answers(ctx, rpc, st, driver).await?;
    if driver.native == Native::None && st.turns.is_open() && st.asks.is_empty() {
        ended_turn(ctx, st, driver, TurnOutcome::Completed, None, None);
    }
    Ok(())
}

async fn tell_answers(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
) -> Result<()> {
    if driver.answers.is_empty() || driver.native == Native::Awaiting {
        return Ok(());
    }
    let text = std::mem::take(&mut driver.answers).join("\n\n");
    let Native::Active(turn) = &driver.native else {
        return prompt(ctx, rpc, st, driver, None, &[InputPart::Text { text }]).await;
    };
    let input = [InputPart::Text { text: text.clone() }];
    let id = rpc
        .request(
            "turn/steer",
            json!({
                "threadId": driver.thread_id,
                "input": user_input(None, &input, &crate::images::Shelf::here(), &[]),
                "expectedTurnId": turn,
            }),
        )
        .await?;
    driver.pending.insert(id, RpcKind::Answer { text });
    Ok(())
}

fn plan_asked(st: &State) -> Option<String> {
    let mut asks = st.asks.iter();
    asks.find(|(_, a)| matches!(a.kind, AskKind::Plan { .. }))
        .map(|(id, _)| id.clone())
}

fn rest(ctx: &SessionCtx, st: &mut State, driver: &mut Driver, native: &str) {
    driver.native = Native::None;
    driver.last = Some(native.to_string());
    let early = std::mem::take(&mut driver.early);
    for m in early {
        driver.hold(m);
    }
    st.close_text(ctx);
    st.retries = 0;
}

fn ask_plan(ctx: &SessionCtx, st: &mut State, driver: &mut Driver, native: &str, item: Item) {
    rest(ctx, st, driver, native);
    let turn = st.current_turn(ctx);
    ctx.out.started(turn.clone(), item.clone());
    let mut plan = String::new();
    if let ItemBody::ToolCall { input, .. } = &item.body {
        plan.push_str(input["plan"].as_str().unwrap_or_default());
    }
    st.asks.ask(
        &ctx.out,
        format!("codex-{}", uuid::Uuid::now_v7()),
        turn,
        AgentRequest::PlanApproval { plan },
        Ask {
            rpc: Value::Null,
            kind: AskKind::Plan { item },
        },
    );
}

async fn decide_plan(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    request: &str,
    response: RequestResponse,
) -> Result<()> {
    let starts = matches!(response, RequestResponse::Allow { .. });
    answer(ctx, rpc, st, request, response).await?;
    if !starts {
        ended_turn(ctx, st, driver, TurnOutcome::Completed, None, None);
        return Ok(());
    }
    if st.planning() {
        let settings = AgentSettings {
            permission_mode: Some(AFTER_PLAN.into()),
            ..Default::default()
        };
        st.settings.merge(&settings);
        ctx.out.event(Event::SettingsChanged { settings });
        announce(ctx, st, driver);
    }
    let go = InputPart::Text { text: GO.into() };
    prompt(ctx, rpc, st, driver, None, &[go]).await
}

pub(super) fn finish_turn(
    ctx: &SessionCtx,
    st: &mut State,
    outcome: TurnOutcome,
    error: Option<String>,
) {
    finish_turn_at(ctx, st, outcome, error, None, None);
}

fn finish_turn_at(
    ctx: &SessionCtx,
    st: &mut State,
    outcome: TurnOutcome,
    error: Option<String>,
    anchor: Option<String>,
    resets_at: Option<i64>,
) {
    st.close_text(ctx);
    st.retries = 0;
    st.complete_open_tools(ctx, outcome != TurnOutcome::Completed);
    let usage = st.usage();
    st.turns
        .end(&ctx.out, outcome, Some(usage), error, anchor, resets_at);
}

async fn settle(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
) -> Result<()> {
    look(rpc, driver).await?;
    if st.turns.is_open() || !st.asks.is_empty() || driver.steering() {
        return Ok(());
    }
    if let Some(msg) = driver.held.pop_front() {
        return begin(ctx, rpc, st, driver, msg).await;
    }
    if let Some(status) = driver.after.take() {
        ctx.out.status(status);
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
                rpc.reply(&id, super::auth::refresh_result(&creds)).await?;
            }
            Err(e) => rpc.reply_error(&id, -32000, &e).await?,
        },
        (
            Some(
                kind @ ("item/commandExecution/requestApproval"
                | "item/fileChange/requestApproval"
                | "item/permissions/requestApproval"
                | "item/tool/requestUserInput"
                | "mcpServer/elicitation/request"),
            ),
            Some(id),
        ) => {
            on_request(ctx, rpc, st, driver, kind, id, &msg["params"]).await?;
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
                on_reply(ctx, rpc, st, driver, kind, &msg).await?;
                settle(ctx, rpc, st, driver).await?;
            }
        }
        (None, None) => {}
    }
    Ok(())
}

struct Route {
    turn: String,
    child: Option<String>,
}

impl Route {
    fn tool_call(&self, params: &Value) -> Option<String> {
        let item = params["itemId"].as_str().filter(|s| !s.is_empty())?;
        Some(match &self.child {
            Some(c) => children::item_id(c, item),
            None => item.to_string(),
        })
    }
}

async fn on_request(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    kind: &str,
    id: Value,
    params: &Value,
) -> Result<()> {
    let child = driver.child_of(params).map(String::from);
    let refused = driver.stopping || child.as_deref().is_some_and(|c| driver.kids.stopped(c));
    if refused {
        let decline = match kind {
            "item/permissions/requestApproval" => json!({ "permissions": {}, "scope": "turn" }),
            "item/tool/requestUserInput" => json!({ "answers": {} }),
            "mcpServer/elicitation/request" => json!({ "action": "cancel" }),
            _ => json!({ "decision": "cancel" }),
        };
        return rpc.reply(&id, decline).await;
    }
    let turn = match (st.turns.open(), st.turns.last()) {
        (Some(t), _) | (None, Some(t)) => t.clone(),
        (None, None) => st.current_turn(ctx),
    };
    let route = Route { turn, child };
    match kind {
        "item/commandExecution/requestApproval" => {
            on_command_approval(ctx, rpc, st, &route, &id, params).await
        }
        "item/fileChange/requestApproval" => {
            on_file_approval(ctx, rpc, st, &route, &id, params).await
        }
        "item/permissions/requestApproval" => {
            on_permissions(ctx, rpc, st, &route, &id, params).await
        }
        "mcpServer/elicitation/request"
            if params["_meta"]["codex_approval_kind"] == "mcp_tool_call" =>
        {
            on_mcp_approval(ctx, rpc, st, &route, &id, params).await
        }
        "mcpServer/elicitation/request" => {
            if on_elicitation(ctx, st, &route, id.clone(), params) {
                return Ok(());
            }
            rpc.reply(&id, json!({ "action": "decline" })).await
        }
        _ => {
            if on_question(ctx, st, &route, id.clone(), params) {
                return Ok(());
            }
            rpc.reply(&id, json!({ "answers": {} })).await
        }
    }
}

async fn on_reply(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    kind: RpcKind,
    msg: &Value,
) -> Result<()> {
    let Some(e) = msg.get("error") else {
        match kind {
            RpcKind::TurnStart => {
                if let Some(t) = msg["result"]["turn"]["id"].as_str() {
                    known(rpc, st, driver, t).await?;
                }
            }
            RpcKind::Steer { mut msg, .. } => {
                show(ctx, st, &mut msg);
                if !msg.shown
                    && let Some(turn) = st.turns.last()
                {
                    ctx.out.user_message(turn, &msg.id, msg.input);
                }
            }
            RpcKind::Limits => show_limits(ctx, st, &msg["result"], true),
            RpcKind::Terminals { thread, keep } => {
                let listed = msg["result"]["data"].as_array().into_iter().flatten();
                let running: Vec<&str> = listed.filter_map(|t| t["processId"].as_str()).collect();
                st.commands.only(&ctx.out, &mut st.work, &thread, &running);
                if let Some(keep) = keep {
                    for process in running.iter().filter(|p| !keep.iter().any(|k| k == *p)) {
                        terminate(rpc, driver, &thread, process).await?;
                    }
                }
            }
            RpcKind::Interrupt { thread, keep, .. } => {
                driver.look.push((thread, Some(keep)));
                look(rpc, driver).await?;
            }
            RpcKind::Compact | RpcKind::Terminate | RpcKind::Answer { .. } => {}
        }
        return Ok(());
    };
    let text = e["message"]
        .as_str()
        .unwrap_or("Codex refused the request")
        .to_string();
    match kind {
        RpcKind::Steer { msg, stopped } => {
            if e["code"].as_i64() == Some(-32600) && !stopped {
                driver.hold(msg);
            } else {
                give_back(ctx, st, msg);
            }
        }
        RpcKind::Interrupt { thread, turn, .. } => {
            if thread != driver.thread_id || driver.has_ended(&turn) {
                tracing::debug!("codex didn't interrupt {thread} {turn}: {text}");
            } else if text.contains("no active turn")
                && driver.native == Native::Active(turn.clone())
                && st.turns.is_open()
            {
                driver.end(&turn);
                ended_turn(ctx, st, driver, TurnOutcome::Interrupted, None, None);
            } else {
                ctx.out.notice(
                    NoticeLevel::Warning,
                    format!("Codex didn't interrupt: {text}"),
                );
            }
        }
        RpcKind::Limits => tracing::debug!("codex gave no limits: {text}"),
        RpcKind::Terminals { thread, .. } => {
            tracing::debug!("codex listed no commands: {text}");
            st.commands.only(&ctx.out, &mut st.work, &thread, &[]);
        }
        RpcKind::Answer { text } => {
            driver.answers.insert(0, text);
            if driver.native == Native::None && st.turns.is_open() {
                tell_answers(ctx, rpc, st, driver).await?;
            }
        }
        RpcKind::Terminate => ctx.out.notice(
            NoticeLevel::Warning,
            format!("Codex didn't stop it: {text}"),
        ),
        RpcKind::TurnStart | RpcKind::Compact => {
            st.compacting = false;
            st.failed = Some(text);
            let early = std::mem::take(&mut driver.early);
            for m in early {
                driver.hold(m);
            }
            if st.turns.is_open() {
                let failed = st.failed.clone();
                ended_turn(ctx, st, driver, TurnOutcome::Failed, failed, None);
            } else {
                driver.native = Native::None;
            }
        }
    }
    Ok(())
}

fn ended_turn(
    ctx: &SessionCtx,
    st: &mut State,
    driver: &mut Driver,
    outcome: TurnOutcome,
    error: Option<String>,
    resets_at: Option<i64>,
) {
    let anchor = match std::mem::replace(&mut driver.native, Native::None) {
        Native::Active(turn) => Some(turn),
        Native::Awaiting | Native::None => driver.last.take(),
    };
    driver.last.clone_from(&anchor);
    driver.stop_asked = false;
    driver.stopping = false;
    let early = std::mem::take(&mut driver.early);
    for m in early {
        driver.hold(m);
    }
    let failed = error.is_some();
    let thread = &driver.thread_id;
    if st.commands.left_behind(&ctx.out, &mut st.work, thread) {
        driver.look.push((thread.clone(), None));
    }
    finish_turn_at(ctx, st, outcome, error, anchor, resets_at);
    driver.after = Some(if failed {
        ThreadStatus::Error
    } else {
        ThreadStatus::Idle
    });
    st.failed = None;
    st.compacting = false;
}

async fn known(rpc: &mut Rpc, st: &mut State, driver: &mut Driver, turn: &str) -> Result<()> {
    if driver.native != Native::Awaiting || driver.has_ended(turn) {
        return Ok(());
    }
    driver.native = Native::Active(turn.to_string());
    if driver.stop_asked {
        driver.stop_asked = false;
        let thread = driver.thread_id.clone();
        return interrupt(rpc, st, driver, thread, turn.to_string()).await;
    }
    let early = std::mem::take(&mut driver.early);
    for msg in early {
        if st.compacting {
            driver.hold(msg);
        } else {
            steer(rpc, &st.skills, driver, msg, turn.to_string()).await?;
        }
    }
    Ok(())
}

async fn turn_started(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    params: &Value,
) -> Result<()> {
    let Some(turn) = params["turn"]["id"].as_str() else {
        return Ok(());
    };
    if !driver.kept {
        driver.kept = true;
        announce(ctx, st, driver);
    }
    if driver.has_ended(turn) {
        return Ok(());
    }
    match &driver.native {
        Native::Awaiting => {
            known(rpc, st, driver, turn).await?;
            tell_answers(ctx, rpc, st, driver).await?;
        }
        Native::None if !st.turns.is_open() => {
            st.failed = None;
            st.limited = false;
            st.began = Some(std::time::Instant::now());
            driver.after = None;
            driver.kids.resume();
            st.turns
                .wake(&ctx.out, &st.settings, Some("Continued on its own.".into()));
            driver.native = Native::Active(turn.to_string());
        }
        Native::None if !wondered(st).is_empty() => {
            driver.native = Native::Active(turn.to_string());
        }
        Native::None | Native::Active(_) => {}
    }
    Ok(())
}

fn hit_limit(error: &Value) -> bool {
    error["codexErrorInfo"] == "usageLimitExceeded"
}

pub(super) fn keep_end(output: &mut String, more: &str) {
    output.push_str(more);
    if output.len() > 2 * OUTPUT_KEPT {
        let from = output.len() - OUTPUT_KEPT;
        let from = (from..output.len()).find(|&i| output.is_char_boundary(i));
        output.drain(..from.unwrap_or(0));
    }
}

async fn limit_reset(ctx: &SessionCtx, rpc: &mut Rpc, st: &mut State) -> Result<Option<i64>> {
    if st.limits.reset().is_none()
        && let Ok(read) = tokio::time::timeout(LIMITS_WAIT, read_limits(ctx, rpc, st)).await
    {
        read?;
    }
    Ok(st.limits.reset())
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
    let Some(id) = turn["id"].as_str() else {
        return Ok(());
    };
    if driver.has_ended(id) {
        return Ok(());
    }
    let ours = match &driver.native {
        Native::Active(a) => a == id,
        Native::Awaiting => true,
        Native::None => false,
    };
    if !ours || !st.turns.is_open() {
        return Ok(());
    }
    driver.end(id);
    let limited = st.limited || hit_limit(&turn["error"]);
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
    if let Some(plan) = st.plan.take() {
        if outcome == TurnOutcome::Completed && st.planning() && !driver.stopping {
            ask_plan(ctx, st, driver, id, plan);
            return Ok(());
        }
        close_plan(ctx, st, plan, ToolStatus::Completed);
    }
    let unanswered = wondered(st);
    if outcome == TurnOutcome::Completed && !driver.stopping {
        let answered = !driver.answers.is_empty();
        if answered || !unanswered.is_empty() {
            rest(ctx, st, driver, id);
            return tell_answers(ctx, rpc, st, driver).await;
        }
    }
    for request in unanswered {
        answer(ctx, rpc, st, &request, RequestResponse::Cancelled).await?;
    }
    let resets_at = if limited && outcome == TurnOutcome::Failed {
        limit_reset(ctx, rpc, st).await?
    } else {
        None
    };
    ended_turn(ctx, st, driver, outcome, error, resets_at);
    Ok(())
}

fn count_tokens(ctx: &SessionCtx, st: &mut State, driver: &mut Driver, params: &Value) {
    let usage = &params["tokenUsage"];
    let turn = params["turnId"].as_str().unwrap_or_default();
    if let Some(child) = driver.child_of(params) {
        let model = driver.kids.model(child).unwrap_or_else(|| st.model_now());
        let running = driver.kids.runs(child, turn);
        st.meter.read(child, usage, &model, running);
        let now = usage["last"]["totalTokens"].as_u64().filter(|n| *n > 0);
        driver.kids.used(child, now);
        return;
    }
    let model = st.model_now();
    st.meter
        .read(&driver.thread_id, usage, &model, driver.ran(turn));
    if let Some(now) = usage["last"]["totalTokens"].as_u64().filter(|n| *n > 0) {
        st.context = Some(now);
        ctx.out.context(now, usage["modelContextWindow"].as_u64());
    }
}

async fn on_notification(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    method: &str,
    params: &Value,
) -> Result<()> {
    if method == "serverRequest/resolved" {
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
            asks_moved(ctx, rpc, st, driver).await?;
        }
        return Ok(());
    }
    if method == "account/rateLimits/updated" {
        show_limits(ctx, st, params, false);
        return Ok(());
    }
    if method == "account/login/completed" && params["success"] == false {
        let why = params["error"].as_str().unwrap_or("no reason given");
        ctx.out
            .notice(NoticeLevel::Error, rpc.auth.login_refused(why));
        return Ok(());
    }
    if method == "thread/tokenUsage/updated" {
        count_tokens(ctx, st, driver, params);
        return Ok(());
    }
    if method == "model/rerouted" {
        on_reroute(ctx, st, driver, params);
        return Ok(());
    }
    note_changes(st, driver, method, params);
    if let Some(child) = driver.child_of(params) {
        let child = child.to_string();
        let running = Running {
            work: &mut st.work,
            commands: &mut st.commands,
        };
        match driver
            .kids
            .on_notification(ctx, &st.turns, running, &child, method, params)
        {
            Next::Interrupt(turn) => interrupt(rpc, st, driver, child, turn).await?,
            Next::Look => {
                driver.look.push((child, None));
                look(rpc, driver).await?;
            }
            Next::Nothing => {}
        }
        return Ok(());
    }
    match method {
        "turn/started" => return turn_started(ctx, rpc, st, driver, params).await,
        "turn/completed" => {
            turn_completed(ctx, rpc, st, driver, params).await?;
            return settle(ctx, rpc, st, driver).await;
        }
        "thread/name/updated" => {
            if let Some(name) = params["threadName"].as_str().filter(|s| !s.is_empty()) {
                ctx.out.title(name.trim());
            }
            return Ok(());
        }
        "thread/goal/updated" if params["turnId"].is_string() => {
            on_goal(ctx, st, &params["goal"]);
            return Ok(());
        }
        "warning" | "configWarning" => {
            if let Some(summary) = params["summary"].as_str() {
                tracing::debug!("codex: {summary}");
            }
            return Ok(());
        }
        _ => {}
    }
    if method == "item/commandExecution/outputDelta"
        && let (Some(id), Some(more)) = (params["itemId"].as_str(), params["delta"].as_str())
    {
        st.commands.printed(id, more);
    }
    let here = st.turns.is_open() && driver.owns(params);
    if method == "item/completed"
        && let Some(id) = params["item"]["id"].as_str()
        && let Some(turn) = st.commands.ended(&ctx.out, &mut st.work, id)
        && !here
    {
        if let Some(view) = tool_view(&params["item"]) {
            complete_tool(ctx, &turn, id, view);
        }
        return Ok(());
    }
    if !here {
        tracing::debug!("codex: dropped {method} for a turn that isn't running");
        return Ok(());
    }
    match method {
        "item/started" => {
            if let Some(turn) = st.turns.open().cloned() {
                driver.kids.adopt(ctx, &mut st.work, &turn, &params["item"]);
            }
            if children::says(&params["item"]) {
                st.commands
                    .left_behind(&ctx.out, &mut st.work, &driver.thread_id);
            }
            on_item_started(ctx, st, &driver.thread_id, &params["item"]);
        }
        "item/completed" => {
            if let Some(turn) = st.turns.open().cloned() {
                driver.kids.adopt(ctx, &mut st.work, &turn, &params["item"]);
            }
            st.retries = 0;
            on_item_completed(ctx, st, &params["item"]);
        }
        "item/plan/delta" if st.planning() => {}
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
                keep_end(&mut t.output, d);
            }
        }
        "error" => {
            let message = params["error"]["message"]
                .as_str()
                .unwrap_or("Codex reported an error")
                .to_string();
            if params["willRetry"] == true {
                st.retries += 1;
                if st.retries == 2 {
                    let why = params["error"]["additionalDetails"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(|s| format!("\n\n{s}"))
                        .unwrap_or_default();
                    ctx.out.notice(
                        NoticeLevel::Warning,
                        format!("Codex lost its connection to OpenAI and keeps retrying.{why}"),
                    );
                }
            } else {
                st.failed = Some(message);
                st.limited = hit_limit(&params["error"]);
            }
        }
        _ => {}
    }
    Ok(())
}

fn note_changes(st: &mut State, driver: &Driver, method: &str, params: &Value) {
    let item = &params["item"];
    let (Some(id), "fileChange") = (item["id"].as_str(), item["type"].as_str().unwrap_or(""))
    else {
        return;
    };
    let id = match driver.child_of(params) {
        Some(child) => children::item_id(child, id),
        None => id.to_string(),
    };
    if method == "item/started" {
        st.changes.insert(id, item["changes"].clone());
    } else {
        st.changes.remove(&id);
    }
}

fn on_reroute(ctx: &SessionCtx, st: &mut State, driver: &Driver, params: &Value) {
    let (Some(from), Some(to)) = (params["fromModel"].as_str(), params["toModel"].as_str()) else {
        return;
    };
    let child = driver.child_of(params).is_some();
    let listed = st.models.iter().any(|c| c.id == to);
    let name = |id: &str| {
        let known = st.models.iter().find(|c| c.id == id);
        known.map_or_else(|| id.to_string(), |c| c.name.clone())
    };
    let why = match params["reason"].as_str() {
        Some("highRiskCyberActivity") => {
            "because OpenAI flagged the request as possible high-risk cyber activity".into()
        }
        other => other.map_or_else(String::new, |r| format!("(reason: {r})")),
    };
    ctx.out.model_switched(&ModelSwitch {
        agent: AgentKind::Codex,
        from: &name(from),
        to: &name(to),
        why: &why,
        told: "",
        lasts: match (child, listed) {
            (true, _) => Lasts::OneReply,
            (false, true) => Lasts::ThisThread,
            (false, false) => Lasts::ThisTurn,
        },
    });
    if child {
        return;
    }
    st.model = Some(to.to_string());
    if !listed {
        return;
    }
    let settings = AgentSettings {
        model: Some(to.to_string()),
        ..Default::default()
    };
    st.settings.merge(&settings);
    ctx.out.event(Event::SettingsChanged { settings });
    announce(ctx, st, driver);
}

fn on_item_started(ctx: &SessionCtx, st: &mut State, thread: &str, item: &Value) {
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
        "contextCompaction" => {
            st.compacted_from = st.context;
            st.compacts_since = Some(std::time::Instant::now());
        }
        "userMessage" | "hookPrompt" => {}
        _ => {
            if let Some(view) = tool_view(item) {
                let turn = st.current_turn(ctx);
                if item["type"] == "sleep" {
                    waits(ctx, st, &id, item["durationMs"].as_i64().unwrap_or(0));
                }
                st.commands.began(
                    Place {
                        thread,
                        turn: &turn,
                        id: id.clone(),
                        parent: None,
                    },
                    item,
                );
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

fn waits(ctx: &SessionCtx, st: &mut State, id: &str, ms: i64) {
    let now = now_ms();
    let wait = BackgroundWork {
        id: id.to_string(),
        kind: WorkKind::Wait,
        label: None,
        since: Some(now),
        until: Some(now + ms),
    };
    st.work.add(&ctx.out, wait);
}

fn on_goal(ctx: &SessionCtx, st: &mut State, goal: &Value) {
    let text = |k: &str| goal[k].as_str().unwrap_or_default().to_string();
    let now = (text("objective"), text("status"));
    if st.goal.as_ref() == Some(&now) {
        return;
    }
    let said = match now.1.as_str() {
        "active" => "Codex works towards a goal",
        "complete" => "Codex reached its goal",
        "blocked" => "Codex can't go on with its goal",
        "paused" => "Codex paused its goal",
        "usageLimited" | "budgetLimited" => "Codex ran out of budget for its goal",
        _ => return,
    };
    let text = format!("{said}: {}", now.0.trim());
    ctx.out.notice(NoticeLevel::Info, text);
    st.goal = Some(now);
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

fn granted(permissions: &Value) -> Value {
    let mut granted = serde_json::Map::new();
    for key in ["network", "fileSystem"] {
        if !permissions[key].is_null() {
            granted.insert(key.into(), permissions[key].clone());
        }
    }
    Value::Object(granted)
}

fn bypassing(st: &State) -> bool {
    let mode = st.settings.permission_mode.as_deref();
    matches!(mode, Some("bypassPermissions" | BYPASS_EVERYTHING))
}

async fn on_command_approval(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    route: &Route,
    id: &Value,
    params: &Value,
) -> Result<()> {
    if bypassing(st) {
        rpc.reply(id, json!({ "decision": "accept" })).await?;
        return Ok(());
    }
    let turn = route.turn.clone();
    let request_id = format!("codex-{}", uuid::Uuid::now_v7());
    let mut input = json!({
        "command": super::stream::typed(&params["command"]),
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
            tool_call: route.tool_call(params),
            for_session: params["availableDecisions"]
                .as_array()
                .is_none_or(|offered| offered.iter().any(|d| d == "acceptForSession")),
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
    route: &Route,
    id: &Value,
    params: &Value,
) -> Result<()> {
    if bypassing(st) {
        rpc.reply(id, json!({ "decision": "accept" })).await?;
        return Ok(());
    }
    let tool_call = route.tool_call(params);
    let changes = tool_call.as_ref().and_then(|t| st.changes.get(t));
    let accepts = st.settings.permission_mode.as_deref() == Some(super::ACCEPT_EDITS);
    if accepts && params["grantRoot"].is_null() {
        let mut roots = vec![ctx.cwd.clone()];
        roots.extend(ctx.extra_dirs.iter().cloned());
        if changes.is_some_and(|c| super::edits::stay_in(c, &roots)) {
            return rpc.reply(id, json!({ "decision": "accept" })).await;
        }
    }
    let mut input = json!({});
    if let Some(changes) = changes {
        input["changes"] = changes.clone();
    }
    let path = changes.and_then(|c| c[0]["path"].as_str());
    if let Some(path) = path.or(params["grantRoot"].as_str()) {
        input["file_path"] = json!(path);
    }
    let turn = route.turn.clone();
    let request_id = format!("codex-{}", uuid::Uuid::now_v7());
    st.asks.ask(
        &ctx.out,
        request_id,
        turn,
        AgentRequest::ToolApproval {
            tool: "Edit".into(),
            input,
            reason: params["reason"].as_str().map(String::from),
            tool_call,
            for_session: true,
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
    route: &Route,
    id: &Value,
    params: &Value,
) -> Result<()> {
    if bypassing(st) {
        rpc.reply(
            id,
            json!({ "permissions": granted(&params["permissions"]), "scope": "turn" }),
        )
        .await?;
        return Ok(());
    }
    let turn = route.turn.clone();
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
            tool_call: route.tool_call(params),
            for_session: true,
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

async fn on_mcp_approval(
    ctx: &SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    route: &Route,
    id: &Value,
    params: &Value,
) -> Result<()> {
    if bypassing(st) {
        return rpc
            .reply(id, json!({ "action": "accept", "content": {} }))
            .await;
    }
    let about = &params["_meta"];
    let server = params["serverName"].as_str().unwrap_or_default();
    let tool = about["tool_name"].as_str().unwrap_or_default();
    let input = Some(&about["tool_params"]).filter(|v| v.is_object());
    let persists = &about["persist"];
    st.asks.ask(
        &ctx.out,
        format!("codex-{}", uuid::Uuid::now_v7()),
        route.turn.clone(),
        AgentRequest::ToolApproval {
            tool: mcp_tool_name(server, tool),
            input: input.cloned().unwrap_or_else(|| json!({})),
            reason: None,
            tool_call: route.tool_call(params),
            for_session: persists == "session"
                || persists
                    .as_array()
                    .is_some_and(|p| p.iter().any(|p| p == "session")),
        },
        Ask {
            rpc: id.clone(),
            kind: AskKind::McpTool,
        },
    );
    Ok(())
}

fn on_elicitation(
    ctx: &SessionCtx,
    st: &mut State,
    route: &Route,
    id: Value,
    params: &Value,
) -> bool {
    let asked = forms::of_tool(
        &params["message"],
        &params["url"],
        &params["requestedSchema"],
        &Value::Null,
    );
    let Some((form, questions)) = asked else {
        return false;
    };
    st.asks.ask(
        &ctx.out,
        format!("codex-{}", uuid::Uuid::now_v7()),
        route.turn.clone(),
        AgentRequest::Question {
            questions,
            form: None,
        },
        Ask {
            rpc: id,
            kind: AskKind::Form { form },
        },
    );
    true
}

fn on_question(ctx: &SessionCtx, st: &mut State, route: &Route, id: Value, params: &Value) -> bool {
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
            options_only: false,
        })
        .collect();
    if questions.is_empty() {
        return false;
    }
    let ids: Vec<String> = params["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| q["id"].as_str().unwrap_or_default().to_string())
        .collect();
    let turn = route.turn.clone();
    let request_id = format!("codex-{}", uuid::Uuid::now_v7());
    st.asks.ask(
        &ctx.out,
        request_id,
        turn,
        AgentRequest::Question {
            questions,
            form: None,
        },
        Ask {
            rpc: id,
            kind: AskKind::Question { ids },
        },
    );
    true
}
