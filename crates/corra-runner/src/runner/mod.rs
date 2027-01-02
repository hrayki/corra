mod commands;
mod desktop;
mod fit;
mod hub;
mod link;
mod linked;
mod log;
mod machine;
mod offline;
mod outgoing;
mod sessions;
mod upgrade;

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use corra_proto::app::HubToApp;
use corra_proto::mcp::McpError;
use corra_proto::runner::RunnerMsg;
use corra_proto::*;
use tokio::sync::{mpsc, oneshot};

use crate::agents::mcp::McpAsk;
use crate::agents::{AgentOut, HubCall, SessionCmd};
use crate::local::socket::LocalCommand;
use crate::{agent_token, calls, local, phone, sync, term, tunnel};
use log::EventLog;
use upgrade::{AgentWatch, Upgrade};

pub const FIRST_RETRY: Duration = Duration::from_millis(500);

pub struct Options {
    pub hub: String,
    pub token: String,
    pub sync: bool,
    pub update: bool,
    pub local_socket: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub first_retry: Duration,
    pub managed: bool,
}

#[derive(Clone)]
struct OutTx(mpsc::UnboundedSender<term::OutItem>);

impl OutTx {
    fn send(&self, msg: RunnerMsg) {
        self.send_item((msg, None));
    }

    fn send_item(&self, item: term::OutItem) {
        if self.0.send(item).is_err() {
            tracing::debug!("the hub connection closed before a message went out");
        }
    }
}

#[derive(Clone)]
struct HeldPrompt {
    id: String,
    spec: Option<StartSpec>,
    input: Vec<InputPart>,
    settings: Option<AgentSettings>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ending {
    Parking,
    Restarting,
    Asked,
}

struct Session {
    cmds: mpsc::UnboundedSender<SessionCmd>,
    status: ThreadStatus,
    next_seq: i64,
    agent: AgentKind,
    cwd: PathBuf,
    session_id: Option<String>,
    baseline: crate::git::Baseline,
    spec: StartSpec,
    idle_since: Option<std::time::Instant>,
    background: (u32, u32),
    ending: Option<Ending>,
    interrupting: bool,
    pending: std::collections::VecDeque<(i64, AgentOut)>,
    persist_attempts: u8,
    told_disk_full: bool,
    held: Vec<HeldPrompt>,
    handed: Vec<HeldPrompt>,
    returning: Vec<HeldPrompt>,
    turn: Option<String>,
    restart: Option<StartSpec>,
    version: Option<String>,
}

impl Session {
    fn busy(&self) -> bool {
        !self.pending.is_empty()
            || !self.held.is_empty()
            || !self.handed.is_empty()
            || matches!(
                self.status,
                ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
            )
    }
}

fn settled(
    background: (u32, u32),
    idle_since: Option<std::time::Instant>,
    after: Duration,
) -> bool {
    background == (0, 0) && idle_since.is_some_and(|t| t.elapsed() >= after)
}

fn tell(cmds: &mpsc::UnboundedSender<SessionCmd>, cmd: SessionCmd) {
    if cmds.send(cmd).is_err() {
        tracing::debug!("a session ended before it got a command");
    }
}

struct Channels {
    agent: mpsc::UnboundedReceiver<(ThreadId, AgentOut)>,
    hub: mpsc::UnboundedReceiver<HubCall>,
    mcp: mpsc::UnboundedReceiver<McpAsk>,
    tokens: mpsc::UnboundedReceiver<agent_token::Ask>,
    bg: mpsc::UnboundedReceiver<term::OutItem>,
    phone: mpsc::UnboundedReceiver<RunnerMsg>,
    local: mpsc::UnboundedReceiver<LocalCommand>,
    sent: mpsc::UnboundedReceiver<outgoing::Done>,
    links: mpsc::UnboundedReceiver<link::LinkEvent>,
}

enum Input {
    Agent(ThreadId, AgentOut),
    Local(LocalCommand),
    Call(HubCall),
    Mcp(McpAsk),
    Token(agent_token::Ask),
    Term(term::OutItem),
    Phone(RunnerMsg),
    Sent(outgoing::Done),
    Link(link::LinkEvent),
}

impl Channels {
    async fn next(&mut self) -> Input {
        tokio::select! {
            Some((thread, out)) = self.agent.recv() => Input::Agent(thread, out),
            Some(cmd) = self.local.recv() => Input::Local(cmd),
            Some(call) = self.hub.recv() => Input::Call(call),
            Some(ask) = self.mcp.recv() => Input::Mcp(ask),
            Some(ask) = self.tokens.recv() => Input::Token(ask),
            Some(item) = self.bg.recv() => Input::Term(item),
            Some(msg) = self.phone.recv() => Input::Phone(msg),
            Some(done) = self.sent.recv() => Input::Sent(done),
            Some(event) = self.links.recv() => Input::Link(event),
            else => std::future::pending().await,
        }
    }
}

struct Inbox {
    channels: Channels,
    sync_tick: tokio::time::Interval,
}

type SavesWaiting = Arc<Mutex<HashMap<(ThreadId, String), tokio::sync::watch::Receiver<bool>>>>;

struct Runner {
    sessions: HashMap<ThreadId, Session>,
    ended_while_offline: HashMap<ThreadId, Option<String>>,
    stop_waiters: HashMap<ThreadId, Vec<oneshot::Sender<()>>>,
    agent_tx: mpsc::UnboundedSender<(ThreadId, AgentOut)>,
    hub_tx: mpsc::UnboundedSender<HubCall>,
    mcp_tx: mpsc::UnboundedSender<McpAsk>,
    calls: calls::Calls,
    tokens: agent_token::Pending,
    token_client: agent_token::Client,
    sync: Option<sync::SyncRef>,
    hub_url: String,
    first_retry: Duration,
    hub_token: String,
    agents: AgentWatch,
    terms: term::Terms,
    phone: phone::Phone,
    tunnels: tunnel::Tunnels,
    bg_tx: mpsc::UnboundedSender<term::OutItem>,
    parked: HashMap<ThreadId, StartSpec>,
    upgrade: Upgrade,
    hub_up: bool,
    log: EventLog,
    copy: Option<crate::copy::Sync>,
    linked: HashMap<u64, linked::Linked>,
    link_tx: mpsc::UnboundedSender<link::LinkEvent>,
    unsaved: Arc<Mutex<HashSet<ThreadId>>>,
    saves: Arc<tokio::sync::Semaphore>,
    saves_waiting: SavesWaiting,
    hub_counts_saves: Arc<std::sync::atomic::AtomicBool>,
    fresh: bool,
    outgoing: outgoing::Outgoing,
    handed: HashSet<String>,
}

const SAVE_BYTES: u64 = 160 << 20;

fn phone_parts() -> (
    phone::Phone,
    tunnel::Tunnels,
    mpsc::UnboundedReceiver<RunnerMsg>,
) {
    let (phone_tx, phone_rx) = mpsc::unbounded_channel::<RunnerMsg>();
    let tunnels = tunnel::Tunnels::new(phone_tx.clone());
    let phone = phone::Phone::new(phone_tx, tunnels.clone(), phone::SCREEN_POLL);
    (phone, tunnels, phone_rx)
}

fn install_tls_provider() {
    if rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .is_err()
    {
        tracing::debug!("a TLS provider was already installed");
    }
}

fn keep_images_and_uploads_private() {
    for dir in [crate::paths::shelf_dir(), crate::paths::uploads_dir()] {
        if let Err(e) = corra_host::private::dir(&dir) {
            tracing::warn!(
                "couldn't keep {} from other users of this computer: {e}",
                dir.display()
            );
        }
    }
}

pub async fn run(cli: Options) -> Result<()> {
    install_tls_provider();
    keep_images_and_uploads_private();
    if cli.managed {
        crate::agents::came_with::note();
    }
    let has_hub = !cli.hub.trim().is_empty();
    let (agent_tx, agent_rx) = mpsc::unbounded_channel();
    let (hub_tx, hub_rx) = mpsc::unbounded_channel::<HubCall>();
    let (mcp_tx, mcp_rx) = mpsc::unbounded_channel::<McpAsk>();
    let (bg_tx, bg_rx) = mpsc::unbounded_channel::<term::OutItem>();
    let (local_cmd_tx, local_rx) = mpsc::unbounded_channel::<LocalCommand>();
    let (token_tx, token_rx) = mpsc::unbounded_channel::<agent_token::Ask>();
    let token_client = agent_token::Client::new(token_tx);
    let (link_tx, link_rx) = mpsc::unbounded_channel::<link::LinkEvent>();
    let (sent_tx, sent_rx) = mpsc::unbounded_channel::<outgoing::Done>();
    let (phone, tunnels, phone_rx) = phone_parts();
    let transfers = crate::transfers().clone();
    let blob_sender = has_hub.then(|| {
        crate::images::upload::Sender::new(
            &cli.hub,
            &cli.token,
            crate::images::Shelf::here(),
            transfers.clone(),
        )
    });
    let log = EventLog::open(
        cli.data_dir.as_deref(),
        cli.local_socket.is_some(),
        crate::copy::hubs::Hub::of(&cli.hub, &cli.token),
    )?;
    let copy = open_copy(&log)?;
    #[cfg(unix)]
    let _local_server = serve_app(cli.local_socket.as_deref(), local_cmd_tx)?;
    let mut runner = Runner {
        sessions: HashMap::new(),
        ended_while_offline: ended_before_start(&log),
        stop_waiters: HashMap::new(),
        agent_tx,
        hub_tx,
        mcp_tx,
        calls: calls::Calls::default(),
        tokens: agent_token::Pending::default(),
        token_client,
        sync: (cli.sync && has_hub).then(|| sync::Syncer::new(&cli.hub, &cli.token, transfers)),
        hub_url: cli.hub.clone(),
        first_retry: cli.first_retry,
        hub_token: cli.token.clone(),
        agents: AgentWatch::new(cli.update),
        terms: term::Terms::default(),
        phone,
        tunnels,
        bg_tx,
        parked: HashMap::new(),
        upgrade: Upgrade::new(cli.update),
        hub_up: false,
        log,
        copy,
        linked: HashMap::new(),
        link_tx,
        unsaved: Arc::default(),
        saves: Arc::new(tokio::sync::Semaphore::new(crate::HOST.jobs(SAVE_BYTES))),
        saves_waiting: Default::default(),
        hub_counts_saves: Arc::default(),
        fresh: true,
        outgoing: outgoing::Outgoing::new(blob_sender, sent_tx),
        handed: HashSet::new(),
    };
    let mut inbox = Inbox {
        channels: Channels {
            agent: agent_rx,
            hub: hub_rx,
            mcp: mcp_rx,
            tokens: token_rx,
            bg: bg_rx,
            phone: phone_rx,
            local: local_rx,
            sent: sent_rx,
            links: link_rx,
        },
        sync_tick: tokio::time::interval(Duration::from_secs(120)),
    };
    if has_hub {
        runner.keep_connected(&mut inbox).await
    } else {
        runner
            .offline(
                std::future::pending::<()>(),
                &mut inbox,
                "running in local-only mode",
            )
            .await;
        Ok(())
    }
}

fn open_copy(log: &EventLog) -> Result<Option<crate::copy::Sync>> {
    Ok(log
        .copy()
        .map(|copy| crate::copy::Sync::with_copy(copy.clone())))
}

pub(super) fn sync_local_thread_msg(thread: &Thread) -> RunnerMsg {
    RunnerMsg::SyncLocalThread {
        thread: thread.id,
        project: Some(thread.project),
        title: thread.title.clone(),
        agent: thread.agent,
        cwd: thread.cwd.clone(),
        settings: thread.settings.clone(),
        session_id: thread.session_id.clone(),
        created_at: thread.created_at,
        updated_at: thread.updated_at,
        pinned_at: thread.pinned_at,
        settled_at: thread.settled_at,
        hidden_at: thread.hidden_at,
    }
}

fn ended_before_start(log: &EventLog) -> HashMap<ThreadId, Option<String>> {
    log.pending()
        .into_iter()
        .map(|(thread, _)| (thread, None))
        .collect()
}

#[cfg(unix)]
fn serve_app(
    path: Option<&std::path::Path>,
    cmds: mpsc::UnboundedSender<LocalCommand>,
) -> Result<Option<tokio::task::JoinHandle<()>>> {
    let Some(path) = path else {
        return Ok(None);
    };
    let handle = local::socket::spawn(path.to_path_buf(), cmds)?;
    tracing::info!("local daemon socket listening on {}", path.display());
    Ok(Some(handle))
}

impl Runner {
    async fn offline<T>(
        &mut self,
        until: impl Future<Output = T>,
        inbox: &mut Inbox,
        why: &str,
    ) -> T {
        tokio::pin!(until);
        loop {
            tokio::select! {
                r = &mut until => return r,
                input = inbox.channels.next() => {
                    if let Some(c) = self.take(input, None)
                        && c.reply.send(Err(why.into())).is_err()
                    {
                        tracing::debug!("a tool call's session ended before its answer");
                    }
                }
            }
        }
    }

    fn take(&mut self, input: Input, live: Option<&OutTx>) -> Option<HubCall> {
        match input {
            Input::Agent(thread, out) => self.on_agent(thread, out, live),
            Input::Local(cmd) => self.on_local(cmd, live),
            Input::Term(item) => {
                self.forward_local_term(&item.0);
                if let Some(out) = live {
                    out.send_item(item);
                }
            }
            Input::Phone(msg) => {
                if let Some(out) = live {
                    out.send(msg);
                } else if let RunnerMsg::TunnelOpen { id, .. } = msg {
                    self.tunnels.close(&id);
                }
            }
            Input::Call(call) => return Some(call),
            Input::Mcp(ask) => self.ask_server(ask, live),
            Input::Sent((thread, sent)) => self.on_sent(thread, sent, live),
            Input::Link(event) => self.on_link_event(event, live),
            Input::Token(ask) => match live {
                Some(out) => {
                    let id = self.tokens.add(ask.reply);
                    out.send(RunnerMsg::AgentToken {
                        id,
                        agent: ask.agent,
                        force_refresh: ask.force_refresh,
                        account: ask.account,
                    });
                }
                None => {
                    if ask.reply.send(Err(calls::LOST.into())).is_err() {
                        tracing::debug!("an agent stopped waiting for its token");
                    }
                }
            },
        }
        None
    }

    fn ask_server(&mut self, ask: McpAsk, live: Option<&OutTx>) {
        let call = match ask {
            McpAsk::Call(call) => call,
            McpAsk::Cancel(key) => {
                let id = self.calls.cancel_mcp(key);
                if let (Some(id), Some(out)) = (id, live) {
                    out.send(RunnerMsg::McpCancel { id });
                }
                return;
            }
        };
        let Some(out) = live else {
            let away = McpError::new(
                McpError::REFUSED,
                "Corra's hub, which reaches it, can't be reached right now",
            );
            if call.reply.send(Err(away)).is_err() {
                tracing::debug!("a call's session ended before its answer");
            }
            return;
        };
        let (thread, turn, server) = (call.thread, call.turn.clone(), call.server.clone());
        let (method, params) = (call.method.clone(), call.params.clone());
        out.send(RunnerMsg::McpCall {
            id: self.calls.add_mcp(call),
            thread,
            turn,
            server,
            method,
            params,
        });
    }

    fn push(&self, msg: HubToApp) {
        if !self.linked.is_empty() {
            self.push_linked(&msg);
        }
    }

    fn publish_local_thread(&self, thread: ThreadId) {
        if let Some(t) = self
            .log
            .copy()
            .and_then(|copy| copy.thread(thread).ok().flatten())
        {
            let t = self.offline_thread(t);
            self.push(HubToApp::Thread { thread: t });
        }
    }
}

#[cfg(test)]
mod tests;
