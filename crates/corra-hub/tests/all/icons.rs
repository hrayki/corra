use std::net::SocketAddr;

use base64::Engine;
use corra_hub::blobs::{GRACE_MS, sha256_hex};
use corra_hub::calls::exec_call;
use corra_hub::hub::{HubRef, MAX_PROJECT_ICON_BYTES, NewProject};
use corra_proto::app::AppCall;
use corra_proto::*;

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
