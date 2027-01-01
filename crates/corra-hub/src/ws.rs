use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow};
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use corra_proto::app::{AppCall, AppRequest, HubToApp};
use corra_proto::newer::without_newer_agents;
use corra_proto::reply::{PushKey, Subscribed};
use corra_proto::runner::{HUB_PING_INTERVAL, HubMsg, MAX_MESSAGE, RunnerMsg};
use corra_proto::*;
use flate2::{Compression, write::ZlibEncoder};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::Instant;

use crate::auth::AppState;
use crate::calls::reply;
use crate::hub::{HubRef, KNOCK_ANSWERED_WITHIN, Knock, Outbound};

const SILENT_FOR: Duration = Duration::from_secs(60);
const COMPRESS_FROM: usize = 1024;
const OFFLOAD_COMPRESS_FROM: usize = 16 * 1024;

pub async fn runner_ws(
    State(AppState { hub, .. }): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(machine) = hub.auth_machine_bearer(&headers).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if hub.runner_answers(machine).await {
        tracing::warn!(%machine, "refused a second connection with a token that's already connected");
        return (StatusCode::CONFLICT, "this machine is already connected").into_response();
    }
    ws.max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .on_upgrade(move |socket| async move {
            if let Err(e) = runner_loop(hub, machine, socket).await {
                tracing::warn!(%machine, "runner connection ended: {e:#}");
            }
        })
}

async fn runner_loop(hub: HubRef, machine: MachineId, socket: WebSocket) -> Result<()> {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<HubMsg>();
    let conn_id = hub.next_id();
    let mut knocks = hub.knocks_on(conn_id);

    let api = Arc::new(AtomicU32::new(RUNNER_API));
    let speaks = api.clone();
    let ping_now = Arc::new(tokio::sync::Notify::new());
    let asked_to_ping = ping_now.clone();
    let writer = tokio::spawn(async move {
        let mut ping =
            tokio::time::interval_at(Instant::now() + HUB_PING_INTERVAL, HUB_PING_INTERVAL);
        loop {
            tokio::select! {
                msg = rx.recv() => {
                    let Some(msg) = msg else { break };
                    let text = match msg.to_wire(speaks.load(Ordering::Relaxed)) { Ok(t) => t, Err(_) => continue };
                    if sink.send(Message::Text(text.into())).await.is_err() { break }
                }
                _ = ping.tick() => {
                    if sink.send(Message::Ping(Default::default())).await.is_err() { break }
                }
                _ = asked_to_ping.notified() => {
                    if sink.send(Message::Ping(Default::default())).await.is_err() { break }
                }
            }
        }
    });

    let mut shutdown = hub.subscribe_shutdown();
    let mut removed = hub.subscribe_removed();
    if *shutdown.borrow() {
        writer.abort();
        return Ok(());
    }
    let first = tokio::select! {
        _ = shutdown.changed() => {
            writer.abort();
            return Ok(());
        }
        r = tokio::time::timeout(Duration::from_secs(15), stream.next()) => {
            r.map_err(|_| anyhow!("no hello"))?
        }
    };
    let Some(Ok(Message::Text(text))) = first else {
        return Err(anyhow!("expected hello"));
    };
    let hello: RunnerMsg = serde_json::from_str(&text)?;
    if let RunnerMsg::Hello { info, .. } = &hello {
        api.store(info.api(), Ordering::Relaxed);
    }
    if let Err(e) = hub.runner_hello(machine, conn_id, &tx, hello).await {
        writer.abort();
        return Err(e);
    }
    tracing::info!(%machine, "runner connected");

    let mut knocking: Vec<Knock> = vec![];
    let mut silent_at = Instant::now() + SILENT_FOR;
    let result: Result<()> = async {
        loop {
            if *shutdown.borrow() {
                break;
            }
            let msg = tokio::select! {
                _ = shutdown.changed() => break,
                _ = removed.changed() => {
                    if !hub.runner_is_current(machine, conn_id)
                        || hub.runner_closed(machine).await
                    {
                        break;
                    }
                    continue;
                }
                Some(waits) = knocks.recv() => {
                    if knocking.is_empty() {
                        ping_now.notify_one();
                        silent_at = silent_at.min(Instant::now() + KNOCK_ANSWERED_WITHIN);
                    }
                    knocking.push(waits);
                    continue;
                }
                next = tokio::time::timeout_at(silent_at, stream.next()) => match next {
                    Ok(Some(m)) => m,
                    Ok(None) => break,
                    Err(_) => return Err(anyhow!("the runner went silent")),
                },
            };
            let msg = msg?;
            if matches!(msg, Message::Close(_)) {
                break;
            }
            silent_at = Instant::now() + SILENT_FOR;
            for waits in knocking.drain(..) {
                if waits.send(()).is_err() {
                    tracing::debug!(%machine, "a second connection stopped waiting for an answer");
                }
            }
            let Message::Text(text) = msg else {
                continue;
            };
            let msg: RunnerMsg = match hub.read_seen(&text).await {
                Ok(m) => m,
                Err(e) => {
                    tracing::warn!("bad runner message: {e:#}");
                    continue;
                }
            };
            crate::calls::from_runner(&hub, machine, &tx, msg).await?;
        }
        Ok(())
    }
    .await;

    hub.runner_gone(machine, conn_id, result.as_ref().err().map(said_once))
        .await;
    writer.abort();
    tracing::info!(%machine, "runner disconnected");
    result
}

fn said_once(e: &anyhow::Error) -> String {
    let mut out = String::new();
    for cause in e.chain().map(ToString::to_string) {
        if out.contains(&cause) {
            continue;
        }
        if !out.is_empty() {
            out.push_str(": ");
        }
        out.push_str(&cause);
    }
    out
}

#[derive(serde::Deserialize)]
pub struct AppQuery {
    token: Option<String>,
    client: Option<String>,
    mobile: Option<String>,
    enc: Option<String>,
    news: Option<String>,
}

pub async fn app_ws(
    State(AppState { hub, auth, .. }): State<AppState>,
    jar: axum_extra::extract::CookieJar,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<AppQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let offered = headers
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let header_token = offered
        .split(',')
        .map(str::trim)
        .find(|p| p.starts_with("cs_"))
        .map(String::from);
    let token = header_token.as_deref().or(q.token.as_deref());
    let Some(session) = crate::auth::request_session(&hub, &auth, &jar, &headers, token).await
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let device = crate::notify::Device::new(
        q.client.as_deref(),
        q.mobile.as_deref(),
        headers.get("user-agent").and_then(|v| v.to_str().ok()),
    );
    let reads = Reads {
        deflate: q.enc.as_deref() == Some("deflate"),
        news: q.client.as_deref() != Some("desktop") || q.news.is_some(),
    };
    ws.protocols(["corra.v1"])
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .on_upgrade(move |socket| async move {
            if let Err(e) = app_loop(hub, socket, session, device, reads).await {
                tracing::debug!("app connection ended: {e:#}");
            }
        })
}

pub const SIGNED_OUT: u16 = 4401;

pub struct Client {
    pub id: u64,
    pub session: String,
    pub device: crate::notify::Device,
}

struct Connected(HubRef, u64);

impl Drop for Connected {
    fn drop(&mut self) {
        crate::notify::disconnected(&self.0, self.1);
    }
}

#[derive(Clone)]
struct AppTx {
    ctrl: mpsc::UnboundedSender<Message>,
    data: mpsc::UnboundedSender<Queued>,
    behind: Arc<AtomicU64>,
    most_behind: u64,
    reads: Reads,
}

#[derive(Clone, Copy)]
struct Reads {
    deflate: bool,
    news: bool,
}

fn known_to_older_runners(msg: &HubToApp) -> Option<Value> {
    let (HubToApp::Snapshot { .. } | HubToApp::Speech { .. } | HubToApp::Settings { .. }) = msg
    else {
        return None;
    };
    let known = |model: &mut Value| {
        if model == "qwen" {
            *model = "large".into();
        }
    };
    let mut msg = serde_json::to_value(msg).ok()?;
    if let Some(settings) = msg.get_mut("settings").and_then(Value::as_object_mut) {
        settings.get_mut("speech_model").map(known);
    }
    if let Some(speech) = msg.get_mut("speech").and_then(Value::as_object_mut) {
        speech.get_mut("ready").map(known);
        let getting = speech.get_mut("getting");
        getting.and_then(|g| g.get_mut("model")).map(known);
        if let Some(Value::Array(sizes)) = speech.get_mut("sizes") {
            sizes.retain(|s| s["model"] != "qwen");
        }
    }
    Some(msg)
}

const READS_WHOLE: u32 = 16;

fn names_a_newer_agent(text: &str) -> bool {
    let newer = AgentKind::ALL
        .into_iter()
        .filter(|a| a.since() > READS_WHOLE);
    newer
        .map(|a| format!("\"{}\"", a.as_str()))
        .any(|name| text.contains(&name))
}

struct Queued {
    frame: Message,
    news: u64,
}

fn deflate_bytes(raw: &[u8]) -> Option<Vec<u8>> {
    let mut enc = ZlibEncoder::new(Vec::with_capacity(raw.len() / 3), Compression::new(4));
    enc.write_all(raw).ok()?;
    let out = enc.finish().ok()?;
    (out.len() < raw.len()).then_some(out)
}

async fn encode_frame(text: String, deflate: bool) -> Option<Message> {
    if !deflate || text.len() < COMPRESS_FROM {
        return Some(Message::Text(text.into()));
    }
    if text.len() >= OFFLOAD_COMPRESS_FROM {
        let compressed = tokio::task::spawn_blocking(move || {
            let out = deflate_bytes(text.as_bytes());
            (text, out)
        })
        .await
        .ok()?;
        return Some(match compressed {
            (_, Some(bytes)) => Message::Binary(bytes.into()),
            (text, None) => Message::Text(text.into()),
        });
    }
    Some(match deflate_bytes(text.as_bytes()) {
        Some(bytes) => Message::Binary(bytes.into()),
        None => Message::Text(text.into()),
    })
}

impl AppTx {
    async fn frame(&self, msg: &HubToApp) -> Option<Message> {
        let older = (!self.reads.news).then(|| known_to_older_runners(msg));
        let mut text = match older.flatten() {
            Some(msg) => msg.to_string(),
            None => serde_json::to_string(msg).ok()?,
        };
        if !self.reads.news && names_a_newer_agent(&text) {
            let mut told: Value = serde_json::from_str(&text).ok()?;
            if !without_newer_agents(&mut told, READS_WHOLE) {
                return None;
            }
            text = told.to_string();
        }
        encode_frame(text, self.reads.deflate).await
    }

    async fn send(&self, msg: &HubToApp) -> bool {
        let Some(frame) = self.frame(msg).await else {
            return true;
        };
        self.data.send(Queued { frame, news: 0 }).is_ok()
    }

    async fn send_news(&self, msg: &HubToApp) -> bool {
        let Some(frame) = self.frame(msg).await else {
            return true;
        };
        let news = match &frame {
            Message::Binary(b) => b.len() as u64,
            Message::Text(t) => t.len() as u64,
            Message::Ping(_) | Message::Pong(_) | Message::Close(_) => 0,
        };
        let behind = self.behind.fetch_add(news, Ordering::Relaxed);
        if behind > self.most_behind {
            tracing::info!(
                "an app fell {} MB behind, so it has to reconnect",
                behind >> 20
            );
            return false;
        }
        self.data.send(Queued { frame, news }).is_ok()
    }

    fn send_ctrl(&self, msg: &HubToApp) {
        if let Ok(s) = serde_json::to_string(msg) {
            drop(self.ctrl.send(Message::Text(s.into())));
        }
    }
}

fn spawn_writer(
    mut sink: futures_util::stream::SplitSink<WebSocket, Message>,
    mut ctrl_rx: mpsc::UnboundedReceiver<Message>,
    mut data_rx: mpsc::UnboundedReceiver<Queued>,
    behind: Arc<AtomicU64>,
    mut close_rx: tokio::sync::oneshot::Receiver<()>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ping = tokio::time::interval_at(
            Instant::now() + Duration::from_secs(25),
            Duration::from_secs(25),
        );
        loop {
            tokio::select! {
                biased;
                closed = &mut close_rx => {
                    if closed.is_ok() {
                        let frame = axum::extract::ws::CloseFrame {
                            code: SIGNED_OUT,
                            reason: "signed out".into(),
                        };
                        drop(sink.send(Message::Close(Some(frame))).await);
                    }
                    break;
                }
                m = ctrl_rx.recv() => {
                    let Some(m) = m else { break };
                    if sink.send(m).await.is_err() { break }
                }
                m = data_rx.recv() => {
                    let Some(Queued { frame, news }) = m else { break };
                    if sink.send(frame).await.is_err() { break }
                    behind.fetch_sub(news, Ordering::Relaxed);
                }
                _ = ping.tick() => {
                    if sink.send(Message::Ping(Default::default())).await.is_err() { break }
                }
            }
        }
    })
}

struct Forwarder {
    hub: HubRef,
    client: Arc<Client>,
    subs: Arc<std::sync::Mutex<Watched>>,
    tx: AppTx,
}

enum Passed {
    On,
    SignedOut,
    Gone,
}

impl Forwarder {
    fn spawn(
        self,
        mut news: broadcast::Receiver<Arc<Outbound>>,
        mut snapshot_sent: oneshot::Receiver<()>,
    ) -> tokio::task::JoinHandle<bool> {
        tokio::spawn(async move {
            let mut since = vec![];
            loop {
                tokio::select! {
                    sent = &mut snapshot_sent => {
                        if sent.is_err() {
                            return false;
                        }
                        break;
                    }
                    out = news.recv() => match out {
                        Ok(out) => since.push(out),
                        Err(_) => return false,
                    },
                }
            }
            let mut since = since.into_iter();
            loop {
                let out = match since.next() {
                    Some(out) => out,
                    None => match news.recv().await {
                        Ok(out) => out,
                        Err(_) => return false,
                    },
                };
                match self.pass(&out).await {
                    Passed::On => {}
                    Passed::SignedOut => return true,
                    Passed::Gone => return false,
                }
            }
        })
    }

    async fn pass(&self, out: &Outbound) -> Passed {
        let (wanted, msg) = match out {
            Outbound::SignedOut(s) if *s == self.client.session => return Passed::SignedOut,
            Outbound::SignedOut(_) => return Passed::On,
            Outbound::All(m) => (true, m),
            Outbound::Notice(m) => (crate::notify::reaches(&self.hub, &self.client.device), m),
            Outbound::PhonePanels(m) => (self.hub.phone_panel_open_on(self.client.id), m),
            Outbound::Session(s, m) => (*s == self.client.session, m),
            Outbound::Thread(t, m) => (self.subs.lock().unwrap().threads.contains(t), m),
        };
        if !wanted || self.tx.send_news(msg).await {
            Passed::On
        } else {
            Passed::Gone
        }
    }
}

async fn send_initial(hub: &HubRef, tx: &AppTx) -> Result<()> {
    let (snap, statuses, usages) = tokio::join!(
        hub.snapshot(),
        hub.project_status_messages(),
        crate::usage::all_messages(hub),
    );
    tx.send(&snap?).await;
    for status in statuses {
        tx.send(&status).await;
    }
    for usage in usages {
        tx.send(&usage).await;
    }
    for asks in hub.asking_access().await {
        tx.send(&asks).await;
    }
    for working in hub.working_messages() {
        tx.send(&working).await;
    }
    for doing in hub.doing_messages().await {
        tx.send(&doing).await;
    }
    if let Some(update) = crate::update::told() {
        tx.send(&update).await;
    }
    Ok(())
}

async fn app_loop(
    hub: HubRef,
    socket: WebSocket,
    session: String,
    device: crate::notify::Device,
    reads: Reads,
) -> Result<()> {
    let client = Arc::new(Client {
        id: hub.next_id(),
        session,
        device,
    });
    crate::notify::connected(&hub, client.id, client.device.clone());
    let _connected = Connected(hub.clone(), client.id);
    let (sink, mut stream) = socket.split();
    let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel::<Message>();
    let (data_tx, data_rx) = mpsc::unbounded_channel::<Queued>();
    let behind = Arc::new(AtomicU64::new(0));
    let tx = AppTx {
        ctrl: ctrl_tx,
        data: data_tx,
        behind: behind.clone(),
        most_behind: hub.host().most_behind(),
        reads,
    };
    let (close_tx, close_rx) = tokio::sync::oneshot::channel::<()>();
    let sub = hub.subscribe();
    let subs: Arc<std::sync::Mutex<Watched>> = Default::default();
    let mut writer = spawn_writer(sink, ctrl_rx, data_rx, behind, close_rx);
    let (snapshot_sent, after_snapshot) = oneshot::channel();
    let mut forwarder = Forwarder {
        hub: hub.clone(),
        client: client.clone(),
        subs: subs.clone(),
        tx: tx.clone(),
    }
    .spawn(sub, after_snapshot);

    let mut shutdown = hub.subscribe_shutdown();
    let mut signed_out = false;
    let result: Result<()> = async {
        if *shutdown.borrow() {
            return Ok(());
        }
        if client.session != "dev" {
            if !crate::auth::session_exists(&hub, &client.session).await {
                signed_out = true;
                return Ok(());
            }
            crate::auth::touch_session(&hub, &client.session);
        }
        send_initial(&hub, &tx).await?;
        if snapshot_sent.send(()).is_err() {
            return Ok(());
        }
        let mut lines = Lines::default();

        loop {
            if *shutdown.borrow() {
                break;
            }
            let msg = tokio::select! {
                _ = shutdown.changed() => break,
                kicked = &mut forwarder => {
                    signed_out = kicked.unwrap_or(false);
                    break;
                }
                next = tokio::time::timeout(SILENT_FOR, stream.next()) => match next {
                    Ok(Some(m)) => m,
                    Ok(None) => break,
                    Err(_) => return Err(anyhow!("the app went silent")),
                },
            };
            let text = match msg? {
                Message::Text(t) => t,
                Message::Close(_) => break,
                _ => continue,
            };
            let req: AppRequest = match hub.read_sent(&text).await {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!("bad app message: {e:#}");
                    if let Some(id) = serde_json::from_str::<Value>(&text)
                        .ok()
                        .and_then(|v| v["id"].as_u64())
                    {
                        tx.send_ctrl(&HubToApp::Reply {
                            id,
                            ok: None,
                            err: Some(format!("the hub couldn't read that request: {e}")),
                        });
                    }
                    continue;
                }
            };
            if matches!(req.body, AppCall::Ping) {
                tx.send_ctrl(&HubToApp::Reply {
                    id: req.id,
                    ok: Some(Value::Null),
                    err: None,
                });
                continue;
            }
            hub.app_used();
            let id = req.id;
            if matches!(req.body, AppCall::PhoneOpen | AppCall::PhoneClose) {
                let reply = match handle_app_call(&hub, &tx, &subs, &client, req.body).await {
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
                tx.send(&reply).await;
                continue;
            }
            let hub = hub.clone();
            let tx2 = tx.clone();
            let subs = subs.clone();
            let client = client.clone();
            let mut place = lines.join(&req.body);
            tokio::spawn(async move {
                if let Some(before) = place.as_mut().and_then(|p| p.before.take()) {
                    drop(before.await);
                }
                let reply = match handle_app_call(&hub, &tx2, &subs, &client, req.body).await {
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
                tx2.send(&reply).await;
            });
        }
        Ok(())
    }
    .await;
    forwarder.abort();
    if signed_out {
        if close_tx.send(()).is_err() {
            tracing::debug!("app writer stopped before close");
        }
        let closing = async {
            if (&mut writer).await.is_ok() {
                while let Some(Ok(m)) = stream.next().await {
                    if matches!(m, Message::Close(_)) {
                        break;
                    }
                }
            }
        };
        if tokio::time::timeout(Duration::from_secs(2), closing)
            .await
            .is_err()
        {
            tracing::debug!("a signed-out app didn't finish closing");
        }
    }
    writer.abort();
    for t in subs.lock().unwrap().close() {
        hub.watch(t, false);
    }
    crate::phone::panel_client_gone(&hub, client.id).await;
    crate::notify::set_presence(&hub, client.id, false);
    result
}

#[derive(Default)]
struct Watched {
    threads: HashSet<ThreadId>,
    closed: bool,
}

impl Watched {
    fn add(&mut self, thread: ThreadId) -> bool {
        !self.closed && self.threads.insert(thread)
    }

    fn close(&mut self) -> HashSet<ThreadId> {
        self.closed = true;
        std::mem::take(&mut self.threads)
    }
}

async fn handle_subscribe(
    hub: &HubRef,
    tx: &AppTx,
    subs: &Arc<std::sync::Mutex<Watched>>,
    thread: ThreadId,
    after_seq: i64,
    tail: Option<u32>,
    after_ts: Option<i64>,
) -> Result<Value> {
    if subs.lock().unwrap().add(thread) {
        hub.watch(thread, true);
    }
    hub.thread_ready(thread).await?;
    let sending = Some(hub.on_their_way(thread).await?);
    let mut after = after_seq;
    let last = hub
        .db()
        .thread(thread)
        .await?
        .map(|t| t.last_seq)
        .unwrap_or(0);
    let mut stale = after > last;
    if !stale
        && after > 0
        && let Some(ts) = after_ts
    {
        let actual = hub.db().event_at(thread, after).await?;
        stale = actual.as_ref().is_none_or(|ev| ev.ts != ts);
    }
    if stale {
        tx.send(&HubToApp::Reset { thread }).await;
        after = 0;
    }
    if let Some(turns) = tail.filter(|n| *n > 0)
        && let Some(mut h) = hub
            .tail_window_if_needed(thread, after, last, turns as i64)
            .await?
    {
        crate::hub::threads::slim_events(&mut h.events);
        after = h.events.last().map(|e| e.seq).unwrap_or(after);
        tx.send(&HubToApp::Window {
            thread,
            events: h.events,
            from_seq: h.from_seq,
            earlier: h.earlier,
            folds: h.folds,
        })
        .await;
    }
    loop {
        let mut events = hub.db().events_after(thread, after, 500).await?;
        let n = events.len();
        if let Some(last_ev) = events.last() {
            after = last_ev.seq;
        }
        if n > 0 {
            crate::hub::threads::slim_events(&mut events);
            tx.send(&HubToApp::Events { thread, events }).await;
        }
        if n < 500 {
            break;
        }
    }
    send_now(hub, tx, thread).await;
    let subscribed = Subscribed {
        last_seq: after,
        sending,
        given_back: hub.left_behind(thread, now_ms()).await?,
    };
    reply(subscribed, |r| r.subscribe)
}

async fn send_now(hub: &HubRef, tx: &AppTx, thread: ThreadId) {
    let read = async || (hub.live_status(thread).await, hub.queued(thread).await);
    let mut now = read().await;
    loop {
        let (status, items) = now.clone();
        if let Some(status) = status {
            tx.send(&HubToApp::Status { thread, status }).await;
        }
        tx.send(&HubToApp::Queue { thread, items }).await;
        let later = read().await;
        if later == now {
            return;
        }
        now = later;
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Line {
    Acts(ThreadId),
    Shows(ThreadId),
    Types(ThreadId),
    Speaks(String),
}

impl Line {
    fn of(call: &AppCall) -> Option<Line> {
        if let AppCall::Send { thread, .. }
        | AppCall::Interrupt { thread, .. }
        | AppCall::TookBack { thread, .. }
        | AppCall::Unqueue { thread, .. }
        | AppCall::UpdateThread { thread, .. } = call
        {
            Some(Line::Acts(*thread))
        } else if let AppCall::Subscribe { thread, .. } | AppCall::Unsubscribe { thread } = call {
            Some(Line::Shows(*thread))
        } else if let AppCall::TermOpen { thread, .. }
        | AppCall::TermAttach { thread, .. }
        | AppCall::TermInput { thread, .. }
        | AppCall::TermResize { thread, .. }
        | AppCall::TermClose { thread, .. } = call
        {
            Some(Line::Types(*thread))
        } else if let AppCall::Dictate(audio) = call {
            Some(Line::Speaks(audio.dictation.clone()))
        } else if let AppCall::CreateThread {
            client_id: Some(id),
            ..
        } = call
        {
            id.parse().ok().map(Line::Acts)
        } else {
            None
        }
    }
}

struct Place {
    before: Option<oneshot::Receiver<()>>,
    _until_done: oneshot::Sender<()>,
}

#[derive(Default)]
struct Lines(HashMap<Line, oneshot::Receiver<()>>);

impl Lines {
    fn join(&mut self, call: &AppCall) -> Option<Place> {
        let line = Line::of(call)?;
        self.0
            .retain(|_, last| last.try_recv() == Err(oneshot::error::TryRecvError::Empty));
        let (done, last) = oneshot::channel();
        Some(Place {
            before: self.0.insert(line, last),
            _until_done: done,
        })
    }
}

async fn handle_app_call(
    hub: &HubRef,
    tx: &AppTx,
    subs: &Arc<std::sync::Mutex<Watched>>,
    client: &Client,
    call: AppCall,
) -> Result<Value> {
    if let AppCall::Send { input, .. } | AppCall::CreateThread { input, .. } = &call {
        crate::dictation::sent(hub, &client.session, input).await;
    }
    Ok(match call {
        AppCall::Ping => reply((), |r| r.ping)?,
        AppCall::UseHub { .. } => {
            return Err(anyhow!("the hub doesn't take a sign-in from an app"));
        }
        AppCall::Presence { focused } => {
            crate::notify::set_presence(hub, client.id, focused);
            reply((), |r| r.presence)?
        }
        AppCall::Dictate(audio) => {
            crate::dictation::dictate(hub, &client.session, *audio).await?;
            reply((), |r| r.dictate)?
        }
        AppCall::CancelDictation { dictation } => {
            crate::dictation::cancel(hub, &client.session, dictation);
            reply((), |r| r.cancel_dictation)?
        }
        AppCall::PushKey => reply(
            PushKey {
                key: crate::notify::public_key(hub).await?,
                on: crate::notify::subscribed(hub, &client.session).await,
            },
            |r| r.push_key,
        )?,
        AppCall::PushSubscribe {
            endpoint,
            p256dh,
            auth,
        } => {
            crate::notify::subscribe(
                hub,
                &client.session,
                &client.device,
                &endpoint,
                &p256dh,
                &auth,
            )
            .await?;
            reply((), |r| r.push_subscribe)?
        }
        AppCall::PushUnsubscribe => {
            crate::notify::unsubscribe(hub, &client.session).await?;
            reply((), |r| r.push_unsubscribe)?
        }
        AppCall::PushTest => {
            crate::notify::test(hub, &client.session);
            reply((), |r| r.push_test)?
        }
        AppCall::Sessions => reply(
            crate::auth::list_sessions(hub, Some(&client.session)).await?,
            |r| r.sessions,
        )?,
        AppCall::PhoneOpen => reply(crate::phone::panel_open_for(hub, client.id).await, |r| {
            r.phone_open
        })?,
        AppCall::PhoneClose => reply(crate::phone::panel_close_for(hub, client.id).await, |r| {
            r.phone_close
        })?,
        AppCall::Subscribe {
            thread,
            after_seq,
            tail,
            after_ts,
        } => handle_subscribe(hub, tx, subs, thread, after_seq, tail, after_ts).await?,
        AppCall::Unsubscribe { thread } => {
            if subs.lock().unwrap().threads.remove(&thread) {
                hub.watch(thread, false);
            }
            reply((), |r| r.unsubscribe)?
        }
        call @ (AppCall::CreateThread { .. } | AppCall::ForkThread { .. }) => {
            let asked = matches!(&call, AppCall::CreateThread { input, .. } if !input.is_empty());
            let v = crate::calls::exec_call(hub, call).await?;
            if let Some(id) = v["id"].as_str().and_then(|s| s.parse::<ThreadId>().ok()) {
                if asked {
                    hub.note_sent(id).await;
                }
                if subs.lock().unwrap().add(id) {
                    hub.watch(id, true);
                }
            }
            v
        }
        other => {
            let sent = match &other {
                AppCall::Send { thread, .. } => Some(*thread),
                _ => None,
            };
            let v = crate::calls::exec_call(hub, other).await?;
            if let Some(thread) = sent {
                hub.note_sent(thread).await;
            }
            v
        }
    })
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use serde_json::json;

    #[test]
    fn a_runner_from_before_qwen_reads_what_the_hub_says_about_dictation() {
        use corra_proto::app::{Speech, SpeechDownload, SpeechModel, SpeechSize};
        let msg = super::HubToApp::Speech {
            speech: Speech {
                ready: Some(SpeechModel::Qwen),
                getting: Some(SpeechDownload {
                    model: SpeechModel::Qwen,
                    got: 1,
                    size: 2,
                }),
                sizes: SpeechModel::ALL
                    .map(|model| SpeechSize {
                        model,
                        size: 1,
                        fits: true,
                    })
                    .into(),
                ..Default::default()
            },
        };
        let size = |model: &str| json!({ "model": model, "size": 1, "fits": true });
        assert_eq!(
            super::known_to_older_runners(&msg).unwrap(),
            json!({ "t": "speech", "speech": {
                "ready": "large",
                "getting": { "model": "large", "got": 1, "size": 2 },
                "sizes": [size("nano"), size("large")],
            } })
        );
    }
    use tokio_tungstenite::tungstenite::Message as Frame;

    use super::*;

    type Socket = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    async fn small_hub(dir: &std::path::Path) -> (HubRef, String) {
        let hub = crate::hub::tests::hub_with(1 << 30, dir).await;
        let state = AppState {
            hub: hub.clone(),
            auth: crate::auth::Auth::new("http://127.0.0.1:1", true),
            data: dir.to_path_buf(),
            themes: Arc::new(crate::themes::Shelf::new(dir)),
        };
        let app = axum::Router::new()
            .route("/app", axum::routing::get(app_ws))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        (hub, format!("ws://{at}/app"))
    }

    fn noise(n: usize, mut x: u64) -> String {
        let bytes: Vec<u8> = (0..n / 4 * 3)
            .map(|_| {
                x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                (x >> 56) as u8
            })
            .collect();
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    async fn connect(url: &str) -> Socket {
        tokio_tungstenite::connect_async(url).await.unwrap().0
    }

    async fn next(ws: &mut Socket) -> Option<Value> {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(30), ws.next());
            match frame.await.expect("the hub sent nothing more") {
                Some(Ok(Frame::Text(t))) => return Some(serde_json::from_str(&t).unwrap()),
                Some(Ok(Frame::Close(_)) | Err(_)) | None => return None,
                Some(Ok(_)) => {}
            }
        }
    }

    fn tell(hub: &HubRef, text: String) {
        hub.publish(Outbound::All(HubToApp::PhoneFrame {
            machine: new_id(),
            data: text,
            config: false,
            key: false,
        }));
    }

    #[tokio::test]
    async fn an_app_that_falls_too_far_behind_is_let_go_and_can_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, url) = small_hub(dir.path()).await;
        let mut ws = connect(&url).await;
        assert_eq!(next(&mut ws).await.unwrap()["t"], "snapshot");
        for seed in 1..=4 {
            tell(&hub, noise(5 << 20, seed));
        }
        let mut got = 0;
        while let Some(m) = next(&mut ws).await {
            got += usize::from(m["t"] == "phone_frame");
            assert!(got < 4, "the hub kept all it had for the app");
        }
        let mut again = connect(&url).await;
        assert_eq!(next(&mut again).await.unwrap()["t"], "snapshot");
        tell(&hub, "news".into());
        while next(&mut again).await.unwrap()["t"] != "phone_frame" {}
    }

    #[tokio::test]
    async fn a_first_picture_over_the_limit_never_counts_against_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, url) = small_hub(dir.path()).await;
        let rules = noise(hub.host().most_behind() as usize * 7 / 4, 7);
        hub.change_setting(corra_proto::app::SettingChange::AgentRules(rules))
            .await
            .unwrap();
        let mut said = hub.subscribe();
        let mut ws = connect(&url).await;
        let pick = json!({ "id": 1, "op": "set_pick", "agent": "claude", "settings": {} });
        ws.send(Frame::Text(pick.to_string().into())).await.unwrap();
        while !matches!(
            *said.recv().await.unwrap(),
            Outbound::All(HubToApp::Picks { .. })
        ) {}
        for seed in 1..=8 {
            tell(&hub, noise(64 << 10, seed));
        }
        let mut got = 0;
        while got < 8 {
            let m = next(&mut ws).await.expect("the app was let go");
            got += usize::from(m["t"] == "phone_frame");
        }
    }
}
