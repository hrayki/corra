use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::settings::effort_rank;
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::child::{EndedTurn, GaveUp, JsonlChild, stopped, with_output};
use super::session::{AboutAgent, Asks, Turns, Work, add_usage};
use super::{Listed, Message, SessionCmd, SessionCtx, SessionLost, mcp};

mod agent;
mod asks;
mod children;
mod compaction;
mod dialect;
mod diffs;
pub mod found;
mod left;
pub mod login;
mod open;
mod quota;
mod script;
mod settings;
mod shared;
mod steer;
mod stream;
pub mod titled;
mod tools;
mod turn;

use agent::command;
pub use agent::{AcpAgent, ChildNotice, ChildUpdate, Retry, ScriptCall};
use asks::{Ask, answer, asked_in, on_form, on_permission};
use children::{Child, on_child, on_child_update, on_side, session_of};
pub use dialect::{Dialect, Heard};
pub use left::Task;
use open::{authenticate, initialize_acp, open_session, respawn_without_bypass};
use settings::apply_settings;
pub use shared::key as process_key;
use steer::{Steers, drop_steers, nudge, on_steer_reply, say};
pub use stream::retry_news;
use stream::{on_timers, on_update};
use tools::Tool;
pub use tools::{ASKED, SCRIPT};
use turn::{close_text, drop_held, finish_turn, hold, idle, prompt, start_turn};

const WAKE_QUIET: Duration = Duration::from_secs(5);
const WAKE_MID_REPLY: Duration = Duration::from_secs(120);
const WAKE_TOOL_HOLD: Duration = Duration::from_secs(30 * 60);
const BYPASS: &str = "bypassPermissions";
const PLAN: &str = "plan";

pub struct WatchCall {
    pub tool: String,
    pub subagent: Subagent,
}

pub enum Side {
    Compacted,
    Left {
        item: String,
        task: Task,
        command: Option<String>,
    },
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
    Spent {
        tool: String,
        usage: Usage,
        about: AboutAgent,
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

pub async fn run(mut ctx: SessionCtx, agent: &'static dyn AcpAgent) {
    let failed = drive(&mut ctx, agent)
        .await
        .err()
        .filter(|e| !e.is::<GaveUp>());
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

enum Link {
    Child(Box<JsonlChild>),
    Shared(shared::Link),
}

struct Acp {
    link: Link,
    next: u64,
    early: VecDeque<Value>,
    bypass_flag: bool,
    can_respawn: bool,
    program: &'static str,
    dialect: Option<Box<dyn Dialect>>,
    heard: VecDeque<Value>,
}

impl Acp {
    fn child_io(
        agent: &dyn AcpAgent,
        bin: &Path,
        ctx: &SessionCtx,
        bypass: bool,
    ) -> Result<JsonlChild> {
        let cmd = command(agent, bin, ctx, bypass);
        let rec = super::record::Recorder::open(
            ctx.spec.thread,
            json!({ "agent": agent.kind().as_str(), "settings": ctx.spec.settings, "bypass": bypass }),
        );
        JsonlChild::spawn(
            cmd,
            &format!("{} acp", agent.program()),
            agent.kind().as_str(),
            rec,
        )
    }

    fn spawn_child(
        agent: &dyn AcpAgent,
        bin: &Path,
        ctx: &SessionCtx,
        bypass: bool,
    ) -> Result<Acp> {
        let bypass = bypass && agent.bypass_flag();
        let io = Acp::child_io(agent, bin, ctx, bypass)?;
        Ok(Acp::from_child(agent, io, bypass, ctx))
    }

    async fn open(
        agent: &'static dyn AcpAgent,
        bin: &Path,
        ctx: &SessionCtx,
        bypass: bool,
    ) -> Result<Acp> {
        let bypass = bypass && agent.bypass_flag();
        Acp::open_with(agent, ctx, bypass, || {
            Acp::child_io(agent, bin, ctx, bypass)
        })
        .await
    }

    async fn open_with(
        agent: &dyn AcpAgent,
        ctx: &SessionCtx,
        bypass: bool,
        spawn: impl FnOnce() -> Result<JsonlChild>,
    ) -> Result<Acp> {
        if agent.shares_process() {
            let key = shared::key(agent.kind(), ctx);
            let link = shared::attach_or_spawn(key, &ctx.cwd, agent.program(), spawn)?;
            Ok(Acp::from_shared(agent, link, bypass))
        } else {
            let io = spawn()?;
            Ok(Acp::from_child(agent, io, bypass, ctx))
        }
    }

    async fn detached(agent: &'static dyn AcpAgent, bin: &Path, ctx: &SessionCtx) -> Result<Acp> {
        Acp::open_with(agent, ctx, false, || Acp::child_io(agent, bin, ctx, false)).await
    }

    fn from_child(agent: &dyn AcpAgent, io: JsonlChild, bypass: bool, ctx: &SessionCtx) -> Acp {
        Acp {
            link: Link::Child(Box::new(io)),
            next: 0,
            early: VecDeque::new(),
            bypass_flag: bypass,
            can_respawn: true,
            program: agent.program(),
            dialect: agent.dialect(ctx),
            heard: VecDeque::new(),
        }
    }

    fn from_shared(agent: &dyn AcpAgent, link: shared::Link, bypass: bool) -> Acp {
        Acp {
            link: Link::Shared(link),
            next: 0,
            early: VecDeque::new(),
            bypass_flag: bypass,
            can_respawn: false,
            program: agent.program(),
            dialect: None,
            heard: VecDeque::new(),
        }
    }

    #[cfg(test)]
    fn piped(
        agent: &dyn AcpAgent,
        ctx: &SessionCtx,
        reader: super::child::Reader,
        writer: super::child::Writer,
    ) -> Acp {
        Acp {
            link: Link::Child(Box::new(JsonlChild::piped(reader, writer))),
            next: 0,
            early: VecDeque::new(),
            bypass_flag: false,
            can_respawn: false,
            program: agent.program(),
            dialect: agent.dialect(ctx),
            heard: VecDeque::new(),
        }
    }

    fn is_shared(&self) -> bool {
        matches!(&self.link, Link::Shared(_))
    }

    fn record_app(&mut self, cmd: &SessionCmd) {
        if let Link::Child(io) = &mut self.link
            && let Some(rec) = &mut io.rec
        {
            rec.app(cmd, false);
        }
    }

    async fn initialize(&mut self, params: Value) -> Result<Value> {
        let process = match &self.link {
            Link::Shared(link) => Some(link.proc.clone()),
            Link::Child(_) => None,
        };
        if let Some(process) = process {
            let program = self.program;
            let outcome = process
                .init
                .get_or_init(|| async {
                    match self.call("initialize", params).await {
                        Ok(Ok(value)) => Ok(value),
                        Ok(Err((_, message))) => Err(format!("{program} didn't start: {message}")),
                        Err(e) => Err(format!("{e:#}")),
                    }
                })
                .await;
            return match outcome {
                Ok(value) => Ok(value.clone()),
                Err(message) => bail!("{message}"),
            };
        }
        match self.call("initialize", params).await? {
            Ok(value) => Ok(value),
            Err((_, message)) => bail!("{} didn't start: {message}", self.program),
        }
    }

    async fn write(&mut self, v: &Value) -> Result<()> {
        let Some(dialect) = &mut self.dialect else {
            return self.write_raw(v).await;
        };
        for v in dialect.say(v.clone()) {
            self.write_raw(&v).await?;
        }
        Ok(())
    }

    async fn write_raw(&mut self, v: &Value) -> Result<()> {
        match &mut self.link {
            Link::Child(io) => io.write_json(v).await,
            Link::Shared(link) => link.send(v.clone()),
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        match &mut self.link {
            Link::Child(_) => {
                self.next += 1;
                let id = self.next;
                let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
                self.write(&msg).await?;
                Ok(id)
            }
            Link::Shared(link) => {
                let id = link.reserve(method, &params);
                let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
                if let Err(e) = link.send(msg) {
                    link.cancel_request(id);
                    return Err(e);
                }
                Ok(id)
            }
        }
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
            if let Some(msg) = self.heard.pop_front() {
                return Ok(Some(msg));
            }
            let msg = match &mut self.link {
                Link::Child(io) => io.next_json().await?,
                Link::Shared(link) => link.next().await?,
            };
            let (Some(msg), Some(dialect)) = (&msg, &mut self.dialect) else {
                return Ok(msg);
            };
            let heard = dialect.hear(msg.clone());
            self.heard.extend(heard.pass);
            for v in heard.send {
                self.write_raw(&v).await?;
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
        match &mut self.link {
            Link::Child(io) => io.stderr_tail().await,
            Link::Shared(link) => link.tail().await,
        }
    }

    async fn wait_code(&mut self) -> Option<i32> {
        match &mut self.link {
            Link::Child(io) => io.wait().await.ok().and_then(|s| s.code()),
            Link::Shared(link) => link.wait_code(),
        }
    }

    async fn kill(&mut self) {
        match &mut self.link {
            Link::Child(io) => io.kill().await,
            Link::Shared(link) => link.release(),
        }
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
                if named.is_none() && label.is_none() && effort_rank(id).is_none() {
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
        out.sort_by_key(|c| effort_rank(&c.id).unwrap_or(usize::MAX));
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
                name: "Bypass permissions".into(),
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

pub(super) fn effort_for(effort: &str, available: &[Choice]) -> Option<String> {
    if let Some(c) = available
        .iter()
        .find(|c| c.id.eq_ignore_ascii_case(effort) || c.name.eq_ignore_ascii_case(effort))
    {
        return Some(c.id.clone());
    }
    let want = effort_rank(effort)?;
    let ranked: Vec<(usize, &Choice)> = available
        .iter()
        .filter_map(|c| Some((effort_rank(&c.id)?, c)))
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

#[derive(Clone)]
struct Slot {
    id: String,
    text: String,
    message_id: Option<String>,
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
    steering: bool,
    injected: Steers,
    stop: Option<String>,
    failed: Option<String>,
    text: Option<Slot>,
    thought: Option<Slot>,
    said: Option<Slot>,
    n: u64,
    tools: HashMap<String, Tool>,
    asks: Asks<Ask>,
    pending: HashMap<u64, Value>,
    reserved: Option<(String, Vec<InputPart>)>,
    held: VecDeque<(String, Vec<InputPart>)>,
    note: Option<String>,
    wake_until: Option<tokio::time::Instant>,
    slash: Vec<String>,
    step_calls: HashSet<String>,
    last_reply: Option<String>,
    denied: HashSet<String>,
    model_spoke: bool,
    spent_by_turn: u64,
    saw_usage: bool,
    reply_open: bool,
    turn_usage: Option<Usage>,
    children_spent: Usage,
    session_cost: Option<f64>,
    quota: bool,
    quota_asked: Option<u64>,
    limit_resets: Option<i64>,
    agent: &'static dyn AcpAgent,
    harness: HarnessInfo,
    inject: Inject,
    servers: Vec<String>,
    began: Option<tokio::time::Instant>,
    homes: HashMap<String, String>,
    work: Work,
    timers: Vec<(tokio::time::Instant, String)>,
    left: tokio::task::JoinSet<String>,
    behind: left::AllBehind,
    anchor: Option<String>,
    retry_said: Option<i64>,
    context: Option<u64>,
    asked_to_compact: bool,
    before_compacting: Option<u64>,
    last_context: Option<u64>,
    fell_from: Option<u64>,
    compaction_shown: bool,
    compactions_told: u32,
    compaction: Option<compaction::Compacting>,
    children: HashMap<String, Child>,
    waiting: HashMap<String, String>,
    subagents: HashMap<String, Subagent>,
    sessions: HashMap<String, String>,
    to_stop: Vec<String>,
    watch: Option<Watch>,
    announced: Option<Event>,
}

impl State {
    fn noted(&mut self, note: Option<String>) {
        self.note = note.or(self.note.take());
    }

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
            steering: false,
            injected: Steers::default(),
            stop: None,
            failed: None,
            text: None,
            thought: None,
            said: None,
            n: 0,
            tools: HashMap::new(),
            asks: Asks::default(),
            pending: HashMap::new(),
            reserved: None,
            held: VecDeque::new(),
            note: None,
            wake_until: None,
            slash: vec![],
            step_calls: HashSet::new(),
            last_reply: None,
            denied: HashSet::new(),
            model_spoke: false,
            spent_by_turn: 0,
            saw_usage: false,
            reply_open: false,
            turn_usage: None,
            children_spent: Usage::default(),
            session_cost: None,
            quota: false,
            quota_asked: None,
            limit_resets: None,
            agent,
            harness: agent.harness(),
            inject: Inject::None,
            servers: servers
                .iter()
                .filter_map(|s| s["name"].as_str().map(String::from))
                .collect(),
            began: None,
            homes: HashMap::new(),
            work: Work::default(),
            timers: vec![],
            left: tokio::task::JoinSet::new(),
            behind: HashMap::new(),
            anchor: None,
            retry_said: None,
            context: None,
            asked_to_compact: false,
            before_compacting: None,
            last_context: None,
            fell_from: None,
            compaction_shown: false,
            compactions_told: 0,
            compaction: None,
            children: HashMap::new(),
            waiting: HashMap::new(),
            subagents: HashMap::new(),
            sessions: HashMap::new(),
            to_stop: vec![],
            watch: None,
            announced: None,
        }
    }
}

async fn drive(ctx: &mut SessionCtx, agent: &'static dyn AcpAgent) -> Result<()> {
    let bin = agent.install(ctx).await?;
    agent.reopen(ctx, &bin).await;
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
                    shelf: crate::images::Shelf::here(),
                    parks_results: true,
                },
            ),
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
    let start_bypass = ctx.spec.settings.permission_mode.as_deref() == Some(BYPASS);
    let mut acp = Acp::open(agent, &bin, ctx, start_bypass).await?;
    let result = talk(ctx, &mut acp, agent, &bin, servers, turn).await;
    acp.kill().await;
    drop(server);
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.is::<EndedTurn>() || e.is::<GaveUp>() => Err(e),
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
    if let Some(msg) = &initial {
        st.noted(msg.note.clone());
        st.reserved = Some((msg.id.clone(), msg.input.clone()));
    } else {
        ctx.out.status(ThreadStatus::Idle);
    }
    if let Err(e) = connect(ctx, acp, bin, &servers, &mut st).await {
        return start_failed(ctx, acp, &mut st, e).await;
    }
    st.watch = agent.watch(&st.session);
    if let Err(e) = apply_settings(ctx, acp, &mut st, ctx.spec.settings.clone(), true).await {
        return start_failed(ctx, acp, &mut st, e).await;
    }
    quota::ask(acp, &mut st).await;
    announce(ctx, &mut st);
    if let Some((turn, input)) = st.reserved.take() {
        start_turn(ctx, &mut st, turn, input);
    }
    *current.lock().unwrap() = st.turns.open().cloned();
    while let Some(msg) = acp.early.pop_front() {
        on_message(ctx, acp, bin, &servers, &mut st, msg).await?;
    }
    if let Some(msg) = initial {
        prompt(acp, &mut st, &msg.input).await?;
    } else if !st.turns.is_open()
        && let Some((id, input)) = st.held.pop_front()
    {
        start_turn(ctx, &mut st, id, input.clone());
        prompt(acp, &mut st, &input).await?;
    }
    loop {
        *current.lock().unwrap() = st.turns.open_or_last();
        if !step(ctx, acp, bin, &servers, &mut st).await? {
            return Ok(());
        }
    }
}

async fn connect(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    bin: &Path,
    servers: &[Value],
    st: &mut State,
) -> Result<()> {
    let mut opened = authenticate(ctx, acp, bin, st).await;
    if opened.is_ok() {
        opened = open_session(ctx, acp, st, servers).await;
    }
    opened
}

fn refuse(ctx: &SessionCtx, st: &mut State, msg: Message, text: String) {
    let Message { id, input, .. } = msg;
    match st.turns.open().cloned() {
        Some(running) => {
            ctx.out.notice(NoticeLevel::Error, text);
            ctx.out.user_message(&running, &id, input);
            ctx.out.unread(&id);
        }
        None => {
            start_turn(ctx, st, id, input);
            finish_turn(ctx, st, TurnOutcome::Failed, Some(text.clone()));
            st.failed = Some(text);
            idle(ctx, st);
        }
    }
}

async fn start_failed(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    e: anyhow::Error,
) -> Result<()> {
    let reserved = st.reserved.take();
    if e.is::<GaveUp>() || reserved.is_none() && !st.turns.is_open() {
        return Err(e);
    }
    let lost = e.is::<SessionLost>();
    let text = format!("{e:#}");
    let tail = acp.tail().await;
    if !tail.is_empty() {
        tracing::warn!("{} didn't start: {text}\n{tail}", acp.program);
    }
    if let Some((turn, input)) = reserved {
        start_turn(ctx, st, turn, input);
    }
    drop_held(ctx, st);
    st.turns.session_lost = lost;
    finish_turn(ctx, st, TurnOutcome::Failed, Some(text.clone()));
    st.failed = Some(text.clone());
    idle(ctx, st);
    Err(EndedTurn(text).into())
}

async fn step(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    bin: &Path,
    servers: &[Value],
    st: &mut State,
) -> Result<bool> {
    let quiet = st.wake_until;
    let timer = st.timers.iter().map(|(at, _)| *at).min();
    let watching = st.watch.is_some();
    tokio::select! {
        biased;
        msg = acp.read() => {
            let Some(msg) = msg? else {
                return Err(exited(ctx, acp, st).await);
            };
            on_message(ctx, acp, bin, servers, st, msg).await?;
        }
        cmd = ctx.cmds.recv() => {
            let Some(cmd) = cmd else { return Ok(false); };
            acp.record_app(&cmd);
            return on_command(ctx, acp, bin, servers, st, cmd).await;
        }
        side = async { st.watch.as_mut().unwrap().events.recv().await }, if watching => {
            match side {
                Some(side) => {
                    on_side(ctx, st, side);
                    stop_children(ctx, acp, st).await?;
                }
                None => st.watch = None,
            }
        }
        Some(ended) = st.left.join_next() => match ended {
            Ok(tool) => left::over(ctx, st, &tool, false),
            Err(e) => tracing::warn!("couldn't tell when a background command ended: {e}"),
        },
        _ = async { tokio::time::sleep_until(timer.unwrap()).await }, if timer.is_some() => {
            on_timers(ctx, st);
        }
        _ = async { tokio::time::sleep_until(quiet.unwrap()).await }, if quiet.is_some() => {
            st.wake_until = None;
            if st.prompts.is_empty() && st.turns.is_open() {
                finish_turn(ctx, st, TurnOutcome::Completed, None);
                idle(ctx, st);
                if st.needs_respawn {
                    respawn_without_bypass(ctx, acp, bin, servers, st).await?;
                }
            }
        }
    }
    Ok(true)
}

async fn exited(ctx: &SessionCtx, acp: &mut Acp, st: &mut State) -> anyhow::Error {
    let code = acp.wait_code().await;
    let code = code.map_or_else(|| "killed".into(), |c| c.to_string());
    tracing::warn!("{} exited ({code})", acp.program);
    drop_held(ctx, st);
    drop_steers(ctx, st);
    let open = st.turns.is_open();
    let text = stopped(
        st.agent.kind().name(),
        format!("It ended with {code}.\n{}", acp.tail().await).trim(),
    );
    finish_turn(ctx, st, TurnOutcome::Failed, Some(text.clone()));
    left::all_over(ctx, st);
    if open {
        EndedTurn(text).into()
    } else {
        anyhow!("it exited")
    }
}

fn listed(st: &State) -> Listed {
    let model = st.choices.model.as_ref();
    let models = model
        .map(|(_, l, _)| l.clone())
        .unwrap_or_default()
        .into_iter()
        .map(|c| {
            let efforts = st.choices.efforts_of(&c.id);
            Choice {
                efforts: (!efforts.is_empty()).then_some(efforts),
                ..c
            }
        })
        .collect();
    Listed {
        model: model.map(|(_, _, v)| v.clone()).filter(|v| !v.is_empty()),
        models,
        modes: st.choices.mode_list(),
    }
}

fn announce(ctx: &SessionCtx, st: &mut State) {
    let Listed {
        model,
        models,
        modes,
    } = listed(st);
    let now = Event::Session {
        session_id: st.session.clone(),
        model,
        cwd: ctx.cwd.to_string_lossy().to_string(),
        tools: vec![],
        slash_commands: st.slash.clone(),
        permission_mode: if st.bypass {
            Some(BYPASS.into())
        } else {
            st.choices.mode_current().map(|m| st.choices.to_corra(&m))
        },
        models,
        efforts: st
            .choices
            .effort
            .as_ref()
            .map(|(_, l, _)| l.clone())
            .unwrap_or_default(),
        modes,
        harness: Some(Box::new(st.harness.clone())),
        version: None,
    };
    if st.announced.as_ref() != Some(&now) {
        ctx.out.event(now.clone());
        st.announced = Some(now);
    }
}

async fn cancel_shared(acp: &mut Acp, st: &State) {
    if acp.is_shared()
        && !st.session.is_empty()
        && let Err(e) = acp
            .notify("session/cancel", json!({ "sessionId": st.session }))
            .await
    {
        tracing::debug!("couldn't cancel a stopped shared session: {e:#}");
    }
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
            send_command(ctx, acp, bin, servers, st, msg, settings).await?;
        }
        SessionCmd::Interrupt => interrupt_command(ctx, acp, bin, servers, st).await?,
        SessionCmd::Respond { request, response } => {
            answer(ctx, acp, st, &request, response).await?
        }
        SessionCmd::Settings(s) => {
            if let Some(text) = settings::refused(st, s.permission_mode.as_deref()) {
                ctx.out.notice(NoticeLevel::Error, text);
                return Ok(true);
            }
            apply_settings(ctx, acp, st, s, false).await?;
            if st.needs_respawn && !st.turns.is_open() {
                respawn_without_bypass(ctx, acp, bin, servers, st).await?;
            }
            while let Some(msg) = acp.early.pop_front() {
                on_message(ctx, acp, bin, servers, st, msg).await?;
            }
        }
        SessionCmd::Stop => return stop_command(ctx, acp, st).await,
        SessionCmd::StopTask { tool } => stop_task(ctx, acp, st, &tool).await?,
        SessionCmd::SignIn { .. } => {}
    }
    Ok(true)
}

async fn stop_task(ctx: &SessionCtx, acp: &mut Acp, st: &mut State, tool: &str) -> Result<()> {
    if st.work.has(tool, WorkKind::Agent) {
        st.to_stop.push(tool.to_string());
        return stop_children(ctx, acp, st).await;
    }
    if let Some((method, params)) = st.agent.stop_command(&st.session, tool) {
        acp.request(method, params).await?;
        return Ok(());
    }
    left::stop(st, tool);
    Ok(())
}

async fn stop_children(ctx: &SessionCtx, acp: &mut Acp, st: &mut State) -> Result<()> {
    if !st.agent.stops_children() {
        return Ok(());
    }
    for tool in std::mem::take(&mut st.to_stop) {
        let Some(child) = session_of(st, &tool) else {
            st.to_stop.push(tool);
            continue;
        };
        acp.notify("session/cancel", json!({ "sessionId": child }))
            .await?;
        children::task_over(ctx, st, &tool, "stopped", String::new());
    }
    Ok(())
}

async fn send_command(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    bin: &Path,
    servers: &[Value],
    st: &mut State,
    msg: Message,
    settings: Option<AgentSettings>,
) -> Result<()> {
    if let Some(text) = settings
        .as_ref()
        .and_then(|s| settings::refused(st, s.permission_mode.as_deref()))
    {
        refuse(ctx, st, msg, text);
        return Ok(());
    }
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
            st.noted(msg.note);
            start_turn(ctx, st, msg.id, msg.input.clone());
            prompt(acp, st, &msg.input).await?;
        }
        Some(_) if !st.asks.is_empty() => hold(ctx, st, msg),
        Some(running) => {
            close_text(ctx, st);
            st.noted(msg.note);
            ctx.out.user_message(&running, &msg.id, msg.input.clone());
            say(acp, st, msg.id, msg.input).await?;
        }
    }
    Ok(())
}

async fn interrupt_command(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    bin: &Path,
    servers: &[Value],
    st: &mut State,
) -> Result<()> {
    if !st.turns.is_open() && st.prompts.is_empty() && st.asks.is_empty() {
        return Ok(());
    }
    acp.notify("session/cancel", json!({ "sessionId": st.session }))
        .await?;
    drop_held(ctx, st);
    st.injected.stop();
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
    Ok(())
}

async fn stop_command(ctx: &mut SessionCtx, acp: &mut Acp, st: &mut State) -> Result<bool> {
    drop_held(ctx, st);
    drop_steers(ctx, st);
    finish_turn(ctx, st, TurnOutcome::Interrupted, None);
    left::all_over(ctx, st);
    cancel_shared(acp, st).await;
    Ok(false)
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
        (Some("session/update"), _) => on_session_update(ctx, st, &msg["params"]),
        (Some("quota/status_update"), None) if st.quota => quota::show(ctx, st, &msg["params"]),
        (Some("session/request_permission"), Some(id)) => {
            on_permission(ctx, acp, st, id.clone(), &msg["params"]).await?;
        }
        (Some("elicitation/create"), Some(id)) if asked_in(&msg["params"]).is_some() => {
            on_form(ctx, st, id.clone(), &msg["params"]);
        }
        (Some("elicitation/create"), Some(id)) => {
            acp.reply(id, json!({ "action": "decline" })).await?;
            ctx.out.notice(
                NoticeLevel::Info,
                format!(
                    "{} asked something Corra can't show yet: {}",
                    st.agent.kind().name(),
                    msg["params"]["message"].as_str().unwrap_or("")
                ),
            );
        }
        (Some(other), Some(id)) => {
            acp.write(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("Corra doesn't handle {other}") } }))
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
                on_prompt_reply(ctx, acp, bin, servers, st, id, &msg).await?;
            } else if st.quota_asked == Some(id) {
                st.quota_asked = None;
                quota::show(ctx, st, &msg["result"]);
            } else if let Some(what) = st.pending.remove(&id) {
                on_option_reply(ctx, st, &what, &msg);
            } else if let Some(steer) = st.injected.answered(id) {
                on_steer_reply(ctx, acp, st, steer, &msg).await?;
            }
        }
        (None, None) => {}
    }
    Ok(())
}

fn on_session_update(ctx: &SessionCtx, st: &mut State, params: &Value) {
    let u = &params["update"];
    let sid = params["sessionId"].as_str().unwrap_or_default();
    if sid != st.session && st.children.contains_key(sid) {
        on_child(ctx, st, sid, None, u);
    } else if let Some((child, title)) = st.agent.child_of(u) {
        on_child(ctx, st, &child, title, u);
    } else {
        on_update(ctx, st, u);
    }
}

async fn on_prompt_reply(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    bin: &Path,
    servers: &[Value],
    st: &mut State,
    id: u64,
    msg: &Value,
) -> Result<()> {
    let steer = st.steers.remove(&id);
    if let Some(e) = msg.get("error") {
        prompt_failed(ctx, st, e, steer);
    } else if let Some(r) = msg["result"]["stopReason"].as_str() {
        if r == "cancelled"
            && let Some(item) = steer
        {
            ctx.out.unread(&item);
        }
        st.stop = Some(r.to_string());
    }
    let used = &msg["result"]["usage"];
    if used.is_object() {
        let so_far = st.turn_usage.take().unwrap_or_default();
        st.turn_usage = Some(add_usage(so_far, prompt_usage(st.agent, used)));
    }
    if !st.prompts.is_empty() || !st.asks.is_empty() {
        return Ok(());
    }
    let (outcome, error) = prompt_outcome(st);
    let missed = st.injected.missed() && outcome == TurnOutcome::Completed;
    finish_turn(ctx, st, outcome, error);
    idle(ctx, st);
    st.failed = None;
    if st.needs_respawn {
        respawn_without_bypass(ctx, acp, bin, servers, st).await?;
    }
    if let Some((id, next)) = st.held.pop_front() {
        start_turn(ctx, st, id, next.clone());
        prompt(acp, st, &next).await?;
    } else if missed {
        nudge(ctx, acp, st).await?;
    }
    Ok(())
}

fn prompt_failed(ctx: &SessionCtx, st: &mut State, e: &Value, steer: Option<String>) {
    st.limit_resets = quota::resets_at(e).or(st.limit_resets);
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
        ctx.out.notice(
            NoticeLevel::Warning,
            format!("{} didn't take a message: {text}", st.agent.kind().name()),
        );
    }
}

fn prompt_usage(agent: &dyn AcpAgent, u: &Value) -> Usage {
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    let thinking = u["thoughtTokens"].as_u64();
    let beside_output = if agent.output_leaves_out_thinking() {
        thinking.unwrap_or(0)
    } else {
        0
    };
    Usage {
        input_tokens: n("inputTokens"),
        output_tokens: n("outputTokens") + beside_output,
        cache_read_tokens: n("cachedReadTokens"),
        cache_write_tokens: n("cachedWriteTokens"),
        cost_usd: u["costUsd"].as_f64(),
        reasoning_tokens: thinking,
        duration_ms: None,
        models: u["models"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(model, u)| prompt_usage(agent, u).of_model(model.clone()))
            .collect(),
    }
}

fn prompt_outcome(st: &State) -> (TurnOutcome, Option<String>) {
    let name = st.agent.kind().name();
    match (st.stop.as_deref(), st.failed.clone()) {
        (_, Some(e)) => (TurnOutcome::Failed, Some(e)),
        (Some("cancelled"), _) => (TurnOutcome::Interrupted, None),
        (Some("refusal"), _) => (
            TurnOutcome::Failed,
            Some(format!(
                "{name} refused or ran out of quota for this request."
            )),
        ),
        (Some("max_tokens"), _) => (
            TurnOutcome::Failed,
            Some(format!("{name} hit its output limit.")),
        ),
        _ => (TurnOutcome::Completed, None),
    }
}

fn setting_name(config: Option<&str>) -> &'static str {
    match config {
        None | Some("mode") => "mode",
        Some("model") => "model",
        Some(_) => "effort",
    }
}

fn on_option_reply(ctx: &SessionCtx, st: &mut State, what: &Value, msg: &Value) {
    if let Some(e) = msg.get("error") {
        ctx.out.notice(
            NoticeLevel::Warning,
            format!(
                "{} didn't change its {}: {}",
                st.agent.kind().name(),
                setting_name(what["config"].as_str()),
                e["message"].as_str().unwrap_or("")
            ),
        );
    } else {
        st.choices.read(&msg["result"]);
        if let Some(m) = what["mode"].as_str() {
            st.choices.mode_is(Some(m.to_string()));
        }
    }
}

#[cfg(test)]
mod tests;
