use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use corra_proto::app::{AppCall, AppRequest, HubToApp};
use corra_proto::reply::{PushKey, Subscribed};
use corra_proto::runner::{HubMsg, MAX_MESSAGE, RunnerMsg};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc};

use crate::auth::AppState;
use crate::calls::reply;
use crate::hub::{HubRef, Outbound};

pub async fn runner_ws(
    State(AppState { hub, .. }): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(machine) = hub.auth_machine_bearer(&headers).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if hub.runner_attached(machine) {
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

    let writer = tokio::spawn(async move {
        let mut ping = tokio::time::interval(Duration::from_secs(20));
        loop {
            tokio::select! {
                msg = rx.recv() => {
                    let Some(msg) = msg else { break };
                    let text = match serde_json::to_string(&msg) { Ok(t) => t, Err(_) => continue };
                    if sink.send(Message::Text(text.into())).await.is_err() { break }
                }
                _ = ping.tick() => {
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
    if let Err(e) = hub.runner_hello(machine, conn_id, &tx, hello).await {
        writer.abort();
        return Err(e);
    }
    tracing::info!(%machine, "runner connected");

    let result: Result<()> = async {
        loop {
            if *shutdown.borrow() {
                break;
            }
            let msg = tokio::select! {
                _ = shutdown.changed() => break,
                _ = removed.changed() => {
                    if hub.is_removed(machine).await {
                        break;
                    }
                    continue;
                }
                next = tokio::time::timeout(Duration::from_secs(60), stream.next()) => match next {
                    Ok(Some(m)) => m,
                    Ok(None) => break,
                    Err(_) => return Err(anyhow!("the runner went silent")),
                },
            };
            let text = match msg? {
                Message::Text(t) => t,
                Message::Close(_) => break,
                _ => continue,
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
    ws.protocols(["corra.v1"])
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .on_upgrade(move |socket| async move {
            if let Err(e) = app_loop(hub, socket, session, device).await {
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

struct Connected(HubRef, u64, String);

impl Drop for Connected {
    fn drop(&mut self) {
        crate::notify::disconnected(&self.0, self.1);
        self.0.app_left(&self.2);
    }
}

async fn app_loop(
    hub: HubRef,
    socket: WebSocket,
    session: String,
    device: crate::notify::Device,
) -> Result<()> {
    let client = Arc::new(Client {
        id: hub.next_id(),
        session,
        device,
    });
    crate::notify::connected(&hub, client.id, client.device.clone());
    hub.app_joined(&client.session);
    let _connected = Connected(hub.clone(), client.id, client.session.clone());
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let (close_tx, mut close_rx) = tokio::sync::oneshot::channel::<()>();
    let mut sub = hub.subscribe();
    let subs: Arc<std::sync::Mutex<HashSet<ThreadId>>> = Default::default();

    let mut writer = tokio::spawn(async move {
        let mut ping = tokio::time::interval(Duration::from_secs(25));
        loop {
            tokio::select! {
                m = rx.recv() => {
                    let Some(m) = m else { break };
                    if sink.send(Message::Text(m.into())).await.is_err() { break }
                }
                closed = &mut close_rx => {
                    if closed.is_ok() {
                        let frame = axum::extract::ws::CloseFrame {
                            code: SIGNED_OUT,
                            reason: "signed out".into(),
                        };
                        let _ = sink.send(Message::Close(Some(frame))).await;
                    }
                    break;
                }
                _ = ping.tick() => {
                    if sink.send(Message::Ping(Default::default())).await.is_err() { break }
                }
            }
        }
    });

    let fwd_tx = tx.clone();
    let fwd_subs = subs.clone();
    let fwd_client = client.clone();
    let fwd_hub = hub.clone();
    let mut forwarder = tokio::spawn(async move {
        loop {
            match sub.recv().await {
                Ok(out) => {
                    let msg = match &*out {
                        Outbound::SignedOut(s) if *s == fwd_client.session => return true,
                        Outbound::SignedOut(_) => continue,
                        Outbound::All(m) => m,
                        Outbound::Notice(m) => {
                            if !crate::notify::reaches(&fwd_hub, &fwd_client.device) {
                                continue;
                            }
                            m
                        }
                        Outbound::Session(s, m) => {
                            if *s != fwd_client.session {
                                continue;
                            }
                            m
                        }
                        Outbound::Thread(t, m) => {
                            if !fwd_subs.lock().unwrap().contains(t) {
                                continue;
                            }
                            m
                        }
                    };
                    if let Ok(s) = serde_json::to_string(msg)
                        && fwd_tx.send(s).is_err()
                    {
                        return false;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => return false,
                Err(broadcast::error::RecvError::Closed) => return false,
            }
        }
    });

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
        send_json(&tx, &hub.snapshot().await?);
        for status in hub.project_status_messages().await {
            send_json(&tx, &status);
        }
        for usage in crate::usage::all_messages(&hub).await {
            send_json(&tx, &usage);
        }
        for working in hub.working_messages() {
            send_json(&tx, &working);
        }
        for sent in hub.sent_messages().await {
            send_json(&tx, &sent);
        }
        if let Some(update) = crate::update::told() {
            send_json(&tx, &update);
        }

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
                next = stream.next() => match next {
                    Some(m) => m,
                    None => break,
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
                        send_json(
                            &tx,
                            &HubToApp::Reply {
                                id,
                                ok: None,
                                err: Some(format!("the hub couldn't read that request: {e}")),
                            },
                        );
                    }
                    continue;
                }
            };
            let id = req.id;
            let hub = hub.clone();
            let tx2 = tx.clone();
            let subs = subs.clone();
            let client = client.clone();
            tokio::spawn(async move {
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
                send_json(&tx2, &reply);
            });
        }
        Ok(())
    }
    .await;
    forwarder.abort();
    if signed_out {
        let _ = close_tx.send(());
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
    for t in subs.lock().unwrap().drain() {
        hub.watch(t, false);
    }
    crate::notify::set_presence(&hub, client.id, false);
    result
}

fn send_json(tx: &mpsc::UnboundedSender<String>, msg: &HubToApp) {
    if let Ok(s) = serde_json::to_string(msg) {
        let _ = tx.send(s);
    }
}

async fn handle_app_call(
    hub: &HubRef,
    tx: &mpsc::UnboundedSender<String>,
    subs: &Arc<std::sync::Mutex<HashSet<ThreadId>>>,
    client: &Client,
    call: AppCall,
) -> Result<Value> {
    Ok(match call {
        AppCall::Ping => reply((), |r| r.ping)?,
        AppCall::ClaudeSignIn => reply(
            crate::calls::claude_call(hub, AppCall::ClaudeSignIn, Some(client.session.clone()))
                .await?,
            |r| r.claude_sign_in,
        )?,
        AppCall::Presence { focused } => {
            crate::notify::set_presence(hub, client.id, focused);
            reply((), |r| r.presence)?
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
        AppCall::Subscribe {
            thread,
            after_seq,
            tail,
        } => {
            if subs.lock().unwrap().insert(thread) {
                hub.watch(thread, true);
            }
            let hub_bg = hub.clone();
            let tx_bg = tx.clone();
            let after = async move {
                hub_bg.images_ready(thread).await?;
                let mut after = after_seq;
                let last = hub_bg
                    .db()
                    .thread(thread)
                    .await?
                    .map(|t| t.last_seq)
                    .unwrap_or(0);
                if after > last {
                    send_json(&tx_bg, &HubToApp::Reset { thread });
                    after = 0;
                }
                if let Some(turns) = tail.filter(|n| *n > 0) {
                    let (from, earlier) = hub_bg.tail_start(thread, turns as i64).await?;
                    if after == 0 || (earlier && after < from - 1) {
                        let mut h = hub_bg
                            .history_before(thread, i64::MAX, turns as i64)
                            .await?;
                        crate::hub::threads::slim_events(&mut h.events);
                        after = h.events.last().map(|e| e.seq).unwrap_or(after);
                        send_json(
                            &tx_bg,
                            &HubToApp::Window {
                                thread,
                                events: h.events,
                                from_seq: h.from_seq,
                                earlier: h.earlier,
                            },
                        );
                    }
                }
                if after < last {
                    loop {
                        let mut events = hub_bg.db().events_after(thread, after, 500).await?;
                        let n = events.len();
                        if let Some(last_ev) = events.last() {
                            after = last_ev.seq;
                        }
                        if n > 0 {
                            crate::hub::threads::slim_events(&mut events);
                            send_json(&tx_bg, &HubToApp::Events { thread, events });
                        }
                        if n < 500 {
                            break;
                        }
                    }
                }
                anyhow::Ok(after)
            }
            .await?;
            if let Some(status) = hub.live_status(thread).await {
                send_json(tx, &HubToApp::Status { thread, status });
            }
            send_json(
                tx,
                &HubToApp::Queue {
                    thread,
                    items: hub.queued(thread).await,
                },
            );
            reply(Subscribed { last_seq: after }, |r| r.subscribe)?
        }
        AppCall::Unsubscribe { thread } => {
            if subs.lock().unwrap().remove(&thread) {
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
                if subs.lock().unwrap().insert(id) {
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
    use super::said_once;

    #[test]
    fn a_dropped_runners_error_says_each_cause_once() {
        let reset = anyhow::anyhow!("Connection reset without closing handshake")
            .context("WebSocket protocol error: Connection reset without closing handshake")
            .context("WebSocket protocol error: Connection reset without closing handshake");
        assert_eq!(
            said_once(&reset),
            "WebSocket protocol error: Connection reset without closing handshake"
        );
        let full = anyhow::anyhow!("disk full").context("couldn't save the event");
        assert_eq!(said_once(&full), "couldn't save the event: disk full");
    }
}
