use corra_hub::db::NewMachine;
use corra_hub::hub::{NewProject, RunnerConn, hash_token, new_token};
use corra_proto::app::AppCall;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use tokio::sync::mpsc;

#[tokio::test]
async fn streaming_download_requires_auth_and_streams_large_files_from_runner() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        checkpoints: corra_hub::db::Checkpoints::Sqlite,
    })
    .unwrap();
    let hub = built.state.hub.clone();
    let app = corra_hub::finish(built.router);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let machine_token = new_token("cm");
    let machine = hub
        .db
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: "existing".into(),
            project: None,
            size: "existing".into(),
            token_hash: hash_token(&machine_token),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .unwrap();
    let p = hub
        .create_project(NewProject {
            name: "proj".into(),
            provider: Some("existing".into()),
            machine: Some(machine.id),
            ..Default::default()
        })
        .unwrap();
    let thread = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(machine.id),
        session_id: None,
        cwd: "/work".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 0,
        updated_at: 0,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        worker: None,
    };
    hub.db.insert_thread(&thread).unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.runners.lock().unwrap().insert(
        machine.id,
        RunnerConn {
            tx,
            live: Default::default(),
            prepared: Default::default(),
            conn_id: 1,
            takes: true,
            prompt: true,
        },
    );

    let prepared = corra_hub::ws::exec_call(
        &hub,
        AppCall::PrepareDownload {
            thread: thread.id,
            path: "artifacts/big.bin".into(),
        },
    )
    .await
    .unwrap();
    let dl_path = prepared["url"].as_str().unwrap().to_string();
    let dl_url = format!("{base}{dl_path}");

    let client = reqwest::Client::new();
    let unauth = client.get(&dl_url).send().await.unwrap();
    assert_eq!(unauth.status(), 401);

    let session_tok = corra_hub::auth::create_device_session(&hub.db, "test").unwrap();

    let payload: Vec<u8> = (0..(6 << 20)).map(|i| (i % 251) as u8).collect();
    let payload_send = payload.clone();
    let hub_bg = hub.clone();
    let base_bg = base.clone();
    let runner_task = tokio::spawn(async move {
        let Some(HubMsg::Request {
            id,
            body: RunnerRequest::StreamFile { transfer, path },
        }) = rx.recv().await
        else {
            panic!("expected StreamFile request");
        };
        assert_eq!(path, "/work/artifacts/big.bin");
        hub_bg.resolve_pending(machine.id, id, Ok(serde_json::json!({ "ok": true })));
        let put = reqwest::Client::new()
            .put(format!("{base_bg}/runner/download/{transfer}"))
            .bearer_auth(&machine_token)
            .header("content-type", "application/octet-stream")
            .header("content-length", payload_send.len())
            .header("x-corra-filename", "big.bin")
            .body(payload_send)
            .send()
            .await
            .unwrap();
        assert_eq!(put.status(), 204);
    });

    let resp = client
        .get(&dl_url)
        .header("cookie", format!("corra_session={session_tok}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"big.bin\"; filename*=UTF-8''big.bin")
    );
    assert_eq!(
        resp.headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok()),
        Some("6291456")
    );
    let got = resp.bytes().await.unwrap();
    assert_eq!(got.len(), payload.len());
    assert_eq!(got.as_ref(), payload.as_slice());
    runner_task.await.unwrap();
}

#[tokio::test]
async fn files_download_tool_stats_path_and_emits_download_card_event() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        checkpoints: corra_hub::db::Checkpoints::Sqlite,
    })
    .unwrap();
    let hub = built.state.hub.clone();

    let machine = hub
        .db
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: "existing".into(),
            project: None,
            size: "existing".into(),
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .unwrap();
    let p = hub
        .create_project(NewProject {
            name: "proj".into(),
            provider: Some("existing".into()),
            machine: Some(machine.id),
            ..Default::default()
        })
        .unwrap();
    let thread = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(machine.id),
        session_id: None,
        cwd: "/work".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Running,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 0,
        updated_at: 0,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        worker: None,
    };
    hub.db.insert_thread(&thread).unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.runners.lock().unwrap().insert(
        machine.id,
        RunnerConn {
            tx,
            live: Default::default(),
            prepared: Default::default(),
            conn_id: 1,
            takes: true,
            prompt: true,
        },
    );

    let hub_bg = hub.clone();
    let runner_task = tokio::spawn(async move {
        let Some(HubMsg::Request {
            id,
            body: RunnerRequest::StatFile { path },
        }) = rx.recv().await
        else {
            panic!("expected StatFile");
        };
        assert_eq!(path, "/tmp/out/report.csv");
        hub_bg.resolve_pending(
            machine.id,
            id,
            Ok(serde_json::json!({
                "path": "/tmp/out/report.csv",
                "name": "report.csv",
                "dir": false,
                "size": 4096,
            })),
        );
    });

    let out = corra_hub::tools::call(
        &hub,
        machine.id,
        thread.id,
        "turn-1",
        "files.download",
        serde_json::json!({ "path": "/tmp/out/report.csv", "label": "Monthly report" }),
    )
    .await
    .unwrap();
    assert_eq!(out["shared"], true);
    assert_eq!(out["name"], "report.csv");
    assert_eq!(out["size"], 4096);
    runner_task.await.unwrap();

    let events = hub.db.events_after(thread.id, 0, 50).unwrap();
    assert!(events.iter().any(|e| matches!(
        &e.event,
        Event::ItemCompleted {
            turn,
            item: Item {
                body: ItemBody::Download {
                    path,
                    name,
                    dir: false,
                    size: Some(4096),
                    label: Some(label),
                },
                ..
            },
        } if turn == "turn-1" && path == "/tmp/out/report.csv" && name == "report.csv" && label == "Monthly report"
    )));
}
