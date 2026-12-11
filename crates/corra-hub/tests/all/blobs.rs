use std::net::SocketAddr;
use std::time::Duration;

use base64::Engine;
use corra_hub::blobs::{GRACE_MS, sha256_hex};
use corra_hub::hub::HubRef;
use corra_proto::runner::HubMsg;
use corra_proto::*;
use tokio::sync::mpsc;

async fn serve(dir: &std::path::Path) -> (String, HubRef, ThreadId, MachineId) {
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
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
    let p = hub
        .create_project(corra_hub::hub::NewProject {
            name: "p".into(),
            provider: Some(EXISTING_PROVIDER.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let machine = hub
        .db()
        .insert_machine(corra_hub::db::NewMachine {
            name: "box".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: String::new(),
            token_hash: "box-hash".into(),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: Some("s".into()),
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 0,
        updated_at: now_ms(),
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    (addr.to_string(), hub, t.id, machine)
}

fn picture() -> Vec<u8> {
    (0..20_000u32).map(|i| (i * 7 % 251) as u8).collect()
}

fn image(bytes: &[u8]) -> InputPart {
    InputPart::Image {
        media_type: "image/png".into(),
        data: base64::engine::general_purpose::STANDARD.encode(bytes),
    }
}

fn asked_with(part: InputPart) -> Event {
    Event::ItemCompleted {
        turn: "t1".into(),
        item: serde_json::from_value(serde_json::json!({
            "id": "t1:input",
            "type": "user_message",
            "content": [{ "type": "text", "text": "look" }, part],
        }))
        .unwrap(),
    }
}

async fn last_event(hub: &HubRef, thread: ThreadId) -> Event {
    let events = hub.db().events_after(thread, 0, 100).await.unwrap();
    events.last().unwrap().event.clone()
}

#[tokio::test]
async fn an_image_in_an_event_becomes_one_blob_and_reads_back_whole() {
    let dir = tempfile::tempdir().unwrap();
    let (_, hub, thread, _) = serve(dir.path()).await;
    let bytes = picture();
    let sha = sha256_hex(&bytes);
    let sent = asked_with(image(&bytes));
    hub.append(thread, None, 1, sent.clone()).await.unwrap();
    hub.append(thread, None, 2, sent.clone()).await.unwrap();

    let mut stored = last_event(&hub, thread).await;
    assert_eq!(
        stored.parts_mut()[1],
        &mut InputPart::StoredImage {
            media_type: "image/png".into(),
            sha256: sha.clone(),
            size: bytes.len() as u64,
        }
    );
    let object = dir.path().join("blobs").join(&sha[..2]).join(&sha);
    assert_eq!(std::fs::read(&object).unwrap(), bytes);
    assert_eq!(
        std::fs::read_dir(object.parent().unwrap()).unwrap().count(),
        1
    );

    for p in stored.parts_mut() {
        hub.resolve_images(std::slice::from_mut(p)).await.unwrap();
    }
    assert_eq!(stored, sent, "the event didn't come back as it was sent");
}

#[tokio::test]
async fn an_agent_gets_a_stored_image_as_its_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let (_, hub, thread, machine) = serve(dir.path()).await;
    let bytes = picture();
    hub.append(thread, None, 1, asked_with(image(&bytes)))
        .await
        .unwrap();
    let mut stored = last_event(&hub, thread).await;
    let again = stored.parts_mut()[1].clone();
    assert!(matches!(again, InputPart::StoredImage { .. }));

    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, [thread].into_iter().collect())
        .await;
    let project = hub.db().thread(thread).await.unwrap().unwrap().project;
    hub.mark_prepared(machine, project);
    hub.send(thread, vec![again], None, false).await.unwrap();
    let prompt = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("nothing reached the runner")
        .unwrap();
    let HubMsg::Prompt { input, .. } = prompt else {
        panic!("expected a prompt, got {prompt:?}");
    };
    assert_eq!(input, [image(&bytes)]);
}

#[tokio::test]
async fn the_app_reads_an_image_by_its_hash_once_signed_in() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub, thread, _) = serve(dir.path()).await;
    let bytes = picture();
    let sha = sha256_hex(&bytes);
    hub.append(thread, None, 1, asked_with(image(&bytes)))
        .await
        .unwrap();
    let token = corra_hub::auth::create_device_session(hub.db(), "phone")
        .await
        .unwrap();
    let http = reqwest::Client::new();
    let url = format!("http://{addr}/blob/{sha}?type=image/png");

    let anonymous = http.get(&url).send().await.unwrap();
    assert_eq!(anonymous.status(), 401);

    let r = http.get(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "image/png");
    assert!(
        r.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    assert_eq!(r.bytes().await.unwrap().to_vec(), bytes);

    let script = http
        .get(format!("http://{addr}/blob/{sha}?type=text/html"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(script.headers()["content-type"], "application/octet-stream");

    let unknown = sha256_hex(b"never stored");
    let missing = http
        .get(format!("http://{addr}/blob/{unknown}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
}

#[tokio::test]
async fn a_blob_outlives_its_last_thread_by_the_grace_period() {
    let dir = tempfile::tempdir().unwrap();
    let (_, hub, thread, _) = serve(dir.path()).await;
    let bytes = picture();
    let sha = sha256_hex(&bytes);
    for event in [
        Event::TurnStarted {
            turn: "t1".into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
        asked_with(image(&bytes)),
        Event::TurnCompleted {
            turn: "t1".into(),
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            anchor: Some("m1".into()),
            resets_at: None,
        },
    ] {
        hub.append(thread, None, 1, event).await.unwrap();
    }
    let fork = hub.fork_thread(thread, None).await.unwrap().id;
    hub.db().delete_thread(thread).await.unwrap();

    let now = now_ms();
    assert_eq!(hub.sweep_blobs(now).await.unwrap(), 0);
    assert_eq!(
        hub.sweep_blobs(now + 2 * GRACE_MS).await.unwrap(),
        0,
        "the fork still shows the image"
    );
    assert_eq!(hub.blob(&sha).await.unwrap(), bytes);

    hub.db().delete_thread(fork).await.unwrap();
    let orphaned = now_ms();
    assert_eq!(hub.sweep_blobs(orphaned).await.unwrap(), 0);
    assert_eq!(
        hub.sweep_blobs(orphaned + GRACE_MS - 1000).await.unwrap(),
        0,
        "deleted before its grace period ended"
    );
    assert_eq!(
        hub.sweep_blobs(orphaned + GRACE_MS + 1000).await.unwrap(),
        1
    );
    assert!(hub.blob(&sha).await.is_err());
}
