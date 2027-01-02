use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, hash_token, new_token};
use corra_proto::*;
use corra_runner::sync::{Syncer, walk};
use futures_util::future::BoxFuture;

struct Rig {
    url: String,
    data: tempfile::TempDir,
    hub: HubRef,
    thread: ThreadId,
    first: String,
    second: String,
}

async fn machine(hub: &HubRef, name: &str, project: ProjectId) -> (MachineId, String) {
    let token = new_token("cm");
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: name.into(),
            provider: EXISTING_PROVIDER.into(),
            project: Some(project),
            size: EXISTING_PROVIDER.into(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap();
    (m.id, token)
}

type Before = std::sync::Arc<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>;

async fn rig() -> Rig {
    rig_that_waits(std::sync::Arc::new(|_| Box::pin(async {}))).await
}

async fn rig_that_waits(before_a_chunk: Before) -> Rig {
    let data = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: data.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let app = corra_hub::finish(built.router).layer(axum::middleware::from_fn(
        move |request: axum::extract::Request, next: axum::middleware::Next| {
            let path = request.uri().path();
            let chunk = path
                .starts_with("/runner/chunk/")
                .then(|| path.rsplit('/').next().unwrap().to_string())
                .filter(|_| request.method() == axum::http::Method::GET);
            let before = before_a_chunk.clone();
            async move {
                if let Some(chunk) = chunk {
                    before(chunk).await;
                }
                next.run(request).await
            }
        },
    ));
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
        .create_project(NewProject {
            name: "p".into(),
            provider: Some(EXISTING_PROVIDER.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let (first_id, first) = machine(&hub, "first", p.id).await;
    let (_, second) = machine(&hub, "second", p.id).await;
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(first_id),
        session_id: None,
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
    Rig {
        url: format!("http://{addr}"),
        data,
        hub,
        thread: t.id,
        first,
        second,
    }
}

fn noise(n: usize, seed: u32) -> Vec<u8> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect()
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    walk(dir, &mut out);
    out
}

fn blobs_stored(data: &Path) -> usize {
    files_in(&data.join("blobs"))
        .iter()
        .filter(|p| !p.file_name().unwrap().to_string_lossy().starts_with('.'))
        .count()
}

fn same_files(a: &Path, b: &Path) {
    let mut names: Vec<_> = files_in(a)
        .iter()
        .map(|p| p.strip_prefix(a).unwrap().to_path_buf())
        .filter(|p| !p.to_string_lossy().ends_with("-shm"))
        .collect();
    names.sort();
    for n in &names {
        assert_eq!(
            std::fs::read(a.join(n)).unwrap(),
            std::fs::read(b.join(n)).unwrap(),
            "{} differs",
            n.display()
        );
    }
}

#[tokio::test]
async fn a_second_machine_gets_back_every_byte_and_changes_send_only_their_chunks() {
    let r = rig().await;
    let here = tempfile::tempdir().unwrap();
    let base = here.path();
    std::fs::create_dir_all(base.join("brain/a")).unwrap();
    std::fs::write(base.join("s.jsonl"), noise(200_000, 1)).unwrap();
    std::fs::write(base.join("conv.db"), noise(300_000, 2)).unwrap();
    std::fs::write(base.join("conv.db-wal"), noise(10_000, 3)).unwrap();
    std::fs::write(base.join("brain/a/notes.md"), b"plan").unwrap();
    std::fs::write(base.join("empty.txt"), b"").unwrap();

    let first = Syncer::new(
        &r.url,
        &r.first,
        corra_host::Transfers::for_host(corra_host::Host::read()),
    );
    first
        .upload(AgentKind::Claude, r.thread, base, files_in(base))
        .await
        .unwrap();
    let stored = blobs_stored(r.data.path());
    assert_eq!(stored, 4 + 5 + 1 + 1, "every chunk of every file, once");

    let mut log = std::fs::OpenOptions::new()
        .append(true)
        .open(base.join("s.jsonl"))
        .unwrap();
    std::io::Write::write_all(&mut log, b"{\"more\":1}\n").unwrap();
    let mut db = std::fs::read(base.join("conv.db")).unwrap();
    db[150_000] ^= 0xff;
    std::fs::write(base.join("conv.db"), &db).unwrap();
    std::fs::remove_file(base.join("conv.db-wal")).unwrap();
    first
        .upload(AgentKind::Claude, r.thread, base, files_in(base))
        .await
        .unwrap();
    assert_eq!(
        blobs_stored(r.data.path()),
        stored + 2,
        "only the jsonl's last chunk and the db's changed chunk"
    );

    let there = tempfile::tempdir().unwrap();
    std::fs::write(there.path().join("conv.db-wal"), b"stale").unwrap();
    let second = Syncer::new(
        &r.url,
        &r.second,
        corra_host::Transfers::for_host(corra_host::Host::read()),
    );
    second
        .restore(AgentKind::Claude, r.thread, there.path())
        .await
        .unwrap();
    same_files(base, there.path());
    assert!(!there.path().join("conv.db-wal").exists());

    let files = r.hub.session_files(r.thread, None).await.unwrap();
    let wal = files.iter().find(|f| f.path == "conv.db-wal").unwrap();
    assert_eq!((wal.size, wal.chunks.len()), (0, 0));
}

#[tokio::test]
async fn a_conversation_the_hub_packed_comes_back_whole_and_goes_on() {
    const DAY: i64 = 24 * 3600 * 1000;
    let r = rig().await;
    let here = tempfile::tempdir().unwrap();
    let base = here.path();
    std::fs::write(base.join("s.jsonl"), noise(9 << 20, 1)).unwrap();
    std::fs::write(base.join("conv.db"), noise(300_000, 2)).unwrap();
    std::fs::write(base.join("notes.md"), b"plan").unwrap();
    let save = || async {
        let fresh = syncer(&r, &r.first);
        let files = files_in(base);
        fresh.upload(AgentKind::Claude, r.thread, base, files).await
    };
    let comes_back = || async {
        let there = tempfile::tempdir().unwrap();
        let second = syncer(&r, &r.second);
        let restored = second.restore(AgentKind::Claude, r.thread, there.path());
        assert_eq!(restored.await.unwrap(), 3);
        same_files(base, there.path());
    };
    let packed = |later: i64| r.hub.pack_session_files(now_ms() + later);
    let left = || async {
        r.hub.sweep_blobs(now_ms()).await.unwrap();
        r.hub.sweep_blobs(now_ms() + 3 * DAY).await.unwrap();
        blobs_stored(r.data.path())
    };
    save().await.unwrap();
    assert_eq!(packed(0).await.unwrap(), 1, "the log's first 8 MiB");
    comes_back().await;
    assert_eq!(packed(2 * DAY).await.unwrap(), 2, "what was left of both");
    assert_eq!(packed(2 * DAY).await.unwrap(), 0);
    assert_eq!(left().await, 4);
    comes_back().await;

    let mut log = std::fs::OpenOptions::new()
        .append(true)
        .open(base.join("s.jsonl"))
        .unwrap();
    std::io::Write::write_all(&mut log, &noise(200_000, 3)).unwrap();
    let mut db = std::fs::read(base.join("conv.db")).unwrap();
    db[150_000] ^= 0xff;
    std::fs::write(base.join("conv.db"), &db).unwrap();
    save().await.unwrap();
    assert_eq!(
        blobs_stored(r.data.path()),
        4 + 4 + 1,
        "the log's new end and the database's changed chunk"
    );
    comes_back().await;
    assert_eq!(packed(2 * DAY).await.unwrap(), 2);
    assert_eq!(left().await, 4);
    comes_back().await;
}

fn syncer(r: &Rig, token: &str) -> corra_runner::sync::SyncRef {
    Syncer::new(
        &r.url,
        token,
        corra_host::Transfers::for_host(corra_host::Host::read()),
    )
}

fn a_conversation_of_small_files(base: &Path, n: u32) {
    for i in 0..n {
        let step = base.join(format!("brain/a/steps/{i}"));
        std::fs::create_dir_all(&step).unwrap();
        std::fs::write(step.join("output.txt"), noise(300 + i as usize, i + 100)).unwrap();
    }
    std::fs::write(base.join("conv.db"), noise(5000, 7)).unwrap();
    std::fs::write(base.join("conv.db-wal"), noise(900, 8)).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_of_many_small_files_comes_back_several_files_at_a_time() {
    let pair = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let r = rig_that_waits(std::sync::Arc::new(move |_| {
        let pair = pair.clone();
        Box::pin(async move {
            pair.wait().await;
        })
    }))
    .await;
    let here = tempfile::tempdir().unwrap();
    a_conversation_of_small_files(here.path(), 40);
    std::fs::remove_file(here.path().join("conv.db")).unwrap();
    std::fs::remove_file(here.path().join("conv.db-wal")).unwrap();
    syncer(&r, &r.first)
        .upload(
            AgentKind::Claude,
            r.thread,
            here.path(),
            files_in(here.path()),
        )
        .await
        .unwrap();
    let there = tempfile::tempdir().unwrap();
    let told = std::sync::Mutex::new(vec![]);
    let second = syncer(&r, &r.second);
    let restored = tokio::time::timeout(
        Duration::from_secs(5),
        second.restore_replacing(AgentKind::Claude, r.thread, there.path(), &[], &|percent| {
            told.lock().unwrap().push(percent)
        }),
    )
    .await
    .expect("the files came one at a time")
    .unwrap();
    assert_eq!(restored, 40);
    same_files(here.path(), there.path());
    assert_eq!(told.into_inner().unwrap().into_iter().max(), Some(100));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restore_stopped_partway_goes_on_from_the_files_already_there() {
    let database = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let asked = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let waits = std::sync::Arc::new(tokio::sync::Notify::new());
    let pass = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let r = rig_that_waits({
        let (database, asked) = (database.clone(), asked.clone());
        let (waits, pass) = (waits.clone(), pass.clone());
        std::sync::Arc::new(move |chunk| {
            let held = *database.lock().unwrap() == chunk;
            asked.lock().unwrap().push(chunk);
            let (waits, pass) = (waits.clone(), pass.clone());
            Box::pin(async move {
                if held {
                    waits.notify_one();
                    pass.acquire().await.unwrap().forget();
                }
            })
        })
    })
    .await;
    let here = tempfile::tempdir().unwrap();
    a_conversation_of_small_files(here.path(), 30);
    syncer(&r, &r.first)
        .upload(
            AgentKind::Claude,
            r.thread,
            here.path(),
            files_in(here.path()),
        )
        .await
        .unwrap();
    let files = r.hub.session_files(r.thread, None).await.unwrap();
    let db = files.iter().find(|f| f.path == "conv.db").unwrap();
    database.lock().unwrap().clone_from(&db.chunks[0]);

    let there = tempfile::tempdir().unwrap();
    let second = syncer(&r, &r.second);
    tokio::select! {
        done = second.restore(AgentKind::Claude, r.thread, there.path()) => {
            panic!("it finished without its database: {done:?}")
        }
        () = waits.notified() => {}
    }
    let left = files_in(there.path());
    assert_eq!(left.len(), 31, "every file but the database: {left:?}");
    assert!(!there.path().join("conv.db").exists());

    asked.lock().unwrap().clear();
    pass.add_permits(2);
    second
        .restore(AgentKind::Claude, r.thread, there.path())
        .await
        .unwrap();
    same_files(here.path(), there.path());
    assert_eq!(files_in(there.path()).len(), 32);
    assert_eq!(
        asked.lock().unwrap().len(),
        2,
        "only the database and its -wal"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_file_that_cant_be_read_isnt_called_saved() {
    let r = rig().await;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    std::fs::write(base.join("s.jsonl"), b"{}\n").unwrap();
    let unreadable = base.join("notes.md");
    std::fs::create_dir(&unreadable).unwrap();
    let syncer = Syncer::new(
        &r.url,
        &r.first,
        corra_host::Transfers::for_host(corra_host::Host::read()),
    );
    let save = async |file: &std::path::Path| {
        let files = vec![base.join("s.jsonl"), file.to_path_buf()];
        syncer
            .upload(AgentKind::Claude, r.thread, base, files)
            .await
    };
    save(&unreadable).await.unwrap_err();
    save(&base.join("deleted.md")).await.unwrap();
}

#[tokio::test]
async fn an_image_reaches_the_hub_from_its_threads_machine_and_its_event_keeps_it() {
    let rig = rig().await;
    let shelf_dir = tempfile::tempdir().unwrap();
    let shelf = corra_runner::images::Shelf::at(shelf_dir.path().to_path_buf());
    let bytes = noise(300_000, 5);
    let sha = shelf.put(&bytes).unwrap();
    let never = "b".repeat(64);
    let stranger = corra_runner::images::upload::Sender::new(
        &rig.url,
        &rig.second,
        shelf.clone(),
        corra_host::Transfers::for_host(corra_host::Host::read()),
    );
    let refused = stranger.send(rig.thread, vec![sha.clone()]).await.unwrap();
    assert_eq!(
        (refused.here, refused.refused),
        (vec![], vec![sha.clone()]),
        "another machine sent a thread's images"
    );
    assert!(rig.hub.blob(&sha).await.is_err());
    let owner = corra_runner::images::upload::Sender::new(
        &rig.url,
        &rig.first,
        shelf,
        corra_host::Transfers::for_host(corra_host::Host::read()),
    );
    let sent = owner
        .send(rig.thread, vec![sha.clone(), never.clone()])
        .await
        .unwrap();
    assert_eq!((sent.here, sent.lost), (vec![sha.clone()], vec![never]));
    assert_eq!(rig.hub.blob(&sha).await.unwrap(), bytes);
    let shown = InputPart::StoredImage(corra_proto::images::ImageRef {
        media_type: "image/jpeg".into(),
        sha256: sha,
        size: bytes.len() as u64,
        name: Some("photo.heic".into()),
        width: Some(2187),
        height: Some(1640),
        path: Some("~/photos/photo.heic".into()),
        thumb: None,
    });
    let said = Event::ItemCompleted {
        turn: "t1".into(),
        item: Item {
            id: "t1:input".into(),
            parent: None,
            body: ItemBody::UserMessage {
                content: vec![shown.clone()],
            },
        },
    };
    rig.hub
        .append(rig.thread, Some(1), 1, said.clone())
        .await
        .unwrap();
    let kept = rig.hub.db().events_after(rig.thread, 0, 10).await.unwrap();
    assert_eq!(kept[0].event, said);
}

#[tokio::test]
async fn images_the_hub_wont_keep_are_given_up_on_and_their_event_shows_a_notice() {
    let rig = rig().await;
    let shelf_dir = tempfile::tempdir().unwrap();
    let shelf = corra_runner::images::Shelf::at(shelf_dir.path().to_path_buf());
    let huge = shelf
        .put(&noise((corra_hub::hub::IMAGE_BLOB_BYTES + 1) as usize, 8))
        .unwrap();
    let broken = shelf.put(&noise(1000, 9)).unwrap();
    std::fs::write(shelf.path(&broken).unwrap(), b"not what it was").unwrap();
    let fine = noise(1000, 10);
    let fine_sha = shelf.put(&fine).unwrap();
    let owner = corra_runner::images::upload::Sender::new(
        &rig.url,
        &rig.first,
        shelf,
        corra_host::Transfers::for_host(corra_host::Host::read()),
    );
    let mut sent = owner
        .send(
            rig.thread,
            vec![huge.clone(), broken.clone(), fine_sha.clone()],
        )
        .await
        .expect("a refusal is final, not an error to retry");
    sent.refused.sort();
    let mut gave_up = vec![huge.clone(), broken.clone()];
    gave_up.sort();
    assert_eq!((sent.here, sent.refused), (vec![fine_sha.clone()], gave_up));
    assert_eq!(rig.hub.blob(&fine_sha).await.unwrap(), fine);

    let image = |sha: &str| {
        InputPart::StoredImage(corra_proto::images::ImageRef {
            media_type: "image/png".into(),
            sha256: sha.into(),
            size: 1000,
            name: Some("shot.png".into()),
            width: None,
            height: None,
            path: None,
            thumb: None,
        })
    };
    let said = Event::ItemCompleted {
        turn: "t1".into(),
        item: Item {
            id: "t1:input".into(),
            parent: None,
            body: ItemBody::UserMessage {
                content: vec![image(&huge), image(&fine_sha)],
            },
        },
    };
    rig.hub.append(rig.thread, Some(1), 1, said).await.unwrap();
    let kept = rig.hub.db().events_after(rig.thread, 0, 10).await.unwrap();
    let Event::ItemCompleted { item, .. } = &kept[0].event else {
        panic!("{:?}", kept[0].event);
    };
    let ItemBody::UserMessage { content } = &item.body else {
        panic!("{:?}", item.body);
    };
    let [InputPart::Text { .. }, shown] = &content[..] else {
        panic!("{content:?}");
    };
    assert_eq!(shown, &image(&fine_sha));
}

#[tokio::test]
async fn a_starting_runner_exports_only_a_few_sessions_at_once() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let log = home.path().join("exports.log");
    let opencode = home.path().join("opencode");
    std::fs::write(
        &opencode,
        format!(
            "#!/bin/sh\ncase \"$*\" in *export*) ;; *) exit ;; esac\necho start >> {log:?}\nsleep 0.1\necho end >> {log:?}\nprintf '{{\"info\":{{\"id\":\"%s\"}},\"messages\":[]}}' \"$4\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        &opencode,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    env.set("CORRA_OPENCODE_BIN", &opencode);

    let r = rig().await;
    let cores = corra_host::Host::read().cores;
    let mut threads = vec![];
    for i in 0..cores * 3 {
        let mut t = r.hub.db().thread(r.thread).await.unwrap().unwrap();
        t.id = new_id();
        t.agent = AgentKind::Opencode;
        t.session_id = Some(format!("ses_{i}"));
        r.hub.db().insert_thread(&t).await.unwrap();
        threads.push(t.id);
    }
    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: r.url.clone(),
        token: r.first.clone(),
        sync: true,
        update: false,
        local_socket: None,
        data_dir: Some(home.path().join("data")),
        first_retry: crate::RETRY,
        managed: false,
    }));
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    tokio::time::timeout(Duration::from_secs(8), async {
        for t in &threads {
            while r.hub.session_files(*t, None).await.unwrap().is_empty() {
                tick.tick().await;
            }
        }
    })
    .await
    .expect("every session was saved");
    runner.abort();

    let (mut running, mut most) = (0usize, 0usize);
    for line in std::fs::read_to_string(&log).unwrap().lines() {
        if line == "start" {
            running += 1;
            most = most.max(running);
        } else {
            running -= 1;
        }
    }
    assert!(most <= cores, "{most} exports ran at once on {cores} cores");
}
