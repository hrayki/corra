use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use corra_proto::app::{AppCall, AppRequest, HubToApp};
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest};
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
        takes,
        prompt,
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
    hub.resume_calls(machine, waiting, &tx)?;
    let old = hub.runners.lock().unwrap().insert(
        machine,
        RunnerConn {
            tx: tx.clone(),
            live,
            prepared: HashSet::new(),
            conn_id,
            takes,
            prompt,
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
    if takes {
        hub.redeliver_to(machine);
    }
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
        RunnerMsg::Took { delivery, taken } => hub.took(machine, delivery, taken),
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
            let v = exec_call(hub, call).await?;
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
            let v = exec_call(hub, other).await?;
            if let Some(thread) = sent {
                hub.note_sent(thread);
            }
            v
        }
    })
}

const EARLIER_TURNS: i64 = 6;

pub fn is_credential(name: &str) -> bool {
    !(name.starts_with("env.")
        || name.starts_with("machine_token.")
        || name.starts_with("push.")
        || name == "key-check")
}

pub fn exec_call<'a>(
    hub: &'a HubRef,
    call: AppCall,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send + 'a>> {
    Box::pin(exec_call_inner(hub, call))
}

async fn exec_call_inner(hub: &HubRef, call: AppCall) -> Result<Value> {
    Ok(match call {
        AppCall::Earlier {
            thread,
            before_seq,
            to_seq,
        } => {
            let hub = hub.clone();
            let h = tokio::task::spawn_blocking(move || -> Result<_> {
                let turns = match to_seq {
                    Some(to) => EARLIER_TURNS.max(hub.turns_down_to(thread, before_seq, to)?),
                    None => EARLIER_TURNS,
                };
                let mut h = hub.history_before(thread, before_seq, turns)?;
                crate::hub::threads::slim_events(&mut h.events);
                Ok(h)
            })
            .await??;
            json!({ "events": h.events, "from_seq": h.from_seq, "earlier": h.earlier })
        }
        AppCall::EventDetail { thread, seq } => {
            let hub = hub.clone();
            let ev = tokio::task::spawn_blocking(move || hub.db.event_at(thread, seq)).await??;
            serde_json::to_value(ev.ok_or_else(|| anyhow!("no such event"))?)?
        }
        AppCall::Find { thread, query } => {
            let hub = hub.clone();
            serde_json::to_value(
                tokio::task::spawn_blocking(move || hub.find(thread, &query)).await??,
            )?
        }
        AppCall::Subscribe { .. }
        | AppCall::Unsubscribe { .. }
        | AppCall::Presence { .. }
        | AppCall::PushKey
        | AppCall::PushSubscribe { .. }
        | AppCall::PushUnsubscribe
        | AppCall::PushTest
        | AppCall::Ping => Value::Null,
        AppCall::CreateProject {
            name,
            repos,
            machine,
            path,
            provider,
            kind,
            size,
            setup,
            env,
            permission_mode,
            allow_main,
            trusted,
        } => serde_json::to_value(hub.create_project(crate::hub::NewProject {
            name,
            repos,
            machine,
            path,
            provider,
            kind,
            size,
            setup,
            env,
            permission_mode,
            allow_main: allow_main.unwrap_or(false),
            trusted: trusted.unwrap_or(false),
        })?)?,
        AppCall::AddRepo { project, github } => {
            let mut p = hub
                .db
                .project(project)?
                .ok_or_else(|| anyhow!("no such project"))?;
            let full = github.trim().trim_end_matches(".git").to_string();
            let short = full.rsplit('/').next().unwrap_or(&full).to_string();
            if !full.contains('/') {
                anyhow::bail!("give the repo as owner/name");
            }
            if !p.repos.iter().any(|r| r.name == short) {
                p.repos.push(Repo {
                    name: short,
                    github: Some(full),
                });
                hub.db.update_project(&p)?;
                hub.publish_project(&p);
            }
            let awake = hub
                .db
                .machines()?
                .into_iter()
                .find(|m| m.project == Some(p.id) && hub.runner_connected(m.id));
            if let Some(m) = awake {
                let hub = hub.clone();
                tokio::spawn(async move {
                    let _ = crate::kit::prepare(&hub, &p, m.id).await;
                });
            }
            Value::Null
        }
        AppCall::RemoveRepo { project, name } => {
            serde_json::to_value(hub.remove_repo(project, &name)?)?
        }
        AppCall::DeleteProject { project } => {
            hub.delete_project(project).await?;
            Value::Null
        }
        AppCall::WakeProject { project } => {
            let m = hub.wake_project(project).await?;
            json!({ "machine": m })
        }
        AppCall::SleepProject { project } => {
            hub.sleep_project(project).await?;
            Value::Null
        }
        AppCall::RerunSetup { project } => serde_json::to_value(hub.rerun_setup(project).await?)?,
        AppCall::ProjectSetupLog { project } => hub.project_runtime_info(project)?,
        AppCall::ResetMachine { project } => {
            crate::lifecycle::reset_project(hub, project).await?;
            Value::Null
        }
        AppCall::ListRepos => crate::github::list_repos(hub).await?,
        AppCall::ListSetups => json!(crate::kit::setups(hub).await?),
        AppCall::ListEnv => serde_json::to_value(hub.env_secrets()?)?,
        AppCall::SetEnv {
            key,
            label,
            var,
            value,
        } => serde_json::to_value(hub.save_env(key.as_deref(), &label, &var, value.as_deref())?)?,
        AppCall::DeleteEnv { key } => {
            hub.delete_env(&key)?;
            Value::Null
        }
        AppCall::CreateThread {
            project,
            agent,
            machine,
            cwd,
            settings,
            input,
            fresh,
            max_hours,
        } => serde_json::to_value(
            hub.create_thread_full(
                project,
                agent,
                machine,
                cwd,
                settings,
                input,
                fresh.unwrap_or(false),
                max_hours,
            )
            .await?,
        )?,
        AppCall::Send {
            thread,
            input,
            settings,
            queue,
            client_id,
        } => {
            let queued = hub
                .send_once(thread, input, settings, queue, client_id)
                .await?;
            json!({ "queued": queued })
        }
        AppCall::DeleteThread { thread } => {
            crate::reminders::clear_thread(hub, thread);
            crate::lifecycle::retire_thread_ephemeral(hub, thread).await;
            hub.delete_trashed(thread)?;
            Value::Null
        }
        AppCall::Unqueue { thread, item, send } => {
            let queued = hub
                .unqueue(thread, &item)
                .ok_or_else(|| anyhow!("that message already went"))?;
            if send {
                hub.send(thread, queued.input, None, false).await?;
            }
            Value::Null
        }
        AppCall::Interrupt { thread } => json!({ "unsent": hub.interrupt(thread)? }),
        AppCall::MarkSeen { thread, seq } => {
            hub.mark_seen(thread, seq)?;
            Value::Null
        }
        AppCall::MarkUnread { thread } => {
            hub.mark_unread(thread)?;
            Value::Null
        }
        AppCall::SetResume { thread, on } => {
            crate::schedule::set_resume(hub, thread, on)?;
            Value::Null
        }
        AppCall::CancelReminder { thread, reminder } => {
            crate::reminders::cancel(hub, thread, &reminder)?;
            Value::Null
        }
        AppCall::StopAgent { thread, tool } => {
            hub.stop_task(thread, tool)?;
            Value::Null
        }
        AppCall::Respond {
            thread,
            request,
            response,
        } => {
            hub.until_attached(&request).await;
            hub.respond(thread, request, response)?;
            Value::Null
        }
        AppCall::AnswerSecret {
            thread,
            request,
            value,
        } => {
            hub.until_attached(&request).await;
            hub.answer_secret(thread, request, value)?;
            Value::Null
        }
        AppCall::UpdateThread {
            thread,
            title,
            pinned,
            settled,
            hidden,
            settings,
        } => {
            let mut t = hub
                .db
                .thread(thread)?
                .ok_or_else(|| anyhow!("no such thread"))?;
            let now = now_ms();
            if let Some(title) = title {
                t.title = title;
            }
            if let Some(p) = pinned {
                t.pinned_at = p.then_some(now);
            }
            if let Some(s) = settled {
                t.settled_at = s.then_some(now);
            }
            if let Some(h) = hidden {
                t.hidden_at = h.then_some(now);
                if h {
                    crate::reminders::clear_thread(hub, thread);
                }
            }
            hub.db.update_thread(&t)?;
            hub.publish_thread(&t);
            if settled == Some(true) || hidden == Some(true) {
                let hub_bg = hub.clone();
                tokio::spawn(async move {
                    crate::lifecycle::retire_thread_ephemeral(&hub_bg, thread).await;
                });
            }
            if let Some(s) = settings {
                hub.update_settings(thread, s)?;
            }
            Value::Null
        }
        AppCall::MoveThread { thread, machine } => {
            serde_json::to_value(hub.move_thread(thread, machine).await?)?
        }
        AppCall::ForkThread { thread, turn } => {
            serde_json::to_value(hub.fork_thread(thread, turn).await?)?
        }
        AppCall::RewindThread { thread, turn } => {
            hub.rewind_thread(thread, turn).await?;
            Value::Null
        }
        AppCall::UpdateMachine {
            machine,
            name,
            use_hub_claude,
            apply_kit,
        } => {
            let m = hub
                .db
                .machine(machine)?
                .ok_or_else(|| anyhow!("no such machine"))?;
            if let Some(n) = name {
                let n = n.trim();
                if !n.is_empty() {
                    hub.db.set_machine_name(machine, n)?;
                }
            }
            if (use_hub_claude.is_some() || apply_kit.is_some()) && m.provider == "existing" {
                let mut prefs = hub.machine_prefs_for(machine, &m.provider);
                let kit_changed = apply_kit.is_some_and(|v| v != prefs.apply_kit);
                if let Some(v) = use_hub_claude {
                    prefs.use_hub_claude = v;
                }
                if let Some(v) = apply_kit {
                    prefs.apply_kit = v;
                }
                hub.set_machine_prefs(machine, prefs)?;
                if kit_changed && let Some(c) = hub.runners.lock().unwrap().get_mut(&machine) {
                    c.prepared.clear();
                }
            }
            hub.publish_machine(machine);
            Value::Null
        }
        AppCall::CreatePairingCode { name } => {
            let (code, expires_in) = hub.create_machine_pairing_code(name);
            let hub_url = hub.providers.hub_url.trim_end_matches('/').to_string();
            let command = format!("corra-runner pair --hub {hub_url} --code {code}");
            json!({
                "code": code,
                "expires_in": expires_in,
                "hub_url": hub_url,
                "command": command,
            })
        }
        AppCall::UpdateRunner { machine } => {
            if !hub.runner_connected(machine) {
                anyhow::bail!("that machine isn't connected");
            }
            hub.runner_request_timeout(
                machine,
                RunnerRequest::UpdateRunner,
                Duration::from_secs(15),
            )
            .await?
        }
        AppCall::DbStats => json!({ "db_bytes": hub.db.size_bytes().ok() }),
        AppCall::HubVersion { check } => {
            serde_json::to_value(crate::update::status(hub, check).await)?
        }
        AppCall::SwitchHub { version } => {
            crate::update::switch(&version).await?;
            Value::Null
        }
        AppCall::Sessions => crate::auth::list_sessions(hub, None)?,
        AppCall::RevokeSession { session } => {
            crate::auth::revoke_session(hub, &session)?;
            Value::Null
        }
        AppCall::GetSettings => hub.settings(),
        AppCall::SetSettings { settings } => {
            let mut cur = hub.settings();
            if let (Some(c), Some(n)) = (cur.as_object_mut(), settings.as_object()) {
                for (k, v) in n {
                    c.insert(k.clone(), v.clone());
                }
            }
            hub.db.kv_set("settings", &cur.to_string())?;
            hub.publish(Outbound::All(HubToApp::Settings {
                settings: cur.clone(),
            }));
            cur
        }
        AppCall::SetPick { agent, settings } => {
            serde_json::to_value(hub.set_pick(agent, &settings)?)?
        }
        AppCall::RefreshUsage { agent } => crate::usage::refresh_for(hub, agent).await?,
        AppCall::UsageStats { range, thread } => {
            let hub = hub.clone();
            serde_json::to_value(
                tokio::task::spawn_blocking(move || hub.db.usage_report(range, thread, now_ms()))
                    .await??,
            )?
        }
        AppCall::SetSecret { name, value } => {
            let name = name.trim();
            if name.is_empty()
                || !is_credential(name)
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
            {
                anyhow::bail!("a credential name may use letters, digits, '.', '_' and '-'");
            }
            hub.secrets.set(name, value.trim())?;
            if name == "claude.token" {
                hub.usage.reset(AgentKind::Claude);
                crate::usage::publish_current(hub, AgentKind::Claude);
            }
            if name == crate::exa::SECRET_NAME {
                hub.exa.invalidate();
            }
            Value::Null
        }
        AppCall::DeleteSecret { name } => {
            if !is_credential(&name) {
                anyhow::bail!("there's no credential called {name}");
            }
            hub.secrets.delete(&name)?;
            if name == "claude.token" {
                hub.usage.reset(AgentKind::Claude);
                crate::usage::publish_current(hub, AgentKind::Claude);
            }
            if name == crate::exa::SECRET_NAME {
                hub.exa.invalidate();
            }
            Value::Null
        }
        AppCall::ListProviders => serde_json::to_value(hub.providers.info(hub))?,
        AppCall::ListTools => serde_json::to_value(crate::tools::info(hub))?,
        AppCall::ListSecrets => json!(
            hub.secrets
                .names()?
                .into_iter()
                .filter(|n| is_credential(n))
                .collect::<Vec<_>>()
        ),
        AppCall::RemoveMachine { machine } => {
            crate::lifecycle::remove_paired(hub, machine).await?;
            Value::Null
        }
        AppCall::DestroyMachine { machine } => {
            crate::lifecycle::delete_machine(hub, machine).await?;
            Value::Null
        }
        AppCall::UpdateProject {
            project,
            repos,
            default_machine,
            provider,
            kind,
            size,
            settings,
            setup,
            env,
            allow_main,
            trusted,
        } => {
            let mut p = hub
                .db
                .project(project)?
                .ok_or_else(|| anyhow!("no such project"))?;
            if let Some(r) = repos {
                p.repos = r;
            }
            if let Some(s) = setup {
                p.setup = Some(s.trim().to_string()).filter(|s| !s.is_empty());
            }
            if let Some(e) = env {
                p.env = hub.resolve_env(&e, false)?;
            }
            if let Some(a) = allow_main {
                p.allow_main = a;
            }
            if let Some(t) = trusted {
                p.trusted = t;
            }
            if let Some(m) = default_machine {
                p.default_machine = Some(m);
            }
            if let Some(s) = settings {
                p.settings = s;
            }
            hub.place_project(&mut p, provider, kind, size)?;
            hub.db.update_project(&p)?;
            crate::lifecycle::retire_moved(hub, p.id);
            hub.publish_project(&p);
            serde_json::to_value(p)?
        }
        AppCall::TermOpen { thread, cols, rows } => {
            let (t, m) = hub.machine_for_thread(thread).await?;
            hub.compact_woke.lock().unwrap().remove(&m);
            let term = format!("t{}", new_id().simple());
            hub.terms.lock().unwrap().insert(term.clone(), (thread, m));
            if let Err(e) = hub
                .runner_request(
                    m,
                    RunnerRequest::TermOpen {
                        term: term.clone(),
                        cwd: t.cwd.clone(),
                        cols,
                        rows,
                    },
                )
                .await
            {
                hub.terms.lock().unwrap().remove(&term);
                return Err(e);
            }
            json!({ "term": term })
        }
        AppCall::TermAttach { thread, term } => {
            let m = term_machine(hub, thread, &term)?;
            hub.runner_request(m, RunnerRequest::TermAttach { term })
                .await?
        }
        AppCall::TermInput { thread, term, data } => {
            let m = term_machine(hub, thread, &term)?;
            hub.send_runner_pub(m, HubMsg::TermInput { term, data })?;
            Value::Null
        }
        AppCall::TermResize {
            thread,
            term,
            cols,
            rows,
        } => {
            let m = term_machine(hub, thread, &term)?;
            hub.send_runner_pub(m, HubMsg::TermResize { term, cols, rows })?;
            Value::Null
        }
        AppCall::TermClose { thread, term } => {
            let m = term_machine(hub, thread, &term)?;
            hub.send_runner_pub(m, HubMsg::TermClose { term })?;
            Value::Null
        }
        AppCall::Changes { thread } => {
            let (t, m) = hub.machine_for_thread(thread).await?;
            hub.runner_request(m, RunnerRequest::Changes { cwd: t.cwd })
                .await?
        }
        AppCall::ThreadPr {
            thread,
            repo,
            branch,
        } => {
            let t = hub
                .db
                .thread(thread)?
                .ok_or_else(|| anyhow!("no such thread"))?;
            let p = hub
                .db
                .project(t.project)?
                .ok_or_else(|| anyhow!("no such project"))?;
            crate::github::branch_pr(hub, &p, repo.as_deref(), &branch).await?
        }
        AppCall::ListFolders { machine, path } => {
            hub.runner_request(machine, RunnerRequest::Folders { path })
                .await?
        }
        AppCall::ClaudeSessions { machine } => crate::import::sessions(hub, machine).await?,
        AppCall::ImportSession {
            machine,
            session,
            project,
        } => crate::import::session(hub, machine, &session, project).await?,
        AppCall::ListDir { thread, path } => {
            let (t, m) = hub.machine_for_thread(thread).await?;
            hub.runner_request(
                m,
                RunnerRequest::ListDir {
                    path: resolve(&t.cwd, &path),
                },
            )
            .await?
        }
        AppCall::ReadFile { thread, path } => {
            let (t, m) = hub.machine_for_thread(thread).await?;
            hub.runner_request(
                m,
                RunnerRequest::ReadFile {
                    path: resolve(&t.cwd, &path),
                    max_bytes: 4 << 20,
                },
            )
            .await?
        }
        AppCall::PrepareDownload { thread, path } => {
            let t = hub
                .db
                .thread(thread)?
                .ok_or_else(|| anyhow!("no such thread"))?;
            let ticket = hub.downloads.prepare(thread, resolve(&t.cwd, &path));
            json!({ "url": format!("/download/{ticket}") })
        }
        AppCall::Git { thread, repo, args } => {
            let (t, m) = hub.machine_for_thread(thread).await?;
            let cwd = match repo.as_deref() {
                None | Some(".") | Some("") => t.cwd.clone(),
                Some(r) if !r.contains("..") && !r.starts_with('/') => format!("{}/{}", t.cwd, r),
                Some(_) => anyhow::bail!("bad repo name"),
            };
            hub.runner_request(m, RunnerRequest::Git { cwd, args })
                .await?
        }
    })
}

fn term_machine(hub: &HubRef, thread: ThreadId, term: &str) -> Result<MachineId> {
    match hub.terms.lock().unwrap().get(term) {
        Some((t, m)) if *t == thread => Ok(*m),
        _ => Err(anyhow!("that terminal has closed")),
    }
}

fn resolve(cwd: &str, path: &str) -> String {
    if path.starts_with('/') || path.starts_with('~') {
        path.to_string()
    } else if path.is_empty() || path == "." {
        cwd.to_string()
    } else {
        format!("{}/{}", cwd.trim_end_matches('/'), path)
    }
}
