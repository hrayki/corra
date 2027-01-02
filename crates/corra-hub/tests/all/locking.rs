use std::time::Duration;

use corra_hub::hub::{HubRef, NewProject};
use corra_proto::*;
use serde_json::json;

async fn hub(dir: &std::path::Path) -> HubRef {
    corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub
}

async fn thread(hub: &HubRef) -> Thread {
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: None,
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
        rules: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    t
}

fn hold_write_lock(dir: &std::path::Path, for_ms: u64) -> std::thread::JoinHandle<()> {
    let other = corra_core::packed::open(dir.join("corra.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    std::thread::spawn(move || {
        #[expect(
            clippy::disallowed_methods,
            reason = "a plain thread stands in for the backup process holding SQLite's write lock"
        )]
        std::thread::sleep(Duration::from_millis(for_ms));
        other.execute_batch("ROLLBACK").unwrap();
    })
}

#[tokio::test]
async fn writes_wait_while_the_backup_process_holds_the_write_lock() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let t = thread(&hub).await;
    let event: Event =
        serde_json::from_value(json!({ "kind": "notice", "level": "info", "text": "hi" })).unwrap();

    let held = hold_write_lock(dir.path(), 300);
    assert!(
        hub.db()
            .append_event(t.id, Some(1), 1, &event)
            .await
            .unwrap()
            .is_some()
    );
    held.join().unwrap();

    let held = hold_write_lock(dir.path(), 300);
    super::session_files::save_file(&hub, t.id, "log", b"c").await;
    held.join().unwrap();

    assert_eq!(hub.db().thread(t.id).await.unwrap().unwrap().last_seq, 1);
    assert_eq!(
        super::session_files::read_file(&hub, t.id, "log")
            .await
            .as_deref(),
        Some(&b"c"[..])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_runners_with_one_token_never_both_connect() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let m = hub
        .db()
        .insert_machine(corra_hub::db::NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap();
    let hello = || corra_proto::runner::RunnerMsg::Hello {
        protocol: PROTOCOL_VERSION,
        info: MachineInfo {
            runner_api: Some(corra_proto::RUNNER_API),
            ..Default::default()
        },
        threads: vec![],
        waiting: vec![],
        unsaved: vec![],
        fresh: false,
        copy: false,
        terms: vec![],
    };
    let tries: Vec<_> = (0..8)
        .map(|i| {
            let hub = hub.clone();
            let hello = hello();
            tokio::spawn(async move {
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                let ok = hub.runner_hello(m.id, 100 + i, &tx, hello).await.is_ok();
                (ok, tx, rx)
            })
        })
        .collect();
    let mut connected = 0;
    let mut keep = vec![];
    for t in tries {
        let (ok, tx, rx) = t.await.unwrap();
        connected += usize::from(ok);
        keep.push((tx, rx));
    }
    assert_eq!(connected, 1);
    assert!(hub.runner_connected(m.id));
}

#[tokio::test]
async fn a_machine_moves_only_along_its_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let db = corra_hub::db::Db::open(
        &dir.path().join("corra.db"),
        corra_hub::db::Checkpoints::Sqlite,
        || {},
    )
    .unwrap();
    let m = db
        .insert_machine(corra_hub::db::NewMachine {
            name: "cloud".into(),
            provider: "modal".into(),
            project: None,
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: None,
            status: MachineStatus::Creating,
            kind: None,
        })
        .await
        .unwrap();
    let status = async || db.machine(m.id).await.unwrap().unwrap().status;
    assert!(!db.move_machine(m.id, MachineStatus::Offline).await.unwrap());
    assert!(
        db.move_machine(m.id, MachineStatus::Connected)
            .await
            .unwrap()
    );
    assert!(db.move_machine(m.id, MachineStatus::Offline).await.unwrap());
    assert!(db.move_machine(m.id, MachineStatus::Asleep).await.unwrap());
    assert!(!db.move_machine(m.id, MachineStatus::Failed).await.unwrap());
    assert!(
        db.move_machine(m.id, MachineStatus::Destroying)
            .await
            .unwrap()
    );
    assert!(
        db.move_machine(m.id, MachineStatus::Destroyed)
            .await
            .unwrap()
    );
    for late in [
        MachineStatus::Asleep,
        MachineStatus::Offline,
        MachineStatus::Connected,
        MachineStatus::Creating,
        MachineStatus::Destroying,
    ] {
        assert!(!db.move_machine(m.id, late).await.unwrap(), "{late:?}");
        assert_eq!(status().await, MachineStatus::Destroyed);
    }
}

#[tokio::test]
async fn following_never_closes_a_loop() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let a = thread(&hub).await;
    let mut b = a.clone();
    b.id = new_id();
    hub.db().insert_thread(&b).await.unwrap();
    let mut c = a.clone();
    c.id = new_id();
    hub.db().insert_thread(&c).await.unwrap();
    assert!(hub.db().follow(b.id, a.id).await.unwrap());
    assert!(!hub.db().follow(a.id, b.id).await.unwrap());
    assert!(hub.db().follow(c.id, b.id).await.unwrap());
    assert!(!hub.db().follow(a.id, c.id).await.unwrap());
    assert_eq!(hub.follower(a.id).await, None);
    assert_eq!(hub.follower(c.id).await, Some(b.id));
}
