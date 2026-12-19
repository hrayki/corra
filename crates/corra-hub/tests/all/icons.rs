use std::net::SocketAddr;

use base64::Engine;
use corra_hub::blobs::{GRACE_MS, sha256_hex};
use corra_hub::calls::exec_call;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, MAX_PROJECT_ICON_BYTES, NewProject};
use corra_proto::app::AppCall;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use serde_json::json;
use tokio::sync::mpsc;

fn encoded(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn file_content(path: &str, bytes: &[u8]) -> serde_json::Value {
    match std::str::from_utf8(bytes) {
        Ok(text) => json!({
            "path": path,
            "size": bytes.len(),
            "truncated": false,
            "text": text,
            "base64": null,
        }),
        Err(_) => json!({
            "path": path,
            "size": bytes.len(),
            "truncated": false,
            "text": null,
            "base64": encoded(bytes),
        }),
    }
}

async fn manager_caller(hub: &HubRef, name: &str) -> (MachineId, ThreadId) {
    let p = hub
        .create_project(NewProject {
            name: name.into(),
            provider: Some(EXISTING_PROVIDER.into()),
            trusted: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: format!("{name}-laptop"),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: String::new(),
            token_hash: format!("{name}-hash"),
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
        project: p.id,
        title: format!("{name}-manager"),
        agent: AgentKind::Claude,
        machine: Some(machine),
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
    hub.db().insert_thread(&thread).await.unwrap();
    (machine, thread.id)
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

async fn save_project(
    hub: &HubRef,
    machine: MachineId,
    caller: ThreadId,
    input: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    corra_hub::tools::call(hub, machine, caller, "t1", "projects.save", input).await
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

#[tokio::test]
async fn a_manager_sets_replaces_and_removes_a_project_icon_from_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = serve(dir.path()).await;
    let (machine, caller) = manager_caller(&hub, "ops").await;
    let def = corra_hub::manage::defs(&hub)
        .await
        .into_iter()
        .find(|d| d.action == "projects.save")
        .unwrap();
    assert_eq!(
        def.input_schema["properties"]["icon"]["description"],
        json!("")
    );

    let first = crate::icon_png([0xd9, 0x48, 0x0f, 0xff]);
    let first_sha = sha256_hex(&first);
    let second = crate::icon_png([0x25, 0x7d, 0xe0, 0xff]);
    let second_sha = sha256_hex(&second);
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, Default::default()).await;
    let hub_bg = hub.clone();
    let first_reply = first.clone();
    let second_reply = second.clone();
    let runner = tokio::spawn(async move {
        for (want, bytes) in [
            ("/work/logo.png", first_reply),
            ("/work/next.png", second_reply),
        ] {
            let Some(HubMsg::Request {
                id,
                body: RunnerRequest::ReadFile { path, max_bytes },
            }) = rx.recv().await
            else {
                panic!("expected ReadFile");
            };
            assert_eq!(path, want);
            assert_eq!(max_bytes, MAX_PROJECT_ICON_BYTES as u64);
            hub_bg.resolve_pending(machine, id, Ok(file_content(&path, &bytes)));
        }
    });

    let made = save_project(
        &hub,
        machine,
        caller,
        json!({ "project": "fresh", "create": true, "provider": "modal", "icon": "logo.png" }),
    )
    .await
    .unwrap();
    assert_eq!(made["icon"].as_str(), Some(first_sha.as_str()));
    let p = hub.db().project_by_name("fresh").await.unwrap().unwrap();
    assert_eq!(p.icon.as_deref(), Some(first_sha.as_str()));
    assert_eq!(hub.blob(&first_sha).await.unwrap(), first);
    let served = reqwest::Client::new()
        .get(format!("http://{addr}/blob/{first_sha}?type=image/png"))
        .send()
        .await
        .unwrap();
    assert_eq!(served.status(), reqwest::StatusCode::OK);
    assert_eq!(served.bytes().await.unwrap().as_ref(), first.as_slice());

    let changed = save_project(
        &hub,
        machine,
        caller,
        json!({ "project": "fresh", "icon": "next.png" }),
    )
    .await
    .unwrap();
    runner.await.unwrap();
    assert_eq!(changed["icon"].as_str(), Some(second_sha.as_str()));
    assert_eq!(hub.blob(&second_sha).await.unwrap(), second);
    assert!(hub.blob(&first_sha).await.is_err());
    let listed = corra_hub::tools::call(&hub, machine, caller, "t1", "projects.list", json!({}))
        .await
        .unwrap();
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "fresh" && p["icon"].as_str() == Some(second_sha.as_str()))
    );

    let removed = save_project(
        &hub,
        machine,
        caller,
        json!({ "project": "fresh", "icon": "" }),
    )
    .await
    .unwrap();
    assert_eq!(removed["icon"], json!(null));
    assert_eq!(
        hub.db()
            .project_by_name("fresh")
            .await
            .unwrap()
            .unwrap()
            .icon,
        None
    );
    assert!(hub.blob(&second_sha).await.is_err());
}

#[tokio::test]
async fn a_manager_icon_file_must_be_a_small_png_that_exists() {
    let dir = tempfile::tempdir().unwrap();
    let (_, hub) = serve(dir.path()).await;
    let (machine, caller) = manager_caller(&hub, "ops").await;
    let p = project(&hub, "checked").await;
    let mut wrong_size = crate::icon_png([0xd9, 0x48, 0x0f, 0xff]);
    wrong_size[16..20].copy_from_slice(&64u32.to_be_bytes());
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, Default::default()).await;
    let hub_bg = hub.clone();
    let runner = tokio::spawn(async move {
        for _ in 0..4 {
            let Some(HubMsg::Request {
                id,
                body: RunnerRequest::ReadFile { path, .. },
            }) = rx.recv().await
            else {
                panic!("expected ReadFile");
            };
            let answer: Result<serde_json::Value, String> = match path.as_str() {
                "/work/missing.png" => {
                    Err("reading /work/missing.png: No such file or directory (os error 2)".into())
                }
                "/work/notes.png" => Ok(file_content(
                    &path,
                    b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
                )),
                "/work/big.png" => Ok(json!({
                    "path": &path,
                    "size": MAX_PROJECT_ICON_BYTES + 1,
                    "truncated": true,
                    "text": null,
                    "base64": "",
                })),
                "/work/wrong.png" => Ok(file_content(&path, &wrong_size)),
                other => panic!("unexpected {other}"),
            };
            hub_bg.resolve_pending(machine, id, answer);
        }
    });
    for (icon, why) in [
        ("missing.png", "not found"),
        ("notes.png", "image"),
        ("big.png", "2 MB"),
        ("wrong.png", "128 by 128"),
    ] {
        let err = save_project(
            &hub,
            machine,
            caller,
            json!({ "project": p.name, "icon": icon }),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains(why), "{icon}: {err:#}");
    }
    runner.await.unwrap();
    assert_eq!(hub.db().project(p.id).await.unwrap().unwrap().icon, None);
}
