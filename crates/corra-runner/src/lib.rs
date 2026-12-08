pub mod agents;
pub mod calls;
pub mod files;
pub mod git;
pub mod git_proxy;
pub mod kit;
pub mod local;
#[cfg(target_os = "linux")]
pub mod reaper;
pub mod secrets;
#[cfg(unix)]
pub mod sprite;
pub mod sync;
pub mod term;
pub mod tls;
mod update;
pub mod worktree;
pub mod zipstream;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, anyhow};
use corra_proto::app::{AppCall, HubToApp};
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest, RunningThread};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

use crate::agents::{AgentOut, HubCall, SessionCmd, SessionCtx};
use crate::local::socket::{LocalCommand, send_app_msg};
use crate::local::store::{LocalStore, LocalThread};

pub struct Options {
    pub hub: String,
    pub token: String,
    pub sync: bool,
    pub update: bool,
    pub connected: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub local_socket: Option<PathBuf>,
    pub local_db: Option<PathBuf>,
}

#[derive(Clone)]
struct OutTx(mpsc::UnboundedSender<term::OutItem>);

impl OutTx {
    fn send(&self, msg: RunnerMsg) {
        let _ = self.0.send((msg, None));
    }

    fn send_item(&self, item: term::OutItem) {
        let _ = self.0.send(item);
    }
}

struct Session {
    cmds: mpsc::UnboundedSender<SessionCmd>,
    status: ThreadStatus,
    next_seq: i64,
    agent: AgentKind,
    cwd: PathBuf,
    session_id: Option<String>,
    baseline: std::sync::Arc<tokio::sync::Mutex<Vec<(String, String)>>>,
    spec: StartSpec,
    idle_since: Option<std::time::Instant>,
    background: (u32, u32),
    parking: bool,
    stopping: bool,
    held: Vec<(Vec<InputPart>, Option<AgentSettings>, Option<String>)>,
    restart: Option<StartSpec>,
}

fn settled(
    background: (u32, u32),
    idle_since: Option<std::time::Instant>,
    after: Duration,
) -> bool {
    background == (0, 0) && idle_since.is_some_and(|t| t.elapsed() >= after)
}

fn park_after() -> Duration {
    let minutes = std::env::var("CORRA_PARK_MINUTES")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(30);
    Duration::from_secs(minutes * 60)
}

fn spec_mark(tools: &[ToolDef], env: &[(String, String)]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(&(tools, env)).unwrap_or_default());
    h.finalize().into()
}

fn spec_changed(cur: &StartSpec, next: &StartSpec) -> bool {
    cur.agent != next.agent
        || files::expand(&cur.cwd) != files::expand(&next.cwd)
        || next.resume_at.is_some()
        || next.moved_from.is_some()
        || cur.context != next.context
        || spec_mark(&cur.tools, &cur.agent_env) != spec_mark(&next.tools, &next.agent_env)
}

#[derive(Default)]
struct Outbox {
    pending: BTreeMap<ThreadId, VecDeque<(i64, i64, Event)>>,
}

impl Outbox {
    fn push(&mut self, thread: ThreadId, seq: i64, ts: i64, event: Event) {
        self.pending
            .entry(thread)
            .or_default()
            .push_back((seq, ts, event));
    }
    fn ack(&mut self, thread: ThreadId, seq: i64) {
        if let Some(q) = self.pending.get_mut(&thread) {
            while q.front().is_some_and(|(s, _, _)| *s <= seq) {
                q.pop_front();
            }
            if q.is_empty() {
                self.pending.remove(&thread);
            }
        }
    }
}

struct Runner {
    sessions: HashMap<ThreadId, Session>,
    outbox: Outbox,
    ended_while_offline: HashMap<ThreadId, Option<String>>,
    stop_waiters: HashMap<ThreadId, Vec<oneshot::Sender<()>>>,
    agent_tx: mpsc::UnboundedSender<(ThreadId, AgentOut)>,
    hub_tx: mpsc::UnboundedSender<HubCall>,
    calls: calls::Calls,
    sync: Option<sync::SyncRef>,
    hub_url: String,
    token: String,
    git_token: Option<String>,
    git_proxy: Option<git_proxy::GitProxy>,
    agents: std::sync::Arc<std::sync::Mutex<Option<Vec<AgentAvailability>>>>,
    keep_agents: bool,
    managed: bool,
    agents_job: Option<tokio::task::JoinHandle<()>>,
    agents_at: Option<tokio::time::Instant>,
    terms: term::Terms,
    bg_tx: mpsc::UnboundedSender<term::OutItem>,
    parked: HashMap<ThreadId, StartSpec>,
    own_build: Option<String>,
    newer: Option<String>,
    fetching: Option<tokio::task::JoinHandle<Result<std::path::PathBuf>>>,
    fetched: Option<std::path::PathBuf>,
    switch_at: Option<tokio::time::Instant>,
    switch_soon: bool,
    took: VecDeque<String>,
    connected: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    hub_up: bool,
    local_store: Option<LocalStore>,
    local_push: broadcast::Sender<HubToApp>,
    local_terms: HashMap<String, ThreadId>,
}

pub async fn run(cli: Options) -> Result<()> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let token = cli.token.clone();
    let has_hub = !cli.hub.trim().is_empty();
    let url = if has_hub {
        runner_url(&cli.hub)
    } else {
        String::new()
    };

    let (agent_tx, mut agent_rx) = mpsc::unbounded_channel();
    let (hub_tx, mut hub_rx) = mpsc::unbounded_channel::<HubCall>();
    let (bg_tx, mut bg_rx) = mpsc::unbounded_channel::<term::OutItem>();
    let git_proxy = if !cli.hub.is_empty() {
        match git_proxy::GitProxy::start(cli.hub.clone(), token.clone()).await {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!("couldn't start local git proxy: {e:#}");
                None
            }
        }
    } else {
        None
    };
    let (local_cmd_tx, mut local_cmd_rx) = mpsc::unbounded_channel::<LocalCommand>();
    let (local_push, _) = broadcast::channel::<HubToApp>(4096);

    let local_store = match (&cli.local_db, &cli.local_socket) {
        (Some(p), _) => Some(LocalStore::open(p)?),
        (None, Some(_)) => Some(LocalStore::open(&local::default_db_path())?),
        (None, None) => None,
    };
    if let Some(store) = &local_store
        && let Err(e) = store.settle_interrupted()
    {
        tracing::warn!("couldn't settle threads interrupted by the last shutdown: {e:#}");
    }
    #[cfg(unix)]
    if has_hub {
        sprite::keep_awake();
    }
    #[cfg(unix)]
    let _local_server = if let Some(sock_path) = &cli.local_socket {
        let handle = local::socket::spawn(sock_path.clone(), local_cmd_tx, local_push.clone())?;
        tracing::info!("local daemon socket listening on {}", sock_path.display());
        Some(handle)
    } else {
        None
    };
    let mut runner = Runner {
        sessions: HashMap::new(),
        outbox: Outbox::default(),
        ended_while_offline: HashMap::new(),
        stop_waiters: HashMap::new(),
        agent_tx,
        hub_tx,
        calls: calls::Calls::default(),
        sync: (cli.sync && has_hub).then(|| sync::Syncer::new(&cli.hub, &token)),
        hub_url: cli.hub.clone(),
        token: token.clone(),
        git_token: None,
        git_proxy,
        agents: Default::default(),
        keep_agents: cli.update,
        managed: false,
        agents_job: None,
        agents_at: None,
        terms: term::Terms::default(),
        parked: HashMap::new(),
        own_build: if cli.update {
            update::own_build()
        } else {
            None
        },
        newer: None,
        fetching: None,
        fetched: None,
        switch_at: None,
        switch_soon: false,
        took: Default::default(),
        connected: cli.connected.clone(),
        hub_up: false,
        local_store,
        local_push,
        local_terms: HashMap::new(),
        bg_tx,
    };
    let mut sync_tick = tokio::time::interval(Duration::from_secs(120));
    let mut backoff = Duration::from_millis(500);

    if !has_hub {
        loop {
            tokio::select! {
                Some((thread, out)) = agent_rx.recv() => {
                    runner.on_agent(thread, out, None);
                }
                Some(cmd) = local_cmd_rx.recv() => {
                    runner.on_local(cmd, None);
                }
                Some(c) = hub_rx.recv() => {
                    let _ = c.reply.send(Err("running in local-only mode".into()));
                }
                Some(item) = bg_rx.recv() => {
                    runner.forward_local_term(&item.0);
                }
            }
        }
    }

    loop {
        let conn_fut = connect(&url, &token);
        tokio::pin!(conn_fut);
        let connected = loop {
            tokio::select! {
                r = &mut conn_fut => break r,
                Some((thread, out)) = agent_rx.recv() => {
                    runner.on_agent(thread, out, None);
                }
                Some(cmd) = local_cmd_rx.recv() => {
                    runner.on_local(cmd, None);
                }
                Some(c) = hub_rx.recv() => {
                    let _ = c.reply.send(Err("corra's hub is unreachable right now".into()));
                }
                Some(item) = bg_rx.recv() => {
                    runner.forward_local_term(&item.0);
                }
            }
        };
        match connected {
            Ok(ws) => {
                backoff = Duration::from_millis(500);
                tracing::info!("connected to {url}");
                if let Err(e) = run_connection(
                    &mut runner,
                    ws,
                    &mut agent_rx,
                    &mut hub_rx,
                    &mut sync_tick,
                    &mut bg_rx,
                    &mut local_cmd_rx,
                )
                .await
                {
                    tracing::warn!("connection lost: {e:#}");
                }
                runner.set_connected(false);
            }
            Err(e) => tracing::warn!("can't reach the hub: {e:#}"),
        }
        let wait = tokio::time::sleep(backoff);
        tokio::pin!(wait);
        loop {
            tokio::select! {
                _ = &mut wait => break,
                Some((thread, out)) = agent_rx.recv() => {
                    runner.on_agent(thread, out, None);
                }
                Some(cmd) = local_cmd_rx.recv() => {
                    runner.on_local(cmd, None);
                }
                Some(c) = hub_rx.recv() => {
                    let _ = c.reply.send(Err("corra's hub is unreachable right now".into()));
                }
                Some(item) = bg_rx.recv() => {
                    runner.forward_local_term(&item.0);
                }
            }
        }
        backoff = (backoff * 2).min(Duration::from_secs(15));
    }
}

fn runner_url(hub: &str) -> String {
    let base = hub.trim_end_matches('/');
    let base = if let Some(r) = base.strip_prefix("https://") {
        format!("wss://{r}")
    } else if let Some(r) = base.strip_prefix("http://") {
        format!("ws://{r}")
    } else {
        base.to_string()
    };
    format!("{base}/runner")
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(url: &str, token: &str) -> Result<Ws> {
    let mut req = url.into_client_request()?;
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse()?);
    let (ws, _) = tokio::time::timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async_tls_with_config(
            req,
            None,
            false,
            Some(crate::tls::hub_ws_connector()),
        ),
    )
    .await
    .map_err(|_| anyhow!("timed out"))??;
    Ok(ws)
}

pub fn machine_info() -> MachineInfo {
    machine_info_with_cache(None, update::own_build())
}

fn machine_info_with_cache(
    cached: Option<Vec<AgentAvailability>>,
    runner_build: Option<String>,
) -> MachineInfo {
    let hostname = std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let os = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|s| {
            s.lines().find_map(|l| {
                l.strip_prefix("PRETTY_NAME=")
                    .map(|v| v.trim_matches('"').to_string())
            })
        })
        .unwrap_or_else(|| std::env::consts::OS.to_string());
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1);
    let memory_mb = memory_limit_mb();
    let agents = detect_agents(cached.as_deref());
    MachineInfo {
        hostname,
        os,
        cpus,
        memory_mb,
        runner_version: env!("CARGO_PKG_VERSION").to_string(),
        runner_build,
        home: files::home().to_string_lossy().to_string(),
        agents,
        disk_used_mb: disk_used_mb(),
        kvm: kvm(),
    }
}

fn detect_agents(cached: Option<&[AgentAvailability]>) -> Vec<AgentAvailability> {
    let pick = |kind: AgentKind, bin: Option<std::path::PathBuf>| {
        let known = cached
            .into_iter()
            .flatten()
            .find(|a| a.kind == kind)
            .cloned();
        if known.as_ref().is_some_and(|a| a.version.is_some()) {
            return known;
        }
        match bin.and_then(|b| agents::updates::installed_version(&b, VERSION_WAIT)) {
            Some(v) => Some(AgentAvailability {
                kind,
                version: Some(v),
                update: None,
                harness: None,
            }),
            None => known,
        }
    };
    AgentKind::ALL
        .into_iter()
        .filter_map(|kind| {
            let harness = HarnessInfo::of(kind);
            let found = pick(kind, agents::installed(kind));
            let found = match found {
                None if harness.installs_itself => Some(AgentAvailability {
                    kind,
                    version: None,
                    update: None,
                    harness: None,
                }),
                other => other,
            };
            found.map(|a| AgentAvailability {
                harness: Some(harness),
                ..a
            })
        })
        .collect()
}

const VERSION_WAIT: Duration = Duration::from_secs(5);
const AGENTS_AFTER_CONNECT: Duration = Duration::from_secs(10);

fn kvm() -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/kvm")
        .is_ok()
}

fn disk_used_mb() -> u64 {
    let Ok(path) = std::ffi::CString::new("/") else {
        return 0;
    };
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut st) } != 0 {
        return 0;
    }
    ((st.f_blocks - st.f_bfree) as u64 * st.f_frsize as u64) / (1 << 20)
}

fn memory_limit_mb() -> u64 {
    let cg = std::fs::read_to_string("/sys/fs/cgroup/memory.max")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok());
    let total = std::fs::read_to_string("/proc/meminfo").ok().and_then(|s| {
        s.lines()
            .find_map(|l| l.strip_prefix("MemTotal:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .map(|kb| kb * 1024)
    });
    match (cg, total) {
        (Some(c), Some(t)) => c.min(t) / (1 << 20),
        (Some(c), None) => c / (1 << 20),
        (None, Some(t)) => t / (1 << 20),
        _ => 0,
    }
}

async fn run_connection(
    runner: &mut Runner,
    ws: Ws,
    agent_rx: &mut mpsc::UnboundedReceiver<(ThreadId, AgentOut)>,
    hub_rx: &mut mpsc::UnboundedReceiver<HubCall>,
    sync_tick: &mut tokio::time::Interval,
    bg_rx: &mut mpsc::UnboundedReceiver<term::OutItem>,
    local_cmd_rx: &mut mpsc::UnboundedReceiver<LocalCommand>,
) -> Result<()> {
    let (mut sink, mut stream) = ws.split();
    let (raw_tx, mut out_rx) = mpsc::unbounded_channel::<term::OutItem>();
    let out_tx = OutTx(raw_tx);

    let cached = runner.agents.lock().unwrap().clone();
    let own_build = runner.own_build.clone().or_else(update::own_build);
    let info = tokio::task::spawn_blocking(move || {
        let fresh = cached.is_none();
        let mut info = machine_info_with_cache(cached, own_build);
        if fresh {
            let record = agents::updates::Record::load(&agents::updates::Places::here(false));
            info.agents = agents::updates::recall(info.agents, &record);
        }
        info
    })
    .await
    .map_err(|e| anyhow!("machine info failed: {e}"))?;
    *runner.agents.lock().unwrap() = Some(info.agents.clone());

    let hello = RunnerMsg::Hello {
        protocol: PROTOCOL_VERSION,
        info,
        threads: runner.hello_threads(),
        takes: true,
        prompt: true,
        waiting: runner.calls.waiting(),
    };
    sink.send(Message::Text(serde_json::to_string(&hello)?.into()))
        .await?;

    let writer = tokio::spawn(async move {
        while let Some((msg, _permit)) = out_rx.recv().await {
            let Ok(text) = serde_json::to_string(&msg) else {
                continue;
            };
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });

    let mut welcomed = false;
    let result: Result<()> = loop {
        tokio::select! {
            msg = stream.next() => {
                let Some(msg) = msg else { break Ok(()) };
                let text = match msg {
                    Ok(Message::Text(t)) => t,
                    Ok(Message::Close(_)) => break Ok(()),
                    Ok(_) => continue,
                    Err(e) => break Err(e.into()),
                };
                let msg: HubMsg = match serde_json::from_str(&text) {
                    Ok(m) => m,
                    Err(e) => { tracing::warn!("bad hub message: {e}"); continue; }
                };
                if let HubMsg::Welcome { machine, acks, runner: build, git_token, managed, .. } = &msg {
                    runner.git_token = git_token.clone();
                    if let Some(p) = &runner.git_proxy {
                        p.set_token(runner.git_token());
                    }
                    runner.managed = *managed;
                    if let Some(store) = &runner.local_store {
                        store.set_machine_id(*machine);
                    }
                    if runner.keep_agents {
                        runner.agents_at = Some(tokio::time::Instant::now() + AGENTS_AFTER_CONNECT);
                    }
                    runner.newer = build
                        .clone()
                        .filter(|b| runner.own_build.as_ref().is_some_and(|own| own != b));
                    for (t, s) in acks {
                        runner.outbox.ack(*t, *s);
                        if let Some(store) = &runner.local_store {
                            let _ = store.mark_acked(*t, *s);
                        }
                    }
                    let mut replayed: HashSet<(ThreadId, i64)> = HashSet::new();
                    if let Some(store) = &runner.local_store {
                        if let Ok(threads) = store.unsynced_threads() {
                            for t in threads {
                                out_tx.send(RunnerMsg::SyncLocalThread {
                                    thread: t.id,
                                    title: t.title,
                                    agent: t.agent,
                                    cwd: t.cwd,
                                    settings: t.settings,
                                    session_id: t.session_id,
                                    created_at: t.created_at,
                                    updated_at: t.updated_at,
                                });
                            }
                        }
                        if let Ok(events) = store.unsynced_events() {
                            for (thread, seq, ts, event) in events {
                                replayed.insert((thread, seq));
                                out_tx.send(RunnerMsg::Event { thread, seq, ts, event });
                            }
                        }
                    }
                    for (thread, q) in &runner.outbox.pending {
                        for (seq, ts, event) in q {
                            if replayed.insert((*thread, *seq)) {
                                out_tx.send(RunnerMsg::Event { thread: *thread, seq: *seq, ts: *ts, event: event.clone() });
                            }
                        }
                    }
                    for (id, s) in &runner.sessions {
                        out_tx.send(RunnerMsg::ThreadStatus { thread: *id, status: s.status });
                    }
                    let ended: Vec<(ThreadId, Option<String>)> = runner
                        .ended_while_offline
                        .drain()
                        .filter(|(id, _)| !runner.sessions.contains_key(id))
                        .collect();
                    for (thread, error) in ended {
                        out_tx.send(RunnerMsg::ThreadEnded { thread, error });
                    }
                    runner.calls.welcomed();
                    welcomed = true;
                    runner.set_connected(true);
                    continue;
                }
                runner.on_hub(msg, &out_tx);
            }
            Some((thread, out)) = agent_rx.recv() => {
                runner.on_agent(thread, out, welcomed.then_some(&out_tx));
            }
            Some(cmd) = local_cmd_rx.recv() => {
                runner.on_local(cmd, welcomed.then_some(&out_tx));
            }
            Some(item) = bg_rx.recv() => {
                runner.forward_local_term(&item.0);
                if welcomed { out_tx.send_item(item); }
            }
            _ = sync_tick.tick() => {
                let busy: Vec<ThreadId> = runner
                    .sessions
                    .iter()
                    .filter(|(_, s)| matches!(s.status, ThreadStatus::Running | ThreadStatus::Waiting))
                    .map(|(id, _)| *id)
                    .collect();
                for t in busy { runner.sync_thread(t); }
                if welcomed {
                    for (id, s) in &runner.sessions {
                        out_tx.send(RunnerMsg::ThreadStatus { thread: *id, status: s.status });
                    }
                }
                runner.park_idle();
                runner.update();
                if welcomed {
                    runner.keep_agents_current();
                }
            }
            fetched = async { runner.fetching.as_mut().unwrap().await }, if runner.fetching.is_some() => {
                runner.fetching = None;
                match fetched {
                    Ok(Ok(next)) => {
                        runner.fetched = Some(next);
                        runner.update();
                    }
                    Ok(Err(e)) => {
                        tracing::warn!("couldn't update the runner: {e:#}");
                        runner.newer = None;
                        runner.switch_soon = false;
                    }
                    Err(e) => {
                        tracing::warn!("the runner's update stopped: {e}");
                        runner.switch_soon = false;
                    }
                }
            }
            _ = async { tokio::time::sleep_until(runner.switch_at.unwrap()).await }, if runner.switch_at.is_some() => {
                runner.switch();
            }
            _ = async { tokio::time::sleep_until(runner.agents_at.unwrap()).await }, if runner.agents_at.is_some() => {
                runner.agents_at = None;
                runner.keep_agents_current();
            }
            Some(c) = hub_rx.recv() => {
                let id = runner.calls.add(c.thread, c.reply);
                out_tx.send(RunnerMsg::Call { id, thread: c.thread, turn: c.turn, action: c.action, input: c.input });
            }
        }
        if writer.is_finished() {
            break Err(anyhow!("writer stopped"));
        }
    };
    writer.abort();
    runner.calls.disconnected();
    result
}

impl Runner {
    fn git_token(&self) -> String {
        self.git_token.clone().unwrap_or_else(|| self.token.clone())
    }

    fn git_proxy_url(&self) -> Option<&str> {
        self.git_proxy.as_ref().map(|p| p.url())
    }

    fn hello_threads(&self) -> Vec<RunningThread> {
        let mut seen: HashSet<ThreadId> = HashSet::new();
        let mut threads: Vec<RunningThread> = self
            .sessions
            .iter()
            .map(|(id, s)| {
                seen.insert(*id);
                RunningThread {
                    thread: *id,
                    last_seq: s.next_seq - 1,
                    status: s.status,
                    agents: Some(s.background.0),
                    commands: Some(s.background.1),
                }
            })
            .collect();
        for thread in self
            .outbox
            .pending
            .keys()
            .chain(self.ended_while_offline.keys())
        {
            if !seen.insert(*thread) {
                continue;
            }
            let last_seq = self
                .outbox
                .pending
                .get(thread)
                .and_then(|q| q.back().map(|(s, _, _)| *s))
                .unwrap_or(0);
            threads.push(RunningThread {
                thread: *thread,
                last_seq,
                status: ThreadStatus::Idle,
                agents: None,
                commands: None,
            });
        }
        if let Some(store) = &self.local_store
            && let Ok(unsynced) = store.unsynced_thread_ids()
        {
            for (thread, last_seq) in unsynced {
                if !seen.insert(thread) {
                    continue;
                }
                threads.push(RunningThread {
                    thread,
                    last_seq,
                    status: ThreadStatus::Idle,
                    agents: None,
                    commands: None,
                });
            }
        }
        threads
    }

    fn held_contains(&self, thread: ThreadId, delivery: &Option<String>) -> bool {
        let Some(d) = delivery else {
            return false;
        };
        self.sessions
            .get(&thread)
            .is_some_and(|s| s.held.iter().any(|(_, _, h)| h.as_deref() == Some(d)))
    }

    fn on_hub(&mut self, msg: HubMsg, out: &OutTx) {
        match msg {
            HubMsg::Welcome { .. } => {}
            HubMsg::Ack { thread, seq } => {
                self.outbox.ack(thread, seq);
                if let Some(store) = &self.local_store {
                    let _ = store.mark_acked(thread, seq);
                }
            }
            HubMsg::Prompt {
                spec,
                input,
                settings,
                delivery,
            } => {
                self.switch_at = None;
                if self.seen(&delivery, out) {
                    return;
                }
                let thread = spec.thread;
                self.parked.remove(&thread);
                if self.held_contains(thread, &delivery) {
                    return;
                }
                match self.sessions.get_mut(&thread) {
                    Some(s) if s.parking || s.stopping => {
                        s.held.push((input, settings, delivery));
                        s.restart = Some(*spec);
                    }
                    Some(s)
                        if matches!(s.status, ThreadStatus::Idle | ThreadStatus::Error)
                            && spec_changed(&s.spec, &spec) =>
                    {
                        s.stopping = true;
                        s.parking = false;
                        s.held.push((input, settings, delivery));
                        s.restart = Some(*spec);
                        let _ = s.cmds.send(SessionCmd::Stop);
                    }
                    Some(s) => {
                        s.idle_since = None;
                        let _ = s.cmds.send(SessionCmd::Send { input, settings });
                        self.took(delivery, true, Some(out));
                    }
                    None => {
                        self.mirror_hub_thread(&spec);
                        self.start(*spec, Some(input), Some(out));
                        self.took(delivery, true, Some(out));
                    }
                }
            }
            HubMsg::Start {
                spec,
                input,
                delivery,
            } => {
                self.switch_at = None;
                if self.seen(&delivery, out) {
                    return;
                }
                let thread = spec.thread;
                self.parked.remove(&thread);
                if self.held_contains(thread, &delivery) {
                    return;
                }
                if let Some(s) = self.sessions.get_mut(&thread)
                    && (s.parking || s.stopping)
                {
                    if let Some(input) = input {
                        s.held.push((input, Some(spec.settings.clone()), delivery));
                    }
                    s.restart = Some(*spec);
                    return;
                }
                self.mirror_hub_thread(&spec);
                self.start(*spec, input, Some(out));
                self.took(delivery, true, Some(out));
            }
            HubMsg::Send {
                thread,
                input,
                settings,
                delivery,
            } => {
                self.switch_at = None;
                if self.seen(&delivery, out) || self.held_contains(thread, &delivery) {
                    return;
                }
                match self.send_to_session(thread, input, settings, delivery.clone(), Some(out)) {
                    Ok(true) => self.took(delivery, true, Some(out)),
                    Ok(false) => {}
                    Err(_) => self.took(delivery, false, Some(out)),
                }
            }
            HubMsg::Interrupt { thread } => self.cmd(thread, SessionCmd::Interrupt),
            HubMsg::StopTask { thread, tool } => self.cmd(thread, SessionCmd::StopTask { tool }),
            HubMsg::SignIn {
                thread,
                request,
                code,
            } => self.cmd(thread, SessionCmd::SignIn { request, code }),
            HubMsg::Respond {
                thread,
                request,
                response,
            } => self.cmd(thread, SessionCmd::Respond { request, response }),
            HubMsg::Settings { thread, settings } => {
                self.cmd(thread, SessionCmd::Settings(settings))
            }
            HubMsg::Stop { thread } => {
                if let Some(s) = self.sessions.get_mut(&thread) {
                    s.stopping = true;
                    s.parking = false;
                }
                self.cmd(thread, SessionCmd::Stop)
            }
            HubMsg::CleanupUploads { thread } => {
                tokio::spawn(files::cleanup_uploads(thread));
            }
            HubMsg::TermInput { term, data } => self.terms.input(&term, &data),
            HubMsg::TermResize { term, cols, rows } => self.terms.resize(&term, cols, rows),
            HubMsg::TermClose { term } => self.terms.close(&term),
            HubMsg::Request {
                id,
                body:
                    corra_proto::runner::RunnerRequest::TermOpen {
                        term,
                        cwd,
                        cols,
                        rows,
                    },
            } => {
                let extra_env = git::proxy_env_pairs(&self.hub_url, self.git_proxy_url(), None);
                let r = self.terms.open(
                    term.clone(),
                    &files::expand(&cwd),
                    cols,
                    rows,
                    &extra_env,
                    self.bg_tx.clone(),
                );
                out.send(match r {
                    Ok(()) => RunnerMsg::Reply {
                        id,
                        ok: Some(serde_json::json!({ "term": term })),
                        err: None,
                    },
                    Err(e) => RunnerMsg::Reply {
                        id,
                        ok: None,
                        err: Some(format!("{e:#}")),
                    },
                });
            }
            HubMsg::Request {
                id,
                body: corra_proto::runner::RunnerRequest::TermAttach { term },
            } => {
                out.send(match self.terms.scrollback(&term) {
                    Ok(d) => RunnerMsg::Reply {
                        id,
                        ok: Some(serde_json::json!({ "data": d })),
                        err: None,
                    },
                    Err(e) => RunnerMsg::Reply {
                        id,
                        ok: None,
                        err: Some(format!("{e:#}")),
                    },
                });
            }
            HubMsg::Request {
                id,
                body: corra_proto::runner::RunnerRequest::Stop { thread },
            } => {
                self.parked.remove(&thread);
                if let Some(s) = self.sessions.get_mut(&thread) {
                    s.stopping = true;
                    s.parking = false;
                    let _ = s.cmds.send(SessionCmd::Stop);
                    let (tx, rx) = oneshot::channel();
                    self.stop_waiters.entry(thread).or_default().push(tx);
                    let out = out.clone();
                    tokio::spawn(async move {
                        let _ = tokio::time::timeout(Duration::from_secs(10), rx).await;
                        out.send(RunnerMsg::Reply {
                            id,
                            ok: Some(serde_json::json!({})),
                            err: None,
                        });
                    });
                } else {
                    out.send(RunnerMsg::Reply {
                        id,
                        ok: Some(serde_json::json!({})),
                        err: None,
                    });
                }
            }
            HubMsg::Request {
                id,
                body: corra_proto::runner::RunnerRequest::UpdateRunner,
            } => {
                if self.newer.is_none() {
                    out.send(RunnerMsg::Reply {
                        id,
                        ok: Some(serde_json::json!({ "status": "up_to_date" })),
                        err: None,
                    });
                } else if self.sessions.values().any(|s| {
                    matches!(
                        s.status,
                        ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
                    )
                }) {
                    out.send(RunnerMsg::Reply {
                        id,
                        ok: None,
                        err: Some(
                            "A thread is active on this machine; wait for it to finish before updating the runner."
                                .into(),
                        ),
                    });
                } else {
                    self.switch_soon = true;
                    self.update();
                    out.send(RunnerMsg::Reply {
                        id,
                        ok: Some(serde_json::json!({ "status": "updating" })),
                        err: None,
                    });
                }
            }
            HubMsg::Request { id, body } => {
                let out = out.clone();
                let (hub_url, token, git_token, git_proxy, sync) = (
                    self.hub_url.clone(),
                    self.token.clone(),
                    self.git_token(),
                    self.git_proxy_url().map(str::to_string),
                    self.sync.clone(),
                );
                tokio::spawn(async move {
                    let msg = match files::handle_with_git_proxy(
                        body,
                        &hub_url,
                        &token,
                        &git_token,
                        git_proxy.as_deref(),
                        sync,
                    )
                    .await
                    {
                        Ok(v) => RunnerMsg::Reply {
                            id,
                            ok: Some(v),
                            err: None,
                        },
                        Err(e) => RunnerMsg::Reply {
                            id,
                            ok: None,
                            err: Some(format!("{e:#}")),
                        },
                    };
                    out.send(msg);
                });
            }
            HubMsg::CallResult { id, ok, err } => {
                self.calls.finish(
                    id,
                    match err {
                        Some(e) => Err(e),
                        None => Ok(ok.unwrap_or(serde_json::Value::Null)),
                    },
                );
            }
            HubMsg::CallWaits { id, request } => self.calls.waits(id, request),
        }
    }

    fn checkpoint(&self, thread: ThreadId, turn: String) {
        let Some(s) = self.sessions.get(&thread) else {
            return;
        };
        let baseline = s.baseline.clone();
        let root = s.cwd.clone();
        let tx = self.agent_tx.clone();
        tokio::spawn(async move {
            let mut b = baseline.lock().await;
            let repos = git::checkpoint_all(&root, &thread.to_string(), &turn, &b).await;
            if repos.is_empty() {
                return;
            }
            *b = repos
                .iter()
                .map(|r| (r.repo.clone(), r.after.clone()))
                .collect();
            if repos.iter().any(|r| !r.files.is_empty()) {
                let _ = tx.send((thread, AgentOut::Event(Event::Checkpoint { turn, repos })));
            }
        });
    }

    fn sync_thread(&self, thread: ThreadId) -> Option<tokio::task::JoinHandle<()>> {
        let s = self.sessions.get(&thread)?;
        let sid = s.session_id.clone()?;
        let (base, files) = agents::session_files(s.agent, &s.cwd, &sid);
        if files.is_empty() {
            return None;
        }
        let sync = self.sync.clone()?;
        Some(tokio::spawn(async move {
            if let Err(e) = sync.upload(thread, &base, files).await {
                tracing::warn!(%thread, "couldn't save session files to the hub: {e:#}");
            }
        }))
    }

    fn mirror_hub_thread(&self, spec: &StartSpec) {
        if let Some(store) = &self.local_store {
            let now = now_ms();
            let _ = store.upsert_thread(&LocalThread {
                id: spec.thread,
                title: String::new(),
                agent: spec.agent,
                cwd: spec.cwd.clone(),
                settings: spec.settings.clone(),
                session_id: spec.resume_session.clone(),
                status: ThreadStatus::Starting,
                created_at: now,
                updated_at: now,
                last_seq: spec.next_seq.saturating_sub(1),
                synced_thread: true,
                pinned_at: None,
                settled_at: None,
                hidden_at: None,
            });
            let _ = store.record_folder(&spec.cwd);
        }
    }

    fn start(&mut self, spec: StartSpec, input: Option<Vec<InputPart>>, out: Option<&OutTx>) {
        let thread = spec.thread;
        self.ended_while_offline.remove(&thread);
        if let Some(s) = self.sessions.get(&thread) {
            if let Some(input) = input {
                let _ = s.cmds.send(SessionCmd::Send {
                    input,
                    settings: Some(spec.settings.clone()),
                });
            }
            return;
        }
        let cwd = files::expand(&spec.cwd);
        if let Err(e) = std::fs::create_dir_all(&cwd) {
            tracing::warn!("can't create {}: {e}", cwd.display());
        }
        let mut extra_dirs: Vec<PathBuf> =
            spec.extra_dirs.iter().map(|d| files::expand(d)).collect();
        let uploads = files::upload_dir(thread);
        if std::fs::create_dir_all(&uploads).is_ok() {
            extra_dirs.push(uploads);
        }
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let agent_tx = self.agent_tx.clone();
        tokio::spawn(async move {
            while let Some(o) = ev_rx.recv().await {
                if agent_tx.send((thread, o)).is_err() {
                    break;
                }
            }
        });
        self.sessions.insert(
            thread,
            Session {
                cmds: cmd_tx,
                status: ThreadStatus::Starting,
                next_seq: spec.next_seq,
                agent: spec.agent,
                cwd: cwd.clone(),
                session_id: spec.resume_session.clone(),
                baseline: Default::default(),
                spec: spec.clone(),
                idle_since: None,
                background: (0, 0),
                parking: false,
                stopping: false,
                held: vec![],
                restart: None,
            },
        );
        if let Some(out) = out {
            out.send(RunnerMsg::ThreadStatus {
                thread,
                status: ThreadStatus::Starting,
            });
        }
        self.publish_local_thread(thread);
        agents::spawn(SessionCtx {
            baseline: self.sessions[&thread].baseline.clone(),
            hub_url: self.hub_url.clone(),
            git_token: self.git_token(),
            git_proxy: self.git_proxy_url().map(str::to_string),
            hub: self.hub_tx.clone(),
            sync: self.sync.clone(),
            spec,
            cwd,
            extra_dirs,
            out: ev_tx,
            cmds: cmd_rx,
            initial: input,
        });
    }

    fn ready_to_update(&self) -> bool {
        if self.switch_soon {
            let busy = self.sessions.values().any(|s| {
                matches!(
                    s.status,
                    ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
                )
            });
            return self.newer.is_some() && !busy;
        }
        self.newer.is_some()
            && self.terms.is_empty()
            && !self.updating_agents()
            && self
                .sessions
                .values()
                .all(|s| s.parking || settled(s.background, s.idle_since, Duration::from_secs(120)))
    }

    fn update(&mut self) {
        if self.switch_at.is_some() || !self.ready_to_update() {
            return;
        }
        let Some(want) = self.newer.clone() else {
            return;
        };
        if self.fetched.is_none() {
            if self.fetching.is_none() {
                let (hub, token) = (self.hub_url.clone(), self.token.clone());
                self.fetching = Some(tokio::spawn(async move {
                    update::fetch(&hub, &token, &want).await
                }));
            }
            return;
        }
        for s in self.sessions.values_mut() {
            s.parking = true;
            let _ = s.cmds.send(SessionCmd::Stop);
        }
        let delay = if self.switch_soon {
            Duration::from_millis(600)
        } else {
            Duration::from_secs(2)
        };
        self.switch_at = Some(tokio::time::Instant::now() + delay);
    }

    fn updating_agents(&self) -> bool {
        self.agents_job.as_ref().is_some_and(|j| !j.is_finished())
    }

    fn keep_agents_current(&mut self) {
        if !self.keep_agents || self.updating_agents() {
            return;
        }
        let places = agents::updates::Places::here(self.managed);
        let checked = agents::updates::Record::load(&places).checked_at;
        if !agents::updates::may_start(self.sessions.values().map(|s| s.status), checked, now_ms())
        {
            return;
        }
        let shared = self.agents.clone();
        let out = OutTx(self.bg_tx.clone());
        self.agents_job = Some(tokio::spawn(async move {
            let Ok(found) = tokio::task::spawn_blocking(agents::updates::Found::here).await else {
                return;
            };
            let start = shared.lock().unwrap().clone().unwrap_or_default();
            agents::updates::run(&places, &found, start, |now: &[AgentAvailability]| {
                *shared.lock().unwrap() = Some(now.to_vec());
                out.send(RunnerMsg::Agents {
                    agents: now.to_vec(),
                });
            })
            .await;
        }));
    }

    fn switch(&mut self) {
        self.switch_at = None;
        self.switch_soon = false;
        let Some(next) = self.fetched.take() else {
            return;
        };
        let e = update::switch(next);
        tracing::warn!("couldn't restart into the newer runner: {e:#}");
        self.newer = None;
    }

    fn seen(&mut self, delivery: &Option<String>, out: &OutTx) -> bool {
        let Some(d) = delivery else {
            return false;
        };
        if !self.took.contains(d) {
            return false;
        }
        out.send(RunnerMsg::Took {
            delivery: d.clone(),
            taken: true,
        });
        true
    }

    fn took(&mut self, delivery: Option<String>, taken: bool, out: Option<&OutTx>) {
        let Some(d) = delivery else {
            return;
        };
        if taken {
            if self.took.len() >= 500 {
                self.took.pop_front();
            }
            self.took.push_back(d.clone());
        }
        if let Some(out) = out {
            out.send(RunnerMsg::Took { delivery: d, taken });
        }
    }

    fn local_machine(&self) -> Option<Machine> {
        let store = self.local_store.as_ref()?;
        let id = store.machine_id();
        let name = std::fs::read_to_string("/etc/hostname")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::env::var("HOSTNAME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "this-computer".into());
        let cached = self.agents.lock().unwrap().clone();
        let info = Some(MachineInfo {
            hostname: name.clone(),
            os: std::env::consts::OS.into(),
            cpus: std::thread::available_parallelism()
                .map(|n| n.get() as u32)
                .unwrap_or(1),
            memory_mb: memory_limit_mb(),
            runner_version: env!("CARGO_PKG_VERSION").to_string(),
            runner_build: self.own_build.clone(),
            home: files::home().to_string_lossy().to_string(),
            agents: cached.unwrap_or_default(),
            disk_used_mb: disk_used_mb(),
            kvm: kvm(),
        });
        Some(Machine {
            id,
            name,
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            status: MachineStatus::Connected,
            project: None,
            size: String::new(),
            info,
            created_at: 0,
            last_seen: Some(now_ms()),
            update_pending: false,
            sleeping: false,
            ephemeral: false,
            expires_at: None,
            use_hub_claude: false,
            apply_kit: false,
        })
    }

    fn local_project(&self) -> Option<Project> {
        let store = self.local_store.as_ref()?;
        let m = self.local_machine()?;
        Some(Project {
            id: store.project_id(),
            name: m.name,
            repos: vec![],
            default_machine: Some(m.id),
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            size: String::new(),
            settings: AgentSettings::default(),
            path: Some("~".into()),
            setup: None,
            env: vec![],
            allow_main: false,
            trusted: false,
            personal: true,
            created_at: 0,
        })
    }

    fn local_settings(&self) -> serde_json::Value {
        let unsynced = self
            .local_store
            .as_ref()
            .and_then(|s| s.unsynced_event_count().ok())
            .unwrap_or(0);
        let machine_id = self.local_store.as_ref().map(|s| s.machine_id());
        let project_id = self.local_store.as_ref().map(|s| s.project_id());
        let recent_folders = self
            .local_store
            .as_ref()
            .and_then(|s| s.recent_folders(20).ok())
            .unwrap_or_default();
        serde_json::json!({
            "local_hub_connected": self.hub_up,
            "local_hub_url": self.hub_url,
            "local_unsynced_events": unsynced,
            "local_machine_id": machine_id,
            "local_project_id": project_id,
            "local_recent_folders": recent_folders,
        })
    }

    fn local_snapshot(&self) -> Option<HubToApp> {
        let store = self.local_store.as_ref()?;
        let m = self.local_machine()?;
        let p = self.local_project()?;
        let threads = store
            .list_threads()
            .unwrap_or_default()
            .into_iter()
            .map(|t| t.to_thread(p.id, m.id))
            .collect();
        Some(HubToApp::Snapshot {
            projects: vec![p],
            machines: vec![m],
            threads,
            build: None,
            settings: self.local_settings(),
            providers: vec![ProviderInfo::existing()],
            tools: vec![],
            picks: vec![],
            harnesses: HarnessInfo::all(),
        })
    }

    fn publish_local_thread(&self, thread: ThreadId) {
        let Some(store) = &self.local_store else {
            return;
        };
        if let Ok(Some(lt)) = store.get_thread(thread) {
            let t = lt.to_thread(store.project_id(), store.machine_id());
            let _ = self.local_push.send(HubToApp::Thread { thread: t });
        }
    }

    fn forward_local_term(&mut self, msg: &RunnerMsg) {
        match msg {
            RunnerMsg::TermOutput { term, data } => {
                if let Some(&thread) = self.local_terms.get(term) {
                    let _ = self.local_push.send(HubToApp::TermOutput {
                        thread,
                        term: term.clone(),
                        data: data.clone(),
                    });
                }
            }
            RunnerMsg::TermExit { term } => {
                if let Some(thread) = self.local_terms.remove(term) {
                    let _ = self.local_push.send(HubToApp::TermExit {
                        thread,
                        term: term.clone(),
                    });
                }
            }
            _ => {}
        }
    }

    fn set_connected(&mut self, on: bool) {
        self.hub_up = on;
        if let Some(c) = &self.connected {
            c.store(on, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(snap) = self.local_snapshot() {
            let _ = self.local_push.send(snap);
        }
    }

    fn on_local(&mut self, cmd: LocalCommand, tx: Option<&OutTx>) {
        match cmd {
            LocalCommand::Connected { client_tx } => {
                if let Some(snap) = self.local_snapshot() {
                    send_app_msg(&client_tx, &snap);
                }
            }
            LocalCommand::Call {
                id,
                call,
                client_tx,
                subs,
            } => {
                self.handle_local_call(id, *call, client_tx, subs, tx);
            }
        }
    }

    fn handle_local_call(
        &mut self,
        id: u64,
        call: AppCall,
        client_tx: mpsc::UnboundedSender<String>,
        subs: std::sync::Arc<std::sync::Mutex<HashSet<ThreadId>>>,
        tx: Option<&OutTx>,
    ) {
        let reply_ok = |client: &mpsc::UnboundedSender<String>, ok: serde_json::Value| {
            send_app_msg(
                client,
                &HubToApp::Reply {
                    id,
                    ok: Some(ok),
                    err: None,
                },
            );
        };
        let reply_err = |client: &mpsc::UnboundedSender<String>, err: String| {
            send_app_msg(
                client,
                &HubToApp::Reply {
                    id,
                    ok: None,
                    err: Some(err),
                },
            );
        };

        let Some(store) = self.local_store.clone() else {
            reply_err(&client_tx, "local store is not enabled".into());
            return;
        };

        match call {
            AppCall::Presence { .. } => reply_ok(&client_tx, serde_json::Value::Null),
            AppCall::GetSettings => reply_ok(&client_tx, self.local_settings()),
            AppCall::ListProviders => {
                reply_ok(&client_tx, serde_json::json!([ProviderInfo::existing()]))
            }
            AppCall::ListTools => reply_ok(&client_tx, serde_json::json!([])),
            AppCall::Subscribe {
                thread,
                after_seq,
                tail: _,
            } => {
                subs.lock().unwrap().insert(thread);
                let last = store
                    .get_thread(thread)
                    .ok()
                    .flatten()
                    .map(|t| t.last_seq)
                    .unwrap_or(0);
                let mut after = after_seq;
                if after > last {
                    send_app_msg(&client_tx, &HubToApp::Reset { thread });
                    after = 0;
                }
                match store.events_after(thread, after) {
                    Ok(events) => {
                        let last_sent = events.last().map(|e| e.seq).unwrap_or(after);
                        if after == 0 {
                            send_app_msg(
                                &client_tx,
                                &HubToApp::Window {
                                    thread,
                                    events,
                                    from_seq: 0,
                                    earlier: false,
                                },
                            );
                        } else if !events.is_empty() {
                            send_app_msg(&client_tx, &HubToApp::Events { thread, events });
                        }
                        send_app_msg(
                            &client_tx,
                            &HubToApp::Queue {
                                thread,
                                items: vec![],
                            },
                        );
                        reply_ok(&client_tx, serde_json::json!({ "last_seq": last_sent }));
                    }
                    Err(e) => reply_err(&client_tx, format!("{e:#}")),
                }
            }
            AppCall::Unsubscribe { thread } => {
                subs.lock().unwrap().remove(&thread);
                reply_ok(&client_tx, serde_json::Value::Null);
            }
            AppCall::Earlier {
                thread,
                before_seq,
                to_seq: _,
            } => match store.events_before(thread, before_seq) {
                Ok(events) => reply_ok(
                    &client_tx,
                    serde_json::json!({ "events": events, "from_seq": 0, "earlier": false }),
                ),
                Err(e) => reply_err(&client_tx, format!("{e:#}")),
            },
            AppCall::EventDetail { thread, seq } => match store.event_at(thread, seq) {
                Ok(Some(ev)) => match serde_json::to_value(ev) {
                    Ok(v) => reply_ok(&client_tx, v),
                    Err(e) => reply_err(&client_tx, format!("{e:#}")),
                },
                Ok(None) => reply_err(&client_tx, "no such event".into()),
                Err(e) => reply_err(&client_tx, format!("{e:#}")),
            },
            AppCall::Find { thread, query } => match store.find(thread, &query) {
                Ok(found) => match serde_json::to_value(found) {
                    Ok(v) => reply_ok(&client_tx, v),
                    Err(e) => reply_err(&client_tx, format!("{e:#}")),
                },
                Err(e) => reply_err(&client_tx, format!("{e:#}")),
            },
            AppCall::CreateThread {
                project: _,
                agent,
                machine: _,
                cwd,
                settings,
                input,
                fresh: _,
                max_hours: _,
            } => {
                let tid = new_id();
                let now = now_ms();
                let cwd = cwd
                    .map(|c| c.trim().to_string())
                    .filter(|c| !c.is_empty())
                    .unwrap_or_else(|| "~".into());
                let title = local_title_from(&input);
                let lt = LocalThread {
                    id: tid,
                    title: title.clone(),
                    agent,
                    cwd: cwd.clone(),
                    settings: settings.clone(),
                    session_id: None,
                    status: ThreadStatus::Starting,
                    created_at: now,
                    updated_at: now,
                    last_seq: 0,
                    synced_thread: false,
                    pinned_at: None,
                    settled_at: None,
                    hidden_at: None,
                };
                if let Err(e) = store.upsert_thread(&lt) {
                    reply_err(&client_tx, format!("{e:#}"));
                    return;
                }
                let _ = store.record_folder(&cwd);
                subs.lock().unwrap().insert(tid);
                let thread = lt.to_thread(store.project_id(), store.machine_id());
                let _ = self.local_push.send(HubToApp::Thread {
                    thread: thread.clone(),
                });
                if let Some(out) = tx {
                    out.send(RunnerMsg::SyncLocalThread {
                        thread: tid,
                        title,
                        agent,
                        cwd: cwd.clone(),
                        settings: settings.clone(),
                        session_id: None,
                        created_at: now,
                        updated_at: now,
                    });
                }
                let spec = StartSpec {
                    thread: tid,
                    agent,
                    cwd,
                    extra_dirs: vec![],
                    resume_session: None,
                    settings,
                    next_seq: 1,
                    tools: vec![],
                    repos: vec![],
                    agent_env: vec![],
                    moved_from: None,
                    fork_of: None,
                    resume_at: None,
                    context: None,
                };
                self.start(spec, Some(input), tx);
                match serde_json::to_value(thread) {
                    Ok(v) => reply_ok(&client_tx, v),
                    Err(e) => reply_err(&client_tx, format!("{e:#}")),
                }
            }
            AppCall::Send {
                thread,
                input,
                settings,
                queue: _,
                client_id: _,
            } => {
                self.switch_at = None;
                let stored = store.get_thread(thread).ok().flatten();
                let settings = settings.map(|s| {
                    let mut merged = stored
                        .as_ref()
                        .map(|t| t.settings.clone())
                        .unwrap_or_default();
                    merged.merge(&s);
                    merged
                });
                match self.send_to_session(thread, input, settings, None, tx) {
                    Ok(_) => reply_ok(&client_tx, serde_json::json!({ "queued": false })),
                    Err((input, settings)) => match stored {
                        Some(t) => {
                            let spec = StartSpec {
                                thread,
                                agent: t.agent,
                                cwd: t.cwd.clone(),
                                extra_dirs: vec![],
                                resume_session: t.session_id.clone(),
                                settings: settings.unwrap_or(t.settings),
                                next_seq: t.last_seq + 1,
                                tools: vec![],
                                repos: vec![],
                                agent_env: vec![],
                                moved_from: None,
                                fork_of: None,
                                resume_at: None,
                                context: None,
                            };
                            self.start(spec, Some(input), tx);
                            reply_ok(&client_tx, serde_json::json!({ "queued": false }));
                        }
                        None => reply_err(&client_tx, "no such thread".into()),
                    },
                }
            }
            AppCall::Interrupt { thread } => {
                self.cmd(thread, SessionCmd::Interrupt);
                reply_ok(&client_tx, serde_json::json!({ "unsent": 0 }));
            }
            AppCall::StopAgent { thread, tool } => {
                self.cmd(thread, SessionCmd::StopTask { tool });
                reply_ok(&client_tx, serde_json::Value::Null);
            }
            AppCall::Respond {
                thread,
                request,
                response,
            } => {
                self.cmd(thread, SessionCmd::Respond { request, response });
                reply_ok(&client_tx, serde_json::Value::Null);
            }
            AppCall::UpdateThread {
                thread,
                title,
                pinned,
                settled,
                hidden,
                settings,
            } => match store.update_thread_meta(
                thread,
                title,
                pinned,
                settled,
                hidden,
                settings.clone(),
            ) {
                Ok(Some(updated)) => {
                    if let Some(s) = settings {
                        self.cmd(thread, SessionCmd::Settings(s));
                    }
                    let _ = self.local_push.send(HubToApp::Thread {
                        thread: updated.to_thread(store.project_id(), store.machine_id()),
                    });
                    reply_ok(&client_tx, serde_json::Value::Null);
                }
                Ok(None) => reply_err(&client_tx, "no such thread".into()),
                Err(e) => reply_err(&client_tx, format!("{e:#}")),
            },
            AppCall::DeleteThread { thread } => {
                self.cmd(thread, SessionCmd::Stop);
                match store.delete_thread(thread) {
                    Ok(()) => {
                        tokio::spawn(files::cleanup_uploads(thread));
                        let _ = self.local_push.send(HubToApp::ThreadRemoved { thread });
                        reply_ok(&client_tx, serde_json::Value::Null);
                    }
                    Err(e) => reply_err(&client_tx, format!("{e:#}")),
                }
            }
            AppCall::TermOpen { thread, cols, rows } => {
                let cwd = match store.get_thread(thread) {
                    Ok(Some(t)) => t.cwd,
                    _ => "~".into(),
                };
                let term = new_id().to_string();
                match self.terms.open(
                    term.clone(),
                    &files::expand(&cwd),
                    cols,
                    rows,
                    &[],
                    self.bg_tx.clone(),
                ) {
                    Ok(()) => {
                        self.local_terms.insert(term.clone(), thread);
                        reply_ok(&client_tx, serde_json::json!({ "term": term }));
                    }
                    Err(e) => reply_err(&client_tx, format!("{e:#}")),
                }
            }
            AppCall::TermAttach { thread: _, term } => match self.terms.scrollback(&term) {
                Ok(data) => reply_ok(&client_tx, serde_json::json!({ "data": data })),
                Err(e) => reply_err(&client_tx, format!("{e:#}")),
            },
            AppCall::TermInput {
                thread: _,
                term,
                data,
            } => {
                self.terms.input(&term, &data);
                reply_ok(&client_tx, serde_json::Value::Null);
            }
            AppCall::TermResize {
                thread: _,
                term,
                cols,
                rows,
            } => {
                self.terms.resize(&term, cols, rows);
                reply_ok(&client_tx, serde_json::Value::Null);
            }
            AppCall::TermClose { thread: _, term } => {
                self.terms.close(&term);
                self.local_terms.remove(&term);
                reply_ok(&client_tx, serde_json::Value::Null);
            }
            AppCall::ListFolders { machine: _, path } => {
                self.spawn_local_request(id, RunnerRequest::Folders { path }, client_tx);
            }
            AppCall::ClaudeSessions { machine: _ } => {
                self.spawn_local_request(id, RunnerRequest::ClaudeSessions, client_tx);
            }
            AppCall::ListDir { thread, path } => match store.get_thread(thread) {
                Ok(Some(t)) => {
                    let target = resolve_local_path(&t.cwd, &path);
                    self.spawn_local_request(
                        id,
                        RunnerRequest::ListDir { path: target },
                        client_tx,
                    );
                }
                _ => reply_err(&client_tx, "no such thread".into()),
            },
            AppCall::ReadFile { thread, path } => match store.get_thread(thread) {
                Ok(Some(t)) => {
                    let target = resolve_local_path(&t.cwd, &path);
                    self.spawn_local_request(
                        id,
                        RunnerRequest::ReadFile {
                            path: target,
                            max_bytes: 4 << 20,
                        },
                        client_tx,
                    );
                }
                _ => reply_err(&client_tx, "no such thread".into()),
            },
            AppCall::Changes { thread } => match store.get_thread(thread) {
                Ok(Some(t)) => {
                    self.spawn_local_request(id, RunnerRequest::Changes { cwd: t.cwd }, client_tx);
                }
                _ => reply_err(&client_tx, "no such thread".into()),
            },
            AppCall::Git { thread, repo, args } => match store.get_thread(thread) {
                Ok(Some(t)) => {
                    let cwd = match repo.as_deref() {
                        None | Some(".") | Some("") => t.cwd,
                        Some(r) if !r.contains("..") && !r.starts_with('/') => {
                            format!("{}/{r}", t.cwd)
                        }
                        Some(_) => {
                            reply_err(&client_tx, "bad repo name".into());
                            return;
                        }
                    };
                    self.spawn_local_request(id, RunnerRequest::Git { cwd, args }, client_tx);
                }
                _ => reply_err(&client_tx, "no such thread".into()),
            },
            _ => reply_err(
                &client_tx,
                "this action needs the hub to be connected".into(),
            ),
        }
    }

    fn spawn_local_request(
        &self,
        id: u64,
        req: RunnerRequest,
        client_tx: mpsc::UnboundedSender<String>,
    ) {
        let hub_url = self.hub_url.clone();
        let token = self.token.clone();
        let git_token = self.git_token();
        let sync = self.sync.clone();
        tokio::spawn(async move {
            let reply = match files::handle(req, &hub_url, &token, &git_token, sync).await {
                Ok(v) => HubToApp::Reply {
                    id,
                    ok: Some(v),
                    err: None,
                },
                Err(e) => HubToApp::Reply {
                    id,
                    ok: None,
                    err: Some(format!("{e:#}")),
                },
            };
            send_app_msg(&client_tx, &reply);
        });
    }

    fn send_to_session(
        &mut self,
        thread: ThreadId,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
        delivery: Option<String>,
        out: Option<&OutTx>,
    ) -> std::result::Result<bool, (Vec<InputPart>, Option<AgentSettings>)> {
        match self.sessions.get_mut(&thread) {
            Some(s) if s.parking || s.stopping => {
                s.held.push((input, settings, delivery));
                Ok(false)
            }
            Some(s) => {
                s.idle_since = None;
                let _ = s.cmds.send(SessionCmd::Send { input, settings });
                Ok(true)
            }
            None => match self.parked.remove(&thread) {
                Some(mut spec) => {
                    if let Some(settings) = settings {
                        spec.settings = settings;
                    }
                    self.start(spec, Some(input), out);
                    Ok(true)
                }
                None => Err((input, settings)),
            },
        }
    }

    fn park_idle(&mut self) {
        secrets::sweep(&secrets::dir(), secrets::KEPT_FOR);
        let limit = park_after();
        for s in self.sessions.values_mut() {
            if !s.parking && settled(s.background, s.idle_since, limit) {
                s.parking = true;
                let _ = s.cmds.send(SessionCmd::Stop);
            }
        }
    }

    fn cmd(&self, thread: ThreadId, cmd: SessionCmd) {
        if let Some(s) = self.sessions.get(&thread) {
            let _ = s.cmds.send(cmd);
        }
    }

    fn on_agent(&mut self, thread: ThreadId, out: AgentOut, tx: Option<&OutTx>) {
        match out {
            AgentOut::Event(event) if event.is_transient() => {
                if let Event::Status {
                    working, commands, ..
                } = &event
                    && let Some(s) = self.sessions.get_mut(&thread)
                {
                    s.background = (
                        working.unwrap_or(s.background.0),
                        commands.unwrap_or(s.background.1),
                    );
                }
                if let Ok(status) = serde_json::to_value(&event) {
                    let _ = self.local_push.send(HubToApp::Status {
                        thread,
                        status: status.clone(),
                    });
                    if let Some(tx) = tx {
                        tx.send(RunnerMsg::Status { thread, status });
                    }
                }
            }
            AgentOut::Event(event) => {
                let Some(s) = self.sessions.get_mut(&thread) else {
                    return;
                };
                if let Event::Session { session_id, .. } = &event {
                    s.session_id = Some(session_id.clone());
                    if let Some(store) = &self.local_store {
                        let _ = store.update_session(thread, session_id);
                    }
                }
                let turn_done = match &event {
                    Event::TurnCompleted { turn, .. } => Some(turn.clone()),
                    _ => None,
                };
                let seq = s.next_seq;
                s.next_seq += 1;
                let ts = now_ms();
                if let Some(store) = &self.local_store {
                    let _ = store.append_event(thread, seq, ts, &event);
                }
                let _ = self.local_push.send(HubToApp::Events {
                    thread,
                    events: vec![StoredEvent {
                        seq,
                        ts,
                        event: event.clone(),
                    }],
                });
                self.outbox.push(thread, seq, ts, event.clone());
                if let Some(tx) = tx {
                    tx.send(RunnerMsg::Event {
                        thread,
                        seq,
                        ts,
                        event,
                    });
                }
                if let Some(turn) = turn_done {
                    self.sync_thread(thread);
                    self.checkpoint(thread, turn);
                }
            }
            AgentOut::Delta {
                turn,
                item,
                parent,
                delta,
            } => {
                let _ = self.local_push.send(HubToApp::Delta {
                    delta: LiveDelta {
                        thread,
                        turn: turn.clone(),
                        item: item.clone(),
                        parent: parent.clone(),
                        delta: delta.clone(),
                    },
                });
                if let Some(tx) = tx {
                    tx.send(RunnerMsg::Delta {
                        thread,
                        turn,
                        item,
                        parent,
                        delta,
                    });
                }
            }
            AgentOut::Status(status) => {
                if let Some(s) = self.sessions.get_mut(&thread) {
                    s.status = status;
                    s.idle_since = matches!(status, ThreadStatus::Idle | ThreadStatus::Error)
                        .then(std::time::Instant::now);
                }
                if let Some(store) = &self.local_store {
                    let _ = store.update_status(thread, status);
                }
                self.publish_local_thread(thread);
                if let Some(tx) = tx {
                    tx.send(RunnerMsg::ThreadStatus { thread, status });
                }
            }
            AgentOut::Usage(usage) => {
                if let Some(tx) = tx {
                    tx.send(RunnerMsg::AgentUsage { usage });
                }
            }
            AgentOut::Exited { error } => {
                if let Some(e) = &error {
                    tracing::warn!(%thread, "agent exited: {e}");
                }
                let sync_task = self.sync_thread(thread);
                let waiters = self.stop_waiters.remove(&thread).unwrap_or_default();
                if !waiters.is_empty() {
                    if let Some(handle) = sync_task {
                        tokio::spawn(async move {
                            let _ = tokio::time::timeout(Duration::from_secs(8), handle).await;
                            for w in waiters {
                                let _ = w.send(());
                            }
                        });
                    } else {
                        for w in waiters {
                            let _ = w.send(());
                        }
                    }
                }
                let ended = self.sessions.remove(&thread);
                if let Some(s) = ended.filter(|s| {
                    s.restart.is_some() || !s.held.is_empty() || (s.parking && error.is_none())
                }) && self.switch_at.is_none()
                {
                    let mut spec = match s.restart {
                        Some(mut next) => {
                            if next.resume_session.is_none() {
                                next.resume_session = s.session_id;
                            }
                            next.next_seq = next.next_seq.max(s.next_seq);
                            next
                        }
                        None => {
                            let mut spec = s.spec;
                            spec.resume_session = s.session_id;
                            spec.next_seq = s.next_seq;
                            spec.fork_of = None;
                            spec.resume_at = None;
                            spec.moved_from = None;
                            spec
                        }
                    };
                    let mut held = s.held.into_iter();
                    if let Some((input, settings, delivery)) = held.next() {
                        if let Some(settings) = settings {
                            spec.settings = settings;
                        }
                        let out = OutTx(self.bg_tx.clone());
                        self.start(spec, Some(input), Some(&out));
                        self.took(delivery, true, tx);
                        for (input, settings, delivery) in held {
                            self.cmd(thread, SessionCmd::Send { input, settings });
                            self.took(delivery, true, tx);
                        }
                        return;
                    }
                    self.parked.insert(thread, spec);
                }
                if let Some(tx) = tx {
                    tx.send(RunnerMsg::ThreadEnded { thread, error });
                } else {
                    self.ended_while_offline.insert(thread, error);
                }
            }
        }
    }
}

fn resolve_local_path(cwd: &str, path: &str) -> String {
    if path.is_empty() || path == "." {
        cwd.to_string()
    } else if path.starts_with('/') || path.starts_with("~/") || path == "~" {
        path.to_string()
    } else {
        format!("{}/{path}", cwd.trim_end_matches('/'))
    }
}

fn local_title_from(input: &[InputPart]) -> String {
    let text = input
        .iter()
        .find_map(|p| match p {
            InputPart::Text { text } => {
                let t = text.trim();
                (!t.is_empty()).then_some(t)
            }
            _ => None,
        })
        .unwrap_or("Local thread");
    let first_line = text.lines().next().unwrap_or("Local thread").trim();
    let short: String = first_line.chars().take(60).collect();
    if short.is_empty() {
        "Local thread".into()
    } else {
        short
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_with_background_work_never_counts_as_settled() {
        let long_ago = std::time::Instant::now() - Duration::from_secs(3600);
        let wait = Duration::from_secs(120);
        assert!(settled((0, 0), Some(long_ago), wait));
        assert!(
            !settled((0, 1), Some(long_ago), wait),
            "a background command"
        );
        assert!(!settled((1, 0), Some(long_ago), wait), "a background agent");
        assert!(!settled((0, 0), Some(std::time::Instant::now()), wait));
        assert!(!settled((0, 0), None, wait));
    }

    fn test_runner(dir: &std::path::Path) -> Runner {
        let (agent_tx, _) = mpsc::unbounded_channel();
        let (hub_tx, _) = mpsc::unbounded_channel();
        let (bg_tx, _) = mpsc::unbounded_channel();
        let (local_push, _) = broadcast::channel(16);
        Runner {
            sessions: HashMap::new(),
            outbox: Outbox::default(),
            ended_while_offline: HashMap::new(),
            stop_waiters: HashMap::new(),
            agent_tx,
            hub_tx,
            calls: calls::Calls::default(),
            sync: None,
            hub_url: String::new(),
            token: String::new(),
            git_token: None,
            git_proxy: None,
            agents: Default::default(),
            keep_agents: false,
            managed: false,
            agents_job: None,
            agents_at: None,
            terms: term::Terms::default(),
            bg_tx,
            parked: HashMap::new(),
            own_build: None,
            newer: None,
            fetching: None,
            fetched: None,
            switch_at: None,
            switch_soon: false,
            took: Default::default(),
            connected: None,
            hub_up: false,
            local_store: Some(LocalStore::open(&dir.join("local.db")).unwrap()),
            local_push,
            local_terms: HashMap::new(),
        }
    }

    fn closing_session(thread: ThreadId, cmds: mpsc::UnboundedSender<SessionCmd>) -> Session {
        let spec = StartSpec {
            thread,
            agent: AgentKind::Claude,
            cwd: "~".into(),
            extra_dirs: vec![],
            resume_session: None,
            settings: AgentSettings::default(),
            next_seq: 1,
            tools: vec![],
            repos: vec![],
            agent_env: vec![],
            moved_from: None,
            fork_of: None,
            resume_at: None,
            context: None,
        };
        Session {
            cmds,
            status: ThreadStatus::Idle,
            next_seq: 1,
            agent: AgentKind::Claude,
            cwd: PathBuf::from("/"),
            session_id: Some("s1".into()),
            baseline: Default::default(),
            spec,
            idle_since: None,
            background: (0, 0),
            parking: true,
            stopping: false,
            held: vec![],
            restart: None,
        }
    }

    #[tokio::test]
    async fn a_desktop_message_for_a_session_being_parked_waits_for_its_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = test_runner(dir.path());
        let thread = new_id();
        let (cmds, mut sent) = mpsc::unbounded_channel();
        r.sessions.insert(thread, closing_session(thread, cmds));
        r.switch_at = Some(tokio::time::Instant::now() + Duration::from_secs(2));
        let (client_tx, mut replies) = mpsc::unbounded_channel();
        r.handle_local_call(
            7,
            AppCall::Send {
                thread,
                input: vec![InputPart::Text {
                    text: "hello".into(),
                }],
                settings: None,
                queue: false,
                client_id: None,
            },
            client_tx,
            Default::default(),
            None,
        );
        assert!(
            sent.try_recv().is_err(),
            "the message went to a session that is shutting down"
        );
        assert_eq!(
            r.sessions[&thread].held.len(),
            1,
            "the message wasn't kept for the restart"
        );
        assert!(
            r.switch_at.is_none(),
            "a runner update would still drop the kept message"
        );
        let reply: HubToApp = serde_json::from_str(&replies.try_recv().unwrap()).unwrap();
        assert!(matches!(
            reply,
            HubToApp::Reply {
                id: 7,
                err: None,
                ..
            }
        ));
    }

    #[test]
    fn tls_prefers_hybrid_post_quantum_key_exchange() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let provider = rustls::crypto::CryptoProvider::get_default().unwrap();
        assert_eq!(
            provider.kx_groups.first().map(|g| g.name()),
            Some(rustls::NamedGroup::X25519MLKEM768)
        );
    }
}
