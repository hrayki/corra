pub mod acp;
pub mod antigravity;
pub mod came_with;
mod child;
pub mod claude;
pub mod codex;
pub mod mcp;
pub mod opencode;
mod record;
#[cfg(test)]
mod replay;
pub mod session;
pub mod title;
pub mod updates;

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_core::notes::NOTE;
use corra_proto::images::{HeldImages, ImageLimits, ImageRef};
use corra_proto::*;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::pull::Pulls;
use corra_proto::files::SessionFile;
use corra_proto::reply::{AgentSessions, Brought, FoundSession, Missed};
use corra_proto::runner::{AgentEnv, AgentLaunch, MAX_MESSAGE};
use updates::{Found, Places, Release};

pub type Env = Vec<(String, String)>;

const COPYING_SHOWS_AFTER: Duration = Duration::from_secs(2);
const COPYING_TOLD_EVERY: Duration = Duration::from_millis(500);

pub struct Wanted {
    pub session: FoundSession,
    pub dir: PathBuf,
    pub stays: bool,
    pub launch: AgentLaunch,
    pub tokens: Option<crate::agent_token::Client>,
}

#[derive(Debug)]
pub struct Loaded {
    pub title: String,
    pub history: Vec<(i64, Event)>,
    pub base: PathBuf,
    pub files: Vec<PathBuf>,
}

#[derive(Debug, serde::Serialize)]
pub struct Titled {
    pub title: String,
    pub models: Vec<ModelUsage>,
}

#[derive(Debug)]
pub struct SignedOut(pub String);

impl std::fmt::Display for SignedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SignedOut {}

#[derive(Debug)]
pub struct SessionLost(pub String);

impl std::fmt::Display for SessionLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SessionLost {}

const LISTING_FOR: std::time::Duration = std::time::Duration::from_secs(60);

pub async fn found_sessions(
    agents: Vec<AgentEnv>,
    tokens: Option<crate::agent_token::Client>,
) -> AgentSessions {
    let lists = futures_util::future::join_all(
        agents
            .into_iter()
            .filter(|a| harness(a.agent).installed().is_some())
            .map(|a| {
                let tokens = tokens.clone();
                async move {
                    let listed = tokio::time::timeout(
                        LISTING_FOR,
                        harness(a.agent).sessions(a.launch, tokens.clone()),
                    )
                    .await
                    .unwrap_or_else(|_| {
                        Err(anyhow::anyhow!(
                            "{} took too long to list its sessions",
                            a.agent.name()
                        ))
                    });
                    (a.agent, listed)
                }
            }),
    )
    .await;
    let mut out = AgentSessions::default();
    for (agent, listed) in lists {
        match listed {
            Ok(list) => out.sessions.extend(list),
            Err(e) => out.missed.push(Missed {
                agent,
                sign_in: e.downcast_ref::<SignedOut>().is_some() && harness(agent).signs_in_here(),
                error: format!("{e:#}"),
            }),
        }
    }
    out.sessions.retain(|s| !title::is_folder(&s.cwd));
    name_repos(&mut out.sessions).await;
    out.sessions
        .sort_by_key(|s| std::cmp::Reverse(s.updated_at));
    out
}

async fn name_repos(sessions: &mut [FoundSession]) {
    let folders: BTreeSet<String> = sessions.iter().map(|s| s.cwd.clone()).collect();
    let repos: HashMap<String, String> = futures_util::stream::iter(folders)
        .map(|cwd| async move {
            let repo = crate::git::github_repo(Path::new(&cwd)).await?;
            Some((cwd, repo))
        })
        .buffer_unordered(8)
        .filter_map(|r| async { r })
        .collect()
        .await;
    for s in sessions {
        if let Some(repo) = repos.get(&s.cwd) {
            s.repo = Some(repo.clone());
        }
    }
}

const HISTORY_ROOM: usize = MAX_MESSAGE / 3;
const OUTPUT_KEPT: usize = 2_000;

fn replied(history: &[(i64, Event)]) -> bool {
    history.iter().any(|(_, e)| {
        matches!(e, Event::ItemCompleted { item, .. }
            if matches!(item.body, ItemBody::AgentMessage { .. } | ItemBody::ToolCall { .. }))
    })
}

fn weight(e: &(i64, Event)) -> usize {
    serde_json::to_vec(e).map_or(0, |v| v.len() + 1)
}

fn fit(mut history: Vec<(i64, Event)>, room: usize) -> Vec<(i64, Event)> {
    if history.iter().map(weight).sum::<usize>() <= room {
        return history;
    }
    for (_, e) in &mut history {
        if let Event::ItemCompleted { item, .. } = e
            && let ItemBody::ToolCall {
                output: Some(out), ..
            } = &mut item.body
            && let Some((cut, _)) = out.text.char_indices().nth(OUTPUT_KEPT)
        {
            out.text.truncate(cut);
            out.text.push('…');
        }
    }
    let mut left = room;
    let mut from = history.len();
    for (i, e) in history.iter().enumerate().rev() {
        let Some(rest) = left.checked_sub(weight(e)) else {
            break;
        };
        left = rest;
        if matches!(e.1, Event::TurnStarted { .. }) {
            from = i;
        }
    }
    history.split_off(from)
}

pub async fn bring(
    session: FoundSession,
    elsewhere: bool,
    launch: AgentLaunch,
    tokens: Option<crate::agent_token::Client>,
    keep: impl AsyncFnOnce(&Path, Vec<PathBuf>) -> Result<Vec<SessionFile>>,
) -> Result<Brought> {
    let h = harness(session.agent);
    if !valid_session_id(&session.id) {
        bail!("that isn't a valid session id");
    }
    let cwd = if !session.cwd.is_empty() && Path::new(&session.cwd).is_dir() {
        session.cwd.clone()
    } else {
        "~".to_string()
    };
    let dir = crate::paths::expand(&cwd);
    let loaded = h
        .bring_in(Wanted {
            session: session.clone(),
            dir: dir.clone(),
            stays: !elsewhere,
            launch,
            tokens,
        })
        .await?;
    if loaded.history.is_empty() && !session.title.is_empty() {
        bail!("\"{}\" couldn't be read", session.title);
    }
    let files = if replied(&loaded.history) {
        let files = h
            .export_session(dir, session.id.clone(), loaded.files)
            .await?;
        if files.is_empty() {
            bail!("its session files are gone");
        }
        keep(&loaded.base, files).await?
    } else {
        vec![]
    };
    Ok(Brought {
        cwd,
        title: loaded.title,
        updated_at: session.updated_at,
        history: fit(loaded.history, HISTORY_ROOM),
        files,
    })
}

pub type Say = Box<dyn FnOnce(String) + Send>;

pub trait Harness: Sync {
    fn kind(&self) -> AgentKind;

    fn program(&self) -> &'static str;

    fn own(&self, places: &Places) -> PathBuf;

    fn installed(&self) -> Option<PathBuf> {
        if let Some(pinned) = std::env::var_os(self.pin()) {
            return Some(PathBuf::from(pinned));
        }
        let own = self.own(&Places::here(false));
        if own.is_file() {
            return Some(own);
        }
        came_with::on_path(self.program())
    }

    fn ensure_installed(&'static self, say: Say) -> BoxFuture<'static, Result<()>>;

    fn session_base(&self, cwd: &Path) -> PathBuf;

    fn session_files(&self, cwd: &Path, session: &str) -> Vec<PathBuf>;

    fn history(&self, cwd: &Path, session: &str) -> Vec<PathBuf> {
        self.session_files(cwd, session)
    }

    fn export_dir(&self, _session: &str) -> Option<PathBuf> {
        None
    }

    fn export_session(
        &'static self,
        _cwd: PathBuf,
        _session: String,
        files: Vec<PathBuf>,
    ) -> BoxFuture<'static, Result<Vec<PathBuf>>> {
        Box::pin(async { Ok(files) })
    }

    fn run(&'static self, ctx: SessionCtx) -> BoxFuture<'static, ()>;

    fn drop_written_login(&self, _given: &Env) {}

    fn refuses_rewind(&self, _session: &str) -> Option<String> {
        None
    }

    fn sessions(
        &'static self,
        launch: AgentLaunch,
        tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Vec<FoundSession>>>;

    fn bring_in(&'static self, wanted: Wanted) -> BoxFuture<'static, Result<Loaded>>;

    fn signs_in_here(&self) -> bool {
        false
    }

    fn sign_in(
        &'static self,
        _launch: AgentLaunch,
    ) -> BoxFuture<'static, Result<Option<(acp::login::Login, acp::login::Asks)>>> {
        Box::pin(async { Ok(None) })
    }

    fn title(
        &'static self,
        prompt: String,
        launch: AgentLaunch,
        tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Titled>>;

    fn choices(
        &'static self,
        launch: AgentLaunch,
        tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Listed>>;

    fn forget(&self, cwd: &Path, session: &str) {
        for f in self.session_files(cwd, session) {
            if let Err(e) = std::fs::remove_file(&f) {
                tracing::warn!("couldn't remove {}: {e}", f.display());
            }
        }
    }

    fn pin(&self) -> &'static str;

    fn pinned(&self) -> bool {
        std::env::var_os(self.pin()).is_some()
    }

    fn ours(&self, places: &Places, bin: &Path) -> bool {
        bin == self.own(places)
    }

    fn owns(&self, places: &Places, found: &Found) -> bool {
        if found.pinned(self.kind()) {
            return false;
        }
        match found.bin(self.kind()) {
            Some(bin) => !places.managed || self.ours(places, bin),
            None => false,
        }
    }

    fn latest<'a>(
        &'a self,
        client: &'a reqwest::Client,
        places: &'a Places,
    ) -> BoxFuture<'a, Result<Release>>;

    fn update<'a>(
        &'a self,
        client: &'a reqwest::Client,
        places: &'a Places,
        release: &'a Release,
    ) -> BoxFuture<'a, Result<String>>;

    fn own_update(&self) -> &'static [&'static str] {
        &["update"]
    }

    fn install_dirs(&self, places: &Places) -> Vec<PathBuf>;

    fn skills_folder(&self) -> Option<PathBuf> {
        None
    }

    fn usage(&'static self) -> BoxFuture<'static, Result<AgentUsage>> {
        let name = self.kind().name();
        Box::pin(async move { bail!("{name} doesn't report its usage to Corra") })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Listed {
    pub model: Option<String>,
    pub models: Vec<Choice>,
    pub modes: Vec<Choice>,
}

pub async fn choices(
    agent: AgentKind,
    launch: AgentLaunch,
    tokens: Option<crate::agent_token::Client>,
) -> Result<AgentChoices> {
    let h = harness(agent);
    let bin = h
        .installed()
        .ok_or_else(|| anyhow!("{} isn't on this machine", agent.name()))?;
    let version =
        tokio::task::spawn_blocking(move || updates::installed_version(&bin, updates::RUN_WAIT))
            .await?
            .ok_or_else(|| anyhow!("{} didn't say which version it is", agent.name()))?;
    let listed = tokio::time::timeout(LISTING_FOR, h.choices(launch, tokens))
        .await
        .map_err(|_| anyhow!("{} took too long to list its models", agent.name()))??;
    Ok(AgentChoices {
        agent,
        version,
        model: listed.model,
        models: listed.models,
        modes: listed.modes,
    })
}

const HARNESSES: [&dyn Harness; 4] = [
    &antigravity::Antigravity,
    &claude::Claude,
    &codex::Codex,
    &opencode::Opencode,
];

pub fn found() -> Found {
    let mut bins = std::collections::HashMap::new();
    let mut pinned = std::collections::HashSet::new();
    for h in HARNESSES {
        if let Some(bin) = h.installed() {
            bins.insert(h.kind(), bin);
        }
        if h.pinned() {
            pinned.insert(h.kind());
        }
    }
    Found::new(bins, pinned)
}

pub fn skill_folders() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = vec![];
    for dir in HARNESSES.into_iter().filter_map(|h| h.skills_folder()) {
        if !out.contains(&dir) {
            out.push(dir);
        }
    }
    out
}

pub fn session_vars(
    hub_url: &str,
    git_proxy: Option<&str>,
    thread: Option<ThreadId>,
    project: Option<ProjectId>,
    github_sign_in: bool,
) -> Vec<(String, String)> {
    let mut env = crate::mise::session_env(project);
    env.extend(crate::git::session_env_pairs(
        hub_url,
        git_proxy,
        thread,
        github_sign_in,
    ));
    if github_sign_in {
        let path = env
            .iter()
            .rfind(|(k, _)| k == "PATH")
            .map(|(_, v)| std::ffi::OsString::from(v))
            .or_else(|| std::env::var_os("PATH"));
        if let Some(path) = crate::gh::with_wrapper(path) {
            env.retain(|(k, _)| k != "PATH");
            env.push(("PATH".into(), path.to_string_lossy().into_owned()));
        }
    }
    env
}

pub fn session_env(cmd: &mut tokio::process::Command, ctx: &SessionCtx) {
    session_env_with_thread(cmd, ctx, Some(ctx.spec.thread));
}

pub fn session_env_with_thread(
    cmd: &mut tokio::process::Command,
    ctx: &SessionCtx,
    thread: Option<corra_proto::ThreadId>,
) {
    for (k, v) in session_vars(
        &ctx.hub_url,
        ctx.git_proxy.as_deref(),
        thread,
        ctx.spec.project,
        ctx.spec.github_sign_in,
    ) {
        cmd.env(k, v);
    }
    let Some(s) = &ctx.spec.shared else { return };
    for (vars, value) in [
        (["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"], &s.git_name),
        (["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"], &s.git_email),
    ] {
        if !value.is_empty() {
            for v in vars {
                cmd.env(v, value);
            }
        }
    }
}

pub fn harness(kind: AgentKind) -> &'static dyn Harness {
    HARNESSES
        .into_iter()
        .find(|h| h.kind() == kind)
        .expect("every agent has a harness")
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionCmd {
    Send {
        id: String,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    Interrupt,
    StopTask {
        tool: String,
    },
    Respond {
        request: String,
        response: RequestResponse,
    },
    Settings(AgentSettings),
    SignIn {
        request: String,
        code: String,
    },
    Stop,
}

#[derive(Debug)]
pub enum AgentOut {
    RetryPersist,
    Event(Event),
    Delta {
        turn: String,
        item: String,
        parent: Option<String>,
        delta: Delta,
    },
    Status(ThreadStatus),
    Usage(AgentUsage),
    Title(String),
    Exited {
        error: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub id: String,
    pub input: Vec<InputPart>,
    pub note: Option<String>,
}

pub struct HubCall {
    pub thread: ThreadId,
    pub turn: String,
    pub action: String,
    pub input: serde_json::Value,
    pub reply: tokio::sync::oneshot::Sender<Result<serde_json::Value, String>>,
}

pub struct SessionCtx {
    pub baseline: crate::git::Baseline,
    pub pulls: Arc<Pulls>,
    pub hub_url: String,
    pub git_token: String,
    pub git_proxy: Option<String>,
    pub managed: bool,
    pub hub: mpsc::UnboundedSender<HubCall>,
    pub sync: Option<crate::sync::SyncRef>,
    pub spec: StartSpec,
    pub cwd: std::path::PathBuf,
    pub extra_dirs: Vec<std::path::PathBuf>,
    pub out: session::Out,
    pub cmds: mpsc::UnboundedReceiver<SessionCmd>,
    pub initial: Option<Message>,
    pub tokens: Option<crate::agent_token::Client>,
}

pub fn runtime_context(ctx: &SessionCtx) -> String {
    let mut folders = format!(" The project folder is {}.", ctx.cwd.display());
    if !ctx.extra_dirs.is_empty() {
        let dirs: Vec<String> = ctx
            .extra_dirs
            .iter()
            .map(|d| d.display().to_string())
            .collect();
        folders.push_str(&format!(" You can also use {}.", dirs.join(", ")));
    }
    context_with(ctx, &folders)
}

pub fn context_for_many_threads(ctx: &SessionCtx) -> String {
    context_with(ctx, "")
}

fn context_with(ctx: &SessionCtx, folders: &str) -> String {
    let mut out = format!("You are working in a Corra thread on this machine.{folders}");
    if let Some(given) = ctx.spec.context.as_deref().filter(|c| !c.trim().is_empty()) {
        out.push_str("\n\n");
        out.push_str(given.trim_end());
    }
    let shared = ctx.spec.shared.as_ref().map_or("", |s| s.rules.trim());
    for rules in [shared, ctx.spec.rules.trim()] {
        if !rules.is_empty() {
            out.push_str("\n\n");
            out.push_str(rules);
        }
    }
    out
}

fn named(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

pub async fn prepare_input(
    input: Vec<InputPart>,
    out: &session::Out,
    shelf: &crate::images::Shelf,
    agent: AgentKind,
) -> Vec<InputPart> {
    prepare_input_with(input, out, shelf, agent, true).await
}

async fn prepare_initial_input(
    input: Vec<InputPart>,
    out: &session::Out,
    shelf: &crate::images::Shelf,
    agent: AgentKind,
) -> Vec<InputPart> {
    prepare_input_with(input, out, shelf, agent, false).await
}

async fn prepare_input_with(
    input: Vec<InputPart>,
    out: &session::Out,
    shelf: &crate::images::Shelf,
    agent: AgentKind,
    mark_running: bool,
) -> Vec<InputPart> {
    let images = (0..input.len()).filter(|&i| crate::images::is_image(&input[i]));
    let mut waiting: VecDeque<usize> = images.collect();
    if waiting.is_empty() {
        return input;
    }
    if mark_running {
        out.status(ThreadStatus::Running);
    }
    let harness = HarnessInfo::of(agent);
    let limits = harness.images.of(out.model().as_deref()).clone();
    let mut held = out.held();
    let mut no_room = vec![];
    let mut parts = input;
    let full = crate::images::share(&limits, &HeldImages::default(), 1);
    while !waiting.is_empty() {
        let share = crate::images::share(&limits, &held, waiting.len());
        let all_fit =
            share == full && held.all.count as usize + waiting.len() <= limits.per_request as usize;
        let now = if all_fit { waiting.len() } else { 1 };
        let some: Vec<usize> = waiting.drain(..now).collect();
        let taken = some
            .iter()
            .map(|&i| take_image(&parts[i], &limits, share, shelf));
        let taken = crate::git::side_by_side(taken, some.len()).await;
        for (i, taken) in some.into_iter().zip(taken) {
            let InputPart::File { name, path, .. } = &parts[i] else {
                continue;
            };
            match taken {
                Some(Ok(image)) => {
                    held.add(&image, &limits);
                    parts[i] = InputPart::StoredImage(image);
                }
                Some(Err(e)) => {
                    tracing::warn!("couldn't make {path} into an image for the agent: {e:#}");
                    out.notice(
                        NoticeLevel::Warning,
                        format!("{name} went to the agent as a file, not an image: Corra couldn't read it as one ({e})."),
                    );
                }
                None => no_room.push(name.clone()),
            }
        }
    }
    if !no_room.is_empty() {
        out.notice(
            NoticeLevel::Warning,
            format!(
                "{} went to the agent as files, not images: the conversation has no room for more images. Compacting it makes room.",
                named(&no_room)
            ),
        );
    }
    parts
}

async fn take_image(
    part: &InputPart,
    limits: &ImageLimits,
    share: Option<crate::images::Share>,
    shelf: &crate::images::Shelf,
) -> Option<Result<ImageRef>> {
    let InputPart::File { name, path, .. } = part else {
        return None;
    };
    let file = crate::paths::expand(path);
    let want = crate::images::Wanted {
        path: &file,
        name,
        shown_path: path,
        limits,
        share: share?,
    };
    Some(crate::images::take_one(want, shelf).await)
}

fn prepare_sends(ctx: &mut SessionCtx) -> Arc<tokio::sync::Notify> {
    let stopped = Arc::new(tokio::sync::Notify::new());
    let stop = stopped.clone();
    let (tx, rx) = mpsc::unbounded_channel();
    let mut upstream = std::mem::replace(&mut ctx.cmds, rx);
    let out = ctx.out.clone();
    let agent = ctx.spec.agent;
    let shelf = crate::images::Shelf::here();
    let (pulls, thread) = (ctx.pulls.clone(), ctx.spec.thread);
    tokio::spawn(async move {
        loop {
            let cmd = tokio::select! {
                biased;
                _ = tx.closed() => break,
                cmd = upstream.recv() => match cmd {
                    Some(cmd) => cmd,
                    None => break,
                },
            };
            let cmd = match cmd {
                SessionCmd::Send {
                    id,
                    input,
                    settings,
                    ..
                } => {
                    out.uses_model(settings.as_ref().and_then(|s| s.model.as_ref()));
                    let begun = async {
                        if !pulls.starts_turn(thread) {
                            return None;
                        }
                        out.status(ThreadStatus::Running);
                        begin_turn(&pulls, thread, &input, &out).await
                    };
                    let (note, input) =
                        tokio::join!(begun, prepare_input(input.clone(), &out, &shelf, agent));
                    SessionCmd::Send {
                        id,
                        input,
                        settings,
                        note,
                    }
                }
                SessionCmd::Settings(s) => {
                    out.uses_model(s.model.as_ref());
                    SessionCmd::Settings(s)
                }
                SessionCmd::Interrupt | SessionCmd::Stop => {
                    stop.notify_one();
                    cmd
                }
                other => other,
            };
            if tx.send(cmd).is_err() {
                break;
            }
        }
    });
    stopped
}

async fn begin_turn(
    pulls: &Arc<Pulls>,
    thread: ThreadId,
    input: &[InputPart],
    out: &session::Out,
) -> Option<String> {
    let (pulls, input) = (pulls.clone(), input.to_vec());
    let told = tokio::spawn(async move { pulls.begin(thread, &input).await })
        .await
        .expect("bringing the repos up to date doesn't panic")?;
    if let Some(news) = told.news {
        out.notice(NoticeLevel::Info, news);
    }
    Some(format!("{NOTE}{}", told.text))
}

pub struct Ready {
    pub saying: Option<String>,
    pub done: BoxFuture<'static, Option<String>>,
}

fn read_ahead(ctx: &SessionCtx) {
    let (h, cwd) = (harness(ctx.spec.agent), ctx.cwd.clone());
    let fork = ctx.spec.fork_of.as_ref().map(|f| f.session.clone());
    let sessions: Vec<String> = ctx
        .spec
        .resume_session
        .clone()
        .into_iter()
        .chain(fork)
        .collect();
    crate::warm::files(move || {
        let program = h.installed().and_then(|b| b.canonicalize().ok());
        let history = sessions.iter().flat_map(|s| h.history(&cwd, s));
        program.into_iter().chain(history).collect()
    });
}

pub fn spawn(mut ctx: SessionCtx, ready: Option<Ready>) {
    if ctx.managed {
        read_ahead(&ctx);
    }
    tokio::spawn(async move {
        ctx.out.uses_model(ctx.spec.settings.model.as_ref());
        let stopped = prepare_sends(&mut ctx);
        let first = ctx.initial.take();
        let started = tokio::select! {
            biased;
            () = stopped.notified() => None,
            started = async {
                tokio::join!(
                    up_to_date(&ctx, first.as_ref()),
                    ready_to_run(&ctx, ready, first.as_ref()),
                )
            } => Some(started),
        };
        let Some((note, (input, installed))) = started else {
            ctx.out.starting("");
            ctx.out.exited(None);
            return;
        };
        if let Err(e) = installed {
            let name = ctx.spec.agent.name();
            ctx.out
                .notice(NoticeLevel::Error, format!("{name} stopped: {e:#}"));
            ctx.out.exited(Some(format!("{e:#}")));
            return;
        }
        ctx.initial = first.map(|m| {
            let notes: Vec<String> = note.into_iter().chain(m.note).collect();
            Message {
                input,
                note: (!notes.is_empty()).then(|| notes.join("\n\n")),
                ..m
            }
        });
        harness(ctx.spec.agent).run(ctx).await;
    });
}

async fn up_to_date(ctx: &SessionCtx, first: Option<&Message>) -> Option<String> {
    let (cwd, hub, token) = (ctx.cwd.clone(), ctx.hub_url.clone(), ctx.git_token.clone());
    let (proxy, repos) = (ctx.git_proxy.clone(), ctx.spec.repos.clone());
    let problems = tokio::spawn(async move {
        crate::git::ensure_repos_with_proxy(&cwd, &hub, &token, proxy.as_deref(), &repos).await
    })
    .await
    .expect("filling the project folder doesn't panic");
    for p in problems {
        ctx.out.notice(NoticeLevel::Warning, p);
    }
    let note = match first {
        Some(m) => begin_turn(&ctx.pulls, ctx.spec.thread, &m.input, &ctx.out).await,
        None => None,
    };
    let mut baseline = ctx.baseline.lock().await;
    baseline.extend(crate::git::snapshots(&ctx.cwd).await);
    note
}

async fn ready_to_run(
    ctx: &SessionCtx,
    ready: Option<Ready>,
    first: Option<&Message>,
) -> (Vec<InputPart>, Result<()>) {
    let input = async {
        let input = first.map(|m| m.input.clone()).unwrap_or_default();
        let shelf = crate::images::Shelf::here();
        prepare_initial_input(input, &ctx.out, &shelf, ctx.spec.agent).await
    };
    let conversation = async {
        if let Some(sync) = ctx.sync.clone() {
            restore(ctx, &sync).await;
        }
    };
    let (installed, input, ()) = tokio::join!(program(ctx, ready), input, conversation);
    (input, installed)
}

async fn program(ctx: &SessionCtx, ready: Option<Ready>) -> Result<()> {
    if let Some(Ready { saying, done }) = ready {
        if let Some(text) = saying {
            ctx.out.notice(NoticeLevel::Info, text);
        }
        if let Some(text) = done.await {
            ctx.out.notice(NoticeLevel::Warning, text);
        }
    }
    tokio::spawn(harness(ctx.spec.agent).ensure_installed(ctx.out.saying())).await?
}

pub use crate::paths::on_path;

async fn restore(ctx: &SessionCtx, sync: &crate::sync::Syncer) {
    let thread = ctx.spec.thread;
    let h = harness(ctx.spec.agent);
    let base = h.session_base(&ctx.cwd);
    let dir = |s: &str| h.export_dir(s).into_iter().collect::<Vec<_>>();
    let mut sources = vec![];
    let own = ctx
        .spec
        .resume_session
        .as_deref()
        .map(dir)
        .unwrap_or_default();
    match &ctx.spec.fork_of {
        Some(f) => match f.thread {
            Some(parent) => {
                sources.push((thread, own));
                sources.push((parent, dir(&f.session)));
            }
            None => sources.push((thread, [own, dir(&f.session)].concat())),
        },
        None if ctx.spec.resume_session.is_some() => sources.push((thread, own)),
        None => {}
    }
    let show_at = std::sync::Mutex::new(Instant::now() + COPYING_SHOWS_AFTER);
    let told = |percent: u8| {
        let now = Instant::now();
        let mut next = show_at.lock().unwrap();
        if now < *next {
            return;
        }
        *next = now + COPYING_TOLD_EVERY;
        ctx.out.starting(format!(
            "Copying the conversation to the machine, {percent}%"
        ));
    };
    for (t, stale) in sources {
        match sync
            .restore_replacing(ctx.spec.agent, t, &base, &stale, &told)
            .await
        {
            Ok(n) if n > 0 => tracing::info!(%thread, "restored {n} session files from the hub"),
            Ok(_) => {}
            Err(e) => tracing::warn!(%thread, "couldn't restore session files: {e:#}"),
        }
    }
    ctx.out.starting("");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_file(dir: &std::path::Path, name: &str, w: u32, h: u32) -> InputPart {
        let path = dir.join(name);
        image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 200) as u8, (y % 200) as u8, 90])
        }))
        .save_with_format(&path, image::ImageFormat::Png)
        .unwrap();
        InputPart::File {
            name: name.into(),
            path: path.to_string_lossy().to_string(),
            size: std::fs::metadata(&path).unwrap().len(),
            media_type: Some("image/png".into()),
            hub_copy: None,
        }
    }

    fn notices(rx: &mut mpsc::UnboundedReceiver<AgentOut>) -> usize {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|o| matches!(o, AgentOut::Event(Event::Notice { .. })))
            .count()
    }

    #[tokio::test]
    async fn an_uploaded_image_reaches_the_agent_by_reference_and_stays_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = crate::images::Shelf::at(dir.path().join("shelf"));
        let shot = image_file(dir.path(), "shot.png", 640, 480);
        let notes = InputPart::File {
            name: "notes.txt".into(),
            path: dir.path().join("notes.txt").to_string_lossy().to_string(),
            size: 3,
            media_type: None,
            hub_copy: None,
        };
        let broken_path = dir.path().join("broken.png");
        std::fs::write(&broken_path, b"not a picture").unwrap();
        let broken = InputPart::File {
            name: "broken.png".into(),
            path: broken_path.to_string_lossy().to_string(),
            size: 13,
            media_type: Some("image/png".into()),
            hub_copy: None,
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let out = session::Out::new(tx);
        let text = InputPart::Text {
            text: "what's wrong here?".into(),
        };
        let got = prepare_input(
            vec![shot, notes.clone(), broken.clone(), text.clone()],
            &out,
            &shelf,
            AgentKind::Claude,
        )
        .await;
        let [
            InputPart::StoredImage(image),
            kept_notes,
            kept_broken,
            kept_text,
        ] = &got[..]
        else {
            panic!("{got:?}");
        };
        assert!(
            matches!(rx.try_recv(), Ok(AgentOut::Status(ThreadStatus::Running))),
            "the thread shows it's working while its images are fitted"
        );
        assert_eq!(image.name.as_deref(), Some("shot.png"));
        assert_eq!((image.width, image.height), (Some(640), Some(480)));
        assert!(shelf.has(&image.sha256));
        assert!(dir.path().join("shot.png").exists(), "the original went");
        assert_eq!(
            (kept_notes, kept_broken, kept_text),
            (&notes, &broken, &text)
        );
        assert_eq!(notices(&mut rx), 1, "only the broken picture is told");

        let blocks = session::content(None, &got, &shelf, |i, _| {
            Ok(serde_json::json!({ "image": i.media_type }))
        });
        assert!(blocks.iter().any(|b| b["image"] == "image/png"));
        let gone = InputPart::StoredImage(corra_proto::images::ImageRef {
            sha256: "0".repeat(64),
            ..image.clone()
        });
        let missing = session::content(None, &[gone], &shelf, |i, shelf| {
            Ok(serde_json::json!(session::image_data(i, shelf)?))
        });
        assert!(missing[0]["text"].is_string(), "{missing:?}");
    }

    #[tokio::test]
    async fn images_past_what_the_agent_takes_go_as_files_with_a_notice() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = crate::images::Shelf::at(dir.path().join("shelf"));
        let full = corra_proto::images::HeldImages {
            all: corra_proto::images::ImageTally {
                count: 600,
                bytes: 0,
                tokens: 0,
            },
            newest: corra_proto::images::ImageTally::default(),
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let out = session::Out::holding(tx, HarnessInfo::of(AgentKind::Claude).images.limits, full);
        let shot = image_file(dir.path(), "late.png", 64, 64);
        let got = prepare_input(vec![shot.clone()], &out, &shelf, AgentKind::Claude).await;
        assert_eq!(got, [shot]);
        assert_eq!(notices(&mut rx), 1);
    }

    #[tokio::test]
    async fn images_keep_their_order_and_the_last_gets_the_room_small_ones_leave() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = crate::images::Shelf::at(dir.path().join("shelf"));
        let limits = HarnessInfo::of(AgentKind::Claude).images.limits;
        let widths = async |room: u64| {
            let mut held = HeldImages::default();
            held.all.tokens = limits.window / 2 - room;
            let (tx, _) = mpsc::unbounded_channel();
            let out = session::Out::holding(tx, limits.clone(), held);
            let input = vec![
                image_file(dir.path(), "a.png", 64, 64),
                InputPart::Text { text: "and".into() },
                image_file(dir.path(), "b.png", 80, 80),
                image_file(dir.path(), "c.png", 1400, 1400),
            ];
            let got = prepare_input(input, &out, &shelf, AgentKind::Claude).await;
            let width = |part| {
                if let InputPart::StoredImage(i) = part {
                    i.width.unwrap()
                } else {
                    0
                }
            };
            got.into_iter().map(width).collect::<Vec<_>>()
        };
        assert_eq!(widths(limits.window / 2).await, [64, 0, 80, 1400]);
        assert_eq!(widths(6000).await, [64, 0, 80, 1400]);
    }

    pub(super) fn session(cmds: mpsc::UnboundedReceiver<SessionCmd>) -> SessionCtx {
        let (out_tx, _) = mpsc::unbounded_channel();
        let (hub_tx, _) = mpsc::unbounded_channel();
        SessionCtx {
            baseline: Default::default(),
            pulls: Default::default(),
            tokens: None,
            hub_url: String::new(),
            git_token: String::new(),
            git_proxy: None,
            managed: false,
            hub: hub_tx,
            sync: None,
            spec: StartSpec {
                thread: new_id(),
                agent: AgentKind::Claude,
                cwd: "/tmp".into(),
                extra_dirs: vec![],
                resume_session: None,
                settings: AgentSettings::default(),
                next_seq: 1,
                tools: vec![],
                repos: vec![],
                agent_env: vec![],
                account: None,
                resume_at: None,
                fork_of: None,
                context: None,
                shared: None,
                rules: String::new(),
                github_sign_in: false,
                images: Default::default(),
                agent_version: None,
                handoff: None,
                project: None,
            },
            cwd: PathBuf::from("/tmp"),
            extra_dirs: vec![],
            out: session::Out::new(out_tx),
            cmds,
            initial: None,
        }
    }

    #[tokio::test]
    async fn an_image_sent_after_a_model_change_is_sized_for_the_new_model() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        let mut ctx = session(rx);
        prepare_sends(&mut ctx);
        let mut longest = vec![];
        for model in ["claude-opus-5-6", "claude-haiku-4-5"] {
            tx.send(SessionCmd::Settings(AgentSettings {
                model: Some(model.into()),
                ..Default::default()
            }))
            .unwrap();
            tx.send(SessionCmd::Send {
                id: corra_proto::message_id(None),
                input: vec![image_file(dir.path(), "wide.png", 2400, 600)],
                settings: None,
                note: None,
            })
            .unwrap();
            assert!(matches!(
                ctx.cmds.recv().await,
                Some(SessionCmd::Settings(_))
            ));
            let Some(SessionCmd::Send { input, .. }) = ctx.cmds.recv().await else {
                panic!("the message was lost");
            };
            let [InputPart::StoredImage(image)] = &input[..] else {
                panic!("{input:?}");
            };
            longest.push(image.width.unwrap());
        }
        assert!(longest[1] < longest[0], "{longest:?}");
    }

    #[tokio::test]
    async fn a_stop_while_the_conversation_is_copied_ends_the_start_at_once() {
        unsafe { std::env::set_var("CORRA_CLAUDE_BIN", "/bin/true") };
        let hub = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let folder = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        let (out, mut said) = mpsc::unbounded_channel();
        let mut ctx = session(rx);
        ctx.cwd = folder.path().to_path_buf();
        ctx.out = session::Out::new(out);
        ctx.spec.resume_session = Some("11111111-1111-4111-8111-111111111111".into());
        ctx.sync = Some(crate::sync::Syncer::new(
            &format!("http://{}", hub.local_addr().unwrap()),
            "token",
            corra_host::Transfers::for_host(corra_host::Host::read()),
        ));
        ctx.initial = Some(Message {
            id: "m1".into(),
            input: vec![],
            note: None,
        });
        spawn(ctx, None);
        let (_asks_for_the_files, _) = hub.accept().await.unwrap();
        tx.send(SessionCmd::Interrupt).unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let said = said.recv().await.expect("the session said how it ended");
                if let AgentOut::Exited { error } = said {
                    return error;
                }
                assert!(
                    matches!(&said, AgentOut::Event(e) if e.is_transient()),
                    "the stopped message was handled: {said:?}"
                );
            }
        })
        .await
        .expect("the stop waited for the copy");
        assert_eq!(ended, None);
    }

    #[tokio::test]
    async fn prepare_sends_closes_upstream_when_the_session_drops_its_receiver() {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut ctx = session(rx);
        prepare_sends(&mut ctx);
        drop(ctx.cmds);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), tx.closed())
                .await
                .is_ok(),
            "upstream command channel stayed open after the session exited"
        );
    }

    #[test]
    fn a_history_too_big_to_send_loses_long_outputs_first_and_then_its_oldest_turns() {
        let turn = |n: usize, said: usize, printed: usize| {
            let item = |body| Event::ItemCompleted {
                turn: n.to_string(),
                item: Item {
                    id: format!("{n}"),
                    parent: None,
                    body,
                },
            };
            [
                Event::TurnStarted {
                    turn: n.to_string(),
                    input: vec![],
                    settings: Default::default(),
                    cause: None,
                },
                item(ItemBody::AgentMessage {
                    text: "é".repeat(said),
                }),
                item(ItemBody::ToolCall {
                    name: "Bash".into(),
                    input: Default::default(),
                    output: Some(ToolOutput {
                        text: "é".repeat(printed),
                        is_error: false,
                        images: vec![],
                        deferred: None,
                    }),
                    status: ToolStatus::Completed,
                    subagent: None,
                }),
            ]
            .map(|e| (0, e))
        };
        let turns = |h: &[(i64, Event)]| {
            h.iter()
                .filter(|(_, e)| matches!(e, Event::TurnStarted { .. }))
                .count()
        };
        let printed: Vec<_> = (0..4).flat_map(|n| turn(n, 10, 50_000)).collect();
        let sent = fit(printed, 40_000);
        assert_eq!((turns(&sent), sent.len()), (4, 12));
        let said: Vec<_> = (0..4).flat_map(|n| turn(n, 8_000, 10)).collect();
        let sent = fit(said, 40_000);
        assert_eq!((turns(&sent), sent.len()), (2, 6));
        assert!(matches!(&sent[0].1, Event::TurnStarted { turn, .. } if turn == "2"));
    }
}
