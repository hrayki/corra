use std::collections::HashSet;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow};
use corra_proto::runner::{
    AgentLaunch, CopiedEvent, CopyItem, GhSignIn, HUB_PING_INTERVAL, HubMsg, MAX_MESSAGE,
    RunnerMsg, RunnerRequest, RunnerUpdateReply, RunningThread,
};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

use super::commands::Send;
use super::machine::machine_info_with_cache;
use super::{Ending, Inbox, OutTx, Runner, tell};
use crate::agents::SessionCmd;
use crate::agents::updates::Ask;
use crate::{agents, files};
use corra_proto::reply::{FoundSession, TermOpened, TermScreen};

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const REPLAY_BATCH: usize = 256;
const UNREACHABLE: &str = "Corra's hub is unreachable right now";
const HUB_SILENCE_MARGIN: Duration = HUB_PING_INTERVAL;

const LOOK_AT_CLOCKS: Duration = Duration::from_secs(1);
const FROZEN_FOR: Duration = Duration::from_secs(1);

const UNKNOWN_REQUEST: &str =
    "The machine's runner doesn't know how to do that. Update it and try again.";

#[derive(serde::Deserialize)]
struct Asked {
    id: u64,
    #[serde(rename = "body")]
    _body: serde::de::IgnoredAny,
}

pub(super) struct Clocks {
    pub(super) wall: SystemTime,
    pub(super) steady: Instant,
}

impl Clocks {
    fn now() -> Clocks {
        Clocks {
            wall: SystemTime::now(),
            steady: Instant::now(),
        }
    }

    pub(super) fn frozen_until(&mut self, now: Clocks) -> bool {
        let wall = now.wall.duration_since(self.wall).unwrap_or_default();
        let steady = now.steady.duration_since(self.steady);
        *self = now;
        wall > steady + FROZEN_FOR
    }
}

#[derive(Debug)]
struct Refused;

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the hub doesn't know this machine any more. Pair it again from the hub, or stop its runner with: corra-runner unpair")
    }
}

impl std::error::Error for Refused {}

const REFUSED_RETRY: Duration = Duration::from_secs(300);

enum Served {
    Refused,
    Never,
    Lost,
    Frozen,
}

pub(super) enum Frame {
    Welcomed,
    Ended(Result<()>),
    Handled,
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

async fn connect(url: &str, token: &str) -> Result<Ws> {
    let mut req = url.into_client_request()?;
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse()?);
    let (ws, _) = match tokio::time::timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async_tls_with_config(
            req,
            Some(
                WebSocketConfig::default()
                    .max_message_size(Some(MAX_MESSAGE))
                    .max_frame_size(Some(MAX_MESSAGE)),
            ),
            true,
            Some(crate::tls::hub_ws_connector()),
        ),
    )
    .await
    .map_err(|_| anyhow!("timed out"))?
    {
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) if r.status().as_u16() == 401 => {
            return Err(Refused.into());
        }
        other => other?,
    };
    Ok(ws)
}

fn reply<T: serde::Serialize>(out: &OutTx, id: u64, result: Result<T, String>) {
    let (ok, err) = match result.and_then(|v| serde_json::to_value(v).map_err(|e| e.to_string())) {
        Ok(v) => (Some(v), None),
        Err(e) => (None, Some(e)),
    };
    out.send(RunnerMsg::Reply { id, ok, err });
}

impl Runner {
    pub(super) async fn keep_connected(&mut self, inbox: &mut Inbox) -> Result<()> {
        let url = runner_url(&self.hub_url);
        let token = self.hub_token.clone();
        let mut backoff = self.first_retry;
        loop {
            let connected = self
                .offline(connect(&url, &token), inbox, UNREACHABLE)
                .await;
            match self.session_with(connected, &url, inbox).await {
                Served::Refused => backoff = REFUSED_RETRY,
                Served::Never => {}
                Served::Lost => backoff = self.first_retry,
                Served::Frozen => {
                    backoff = self.first_retry;
                    continue;
                }
            }
            self.offline(tokio::time::sleep(backoff), inbox, UNREACHABLE)
                .await;
            backoff = (backoff * 2).min(Duration::from_secs(15));
        }
    }

    async fn session_with(
        &mut self,
        connected: Result<Ws>,
        url: &str,
        inbox: &mut Inbox,
    ) -> Served {
        let ws = match connected {
            Ok(ws) => ws,
            Err(e) if e.is::<Refused>() => {
                tracing::warn!("{e}");
                crate::access::keep_only(&crate::access::dir(), &[]);
                return Served::Refused;
            }
            Err(e) => {
                tracing::warn!("can't reach the hub: {e:#}");
                return Served::Never;
            }
        };
        tracing::info!("connected to {url}");
        let served = match self.serve(ws, inbox).await {
            Ok(served) => served,
            Err(e) => {
                tracing::warn!("connection lost: {e:#}");
                Served::Lost
            }
        };
        self.leave_connection();
        served
    }

    pub(super) fn leave_connection(&mut self) {
        if let Some(copy) = &mut self.copy {
            copy.disconnected();
        }
        self.tunnels.close_all();
        self.set_connected(false);
    }

    async fn hello(&mut self) -> Result<RunnerMsg> {
        let cached = self.agents.known();
        let own_build = self.upgrade.own_build().or_else(crate::update::own_build);
        let info = tokio::task::spawn_blocking(move || {
            let fresh = cached.is_none();
            let mut info = machine_info_with_cache(cached, own_build);
            if fresh {
                let places = agents::updates::Places::here(false);
                let record = agents::updates::Record::load(&places);
                info.agents = agents::updates::recall(info.agents, &record);
            }
            info
        })
        .await
        .map_err(|e| anyhow!("machine info failed: {e}"))?;
        self.agents.set_known(info.agents.clone());
        Ok(RunnerMsg::Hello {
            protocol: PROTOCOL_VERSION,
            info,
            threads: self.hello_threads(),
            waiting: self.calls.waiting(),
            unsaved: self.unsaved.lock().unwrap().iter().copied().collect(),
            fresh: self.fresh,
            copy: self.copy.is_some(),
            terms: self.terms.ids(),
        })
    }

    async fn serve(&mut self, ws: Ws, inbox: &mut Inbox) -> Result<Served> {
        let (mut sink, mut stream) = ws.split();
        let hello = self.hello().await?;
        sink.send(Message::Text(serde_json::to_string(&hello)?.into()))
            .await?;
        let (raw_tx, mut out_rx) = mpsc::unbounded_channel::<crate::term::OutItem>();
        let out = OutTx(raw_tx);
        let writer = tokio::spawn(async move {
            while let Some((msg, _permit)) = out_rx.recv().await {
                let Some(text) = super::fit::fitting(msg) else {
                    continue;
                };
                if sink.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
        });
        let mut welcomed = false;
        let mut last_frame = tokio::time::Instant::now();
        let mut clocks = Clocks::now();
        let mut look = tokio::time::interval(LOOK_AT_CLOCKS);
        let result = loop {
            let live = welcomed.then_some(&out);
            let (switch_at, agents_due) = (self.upgrade.switch_at(), self.agents.due());
            tokio::select! {
                frame = stream.next() => {
                    last_frame = tokio::time::Instant::now();
                    match self.on_frame(frame, &out) {
                        Frame::Welcomed => welcomed = true,
                        Frame::Ended(r) => break r.map(|()| Served::Lost),
                        Frame::Handled => {}
                    }
                }
                _ = tokio::time::sleep_until(last_frame + HUB_PING_INTERVAL + HUB_SILENCE_MARGIN) => {
                    break Err(anyhow!("the hub sent nothing for too long"));
                }
                _ = look.tick() => {
                    if clocks.frozen_until(Clocks::now()) {
                        tracing::info!("this machine was asleep, so its old connection to the hub is dropped");
                        break Ok(Served::Frozen);
                    }
                }
                input = inbox.channels.next() => {
                    if let Some(c) = self.take(input, live) {
                        let id = self.calls.add(c.thread, c.reply);
                        out.send(RunnerMsg::Call { id, thread: c.thread, turn: c.turn, action: c.action, input: c.input });
                    }
                }
                _ = inbox.sync_tick.tick() => self.tick(live),
                fetched = self.upgrade.fetched_next(), if self.upgrade.fetching() => {
                    if self.upgrade.landed(fetched) {
                        self.update();
                    }
                }
                _ = Self::at(switch_at), if switch_at.is_some() => self.switch(),
                _ = Self::at(agents_due), if agents_due.is_some() => {
                    self.agents.ran();
                    self.keep_agents_current();
                }
            }
            if writer.is_finished() {
                break Err(anyhow!("writer stopped"));
            }
        };
        writer.abort();
        if let Some(copy) = &self.copy {
            copy.set_forwarder(None);
        }
        self.calls.disconnected();
        self.tokens.disconnected();
        result
    }

    pub(super) fn on_frame(
        &mut self,
        frame: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
        out: &OutTx,
    ) -> Frame {
        let text = match frame {
            None | Some(Ok(Message::Close(_))) => return Frame::Ended(Ok(())),
            Some(Err(e)) => return Frame::Ended(Err(e.into())),
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(
                Message::Binary(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_),
            )) => return Frame::Handled,
        };
        match serde_json::from_str::<HubMsg>(&text) {
            Ok(msg @ HubMsg::Welcome { .. }) => {
                if let HubMsg::Welcome { github, access, .. } = &msg {
                    if let Some(files) = access {
                        crate::access::keep_only(&crate::access::dir(), files);
                    }
                    apply_gh(github.clone().unwrap_or(GhSignIn::Withheld {
                        why: crate::gh::NOT_GIVEN.into(),
                    }));
                }
                self.on_welcome(msg, out);
                Frame::Welcomed
            }
            Ok(msg) => {
                self.on_hub(msg, out);
                Frame::Handled
            }
            Err(e) => {
                tracing::warn!("bad hub message: {e}");
                if let Ok(asked) = serde_json::from_str::<Asked>(&text) {
                    reply(out, asked.id, Err::<(), _>(UNKNOWN_REQUEST.into()));
                }
                Frame::Handled
            }
        }
    }

    async fn at(when: Option<tokio::time::Instant>) {
        if let Some(when) = when {
            tokio::time::sleep_until(when).await;
        }
    }

    fn tick(&mut self, out: Option<&OutTx>) {
        let busy: Vec<ThreadId> = self
            .sessions
            .iter()
            .filter(|(_, s)| matches!(s.status, ThreadStatus::Running | ThreadStatus::Waiting))
            .map(|(id, _)| *id)
            .collect();
        for t in busy {
            self.sync_thread(t);
        }
        if let Some(out) = out {
            for (id, s) in &self.sessions {
                out.send(RunnerMsg::ThreadStatus {
                    thread: *id,
                    status: s.status,
                });
            }
        }
        self.park_idle(out);
        self.update();
        if out.is_some() {
            self.keep_agents_current();
        }
    }

    pub(super) fn on_welcome(&mut self, msg: HubMsg, out: &OutTx) {
        let HubMsg::Welcome {
            machine,
            acks,
            runner: build,
            git_token,
            managed,
            api,
            ..
        } = msg
        else {
            return;
        };
        self.hub_counts_saves
            .store(api.is_some(), std::sync::atomic::Ordering::Relaxed);
        let hub_api = api.unwrap_or(RELEASED_RUNNER_API);
        self.git_token = git_token;
        *self.git_cred.write().unwrap() = self.git_token();
        self.agents.welcomed(managed);
        if managed && agents::came_with::note() && self.agents.keeps() {
            self.update_agents(Ask::Hourly);
        }
        tokio::task::spawn_blocking(move || {
            crate::cleanup::once(managed);
            if managed {
                crate::git::name_the_agent();
            }
        });
        self.log.set_machine_id(machine);
        self.upgrade.offered(build);
        for (t, s) in acks {
            self.log.acked(t, s);
        }
        self.maybe_flush_linked_resets();
        self.replay(out);
        if hub_api >= RUNNER_API
            && let Some(copy) = &mut self.copy
        {
            match copy.welcome(machine) {
                Ok(msgs) => {
                    for msg in msgs {
                        out.send(msg);
                    }
                }
                Err(e) => tracing::warn!("couldn't start the copy's sync: {e:#}"),
            }
        }
        let ended: Vec<(ThreadId, Option<String>)> = self
            .ended_while_offline
            .drain()
            .filter(|(id, _)| !self.sessions.contains_key(id))
            .collect();
        for (thread, error) in ended {
            out.send(RunnerMsg::ThreadEnded { thread, error });
        }
        self.calls.welcomed();
        self.set_connected(true);
        if hub_api >= RUNNER_API
            && let Some(copy) = &self.copy
        {
            let sender = out.clone();
            copy.set_forwarder(Some(Box::new(move |msg| sender.send(msg))));
        }
    }

    fn replay(&mut self, out: &OutTx) {
        for t in self.log.unsent_threads() {
            let t = self.offline_thread(t);
            out.send(super::sync_local_thread_msg(&t));
        }
        self.outgoing.reconnected();
        let mut cursor = crate::local::queue::QueueCursor::default();
        loop {
            let page = match self.log.unsent_batch(&cursor, REPLAY_BATCH) {
                Ok(page) => page,
                Err(e) => {
                    tracing::warn!("couldn't read the events the hub doesn't have yet: {e:#}");
                    break;
                }
            };
            let fetched = page.fetched;
            cursor = page.cursor;
            for (thread, seq, ts, event) in page.rows {
                self.send_event(thread, seq, ts, event, out);
            }
            if fetched < REPLAY_BATCH {
                break;
            }
        }
        for (id, s) in &self.sessions {
            out.send(RunnerMsg::ThreadStatus {
                thread: *id,
                status: s.status,
            });
        }
    }

    pub(super) fn hello_threads(&self) -> Vec<RunningThread> {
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
        let pending = self.log.pending();
        let ended = self.ended_while_offline.keys().map(|t| (*t, 0));
        for (thread, last_seq) in pending.into_iter().chain(ended) {
            if seen.insert(thread) {
                threads.push(RunningThread {
                    thread,
                    last_seq,
                    status: ThreadStatus::Idle,
                    agents: Some(0),
                    commands: Some(0),
                });
            }
        }
        threads
    }

    pub(super) fn on_hub(&mut self, msg: HubMsg, out: &OutTx) {
        match msg {
            HubMsg::Welcome { .. } => {}
            HubMsg::Shared { shared } => self.log.keep_shared(&shared),
            HubMsg::Ack {
                thread,
                seq,
                hub_seq,
            } => self.on_ack(thread, seq, hub_seq),
            HubMsg::SaveSessions { sessions } => {
                self.fresh = false;
                for s in sessions {
                    self.save_session(
                        s.thread,
                        s.agent,
                        &files::expand(&s.cwd),
                        &s.session_id,
                        true,
                    );
                }
            }
            HubMsg::Prompt {
                spec,
                input,
                delivery,
            } => {
                self.send(
                    Send {
                        thread: spec.thread,
                        id: delivery,
                        settings: Some(spec.settings.clone()),
                        spec: Some(*spec),
                        input,
                    },
                    Some(out),
                );
            }
            HubMsg::Interrupt { thread, turn } => {
                self.interrupt(thread, turn.as_deref(), Some(out));
            }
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
                self.change_settings(thread, settings);
            }
            HubMsg::Stop { thread } => self.stop(thread),
            HubMsg::CleanupUploads { thread } => {
                tokio::spawn(files::cleanup_uploads(thread));
            }
            HubMsg::TermInput { term, data } => self.terms.input(&term, &data),
            HubMsg::TermResize { term, cols, rows } => self.terms.resize(&term, cols, rows),
            HubMsg::TermClose { term } => self.terms.close(&term),
            HubMsg::PhoneInput { input } => self.phone.send(input),
            HubMsg::PhoneStop => self.phone.stop(),
            HubMsg::TunnelOpen { id, port } => self.tunnels.open(id, port),
            HubMsg::TunnelData { id, data } => self.tunnels.data(&id, &data),
            HubMsg::TunnelTook { id, bytes } => self.tunnels.took(&id, bytes),
            HubMsg::TunnelClose { id } => self.tunnels.close(&id),
            HubMsg::Request { id, body } => self.on_request(id, body, out),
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
            HubMsg::AgentToken {
                id,
                token,
                error,
                account_id,
                plan_type,
            } => self.on_agent_token(id, token, error, account_id, plan_type),
            HubMsg::Github { sign_in } => apply_gh(sign_in),
            HubMsg::Pulled { items, last, more } => self.on_pulled(items, last, more, out),
            HubMsg::Fetched {
                thread,
                start,
                events,
                last_seq,
                more,
            } => self.on_fetched(thread, start, events, last_seq, more, out),
            HubMsg::Changed { n } => self.on_changed(n, out),
            HubMsg::ChangeDone { id, error } => self.on_change_done(id, error),
        }
    }

    fn on_agent_token(
        &mut self,
        id: u64,
        token: Option<String>,
        error: Option<String>,
        account_id: Option<String>,
        plan_type: Option<String>,
    ) {
        self.tokens.finish(
            id,
            match token {
                Some(token) => Ok(crate::agent_token::AgentCredentials {
                    token,
                    account_id,
                    plan_type,
                }),
                None => Err(error.unwrap_or_else(|| "the hub gave no token".into())),
            },
        );
    }

    fn send_copy_msgs(&self, msgs: Vec<RunnerMsg>, out: &OutTx) {
        for msg in msgs {
            out.send(msg);
        }
    }

    fn on_ack(&mut self, thread: ThreadId, seq: i64, hub_seq: Option<i64>) {
        let placed = match &self.copy {
            Some(copy) => match copy.place_ack(thread, seq, hub_seq) {
                Ok(placed) => placed,
                Err(e) => {
                    tracing::warn!(%thread, "couldn't put an acked event in the copy: {e:#}");
                    false
                }
            },
            None => {
                self.log.acked(thread, seq);
                true
            }
        };
        if placed {
            self.maybe_flush_linked_resets();
        }
    }

    fn on_pulled(&mut self, items: Vec<CopyItem>, last: i64, more: bool, out: &OutTx) {
        if let Some(copy) = &mut self.copy {
            match copy.on_pulled(items, last, more) {
                Ok((msgs, pulled)) => {
                    self.send_copy_msgs(msgs, out);
                    self.after_pull(&pulled);
                }
                Err(e) => tracing::warn!("couldn't apply a pull to the copy: {e:#}"),
            }
        }
    }

    fn on_fetched(
        &mut self,
        thread: ThreadId,
        start: i64,
        events: Vec<CopiedEvent>,
        last_seq: i64,
        more: bool,
        out: &OutTx,
    ) {
        if let Some(copy) = &mut self.copy {
            match copy.on_fetched(thread, start, events, last_seq, more) {
                Ok(msgs) => self.send_copy_msgs(msgs, out),
                Err(e) => {
                    tracing::warn!(%thread, "couldn't apply fetched events to the copy: {e:#}")
                }
            }
        }
    }

    fn on_changed(&mut self, n: i64, out: &OutTx) {
        if let Some(copy) = &mut self.copy {
            match copy.on_changed(n) {
                Ok(msgs) => self.send_copy_msgs(msgs, out),
                Err(e) => tracing::warn!("couldn't follow a change to the copy: {e:#}"),
            }
        }
    }

    fn on_change_done(&mut self, id: String, error: Option<String>) {
        if let Some(e) = error {
            tracing::warn!(%id, "the hub refused a copy change: {e}");
        }
        if let Some(copy) = &self.copy
            && let Err(e) = copy.change_done(&id)
        {
            tracing::warn!(%id, "couldn't clear a change the hub confirmed: {e:#}");
        }
    }

    fn on_request(&mut self, id: u64, body: RunnerRequest, out: &OutTx) {
        match body {
            RunnerRequest::TermOpen {
                term,
                cwd,
                cols,
                rows,
                project,
                github_sign_in,
            } => {
                let extra_env = agents::session_vars(
                    &self.hub_url,
                    self.git_proxy_url(),
                    None,
                    project,
                    github_sign_in,
                );
                let r = self.terms.open(
                    term.clone(),
                    &files::expand(&cwd),
                    cols,
                    rows,
                    &extra_env,
                    self.bg_tx.clone(),
                );
                let r = r.map(|()| TermOpened { term });
                reply(out, id, r.map_err(|e| format!("{e:#}")));
            }
            RunnerRequest::TermAttach { term } => {
                let r = self.terms.scrollback(&term);
                let r = r.map(|data| TermScreen { data });
                reply(out, id, r.map_err(|e| format!("{e:#}")));
            }
            RunnerRequest::GiveAccess { file, env, left_ms } => {
                let now = crate::access::Uptime::now();
                let given = crate::access::give(&crate::access::dir(), &file, &env, left_ms, &now);
                reply(out, id, given.map_err(|e| format!("{e:#}")));
            }
            RunnerRequest::EndAccess { file } => {
                crate::access::end(&crate::access::dir(), &file);
                reply(out, id, Ok(serde_json::json!({})));
            }
            RunnerRequest::BringSession {
                thread,
                session,
                elsewhere,
                launch,
            } => self.bring_session(id, (thread, session, elsewhere, launch), out),
            RunnerRequest::Stop { thread } => self.stop_and_answer(id, thread, out),
            RunnerRequest::UpdateRunner => self.update_on_request(id, out),
            RunnerRequest::CheckAgents => self.check_agents(id, out),
            RunnerRequest::UpdateAgent { agent } => self.update_agent(id, agent, out),
            RunnerRequest::Phone { action } => {
                let phone = self.phone.clone();
                let token = phone.stream_token();
                let out = out.clone();
                tokio::spawn(async move {
                    let result = phone
                        .handle_at(action, token)
                        .await
                        .map_err(|e| format!("{e:#}"));
                    reply(&out, id, result);
                });
            }
            other @ (RunnerRequest::ListDir { .. }
            | RunnerRequest::ReadFile { .. }
            | RunnerRequest::StatFile { .. }
            | RunnerRequest::StreamFile { .. }
            | RunnerRequest::ReceiveUpload { .. }
            | RunnerRequest::Git { .. }
            | RunnerRequest::Names { .. }
            | RunnerRequest::Prepare { .. }
            | RunnerRequest::Rewind { .. }
            | RunnerRequest::Secret { .. }
            | RunnerRequest::Changes { .. }
            | RunnerRequest::WorktreeAdd { .. }
            | RunnerRequest::WorktreeRemove { .. }
            | RunnerRequest::WorktreeClean { .. }
            | RunnerRequest::WorkSummary { .. }
            | RunnerRequest::Unpushed { .. }
            | RunnerRequest::Folders { .. }
            | RunnerRequest::AgentSessions { .. }
            | RunnerRequest::AgentUsage { .. }
            | RunnerRequest::Title { .. }
            | RunnerRequest::AgentModels { .. }
            | RunnerRequest::AgentSignIn { .. }
            | RunnerRequest::AgentSignInCode { .. }
            | RunnerRequest::AgentSignInStop { .. }) => self.handle_in_background(id, other, out),
        }
    }

    fn bring_session(
        &self,
        id: u64,
        (thread, session, elsewhere, launch): (ThreadId, FoundSession, bool, AgentLaunch),
        out: &OutTx,
    ) {
        let (out, sync) = (out.clone(), self.sync.clone());
        let tokens = Some(self.token_client.clone());
        tokio::spawn(async move {
            let keep = async |base: &std::path::Path, files| match &sync {
                Some(sync) => sync.offer(thread, base, files).await,
                None => Err(anyhow::anyhow!("this runner can't save session files yet")),
            };
            let brought = agents::bring(session, elsewhere, launch, tokens, keep).await;
            let answer = brought.and_then(|b| Ok(serde_json::to_value(b)?));
            reply(&out, id, answer.map_err(|e| format!("{e:#}")));
        });
    }

    fn stop_and_answer(&mut self, id: u64, thread: ThreadId, out: &OutTx) {
        self.parked.remove(&thread);
        let Some(s) = self.sessions.get_mut(&thread) else {
            reply(out, id, Ok(serde_json::json!({})));
            return;
        };
        s.ending = Some(Ending::Asked);
        tell(&s.cmds, SessionCmd::Stop);
        let (tx, rx) = oneshot::channel();
        self.stop_waiters.entry(thread).or_default().push(tx);
        let out = out.clone();
        tokio::spawn(async move {
            if tokio::time::timeout(Duration::from_secs(10), rx)
                .await
                .is_err()
            {
                tracing::debug!(%thread, "the session took over 10 seconds to stop");
            }
            reply(&out, id, Ok(serde_json::json!({})));
        });
    }

    fn check_agents(&mut self, id: u64, out: &OutTx) {
        if !self.agents.keeps() {
            reply(out, id, Ok(serde_json::json!({})));
            return;
        }
        self.answer_when_checked(id, Ask::Now, out);
    }

    fn answer_when_checked(&mut self, id: u64, ask: Ask, out: &OutTx) {
        let updating = self.update_agents(ask);
        let out = out.clone();
        tokio::spawn(async move {
            updating.checked.await.ok();
            reply(&out, id, Ok(serde_json::json!({})));
        });
    }

    fn update_agent(&mut self, id: u64, agent: AgentKind, out: &OutTx) {
        if self.agents.keeps() {
            self.answer_when_checked(id, Ask::Update(agent), out);
            return;
        }
        let why = "This runner was started without updates, so it doesn't update agents.";
        reply(out, id, Err::<serde_json::Value, _>(why.into()));
    }

    fn update_on_request(&mut self, id: u64, out: &OutTx) {
        let r = if !self.upgrade.has_newer() {
            RunnerUpdateReply::UpToDate {
                failed: self.upgrade.take_failure(),
            }
        } else if let Some(on) = self.update_waits_on() {
            RunnerUpdateReply::Waiting { on }
        } else {
            self.upgrade.soon();
            self.update();
            RunnerUpdateReply::Updating
        };
        reply(out, id, Ok(r));
    }

    fn handle_in_background(&self, id: u64, body: RunnerRequest, out: &OutTx) {
        let out = out.clone();
        let (hub_url, token, git_token, git_proxy) = (
            self.hub_url.clone(),
            self.hub_token.clone(),
            self.git_token(),
            self.git_proxy_url().map(str::to_string),
        );
        let self_token_client = self.token_client.clone();
        let pulls = self.pulls.clone();
        tokio::spawn(async move {
            if let RunnerRequest::WorktreeAdd { cwd, repos, .. } = &body {
                pulls.refresh(&files::expand(cwd), repos).await;
            }
            let r = files::handle_with_git_proxy(
                body,
                &hub_url,
                &token,
                &git_token,
                git_proxy.as_deref(),
                Some(self_token_client),
            )
            .await;
            reply(&out, id, r.map_err(|e| format!("{e:#}")));
        });
    }
}

fn apply_gh(sign_in: GhSignIn) {
    if let Err(e) = crate::gh::apply(&sign_in) {
        tracing::warn!("couldn't write the hub's GitHub sign-in for gh: {e:#}");
    }
}
