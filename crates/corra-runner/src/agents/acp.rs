use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::child::{JsonlChild, with_output};
use super::session::{Asks, Turns, Work};
use super::{SessionCmd, SessionCtx, mcp};

mod agent;
mod asks;
mod children;
mod open;
mod settings;
mod stream;
mod tools;
mod turn;

use agent::command;
pub use agent::{AcpAgent, ChildNotice, ChildUpdate};
use asks::{Ask, answer, form_fields, on_form, on_permission};
use children::{Child, on_child, on_child_update, on_side};
use open::{authenticate, initialize_acp, open_session, respawn_without_bypass};
use settings::apply_settings;
use stream::{on_timers, on_update};
use tools::Tool;
use turn::{close_text, drop_held, finish_turn, hold, idle, prompt, start_turn};

#[cfg(not(test))]
const WAKE_QUIET: Duration = Duration::from_secs(5);
#[cfg(test)]
const WAKE_QUIET: Duration = Duration::from_millis(150);
const WAKE_MID_REPLY: Duration = Duration::from_secs(120);
const WAKE_TOOL_HOLD: Duration = Duration::from_secs(30 * 60);
const BYPASS: &str = "bypassPermissions";
const PLAN: &str = "plan";

pub struct WatchCall {
    pub tool: String,
    pub subagent: Subagent,
}

pub enum Side {
    Started {
        tool: String,
        session: String,
    },
    Item {
        tool: String,
        item: Item,
        done: bool,
    },
    Finished {
        tool: String,
        text: String,
        failed: bool,
    },
}

pub struct Watch {
    calls: mpsc::UnboundedSender<WatchCall>,
    events: mpsc::UnboundedReceiver<Side>,
    task: tokio::task::JoinHandle<()>,
}

impl Watch {
    pub fn new(
        calls: mpsc::UnboundedSender<WatchCall>,
        events: mpsc::UnboundedReceiver<Side>,
        task: tokio::task::JoinHandle<()>,
    ) -> Watch {
        Watch {
            calls,
            events,
            task,
        }
    }

    fn call(&self, tool: &str, subagent: Subagent) {
        let call = WatchCall {
            tool: tool.to_string(),
            subagent,
        };
        if self.calls.send(call).is_err() {
            tracing::debug!("the subagent watch has stopped");
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Debug)]
struct EndedTurn(String);

impl std::fmt::Display for EndedTurn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EndedTurn {}

pub async fn run(mut ctx: SessionCtx, agent: &'static dyn AcpAgent) {
    let failed = drive(&mut ctx, agent).await.err();
    let shown = failed.as_ref().is_some_and(|e| e.is::<EndedTurn>());
    let error = failed.map(|e| format!("{e:#}"));
    if let Some(e) = error.as_ref().filter(|_| !shown) {
        ctx.out.event(Event::Notice {
            level: NoticeLevel::Error,
            text: format!("{} stopped: {e}", agent.kind().name()),
        });
    }
    ctx.out.exited(error);
}

struct Acp {
    io: JsonlChild,
    next: u64,
    early: VecDeque<Value>,
    bypass_flag: bool,
    can_respawn: bool,
    program: &'static str,
}

impl Acp {
    fn spawn(agent: &dyn AcpAgent, bin: &Path, ctx: &SessionCtx, bypass: bool) -> Result<Acp> {
        let bypass = bypass && agent.bypass_flag();
        let cmd = command(agent, bin, ctx, bypass);
        let rec = super::record::Recorder::open(
            ctx.spec.thread,
            json!({ "agent": agent.kind().as_str(), "settings": ctx.spec.settings, "bypass": bypass }),
        );
        let io = JsonlChild::spawn(
            cmd,
            &format!("{} acp", agent.program()),
            agent.kind().as_str(),
            rec,
        )?;
        Ok(Acp {
            io,
            next: 0,
            early: VecDeque::new(),
            bypass_flag: bypass,
            can_respawn: true,
            program: agent.program(),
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
            program: "agy",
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
        self.io.next_json().await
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
                bail!("{} closed before answering {method}", self.program);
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
    bypass_mode: Option<&'static str>,
    model: Option<(String, Vec<Choice>, String)>,
    effort: Option<(String, Vec<Choice>, String)>,
    mode: Option<(String, Vec<Choice>, String)>,
    collab: Option<(String, Vec<Choice>, String)>,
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
                } else if cat == "collaboration_mode" {
                    self.collab = Some(entry);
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
                let rest = v.id.strip_prefix(model)?;
                let id = rest
                    .strip_prefix('-')
                    .or_else(|| rest.strip_prefix('[')?.strip_suffix(']'))?;
                let label = v
                    .name
                    .strip_prefix(name.as_str())
                    .and_then(|l| l.strip_prefix(" (")?.strip_suffix(')'));
                let named = self.effort_names.get(id).cloned();
                if named.is_none() && label.is_none() && rank(id).is_none() {
                    return None;
                }
                Some(Choice {
                    id: id.to_string(),
                    name: named
                        .or_else(|| label.map(String::from))
                        .unwrap_or_else(|| id.to_string()),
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
                c.id = self.to_corra(&c.id);
                c
            })
            .collect();
        if let Some(plan) = self.collab_plan()
            && !out.iter().any(|c| c.id == PLAN)
        {
            let at = out.iter().position(|c| c.id == BYPASS).unwrap_or(out.len());
            out.insert(
                at,
                Choice {
                    id: PLAN.into(),
                    ..plan
                },
            );
        }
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

    fn collab_plan(&self) -> Option<Choice> {
        let (_, list, _) = self.collab.as_ref()?;
        list.iter().find(|c| c.id == PLAN).cloned()
    }

    fn mode_current(&self) -> Option<String> {
        if self.collab.as_ref().is_some_and(|(_, _, now)| now == PLAN) {
            return Some(PLAN.into());
        }
        match &self.mode {
            Some((_, _, now)) if !now.is_empty() => Some(now.clone()),
            _ => self.mode_now.clone(),
        }
    }

    fn to_corra(&self, id: &str) -> String {
        if self.bypass_mode == Some(id) {
            return BYPASS.into();
        }
        match id {
            "accept-edits" => "acceptEdits".into(),
            other => other.to_string(),
        }
    }

    fn mode_ids(&self) -> Vec<String> {
        match &self.mode {
            Some((_, c, _)) => c.iter().map(|c| c.id.clone()).collect(),
            None => self.modes.iter().map(|c| c.id.clone()).collect(),
        }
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

const RANKS: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "ultra"];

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inject {
    None,
    AgyMeta,
    SystemPrompt,
}

struct State {
    session: String,
    settings: AgentSettings,
    choices: Choices,
    bypass: bool,
    needs_respawn: bool,
    turns: Turns,
    prompts: Vec<u64>,
    steers: HashMap<u64, String>,
    stop: Option<String>,
    failed: Option<String>,
    text: Option<(String, String)>,
    thought: Option<(String, String)>,
    n: u64,
    tools: HashMap<String, Tool>,
    asks: Asks<Ask>,
    pending: HashMap<u64, Value>,
    held: VecDeque<(String, Vec<InputPart>)>,
    wake_until: Option<tokio::time::Instant>,
    slash: Vec<String>,
    step_calls: HashSet<String>,
    last_reply: Option<String>,
    saw_usage: bool,
    reply_open: bool,
    turn_usage: Option<Usage>,
    agent: &'static dyn AcpAgent,
    harness: HarnessInfo,
    inject: Inject,
    servers: Vec<String>,
    began: Option<tokio::time::Instant>,
    homes: HashMap<String, String>,
    work: Work,
    timers: Vec<(tokio::time::Instant, String)>,
    children: HashMap<String, Child>,
    waiting: HashMap<String, String>,
    subagents: HashMap<String, Subagent>,
    watch: Option<Watch>,
}

impl State {
    fn new(ctx: &SessionCtx, agent: &'static dyn AcpAgent, servers: &[Value]) -> State {
        State {
            session: String::new(),
            settings: ctx.spec.settings.clone(),
            choices: Choices {
                bypass_mode: agent.bypass_mode(),
                ..Default::default()
            },
            bypass: ctx.spec.settings.permission_mode.as_deref() == Some(BYPASS),
            needs_respawn: false,
            turns: Turns::default(),
            prompts: vec![],
            steers: HashMap::new(),
            stop: None,
            failed: None,
            text: None,
            thought: None,
            n: 0,
            tools: HashMap::new(),
            asks: Asks::default(),
            pending: HashMap::new(),
            held: VecDeque::new(),
            wake_until: None,
            slash: vec![],
            step_calls: HashSet::new(),
            last_reply: None,
            saw_usage: false,
            reply_open: false,
            turn_usage: None,
            agent,
            harness: HarnessInfo::of(agent.kind()),
            inject: Inject::None,
            servers: servers
                .iter()
                .filter_map(|s| s["name"].as_str().map(String::from))
                .collect(),
            began: None,
            homes: HashMap::new(),
            work: Work::default(),
            timers: vec![],
            children: HashMap::new(),
            waiting: HashMap::new(),
            subagents: HashMap::new(),
            watch: None,
        }
    }
}

async fn drive(ctx: &mut SessionCtx, agent: &'static dyn AcpAgent) -> Result<()> {
    let bin = agent.install(ctx).await?;
    let turn = mcp::CurrentTurn::default();
    let server = if ctx.spec.tools.is_empty() {
        None
    } else {
        Some(mcp::serve(
            mcp::Tools::new(ctx.spec.thread, ctx.spec.tools.clone(), ctx.hub.clone()),
            turn.clone(),
            &mcp::socket_dir(),
        )?)
    };
    let mut servers = vec![];
    if let Some(s) = &server {
        servers.push(json!({
            "name": mcp::SERVER,
            "command": std::env::current_exe()?.to_string_lossy(),
            "args": ["mcp-bridge", s.path.to_string_lossy()],
            "env": [],
        }));
    }
    servers.extend(mcp::acp_shared_servers(&mcp::shared_mcp_path()));
    let start_bypass = ctx.spec.settings.permission_mode.as_deref() == Some(BYPASS);
    let mut acp = Acp::spawn(agent, &bin, ctx, start_bypass)?;
    let result = talk(ctx, &mut acp, agent, &bin, servers, turn).await;
    acp.kill().await;
    drop(server);
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.is::<EndedTurn>() => Err(e),
        Err(e) => {
            let tail = acp.tail().await;
            Err(anyhow!(with_output(format!("{e:#}"), &tail)))
        }
    }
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

async fn talk(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    agent: &'static dyn AcpAgent,
    bin: &Path,
    servers: Vec<Value>,
    current: mcp::CurrentTurn,
) -> Result<()> {
    let mut st = State::new(ctx, agent, &servers);
    initialize_acp(acp, &mut st).await?;
    let initial = ctx.initial.take();
    if let Some(input) = &initial {
        start_turn(
            ctx,
            &mut st,
            uuid::Uuid::now_v7().to_string(),
            input.clone(),
        );
        *current.lock().unwrap() = st.turns.open().cloned();
    } else {
        ctx.out.status(ThreadStatus::Idle);
    }
    let mut opened = authenticate(ctx, acp, bin, &mut st).await;
    if opened.is_ok() {
        opened = open_session(ctx, acp, &mut st, &servers).await;
    }
    if let Err(e) = opened {
        if !st.turns.is_open() {
            return Err(e);
        }
        let text = format!("{e:#}");
        let tail = acp.tail().await;
        if !tail.is_empty() {
            tracing::warn!("{} didn't start: {text}\n{tail}", acp.program);
        }
        drop_held(ctx, &mut st);
        finish_turn(ctx, &mut st, TurnOutcome::Failed, Some(text.clone()));
        st.failed = Some(text.clone());
        idle(ctx, &st);
        return Err(EndedTurn(text).into());
    }
    st.watch = agent.watch(&st.session);
    apply_settings(ctx, acp, &mut st, ctx.spec.settings.clone(), true).await?;
    announce(ctx, &st);
    while let Some(msg) = acp.early.pop_front() {
        on_message(ctx, acp, bin, &servers, &mut st, msg).await?;
    }
    if let Some(input) = initial {
        prompt(acp, &mut st, &input).await?;
    } else if !st.turns.is_open()
        && let Some((id, input)) = st.held.pop_front()
    {
        start_turn(ctx, &mut st, id, input.clone());
        prompt(acp, &mut st, &input).await?;
    }
    loop {
        *current.lock().unwrap() = st.turns.open_or_last();
        let quiet = st.wake_until;
        let timer = st.timers.iter().map(|(at, _)| *at).min();
        let watching = st.watch.is_some();
        tokio::select! {
            biased;
            msg = acp.read() => {
                let Some(msg) = msg? else {
                    let code = acp.wait_code().await;
                    drop_held(ctx, &mut st);
                    finish_turn(ctx, &mut st, TurnOutcome::Failed, Some(format!("{} exited ({})", acp.program, code.map(|c| c.to_string()).unwrap_or_else(|| "killed".into()))));
                    bail!("{} exited", acp.program);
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
            side = async { st.watch.as_mut().unwrap().events.recv().await }, if watching => {
                match side {
                    Some(side) => on_side(ctx, &mut st, side),
                    None => st.watch = None,
                }
            }
            _ = async { tokio::time::sleep_until(timer.unwrap()).await }, if timer.is_some() => {
                on_timers(ctx, &mut st);
            }
            _ = async { tokio::time::sleep_until(quiet.unwrap()).await }, if quiet.is_some() => {
                st.wake_until = None;
                if st.prompts.is_empty() && st.turns.is_open() {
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
    ctx.out.event(Event::Session {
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
            st.choices.mode_current().map(|m| st.choices.to_corra(&m))
        },
        models,
        efforts: pick(&st.choices.effort),
        modes: st.choices.mode_list(),
        harness: Some(Box::new(st.harness.clone())),
    });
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
                if st.needs_respawn && !st.turns.is_open() {
                    respawn_without_bypass(ctx, acp, bin, servers, st).await?;
                }
                while let Some(msg) = acp.early.pop_front() {
                    on_message(ctx, acp, bin, servers, st, msg).await?;
                }
            }
            match st.turns.open().cloned() {
                None => {
                    start_turn(ctx, st, uuid::Uuid::now_v7().to_string(), input.clone());
                    prompt(acp, st, &input).await?;
                }
                Some(_) if !st.asks.is_empty() => hold(ctx, st, input),
                Some(running) => {
                    close_text(ctx, st);
                    let item = uuid::Uuid::now_v7().to_string();
                    ctx.out.user_message(&running, &item, input.clone());
                    let rpc = prompt(acp, st, &input).await?;
                    st.steers.insert(rpc, item);
                }
            }
        }
        SessionCmd::Interrupt => {
            acp.notify("session/cancel", json!({ "sessionId": st.session }))
                .await?;
            drop_held(ctx, st);
            for id in st.asks.ids() {
                answer(ctx, acp, st, &id, RequestResponse::Cancelled).await?;
            }
            if st.prompts.is_empty() && st.turns.is_open() {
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
            if st.needs_respawn && !st.turns.is_open() {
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
        (Some("session/update"), _) => {
            let u = &msg["params"]["update"];
            let sid = msg["params"]["sessionId"].as_str().unwrap_or_default();
            if sid != st.session && st.children.contains_key(sid) {
                on_child(ctx, st, sid, None, u);
            } else if let Some((child, title)) = st.agent.child_of(u) {
                on_child(ctx, st, &child, title, u);
            } else {
                on_update(ctx, st, u);
            }
        }
        (Some("session/request_permission"), Some(id)) => {
            on_permission(ctx, acp, st, id.clone(), &msg["params"]).await?;
        }
        (Some("elicitation/create"), Some(id)) if form_fields(&msg["params"]).is_some() => {
            on_form(ctx, st, id.clone(), &msg["params"]);
        }
        (Some("elicitation/create"), Some(id)) => {
            acp.reply(id, json!({ "action": "decline" })).await?;
            ctx.out.event(Event::Notice {
                level: NoticeLevel::Info,
                text: format!(
                    "{} asked something corra can't show yet: {}",
                    st.agent.kind().name(),
                    msg["params"]["message"].as_str().unwrap_or("")
                ),
            });
        }
        (Some(other), Some(id)) => {
            acp.write(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("corra doesn't handle {other}") } }))
                .await?;
        }
        (Some(method), None) => {
            if let Some(notice) = st.agent.child_update(method, &msg["params"]) {
                on_child_update(ctx, st, notice);
            }
        }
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
                    let text = if text.starts_with("Authentication required") {
                        format!("{} ({text})", st.agent.sign_in_refused())
                    } else {
                        text
                    };
                    if let Some(item) = steer {
                        ctx.out.unread(&item);
                    }
                    if st.prompts.is_empty() {
                        st.failed = Some(text);
                    } else {
                        ctx.out.event(Event::Notice {
                            level: NoticeLevel::Warning,
                            text: format!(
                                "{} didn't take a message: {text}",
                                st.agent.kind().name()
                            ),
                        });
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
                    if u.contains_key("thoughtTokens") {
                        *total.reasoning_tokens.get_or_insert(0) += n("thoughtTokens");
                    }
                }
                if st.prompts.is_empty() && st.asks.is_empty() {
                    let (outcome, error) = match (st.stop.as_deref(), st.failed.clone()) {
                        (_, Some(e)) => (TurnOutcome::Failed, Some(e)),
                        (Some("cancelled"), _) => (TurnOutcome::Interrupted, None),
                        (Some("refusal"), _) => (
                            TurnOutcome::Failed,
                            Some(format!(
                                "{} refused or ran out of quota for this request.",
                                st.agent.kind().name()
                            )),
                        ),
                        (Some("max_tokens"), _) => (
                            TurnOutcome::Failed,
                            Some(format!("{} hit its output limit.", st.agent.kind().name())),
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
                    ctx.out.event(Event::Notice {
                        level: NoticeLevel::Warning,
                        text: format!(
                            "{} didn't change {what}: {}",
                            st.agent.kind().name(),
                            e["message"].as_str().unwrap_or("")
                        ),
                    });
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::AgentOut;
    use super::super::antigravity::{self, Antigravity};
    use super::super::codex::Codex;
    use super::super::opencode::Opencode;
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
        launch(&Antigravity, vec![], |spec| {
            spec.settings = settings;
            spec.resume_session = resume_session;
        })
    }

    fn launch(
        agent: &'static dyn AcpAgent,
        servers: Vec<Value>,
        edit: impl FnOnce(&mut StartSpec),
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
                agent: agent.kind(),
                cwd: "/tmp".into(),
                extra_dirs: vec![],
                resume_session: None,
                settings: AgentSettings::default(),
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
            out: crate::agents::session::Out::new(out_tx),
            cmds: cmd_rx,
            initial: Some(vec![InputPart::Text {
                text: "fix the build".into(),
            }]),
        };
        edit(&mut ctx.spec);
        let exit = ctx.out.clone();
        tokio::spawn(async move {
            let mut acp = Acp::piped(Box::new(our_r), Box::new(our_w));
            let r = talk(
                &mut ctx,
                &mut acp,
                agent,
                &PathBuf::from(agent.program()),
                servers,
                Default::default(),
            )
            .await;
            exit.exited(r.err().map(|e| format!("{e:#}")));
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

    fn events(out: &[AgentOut]) -> Vec<&Event> {
        out.iter()
            .filter_map(|o| match o {
                AgentOut::Event(e) => Some(e),
                _ => None,
            })
            .collect()
    }

    fn tool_items<'a>(evs: &[&'a Event], done: bool) -> Vec<&'a Item> {
        evs.iter()
            .filter_map(|e| match e {
                Event::ItemCompleted { item, .. } if done => Some(item),
                Event::ItemStarted { item, .. } if !done => Some(item),
                _ => None,
            })
            .filter(|i| matches!(i.body, ItemBody::ToolCall { .. }))
            .collect()
    }

    fn last_work(evs: &[&Event]) -> Option<Vec<(String, WorkKind)>> {
        evs.iter().rev().find_map(|e| match e {
            Event::Status { work: Some(w), .. } => {
                Some(w.iter().map(|w| (w.id.clone(), w.kind)).collect())
            }
            _ => None,
        })
    }

    const AGY_INIT: &str = r#"{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true,"audio":false,"embeddedContext":true},"sessionCapabilities":{"resume":{},"close":{},"load":{},"list":{},"additionalDirectories":{},"fork":{}},"auth":{"logout":{}},"_meta":{"antigravity":{"tier":true,"systemPrompt":{"append":true},"autoReview":true}}},"agentInfo":{"name":"Antigravity ACP Server","version":"1.5.25"},"authMethods":[{"id":"oauth-personal","name":"Log in with Google"},{"id":"gemini-api-key","name":"Gemini API key"}]}"#;

    #[tokio::test]
    async fn antigravity_subagents_background_commands_and_corra_tools_use_the_shared_model() {
        let (mut agy, mut rx, _cmd) = start(AgentSettings::default());
        let init = agy.expect("initialize").await;
        assert_eq!(init["params"]["clientCapabilities"]["subagents"], json!({}));
        agy.answer(&init, serde_json::from_str(AGY_INIT).unwrap())
            .await;
        let auth = agy.expect("authenticate").await;
        agy.answer(&auth, json!({})).await;
        let new = agy.expect("session/new").await;
        let appended = new["params"]["_meta"]["antigravity"]["systemPrompt"]["append"]
            .as_str()
            .unwrap();
        assert!(appended.contains("The project folder is /tmp."));
        assert!(new["params"].get("systemPrompt").is_none());
        agy.answer(&new, json!({ "sessionId": "s1", "configOptions": [
            { "id": "model", "name": "Model", "category": "model", "currentValue": "gemini-4-neon", "options": [
                { "value": "gemini-4-neon", "name": "Gemini 4 Neon" } ] } ] }))
            .await;
        let p = agy.expect("session/prompt").await;
        agy.update(json!({"sessionUpdate":"tool_call","toolCallId":"call_sub","name":"invoke_subagent","args":{"Prompt":"Run 'ls' and report the file count.","Role":"File Counter","TypeName":"self"},"status":"in_progress","kind":"other","title":"Run invoke_subagent","rawInput":{"Prompt":"Run 'ls' and report the file count.","Role":"File Counter","TypeName":"self"}})).await;
        agy.update(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_sub","name":"invoke_subagent","status":"completed","kind":"other","title":"Run invoke_subagent","rawInput":{"Prompt":"Run 'ls' and report the file count.","Role":"File Counter","TypeName":"self"}})).await;
        agy.update(json!({"sessionUpdate":"tool_call","toolCallId":"call_bg","name":"run_command","args":{"CommandLine":"sleep 25 && echo done","WaitMsBeforeAsync":100,"toolSummary":"Background sleep command"},"status":"in_progress","kind":"execute","title":"sleep 25 && echo done","rawInput":{"CommandLine":"sleep 25 && echo done","WaitMsBeforeAsync":100,"toolSummary":"Background sleep command"}})).await;
        agy.update(json!({"sessionUpdate":"tool_call","toolCallId":"call_mcp","name":"mcp_corra_threads_list","status":"in_progress","kind":"other","title":"Run mcp_corra_threads_list","rawInput":{"project":"demo"}})).await;
        agy.update(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_mcp","status":"completed","rawOutput":"[]"})).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        agy.update(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_bg","name":"run_command","status":"completed","kind":"execute","rawOutput":{"output":"done\r\n","exit_code":0},"content":[{"type":"content","content":{"type":"text","text":"Duration: 25s\nCommand exited with code 0.\n\nCommand output:\ndone\r\n"}}]})).await;
        agy.answer(&p, json!({"stopReason":"end_turn","usage":{"inputTokens":19068,"outputTokens":964,"cachedReadTokens":29926,"cachedWriteTokens":0,"thoughtTokens":815,"totalTokens":49958}})).await;
        let out = drain(&mut rx, ended).await;
        let evs = events(&out);

        let harness = evs.iter().find_map(|e| match e {
            Event::Session { harness, .. } => harness.clone(),
            _ => None,
        });
        assert!(harness.is_some_and(|h| h.supports_fork && h.supports_subagents));

        let started = tool_items(&evs, false);
        let sub = started.iter().find(|i| i.id == "call_sub").unwrap();
        let ItemBody::ToolCall { name, subagent, .. } = &sub.body else {
            unreachable!()
        };
        let subagent = subagent.as_deref().unwrap();
        assert_eq!(name, "Agent");
        assert_eq!(subagent.description, "File Counter");
        assert_eq!(subagent.prompt, "Run 'ls' and report the file count.");
        assert!(subagent.background);
        assert!(started.iter().any(|i| i.id == "call_mcp"
            && matches!(&i.body, ItemBody::ToolCall { name, input, .. } if name == "corra.threads_list" && input["project"] == "demo")));

        let works: Vec<Vec<(String, WorkKind)>> = evs
            .iter()
            .filter_map(|e| match e {
                Event::Status { work: Some(w), .. } => {
                    Some(w.iter().map(|w| (w.id.clone(), w.kind)).collect())
                }
                _ => None,
            })
            .collect();
        assert!(works.contains(&vec![
            ("call_sub".to_string(), WorkKind::Agent),
            ("call_bg".to_string(), WorkKind::Command)
        ]));
        assert_eq!(
            last_work(&evs),
            Some(vec![("call_sub".to_string(), WorkKind::Agent)])
        );

        let usage = evs.iter().find_map(|e| match e {
            Event::TurnCompleted { usage, .. } => usage.clone(),
            _ => None,
        });
        let usage = usage.unwrap();
        assert_eq!(usage.reasoning_tokens, Some(815));
        assert!(usage.duration_ms.is_some());
        assert_eq!(usage.models[0].model, "gemini-4-neon");
        assert_eq!(usage.models[0].input_tokens, 19068);
    }

    #[tokio::test]
    async fn a_watched_subagent_streams_its_steps_under_its_call_and_reports_back() {
        let (out_tx, mut rx) = mpsc::unbounded_channel();
        let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (hub_tx, _hub_rx) = mpsc::unbounded_channel();
        let ctx = SessionCtx {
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
                resume_session: None,
                settings: AgentSettings::default(),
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
            out: crate::agents::session::Out::new(out_tx),
            cmds: cmd_rx,
            initial: None,
        };
        let mut st = State::new(&ctx, &Antigravity, &[]);
        start_turn(&ctx, &mut st, "t1".into(), vec![]);
        on_update(
            &ctx,
            &mut st,
            &json!({"sessionUpdate":"tool_call","toolCallId":"call_sub","name":"invoke_subagent","status":"completed","kind":"other","rawInput":{"Prompt":"Count files.","Role":"File Counter","TypeName":"self"}}),
        );
        finish_turn(&ctx, &mut st, TurnOutcome::Completed, None);
        let mut log = antigravity::Transcript::default();
        for line in [
            r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"run_command","args":{"CommandLine":"\"ls\""}}]}"#,
            r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","content":"Created At: 2026-12-07T19:31:52Z\nCompleted At: 2026-12-07T19:31:52Z\nNo output from the command."}"#,
        ] {
            for (item, done) in log.feed("call_sub", line) {
                on_side(
                    &ctx,
                    &mut st,
                    Side::Item {
                        tool: "call_sub".into(),
                        item,
                        done,
                    },
                );
            }
        }
        on_side(
            &ctx,
            &mut st,
            Side::Finished {
                tool: "call_sub".into(),
                text: "0 files.".into(),
                failed: false,
            },
        );
        drop(ctx);
        let mut out = vec![];
        while let Ok(o) = rx.try_recv() {
            out.push(o);
        }
        let evs = events(&out);
        let steps: Vec<(&str, &str, &str)> = evs
            .iter()
            .filter_map(|e| match e {
                Event::ItemStarted { turn, item } | Event::ItemCompleted { turn, item }
                    if item.parent.as_deref() == Some("call_sub") =>
                {
                    Some((
                        turn.as_str(),
                        item.id.as_str(),
                        match &item.body {
                            ItemBody::ToolCall { name, .. } => name.as_str(),
                            ItemBody::TaskResult { text, .. } => text.as_str(),
                            _ => "",
                        },
                    ))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            steps,
            [
                ("t1", "call_sub:s1:0", "Bash"),
                ("t1", "call_sub:s1:0", "Bash"),
                ("t1", "task:call_sub", "0 files.")
            ]
        );
        assert_eq!(last_work(&evs), Some(vec![]));
    }

    #[tokio::test]
    async fn a_fork_asks_the_agent_to_fork_the_parent_session() {
        let (mut agy, mut rx, _cmd) = launch(&Antigravity, vec![], |spec| {
            spec.fork_of = Some(ForkSource {
                session: "parent-sid".into(),
                at_message: None,
                thread: None,
            });
        });
        let init = agy.expect("initialize").await;
        agy.answer(&init, serde_json::from_str(AGY_INIT).unwrap())
            .await;
        let auth = agy.expect("authenticate").await;
        agy.answer(&auth, json!({})).await;
        let fork = agy.expect("session/fork").await;
        assert_eq!(fork["params"]["sessionId"], "parent-sid");
        assert_eq!(fork["params"]["cwd"], "/tmp");
        agy.answer(&fork, json!({ "sessionId": "forked-sid" }))
            .await;
        let p = agy.expect("session/prompt").await;
        assert_eq!(p["params"]["sessionId"], "forked-sid");
        agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
        let out = drain(&mut rx, ended).await;
        assert!(
            events(&out).iter().any(
                |e| matches!(e, Event::Session { session_id, .. } if session_id == "forked-sid")
            )
        );
    }

    const CODEX_INIT: &str = r#"{"protocolVersion":1,"agentInfo":{"name":"@agentclientprotocol/codex-acp","title":"Codex","version":"2.13.0"},"agentCapabilities":{"auth":{"logout":{},"status":{}},"providers":{},"loadSession":true,"promptCapabilities":{"embeddedContext":true,"image":true},"sessionCapabilities":{"resume":{},"list":{},"close":{},"delete":{},"fork":{},"options":{},"title":{},"additionalDirectories":{},"systemPrompt":{}},"mcpCapabilities":{"acp":true,"http":true,"sse":false},"_meta":{"authStatus":{}}},"authMethods":[{"id":"api-key","name":"API Key","description":"Use an API key to authenticate","_meta":{"api-key":{"provider":"openai"}}},{"id":"chat-gpt","name":"ChatGPT","description":"Use ChatGPT to authenticate"}],"_meta":{"steering":{"supported":true},"sessionRead":{"supported":true}}}"#;

    fn codex_session() -> Value {
        json!({
            "sessionId": "cx1",
            "models": { "currentModelId": "gpt-6.2-sol[low]", "availableModels": [
                { "modelId": "gpt-6.2-sol[low]", "name": "6.2 Sol (low)", "description": "Fast, go-to model for coding and everyday work. Fast responses with lighter reasoning" },
                { "modelId": "gpt-6.2-sol[high]", "name": "6.2 Sol (high)", "description": "Fast, go-to model for coding and everyday work. Greater reasoning depth for complex problems" },
                { "modelId": "gpt-6.2-sol[ultra]", "name": "6.2 Sol (ultra)", "description": "Fast, go-to model for coding and everyday work. Maximum reasoning with automatic task delegation" },
                { "modelId": "gpt-6-luna[medium]", "name": "6 Luna (medium)", "description": "Fast and affordable model for easier tasks. Balances speed and reasoning depth for everyday tasks" }
            ]},
            "modes": { "currentModeId": "agent", "availableModes": [
                { "id": "read-only", "name": "Read-only", "description": "Requires approval to edit files and access the internet." },
                { "id": "workspace-write", "name": "Workspace access", "description": "Edit workspace files; ask before writing outside the workspace or accessing the network." },
                { "id": "agent", "name": "Auto review", "description": "Only ask for actions detected as potentially unsafe" },
                { "id": "agent-full-access", "name": "Full access", "description": "Unrestricted access to the internet and any file on your computer" }
            ]},
            "configOptions": [
                { "id": "model", "name": "Model", "description": "Model Codex uses for the session", "category": "model", "type": "select", "currentValue": "gpt-6.2-sol", "options": [
                    { "value": "gpt-6.2-sol", "name": "6.2 Sol", "description": "Fast, go-to model for coding and everyday work." },
                    { "value": "gpt-6-luna", "name": "6 Luna", "description": "Fast and affordable model for easier tasks." } ] },
                { "id": "reasoning_effort", "name": "Reasoning effort", "description": "How much reasoning effort the model should use", "category": "thought_level", "type": "select", "currentValue": "low", "options": [
                    { "value": "low", "name": "Low" }, { "value": "high", "name": "High" }, { "value": "ultra", "name": "Ultra" } ] },
                { "id": "fast-mode", "name": "Fast mode", "description": "1.5x speed, increased usage", "category": "speed", "type": "select", "currentValue": "off", "options": [
                    { "value": "off", "name": "Off" }, { "value": "on", "name": "On" } ] },
                { "id": "mode", "name": "Mode", "description": "Approval and sandboxing preset for the session", "category": "mode", "type": "select", "currentValue": "agent", "options": [
                    { "value": "read-only", "name": "Read-only" }, { "value": "workspace-write", "name": "Workspace access" },
                    { "value": "agent", "name": "Auto review", "description": "Only ask for actions detected as potentially unsafe" },
                    { "value": "agent-full-access", "name": "Full access", "description": "Unrestricted access to the internet and any file on your computer" } ] },
                { "id": "collaboration_mode", "name": "Collaboration mode", "description": "How Codex collaborates for subsequent turns", "category": "collaboration_mode", "type": "select", "currentValue": "default", "options": [
                    { "value": "default", "name": "Default" }, { "value": "plan", "name": "Plan", "description": "Plan before making changes" } ] }
            ]
        })
    }

    #[tokio::test]
    async fn codex_signs_in_with_its_key_appends_context_and_maps_mcp_calls_and_child_sessions() {
        let (mut cx, mut rx, _cmd) = launch(&Codex, vec![], |spec| {
            spec.agent_env = vec![("OPENAI_API_KEY".into(), "sk-test".into())];
            spec.context = Some("Corra runtime for this thread:\n- Project: web.\n".into());
        });
        let init = cx.expect("initialize").await;
        cx.answer(&init, serde_json::from_str(CODEX_INIT).unwrap())
            .await;
        let auth = cx.expect("authenticate").await;
        assert_eq!(auth["params"]["methodId"], "api-key");
        cx.answer(&auth, json!({})).await;
        let new = cx.expect("session/new").await;
        assert_eq!(new["params"]["systemPrompt"]["mode"], "append");
        assert_eq!(
            new["params"]["systemPrompt"]["content"][0]["text"],
            "You are working in a corra thread on this machine. The project folder is /tmp.\n\nCorra runtime for this thread:\n- Project: web."
        );
        assert!(new["params"].get("_meta").is_none());
        cx.answer(&new, codex_session()).await;
        let p = cx.expect("session/prompt").await;
        let up = |u: Value| json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "cx1", "update": u } });
        let child = |u: Value| json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "child-1", "update": u } });
        cx.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"mcp1","kind":"execute","title":"corra: threads_list","status":"in_progress","rawInput":{"server":"corra","tool":"threads_list","arguments":{"project":"demo"}},"_meta":{"is_mcp_tool_call":true}}))).await;
        cx.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"mcp1","status":"completed","rawOutput":{"result":{"content":[{"type":"text","text":"[]"}]}}}))).await;
        cx.send(up(json!({"sessionUpdate":"subagent_update","sessionId":"child-1","title":"Test investigator","description":"Investigates platform-specific test failures.","state":{"state":"running"}}))).await;
        cx.send(child(json!({"sessionUpdate":"session_message","messageId":"m1","senderSessionId":"cx1","recipientSessionId":"child-1","content":[{"type":"text","text":"Find out why the tests fail on Windows."}]}))).await;
        cx.send(child(json!({"sessionUpdate":"tool_call","toolCallId":"c-read","kind":"read","title":"Read file 'tests/win.rs'","status":"completed","rawInput":{"path":"tests/win.rs"}}))).await;
        cx.send(child(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Path separators."}}))).await;
        cx.send(up(json!({"sessionUpdate":"subagent_update","sessionId":"child-1","state":{"state":"idle","stopReason":"end_turn"}}))).await;
        cx.answer(&p, json!({"stopReason":"end_turn","usage":{"totalTokens":30,"inputTokens":20,"cachedReadTokens":0,"cachedWriteTokens":0,"outputTokens":10,"thoughtTokens":4}})).await;
        let out = drain(&mut rx, ended).await;
        let evs = events(&out);

        let session = evs.iter().find_map(|e| match e {
            Event::Session {
                models,
                modes,
                harness,
                ..
            } => Some((models.clone(), modes.clone(), harness.clone())),
            _ => None,
        });
        let (models, modes, harness) = session.unwrap();
        let sol = models.iter().find(|m| m.id == "gpt-6.2-sol").unwrap();
        let efforts: Vec<&str> = sol
            .efforts
            .as_ref()
            .unwrap()
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(efforts, ["low", "high", "ultra"]);
        let luna = models.iter().find(|m| m.id == "gpt-6-luna").unwrap();
        assert_eq!(luna.efforts.as_ref().unwrap()[0].id, "medium");
        let named: Vec<(&str, &str)> = modes
            .iter()
            .map(|m| (m.id.as_str(), m.name.as_str()))
            .collect();
        assert_eq!(
            named,
            [
                ("read-only", "Read-only"),
                ("workspace-write", "Workspace access"),
                ("agent", "Auto review"),
                ("plan", "Plan"),
                (BYPASS, "Full access")
            ]
        );
        assert!(harness.is_some_and(|h| h.supports_fork && h.kind == AgentKind::Codex));

        let done = tool_items(&evs, true);
        assert!(done.iter().any(|i| i.id == "mcp1"
            && matches!(&i.body, ItemBody::ToolCall { name, input, status: ToolStatus::Completed, .. }
                if name == "corra.threads_list" && input == &json!({"project": "demo"}))));
        let agent = done.iter().find(|i| i.id == "subagent:child-1").unwrap();
        let ItemBody::ToolCall {
            subagent, output, ..
        } = &agent.body
        else {
            unreachable!()
        };
        let subagent = subagent.as_deref().unwrap();
        assert_eq!(subagent.description, "Test investigator");
        assert_eq!(subagent.prompt, "Find out why the tests fail on Windows.");
        assert_eq!(subagent.session.as_deref(), Some("child-1"));
        assert_eq!(output.as_ref().unwrap().text, "Path separators.");
        let kids: Vec<&str> = evs
            .iter()
            .filter_map(|e| match e {
                Event::ItemCompleted { item, .. }
                    if item.parent.as_deref() == Some("subagent:child-1") =>
                {
                    Some(item.id.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(kids, ["c-read", "subagent:child-1:m1"]);
        assert_eq!(last_work(&evs), Some(vec![]));
    }

    #[tokio::test]
    async fn codex_without_a_key_skips_authenticate_and_explains_a_missing_sign_in() {
        let (mut cx, mut rx, _cmd) = launch(&Codex, vec![], |_| {});
        let init = cx.expect("initialize").await;
        cx.answer(&init, serde_json::from_str(CODEX_INIT).unwrap())
            .await;
        let new = cx.next().await;
        assert_eq!(new["method"], "session/new");
        cx.send(json!({ "jsonrpc": "2.0", "id": new["id"], "error": { "code": -32000, "message": "Authentication required" } }))
            .await;
        let out = drain(&mut rx, |o| matches!(o, AgentOut::Exited { .. })).await;
        let Some(AgentOut::Exited { error: Some(e) }) = out.last() else {
            panic!("the session should end with an error")
        };
        assert!(e.contains("codex login"), "{e}");
        assert!(e.contains("Settings › Keys"), "{e}");
        assert!(events(&out).iter().any(|ev| matches!(ev,
            Event::TurnCompleted { outcome: TurnOutcome::Failed, error: Some(t), .. } if t == e)));
        assert!(
            out.iter()
                .any(|o| matches!(o, AgentOut::Status(ThreadStatus::Error)))
        );
    }

    #[tokio::test]
    async fn codex_plans_through_its_collaboration_mode_and_full_access_is_bypass() {
        let (mut cx, mut rx, cmd) = launch(&Codex, vec![], |spec| {
            spec.agent_env = vec![("CODEX_ACCESS_TOKEN".into(), "token".into())];
            spec.settings.permission_mode = Some("plan".into());
        });
        let init = cx.expect("initialize").await;
        cx.answer(&init, serde_json::from_str(CODEX_INIT).unwrap())
            .await;
        let new = cx.next().await;
        assert_eq!(
            new["method"], "session/new",
            "an access token needs no authenticate"
        );
        cx.answer(&new, codex_session()).await;
        let set = cx.expect("session/set_config_option").await;
        assert_eq!(
            (&set["params"]["configId"], &set["params"]["value"]),
            (&json!("collaboration_mode"), &json!("plan"))
        );
        let mut planned = codex_session();
        planned["configOptions"][4]["currentValue"] = json!("plan");
        cx.answer(&set, json!({ "configOptions": planned["configOptions"] }))
            .await;
        let p = cx.expect("session/prompt").await;
        cx.send(json!({ "jsonrpc": "2.0", "id": p["id"], "error": { "code": -32000, "message": "Authentication required" } }))
            .await;
        let out = drain(&mut rx, ended).await;
        let evs = events(&out);
        assert!(
            evs.iter().any(
                |e| matches!(e, Event::Session { permission_mode: Some(m), .. } if m == "plan")
            )
        );
        assert!(evs.iter().any(|e| matches!(e, Event::TurnCompleted { error: Some(t), .. }
            if t.starts_with("Codex couldn't sign in to OpenAI") && t.contains("Settings › Keys") && t.contains("Authentication required"))));

        cmd.send(SessionCmd::Settings(AgentSettings {
            permission_mode: Some(BYPASS.into()),
            ..Default::default()
        }))
        .unwrap();
        let mut asked = vec![];
        for _ in 0..2 {
            let set = cx.expect("session/set_config_option").await;
            asked.push((
                set["params"]["configId"].as_str().unwrap().to_string(),
                set["params"]["value"].as_str().unwrap().to_string(),
            ));
            cx.answer(&set, json!({})).await;
        }
        assert_eq!(
            asked,
            [
                ("collaboration_mode".to_string(), "default".to_string()),
                ("mode".to_string(), "agent-full-access".to_string())
            ]
        );
        let out = drain(&mut rx, |o| {
            matches!(o, AgentOut::Event(Event::SettingsChanged { .. }))
        })
        .await;
        assert!(
            events(&out)
                .iter()
                .any(|e| matches!(e, Event::SettingsChanged { settings }
            if settings.permission_mode.as_deref() == Some(BYPASS)))
        );

        cmd.send(SessionCmd::Settings(AgentSettings {
            permission_mode: Some("agent".into()),
            ..Default::default()
        }))
        .unwrap();
        let set = cx.expect("session/set_config_option").await;
        assert_eq!(
            (&set["params"]["configId"], &set["params"]["value"]),
            (&json!("mode"), &json!("agent"))
        );
    }

    const OPENCODE_INIT: &str = r#"{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"mcpCapabilities":{"http":true,"sse":false},"promptCapabilities":{"embeddedContext":true,"image":true},"sessionCapabilities":{"additionalDirectories":{},"close":{},"delete":{},"fork":{},"list":{},"resume":{}},"_meta":{"opencode/child-session-updates":true}},"authMethods":[{"description":"Run `opencode auth login` in the terminal","name":"Login with opencode","id":"opencode-login"}],"_meta":{"steering":{"supported":true}},"agentInfo":{"name":"OpenCode","version":"2.4.5"}}"#;

    #[tokio::test]
    async fn opencode_backgrounds_its_subagent_and_reports_the_child_when_it_finishes() {
        let servers =
            vec![json!({ "name": "corra", "command": "corra-runner", "args": [], "env": [] })];
        let (mut oc, mut rx, cmd) = launch(&Opencode, servers, |_| {});
        let init = oc.expect("initialize").await;
        assert_eq!(
            init["params"]["clientCapabilities"]["_meta"]["opencode/child-session-updates"],
            true
        );
        oc.answer(&init, serde_json::from_str(OPENCODE_INIT).unwrap())
            .await;
        let new = oc.next().await;
        assert_eq!(new["method"], "session/new");
        assert!(new["params"].get("systemPrompt").is_none());
        assert!(new["params"].get("_meta").is_none());
        assert_eq!(new["params"]["mcpServers"][0]["name"], "corra");
        oc.answer(&new, json!({ "sessionId": "ses_root", "configOptions": [
            { "id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": "opencode/big-pickle", "options": [
                { "value": "opencode/big-pickle", "name": "OpenCode / Big Pickle" },
                { "value": "opencode/deepseek-v4.1-flash-free", "name": "OpenCode / DeepSeek V4.1 Flash Free" } ] },
            { "id": "effort", "name": "Effort", "description": "Available effort levels for this model", "category": "thought_level", "type": "select", "currentValue": "high", "options": [
                { "value": "low", "name": "low" }, { "value": "high", "name": "high" } ] },
            { "id": "mode", "name": "Session Mode", "category": "mode", "type": "select", "currentValue": "build", "options": [
                { "value": "build", "name": "Build", "description": "The default agent. Executes tools based on configured permissions." },
                { "value": "plan", "name": "Plan", "description": "Read-only agent for exploring the codebase and planning work before implementation." } ] }
        ] })).await;
        let p = oc.expect("session/prompt").await;
        let up = |u: Value| json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "ses_root", "update": u } });
        let kid = |more: Value| {
            let mut params = json!({ "rootSessionId": "ses_root", "childSessionId": "ses_kid", "parentSessionId": "ses_root", "depth": 1, "title": "Run sleep 20 then cat a.txt" });
            for (k, v) in more.as_object().unwrap() {
                params[k] = v.clone();
            }
            json!({ "jsonrpc": "2.0", "method": "opencode/session/child_update", "params": params })
        };
        let meta = json!({ "opencode/child-session": { "id": "ses_kid", "parentID": "ses_root", "depth": 1, "title": "Run sleep 20 then cat a.txt" } });
        oc.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"call_sub","name":"subagent","title":"subagent","kind":"think","status":"pending","locations":[],"rawInput":{}}))).await;
        oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_sub","status":"in_progress","kind":"think","title":"subagent","locations":[],"rawInput":{"agent":"general","description":"Run sleep 20 then cat a.txt","prompt":"Run sleep 20 then cat a.txt with your shell tool and report its contents"}}))).await;
        oc.send(kid(json!({"type":"status","status":"created"})))
            .await;
        oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_sub","status":"completed","locations":[],"content":[{"type":"content","content":{"type":"text","text":"The subagent is working in the background (sessionID: ses_kid)."}}],"rawOutput":{"metadata":{"sessionID":"ses_kid","status":"running","truncated":false}}}))).await;
        oc.send(kid(json!({"type":"status","status":"running"})))
            .await;
        oc.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"call_mcp","name":"corra_threads_list","kind":"other","title":"corra_threads_list","status":"pending","rawInput":{"project":"demo"}}))).await;
        oc.send(
            json!({ "jsonrpc": "2.0", "id": 90, "method": "session/request_permission", "params": {
            "sessionId": "ses_root",
            "toolCall": { "toolCallId": "call_mcp" },
            "options": [
                { "optionId": "once", "kind": "allow_once", "name": "Allow once" },
                { "optionId": "always", "kind": "allow_always", "name": "Always allow" },
                { "optionId": "reject", "kind": "reject_once", "name": "Reject" }
            ]
        } }),
        )
        .await;
        let asked = drain(&mut rx, |o| {
            matches!(o, AgentOut::Event(Event::Request { .. }))
        })
        .await;
        let (id, request) = request_of(&asked);
        assert!(
            matches!(&request, AgentRequest::ToolApproval { tool, input, .. } if tool == "corra.threads_list" && input["project"] == "demo")
        );
        cmd.send(SessionCmd::Respond {
            request: id,
            response: RequestResponse::Allow { always: false },
        })
        .unwrap();
        let reply = oc.next().await;
        assert_eq!(reply["id"], 90);
        assert_eq!(reply["result"]["outcome"]["optionId"], "once");
        oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_mcp","status":"completed","rawOutput":"[]"}))).await;
        oc.send(up(json!({"sessionUpdate":"usage_update","used":5211,"size":200000,"cost":{"amount":0,"currency":"USD"}}))).await;
        oc.answer(&p, json!({"stopReason":"end_turn","usage":{"inputTokens":3961,"outputTokens":127,"totalTokens":10259,"thoughtTokens":27,"cachedReadTokens":6144},"_meta":{}})).await;
        let first = drain(&mut rx, ended).await;

        oc.send(kid(json!({"type":"update","update":{"sessionUpdate":"tool_call","toolCallId":"ses_kid:call_sh","name":"shell","title":"Run sleep 20 then cat a.txt: shell","kind":"execute","status":"pending","locations":[{"path":"/tmp"}],"rawInput":{"cwd":"/tmp"},"_meta":meta}}))).await;
        oc.send(kid(json!({"type":"update","update":{"sessionUpdate":"tool_call_update","toolCallId":"ses_kid:call_sh","status":"in_progress","kind":"execute","title":"Run sleep 20 then cat a.txt: sleep 20; cat a.txt","locations":[{"path":"/tmp"}],"rawInput":{"command":"sleep 20; cat a.txt","timeout":30000,"cwd":"/tmp"},"_meta":meta}}))).await;
        oc.send(kid(json!({"type":"update","update":{"sessionUpdate":"tool_call_update","toolCallId":"ses_kid:call_sh","status":"completed","locations":[{"path":"/tmp"}],"content":[{"type":"content","content":{"type":"text","text":"hello\n"}}],"rawOutput":{"metadata":{"status":"completed","truncated":false,"exit":0}},"_meta":meta}}))).await;
        oc.send(kid(json!({"type":"update","update":{"sessionUpdate":"agent_message_chunk","messageId":"msg_kid","content":{"type":"text","text":"Contents of `a.txt`: hello"},"_meta":meta}}))).await;
        oc.send(kid(json!({"type":"status","status":"completed"})))
            .await;
        oc.send(up(json!({"sessionUpdate":"agent_message_chunk","messageId":"msg_after","content":{"type":"text","text":"The subagent finished: hello"}}))).await;
        let after = drain(&mut rx, ended).await;

        let mut all: Vec<&AgentOut> = asked.iter().collect();
        all.extend(first.iter());
        all.extend(after.iter());
        let evs: Vec<&Event> = all
            .iter()
            .filter_map(|o| match o {
                AgentOut::Event(e) => Some(e),
                _ => None,
            })
            .collect();
        let started = tool_items(&evs, false);
        let sub = started.iter().rev().find(|i| i.id == "call_sub").unwrap();
        assert!(
            matches!(&sub.body, ItemBody::ToolCall { name, subagent: Some(s), .. }
            if name == "Agent" && s.description == "Run sleep 20 then cat a.txt" && s.kind.as_deref() == Some("general") && s.prompt.starts_with("Run sleep 20"))
        );
        let done = tool_items(&evs, true);
        assert!(done.iter().any(|i| i.id == "call_sub"
            && matches!(&i.body, ItemBody::ToolCall { status: ToolStatus::Completed, subagent: Some(s), .. }
                if s.background && s.session.as_deref() == Some("ses_kid"))));
        let first_sh = started.iter().find(|i| i.id == "ses_kid:call_sh").unwrap();
        assert!(
            matches!(&first_sh.body, ItemBody::ToolCall { input, .. } if input.get("command").is_none()),
            "the tool's name isn't its command"
        );
        let sh = done.iter().find(|i| i.id == "ses_kid:call_sh").unwrap();
        assert_eq!(sh.parent.as_deref(), Some("call_sub"));
        let ItemBody::ToolCall {
            name,
            input,
            output,
            ..
        } = &sh.body
        else {
            unreachable!()
        };
        assert_eq!(name, "Bash");
        assert_eq!(input["command"], "sleep 20; cat a.txt");
        assert!(input.get("description").is_none(), "{input}");
        assert_eq!(output.as_ref().unwrap().text, "hello\n");
        assert!(done.iter().any(|i| i.id == "call_mcp"
            && matches!(&i.body, ItemBody::ToolCall { name, .. } if name == "corra.threads_list")));
        let mut before: Vec<&Event> = events(&asked);
        before.extend(events(&first));
        assert_eq!(
            last_work(&before),
            Some(vec![("call_sub".to_string(), WorkKind::Agent)])
        );
        let result = evs.iter().find_map(|e| match e {
            Event::ItemCompleted { item, .. } if item.id == "task:call_sub" => Some(item),
            _ => None,
        });
        let result = result.unwrap();
        assert_eq!(result.parent.as_deref(), Some("call_sub"));
        assert!(
            matches!(&result.body, ItemBody::TaskResult { status, text, .. } if status == "completed" && text == "Contents of `a.txt`: hello")
        );
        assert_eq!(last_work(&events(&after)), Some(vec![]));
        assert!(!evs.iter().any(
            |e| matches!(e, Event::ItemStarted { item, .. } if item.id.starts_with("subagent:"))
        ));
        let woke = evs.iter().any(|e| {
            matches!(e, Event::TurnStarted { cause: Some(c), .. } if c == "Continued on its own.")
        });
        assert!(woke);
        let session = evs.iter().find_map(|e| match e {
            Event::Session {
                model,
                modes,
                efforts,
                harness,
                ..
            } => Some((model.clone(), modes.clone(), efforts.len(), harness.clone())),
            _ => None,
        });
        let (model, modes, efforts, harness) = session.unwrap();
        assert_eq!(model.as_deref(), Some("opencode/big-pickle"));
        assert_eq!(efforts, 2);
        let ids: Vec<&str> = modes.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["build", "plan", BYPASS]);
        assert!(harness.is_some_and(|h| h.supports_fork && h.kind == AgentKind::Opencode));
    }

    #[tokio::test]
    async fn opencode_without_the_child_opt_in_still_nests_inline_child_updates() {
        let (mut oc, mut rx, _cmd) = launch(&Opencode, vec![], |_| {});
        let init = oc.expect("initialize").await;
        oc.answer(&init, serde_json::from_str(OPENCODE_INIT).unwrap())
            .await;
        let new = oc.expect("session/new").await;
        oc.answer(
            &new,
            json!({ "sessionId": "ses_root", "configOptions": [] }),
        )
        .await;
        let p = oc.expect("session/prompt").await;
        let up = |u: Value| json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "ses_root", "update": u } });
        let meta = json!({ "opencode/child-session": { "id": "ses_kid", "parentID": "ses_root", "depth": 1, "title": "Read a.txt file" } });
        oc.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"call_sub","name":"subagent","title":"subagent","kind":"think","status":"pending","locations":[],"rawInput":{}}))).await;
        oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_sub","status":"in_progress","kind":"think","title":"subagent","locations":[],"rawInput":{"agent":"general","description":"Read a.txt file","prompt":"Run cat a.txt with your shell tool and report its contents"}}))).await;
        oc.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"ses_kid:call_1","name":"shell","title":"Read a.txt file: shell","kind":"execute","status":"pending","locations":[{"path":"/tmp"}],"rawInput":{"cwd":"/tmp"},"_meta":meta}))).await;
        oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"ses_kid:call_1","status":"completed","locations":[{"path":"/tmp"}],"content":[{"type":"content","content":{"type":"text","text":"hello\n"}}],"rawInput":{"command":"cat a.txt"},"_meta":meta}))).await;
        oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_sub","status":"completed","content":[{"type":"content","content":{"type":"text","text":"hello"}}],"rawOutput":{"metadata":{"status":"completed"}}}))).await;
        oc.answer(&p, json!({ "stopReason": "end_turn" })).await;
        let out = drain(&mut rx, ended).await;
        let evs = events(&out);
        let kids: Vec<&str> = evs
            .iter()
            .filter_map(|e| match e {
                Event::ItemCompleted { item, .. } if item.parent.as_deref() == Some("call_sub") => {
                    Some(item.id.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(kids, ["ses_kid:call_1"]);
        assert!(tool_items(&evs, true).iter().any(|i| i.id == "call_sub"
            && matches!(&i.body, ItemBody::ToolCall { subagent: Some(s), .. } if !s.background && s.description == "Read a.txt file")));
    }
}
