use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use corra_core::clock::Hlc;
use corra_core::threads::ThreadChange;
use corra_hub::db::NewMachine;
use corra_hub::hub::{Hub, HubRef, NewProject, hash_token, new_token};
use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use corra_runner::copy::{Copy, Sync};
use corra_runner::local::store::{LocalStore, LocalThread};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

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
        },
    )
    .await
    .unwrap();
}

fn copy_path(local_db: &Path) -> PathBuf {
    corra_runner::copy::db_path(local_db)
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

fn spawn_runner(rig: &Rig, local_db: PathBuf) -> tokio::task::JoinHandle<anyhow::Result<()>> {
    tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{}", rig.addr),
        token: rig.token.clone(),
        sync: false,
        update: false,
        local_socket: None,
        local_db: Some(local_db),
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

fn open_copy(local_db: &Path) -> Copy {
    Copy::open(&copy_path(local_db)).unwrap()
}

async fn copy_open(local_db: &Path) -> Copy {
    wait_until("copy.db", || copy_path(local_db).exists().then_some(())).await;
    wait_until("copy open", || Copy::open(&copy_path(local_db)).ok()).await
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

async fn drive_hub_msg(ws: &mut Ws, sync: &mut Sync, local: &LocalStore, msg: HubMsg) {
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
            sync.place_ack(local, thread, seq, hub_seq).unwrap();
        }
        HubMsg::Welcome { .. }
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
        | HubMsg::AgentToken { .. } => {}
    }
}

async fn round_ready(rig: &Rig, ws: &mut Ws, sync: &mut Sync, local: &LocalStore) {
    loop {
        let latest = rig.hub.db().latest_change().await.unwrap();
        if !sync.busy()
            && sync.copy().outbox().unwrap().is_empty()
            && sync.copy().cursor().unwrap() >= latest
        {
            return;
        }
        let msg = recv_ws(ws).await;
        drive_hub_msg(ws, sync, local, msg).await;
    }
}

async fn reconnect_round(rig: &Rig, sync: &mut Sync, local: &LocalStore) -> Ws {
    wait_until("runner detached", || {
        (!rig.hub.runner_attached(rig.laptop)).then_some(())
    })
    .await;
    let mut ws = connect_ws(rig).await;
    send_msgs(&mut ws, sync.welcome(rig.laptop).unwrap()).await;
    round_ready(rig, &mut ws, sync, local).await;
    ws
}

#[tokio::test]
async fn a_fresh_copy_fills_from_the_hub_and_follows_a_rename() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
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
    let local_db = home.path().join("local.db");
    let runner = spawn_runner(&rig, local_db.clone());
    let copy = copy_open(&local_db).await;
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
    let rig = rig().await;
    let thread = add_thread(&rig, Some(rig.laptop), "before").await;
    let local_db = home.path().join("local.db");
    let runner = spawn_runner(&rig, local_db.clone());
    let copy = copy_open(&local_db).await;
    wait_until("thread in copy", || {
        copy.thread(thread.id).ok().flatten().map(|_| ())
    })
    .await;
    stop_runner(&rig, runner).await;
    let copy = open_copy(&local_db);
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
    let runner = spawn_runner(&rig, local_db.clone());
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
    let rig = rig().await;
    let thread = add_thread(&rig, Some(rig.laptop), "start").await;
    let local_db = home.path().join("local.db");
    let runner = spawn_runner(&rig, local_db.clone());
    let copy = copy_open(&local_db).await;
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
    let runner = spawn_runner(&rig, local_db.clone());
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
    let rig = rig().await;
    let thread = add_thread(&rig, Some(rig.laptop), "doomed").await;
    let other = add_thread(&rig, Some(rig.laptop), "other").await;
    append_notice(&rig.hub, thread.id, "keep").await;
    let local_db = home.path().join("local.db");
    let runner = spawn_runner(&rig, local_db.clone());
    let copy = copy_open(&local_db).await;
    wait_until("thread in copy", || {
        (copy.thread(thread.id).ok().flatten().is_some()
            && copy.events_after(thread.id, 0).ok()?.len() == 1)
            .then_some(())
    })
    .await;
    stop_runner(&rig, runner).await;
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
    let runner = spawn_runner(&rig, local_db.clone());
    wait_until("gone from copy", || {
        (copy.thread(thread.id).ok().flatten().is_none()
            && copy.events_after(thread.id, 0).ok()?.is_empty())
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
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_seeded_copy_shows_old_threads_before_the_hub_and_then_takes_its_seqs() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    let dir = tempfile::tempdir().unwrap();
    let (listener, addr) = bind_addr().await;
    let token = new_token("cm");
    let local_db = dir.path().join("local.db");
    let thread_id = new_id();
    {
        let store = LocalStore::open(&local_db).unwrap();
        store
            .upsert_thread(&LocalThread {
                id: thread_id,
                title: "Old work".into(),
                agent: AgentKind::Claude,
                cwd: "~".into(),
                settings: AgentSettings::default(),
                session_id: None,
                status: ThreadStatus::Idle,
                created_at: 1,
                updated_at: 2,
                last_seq: 2,
                synced_thread: false,
                pinned_at: None,
                settled_at: None,
                hidden_at: None,
            })
            .unwrap();
        store
            .append_event(thread_id, 1, 1, &notice("old one"))
            .unwrap();
        store
            .append_event(thread_id, 2, 2, &notice("old two"))
            .unwrap();
    }
    let (hub, router) = build_hub(dir.path(), addr).await;
    let laptop = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            project: None,
            size: String::new(),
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
    hub.db().insert_thread(&t).await.unwrap();
    hub.append(thread_id, None, 1, notice("hub one"))
        .await
        .unwrap();
    let rig = Rig {
        _dir: tempfile::tempdir().unwrap(),
        hub: hub.clone(),
        addr,
        laptop: laptop.id,
        cloud: new_id(),
        token: token.clone(),
        project: project.id,
    };
    let runner = spawn_runner(&rig, local_db.clone());
    let copy = copy_open(&local_db).await;
    wait_until("seeded copy", || {
        let seeded = copy.seeded().ok()?;
        (seeded.contains(&thread_id)
            && copy.thread(thread_id).ok().flatten().is_some()
            && copy.events_after(thread_id, 0).ok()?.len() == 2)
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
    let rig = rig().await;
    let thread = add_thread(&rig, Some(rig.laptop), "acked").await;
    append_notice(&rig.hub, thread.id, "hub first").await;
    let local_db = home.path().join("local.db");
    let runner = spawn_runner(&rig, local_db.clone());
    let copy = copy_open(&local_db).await;
    wait_until("thread in copy", || {
        (copy.thread(thread.id).ok().flatten().is_some()
            && copy.events_after(thread.id, 0).ok()?.len() == 1)
            .then_some(())
    })
    .await;
    stop_runner(&rig, runner).await;
    {
        let store = LocalStore::open(&local_db).unwrap();
        store
            .append_event(thread.id, 1, 3, &notice("agent event"))
            .unwrap();
        store
            .upsert_thread(&LocalThread {
                id: thread.id,
                title: "acked".into(),
                agent: AgentKind::Claude,
                cwd: "~".into(),
                settings: AgentSettings::default(),
                session_id: None,
                status: ThreadStatus::Idle,
                created_at: 1,
                updated_at: 2,
                last_seq: 1,
                synced_thread: true,
                pinned_at: None,
                settled_at: None,
                hidden_at: None,
            })
            .unwrap();
    }
    let runner = spawn_runner(&rig, local_db.clone());
    wait_until("acked event placed", || {
        let events = copy.events_after(thread.id, 0).ok()?;
        let seqs: Vec<i64> = events.iter().map(|e| e.seq).collect();
        (seqs == [1, 2]
            && events[1].event == notice("agent event")
            && copy.outbox().ok()?.is_empty())
        .then_some(())
    })
    .await;
    let local = LocalStore::open(&local_db).unwrap();
    assert!(local.unsynced_events().unwrap().is_empty());
    assert_eq!(
        local.event_at(thread.id, 1).unwrap().unwrap().event,
        notice("agent event")
    );
    abort_runner(runner).await;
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
    let local_db = dir.path().join("local.db");
    let local = LocalStore::open(&local_db).unwrap();
    let mut sync = Sync::open(&copy_path(&local_db), &local).unwrap();
    let mut ws = connect_ws(&rig).await;
    send_msgs(&mut ws, sync.welcome(rig.laptop).unwrap()).await;
    round_ready(&rig, &mut ws, &mut sync, &local).await;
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
        ws = reconnect_round(&rig, &mut sync, &local).await;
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
