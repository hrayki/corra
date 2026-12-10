use corra_hub::db::NewMachine;
use corra_hub::hub::{NewProject, RunnerConn, hash_token, new_token};
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use tokio::sync::mpsc;

#[tokio::test]
async fn streaming_upload_requires_auth_and_pipes_file_to_runner() {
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

    let client = reqwest::Client::new();
    let up_url = format!("{base}/upload/{}?name=report.pdf", thread.id);
    let unauth = client.post(&up_url).body("secret").send().await.unwrap();
    assert_eq!(unauth.status(), 401);

    let session_tok = corra_hub::auth::create_device_session(&hub.db, "test").unwrap();
    let payload: Vec<u8> = (0..(5 << 20)).map(|i| (i % 241) as u8).collect();
    let expected = payload.clone();
    let hub_bg = hub.clone();
    let base_bg = base.clone();
    let tid = thread.id;
    let runner_task = tokio::spawn(async move {
        let Some(HubMsg::Request {
            id,
            body:
                RunnerRequest::ReceiveUpload {
                    transfer,
                    thread: got_tid,
                    name,
                },
        }) = rx.recv().await
        else {
            panic!("expected ReceiveUpload request");
        };
        assert_eq!(got_tid, tid);
        assert_eq!(name, "report.pdf");
        let got = reqwest::Client::new()
            .get(format!("{base_bg}/runner/upload/{transfer}"))
            .bearer_auth(&machine_token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(got.as_ref(), expected.as_slice());
        hub_bg.resolve_pending(
            machine.id,
            id,
            Ok(serde_json::json!({
                "name": "report.pdf",
                "path": format!("/root/.corra/uploads/{tid}/abc-report.pdf"),
                "size": got.len(),
            })),
        );
    });

    let resp = client
        .post(&up_url)
        .header("cookie", format!("corra_session={session_tok}"))
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["name"].as_str(), Some("report.pdf"));
    assert_eq!(body["size"].as_u64(), Some(5 << 20));
    assert!(body["path"].as_str().unwrap().contains(".corra/uploads/"));
    runner_task.await.unwrap();
}
