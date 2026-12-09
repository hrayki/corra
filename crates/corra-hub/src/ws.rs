use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use corra_proto::app::{AppCall, AppRequest, HubToApp};
use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

use crate::auth::AppState;
use crate::hub::{HubRef, Outbound, RunnerConn};

pub async fn runner_ws(
    State(AppState { hub, .. }): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(machine) = hub.auth_machine_bearer(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if hub
        .runners
        .lock()
        .unwrap()
        .get(&machine)
        .is_some_and(|c| !c.tx.is_closed())
    {
        tracing::warn!(%machine, "refused a second connection with a token that's already connected");
        return (StatusCode::CONFLICT, "this machine is already connected").into_response();
    }
    ws.max_message_size(64 << 20)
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
    let RunnerMsg::Hello {
        protocol,
        info,
        threads,
        waiting,
    } = serde_json::from_str(&text)?
    else {
        return Err(anyhow!("expected hello"));
    };
    if protocol != PROTOCOL_VERSION {
        return Err(anyhow!(
            "runner speaks protocol {protocol}, hub {PROTOCOL_VERSION}"
        ));
    }
    if !hub.db.set_machine_connected(machine)? {
        writer.abort();
        return Err(anyhow!("the machine was removed"));
    }
    hub.db.set_machine_info(machine, &info)?;

    let threads: Vec<_> = threads
        .into_iter()
        .filter(|t| owns(&hub, machine, t.thread))
        .collect();
    let live: HashSet<ThreadId> = threads.iter().map(|t| t.thread).collect();
    let mut acks = vec![];
    for t in &threads {
        acks.push((t.thread, hub.db.runner_seq(t.thread)?));
    }
    for t in hub.db.threads_on_machine(machine)? {
        if !live.contains(&t.id) {
            hub.background_gone(t.id);
        }
        if !live.contains(&t.id)
            && matches!(
                t.status,
                ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
            )
            && !hub.start_pending(&t)?
        {
            hub.hub_notice(
                t.id,
                NoticeLevel::Warning,
                "The machine restarted; the agent stopped mid-turn.",
            );
            if !hub.close_open_turn(t.id)? {
                hub.tell_follower_text(t.id, "stopped mid-turn because its machine restarted");
            }
            hub.set_thread_status(t.id, ThreadStatus::Idle)?;
        }
    }
    hub.restore_background(&threads);
    hub.resume_calls(machine, waiting, &tx)?;
    let old = hub.runners.lock().unwrap().insert(
        machine,
        RunnerConn {
            tx: tx.clone(),
            live,
            prepared: HashSet::new(),
            conn_id,
        },
    );
    drop(old);
    let _ = tx.send(HubMsg::Welcome {
        machine,
        acks,
        runner: crate::files::runner_build(),
        git_token: hub.git_token(machine),
        managed: hub.makes_machine(machine),
    });
    hub.runner_up.notify_waiters();
    hub.redeliver_to(machine);
    hub.touch_machine(machine);
    hub.publish_machine(machine);
    tracing::info!(%machine, host = %info.hostname, "runner connected");

    let result: Result<()> = async {
        loop {
            if *shutdown.borrow() {
                break;
            }
            let msg = tokio::select! {
                _ = shutdown.changed() => break,
                _ = removed.changed() => {
                    if hub.is_removed(machine) {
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
            let msg: RunnerMsg = match serde_json::from_str(&text) {
                Ok(m) => m,
                Err(e) => {
                    tracing::warn!("bad runner message: {e}");
                    continue;
                }
            };
            handle_runner_msg(&hub, machine, &tx, msg).await?;
        }
        Ok(())
    }
    .await;

    {
        let mut runners = hub.runners.lock().unwrap();
        if runners.get(&machine).map(|c| c.conn_id) == Some(conn_id) {
            runners.remove(&machine);
        }
    }
    if !hub.runner_connected(machine) {
        if let Ok(Some(m)) = hub.db.machine(machine)
            && m.status == MachineStatus::Connected
        {
            hub.db.set_machine_status(machine, MachineStatus::Offline)?;
        }
        hub.publish_machine(machine);
    }
    writer.abort();
    tracing::info!(%machine, "runner disconnected");
    result
}

fn owns(hub: &HubRef, machine: MachineId, thread: ThreadId) -> bool {
    matches!(hub.db.thread(thread), Ok(Some(t)) if t.machine == Some(machine))
}

async fn handle_runner_msg(
    hub: &HubRef,
    machine: MachineId,
    tx: &mpsc::UnboundedSender<HubMsg>,
    msg: RunnerMsg,
) -> Result<()> {
    match msg {
        RunnerMsg::Hello { .. } => {}
        RunnerMsg::SyncLocalThread {
            thread,
            title,
            agent,
            cwd,
            settings,
            session_id,
            created_at,
            updated_at,
        } => {
            match hub.sync_local_thread(
                machine,
                crate::hub::LocalThreadSync {
                    thread,
                    title,
                    agent,
                    cwd,
                    settings,
                    session_id,
                    created_at,
                    updated_at,
                },
            ) {
                Ok(seq) => {
                    let _ = tx.send(HubMsg::Ack { thread, seq });
                }
                Err(e) => {
                    tracing::warn!(%machine, %thread, "local thread sync refused: {e:#}");
                }
            }
        }
        RunnerMsg::Event {
            thread,
            seq,
            ts,
            event,
        } => {
            if !owns(hub, machine, thread) {
                return Ok(());
            }
            hub.append(thread, Some(seq), ts, event)?;
            let _ = tx.send(HubMsg::Ack { thread, seq });
        }
        RunnerMsg::Delta {
            thread,
            turn,
            item,
            parent,
            delta,
        } => {
            if !owns(hub, machine, thread) {
                return Ok(());
            }
            hub.publish(Outbound::Thread(
                thread,
                HubToApp::Delta {
                    delta: LiveDelta {
                        thread,
                        turn,
                        item,
                        parent,
                        delta,
                    },
                },
            ));
        }
        RunnerMsg::ThreadStatus { thread, status } => {
            if !owns(hub, machine, thread) {
                return Ok(());
            }
            hub.runner_status(thread, status)?;
        }
        RunnerMsg::Status { thread, status } => {
            if owns(hub, machine, thread) {
                hub.set_live_status(thread, status);
            }
        }
        RunnerMsg::AgentUsage { usage } => {
            crate::usage::ingest_usage(hub, usage);
        }
        RunnerMsg::Agents { agents } => hub.runner_agents(machine, agents)?,
        RunnerMsg::TermOutput { term, data } => {
            let owner = hub.terms.lock().unwrap().get(&term).copied();
            if let Some((thread, m)) = owner
                && m == machine
            {
                hub.touch_machine(machine);
                hub.publish(Outbound::Thread(
                    thread,
                    HubToApp::TermOutput { thread, term, data },
                ));
            }
        }
        RunnerMsg::TermExit { term } => {
            let owner = hub.terms.lock().unwrap().remove(&term);
            if let Some((thread, m)) = owner
                && m == machine
            {
                hub.publish(Outbound::Thread(
                    thread,
                    HubToApp::TermExit { thread, term },
                ));
            }
        }
        RunnerMsg::Took { delivery } => hub.took(&delivery),
        RunnerMsg::ThreadEnded { thread, error } => {
            if let Some(c) = hub.runners.lock().unwrap().get_mut(&machine) {
                c.live.remove(&thread);
            }
            if owns(hub, machine, thread) {
                let status = if error.is_some() {
                    ThreadStatus::Error
                } else {
                    ThreadStatus::Idle
                };
                hub.runner_status(thread, status)?;
            }
        }
        RunnerMsg::Reply { id, ok, err } => {
            hub.resolve_pending(
                machine,
                id,
                match err {
                    Some(e) => Err(e),
                    None => Ok(ok.unwrap_or(Value::Null)),
                },
            );
        }
        RunnerMsg::Call {
            id,
            thread,
            turn,
            action,
            input,
        } => {
            if !owns(hub, machine, thread) {
                let _ = tx.send(HubMsg::CallResult {
                    id,
                    ok: None,
                    err: Some("not your thread".into()),
                });
                return Ok(());
            }
            let hub = hub.clone();
            let route = crate::hub::CallRoute::new(machine, id, tx.clone());
            tokio::spawn(async move {
                let r = crate::tools::call_routed(
                    &hub,
                    machine,
                    Some(&route),
                    thread,
                    &turn,
                    &action,
                    input,
                )
                .await;
                route.reply(r);
                hub.forget_route(&route);
            });
        }
    }
    Ok(())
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
    let Some(session) = crate::auth::request_session(&hub, &auth, &jar, &headers, token) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let device = crate::notify::Device::new(
        q.client.as_deref(),
        q.mobile.as_deref(),
        headers.get("user-agent").and_then(|v| v.to_str().ok()),
    );
    ws.protocols(["corra.v1"])
        .max_message_size(64 << 20)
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

struct Connected(HubRef, u64);

impl Drop for Connected {
    fn drop(&mut self) {
        crate::notify::disconnected(&self.0, self.1);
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
    let _connected = Connected(hub.clone(), client.id);
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let (close_tx, mut close_rx) = tokio::sync::oneshot::channel::<()>();
    let mut sub = hub.apps.subscribe();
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
            if !crate::auth::session_exists(&hub, &client.session) {
                signed_out = true;
                return Ok(());
            }
            crate::auth::touch_session(&hub, &client.session);
        }
        send_json(&tx, &hub.snapshot()?);
        for status in hub.project_status_messages() {
            send_json(&tx, &status);
        }
        for usage in hub.usage_messages() {
            send_json(&tx, &usage);
        }
        for working in hub.working_messages() {
            send_json(&tx, &working);
        }
        for sent in hub.sent_messages() {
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
            let req: AppRequest = match serde_json::from_str(&text) {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!("bad app message: {e}");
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
        if tokio::time::timeout(Duration::from_secs(2), &mut writer)
            .await
            .is_err()
        {
            writer.abort();
        }
    } else {
        writer.abort();
    }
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
        AppCall::Ping => Value::Null,
        AppCall::Presence { focused } => {
            crate::notify::set_presence(hub, client.id, focused);
            Value::Null
        }
        AppCall::PushKey => json!({
            "key": crate::notify::public_key(hub)?,
            "on": crate::notify::subscribed(hub, &client.session),
        }),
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
            )?;
            Value::Null
        }
        AppCall::PushUnsubscribe => {
            crate::notify::unsubscribe(hub, &client.session)?;
            Value::Null
        }
        AppCall::PushTest => {
            crate::notify::test(hub, &client.session);
            Value::Null
        }
        AppCall::Sessions => crate::auth::list_sessions(hub, Some(&client.session))?,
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
            let after = tokio::task::spawn_blocking(move || -> Result<i64> {
                let mut after = after_seq;
                let last = hub_bg.db.thread(thread)?.map(|t| t.last_seq).unwrap_or(0);
                if after > last {
                    send_json(&tx_bg, &HubToApp::Reset { thread });
                    after = 0;
                }
                if let Some(turns) = tail.filter(|n| *n > 0) {
                    let (from, earlier) = hub_bg.tail_start(thread, turns as i64)?;
                    if after == 0 || (earlier && after < from - 1) {
                        let mut h = hub_bg.history_before(thread, i64::MAX, turns as i64)?;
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
                        let mut events = hub_bg.db.events_after(thread, after, 500)?;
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
                Ok(after)
            })
            .await??;
            if let Some(status) = hub.live_status(thread) {
                send_json(tx, &HubToApp::Status { thread, status });
            }
            send_json(
                tx,
                &HubToApp::Queue {
                    thread,
                    items: hub.queued(thread),
                },
            );
            json!({ "last_seq": after })
        }
        AppCall::Unsubscribe { thread } => {
            if subs.lock().unwrap().remove(&thread) {
                hub.watch(thread, false);
            }
            Value::Null
        }
        call @ (AppCall::CreateThread { .. } | AppCall::ForkThread { .. }) => {
            let asked = matches!(&call, AppCall::CreateThread { input, .. } if !input.is_empty());
            let v = crate::calls::exec_call(hub, call).await?;
            if let Some(id) = v["id"].as_str().and_then(|s| s.parse::<ThreadId>().ok()) {
                if asked {
                    hub.note_sent(id);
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
                hub.note_sent(thread);
            }
            v
        }
    })
}
