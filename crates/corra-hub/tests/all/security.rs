use std::io::Write;
use std::net::SocketAddr;

use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, hash_token, new_token};
use corra_proto::*;
use reqwest::StatusCode;
use serde_json::json;

async fn start_hub(dir: &std::path::Path) -> (String, corra_hub::auth::AppState, String) {
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let state = built.state.clone();
    let app = corra_hub::finish(built.router);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let key = std::fs::read_to_string(dir.join("access-key"))
        .unwrap()
        .trim()
        .to_string();
    (url, state, key)
}

async fn box_machine(hub: &HubRef, token: &str) -> Machine {
    hub.db()
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: "existing".into(),
            project: None,
            size: "existing".into(),
            disk_gb: None,
            token_hash: hash_token(token),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn scoped_git_token_works_only_for_git_and_is_rejected_on_runner_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let (url, state, _) = start_hub(dir.path()).await;
    let hub = &state.hub;

    let runner_token = new_token("cm");
    let m = box_machine(hub, &runner_token).await;
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            repos: vec!["acme/app".into()],
            machine: Some(m.id),
            provider: Some("existing".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let thread = new_id();
    hub.db()
        .insert_thread(&Thread {
            id: thread,
            project: p.id,
            title: "t".into(),
            agent: AgentKind::Claude,
            machine: Some(m.id),
            session_id: None,
            cwd: "~".into(),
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
            started_in: None,
            nested: false,
            worktree: None,
        })
        .await
        .unwrap();

    let git_token = hub.git_token(m.id).await.expect("git token");
    assert!(git_token.starts_with("cg_"));
    assert_eq!(
        hub.verify_git_token(&git_token)
            .await
            .unwrap()
            .map(|a| a.id),
        Some(m.id)
    );
    assert!(
        hub.verify_git_token(&format!("{git_token}0"))
            .await
            .unwrap()
            .is_none()
    );

    let client = reqwest::Client::new();
    for path in [
        format!("/runner/files/{thread}"),
        "/dist/runner".to_string(),
    ] {
        let res = client
            .get(format!("{url}{path}"))
            .bearer_auth(&git_token)
            .send()
            .await
            .unwrap();
        assert_eq!(
            res.status(),
            StatusCode::UNAUTHORIZED,
            "cg_ token was accepted on {path}"
        );
    }

    let git_res = client
        .get(format!(
            "{url}/git/acme/app.git/info/refs?service=git-upload-pack"
        ))
        .bearer_auth(&git_token)
        .send()
        .await
        .unwrap();
    assert_eq!(git_res.status(), StatusCode::FORBIDDEN);
    let new_runner_token = new_token("cm");
    hub.db()
        .set_machine_token(m.id, &hash_token(&new_runner_token))
        .await
        .unwrap();
    assert!(hub.verify_git_token(&git_token).await.unwrap().is_none());
    let rotated_git = hub.git_token(m.id).await.unwrap();
    assert_ne!(rotated_git, git_token);
    assert_eq!(
        hub.verify_git_token(&rotated_git)
            .await
            .unwrap()
            .map(|a| a.id),
        Some(m.id)
    );

    hub.db()
        .move_machine(m.id, MachineStatus::Destroyed)
        .await
        .unwrap();
    assert!(hub.verify_git_token(&rotated_git).await.unwrap().is_none());
}

#[tokio::test]
async fn x_corra_thread_header_selects_the_exact_thread_and_rejects_foreign_machines() {
    let dir = tempfile::tempdir().unwrap();
    let (_, state, _) = start_hub(dir.path()).await;
    let hub = &state.hub;

    let m1 = new_id();
    let m2 = new_id();
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("existing".into()),
            ..Default::default()
        })
        .await
        .unwrap();

    let mk_thread = async |machine: MachineId, updated: i64, turn: &str| -> ThreadId {
        let id = new_id();
        hub.db()
            .insert_thread(&Thread {
                id,
                project: p.id,
                title: turn.into(),
                agent: AgentKind::Claude,
                machine: Some(machine),
                session_id: None,
                cwd: "~".into(),
                settings: AgentSettings::default(),
                status: ThreadStatus::Running,
                last_seq: 0,
                last_reply_seq: 0,
                seen_seq: 0,
                created_at: 0,
                updated_at: updated,
                pinned_at: None,
                settled_at: None,
                hidden_at: None,
                started_by: None,
                started_in: None,
                nested: false,
                worktree: None,
            })
            .await
            .unwrap();
        hub.append(
            id,
            None,
            updated,
            Event::TurnStarted {
                turn: turn.into(),
                input: vec![],
                settings: AgentSettings::default(),
                cause: None,
            },
        )
        .await
        .unwrap();
        id
    };

    let t_older = mk_thread(m1, 1000, "turn-old").await;
    let t_newer = mk_thread(m1, 2000, "turn-new").await;
    let t_other_machine = mk_thread(m2, 3000, "turn-other").await;

    let empty = axum::http::HeaderMap::new();
    assert_eq!(
        corra_hub::gitproxy::asking_thread(&state, m1, &empty).await,
        Some((t_newer, "turn-new".into()))
    );

    let mut headers = axum::http::HeaderMap::new();
    headers.insert("x-corra-thread", t_older.to_string().parse().unwrap());
    assert_eq!(
        corra_hub::gitproxy::asking_thread(&state, m1, &headers).await,
        Some((t_older, "turn-old".into()))
    );

    let mut foreign = axum::http::HeaderMap::new();
    foreign.insert(
        "x-corra-thread",
        t_other_machine.to_string().parse().unwrap(),
    );
    assert_eq!(
        corra_hub::gitproxy::asking_thread(&state, m1, &foreign).await,
        Some((t_newer, "turn-new".into()))
    );
}

#[tokio::test]
async fn logout_clears_push_subscription_and_sets_root_cookie_path_and_xff_uses_rightmost_ip() {
    let dir = tempfile::tempdir().unwrap();
    let (url, state, key) = {
        let mut env = crate::EnvGuard::lock().await;
        env.set("CORRA_TRUST_IP_HEADER", "X-Forwarded-For");
        start_hub(dir.path()).await
    };

    let client = reqwest::Client::new();
    for i in 0..10 {
        let r = client
            .post(format!("{url}/auth/key"))
            .header("x-forwarded-for", format!("198.51.100.{i}, 203.0.113.42"))
            .json(&json!({ "key": "wrong" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    }
    let locked = client
        .post(format!("{url}/auth/key"))
        .header("x-forwarded-for", "192.0.2.99, 203.0.113.42")
        .json(&json!({ "key": key }))
        .send()
        .await
        .unwrap();
    assert_eq!(locked.status(), StatusCode::TOO_MANY_REQUESTS);

    let login = client
        .post(format!("{url}/auth/key"))
        .header("x-forwarded-for", "198.51.100.1, 203.0.113.77")
        .json(&json!({ "key": key }))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::OK);
    let cookie = login
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let sessions = corra_hub::auth::list_sessions(&state.hub, None)
        .await
        .unwrap();
    assert_eq!(sessions.len(), 1);
    let sid = sessions[0].id.clone();
    subscribe(&state.hub, &sid).await;
    assert!(corra_hub::notify::subscribed(&state.hub, &sid).await);

    let out = client
        .post(format!("{url}/auth/logout"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(out.status(), StatusCode::OK);
    let set_cookie = out
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        set_cookie.contains("Path=/"),
        "logout Set-Cookie missing Path=/: {set_cookie}"
    );
    assert!(signed_in(&state.hub).await.is_empty());
    assert!(!corra_hub::notify::subscribed(&state.hub, &sid).await);

    corra_hub::auth::create_device_session(state.hub.db(), "phone")
        .await
        .unwrap();
    let phone = signed_in(&state.hub).await.pop().unwrap();
    subscribe(&state.hub, &phone).await;
    {
        let mut env = crate::EnvGuard::lock().await;
        env.set(
            "CORRA_ACCESS_KEY",
            "a-brand-new-access-key-for-rotation-test",
        );
        corra_hub::auth::load_access_key(&state.hub, &state.auth, dir.path())
            .await
            .unwrap();
        env.remove("CORRA_ACCESS_KEY");
    }
    assert!(signed_in(&state.hub).await.is_empty());
    assert!(!corra_hub::notify::subscribed(&state.hub, &phone).await);
}

async fn signed_in(hub: &corra_hub::hub::HubRef) -> Vec<String> {
    corra_hub::auth::list_sessions(hub, None)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect()
}

async fn subscribe(hub: &corra_hub::hub::HubRef, session: &str) {
    corra_hub::notify::subscribe(
        hub,
        session,
        &corra_hub::notify::Device::default(),
        "https://push.example.com/send/1",
        &corra_hub::webpush::b64(&[4; 65]),
        &corra_hub::webpush::b64(&[1; 16]),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn the_runner_arrives_whole_and_a_gzipped_push_is_still_guarded() {
    let dir = tempfile::tempdir().unwrap();
    let (url, state, _) = {
        let mut env = crate::EnvGuard::lock().await;
        env.remove("CORRA_ACCESS_KEY");
        env.remove("CORRA_TRUST_IP_HEADER");
        env.remove("CORRA_RUNNER_BIN");
        start_hub(dir.path()).await
    };
    let hub = &state.hub;

    let client = reqwest::Client::new();
    let runner_token = new_token("cm");
    let m = box_machine(hub, &runner_token).await;
    hub.create_project(NewProject {
        name: "p".into(),
        repos: vec!["acme/app".into()],
        machine: Some(m.id),
        provider: Some("existing".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    let fake_bin = dir.path().join("fake-runner");
    let bin_bytes = vec![0x7f; 64 * 1024];
    std::fs::write(&fake_bin, &bin_bytes).unwrap();
    let bin_res = {
        let mut env = crate::EnvGuard::lock().await;
        env.set("CORRA_RUNNER_BIN", &fake_bin);
        client
            .get(format!("{url}/dist/runner"))
            .bearer_auth(&runner_token)
            .header("accept-encoding", "gzip")
            .send()
            .await
            .unwrap()
    };
    assert_eq!(bin_res.status(), StatusCode::OK);
    assert_eq!(bin_res.headers()["content-encoding"], "gzip");
    let packed = bin_res.bytes().await.unwrap();
    let mut unpacked = vec![];
    std::io::Read::read_to_end(
        &mut flate2::read::GzDecoder::new(packed.as_ref()),
        &mut unpacked,
    )
    .unwrap();
    assert_eq!(unpacked, bin_bytes);

    crate::sign_in_to_github(hub, "ghp_fake").await;
    let git_token = hub.git_token(m.id).await.unwrap();
    let bad_gz = client
        .post(format!("{url}/git/acme/app.git/git-receive-pack"))
        .bearer_auth(&git_token)
        .header("content-encoding", "gzip")
        .body(b"not valid gzip".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(bad_gz.status(), StatusCode::FORBIDDEN);

    crate::seed_default_branch(dir.path(), "acme/app", "main");
    let raw_main = std::fs::read(format!(
        "{}/tests/pushes/main.bin",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&raw_main).unwrap();
    let packed = gz.finish().unwrap();
    let main_res = client
        .post(format!("{url}/git/acme/app.git/git-receive-pack"))
        .bearer_auth(&git_token)
        .header("content-encoding", "gzip")
        .body(packed)
        .send()
        .await
        .unwrap();
    assert_eq!(main_res.status(), StatusCode::OK);
    let body_text = String::from_utf8_lossy(&main_res.bytes().await.unwrap()).to_string();
    assert!(
        body_text.contains("ng refs/heads/main"),
        "expected guarded push refusal, got: {body_text:?}"
    );
}

#[tokio::test]
async fn a_push_service_that_hangs_or_fails_once_keeps_no_other_device_from_its_notification() {
    use axum::extract::Path;
    use axum::http::StatusCode;

    let (heard, mut asked) = tokio::sync::mpsc::unbounded_channel();
    let app = axum::Router::new().route(
        "/{device}",
        axum::routing::post(move |Path(device): Path<String>| {
            let heard = heard.clone();
            async move {
                heard.send(device.clone()).unwrap();
                if device == "hangs" {
                    std::future::pending::<()>().await;
                }
                StatusCode::SERVICE_UNAVAILABLE
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "https://corra.example.com".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let p256dh = corra_hub::notify::public_key(&hub).await.unwrap();
    let c = crate::db_file(dir.path());
    for device in ["hangs", "fails"] {
        c.execute(
            "INSERT INTO sessions (id, kind, method, name, created_at, expires_at) VALUES (?1, 'browser', 'key', ?1, 1, 1)",
            [device],
        )
        .unwrap();
        c.execute(
            "INSERT INTO push_subscriptions (session, endpoint, p256dh, auth, client, os, form, at)
             VALUES (?1, ?2, ?3, ?4, 'browser', 'linux', 'desktop', 1)",
            rusqlite::params![
                device,
                format!("{at}/{device}"),
                p256dh,
                corra_hub::webpush::b64(&[1; 16])
            ],
        )
        .unwrap();
    }
    let notice = corra_hub::notify::Notice {
        kind: "needs",
        thread: corra_proto::new_id(),
        title: "Fix the login".into(),
        body: "It waits for you".into(),
        resets_at: None,
    };
    corra_hub::notify::deliver(&hub, &notice, None);
    let mut tried = vec![];
    for _ in 0..3 {
        let next = tokio::time::timeout(std::time::Duration::from_secs(5), asked.recv()).await;
        tried.push(next.expect("nobody else was told").unwrap());
    }
    tried.sort();
    assert_eq!(tried, ["fails", "fails", "hangs"]);
}
