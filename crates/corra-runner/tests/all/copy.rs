use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use corra_core::clock::Hlc;
use corra_core::threads::ThreadChange;
use corra_hub::db::NewMachine;
use corra_hub::hub::{Hub, HubRef, NewProject, hash_token, new_token};
use corra_proto::runner::{CopiedEvent, CopyItem, HubMsg, RunnerMsg};
use corra_proto::*;
use corra_runner::copy::{Copy, Sync};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::linked::{
    copy_conn, insert_copy_event, own_state, queue_acked, queue_event, queue_events, set_own_state,
};

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Rig {
    _dir: tempfile::TempDir,
    hub: HubRef,
    addr: SocketAddr,
    laptop: MachineId,
    cloud: MachineId,
    token: String,
    project: ProjectId,
}

async fn build_hub(dir: &Path, addr: SocketAddr) -> (HubRef, axum::Router) {
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: format!("http://{addr}"),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    (built.state.hub.clone(), built.router)
}

async fn bind_addr() -> (tokio::net::TcpListener, SocketAddr) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    (listener, addr)
}

async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (hub, router) = build_hub(dir.path(), addr).await;
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let token = new_token("cm");
    let laptop = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
        })
        .await
        .unwrap();
    let cloud = hub
        .db()
        .insert_machine(NewMachine {
            name: "cloud".into(),
            provider: "modal".into(),
            kind: None,
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Offline,
        })
        .await
        .unwrap();
    let project = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some(EXISTING_PROVIDER.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    Rig {
        _dir: dir,
        hub,
        addr,
        laptop: laptop.id,
        cloud: cloud.id,
        token,
        project: project.id,
    }
}

fn thread_row(project: ProjectId, machine: Option<MachineId>, title: &str) -> Thread {
    Thread {
        id: new_id(),
        project,
        title: title.into(),
        agent: AgentKind::Claude,
        machine,
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 1,
        updated_at: 1,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    }
}

async fn add_thread(rig: &Rig, machine: Option<MachineId>, title: &str) -> Thread {
    let t = thread_row(rig.project, machine, title);
    rig.hub.db().insert_thread(&t).await.unwrap();
    t
}

fn notice(text: &str) -> Event {
    Event::Notice {
        level: NoticeLevel::Info,
        text: text.into(),
    }
}

async fn append_notice(hub: &Hub, thread: ThreadId, text: &str) {
    hub.append(thread, None, now_ms(), notice(text))
        .await
        .unwrap();
}

async fn append_turn(hub: &Hub, thread: ThreadId, turn: &str, ts: i64) {
    hub.append(
        thread,
        None,
        ts,
        Event::TurnStarted {
            turn: turn.into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
    )
    .await
    .unwrap();
    hub.append(
        thread,
        None,
        ts + 1,
        Event::TurnCompleted {
            turn: turn.into(),
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        },
    )
    .await
    .unwrap();
}

fn copy_path(data_dir: &Path) -> PathBuf {
    data_dir.join("copy.db")
}

async fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::time::timeout(Duration::from_secs(5), async move {
        loop {
            if let Some(v) = check() {
                return v;
            }
            tick.tick().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} never happened"))
}

fn spawn_runner(rig: &Rig, data_dir: PathBuf) -> tokio::task::JoinHandle<anyhow::Result<()>> {
    let local_socket = data_dir.join("local.sock");
    tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{}", rig.addr),
        token: rig.token.clone(),
        sync: false,
        update: false,
        local_socket: Some(local_socket),
        data_dir: Some(data_dir),
        first_retry: crate::RETRY,
    }))
}

async fn abort_runner(handle: tokio::task::JoinHandle<anyhow::Result<()>>) {
    handle.abort();
    assert!(handle.await.unwrap_err().is_cancelled());
}

async fn stop_runner(rig: &Rig, handle: tokio::task::JoinHandle<anyhow::Result<()>>) {
    abort_runner(handle).await;
    wait_until("runner disconnect", || {
        (!rig.hub.runner_attached(rig.laptop)).then_some(())
    })
    .await;
}

fn open_copy(data_dir: &Path) -> Copy {
    Copy::open(&copy_path(data_dir)).unwrap()
}

async fn copy_open(data_dir: &Path) -> Copy {
    wait_until("copy.db", || copy_path(data_dir).exists().then_some(())).await;
    wait_until("copy open", || Copy::open(&copy_path(data_dir)).ok()).await
}

async fn connect_ws(rig: &Rig) -> Ws {
    let mut req = format!("ws://{}/runner", rig.addr)
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "authorization",
        format!("Bearer {}", rig.token).parse().unwrap(),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let hello = RunnerMsg::Hello {
        protocol: PROTOCOL_VERSION,
        info: MachineInfo {
            runner_api: Some(RUNNER_API),
            ..Default::default()
        },
        threads: vec![],
        waiting: vec![],
        unsaved: vec![],
        fresh: false,
        copy: true,
        terms: vec![],
    };
    ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into()))
        .await
        .unwrap();
    wait_ws(&mut ws, |m| matches!(m, HubMsg::Welcome { .. })).await;
    ws
}

async fn recv_ws(ws: &mut Ws) -> HubMsg {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("the hub went quiet")
            .expect("the hub hung up")
            .unwrap();
        if let Message::Text(text) = msg {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

async fn wait_ws(ws: &mut Ws, mut find: impl FnMut(&HubMsg) -> bool) -> HubMsg {
    loop {
        let msg = recv_ws(ws).await;
        if find(&msg) {
            return msg;
        }
    }
}

async fn send_msgs(ws: &mut Ws, msgs: Vec<RunnerMsg>) {
    for msg in msgs {
        ws.send(Message::Text(serde_json::to_string(&msg).unwrap().into()))
            .await
            .unwrap();
    }
}

async fn drive_hub_msg(ws: &mut Ws, sync: &mut Sync, msg: HubMsg) {
    match msg {
        HubMsg::Pulled { items, last, more } => {
            send_msgs(ws, sync.on_pulled(items, last, more).unwrap().0).await;
        }
        HubMsg::Fetched {
            thread,
            start,
            events,
            last_seq,
            more,
        } => {
            send_msgs(
                ws,
                sync.on_fetched(thread, start, events, last_seq, more)
                    .unwrap(),
            )
            .await;
        }
        HubMsg::Changed { n } => {
            send_msgs(ws, sync.on_changed(n).unwrap()).await;
        }
        HubMsg::ChangeDone { id, error } => {
            assert!(error.is_none(), "hub refused change {id}: {error:?}");
            sync.change_done(&id).unwrap();
        }
        HubMsg::Ack {
            thread,
            seq,
            hub_seq,
        } => {
            sync.place_ack(thread, seq, hub_seq).unwrap();
        }
        HubMsg::Welcome { .. }
        | HubMsg::Shared { .. }
        | HubMsg::SaveSessions { .. }
        | HubMsg::Prompt { .. }
        | HubMsg::Interrupt { .. }
        | HubMsg::StopTask { .. }
        | HubMsg::SignIn { .. }
        | HubMsg::Respond { .. }
        | HubMsg::Settings { .. }
        | HubMsg::Stop { .. }
        | HubMsg::CleanupUploads { .. }
        | HubMsg::TermInput { .. }
        | HubMsg::TermResize { .. }
        | HubMsg::TermClose { .. }
        | HubMsg::Request { .. }
        | HubMsg::CallResult { .. }
        | HubMsg::CallWaits { .. }
        | HubMsg::Github { .. }
        | HubMsg::AgentToken { .. }
        | HubMsg::TunnelOpen { .. }
        | HubMsg::TunnelData { .. }
        | HubMsg::TunnelClose { .. }
        | HubMsg::PhoneInput { .. }
        | HubMsg::PhoneStop => {}
    }
}

async fn round_ready(rig: &Rig, ws: &mut Ws, sync: &mut Sync) {
    loop {
        let latest = rig.hub.db().latest_change().await.unwrap();
        if !sync.busy()
            && sync.copy().outbox().unwrap().is_empty()
            && sync.copy().cursor().unwrap() >= latest
        {
            return;
        }
        let msg = recv_ws(ws).await;
        drive_hub_msg(ws, sync, msg).await;
    }
}

async fn reconnect_round(rig: &Rig, sync: &mut Sync) -> Ws {
    wait_until("runner detached", || {
        (!rig.hub.runner_attached(rig.laptop)).then_some(())
    })
    .await;
    let mut ws = connect_ws(rig).await;
    send_msgs(&mut ws, sync.welcome(rig.laptop).unwrap()).await;
    round_ready(rig, &mut ws, sync).await;
    ws
}

#[tokio::test]
async fn a_fresh_copy_fills_from_the_hub_and_follows_a_rename() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let rig = rig().await;
    let own = add_thread(&rig, Some(rig.laptop), "own open").await;
    let own_settled = {
        let mut t = thread_row(rig.project, Some(rig.laptop), "own settled");
        t.settled_at = Some(100);
        rig.hub.db().insert_thread(&t).await.unwrap();
        t
    };
    let cloud = add_thread(&rig, Some(rig.cloud), "cloud open").await;
    let cloud_out = {
        let mut t = thread_row(rig.project, Some(rig.cloud), "cloud hidden");
        t.hidden_at = Some(100);
        rig.hub.db().insert_thread(&t).await.unwrap();
        t
    };
    append_notice(&rig.hub, own.id, "a").await;
    append_notice(&rig.hub, own.id, "b").await;
    append_notice(&rig.hub, own_settled.id, "settled").await;
    for i in 1..=5 {
        append_turn(&rig.hub, cloud.id, &format!("t{i}"), i * 10).await;
    }
    let data_dir = home.path().join("data");
    let runner = spawn_runner(&rig, data_dir.clone());
    let copy = copy_open(&data_dir).await;
    wait_until("copy filled", || {
        let ids: Vec<ThreadId> = copy.threads().ok()?.into_iter().map(|t| t.id).collect();
        (ids.contains(&own.id)
            && ids.contains(&own_settled.id)
            && ids.contains(&cloud.id)
            && !ids.contains(&cloud_out.id)
            && copy.events_after(own.id, 0).ok()?.len() == 2
            && copy.events_after(cloud.id, 0).ok()?.len() == 6
            && copy.copy_start(cloud.id).ok().flatten() == Some(5)
            && !copy.projects().ok()?.is_empty()
            && copy.machines().ok()?.len() == 2)
            .then_some(())
    })
    .await;
    let own_events: Vec<i64> = copy
        .events_after(own.id, 0)
        .unwrap()
        .into_iter()
        .map(|e| e.seq)
        .collect();
    assert_eq!(own_events, [1, 2]);
    let cloud_events: Vec<i64> = copy
        .events_after(cloud.id, 0)
        .unwrap()
        .into_iter()
        .map(|e| e.seq)
        .collect();
    assert_eq!(cloud_events, [5, 6, 7, 8, 9, 10]);
    let hub_projects: Vec<ProjectId> = rig
        .hub
        .db()
        .projects()
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    let mut copy_projects: Vec<ProjectId> =
        copy.projects().unwrap().into_iter().map(|p| p.id).collect();
    copy_projects.sort();
    let mut hub_projects = hub_projects;
    hub_projects.sort();
    assert_eq!(copy_projects, hub_projects);
    let mut copy_machines: Vec<MachineId> =
        copy.machines().unwrap().into_iter().map(|m| m.id).collect();
    copy_machines.sort();
    let mut hub_machines: Vec<MachineId> = rig
        .hub
        .db()
        .machines()
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    hub_machines.sort();
    assert_eq!(copy_machines, hub_machines);

    rig.hub
        .change_thread(
            own.id,
            corra_hub::hub::ThreadChange {
                title: Some("renamed".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    wait_until("copy rename", || {
        (copy.thread(own.id).ok().flatten()?.title == "renamed").then_some(())
    })
    .await;
    abort_runner(runner).await;
}

#[tokio::test]
async fn an_offline_copy_settle_survives_in_the_outbox_and_reaches_the_hub() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let rig = rig().await;
    let thread = add_thread(&rig, Some(rig.laptop), "before").await;
    let data_dir = home.path().join("data");
    let runner = spawn_runner(&rig, data_dir.clone());
    let copy = copy_open(&data_dir).await;
    wait_until("thread in copy", || {
        copy.thread(thread.id).ok().flatten().map(|_| ())
    })
    .await;
    stop_runner(&rig, runner).await;
    let copy = open_copy(&data_dir);
    let change = ThreadChange {
        settled: Some(true),
        ..Default::default()
    };
    copy.change(thread.id, &change).unwrap();
    assert!(
        copy.thread(thread.id)
            .unwrap()
            .unwrap()
            .settled_at
            .is_some()
    );
    let outbox = copy.outbox().unwrap();
    assert_eq!(outbox.len(), 1);
    assert_eq!(
        outbox[0].at.parse::<Hlc>().unwrap().node,
        rig.laptop.to_string()
    );
    assert!(copy.delete(thread.id).is_err());
    assert!(copy.thread(thread.id).unwrap().is_some());
    assert_eq!(copy.outbox().unwrap().len(), 1);
    assert!(
        rig.hub
            .db()
            .thread(thread.id)
            .await
            .unwrap()
            .unwrap()
            .settled_at
            .is_none()
    );
    let runner = spawn_runner(&rig, data_dir.clone());
    wait_until("settle synced", || {
        (copy.outbox().unwrap().is_empty()
            && copy.thread(thread.id).ok().flatten()?.settled_at.is_some())
        .then_some(())
    })
    .await;
    assert!(
        rig.hub
            .db()
            .thread(thread.id)
            .await
            .unwrap()
            .unwrap()
            .settled_at
            .is_some()
    );
    abort_runner(runner).await;
}

#[tokio::test]
async fn an_older_offline_change_loses_to_the_hubs_rename() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let rig = rig().await;
    let thread = add_thread(&rig, Some(rig.laptop), "start").await;
    let data_dir = home.path().join("data");
    let runner = spawn_runner(&rig, data_dir.clone());
    let copy = copy_open(&data_dir).await;
    wait_until("thread in copy", || {
        copy.thread(thread.id).ok().flatten().map(|_| ())
    })
    .await;
    stop_runner(&rig, runner).await;
    let old = Hlc {
        wall: now_ms() - 5_000,
        count: 0,
        node: rig.laptop.to_string(),
    };
    copy.change_recorded(
        thread.id,
        &ThreadChange {
            title: Some("stale".into()),
            ..Default::default()
        },
        Some(old),
    )
    .unwrap();
    assert_eq!(copy.thread(thread.id).unwrap().unwrap().title, "stale");
    rig.hub
        .change_thread(
            thread.id,
            corra_hub::hub::ThreadChange {
                title: Some("hub wins".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let runner = spawn_runner(&rig, data_dir.clone());
    wait_until("older change synced", || {
        (copy.outbox().unwrap().is_empty()
            && copy.thread(thread.id).ok().flatten()?.title == "hub wins")
            .then_some(())
    })
    .await;
    assert_eq!(
        rig.hub.db().thread(thread.id).await.unwrap().unwrap().title,
        "hub wins"
    );
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_thread_deleted_on_the_hub_while_offline_stays_gone() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let rig = rig().await;
    let thread = add_thread(&rig, Some(rig.laptop), "doomed").await;
    let other = add_thread(&rig, Some(rig.laptop), "other").await;
    append_notice(&rig.hub, thread.id, "keep").await;
    let data_dir = home.path().join("data");
    let runner = spawn_runner(&rig, data_dir.clone());
    let copy = copy_open(&data_dir).await;
    wait_until("thread in copy", || {
        (copy.thread(thread.id).ok().flatten().is_some()
            && copy.events_after(thread.id, 0).ok()?.len() == 1)
            .then_some(())
    })
    .await;
    stop_runner(&rig, runner).await;
    queue_event(
        &data_dir,
        thread.id,
        2,
        now_ms(),
        &notice("queued then deleted"),
    );
    rig.hub
        .change_thread(
            thread.id,
            corra_hub::hub::ThreadChange {
                hidden: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    rig.hub.delete_thread(thread.id).await.unwrap();
    let runner = spawn_runner(&rig, data_dir.clone());
    wait_until("gone from copy", || {
        (copy.thread(thread.id).ok().flatten().is_none()
            && copy.events_after(thread.id, 0).ok()?.is_empty()
            && queue_events(&data_dir, thread.id, 0).is_empty())
        .then_some(())
    })
    .await;
    rig.hub
        .change_thread(
            other.id,
            corra_hub::hub::ThreadChange {
                title: Some("moved on".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    wait_until("copy caught up after delete", || {
        (copy.thread(other.id).ok().flatten()?.title == "moved on").then_some(())
    })
    .await;
    assert!(copy.thread(thread.id).unwrap().is_none());
    assert!(copy.events_after(thread.id, 0).unwrap().is_empty());
    assert!(queue_events(&data_dir, thread.id, 0).is_empty());
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_seeded_copy_shows_old_threads_before_the_hub_and_then_takes_its_seqs() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let dir = tempfile::tempdir().unwrap();
    let (listener, addr) = bind_addr().await;
    let token = new_token("cm");
    let data_dir = dir.path().join("data");
    let thread_id = new_id();
    let (hub, router) = build_hub(dir.path(), addr).await;
    let laptop = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
        })
        .await
        .unwrap();
    let project = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some(EXISTING_PROVIDER.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut t = thread_row(project.id, Some(laptop.id), "Old work");
    t.id = thread_id;
    t.created_at = 1;
    t.updated_at = 2;
    hub.db().insert_thread(&t).await.unwrap();
    hub.append(thread_id, None, 1, notice("hub one"))
        .await
        .unwrap();
    {
        let copy = Copy::open(&copy_path(&data_dir)).unwrap();
        copy.seed_thread(&t).unwrap();
    }
    queue_event(&data_dir, thread_id, 1, 1, &notice("old one"));
    queue_event(&data_dir, thread_id, 2, 2, &notice("old two"));
    let rig = Rig {
        _dir: tempfile::tempdir().unwrap(),
        hub: hub.clone(),
        addr,
        laptop: laptop.id,
        cloud: new_id(),
        token: token.clone(),
        project: project.id,
    };
    let runner = spawn_runner(&rig, data_dir.clone());
    let copy = copy_open(&data_dir).await;
    wait_until("seeded copy", || {
        let seeded = copy.seeded().ok()?;
        (seeded.contains(&thread_id)
            && copy.thread(thread_id).ok().flatten().is_some()
            && queue_events(&data_dir, thread_id, 0).len() == 2)
            .then_some(())
    })
    .await;
    assert_eq!(copy.thread(thread_id).unwrap().unwrap().title, "Old work");
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    wait_until("seeded thread fetched", || {
        let events = copy.events_after(thread_id, 0).ok()?;
        let seqs: Vec<i64> = events.iter().map(|e| e.seq).collect();
        (seqs == [1, 2, 3] && copy.seeded().ok()?.is_empty()).then_some(())
    })
    .await;
    let hub_events: Vec<StoredEvent> = hub.db().events_after(thread_id, 0, 10).await.unwrap();
    let hub_seqs: Vec<i64> = hub_events.iter().map(|e| e.seq).collect();
    assert_eq!(hub_seqs, [1, 2, 3]);
    let copied = copy.events_after(thread_id, 0).unwrap();
    assert_eq!(copied[2].event, notice("old two"));
    abort_runner(runner).await;
}

#[tokio::test]
async fn an_event_acked_with_a_hub_seq_is_placed_in_the_copy_at_that_seq() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let rig = rig().await;
    let thread = add_thread(&rig, Some(rig.laptop), "acked").await;
    append_notice(&rig.hub, thread.id, "hub first").await;
    let data_dir = home.path().join("data");
    let runner = spawn_runner(&rig, data_dir.clone());
    let copy = copy_open(&data_dir).await;
    wait_until("thread in copy", || {
        (copy.thread(thread.id).ok().flatten().is_some()
            && copy.events_after(thread.id, 0).ok()?.len() == 1)
            .then_some(())
    })
    .await;
    stop_runner(&rig, runner).await;
    queue_event(&data_dir, thread.id, 1, 3, &notice("agent event"));
    let runner = spawn_runner(&rig, data_dir.clone());
    wait_until("acked event placed", || {
        let events = copy.events_after(thread.id, 0).ok()?;
        let seqs: Vec<i64> = events.iter().map(|e| e.seq).collect();
        (seqs == [1, 2]
            && events[1].event == notice("agent event")
            && copy.outbox().ok()?.is_empty())
        .then_some(())
    })
    .await;
    abort_runner(runner).await;
    assert!(queue_events(&data_dir, thread.id, 0).is_empty());
    assert!(queue_acked(&data_dir, thread.id).is_empty());
}

fn same_fields(hub: &Thread, copy: &Thread) -> bool {
    hub.title == copy.title
        && hub.pinned_at.is_some() == copy.pinned_at.is_some()
        && hub.settled_at.is_some() == copy.settled_at.is_some()
        && hub.hidden_at.is_some() == copy.hidden_at.is_some()
        && hub.settings == copy.settings
}

fn next_rand(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

fn random_change(rand: &mut u64, round: usize) -> ThreadChange {
    let pick = next_rand(rand) % 5;
    let on = next_rand(rand).is_multiple_of(2);
    match pick {
        0 => ThreadChange {
            title: Some(format!("r{round}-{}", next_rand(rand) % 1000)),
            ..Default::default()
        },
        1 => ThreadChange {
            pinned: Some(on),
            ..Default::default()
        },
        2 => ThreadChange {
            settled: Some(on),
            ..Default::default()
        },
        3 => ThreadChange {
            hidden: Some(on),
            ..Default::default()
        },
        _ => ThreadChange {
            settings: Some(AgentSettings {
                model: Some(format!("m{}", next_rand(rand) % 3)),
                effort: Some(if on { "high".into() } else { "low".into() }),
                permission_mode: Some(if on { "plan".into() } else { "default".into() }),
                account: None,
            }),
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn random_offline_rounds_converge_on_both_sides() {
    let seed = 0x5eed_c0de_1234_u64;
    let mut rand = seed;
    let rig = rig().await;
    let mut ids = vec![];
    for i in 0..5 {
        let t = add_thread(&rig, Some(rig.laptop), &format!("thread {i}")).await;
        append_notice(&rig.hub, t.id, &format!("event {i}")).await;
        ids.push(t.id);
    }
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let mut sync = Sync::with_copy(Copy::open(&copy_path(&data_dir)).unwrap());
    let mut ws = connect_ws(&rig).await;
    send_msgs(&mut ws, sync.welcome(rig.laptop).unwrap()).await;
    round_ready(&rig, &mut ws, &mut sync).await;
    for round in 0..50 {
        let msg = ws.close(None).await;
        if let Err(e) = msg {
            panic!("seed {seed} round {round}: closing the runner: {e}");
        }
        drop(ws);
        wait_until("runner detached", || {
            (!rig.hub.runner_attached(rig.laptop)).then_some(())
        })
        .await;
        for _ in 0..4 {
            let idx = (next_rand(&mut rand) as usize) % ids.len();
            let thread = ids[idx];
            let change = random_change(&mut rand, round);
            if next_rand(&mut rand).is_multiple_of(2) {
                rig.hub
                    .change_thread(
                        thread,
                        corra_hub::hub::ThreadChange {
                            title: change.title.clone(),
                            pinned: change.pinned,
                            settled: change.settled,
                            hidden: change.hidden,
                            settings: change.settings.clone(),
                        },
                    )
                    .await
                    .unwrap_or_else(|e| panic!("seed {seed} round {round}: hub change: {e:#}"));
            } else {
                sync.copy()
                    .change(thread, &change)
                    .unwrap_or_else(|e| panic!("seed {seed} round {round}: copy change: {e:#}"));
            }
        }
        ws = reconnect_round(&rig, &mut sync).await;
        for id in &ids {
            let hub_thread = rig.hub.db().thread(*id).await.unwrap().unwrap();
            let copy_thread = sync.copy().thread(*id).unwrap().unwrap();
            assert!(
                same_fields(&hub_thread, &copy_thread),
                "seed {seed} round {round} thread {id}:\nhub {hub_thread:?}\ncopy {copy_thread:?}"
            );
        }
    }
    ws.close(None).await.unwrap();
}

#[tokio::test]
async fn a_hub_rewind_drops_stale_copied_events_and_refetches_reused_seqs() {
    for since in 1..=3 {
        rewound_while_away(since).await;
    }
}

async fn rewound_while_away(since: i64) {
    let rig = rig().await;
    let thread = add_thread(&rig, Some(rig.laptop), "rewound").await;
    for text in ["one", "two", "three", "four"] {
        append_notice(&rig.hub, thread.id, text).await;
    }
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let mut sync = Sync::with_copy(Copy::open(&copy_path(&data_dir)).unwrap());
    let mut ws = connect_ws(&rig).await;
    send_msgs(&mut ws, sync.welcome(rig.laptop).unwrap()).await;
    round_ready(&rig, &mut ws, &mut sync).await;
    assert_eq!(copy_seqs(sync.copy(), thread.id), [1, 2, 3, 4]);

    ws.close(None).await.unwrap();
    drop(ws);
    wait_until("runner detached", || {
        (!rig.hub.runner_attached(rig.laptop)).then_some(())
    })
    .await;
    rig.hub
        .db()
        .delete_events_after(thread.id, 2)
        .await
        .unwrap();
    let mut said = vec!["one", "two"];
    said.extend(
        ["new three", "new four", "new five"]
            .iter()
            .take(since as usize),
    );
    for text in &said[2..] {
        append_notice(&rig.hub, thread.id, text).await;
    }
    let _ws = reconnect_round(&rig, &mut sync).await;
    let events = sync.copy().events(thread.id).unwrap();
    assert_eq!(
        events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        (1..=2 + since).collect::<Vec<_>>()
    );
    assert_eq!(
        events.iter().map(|e| e.event.clone()).collect::<Vec<_>>(),
        said.iter().map(|text| notice(text)).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn a_rewind_leaves_no_old_turns_before_the_ones_fetched() {
    let rig = rig().await;
    let thread = add_thread(&rig, Some(rig.cloud), "rewound elsewhere").await;
    for (n, turn) in ["old 1", "old 2", "old 3"].into_iter().enumerate() {
        append_turn(&rig.hub, thread.id, turn, n as i64 + 1).await;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut sync = Sync::with_copy(Copy::open(&copy_path(&dir.path().join("data"))).unwrap());
    let mut ws = connect_ws(&rig).await;
    send_msgs(&mut ws, sync.welcome(rig.laptop).unwrap()).await;
    round_ready(&rig, &mut ws, &mut sync).await;
    assert_eq!(copy_seqs(sync.copy(), thread.id).last(), Some(&6));

    ws.close(None).await.unwrap();
    drop(ws);
    while rig.hub.runner_attached(rig.laptop) {
        tokio::task::yield_now().await;
    }
    rig.hub
        .db()
        .delete_events_after(thread.id, 0)
        .await
        .unwrap();
    for (n, turn) in ["new 1", "new 2", "new 3", "new 4"].into_iter().enumerate() {
        append_turn(&rig.hub, thread.id, turn, n as i64 + 11).await;
    }
    let _ws = reconnect_round(&rig, &mut sync).await;
    let turns: Vec<String> = sync
        .copy()
        .events(thread.id)
        .unwrap()
        .into_iter()
        .filter_map(|e| {
            let Event::TurnStarted { turn, .. } = e.event else {
                return None;
            };
            Some(turn)
        })
        .collect();
    assert_eq!(turns, ["new 2", "new 3", "new 4"]);
}

#[test]
fn a_rewind_drops_copied_event_blobs_past_the_new_last_seq() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let thread_id = new_id();
    let mut thread = thread_row(new_id(), None, "rewound blobs");
    thread.id = thread_id;
    thread.last_seq = 3;
    let copy = Copy::open(&copy_path(&data_dir)).unwrap();
    copy.seed_thread(&thread).unwrap();
    let conn = copy_conn(&data_dir);
    conn.execute(
        "DELETE FROM seeded WHERE thread = ?1",
        [thread_id.to_string()],
    )
    .unwrap();
    drop(conn);
    for seq in 1..=3 {
        insert_copy_event(&data_dir, thread_id, seq, seq, &notice("old"), None);
    }
    let conn = copy_conn(&data_dir);
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS blobs (sha256 TEXT PRIMARY KEY, size INTEGER NOT NULL, created_at INTEGER NOT NULL);
         INSERT INTO blobs(sha256, size, created_at) VALUES ('stale-blob', 1, 1);",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO event_blobs(thread, seq, blob) VALUES (?1, 3, 'stale-blob')",
        [thread_id.to_string()],
    )
    .unwrap();
    drop(conn);
    let mut sync = Sync::with_copy(copy);
    let mut pulled = thread.clone();
    pulled.last_seq = 2;
    sync.on_pulled(
        vec![CopyItem::Thread {
            n: 1,
            thread: pulled,
            clocks: std::collections::BTreeMap::new(),
            resume_at: None,
            last_ts: None,
        }],
        1,
        false,
    )
    .unwrap();
    assert_eq!(copy_seqs(sync.copy(), thread_id), [1, 2]);
    let blobs: i64 = copy_conn(&data_dir)
        .query_row(
            "SELECT COUNT(*) FROM event_blobs WHERE thread = ?1",
            [thread_id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(blobs, 0);
}

#[test]
fn an_acked_event_replaces_a_stale_event_at_the_reused_hub_seq() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let thread = thread_row(new_id(), None, "reused");
    let sync = Sync::with_copy(Copy::open(&copy_path(&data_dir)).unwrap());
    sync.copy().seed_thread(&thread).unwrap();
    insert_copy_event(&data_dir, thread.id, 1, 1, &notice("stale hub one"), None);
    queue_event(&data_dir, thread.id, 1, 2, &notice("new local one"));
    sync.place_ack(thread.id, 1, Some(1)).unwrap();
    let events = sync.copy().events(thread.id).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event, notice("new local one"));
    assert!(queue_acked(&data_dir, thread.id).is_empty());
}

#[tokio::test]
async fn an_old_cloud_events_db_migrates_and_only_unacked_events_reach_the_hub() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let rig = rig().await;
    let token = new_token("cm");
    let cloud = rig
        .hub
        .db()
        .insert_machine(NewMachine {
            name: "old cloud".into(),
            provider: "modal".into(),
            kind: None,
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
        })
        .await
        .unwrap();
    let thread_id = uuid::Uuid::from_u128(0x0199_0000_0000_7000_8000_0000_0000_0000 + 0x301);
    let mut t = thread_row(rig.project, Some(cloud.id), "cloud old");
    t.id = thread_id;
    rig.hub.db().insert_thread(&t).await.unwrap();
    let data = tempfile::tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/old/cloud_events.db");
    std::fs::copy(source, data.path().join("events.db")).unwrap();
    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{}", rig.addr),
        token,
        sync: false,
        update: false,
        local_socket: None,
        data_dir: Some(data.path().to_path_buf()),
        first_retry: crate::RETRY,
    }));
    wait_until("events queue drained", || {
        let c = rusqlite::Connection::open(data.path().join("events.db")).ok()?;
        let left: i64 = c
            .query_row("SELECT COUNT(*) FROM event_queue", [], |r| r.get(0))
            .ok()?;
        (left == 0).then_some(())
    })
    .await;
    let events = rig.hub.db().events_after(thread_id, 0, 10).await.unwrap();
    assert_eq!(events.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(
        events[0].event,
        Event::Notice {
            level: NoticeLevel::Info,
            text: "old unacked one".into()
        }
    );
    assert_eq!(
        events[1].event,
        Event::Notice {
            level: NoticeLevel::Info,
            text: "old unacked two".into()
        }
    );
    let c = rusqlite::Connection::open(data.path().join("events.db")).unwrap();
    let tables: Vec<String> = c
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(tables, ["event_queue", "messages"]);
    abort_runner(runner).await;
}

#[test]
fn a_thread_leaving_the_copy_scope_keeps_its_queue_and_own_state() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let thread = thread_row(new_id(), None, "own");
    let mut sync = Sync::with_copy(Copy::open(&copy_path(&data_dir)).unwrap());
    sync.copy().seed_thread(&thread).unwrap();
    set_own_state(&data_dir, thread.id, ThreadStatus::Running, Some("s1"));
    queue_event(&data_dir, thread.id, 1, 1, &notice("unsent"));
    let (_, pulled) = sync
        .on_pulled(
            vec![CopyItem::ThreadOut {
                n: 1,
                thread: thread.id,
            }],
            1,
            false,
        )
        .unwrap();
    assert!(pulled.removed.contains(&thread.id));
    assert!(sync.copy().thread(thread.id).unwrap().is_none());
    assert_eq!(queue_events(&data_dir, thread.id, 0).len(), 1);
    assert_eq!(
        own_state(&data_dir, thread.id).unwrap(),
        (ThreadStatus::Running, Some("s1".into()))
    );
}

#[test]
fn a_gapped_ack_waits_in_the_queue_and_lands_after_a_fetch() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let thread = thread_row(new_id(), None, "gapped");
    let mut sync = Sync::with_copy(Copy::open(&copy_path(&data_dir)).unwrap());
    sync.copy().seed_thread(&thread).unwrap();
    insert_copy_event(
        &data_dir,
        thread.id,
        1,
        1,
        &notice("already in copy"),
        Some(1),
    );
    queue_event(&data_dir, thread.id, 2, 2, &notice("gapped"));
    sync.place_ack(thread.id, 2, Some(3)).unwrap();
    assert_eq!(copy_seqs(sync.copy(), thread.id), [1]);
    assert_eq!(queue_acked(&data_dir, thread.id), [(2, true)]);
    assert_eq!(queue_events(&data_dir, thread.id, 0).len(), 1);
    sync.on_fetched(
        thread.id,
        2,
        vec![
            CopiedEvent {
                seq: 2,
                ts: 3,
                event: notice("hub hole"),
                runner_seq: None,
            },
            CopiedEvent {
                seq: 3,
                ts: 2,
                event: notice("gapped"),
                runner_seq: Some(2),
            },
        ],
        3,
        false,
    )
    .unwrap();
    let events = sync.copy().events(thread.id).unwrap();
    assert_eq!(events.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(events[2].event, notice("gapped"));
    assert_eq!(
        events
            .iter()
            .filter(|e| e.event == notice("gapped"))
            .count(),
        1
    );
    assert!(queue_acked(&data_dir, thread.id).is_empty());
    assert!(queue_events(&data_dir, thread.id, 0).is_empty());
}

fn copy_seqs(copy: &Copy, thread: ThreadId) -> Vec<i64> {
    copy.events(thread)
        .unwrap()
        .into_iter()
        .map(|e| e.seq)
        .collect()
}

#[test]
fn welcome_acked_events_stay_queued_when_a_later_event_is_placed() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let thread = thread_row(new_id(), None, "welcome");
    let sync = Sync::with_copy(Copy::open(&copy_path(&data_dir)).unwrap());
    sync.copy().seed_thread(&thread).unwrap();
    insert_copy_event(&data_dir, thread.id, 1, 1, &notice("hub earlier"), None);
    queue_event(&data_dir, thread.id, 1, 1, &notice("welcome acked"));
    queue_event(&data_dir, thread.id, 2, 2, &notice("later"));
    sync.place_ack(thread.id, 1, None).unwrap();
    assert_eq!(queue_acked(&data_dir, thread.id), [(1, true), (2, false)]);
    sync.place_ack(thread.id, 2, Some(2)).unwrap();
    assert_eq!(copy_seqs(sync.copy(), thread.id), [1, 2]);
    assert_eq!(
        sync.copy().events(thread.id).unwrap()[1].event,
        notice("later")
    );
    assert_eq!(queue_acked(&data_dir, thread.id), [(1, true)]);
    assert_eq!(
        queue_events(&data_dir, thread.id, 0)
            .into_iter()
            .map(|(_, _, e)| e)
            .collect::<Vec<_>>(),
        [notice("welcome acked")]
    );
}

#[test]
fn an_ack_for_a_missing_thread_waits_until_the_copy_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let thread = thread_row(new_id(), None, "not yet copied");
    let mut sync = Sync::with_copy(Copy::open(&copy_path(&data_dir)).unwrap());
    queue_event(&data_dir, thread.id, 1, 1, &notice("own event"));
    sync.place_ack(thread.id, 1, Some(1)).unwrap();
    assert_eq!(queue_acked(&data_dir, thread.id), [(1, true)]);
    assert!(sync.copy().thread(thread.id).unwrap().is_none());
    let mut hub_thread = thread.clone();
    hub_thread.last_seq = 1;
    sync.on_pulled(
        vec![CopyItem::Thread {
            n: 1,
            thread: hub_thread,
            clocks: std::collections::BTreeMap::new(),
            resume_at: None,
            last_ts: None,
        }],
        1,
        false,
    )
    .unwrap();
    assert!(sync.copy().thread(thread.id).unwrap().is_some());
    assert_eq!(queue_acked(&data_dir, thread.id), [(1, true)]);
    sync.on_fetched(
        thread.id,
        1,
        vec![CopiedEvent {
            seq: 1,
            ts: 1,
            event: notice("own event"),
            runner_seq: Some(1),
        }],
        1,
        false,
    )
    .unwrap();
    assert_eq!(copy_seqs(sync.copy(), thread.id), [1]);
    assert_eq!(
        sync.copy().events(thread.id).unwrap()[0].event,
        notice("own event")
    );
    assert!(queue_acked(&data_dir, thread.id).is_empty());
    assert!(queue_events(&data_dir, thread.id, 0).is_empty());
}

fn write_old_cloud_events_db(data_dir: &Path, thread_id: ThreadId) {
    use base64::Engine;
    let conn = rusqlite::Connection::open(data_dir.join("events.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE events (
            thread_id TEXT NOT NULL,
            seq INTEGER NOT NULL,
            ts INTEGER NOT NULL,
            event TEXT NOT NULL,
            synced INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (thread_id, seq)
        );
        CREATE INDEX idx_events_unsynced ON events(synced, thread_id, seq);
        PRAGMA user_version = 0;",
    )
    .unwrap();
    let picture = b"an old picture".to_vec();
    let old_image = serde_json::json!({
        "kind": "turn_started",
        "turn": "t1",
        "input": [
            { "type": "text", "text": "look" },
            {
                "type": "image",
                "media_type": "image/png",
                "data": base64::engine::general_purpose::STANDARD.encode(&picture),
            }
        ],
        "settings": {}
    });
    let old_tool = serde_json::json!({
        "kind": "item_completed",
        "turn": "t1",
        "item": {
            "id": "i1",
            "type": "tool_call",
            "name": "mcp__github__checks",
            "input": {},
            "status": "completed"
        }
    });
    let sentinel = serde_json::to_string(&notice("sentinel")).unwrap();
    for (seq, raw) in [
        (1, old_image.to_string()),
        (2, old_tool.to_string()),
        (3, sentinel),
    ] {
        conn.execute(
            "INSERT INTO events(thread_id, seq, ts, event, synced) VALUES (?1, ?2, ?3, ?4, 0)",
            rusqlite::params![thread_id.to_string(), seq, seq, raw],
        )
        .unwrap();
    }
}

#[tokio::test]
async fn an_old_cloud_events_db_upgrades_tool_names_and_inline_images() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let rig = rig().await;
    let token = new_token("cm");
    let cloud = rig
        .hub
        .db()
        .insert_machine(NewMachine {
            name: "old cloud shapes".into(),
            provider: "modal".into(),
            kind: None,
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
        })
        .await
        .unwrap();
    let thread_id = uuid::Uuid::from_u128(0x0199_0000_0000_7000_8000_0000_0000_0000 + 0x302);
    let mut t = thread_row(rig.project, Some(cloud.id), "cloud old shapes");
    t.id = thread_id;
    rig.hub.db().insert_thread(&t).await.unwrap();
    let data = tempfile::tempdir().unwrap();
    write_old_cloud_events_db(data.path(), thread_id);
    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{}", rig.addr),
        token,
        sync: false,
        update: false,
        local_socket: None,
        data_dir: Some(data.path().to_path_buf()),
        first_retry: crate::RETRY,
    }));
    let events = loop {
        let events = rig.hub.db().events_after(thread_id, 0, 10).await.unwrap();
        if events.iter().any(|e| e.event == notice("sentinel")) {
            break events;
        }
        tokio::task::yield_now().await;
    };
    assert_eq!(events.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
    assert!(matches!(
        &events[0].event,
        Event::TurnStarted { input, .. } if input[0] == InputPart::Text { text: "look".into() }
    ));
    assert!(matches!(
        &events[1].event,
        Event::ItemCompleted {
            item: Item {
                body: ItemBody::ToolCall { name, .. },
                ..
            },
            ..
        } if name == "github.checks"
    ));
    assert_eq!(events[2].event, notice("sentinel"));
    abort_runner(runner).await;
}
