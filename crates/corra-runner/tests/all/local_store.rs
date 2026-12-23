use std::path::Path;

use corra_proto::*;
use corra_runner::copy::Copy;

use super::linked::{
    copy_conn, meta_value, own_state, queue_event, queue_events, queue_max_seq,
    queue_unacked_count, set_own_state, unsynced_images,
};

fn thread(id: ThreadId, project: ProjectId, machine: MachineId, title: &str) -> Thread {
    Thread {
        id,
        project,
        title: title.into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 1,
        updated_at: 1,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    }
}

fn old_id(n: u128) -> ThreadId {
    uuid::Uuid::from_u128(0x0199_0000_0000_7000_8000_0000_0000_0000 + n)
}

fn fixture(dir: &Path, name: &str, target: &str) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/old")
        .join(name);
    std::fs::create_dir_all(dir).unwrap();
    std::fs::copy(src, dir.join(target)).unwrap();
}

#[test]
fn turns_cut_off_by_a_runner_restart_are_closed_at_startup() {
    let dir = tempfile::tempdir().unwrap();
    let copy = Copy::open(&dir.path().join("copy.db")).unwrap();
    let cut = new_id();
    let done = new_id();
    let project: ProjectId = new_id();
    let machine: MachineId = new_id();
    copy.seed_thread(&thread(cut, project, machine, "cut"))
        .unwrap();
    set_own_state(dir.path(), cut, ThreadStatus::Waiting, None);
    copy.seed_thread(&thread(done, project, machine, "done"))
        .unwrap();
    let started = |turn: &str| Event::TurnStarted {
        turn: turn.into(),
        input: vec![],
        settings: AgentSettings::default(),
        cause: None,
    };
    queue_event(dir.path(), cut, 1, 1, &started("t1"));
    queue_event(
        dir.path(),
        cut,
        2,
        2,
        &Event::Request {
            id: "r1".into(),
            turn: "t1".into(),
            request: AgentRequest::Question { questions: vec![] },
        },
    );
    queue_event(dir.path(), done, 1, 1, &started("t9"));

    let settled = copy.settle_interrupted().unwrap();
    assert_eq!(settled, vec![cut]);

    assert_eq!(own_state(dir.path(), cut).unwrap().0, ThreadStatus::Idle);
    assert_eq!(queue_max_seq(dir.path(), cut), 5);
    let closing: Vec<Event> = queue_events(dir.path(), cut, 2)
        .into_iter()
        .map(|(_, _, e)| e)
        .collect();
    assert!(matches!(
        &closing[0],
        Event::RequestResolved { id, response: RequestResponse::CANCELLED } if id == "r1"
    ));
    assert!(matches!(&closing[1], Event::Notice { .. }));
    assert!(matches!(
        &closing[2],
        Event::TurnCompleted { turn, outcome: TurnOutcome::Interrupted, .. } if turn == "t1"
    ));
    assert!(queue_events(dir.path(), done, 1).is_empty());

    assert!(copy.settle_interrupted().unwrap().is_empty());
    assert_eq!(queue_max_seq(dir.path(), cut), 5);
}

#[test]
fn a_store_from_before_versions_keeps_its_threads_and_gets_canonical_tool_names() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    fixture(&data, "tool_names_local.db", "local.db");
    let copy = Copy::open(&data.join("copy.db")).unwrap();
    let id = uuid::Uuid::parse_str("01990000-0000-7000-8000-000000000401").unwrap();
    assert_eq!(copy.thread(id).unwrap().unwrap().title, "Old tools");
    let names: Vec<String> = queue_events(&data, id, 0)
        .into_iter()
        .map(|(_, _, e)| {
            if let Event::ItemCompleted {
                item:
                    Item {
                        body: ItemBody::ToolCall { name, subagent, .. },
                        ..
                    },
                ..
            } = e
            {
                subagent.map_or(name.clone(), |s| format!("{name}: {}", s.description))
            } else if let Event::Request {
                request: AgentRequest::ToolApproval { tool, .. },
                ..
            } = e
            {
                tool
            } else {
                panic!("{e:?}")
            }
        })
        .collect();
    assert_eq!(
        names,
        [
            "corra.threads_list",
            "corra.github_checks",
            "Bash",
            "browser.browser_click",
            "Agent: Count files"
        ]
    );
    assert!(!data.join("local.db").exists());
    assert!(data.join("local.db.old").exists());
}

#[tokio::test]
async fn a_local_thread_with_old_inline_images_keeps_them_on_the_shelf() {
    let home = tempfile::tempdir().unwrap();
    let mut env = crate::EnvGuard::lock().await;
    env.set("HOME", home.path());
    let data = home.path().join("data");
    fixture(&data, "inline_images_local.db", "local.db");
    let id = uuid::Uuid::parse_str("01990000-0000-7000-8000-000000000501").unwrap();
    Copy::open(&data.join("copy.db")).unwrap();
    let events: Vec<Event> = queue_events(&data, id, 0)
        .into_iter()
        .map(|(_, _, e)| e)
        .collect();
    let Event::TurnStarted { input, .. } = &events[0] else {
        panic!("{:?}", events[0]);
    };
    let picture = b"an old picture".to_vec();
    let InputPart::StoredImage(image) = &input[1] else {
        panic!("{:?}", input[1]);
    };
    assert_eq!(
        (image.media_type.as_str(), image.size),
        ("image/png", picture.len() as u64)
    );
    let shelf = corra_runner::images::Shelf::here();
    let kept = std::fs::read(shelf.path(&image.sha256).unwrap()).unwrap();
    assert_eq!(kept, picture);
    assert_eq!((image.width, image.thumb.as_ref()), (None, None));
    let InputPart::StoredImage(photo_ref) = &input[2] else {
        panic!("{:?}", input[2]);
    };
    let mut photo = Vec::new();
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        800,
        400,
        image::Rgb([200, 40, 40]),
    ))
    .write_to(
        &mut std::io::Cursor::new(&mut photo),
        image::ImageFormat::Png,
    )
    .unwrap();
    assert_eq!(
        (photo_ref.width, photo_ref.height, photo_ref.size),
        (Some(800), Some(400), photo.len() as u64)
    );
    assert_eq!(
        std::fs::read(shelf.path(&photo_ref.sha256).unwrap()).unwrap(),
        photo
    );
    let thumb = photo_ref.thumb.as_ref().unwrap();
    let small =
        image::load_from_memory(&std::fs::read(shelf.path(&thumb.sha256).unwrap()).unwrap())
            .unwrap();
    assert_eq!(
        (thumb.media_type.as_str(), small.width(), small.height()),
        ("image/jpeg", 384, 192)
    );
}

#[test]
fn the_shelf_keeps_old_images_that_unsent_events_still_name() {
    use corra_proto::images::{ImageRef, Thumb};
    use corra_runner::images::{KEPT_FOR, Shelf};
    let dir = tempfile::tempdir().unwrap();
    let shelf = Shelf::at(dir.path().join("blobs"));
    let copy = Copy::open(&dir.path().join("copy.db")).unwrap();
    let (unsent, unsent_thumb, sent, unnamed) = (
        shelf.put(b"unsent").unwrap(),
        shelf.put(b"unsent thumb").unwrap(),
        shelf.put(b"sent").unwrap(),
        shelf.put(b"unnamed").unwrap(),
    );
    let month_ago = std::time::SystemTime::now() - KEPT_FOR - std::time::Duration::from_secs(60);
    for sha in [&unsent, &unsent_thumb, &sent, &unnamed] {
        std::fs::File::options()
            .write(true)
            .open(shelf.path(sha).unwrap())
            .unwrap()
            .set_modified(month_ago)
            .unwrap();
    }
    let image = |sha: &str, thumb: Option<&str>| {
        InputPart::StoredImage(ImageRef {
            media_type: "image/png".into(),
            sha256: sha.into(),
            size: 6,
            name: None,
            width: None,
            height: None,
            path: None,
            thumb: thumb.map(|t| Thumb {
                media_type: "image/jpeg".into(),
                sha256: t.into(),
                size: 12,
            }),
        })
    };
    let said = |part: InputPart| Event::TurnStarted {
        turn: "t".into(),
        input: vec![part],
        settings: AgentSettings::default(),
        cause: None,
    };
    let (local, hubs) = (new_id(), new_id());
    queue_event(dir.path(), hubs, 1, 1, &said(image(&sent, None)));
    copy.mark_acked(hubs, 1).unwrap();
    queue_event(
        dir.path(),
        local,
        1,
        1,
        &said(image(&unsent, Some(&unsent_thumb))),
    );

    shelf.sweep(KEPT_FOR, &unsynced_images(dir.path()));

    let kept = |sha: &str| shelf.has(sha);
    assert_eq!(
        [
            kept(&unsent),
            kept(&unsent_thumb),
            kept(&sent),
            kept(&unnamed)
        ],
        [true, true, false, false]
    );
}

#[test]
fn migrating_a_laptop_local_store_twice_neither_duplicates_nor_loses_anything() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    fixture(&data, "paired_local.db", "local.db");
    let first = Copy::open(&data.join("copy.db")).unwrap();
    drop(first);
    assert!(!data.join("local.db").exists());
    assert!(data.join("local.db.old").exists());
    std::fs::copy(data.join("local.db.old"), data.join("local.db")).unwrap();
    let second = Copy::open(&data.join("copy.db")).unwrap();
    drop(second);
    assert!(!data.join("local.db").exists());
    assert!(data.join("local.db.old").exists());
    let copied = Copy::open(&data.join("copy.db")).unwrap();
    assert_eq!(copied.seeded().unwrap(), vec![old_id(0x102)]);
    let confirmed = copied
        .thread(old_id(0x101))
        .unwrap()
        .expect("the synced thread's local state came across");
    assert_eq!(confirmed.title, "Confirmed work");
    assert!(confirmed.pinned_at.is_some());
    assert_eq!(copied.outbox().unwrap().len(), 1);
    assert_eq!(queue_unacked_count(&data), 3);
    assert_eq!(
        own_state(&data, old_id(0x102)).unwrap().0,
        ThreadStatus::Running
    );
    assert_eq!(meta_value(&data, "machine_id"), Some(old_id(1).to_string()));
    let folders: Vec<String> = copy_conn(&data)
        .prepare("SELECT path FROM folders ORDER BY last_used DESC LIMIT 20")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(folders, vec!["/work/a".to_string(), "/work/b".to_string()]);
}

#[test]
fn moving_a_synced_threads_local_rename_and_pin_keeps_them_and_stays_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    fixture(&data, "renamed_synced_local.db", "local.db");
    let id: ThreadId = "01a289ae-408e-7775-8c81-54d81252e26d".parse().unwrap();
    let first = Copy::open(&data.join("copy.db")).unwrap();
    let thread = first
        .thread(id)
        .unwrap()
        .expect("the synced thread came across");
    assert_eq!(thread.title, "Renamed while away");
    assert!(thread.pinned_at.is_some());
    let outbox = first.outbox().unwrap();
    assert_eq!(outbox.len(), 1);
    assert!(matches!(
        &outbox[0].change,
        corra_proto::runner::CopyChange::Update {
            thread,
            title: Some(title),
            pinned: Some(true),
            ..
        } if *thread == id && title == "Renamed while away"
    ));
    assert!(first.seeded().unwrap().is_empty());
    drop(first);
    assert!(!data.join("local.db").exists());
    assert!(data.join("local.db.old").exists());

    std::fs::copy(data.join("local.db.old"), data.join("local.db")).unwrap();
    let second = Copy::open(&data.join("copy.db")).unwrap();
    let kept = second.thread(id).unwrap().unwrap();
    assert_eq!(kept.title, thread.title);
    assert_eq!(kept.pinned_at, thread.pinned_at);
    assert_eq!(second.outbox().unwrap(), outbox);
    assert!(second.seeded().unwrap().is_empty());
    assert!(!data.join("local.db").exists());
    assert!(data.join("local.db.old").exists());
}

#[test]
fn moving_a_synced_thread_into_a_copy_holding_it_sends_only_changed_fields() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let id: ThreadId = "01a289ae-408e-7775-8c81-54d81252e26d".parse().unwrap();
    let existing = Thread {
        id,
        project: new_id(),
        title: "Hub title".into(),
        agent: AgentKind::Claude,
        machine: Some(new_id()),
        session_id: None,
        cwd: "/work/offline".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 1,
        updated_at: 1,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    let copy = Copy::open(&data.join("copy.db")).unwrap();
    copy.seed_thread(&existing).unwrap();
    drop(copy);
    fixture(&data, "renamed_synced_local.db", "local.db");
    let copy = Copy::open(&data.join("copy.db")).unwrap();
    let outbox = copy.outbox().unwrap();
    assert_eq!(outbox.len(), 1);
    match &outbox[0].change {
        corra_proto::runner::CopyChange::Update {
            thread,
            title,
            pinned,
            settled,
            hidden,
            settings,
        } => {
            assert_eq!(*thread, id);
            assert_eq!(title.as_deref(), Some("Renamed while away"));
            assert_eq!(*pinned, Some(true));
            assert_eq!(*settled, None);
            assert_eq!(*hidden, None);
            assert_eq!(*settings, None);
        }
        other => panic!("expected a copy update, got {other:?}"),
    }
    let thread = copy.thread(id).unwrap().unwrap();
    assert_eq!(thread.title, "Renamed while away");
    assert!(thread.pinned_at.is_some());
}

#[test]
fn settle_interrupted_uses_the_latest_placed_runner_seq_past_many_events() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let copy = Copy::open(&data.join("copy.db")).unwrap();
    let cut = new_id();
    let project: ProjectId = new_id();
    let machine: MachineId = new_id();
    copy.seed_thread(&thread(cut, project, machine, "cut"))
        .unwrap();
    set_own_state(&data, cut, ThreadStatus::Running, None);
    let conn = copy_conn(&data);
    let tx = conn.unchecked_transaction().unwrap();
    tx.execute(
        "INSERT INTO events(thread, seq, ts, kind, data, runner_seq) VALUES (?1, 1, 1, 'turn_started', ?2, 5)",
        rusqlite::params![
            cut.to_string(),
            serde_json::to_string(&Event::TurnStarted {
                turn: "t1".into(),
                input: vec![],
                settings: AgentSettings::default(),
                cause: None,
            })
            .unwrap()
        ],
    )
    .unwrap();
    let notice = serde_json::to_string(&Event::Notice {
        level: NoticeLevel::Info,
        text: "filled".into(),
    })
    .unwrap();
    for seq in 2..=201 {
        tx.execute(
            "INSERT INTO events(thread, seq, ts, kind, data, runner_seq) VALUES (?1, ?2, ?2, 'notice', ?3, NULL)",
            rusqlite::params![cut.to_string(), seq, notice],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    drop(conn);
    assert_eq!(copy.settle_interrupted().unwrap(), vec![cut]);
    let closing: Vec<(i64, Event)> = queue_events(&data, cut, 0)
        .into_iter()
        .map(|(seq, _, event)| (seq, event))
        .collect();
    assert_eq!(
        closing.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
        [6, 7]
    );
    assert!(matches!(&closing[0].1, Event::Notice { .. }));
    assert!(matches!(
        &closing[1].1,
        Event::TurnCompleted {
            turn,
            outcome: TurnOutcome::Interrupted,
            ..
        } if turn == "t1"
    ));
    assert_eq!(own_state(&data, cut).unwrap().0, ThreadStatus::Idle);
}

#[test]
fn an_old_local_store_cannot_smuggle_an_unsafe_session_id() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let id = old_id(0x301);
    let raw = serde_json::to_string(&Event::Session {
        session_id: "../../../../etc/passwd".into(),
        model: None,
        cwd: "~".into(),
        tools: vec![],
        slash_commands: vec![],
        permission_mode: None,
        models: vec![],
        efforts: vec![],
        modes: vec![],
        harness: None,
        version: None,
    })
    .unwrap();
    let notice = serde_json::to_string(&Event::Notice {
        level: NoticeLevel::Info,
        text: "kept".into(),
    })
    .unwrap();
    {
        let c = rusqlite::Connection::open(data.join("local.db")).unwrap();
        c.execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE threads (
                 id TEXT PRIMARY KEY, title TEXT NOT NULL, agent TEXT NOT NULL,
                 cwd TEXT NOT NULL, settings TEXT NOT NULL, session_id TEXT,
                 status TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
                 last_seq INTEGER NOT NULL DEFAULT 0, synced_thread INTEGER NOT NULL DEFAULT 0,
                 pinned_at INTEGER, settled_at INTEGER, hidden_at INTEGER
             );
             CREATE TABLE events (
                 thread_id TEXT NOT NULL, seq INTEGER NOT NULL, ts INTEGER NOT NULL,
                 event TEXT NOT NULL, synced INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY (thread_id, seq)
             );
             CREATE INDEX idx_events_unsynced ON events(synced, thread_id, seq);
             CREATE TABLE folders (path TEXT PRIMARY KEY, last_used INTEGER NOT NULL);",
        )
        .unwrap();
        c.execute(
            "INSERT INTO threads(id,title,agent,cwd,settings,session_id,status,created_at,updated_at)
             VALUES (?1,'Crafted','claude','~','{}','../../../../etc/passwd','idle',1,1)",
            [id.to_string()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO events(thread_id,seq,ts,event) VALUES (?1,1,1,?2)",
            rusqlite::params![id.to_string(), raw],
        )
        .unwrap();
        c.execute(
            "INSERT INTO events(thread_id,seq,ts,event) VALUES (?1,2,2,?2)",
            rusqlite::params![id.to_string(), notice],
        )
        .unwrap();
    }
    let copy = Copy::open(&data.join("copy.db")).unwrap();
    let t = copy.thread(id).unwrap().unwrap();
    assert_eq!(t.session_id, None);
    assert_eq!(own_state(&data, id).unwrap(), (ThreadStatus::Idle, None));
    let events: Vec<Event> = queue_events(&data, id, 0)
        .into_iter()
        .map(|(_, _, e)| e)
        .collect();
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(matches!(&events[0], Event::Notice { .. }));
}

#[tokio::test]
async fn harness_session_files_refuse_a_traversal_id() {
    let home = tempfile::tempdir().unwrap();
    let mut env = crate::EnvGuard::lock().await;
    env.set("HOME", home.path());
    env.set("CLAUDE_CONFIG_DIR", home.path().join(".claude"));
    let cwd = home.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let h = corra_runner::agents::harness(AgentKind::Claude);
    let base = h.session_base(&cwd);
    let leak = base.join("../../leak");
    std::fs::create_dir_all(&leak).unwrap();
    std::fs::write(leak.join("secret.jsonl"), b"secret").unwrap();
    assert!(
        h.session_files(&cwd, "../../leak").is_empty(),
        "a forged session id walked outside the session folder"
    );
}

#[test]
fn the_local_stores_and_old_backup_are_private() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        fixture(&data, "paired_local.db", "local.db");
        let _copy = Copy::open(&data.join("copy.db")).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&data), 0o700);
        assert_eq!(mode(&data.join("copy.db")), 0o600);
        for name in ["copy.db-wal", "copy.db-shm", "local.db.old"] {
            let path = data.join(name);
            assert!(path.exists(), "{name} is missing");
            assert_eq!(mode(&path), 0o600, "{name}");
        }
    }
}
