use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::asks::{Allowed, Ask};
use super::events::{Kid, Place, Scope, Shell};
use super::lists::{self, Lists, model_id};
use super::permissions::{self, BUILD, agent_of};
use super::server::{Heard, Link, Refused, part};
use super::{Opencode, REFUSED, SIGN_IN, past};
use crate::agents::acp::effort_for;
use crate::agents::antigravity::parse_rfc3339_ms;
use crate::agents::child::{EndedTurn, GaveUp, stopped, with_output};
use crate::agents::session::{Asks, Turns, Work};
use crate::agents::{Listed, Message, SessionCmd, SessionCtx, SessionLost, mcp};

pub(super) const NAME: &str = "OpenCode";
const SETTLES_IN: Duration = Duration::from_secs(10);
const LOADS_IN: Duration = Duration::from_secs(3);
const QUIET_FOR: Duration = Duration::from_millis(300);
const CONNECTS_IN: Duration = Duration::from_secs(8);
const RELISTS_AFTER: Duration = Duration::from_millis(400);
const COMMAND_STARTS_IN: Duration = Duration::from_secs(5);

pub(super) struct State {
    pub(super) link: Link,
    pub(super) session: String,
    pub(super) folder: PathBuf,
    pub(super) dirs: Vec<PathBuf>,
    pub(super) settings: AgentSettings,
    pub(super) mode: String,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) lists: Lists,
    pub(super) relist: Option<Instant>,
    pub(super) turns: Turns,
    pub(super) began: Option<Instant>,
    pub(super) running: bool,
    pub(super) quiet_until: Option<Instant>,
    pub(super) failed: Option<String>,
    pub(super) limit_resets: Option<i64>,
    pub(super) finish: Option<String>,
    pub(super) spent: Usage,
    pub(super) context: Option<u64>,
    pub(super) compacts_from: Option<u64>,
    pub(super) compact_at: Option<u64>,
    pub(super) compact_next: Option<u64>,
    pub(super) asked_to_compact: bool,
    pub(super) compacting: Option<super::events::Compacting>,
    pub(super) sent: HashMap<String, String>,
    pub(super) main: Scope,
    pub(super) kids: HashMap<String, Kid>,
    pub(super) shells: HashMap<String, Shell>,
    pub(super) work: Work,
    pub(super) asks: Asks<Ask>,
    pub(super) allowed: Allowed,
    pub(super) retry_said: Option<i64>,
    pub(super) wake_cause: Option<String>,
    pub(super) counted: HashSet<String>,
    pub(super) marker: Option<String>,
    pub(super) signing: Option<super::sign_in::SignIn>,
    pub(super) tools: Option<Value>,
    pub(super) tools_on: bool,
}

impl State {
    pub(super) fn new(link: Link, ctx: &SessionCtx) -> State {
        let folder = PathBuf::from(link.folder());
        let threshold = ctx.spec.agent_env.iter().rev();
        let threshold = threshold
            .clone()
            .find(|(k, _)| k == corra_proto::AUTO_COMPACT_VAR)
            .and_then(|(_, v)| v.parse().ok());
        State {
            link,
            session: String::new(),
            folder,
            dirs: ctx.extra_dirs.clone(),
            settings: ctx.spec.settings.clone(),
            mode: BUILD.into(),
            model: None,
            effort: None,
            lists: Lists::default(),
            relist: None,
            turns: Turns::default(),
            began: None,
            running: false,
            quiet_until: None,
            failed: None,
            limit_resets: None,
            finish: None,
            spent: Usage::default(),
            context: None,
            compacts_from: None,
            compact_at: threshold,
            compact_next: threshold,
            asked_to_compact: false,
            compacting: None,
            sent: HashMap::new(),
            main: Scope::default(),
            kids: HashMap::new(),
            shells: HashMap::new(),
            work: Work::default(),
            asks: Asks::default(),
            allowed: Allowed::default(),
            retry_said: None,
            wake_cause: None,
            counted: HashSet::new(),
            marker: None,
            signing: None,
            tools: None,
            tools_on: false,
        }
    }

    pub(super) fn path(&self, rest: &str) -> String {
        session_path(&self.session, rest)
    }

    pub(super) fn window(&self) -> Option<u64> {
        let model = self.model.as_ref()?;
        self.lists.windows.get(model).copied()
    }

    pub(super) fn place<'a>(&'a self, ctx: &'a SessionCtx, turn: &str) -> Place<'a> {
        Place {
            out: &ctx.out,
            folder: &self.folder,
            turn: turn.to_string(),
        }
    }
}

pub(super) fn session_path(session: &str, rest: &str) -> String {
    format!("/api/session/{}{rest}", part(session))
}

pub(super) async fn run(mut ctx: SessionCtx, bin: PathBuf) {
    crate::agents::acp::AcpAgent::reopen(&Opencode, &ctx, &bin).await;
    let link = super::serve(&ctx, &bin);
    serve(&mut ctx, link).await;
}

pub(super) async fn serve(ctx: &mut SessionCtx, link: Result<Link>) {
    let failed = drive(ctx, link).await.err().filter(|e| !e.is::<GaveUp>());
    let shown = failed.as_ref().is_some_and(|e| e.is::<EndedTurn>());
    let error = failed.map(|e| format!("{e:#}"));
    if let Some(e) = error.as_ref().filter(|_| !shown) {
        ctx.out
            .notice(NoticeLevel::Error, format!("{NAME} stopped: {e}"));
    }
    ctx.out.exited(error);
}

async fn drive(ctx: &mut SessionCtx, link: Result<Link>) -> Result<()> {
    let turn = mcp::CurrentTurn::default();
    let server = if ctx.spec.tools.is_empty() {
        None
    } else {
        let looks = mcp::Looks {
            out: ctx.out.clone(),
            agent: ctx.spec.agent,
            shelf: crate::images::Shelf::here(),
            parks_results: true,
        };
        let (defs, hub) = (ctx.spec.tools.clone(), ctx.hub.clone());
        let tools = mcp::Tools::new(ctx.spec.thread, defs, hub, looks);
        Some(mcp::serve(tools, turn.clone(), &mcp::socket_dir())?)
    };
    let mut st = State::new(link?, ctx);
    if let Some(s) = &server {
        let exe = std::env::current_exe()?;
        st.tools = Some(json!({
            "type": "local",
            "command": [exe.to_string_lossy(), "mcp-bridge", s.path.to_string_lossy()],
            "timeout": { "execution": mcp::LONGEST_CALL.as_millis() as u64 },
        }));
    }
    let result = talk(ctx, &mut st, turn).await;
    leave(&mut st).await;
    super::events::all_over(ctx, &mut st);
    drop(server);
    match result {
        Err(e) if !e.is::<EndedTurn>() && !e.is::<GaveUp>() => {
            let (_, tail) = st.link.ended();
            Err(anyhow!(with_output(format!("{e:#}"), &tail)))
        }
        other => other,
    }
}

async fn talk(ctx: &mut SessionCtx, st: &mut State, current: mcp::CurrentTurn) -> Result<()> {
    let initial = ctx.initial.take();
    if initial.is_none() {
        ctx.out.status(ThreadStatus::Idle);
    }
    if let Err(e) = connect(ctx, st).await {
        return start_failed(ctx, st, initial, e);
    }
    announce(ctx, st);
    if let Some(msg) = initial {
        on_send(ctx, st, msg).await;
    }
    loop {
        *current.lock().unwrap() = st.turns.open_or_last();
        if !step(ctx, st).await? {
            return Ok(());
        }
    }
}

fn start_failed(
    ctx: &SessionCtx,
    st: &mut State,
    initial: Option<Message>,
    e: anyhow::Error,
) -> Result<()> {
    let Some(msg) = initial else {
        return Err(e);
    };
    let text = with_output(format!("{e:#}"), &st.link.ended().1);
    st.turns.session_lost = e.is::<SessionLost>();
    st.turns.start(&ctx.out, msg.id, msg.input, &st.settings);
    let failed = TurnOutcome::Failed;
    let usage = Some(Usage::default());
    st.turns
        .end(&ctx.out, failed, usage, Some(text.clone()), None, None);
    ctx.out.status(ThreadStatus::Error);
    Err(EndedTurn(text).into())
}

async fn step(ctx: &mut SessionCtx, st: &mut State) -> Result<bool> {
    let (relist, quiet) = (st.relist, st.quiet_until);
    let signing = st.signing.as_ref().map(|s| s.look);
    tokio::select! {
        biased;
        heard = st.link.next() => match heard {
            Some(Heard::Event(event)) => super::events::on_event(ctx, st, &event).await,
            Some(Heard::Missed) => super::events::catch_up(ctx, st).await,
            None => return Err(exited(ctx, st).await),
        },
        cmd = ctx.cmds.recv() => {
            let Some(cmd) = cmd else { return Ok(false) };
            return on_command(ctx, st, cmd).await;
        }
        () = async { tokio::time::sleep_until(relist.unwrap()).await }, if relist.is_some() => {
            st.relist = None;
            refresh(ctx, st).await;
        }
        () = async { tokio::time::sleep_until(signing.unwrap()).await }, if signing.is_some() => {
            super::sign_in::look(ctx, st).await;
        }
        () = async { tokio::time::sleep_until(quiet.unwrap()).await }, if quiet.is_some() => {
            st.quiet_until = None;
            if !st.running && st.turns.is_open() {
                give_back(ctx, st).await;
                super::events::finish(ctx, st, TurnOutcome::Completed, None).await;
            }
        }
    }
    Ok(true)
}

async fn exited(ctx: &SessionCtx, st: &mut State) -> anyhow::Error {
    let (code, tail) = st.link.over().await;
    let code = code.map_or_else(|| "killed".into(), |c| c.to_string());
    tracing::warn!("opencode exited ({code})");
    for (_, msg) in st.sent.drain() {
        ctx.out.unread(&msg);
    }
    if !st.turns.is_open() {
        return anyhow!("it exited");
    }
    let said = format!("It ended with {code}.\n{tail}");
    let text = stopped(NAME, said.trim());
    super::events::close(ctx, st, TurnOutcome::Failed, Some(text.clone()), None);
    EndedTurn(text).into()
}

async fn leave(st: &mut State) {
    if st.session.is_empty() {
        return;
    }
    if st.running {
        quietly(st.link.server.post(&st.path("/interrupt"), json!({})).await);
    }
    let kids: Vec<String> = st
        .kids
        .iter()
        .filter(|(_, k)| k.running)
        .map(|(id, _)| id.clone())
        .collect();
    let shells = st.shells.iter().filter(|(_, s)| s.work.is_some());
    let jobs: Vec<String> = shells.map(|(id, _)| id.clone()).chain(kids).collect();
    for job in jobs {
        cancel_job(st, &job).await;
    }
    if st.tools_on {
        let at = [("location[directory]", st.link.folder())];
        let at: Vec<(&str, &str)> = at.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let path = format!("/api/experimental/mcp/{}", mcp::SERVER);
        quietly(st.link.server.delete(&path, &at).await);
    }
}

pub(super) fn quietly(said: Result<Value, Refused>) {
    if let Err(e) = said {
        tracing::debug!("opencode: {e}");
    }
}

pub(super) async fn cancel_job(st: &State, job: &str) -> bool {
    let path = format!("/api/experimental/job/{}/cancel", part(job));
    let quiet = [("quiet", "true")];
    let server = &st.link.server;
    if server.post_with(&path, &quiet, json!({})).await.is_ok() {
        return true;
    }
    let said = if st.shells.contains_key(job) {
        let folder = st.link.folder();
        let at = [("location[directory]", folder.as_str())];
        server
            .delete(&format!("/api/shell/{}", part(job)), &at)
            .await
    } else {
        server
            .post(&session_path(job, "/interrupt"), json!({}))
            .await
    };
    said.inspect_err(|e| tracing::warn!("couldn't stop {job}: {e}"))
        .is_ok()
}

fn lost(what: &str, why: &dyn std::fmt::Display) -> anyhow::Error {
    SessionLost(format!("{NAME} couldn't {what} ({why}). Your saved conversation was kept, so its history isn't lost. Try sending your message again.")).into()
}

async fn connect(ctx: &SessionCtx, st: &mut State) -> Result<()> {
    st.lists = lists::read(&st.link).await?;
    let wanted = ctx.spec.settings.model.clone();
    if !st.lists.settled() || wanted.as_ref().is_some_and(|m| !st.lists.has(m)) {
        settle(st, wanted.as_deref()).await?;
    }
    let info = open(ctx, st).await?;
    st.session = info["id"].as_str().unwrap_or_default().to_string();
    if st.session.is_empty() {
        bail!("{NAME} opened a conversation without an id");
    }
    st.link.own(&st.session);
    st.model = model_id(&info["model"]).or_else(|| st.lists.default.clone());
    st.effort = info["model"]["variant"].as_str().map(String::from);
    st.mode = info["agent"].as_str().unwrap_or(BUILD).to_string();
    clear_inbox(st).await;
    known_kids(st).await;
    st.marker = past::marker(st).await;
    let s = ctx.spec.settings.clone();
    apply(ctx, st, s, true).await?;
    Ok(())
}

pub(super) async fn choices(ctx: &SessionCtx, bin: &Path) -> Result<Listed> {
    let mut st = State::new(super::serve(ctx, bin)?, ctx);
    st.lists = lists::read(&st.link).await?;
    settle(&mut st, None).await?;
    Ok(Listed {
        model: st.lists.default.clone(),
        models: st.lists.models.clone(),
        modes: st.lists.modes(),
    })
}

async fn settle(st: &mut State, wanted: Option<&str>) -> Result<()> {
    let mut until = Instant::now() + SETTLES_IN;
    let mut loaded = false;
    loop {
        let quiet = match (loaded, st.lists.settled()) {
            (true, _) => QUIET_FOR,
            (false, true) => LOADS_IN,
            (false, false) => SETTLES_IN,
        };
        let next = until.min(Instant::now() + quiet);
        let heard = tokio::time::timeout_at(next, st.link.next()).await;
        match heard {
            Ok(None) => bail!("OpenCode's server stopped while it was starting"),
            Ok(Some(Heard::Event(e))) if e["type"] == "plugin.updated" => {
                loaded = true;
                until = until.min(Instant::now() + LOADS_IN);
            }
            Ok(Some(Heard::Event(_))) => {}
            Ok(Some(Heard::Missed)) => {}
            Err(_) => {
                st.lists = lists::read(&st.link).await?;
                let listed = wanted.is_none_or(|m| st.lists.has(m));
                if listed && st.lists.settled() || !loaded || Instant::now() >= until {
                    return Ok(());
                }
            }
        }
    }
}

async fn open(ctx: &SessionCtx, st: &mut State) -> Result<Value> {
    let server = st.link.server.clone();
    if let Some(id) = &ctx.spec.resume_session {
        let info = server
            .get(&session_path(id, ""), &[])
            .await
            .map_err(|e| lost("reopen this conversation", &e))?;
        st.session.clone_from(id);
        if let Some(at) = &ctx.spec.resume_at {
            past::back_to(st, at).await?;
        }
        moved_here(st, &info["data"]).await?;
        return Ok(info["data"].clone());
    }
    if let Some(fork) = &ctx.spec.fork_of {
        st.session.clone_from(&fork.session);
        let before = match &fork.at_message {
            Some(at) => past::after(st, at).await?,
            None => None,
        };
        let made = server
            .post(&st.path("/fork"), json!({ "before": before }))
            .await
            .map_err(|e| lost("fork that conversation", &e))?;
        st.session = made["data"]["id"].as_str().unwrap_or_default().to_string();
        moved_here(st, &made["data"]).await?;
        return Ok(made["data"].clone());
    }
    let mut body = json!({ "location": { "directory": st.link.folder() } });
    let mode = wanted_mode(st, &ctx.spec.settings)?.unwrap_or_else(|| BUILD.into());
    body["agent"] = json!(agent_of(&mode));
    body["permissions"] = json!(rules(st, &mode));
    let made = server
        .post("/api/session", body)
        .await
        .map_err(|e| anyhow!("{NAME} didn't open a conversation: {e}"))?;
    Ok(made["data"].clone())
}

async fn moved_here(st: &State, info: &Value) -> Result<()> {
    let folder = st.link.folder();
    let there = info["location"]["directory"].as_str().unwrap_or_default();
    let same = Path::new(there)
        .canonicalize()
        .is_ok_and(|p| p == Path::new(&folder));
    if same {
        return Ok(());
    }
    st.link
        .server
        .post(&st.path("/move"), json!({ "directory": folder }))
        .await
        .map(drop)
        .map_err(|e| lost("move this conversation to the project's folder", &e))
}

async fn clear_inbox(st: &State) {
    let left = match st.link.server.get(&st.path("/inbox"), &[]).await {
        Ok(left) => left,
        Err(e) => return tracing::debug!("couldn't read what OpenCode still had waiting: {e}"),
    };
    for item in left["data"].as_array().into_iter().flatten() {
        if item["type"] != "synthetic"
            && let Some(id) = item["id"].as_str()
        {
            let path = st.path(&format!("/inbox/{}", part(id)));
            quietly(st.link.server.delete(&path, &[]).await);
        }
    }
}

async fn known_kids(st: &mut State) {
    let query = [("parentID", st.session.as_str()), ("limit", "100")];
    match st.link.server.get("/api/session", &query).await {
        Ok(kids) => {
            for k in kids["data"].as_array().into_iter().flatten() {
                if let Some(id) = k["id"].as_str() {
                    st.link.own(id);
                    st.kids.insert(id.to_string(), Kid::from_session(k));
                }
            }
        }
        Err(e) => tracing::debug!("couldn't list this conversation's subagents: {e}"),
    }
}

fn rules(st: &State, mode: &str) -> Vec<Value> {
    let agent = st.lists.agent(agent_of(mode));
    permissions::rules(mode, &agent, &st.folder, &st.dirs)
}

fn offered(st: &State) -> Vec<String> {
    st.lists.modes().into_iter().map(|m| m.id).collect()
}

fn refused(st: &State, mode: Option<&str>) -> Option<String> {
    let harness = HarnessInfo::of(AgentKind::Opencode);
    corra_proto::settings::refusal(&harness, mode?, &offered(st))
}

fn wanted_mode(st: &State, s: &AgentSettings) -> Result<Option<String>> {
    if let Some(text) = refused(st, s.permission_mode.as_deref()) {
        bail!("{text}");
    }
    Ok(s.permission_mode.clone())
}

async fn apply(ctx: &SessionCtx, st: &mut State, s: AgentSettings, first: bool) -> Result<()> {
    let mode = wanted_mode(st, &s)?;
    let mut changed = AgentSettings::default();
    set_model(ctx, st, &s, &mut changed).await;
    if let Some(mode) = mode
        && (first || mode != st.mode)
    {
        set_mode(ctx, st, &mode).await?;
        changed.permission_mode = Some(mode);
    }
    st.settings.merge(&s);
    let news = changed != AgentSettings::default();
    if !first && news {
        ctx.out.event(Event::SettingsChanged { settings: changed });
        announce(ctx, st);
    }
    Ok(())
}

async fn set_model(
    ctx: &SessionCtx,
    st: &mut State,
    s: &AgentSettings,
    changed: &mut AgentSettings,
) {
    let model = s.model.clone().or_else(|| st.model.clone());
    let Some(model) = model else { return };
    let efforts = st.lists.efforts(Some(&model));
    let wanted = s.effort.as_ref().or(st.settings.effort.as_ref());
    let effort = wanted.and_then(|e| effort_for(e, &efforts));
    let same_effort = effort == st.effort || effort.is_none() && s.effort.is_none();
    if st.model.as_ref() == Some(&model) && same_effort {
        return;
    }
    let Some((provider, id)) = model.split_once('/') else {
        return;
    };
    let mut body = json!({ "model": { "id": id, "providerID": provider } });
    if let Some(e) = &effort {
        body["model"]["variant"] = json!(e);
    }
    if let Err(e) = st.link.server.post(&st.path("/model"), body).await {
        let text = format!("{NAME} didn't change its model: {e}");
        ctx.out.notice(NoticeLevel::Warning, text);
        return;
    }
    if st.model.as_ref() != Some(&model) {
        changed.model = Some(model.clone());
    }
    if s.effort.is_some() {
        changed.effort.clone_from(&s.effort);
    }
    (st.model, st.effort) = (Some(model), effort);
}

async fn set_mode(ctx: &SessionCtx, st: &mut State, mode: &str) -> Result<()> {
    let server = st.link.server.clone();
    let said = |e: Refused| anyhow!("{NAME} didn't change its mode: {e}");
    let body = json!({ "permissions": rules(st, mode) });
    server
        .patch(&st.path(""), body.clone())
        .await
        .map_err(said)?;
    for (kid, k) in &st.kids {
        if k.running {
            quietly(server.patch(&session_path(kid, ""), body.clone()).await);
        }
    }
    let agent = json!({ "agent": agent_of(mode) });
    server.post(&st.path("/agent"), agent).await.map_err(said)?;
    st.mode = mode.to_string();
    super::asks::mode_changed(ctx, st).await;
    Ok(())
}

async fn refresh(ctx: &SessionCtx, st: &mut State) {
    match lists::read(&st.link).await {
        Ok(now) if now.settled() && now != st.lists => {
            st.lists = now;
            announce(ctx, st);
        }
        Ok(_) => {}
        Err(e) => tracing::debug!("couldn't list OpenCode's models again: {e}"),
    }
}

pub(super) fn relist_soon(st: &mut State) {
    st.relist
        .get_or_insert_with(|| Instant::now() + RELISTS_AFTER);
}

pub(super) fn announce(ctx: &SessionCtx, st: &State) {
    ctx.out.event(Event::Session {
        session_id: st.session.clone(),
        model: st.model.clone(),
        cwd: ctx.cwd.to_string_lossy().to_string(),
        tools: vec![],
        slash_commands: st.lists.slash(),
        permission_mode: Some(st.mode.clone()),
        models: st.lists.models.clone(),
        efforts: st.lists.efforts(st.model.as_deref()),
        modes: st.lists.modes(),
        harness: Some(Box::new(HarnessInfo::of(AgentKind::Opencode))),
        version: None,
    });
}

async fn ensure_tools(st: &mut State) -> Result<(), Refused> {
    let Some(config) = st.tools.clone().filter(|_| !st.tools_on) else {
        return Ok(());
    };
    let folder = st.link.folder();
    let at = [("location[directory]", folder.as_str())];
    let path = format!("/api/experimental/mcp/{}", mcp::SERVER);
    let server = st.link.server.clone();
    server.put(&path, &at, json!({ "config": config })).await?;
    st.tools_on = true;
    let until = Instant::now() + CONNECTS_IN;
    while Instant::now() < until {
        let all = server.get("/api/mcp", &at).await?;
        let ours = all["data"].as_array().into_iter().flatten();
        let ours = ours.into_iter().find(|s| s["name"] == mcp::SERVER);
        match ours.and_then(|s| s["status"]["status"].as_str()) {
            Some("pending") | None => tokio::time::sleep(Duration::from_millis(50)).await,
            Some("connected") => return Ok(()),
            Some(other) => {
                tracing::warn!("OpenCode couldn't use Corra's tools: {other}");
                return Ok(());
            }
        }
    }
    Ok(())
}

async fn on_command(ctx: &mut SessionCtx, st: &mut State, cmd: SessionCmd) -> Result<bool> {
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
            if let Some(s) = settings
                && let Err(e) = apply(ctx, st, s, false).await
            {
                refuse(ctx, st, msg, format!("{e:#}"));
                return Ok(true);
            }
            on_send(ctx, st, msg).await;
        }
        SessionCmd::Interrupt => on_interrupt(ctx, st).await,
        SessionCmd::StopTask { tool } => super::events::stop_task(ctx, st, &tool).await,
        SessionCmd::Respond { request, response } => {
            if st.signing.as_ref().is_some_and(|s| s.request == request) {
                if !matches!(response, RequestResponse::Allow { .. }) {
                    super::sign_in::give_up(ctx, st, TurnOutcome::Failed).await;
                }
                return Ok(true);
            }
            super::asks::answer(ctx, st, &request, response).await;
        }
        SessionCmd::Settings(s) => {
            if let Err(e) = apply(ctx, st, s, false).await {
                ctx.out.notice(NoticeLevel::Error, format!("{e:#}"));
            }
        }
        SessionCmd::Stop => {
            super::sign_in::drop_it(ctx, st).await;
            give_back(ctx, st).await;
            super::events::close(ctx, st, TurnOutcome::Interrupted, None, None);
            return Ok(false);
        }
        SessionCmd::SignIn { .. } => {}
    }
    Ok(true)
}

fn refuse(ctx: &SessionCtx, st: &mut State, msg: Message, text: String) {
    if let Some(running) = st.turns.open().cloned() {
        ctx.out.notice(NoticeLevel::Error, text);
        ctx.out.user_message(&running, &msg.id, msg.input);
        ctx.out.unread(&msg.id);
        return;
    }
    start_turn(ctx, st, msg.id, msg.input);
    super::events::close(ctx, st, TurnOutcome::Failed, Some(text), None);
}

fn start_turn(ctx: &SessionCtx, st: &mut State, turn: String, input: Vec<InputPart>) {
    st.failed = None;
    st.finish = None;
    st.retry_said = None;
    st.asked_to_compact = false;
    st.began = Some(Instant::now());
    st.turns.start(&ctx.out, turn, input, &st.settings);
}

async fn on_send(ctx: &SessionCtx, st: &mut State, msg: Message) {
    let Message { id, input, note } = msg;
    let first = !st.turns.is_open();
    match st.turns.open().cloned() {
        None => start_turn(ctx, st, id.clone(), input.clone()),
        Some(running) => ctx.out.user_message(&running, &id, input.clone()),
    }
    let Err(e) = deliver(st, &id, &input, note).await else {
        return;
    };
    if first && !st.running {
        super::events::close(ctx, st, TurnOutcome::Failed, Some(e.to_string()), None);
    } else {
        ctx.out.unread(&id);
        let text = format!("{NAME} didn't take a message: {e}");
        ctx.out.notice(NoticeLevel::Warning, text);
    }
}

async fn deliver(
    st: &mut State,
    id: &str,
    input: &[InputPart],
    note: Option<String>,
) -> Result<(), Refused> {
    ensure_tools(st).await?;
    let server = st.link.server.clone();
    let typed = corra_core::find::typed(input);
    let typed = typed.trim();
    let word = typed.strip_prefix('/').map(|t| {
        let (name, rest) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
        (name.to_string(), rest.trim().to_string())
    });
    if word.as_ref().is_some_and(|(name, _)| name == "compact") {
        st.asked_to_compact = true;
        let said = server.post(&st.path("/compact"), json!({})).await?;
        sent(st, &said, id);
        return Ok(());
    }
    if let Some(note) = note {
        let body = json!({ "text": note, "resume": false });
        server.post(&st.path("/synthetic"), body).await?;
    }
    if !st.running
        && let (Some(at), Some(now)) = (st.compact_next, st.context)
        && now >= at
    {
        server.post(&st.path("/compact"), json!({})).await?;
        st.compacts_from = st.context.take();
    }
    let (text, files) = said(input);
    if let Some((name, rest)) = &word
        && st.lists.commands.contains(name)
    {
        let body = json!({ "name": name, "text": rest, "files": files, "delivery": "queue" });
        server.post(&st.path("/command"), body).await?;
        if !st.running {
            st.quiet_until = Some(Instant::now() + COMMAND_STARTS_IN);
        }
        return Ok(());
    }
    let mut body = json!({ "text": text, "files": files, "delivery": "steer" });
    if let Some((name, _)) = &word
        && st.lists.skills.contains(name)
    {
        body["skills"] = json!([{ "id": name }]);
    }
    let said = server.post(&st.path("/prompt"), body).await?;
    sent(st, &said, id);
    Ok(())
}

fn sent(st: &mut State, said: &Value, id: &str) {
    if let Some(inbox) = said["data"]["id"].as_str() {
        st.sent.insert(inbox.to_string(), id.to_string());
    }
}

fn said(input: &[InputPart]) -> (String, Vec<Value>) {
    let shelf = crate::images::Shelf::here();
    let blocks = crate::agents::session::content(None, input, &shelf, |i, shelf| {
        let data = crate::agents::session::image_data(i, shelf)?;
        let uri = format!("data:{};base64,{data}", i.media_type);
        Ok(json!({ "uri": uri, "name": i.name }))
    });
    let (files, texts): (Vec<Value>, Vec<Value>) =
        blocks.into_iter().partition(|b| b["uri"].is_string());
    let texts: Vec<&str> = texts.iter().filter_map(|t| t["text"].as_str()).collect();
    (texts.join("\n\n"), files)
}

async fn give_back(ctx: &SessionCtx, st: &mut State) {
    for (inbox, msg) in std::mem::take(&mut st.sent) {
        let path = st.path(&format!("/inbox/{}", part(&inbox)));
        quietly(st.link.server.delete(&path, &[]).await);
        if st.turns.open() != Some(&msg) {
            ctx.out.unread(&msg);
        }
    }
}

async fn on_interrupt(ctx: &SessionCtx, st: &mut State) {
    super::sign_in::drop_it(ctx, st).await;
    give_back(ctx, st).await;
    super::asks::cancel_all(ctx, st).await;
    let running = st.kids.iter().filter(|(_, k)| k.running);
    let running: Vec<String> = running.map(|(id, _)| id.clone()).collect();
    for kid in running {
        if let Some(k) = st.kids.get_mut(&kid) {
            k.stopped = true;
        }
        cancel_job(st, &kid).await;
    }
    let said = st.link.server.post(&st.path("/interrupt"), json!({})).await;
    let stopping = matches!(&said, Ok(v) if v["interrupted"] == true);
    if !stopping && st.turns.is_open() {
        super::events::finish(ctx, st, TurnOutcome::Interrupted, None).await;
    }
}

pub(super) fn failure(error: &Value) -> String {
    let said = error["message"].as_str().unwrap_or("no reason given");
    match error["type"].as_str().unwrap_or_default() {
        "provider.auth" => format!("{REFUSED} ({said})"),
        "provider.no-route" => format!("{SIGN_IN} ({said})"),
        _ => said.to_string(),
    }
}

pub(super) fn resets_at(error: &Value) -> Option<i64> {
    let limited = error["status"] == 429
        || error["type"]
            .as_str()
            .is_some_and(|t| t.contains("limit") || t.contains("quota"));
    if !limited {
        return None;
    }
    let waits = error["retryAfterMs"].as_i64().filter(|w| *w > 0);
    waits.map(|w| now_ms() + w).or_else(|| {
        let body: Value = serde_json::from_str(error["response"]["body"].as_str()?).ok()?;
        [&body["metadata"]["resetsAt"], &body["error"]["resetsAt"]]
            .into_iter()
            .find_map(|at| parse_rfc3339_ms(at.as_str()?))
    })
}
