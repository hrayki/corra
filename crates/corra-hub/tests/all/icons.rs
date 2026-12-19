use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use base64::Engine;
use corra_hub::blobs::{GRACE_MS, sha256_hex};
use corra_hub::calls::exec_call;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, MAX_PROJECT_ICON_BYTES, NewProject, hash_token, new_token};
use corra_proto::app::AppCall;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use tokio::sync::mpsc;

fn encoded(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

async fn serve(dir: &std::path::Path) -> (String, HubRef) {
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let app = corra_hub::finish(built.router);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    (format!("127.0.0.1:{}", addr.port()), hub)
}

async fn project(hub: &HubRef, name: &str) -> Project {
    hub.create_project(NewProject {
        name: name.into(),
        provider: Some(EXISTING_PROVIDER.into()),
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn set(hub: &HubRef, project: ProjectId, png: &[u8]) -> Project {
    let reply = exec_call(
        hub,
        AppCall::SetProjectIcon {
            project,
            png: encoded(png),
        },
    )
    .await
    .unwrap();
    serde_json::from_value(reply).unwrap()
}

#[tokio::test]
async fn an_icon_is_set_served_replaced_removed_and_deleted_with_its_project() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = serve(dir.path()).await;
    let p = project(&hub, "branded").await;
    let http = reqwest::Client::new();
    let url = |sha: &str| format!("http://{addr}/blob/{sha}?type=image/png");

    let first = crate::icon_png([0xd9, 0x48, 0x0f, 0xff]);
    let first_sha = sha256_hex(&first);
    let updated = set(&hub, p.id, &first).await;
    assert_eq!(updated.icon.as_deref(), Some(first_sha.as_str()));
    assert_eq!(
        hub.db()
            .project(p.id)
            .await
            .unwrap()
            .unwrap()
            .icon
            .as_deref(),
        Some(first_sha.as_str())
    );
    let served = http.get(url(&first_sha)).send().await.unwrap();
    assert_eq!(served.status(), reqwest::StatusCode::OK);
    assert_eq!(served.headers()["content-type"], "image/png");
    assert!(
        served.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    assert_eq!(served.bytes().await.unwrap().as_ref(), first.as_slice());

    let second = crate::icon_png([0x25, 0x7d, 0xe0, 0xff]);
    let second_sha = sha256_hex(&second);
    assert_ne!(first_sha, second_sha);
    let replaced = set(&hub, p.id, &second).await;
    assert_eq!(replaced.icon.as_deref(), Some(second_sha.as_str()));
    let new_served = http.get(url(&second_sha)).send().await.unwrap();
    assert_eq!(new_served.status(), reqwest::StatusCode::OK);
    assert_eq!(
        new_served.bytes().await.unwrap().as_ref(),
        second.as_slice()
    );
    assert_eq!(
        http.get(url(&first_sha)).send().await.unwrap().status(),
        reqwest::StatusCode::NOT_FOUND
    );
    assert!(hub.blob(&first_sha).await.is_err());
    assert_eq!(
        hub.sweep_blobs(now_ms() + 2 * GRACE_MS).await.unwrap(),
        0,
        "a project icon is kept by the blob sweeper"
    );
    assert_eq!(hub.blob(&second_sha).await.unwrap(), second);

    let reply = exec_call(&hub, AppCall::RemoveProjectIcon { project: p.id })
        .await
        .unwrap();
    let removed: Project = serde_json::from_value(reply).unwrap();
    assert_eq!(removed.icon, None);
    assert_eq!(hub.db().project(p.id).await.unwrap().unwrap().icon, None);
    assert!(hub.blob(&second_sha).await.is_err());
    assert_eq!(
        http.get(url(&second_sha)).send().await.unwrap().status(),
        reqwest::StatusCode::NOT_FOUND
    );

    let third = crate::icon_png([0x2b, 0x8a, 0x3e, 0xff]);
    let third_sha = sha256_hex(&third);
    assert_eq!(
        set(&hub, p.id, &third).await.icon.as_deref(),
        Some(third_sha.as_str())
    );
    assert_eq!(
        http.get(url(&third_sha)).send().await.unwrap().status(),
        reqwest::StatusCode::OK
    );
    exec_call(&hub, AppCall::DeleteProject { project: p.id })
        .await
        .unwrap();
    assert!(hub.blob(&third_sha).await.is_err());
    assert_eq!(
        http.get(url(&third_sha)).send().await.unwrap().status(),
        reqwest::StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn an_icon_must_be_a_small_png() {
    let dir = tempfile::tempdir().unwrap();
    let (_, hub) = serve(dir.path()).await;
    let p = project(&hub, "checked").await;
    let mut wrong_size = crate::icon_png([0xd9, 0x48, 0x0f, 0xff]);
    wrong_size[16..20].copy_from_slice(&64u32.to_be_bytes());
    let oversized = vec![0u8; MAX_PROJECT_ICON_BYTES + 1];
    for bad in [
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>".to_vec(),
        wrong_size,
        oversized,
    ] {
        assert!(
            exec_call(
                &hub,
                AppCall::SetProjectIcon {
                    project: p.id,
                    png: encoded(&bad),
                },
            )
            .await
            .is_err()
        );
    }
    assert_eq!(hub.db().project(p.id).await.unwrap().unwrap().icon, None);
}

async fn manager_caller(
    hub: &HubRef,
) -> (
    Thread,
    MachineId,
    Arc<Mutex<HashMap<String, Vec<u8>>>>,
    Arc<Mutex<Vec<(String, u64)>>>,
) {
    let manager = hub
        .create_project(NewProject {
            name: "ops".into(),
            provider: Some(EXISTING_PROVIDER.into()),
            trusted: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "ops-box".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: String::new(),
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    let now = now_ms();
    let caller = Thread {
        id: new_id(),
        project: manager.id,
        title: "manager".into(),
        agent: AgentKind::Claude,
        machine: Some(machine.id),
        session_id: None,
        cwd: "/work".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: now,
        updated_at: now,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&caller).await.unwrap();
    let files = Arc::new(Mutex::new(HashMap::<String, Vec<u8>>::new()));
    let requests = Arc::new(Mutex::new(Vec::<(String, u64)>::new()));
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine.id, tx, Default::default()).await;
    let (files_bg, requests_bg, hub_bg) = (files.clone(), requests.clone(), hub.clone());
    let machine_id = machine.id;
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let HubMsg::Request {
                id,
                body: RunnerRequest::ReadFile { path, max_bytes },
            } = msg
            else {
                continue;
            };
            requests_bg.lock().unwrap().push((path.clone(), max_bytes));
            let found = files_bg.lock().unwrap().get(&path).cloned();
            match found {
                Some(bytes) => {
                    let truncated = bytes.len() as u64 > max_bytes;
                    let shown = bytes.len().min(max_bytes as usize);
                    let (text, base64) = match String::from_utf8(bytes[..shown].to_vec()) {
                        Ok(s) => (Some(s), None),
                        Err(e) => (None, Some(encoded(&e.into_bytes()))),
                    };
                    hub_bg.resolve_pending(
                        machine_id,
                        id,
                        Ok(serde_json::json!({
                            "path": path,
                            "size": bytes.len(),
                            "truncated": truncated,
                            "text": text,
                            "base64": base64,
                        })),
                    );
                }
                None => hub_bg.resolve_pending(
                    machine_id,
                    id,
                    Err(format!(
                        "reading {path}: No such file or directory (os error 2)"
                    )),
                ),
            }
        }
    });
    (caller, machine_id, files, requests)
}

#[tokio::test]
async fn a_manager_sets_replaces_and_removes_a_project_icon_read_from_its_machine() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = serve(dir.path()).await;
    let (caller, machine, files, requests) = manager_caller(&hub).await;
    let p = project(&hub, "branded").await;
    let save = |input: serde_json::Value| {
        let hub = hub.clone();
        async move {
            corra_hub::tools::call(&hub, machine, caller.id, "t1", "projects.save", input).await
        }
    };

    let first = crate::icon_png([0xd9, 0x48, 0x0f, 0xff]);
    files
        .lock()
        .unwrap()
        .insert("/work/icon.png".into(), first.clone());
    let first_sha = sha256_hex(&first);
    let saved = save(serde_json::json!({ "project": "branded", "icon": "icon.png" }))
        .await
        .unwrap();
    assert_eq!(saved["icon"].as_str(), Some(first_sha.as_str()));
    assert_eq!(
        hub.db()
            .project(p.id)
            .await
            .unwrap()
            .unwrap()
            .icon
            .as_deref(),
        Some(first_sha.as_str())
    );
    assert_eq!(hub.blob(&first_sha).await.unwrap(), first);
    let served = reqwest::Client::new()
        .get(format!("http://{addr}/blob/{first_sha}?type=image/png"))
        .send()
        .await
        .unwrap();
    assert_eq!(served.status(), reqwest::StatusCode::OK);
    assert_eq!(served.headers()["content-type"], "image/png");
    assert_eq!(served.bytes().await.unwrap().as_ref(), first.as_slice());
    assert_eq!(
        requests.lock().unwrap().clone(),
        vec![(
            "/work/icon.png".to_string(),
            MAX_PROJECT_ICON_BYTES as u64 + 1
        )]
    );

    let second = crate::icon_png([0x25, 0x7d, 0xe0, 0xff]);
    files
        .lock()
        .unwrap()
        .insert("/work/icon.png".into(), second.clone());
    let second_sha = sha256_hex(&second);
    let replaced = save(serde_json::json!({ "project": "branded", "icon": "icon.png" }))
        .await
        .unwrap();
    assert_eq!(replaced["icon"].as_str(), Some(second_sha.as_str()));
    assert_eq!(hub.blob(&second_sha).await.unwrap(), second);
    assert!(hub.blob(&first_sha).await.is_err());

    let kept = save(serde_json::json!({ "project": "branded", "rules": "be kind" }))
        .await
        .unwrap();
    assert_eq!(kept["icon"].as_str(), Some(second_sha.as_str()));
    assert_eq!(kept["rules"], serde_json::json!("be kind"));
    assert_eq!(
        hub.db()
            .project(p.id)
            .await
            .unwrap()
            .unwrap()
            .icon
            .as_deref(),
        Some(second_sha.as_str())
    );

    let removed = save(serde_json::json!({ "project": "branded", "icon": "" }))
        .await
        .unwrap();
    assert_eq!(removed["icon"], serde_json::Value::Null);
    assert_eq!(hub.db().project(p.id).await.unwrap().unwrap().icon, None);
    assert!(hub.blob(&second_sha).await.is_err());
    assert_eq!(
        requests.lock().unwrap().len(),
        2,
        "removing an icon reads no file"
    );
}

#[tokio::test]
async fn a_manager_creates_a_project_with_an_icon_read_from_its_machine() {
    let dir = tempfile::tempdir().unwrap();
    let (_, hub) = serve(dir.path()).await;
    let (caller, machine, files, _) = manager_caller(&hub).await;
    let png = crate::icon_png([0x2b, 0x8a, 0x3e, 0xff]);
    files
        .lock()
        .unwrap()
        .insert("/tmp/fresh.png".into(), png.clone());
    let sha = sha256_hex(&png);
    let made = corra_hub::tools::call(
        &hub,
        machine,
        caller.id,
        "t1",
        "projects.save",
        serde_json::json!({
            "project": "fresh",
            "create": true,
            "provider": "modal",
            "icon": "/tmp/fresh.png"
        }),
    )
    .await
    .unwrap();
    assert_eq!(made["icon"].as_str(), Some(sha.as_str()));
    let fresh = hub.db().project_by_name("fresh").await.unwrap().unwrap();
    assert_eq!(fresh.icon.as_deref(), Some(sha.as_str()));
    assert_eq!(hub.blob(&sha).await.unwrap(), png);

    let manager_project = hub.db().project(caller.project).await.unwrap().unwrap();
    let defs = corra_hub::tools::defs_for(&hub, &manager_project).await;
    let save_def = defs
        .iter()
        .find(|d| d.action == "projects.save")
        .expect("projects.save is a manager tool");
    assert_eq!(
        save_def.input_schema["properties"]["icon"]["type"],
        serde_json::json!("string")
    );
    assert_eq!(
        save_def.input_schema["properties"]["icon"]["description"],
        serde_json::json!("")
    );
}

#[tokio::test]
async fn a_bad_icon_file_leaves_the_project_and_its_icon_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (_, hub) = serve(dir.path()).await;
    let (caller, machine, files, _) = manager_caller(&hub).await;
    let p = project(&hub, "checked").await;
    let good = crate::icon_png([0x6d, 0x6a, 0x64, 0xff]);
    let good_sha = sha256_hex(&good);
    assert_eq!(
        set(&hub, p.id, &good).await.icon.as_deref(),
        Some(good_sha.as_str())
    );
    let mut wrong_size = crate::icon_png([0xd9, 0x48, 0x0f, 0xff]);
    wrong_size[16..20].copy_from_slice(&64u32.to_be_bytes());
    files.lock().unwrap().insert(
        "/work/bad.png".into(),
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>".to_vec(),
    );
    files
        .lock()
        .unwrap()
        .insert("/work/wrong-size.png".into(), wrong_size);
    files.lock().unwrap().insert(
        "/work/big.png".into(),
        vec![0u8; MAX_PROJECT_ICON_BYTES + 1],
    );
    let save = |input: serde_json::Value| {
        let hub = hub.clone();
        async move {
            corra_hub::tools::call(&hub, machine, caller.id, "t1", "projects.save", input).await
        }
    };
    for (path, wants) in [
        (
            "missing.png",
            vec!["not found", "missing.png", "/work/missing.png"],
        ),
        ("bad.png", vec!["bad.png", "PNG"]),
        ("wrong-size.png", vec!["wrong-size.png", "128 by 128"]),
        ("big.png", vec!["big.png", "too big", "2 MB"]),
    ] {
        let err = save(serde_json::json!({
            "project": "checked",
            "rules": "should not stick",
            "icon": path
        }))
        .await
        .unwrap_err()
        .to_string();
        for want in wants {
            assert!(err.contains(want), "{path}: {err}");
        }
        let after = hub.db().project(p.id).await.unwrap().unwrap();
        assert_eq!(after.icon.as_deref(), Some(good_sha.as_str()), "{path}");
        assert_eq!(after.rules, "", "{path}: {err}");
    }
    let err = save(serde_json::json!({
        "project": "ghost",
        "create": true,
        "provider": "modal",
        "icon": "missing.png"
    }))
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("not found"), "{err}");
    assert!(hub.db().project_by_name("ghost").await.unwrap().is_none());
    assert_eq!(hub.blob(&good_sha).await.unwrap(), good);
    let err = save(serde_json::json!({ "project": "checked", "icon": 123 }))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("icon must be a string"), "{err}");
    assert_eq!(
        hub.db()
            .project(p.id)
            .await
            .unwrap()
            .unwrap()
            .icon
            .as_deref(),
        Some(good_sha.as_str())
    );
    let removed = save(serde_json::json!({ "project": "checked", "icon": "  " }))
        .await
        .unwrap();
    assert_eq!(removed["icon"], serde_json::Value::Null);
    assert_eq!(hub.db().project(p.id).await.unwrap().unwrap().icon, None);
    assert!(hub.blob(&good_sha).await.is_err());
}

#[tokio::test]
async fn an_old_database_opens_and_takes_an_icon_after_migrating() {
    let dir = crate::all::schema::fixture_of("corra-v47.db");
    let hub = crate::all::schema::migrate(dir.path()).await;
    let p = hub.db().project_by_name("fixture").await.unwrap().unwrap();
    assert_eq!(p.icon, None);
    let png = crate::icon_png([0x6d, 0x6a, 0x64, 0xff]);
    let sha = sha256_hex(&png);
    let updated = set(&hub, p.id, &png).await;
    assert_eq!(updated.icon.as_deref(), Some(sha.as_str()));
    assert_eq!(hub.blob(&sha).await.unwrap(), png);
}
