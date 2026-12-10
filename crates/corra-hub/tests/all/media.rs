use base64::Engine;
use corra_hub::db::NewMachine;
use corra_hub::hub::{NewProject, RunnerConn, hash_token, new_token};
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use tokio::sync::mpsc;

#[tokio::test]
async fn media_route_enforces_auth_image_mime_and_sandbox_csp() {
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

    let client = reqwest::Client::new();
    let session = corra_hub::auth::create_device_session(&hub.db, "test").unwrap();
    let cookie = format!("corra_session={session}");

    let unauth = client
        .get(format!("{base}/media/{}?path=shot.png", thread.id))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);

    let non_image = client
        .get(format!("{base}/media/{}?path=/etc/passwd", thread.id))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(non_image.status(), 415);

    let offline = client
        .get(format!("{base}/media/{}?path=shot.png", thread.id))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(offline.status(), 503);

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

    let png_bytes = vec![137u8, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 0];
    let png_b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    let hub_bg = hub.clone();
    let runner = tokio::spawn(async move {
        let Some(HubMsg::Request {
            id,
            body: RunnerRequest::ReadFile { path, .. },
        }) = rx.recv().await
        else {
            panic!("expected ReadFile");
        };
        assert_eq!(path, "/work/shots/ui.png");
        hub_bg.resolve_pending(
            machine.id,
            id,
            Ok(serde_json::json!({
                "path": path,
                "size": png_bytes.len(),
                "truncated": false,
                "text": null,
                "base64": png_b64,
            })),
        );
    });

    let ok = client
        .get(format!("{base}/media/{}?path=shots/ui.png", thread.id))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    assert_eq!(
        ok.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    assert_eq!(
        ok.headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some("default-src 'none'; sandbox")
    );
    assert_eq!(
        ok.headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        ok.bytes().await.unwrap().as_ref(),
        &[137u8, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 0]
    );
    runner.await.unwrap();
}
