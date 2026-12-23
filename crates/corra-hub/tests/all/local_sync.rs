use std::time::Duration;

use corra_hub::db::NewMachine;
use corra_hub::hub::{hash_token, new_token};
use corra_proto::app::HubToApp;
use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

async fn connect_runner(
    base_ws: &str,
    token: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let mut req = format!("{base_ws}/runner").into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let hello = RunnerMsg::Hello {
        protocol: PROTOCOL_VERSION,
        info: MachineInfo {
            runner_api: Some(corra_proto::RUNNER_API),
            ..Default::default()
        },
        threads: vec![],
        waiting: vec![],
        unsaved: vec![],
        fresh: false,
        copy: false,
        terms: vec![],
    };
    ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into()))
        .await
        .unwrap();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(t) = msg {
            let parsed: HubMsg = serde_json::from_str(&t).unwrap();
            if matches!(parsed, HubMsg::Welcome { .. }) {
                break;
            }
        }
    }
    ws
}

async fn next_ack(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> (ThreadId, i64) {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(t) = msg {
            let parsed: HubMsg = serde_json::from_str(&t).unwrap();
            if let HubMsg::Ack { thread, seq, .. } = parsed {
                return (thread, seq);
            }
        }
    }
}

#[tokio::test]
async fn local_thread_sync_replays_idempotently_and_enforces_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: format!("http://{addr}"),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, built.router).await;
    });

    let tok_a = new_token("cm");
    let machine_a = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop-a".into(),
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: hash_token(&tok_a),
            provider_ref: None,
            status: MachineStatus::Offline,
        })
        .await
        .unwrap();
    let tok_b = new_token("cm");
    let _machine_b = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop-b".into(),
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: hash_token(&tok_b),
            provider_ref: None,
            status: MachineStatus::Offline,
        })
        .await
        .unwrap();

    let base_ws = format!("ws://{addr}");
    let mut apps = hub.subscribe();
    let mut ws_a = connect_runner(&base_ws, &tok_a).await;

    let tid = new_id();
    let now = now_ms();
    let sync_msg = RunnerMsg::SyncLocalThread {
        project: None,
        thread: tid,
        title: "Offline refactor".into(),
        agent: AgentKind::Claude,
        cwd: "/home/alex/code/corra".into(),
        settings: AgentSettings::default(),
        session_id: Some("sess-1".into()),
        created_at: now,
        updated_at: now,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
    };
    ws_a.send(Message::Text(
        serde_json::to_string(&sync_msg).unwrap().into(),
    ))
    .await
    .unwrap();
    assert_eq!(next_ack(&mut ws_a).await, (tid, 0));
    let synced = hub.db().thread(tid).await.unwrap().unwrap();
    let mut published = None;
    while let Ok(msg) = apps.try_recv() {
        if let corra_hub::hub::Outbound::All(HubToApp::Project { project }) = &*msg
            && project.id == synced.project
        {
            published = Some(project.clone());
        }
    }
    let project = published.expect("apps learn of the computer's project");
    assert_eq!(project.default_machine, Some(machine_a.id));
    assert_eq!(project.path.as_deref(), Some("~"));

    let events = vec![
        (
            1,
            Event::TurnStarted {
                turn: "t1".into(),
                input: vec![InputPart::Text {
                    text: "refactor auth".into(),
                }],
                settings: AgentSettings::default(),
                cause: None,
            },
        ),
        (
            2,
            Event::Notice {
                level: NoticeLevel::Info,
                text: "ran locally while offline".into(),
            },
        ),
        (
            3,
            Event::TurnCompleted {
                turn: "t1".into(),
                outcome: TurnOutcome::Completed,
                usage: None,
                error: None,
                resets_at: None,
                summary: None,
                anchor: None,
                session_lost: false,
            },
        ),
    ];

    for (seq, ev) in &events {
        let msg = RunnerMsg::Event {
            thread: tid,
            seq: *seq,
            ts: now + *seq,
            event: ev.clone(),
        };
        ws_a.send(Message::Text(serde_json::to_string(&msg).unwrap().into()))
            .await
            .unwrap();
        assert_eq!(next_ack(&mut ws_a).await, (tid, *seq));
    }

    let stored_t = hub
        .db()
        .thread(tid)
        .await
        .unwrap()
        .expect("synced thread exists");
    assert_eq!(stored_t.machine, Some(machine_a.id));
    assert_eq!(stored_t.cwd, "/home/alex/code/corra");
    assert_eq!(stored_t.title, "Offline refactor");
    assert_eq!(
        hub.db()
            .events_between(tid, 0, i64::MAX)
            .await
            .unwrap()
            .len(),
        3
    );

    ws_a.send(Message::Text(
        serde_json::to_string(&sync_msg).unwrap().into(),
    ))
    .await
    .unwrap();
    assert_eq!(next_ack(&mut ws_a).await, (tid, 3));
    for (seq, ev) in &events {
        let msg = RunnerMsg::Event {
            thread: tid,
            seq: *seq,
            ts: now + *seq,
            event: ev.clone(),
        };
        ws_a.send(Message::Text(serde_json::to_string(&msg).unwrap().into()))
            .await
            .unwrap();
        assert_eq!(next_ack(&mut ws_a).await, (tid, *seq));
    }
    assert_eq!(
        hub.db()
            .events_between(tid, 0, i64::MAX)
            .await
            .unwrap()
            .len(),
        3,
        "replaying already-acked events must not duplicate rows"
    );

    let mut ws_b = connect_runner(&base_ws, &tok_b).await;
    let hijack = RunnerMsg::SyncLocalThread {
        project: None,
        thread: tid,
        title: "Hijack".into(),
        agent: AgentKind::Claude,
        cwd: "/tmp".into(),
        settings: AgentSettings::default(),
        session_id: None,
        created_at: now,
        updated_at: now,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
    };
    ws_b.send(Message::Text(
        serde_json::to_string(&hijack).unwrap().into(),
    ))
    .await
    .unwrap();
    let stray = RunnerMsg::Event {
        thread: tid,
        seq: 4,
        ts: now + 4,
        event: Event::Notice {
            level: NoticeLevel::Info,
            text: "from a machine that doesn't own the thread".into(),
        },
    };
    ws_b.send(Message::Text(serde_json::to_string(&stray).unwrap().into()))
        .await
        .unwrap();
    assert_eq!(
        next_ack(&mut ws_b).await,
        (tid, 4),
        "a runner keeps resending an event the hub never acks"
    );
    let after = hub.db().thread(tid).await.unwrap().unwrap();
    assert_eq!(after.machine, Some(machine_a.id));
    assert_eq!(after.title, "Offline refactor");
    assert_eq!(
        hub.db()
            .events_between(tid, 0, i64::MAX)
            .await
            .unwrap()
            .len(),
        3
    );
}

#[tokio::test]
async fn a_computer_added_from_the_command_line_gets_its_project_when_it_connects() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: format!("http://{addr}"),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, built.router).await {
            eprintln!("the test hub stopped: {e}");
        }
    });
    let token = new_token("cm");
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "workstation".into(),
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
    let mut apps = hub.subscribe();
    let _ws = connect_runner(&format!("ws://{addr}"), &token).await;
    let project = loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), apps.recv())
            .await
            .expect("the computer never got its project")
            .unwrap();
        if let corra_hub::hub::Outbound::All(HubToApp::Project { project }) = &*msg {
            break project.clone();
        }
    };
    assert_eq!(
        (
            project.name.as_str(),
            project.computer,
            project.path.as_deref()
        ),
        ("workstation", Some(machine.id), Some("~"))
    );
}

#[tokio::test]
async fn a_runner_message_over_the_old_16_mb_frame_cap_arrives_and_the_connection_keeps_working() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: format!("http://{addr}"),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    tokio::spawn(async move {
        axum::serve(listener, built.router)
            .await
            .expect("the hub serves");
    });
    let token = new_token("cm");
    hub.db()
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
    let mut ws = connect_runner(&format!("ws://{addr}"), &token).await;
    let thread = new_id();
    let now = now_ms();
    let mut send = async |msg: RunnerMsg| {
        ws.send(Message::Text(serde_json::to_string(&msg).unwrap().into()))
            .await
            .unwrap();
        next_ack(&mut ws).await
    };
    let synced = send(RunnerMsg::SyncLocalThread {
        project: None,
        thread,
        title: "Big output".into(),
        agent: AgentKind::Claude,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        session_id: None,
        created_at: now,
        updated_at: now,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
    })
    .await;
    assert_eq!(synced, (thread, 0));
    let big = Event::Notice {
        level: NoticeLevel::Info,
        text: "x".repeat(20 << 20),
    };
    let small = Event::Notice {
        level: NoticeLevel::Info,
        text: "after".into(),
    };
    for (seq, event) in [(1, big), (2, small)] {
        let acked = send(RunnerMsg::Event {
            thread,
            seq,
            ts: now + seq,
            event,
        })
        .await;
        assert_eq!(acked, (thread, seq));
    }
    let stored = hub.db().events_after(thread, 0, 10).await.unwrap();
    assert_eq!(stored.len(), 2);
}

#[tokio::test]
async fn an_older_runners_inline_image_arrives_as_a_stored_image() {
    use base64::Engine;
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: format!("http://{addr}"),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    tokio::spawn(async move {
        axum::serve(listener, built.router)
            .await
            .expect("the hub serves");
    });
    let token = new_token("cm");
    hub.db()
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
    let mut ws = connect_runner(&format!("ws://{addr}"), &token).await;
    let thread = new_id();
    let now = now_ms();
    let sync = RunnerMsg::SyncLocalThread {
        project: None,
        thread,
        title: "Screenshot".into(),
        agent: AgentKind::Claude,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        session_id: None,
        created_at: now,
        updated_at: now,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
    };
    ws.send(Message::Text(serde_json::to_string(&sync).unwrap().into()))
        .await
        .unwrap();
    assert_eq!(next_ack(&mut ws).await, (thread, 0));

    let picture = b"\x89PNG\r\n\x1a\nan old picture".to_vec();
    let mut said = serde_json::to_value(RunnerMsg::Event {
        thread,
        seq: 1,
        ts: now + 1,
        event: Event::TurnStarted {
            turn: "t1".into(),
            input: vec![InputPart::Text {
                text: "look".into(),
            }],
            settings: AgentSettings::default(),
            cause: None,
        },
    })
    .unwrap();
    said["event"]["input"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "type": "image",
            "media_type": "image/png",
            "data": base64::engine::general_purpose::STANDARD.encode(&picture),
        }));
    ws.send(Message::Text(said.to_string().into()))
        .await
        .unwrap();
    assert_eq!(next_ack(&mut ws).await, (thread, 1));

    let stored = hub.db().events_after(thread, 0, 10).await.unwrap();
    let Event::TurnStarted { input, .. } = &stored[0].event else {
        panic!("{:?}", stored[0].event);
    };
    let sha = corra_hub::blobs::sha256_hex(&picture);
    assert_eq!(
        input[1],
        InputPart::StoredImage(corra_proto::images::ImageRef {
            media_type: "image/png".into(),
            sha256: sha.clone(),
            size: picture.len() as u64,
            name: None,
            width: None,
            height: None,
            path: None,
            thumb: None,
        })
    );
    assert_eq!(hub.blob(&sha).await.unwrap(), picture);
}

#[tokio::test]
async fn a_local_thread_settled_pinned_or_hidden_before_pairing_stays_that_way_on_the_hub() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: format!("http://{addr}"),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    tokio::spawn(async move {
        axum::serve(listener, built.router)
            .await
            .expect("the hub serves");
    });
    let token = new_token("cm");
    hub.db()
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
    let mut ws = connect_runner(&format!("ws://{addr}"), &token).await;
    let now = now_ms();
    let kept = [
        (Some(now - 3), None, None),
        (None, Some(now - 2), None),
        (None, None, Some(now - 1)),
    ];
    let mut threads = vec![];
    for (pinned_at, settled_at, hidden_at) in kept {
        let thread = new_id();
        let sync = RunnerMsg::SyncLocalThread {
            project: None,
            thread,
            title: "Before pairing".into(),
            agent: AgentKind::Claude,
            cwd: "~".into(),
            settings: AgentSettings::default(),
            session_id: None,
            created_at: now - 10,
            updated_at: now - 10,
            pinned_at,
            settled_at,
            hidden_at,
        };
        ws.send(Message::Text(serde_json::to_string(&sync).unwrap().into()))
            .await
            .unwrap();
        assert_eq!(next_ack(&mut ws).await, (thread, 0));
        threads.push(thread);
    }
    for (thread, want) in threads.into_iter().zip(kept) {
        let t = hub.db().thread(thread).await.unwrap().unwrap();
        assert_eq!((t.pinned_at, t.settled_at, t.hidden_at), want);
    }
}

#[tokio::test]
async fn an_offline_thread_keeps_its_project_unless_that_project_isnt_for_this_computer() {
    let dir = tempfile::tempdir().unwrap();
    let hub = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub;
    let computer = |name: &str| NewMachine {
        name: name.into(),
        provider: EXISTING_PROVIDER.into(),
        kind: None,
        project: None,
        size: String::new(),
        disk_gb: None,
        token_hash: hash_token(&new_token("cm")),
        provider_ref: None,
        status: MachineStatus::Offline,
    };
    let laptop = hub
        .db()
        .insert_machine(computer("laptop"))
        .await
        .unwrap()
        .id;
    let desk = hub.db().insert_machine(computer("desk")).await.unwrap().id;
    let project = async |name: &str, provider: &str, machine: Option<MachineId>, trusted: bool| {
        hub.create_project(corra_hub::hub::NewProject {
            name: name.into(),
            provider: Some(provider.into()),
            machine,
            trusted,
            ..Default::default()
        })
        .await
        .unwrap()
        .id
    };
    let own = hub.computer_project(laptop).await.unwrap().id;
    let anywhere = project("anywhere", EXISTING_PROVIDER, None, false).await;
    let cloud = project("cloud", "modal", None, false).await;
    let manager = project("manager", EXISTING_PROVIDER, None, true).await;
    let desks = project("desks", EXISTING_PROVIDER, Some(desk), false).await;
    let sync = async |asked: Option<ProjectId>| {
        let thread = new_id();
        let now = now_ms();
        hub.sync_local_thread(
            laptop,
            corra_hub::hub::LocalThreadSync {
                thread,
                project: asked,
                title: "offline".into(),
                agent: AgentKind::Claude,
                cwd: "~".into(),
                settings: AgentSettings::default(),
                session_id: None,
                created_at: now,
                updated_at: now,
                pinned_at: None,
                settled_at: None,
                hidden_at: None,
            },
        )
        .await
        .unwrap();
        hub.db().thread(thread).await.unwrap().unwrap().project
    };
    assert_eq!(sync(Some(anywhere)).await, anywhere);
    assert_eq!(sync(None).await, own);
    assert_eq!(sync(Some(new_id())).await, own);
    assert_eq!(sync(Some(desks)).await, own);
    assert_eq!(
        sync(Some(manager)).await,
        own,
        "a computer gave itself a manager thread"
    );
    assert_eq!(sync(Some(cloud)).await, own);
    let mut ran = hub
        .db()
        .thread(hub.db().threads().await.unwrap()[0].id)
        .await
        .unwrap()
        .unwrap();
    ran.id = new_id();
    ran.project = cloud;
    ran.machine = Some(laptop);
    hub.db().insert_thread(&ran).await.unwrap();
    assert_eq!(sync(Some(cloud)).await, cloud);
}
