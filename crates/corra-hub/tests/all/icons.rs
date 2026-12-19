use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use base64::Engine;
use corra_hub::blobs::{GRACE_MS, sha256_hex};
use corra_hub::calls::exec_call;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, MAX_PROJECT_ICON_BYTES, NewProject};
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

enum IconFile {
    Bytes(Vec<u8>),
    Text(String),
}

async fn manager_caller(hub: &HubRef) -> (Project, MachineId, Thread) {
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
            name: "caller-box".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: String::new(),
            token_hash: "caller-hash".into(),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let now = now_ms();
    let thread = Thread {
        id: new_id(),
        project: manager.id,
        title: "manager".into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: None,
        cwd: "/work".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Running,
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
    hub.db().insert_thread(&thread).await.unwrap();
    (manager, machine, thread)
}

async fn serve_icon_files(
    hub: &HubRef,
    machine: MachineId,
    files: HashMap<String, IconFile>,
) -> Arc<Mutex<Vec<String>>> {
    let files = Arc::new(Mutex::new(files));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, Default::default()).await;
    let runner_seen = seen.clone();
    let runner = hub.clone();
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let HubMsg::Request {
                id,
                body: RunnerRequest::ReadFile { path, max_bytes },
            } = msg
            else {
                continue;
            };
            runner_seen.lock().unwrap().push(path.clone());
            let reply = match files.lock().unwrap().get(&path) {
                Some(IconFile::Bytes(bytes)) => {
                    let truncated = bytes.len() as u64 > max_bytes;
                    let shown = if truncated {
                        &bytes[..max_bytes as usize]
                    } else {
                        bytes
                    };
                    Ok(serde_json::json!({
                        "path": path,
                        "size": bytes.len(),
                        "truncated": truncated,
                        "text": null,
                        "base64": encoded(shown),
                    }))
                }
                Some(IconFile::Text(text)) => Ok(serde_json::json!({
                    "path": path,
                    "size": text.len(),
                    "truncated": false,
                    "text": text,
                    "base64": null,
                })),
                None => Err(format!(
                    "reading {path}: No such file or directory (os error 2)"
                )),
            };
            runner.resolve_pending(machine, id, reply);
        }
    });
    seen
}

async fn save_icon(
    hub: &HubRef,
    machine: MachineId,
    thread: ThreadId,
    input: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    corra_hub::tools::call(hub, machine, thread, "t1", "projects.save", input).await
}

#[tokio::test]
async fn a_manager_sets_a_project_icon_from_a_file_on_its_machine_and_removes_it() {
    let dir = tempfile::tempdir().unwrap();
    let (_, hub) = serve(dir.path()).await;
    let (manager, machine, caller) = manager_caller(&hub).await;
    let first = crate::icon_png([0xd9, 0x48, 0x0f, 0xff]);
    let first_sha = sha256_hex(&first);
    let second = crate::icon_png([0x25, 0x7d, 0xe0, 0xff]);
    let second_sha = sha256_hex(&second);
    let mut files = HashMap::new();
    files.insert("/work/icon.png".to_string(), IconFile::Bytes(first.clone()));
    files.insert(
        "/elsewhere/second.png".to_string(),
        IconFile::Bytes(second.clone()),
    );
    let seen = serve_icon_files(&hub, machine, files).await;

    let defs = corra_hub::tools::defs_for(&hub, &manager).await;
    let save = defs.iter().find(|d| d.action == "projects.save").unwrap();
    let icon = &save.input_schema["properties"]["icon"];
    assert_eq!(icon["type"], "string", "{save:?}");
    assert_eq!(icon["description"], "", "{save:?}");

    let target = project(&hub, "branded").await;
    let saved = save_icon(
        &hub,
        machine,
        caller.id,
        serde_json::json!({ "project": "branded", "icon": "icon.png" }),
    )
    .await
    .unwrap();
    assert_eq!(saved["icon"], first_sha.as_str());
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        ["/work/icon.png".to_string()]
    );
    assert_eq!(
        hub.db()
            .project(target.id)
            .await
            .unwrap()
            .unwrap()
            .icon
            .as_deref(),
        Some(first_sha.as_str())
    );
    assert_eq!(hub.blob(&first_sha).await.unwrap(), first);

    let kept = save_icon(
        &hub,
        machine,
        caller.id,
        serde_json::json!({ "project": "branded", "rules": "read first" }),
    )
    .await
    .unwrap();
    assert_eq!(kept["icon"], first_sha.as_str());
    assert_eq!(kept["rules"], "read first");
    assert_eq!(seen.lock().unwrap().len(), 1);

    let replaced = save_icon(
        &hub,
        machine,
        caller.id,
        serde_json::json!({ "project": "branded", "icon": "/elsewhere/second.png" }),
    )
    .await
    .unwrap();
    assert_eq!(replaced["icon"], second_sha.as_str());
    assert!(hub.blob(&first_sha).await.is_err());
    assert_eq!(hub.blob(&second_sha).await.unwrap(), second);

    let removed = save_icon(
        &hub,
        machine,
        caller.id,
        serde_json::json!({ "project": "branded", "icon": "" }),
    )
    .await
    .unwrap();
    assert_eq!(removed["icon"], serde_json::Value::Null);
    assert_eq!(
        hub.db().project(target.id).await.unwrap().unwrap().icon,
        None
    );
    assert!(hub.blob(&second_sha).await.is_err());
    assert_eq!(seen.lock().unwrap().len(), 2);

    let made = save_icon(
        &hub,
        machine,
        caller.id,
        serde_json::json!({
            "project": "fresh",
            "create": true,
            "provider": "modal",
            "icon": "icon.png",
        }),
    )
    .await
    .unwrap();
    assert_eq!(made["icon"], first_sha.as_str());
    let fresh = hub.db().project_by_name("fresh").await.unwrap().unwrap();
    assert_eq!(fresh.icon.as_deref(), Some(first_sha.as_str()));
    assert_eq!(hub.blob(&first_sha).await.unwrap(), first);
}

#[tokio::test]
async fn a_project_icon_file_must_exist_be_a_png_be_128_and_fit() {
    let dir = tempfile::tempdir().unwrap();
    let (_, hub) = serve(dir.path()).await;
    let (_, machine, caller) = manager_caller(&hub).await;
    let target = project(&hub, "checked").await;
    let good = crate::icon_png([0xd9, 0x48, 0x0f, 0xff]);
    let good_sha = sha256_hex(&good);
    let mut wrong_size = crate::icon_png([0xd9, 0x48, 0x0f, 0xff]);
    wrong_size[16..20].copy_from_slice(&64u32.to_be_bytes());
    let mut files = HashMap::new();
    files.insert("/work/icon.png".to_string(), IconFile::Bytes(good.clone()));
    files.insert(
        "/work/markup.png".to_string(),
        IconFile::Text("<svg xmlns=\"http://www.w3.org/2000/svg\"/>".into()),
    );
    files.insert(
        "/work/wrong-size.png".to_string(),
        IconFile::Bytes(wrong_size),
    );
    files.insert(
        "/work/big.png".to_string(),
        IconFile::Bytes(vec![0u8; MAX_PROJECT_ICON_BYTES + 1]),
    );
    serve_icon_files(&hub, machine, files).await;

    save_icon(
        &hub,
        machine,
        caller.id,
        serde_json::json!({ "project": "checked", "icon": "icon.png" }),
    )
    .await
    .unwrap();

    for (icon, want) in [
        ("nope.png", "not found"),
        ("markup.png", "PNG"),
        ("wrong-size.png", "128 by 128"),
        ("big.png", "too big"),
    ] {
        let err = save_icon(
            &hub,
            machine,
            caller.id,
            serde_json::json!({ "project": "checked", "icon": icon }),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains(want), "{icon}: {err}");
        assert!(err.contains(icon), "{icon}: {err}");
        assert_eq!(
            hub.db()
                .project(target.id)
                .await
                .unwrap()
                .unwrap()
                .icon
                .as_deref(),
            Some(good_sha.as_str()),
            "{icon}: {err}"
        );
    }
    assert_eq!(hub.blob(&good_sha).await.unwrap(), good);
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
