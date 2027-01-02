use std::net::SocketAddr;

use corra_hub::blobs::{GRACE_MS, sha256_hex};
use corra_hub::hub::HubRef;
use corra_proto::images::{ImageRef, Thumb};
use corra_proto::*;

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
            disk_gb: None,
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
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    (addr.to_string(), hub, t.id, machine)
}

fn picture() -> Vec<u8> {
    (0..20_000u32).map(|i| (i * 7 % 251) as u8).collect()
}

async fn image(hub: &HubRef, bytes: &[u8]) -> InputPart {
    let sha256 = sha256_hex(bytes);
    hub.put_image_blob(&sha256, bytes.to_vec().into())
        .await
        .unwrap();
    InputPart::StoredImage(ImageRef {
        media_type: "image/png".into(),
        sha256,
        size: bytes.len() as u64,
        name: Some("shot.png".into()),
        width: Some(200),
        height: Some(100),
        path: Some("~/shots/shot.png".into()),
        thumb: None,
    })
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
async fn an_image_an_event_names_is_kept_and_one_that_never_arrived_turns_into_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let (_, hub, thread, _) = serve(dir.path()).await;
    let bytes = picture();
    let shown = image(&hub, &bytes).await;
    let mut thumbed = shown.clone();
    let small = picture()[..500].to_vec();
    if let InputPart::StoredImage(i) = &mut thumbed {
        let sha256 = sha256_hex(&small);
        hub.put_image_blob(&sha256, small.clone().into())
            .await
            .unwrap();
        i.thumb = Some(Thumb {
            media_type: "image/jpeg".into(),
            sha256,
            size: small.len() as u64,
        });
    }
    hub.append(thread, None, 1, asked_with(thumbed.clone()))
        .await
        .unwrap();
    assert_eq!(last_event(&hub, thread).await, asked_with(thumbed));
    let db = dir.path().join("corra.db");
    let linked: i64 = corra_core::packed::open(&db)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM event_blobs WHERE thread = ?1",
            [thread.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(linked, 2, "the image and its thumbnail are both kept");

    let mut lost = shown;
    if let InputPart::StoredImage(i) = &mut lost {
        i.sha256 = sha256_hex(b"never uploaded");
    }
    hub.append(thread, None, 2, asked_with(lost)).await.unwrap();
    let Event::ItemCompleted { item, .. } = last_event(&hub, thread).await else {
        panic!("the event went");
    };
    let ItemBody::UserMessage { content } = item.body else {
        panic!("the message went");
    };
    assert!(
        matches!(&content[1], InputPart::Text { text } if text.contains("shot.png")),
        "{content:?}"
    );
}

fn said(turn: &str, content: Vec<InputPart>) -> Event {
    Event::ItemCompleted {
        turn: turn.into(),
        item: Item {
            id: format!("{turn}:input"),
            parent: None,
            body: ItemBody::UserMessage { content },
        },
    }
}

#[tokio::test]
async fn a_thread_counts_the_images_its_agent_holds_and_a_compaction_keeps_the_newest_message() {
    let dir = tempfile::tempdir().unwrap();
    let (_, hub, thread, _) = serve(dir.path()).await;
    let shown = image(&hub, &picture()).await;
    let one = (picture().len() as u64).div_ceil(3) * 4;
    hub.append(
        thread,
        None,
        1,
        said("t1", vec![shown.clone(), shown.clone()]),
    )
    .await
    .unwrap();
    let held = hub.db().held_images(thread).await.unwrap();
    assert_eq!(
        (held.all.count, held.all.bytes, held.all.tokens),
        (2, 2 * one, 2 * 27)
    );

    hub.append(thread, None, 2, said("t2", vec![shown]))
        .await
        .unwrap();
    let held = hub.db().held_images(thread).await.unwrap();
    assert_eq!((held.all.count, held.newest.count), (3, 1));

    let compacted = Event::ItemCompleted {
        turn: "t2".into(),
        item: Item {
            id: "c".into(),
            parent: None,
            body: ItemBody::Compaction {
                trigger: None,
                pre_tokens: None,
                post_tokens: None,
                duration_ms: None,
                error: None,
            },
        },
    };
    hub.append(thread, None, 3, compacted).await.unwrap();
    let held = hub.db().held_images(thread).await.unwrap();
    assert_eq!(
        (held.all.count, held.all.bytes),
        (1, one),
        "a compaction at the start of a turn keeps that turn's own images"
    );
}

#[tokio::test]
async fn the_app_reads_an_image_by_its_hash_once_signed_in() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub, thread, _) = serve(dir.path()).await;
    let bytes = picture();
    let sha = sha256_hex(&bytes);
    hub.append(thread, None, 1, asked_with(image(&hub, &bytes).await))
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

    let mut changed = bytes.clone();
    changed[10_000] ^= 1;
    std::fs::write(
        dir.path().join("blobs").join(&sha[..2]).join(&sha),
        &changed,
    )
    .unwrap();
    let read = match http.get(&url).bearer_auth(&token).send().await {
        Ok(r) => r.bytes().await.ok(),
        Err(_) => None,
    };
    assert_eq!(
        read, None,
        "a blob that no longer matches its hash never reaches the app whole"
    );
}

#[tokio::test]
async fn a_picture_sent_compressed_arrives_whole() {
    use std::io::Read;
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub, thread, _) = serve(dir.path()).await;
    let bytes = picture();
    let sha = sha256_hex(&bytes);
    hub.append(thread, None, 1, asked_with(image(&hub, &bytes).await))
        .await
        .unwrap();
    let token = corra_hub::auth::create_device_session(hub.db(), "phone")
        .await
        .unwrap();
    let answer = reqwest::Client::new()
        .get(format!("http://{addr}/blob/{sha}?type=image/svg%2Bxml"))
        .bearer_auth(&token)
        .header("accept-encoding", "gzip")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.headers()["content-encoding"], "gzip");
    let packed = answer
        .bytes()
        .await
        .expect("the connection stays up to the end of the picture");
    let mut sent = vec![];
    flate2::read::GzDecoder::new(&packed[..])
        .read_to_end(&mut sent)
        .unwrap();
    assert!(sent == bytes);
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
        asked_with(image(&hub, &bytes).await),
        Event::TurnCompleted {
            turn: "t1".into(),
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            anchor: Some("m1".into()),
            resets_at: None,
            summary: None,
            session_lost: false,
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

const FULL_DISK: &str = "all::blobs::a_spool_cut_short_by_a_full_disk_is_refused";

#[test]
fn a_spool_cut_short_by_a_full_disk_is_refused() {
    if std::env::var_os("CORRA_TEST_FULL_DISK").is_some() {
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            let mut limit = std::mem::zeroed::<libc::rlimit>();
            libc::getrlimit(libc::RLIMIT_FSIZE, &mut limit);
            limit.rlim_cur = 2816 << 10;
            assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
        }
        let dir = tempfile::tempdir().unwrap();
        let store = corra_hub::blobs::Store::new(dir.path(), None);
        let data: Vec<u8> = (0..(3u32 << 20)).map(|i| (i * 7 % 251) as u8).collect();
        let chunks = [&data[..5 << 19], &data[5 << 19..]]
            .map(|c| Ok::<_, std::io::Error>(axum::body::Bytes::copy_from_slice(c)));
        let spooled = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(store.spool(futures_util::stream::iter(chunks), 8 << 20));
        assert!(spooled.is_err(), "a spool the disk cut short was kept");
        return;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", FULL_DISK, "--test-threads=1"])
        .env("CORRA_TEST_FULL_DISK", "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
