use std::path::{Path, PathBuf};

use corra_proto::app::AppCall;
use corra_proto::app::HubToApp;
use corra_proto::*;
use corra_runner::copy::Copy;

use super::linked::{
    LocalApp, abort_runner, open_copy, queue_events, reaches_hub, rig, spawn_runner,
    subscribe_copy, thread_row, wait_until, write_fake_claude,
};

fn old_id(n: u128) -> ThreadId {
    uuid::Uuid::from_u128(0x0199_0000_0000_7000_8000_0000_0000_0000 + n)
}

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/old")
        .join(name)
}

async fn prepare_paired_upgrade(rig: &super::linked::Rig, data: &Path) {
    let confirmed_id = old_id(0x101);
    let mut confirmed = thread_row(rig.project, Some(rig.laptop), "Confirmed work");
    confirmed.id = confirmed_id;
    rig.hub.db().insert_thread(&confirmed).await.unwrap();
    rig.hub
        .append(
            confirmed_id,
            Some(1),
            1_700_000_000_001,
            Event::Notice {
                level: NoticeLevel::Info,
                text: "confirmed one".into(),
            },
        )
        .await
        .unwrap();
    rig.gate.set(false);
    std::fs::create_dir_all(data).unwrap();
    std::fs::copy(fixture_path("paired_local.db"), data.join("local.db")).unwrap();
}

async fn open_migrated_paired_app(
    rig: &super::linked::Rig,
    home: &Path,
    data: &Path,
    running_id: ThreadId,
) -> (LocalApp, tokio::task::JoinHandle<anyhow::Result<()>>) {
    let sock = home.join("local.sock");
    let runner = spawn_runner(rig, data.to_path_buf(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let first = app.next().await;
    let HubToApp::Snapshot {
        threads,
        local: Some(local),
        ..
    } = first
    else {
        panic!("expected the migrated copy snapshot");
    };
    assert!(!local.hub_connected);
    assert_eq!(local.machine_id, Some(old_id(1)));
    assert_eq!(
        local.recent_folders,
        vec!["/work/a".to_string(), "/work/b".to_string()]
    );
    assert!(!data.join("local.db").exists());
    assert!(data.join("local.db.old").exists());
    let shown = threads
        .iter()
        .find(|t| t.id == running_id)
        .expect("the unconfirmed thread is visible");
    assert_eq!(shown.title, "Running work");
    assert_eq!(shown.status, ThreadStatus::Idle);
    (app, runner)
}

async fn assert_migrated_events(app: &mut LocalApp, running_id: ThreadId) {
    let events = subscribe_copy(app, running_id).await;
    assert_eq!(
        events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5]
    );
    assert!(matches!(
        &events[0].event,
        Event::TurnStarted { input, .. }
            if matches!(&input[0], InputPart::Text { text } if text == "offline question")
    ));
    assert!(matches!(
        &events[1].event,
        Event::Request { id, turn, .. } if id == "req-1" && turn == "turn-1"
    ));
    assert!(matches!(
        &events[2].event,
        Event::RequestResolved { id, response: RequestResponse::CANCELLED } if id == "req-1"
    ));
    assert!(matches!(
        &events[3].event,
        Event::Notice { level: NoticeLevel::Warning, text } if text.contains("cut off mid-turn")
    ));
    assert!(matches!(
        &events[4].event,
        Event::TurnCompleted { turn, outcome: TurnOutcome::Interrupted, .. } if turn == "turn-1"
    ));
}

async fn wait_paired_copy_caught_up(
    copy: &Copy,
    data_dir: &Path,
    running_id: ThreadId,
    confirmed_id: ThreadId,
) {
    wait_until("laptop caught up", || {
        let running = copy.events(running_id).ok()?;
        let confirmed = copy.events(confirmed_id).ok()?;
        let running_seqs: Vec<i64> = running.iter().map(|e| e.seq).collect();
        let confirmed_seqs: Vec<i64> = confirmed.iter().map(|e| e.seq).collect();
        (copy.seeded().ok()?.is_empty()
            && running_seqs == [1, 2, 3, 4, 5]
            && confirmed_seqs == [1, 2]
            && queue_events(data_dir, running_id, 0).is_empty()
            && queue_events(data_dir, confirmed_id, 0).is_empty())
        .then_some(())
    })
    .await;
}

async fn assert_paired_hub(rig: &super::linked::Rig, running_id: ThreadId, confirmed_id: ThreadId) {
    let hub_running = rig
        .hub
        .db()
        .thread(running_id)
        .await
        .unwrap()
        .expect("the hub got the unconfirmed thread");
    assert_eq!(hub_running.title, "Running work");
    assert_eq!(hub_running.machine, Some(rig.laptop));
    let hub_confirmed = rig.hub.db().thread(confirmed_id).await.unwrap().unwrap();
    assert_eq!(hub_confirmed.title, "Confirmed work");
    let hub_running_events = rig.hub.db().events_after(running_id, 0, 20).await.unwrap();
    assert_eq!(
        hub_running_events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5]
    );
    assert!(matches!(
        &hub_running_events[3].event,
        Event::Notice { level: NoticeLevel::Warning, text } if text.contains("cut off mid-turn")
    ));
    let hub_confirmed_events = rig
        .hub
        .db()
        .events_after(confirmed_id, 0, 20)
        .await
        .unwrap();
    assert_eq!(
        hub_confirmed_events
            .iter()
            .map(|e| e.seq)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(
        hub_confirmed_events[1].event,
        Event::Notice {
            level: NoticeLevel::Info,
            text: "unsent on confirmed".into()
        }
    );
}

#[tokio::test]
async fn a_paired_laptop_upgrade_brings_its_local_data_into_the_copy_and_reaches_the_hub() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let running_id = old_id(0x102);
    let confirmed_id = old_id(0x101);
    let data = tempfile::tempdir().unwrap();
    prepare_paired_upgrade(&rig, data.path()).await;
    let (mut app, runner) =
        open_migrated_paired_app(&rig, home.path(), data.path(), running_id).await;
    assert_migrated_events(&mut app, running_id).await;
    rig.gate.set(true);
    let copy = open_copy(data.path());
    wait_paired_copy_caught_up(&copy, data.path(), running_id, confirmed_id).await;
    assert_paired_hub(&rig, running_id, confirmed_id).await;
    let shown_after = subscribe_copy(&mut app, running_id).await;
    assert_eq!(
        shown_after.iter().map(|e| e.seq).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5]
    );
    abort_runner(runner).await;
}

async fn create_offline_thread(
    app: &mut LocalApp,
    project: ProjectId,
    home: &Path,
) -> (Thread, Vec<StoredEvent>) {
    let (made, _) = app
        .call(AppCall::CreateThread {
            project,
            agent: AgentKind::Claude,
            machine: None,
            cwd: Some(home.to_string_lossy().into()),
            settings: AgentSettings::default(),
            input: vec![],
            fresh: None,
            max_hours: None,
            client_id: None,
        })
        .await;
    let made: Thread = serde_json::from_value(made.unwrap()).unwrap();
    let (sent, pushed) = app
        .call(AppCall::Send {
            thread: made.id,
            input: vec![InputPart::Text {
                text: "created offline".into(),
            }],
            settings: None,
            queue: false,
            client_id: None,
        })
        .await;
    assert!(sent.is_ok(), "{sent:?}");
    let mut provisional = vec![];
    for msg in &pushed {
        if let HubToApp::Events { thread, events } = msg
            && *thread == made.id
        {
            provisional.extend(events.iter().cloned());
        }
    }
    while !provisional
        .iter()
        .any(|e| matches!(e.event, Event::TurnCompleted { .. }))
    {
        let msg = app.next().await;
        if let HubToApp::Events { thread, events } = msg
            && thread == made.id
        {
            provisional.extend(events);
        }
    }
    let (updated, _) = app
        .call(AppCall::UpdateThread {
            thread: made.id,
            title: Some("Offline title".into()),
            pinned: Some(true),
            settled: Some(true),
            hidden: Some(true),
            settings: None,
        })
        .await;
    assert!(updated.is_ok(), "{updated:?}");
    (made, provisional)
}

fn assert_offline_events_in_order(hub_events: &[StoredEvent], provisional: &[StoredEvent]) {
    let count = provisional.len() as i64;
    assert_eq!(
        hub_events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        (1..=count).collect::<Vec<_>>()
    );
    let mut expected = provisional.to_vec();
    for e in &mut expected {
        e.event.explain(AgentKind::Claude);
    }
    assert_eq!(
        hub_events
            .iter()
            .map(|e| serde_json::to_string(&e.event).unwrap())
            .collect::<Vec<_>>(),
        expected
            .iter()
            .map(|e| serde_json::to_string(&e.event).unwrap())
            .collect::<Vec<_>>()
    );
}

async fn wait_laptop_copy_matches(copy: &Copy, data_dir: &Path, thread: ThreadId, count: i64) {
    wait_until("laptop caught up", || {
        let events = copy.events(thread).ok()?;
        let seqs: Vec<i64> = events.iter().map(|e| e.seq).collect();
        (!copy.is_seeded(thread).ok()?
            && seqs == (1..=count).collect::<Vec<_>>()
            && copy.outbox().ok()?.is_empty()
            && queue_events(data_dir, thread, 0).is_empty())
        .then_some(())
    })
    .await;
}

#[tokio::test]
async fn a_synced_threads_local_rename_and_pin_survive_the_move_and_reach_the_hub() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let thread_id: ThreadId = "01a289ae-408e-7775-8c81-54d81252e26d".parse().unwrap();
    let mut confirmed = thread_row(rig.project, Some(rig.laptop), "Confirmed before rename");
    confirmed.id = thread_id;
    rig.hub.db().insert_thread(&confirmed).await.unwrap();
    rig.gate.set(false);
    let data = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(data.path()).unwrap();
    std::fs::copy(
        fixture_path("renamed_synced_local.db"),
        data.path().join("local.db"),
    )
    .unwrap();
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data.path().to_path_buf(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let HubToApp::Snapshot {
        threads,
        local: Some(local),
        ..
    } = app.next().await
    else {
        panic!("expected the migrated copy snapshot");
    };
    assert!(!local.hub_connected);
    assert_eq!(local.machine_id, Some(old_id(1)));
    assert!(!data.path().join("local.db").exists());
    assert!(data.path().join("local.db.old").exists());
    let shown = threads
        .iter()
        .find(|t| t.id == thread_id)
        .expect("the renamed and pinned synced thread came across");
    assert_eq!(shown.title, "Renamed while away");
    assert!(shown.pinned_at.is_some());
    let copy = open_copy(data.path());
    assert_eq!(copy.outbox().unwrap().len(), 1);
    rig.gate.set(true);
    wait_until("the local rename and pin reach the hub", || {
        copy.outbox().ok()?.is_empty().then_some(())
    })
    .await;
    let hub_thread = rig.hub.db().thread(thread_id).await.unwrap().unwrap();
    assert_eq!(hub_thread.title, "Renamed while away");
    assert!(hub_thread.pinned_at.is_some());
    assert_eq!(hub_thread.machine, Some(rig.laptop));
    let kept = copy.thread(thread_id).unwrap().unwrap();
    assert_eq!(kept.title, "Renamed while away");
    assert!(kept.pinned_at.is_some());
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_synced_threads_older_local_rename_loses_to_a_newer_hub_rename() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let thread_id: ThreadId = "01a289ae-408e-7775-8c81-54d81252e26d".parse().unwrap();
    let mut confirmed = thread_row(rig.project, Some(rig.laptop), "Confirmed before rename");
    confirmed.id = thread_id;
    rig.hub.db().insert_thread(&confirmed).await.unwrap();
    rig.gate.set(false);
    let data = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(data.path()).unwrap();
    std::fs::copy(
        fixture_path("renamed_synced_local.db"),
        data.path().join("local.db"),
    )
    .unwrap();
    let old_local_time = now_ms() - 60_000;
    let local = rusqlite::Connection::open(data.path().join("local.db")).unwrap();
    local
        .execute("UPDATE threads SET updated_at = ?1", [old_local_time])
        .unwrap();
    drop(local);
    rig.hub
        .change_thread(
            thread_id,
            corra_hub::hub::ThreadChange {
                title: Some("Renamed from phone".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data.path().to_path_buf(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let HubToApp::Snapshot {
        threads,
        local: Some(local),
        ..
    } = app.next().await
    else {
        panic!("expected the migrated copy snapshot");
    };
    assert!(!local.hub_connected);
    let shown = threads
        .iter()
        .find(|t| t.id == thread_id)
        .expect("the renamed and pinned synced thread came across");
    assert_eq!(shown.title, "Renamed while away");
    assert!(shown.pinned_at.is_some());
    let copy = open_copy(data.path());
    assert_eq!(copy.outbox().unwrap().len(), 1);
    rig.gate.set(true);
    let kept = wait_until("the hub's newer name reaches the laptop", || {
        let kept = copy.thread(thread_id).ok()??;
        (copy.outbox().ok()?.is_empty() && kept.title == "Renamed from phone").then_some(kept)
    })
    .await;
    let hub_thread = rig.hub.db().thread(thread_id).await.unwrap().unwrap();
    assert_eq!(hub_thread.title, "Renamed from phone");
    assert!(hub_thread.pinned_at.is_some());
    assert_eq!(hub_thread.machine, Some(rig.laptop));
    assert!(kept.pinned_at.is_some());
    abort_runner(runner).await;
}

#[tokio::test]
async fn an_old_hub_rename_after_the_local_row_survives_the_move() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let thread_id: ThreadId = "01a289ae-408e-7775-8c81-54d81252e26d".parse().unwrap();
    let local_time = now_ms() - 60_000;
    let mut confirmed = thread_row(rig.project, Some(rig.laptop), "Renamed from phone");
    confirmed.id = thread_id;
    confirmed.updated_at = local_time + 30_000;
    rig.hub.db().insert_thread(&confirmed).await.unwrap();
    rig.gate.set(false);
    let data = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(data.path()).unwrap();
    std::fs::copy(
        fixture_path("renamed_synced_local.db"),
        data.path().join("local.db"),
    )
    .unwrap();
    let local = rusqlite::Connection::open(data.path().join("local.db")).unwrap();
    local
        .execute("UPDATE threads SET updated_at = ?1", [local_time])
        .unwrap();
    drop(local);
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data.path().to_path_buf(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let copy = open_copy(data.path());
    rig.gate.set(true);
    let kept = wait_until("the hub's newer name reaches the laptop", || {
        let kept = copy.thread(thread_id).ok()??;
        (copy.outbox().ok()?.is_empty() && kept.title == "Renamed from phone").then_some(kept)
    })
    .await;
    let hub_thread = rig.hub.db().thread(thread_id).await.unwrap().unwrap();
    assert_eq!(hub_thread.title, "Renamed from phone");
    assert!(hub_thread.pinned_at.is_none());
    assert!(kept.pinned_at.is_none());
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_local_row_renamed_after_the_hub_thread_wins_on_the_move() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let thread_id: ThreadId = "01a289ae-408e-7775-8c81-54d81252e26d".parse().unwrap();
    let local_time = now_ms() - 60_000;
    let mut confirmed = thread_row(rig.project, Some(rig.laptop), "Confirmed before rename");
    confirmed.id = thread_id;
    confirmed.updated_at = local_time - 30_000;
    rig.hub.db().insert_thread(&confirmed).await.unwrap();
    rig.gate.set(false);
    let data = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(data.path()).unwrap();
    std::fs::copy(
        fixture_path("renamed_synced_local.db"),
        data.path().join("local.db"),
    )
    .unwrap();
    let local = rusqlite::Connection::open(data.path().join("local.db")).unwrap();
    local
        .execute("UPDATE threads SET updated_at = ?1", [local_time])
        .unwrap();
    drop(local);
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data.path().to_path_buf(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let copy = open_copy(data.path());
    rig.gate.set(true);
    wait_until("the local change reaches the hub", || {
        copy.outbox().ok()?.is_empty().then_some(())
    })
    .await;
    let hub_thread = rig.hub.db().thread(thread_id).await.unwrap().unwrap();
    assert_eq!(hub_thread.title, "Renamed while away");
    assert!(hub_thread.pinned_at.is_some());
    let kept = copy.thread(thread_id).unwrap().unwrap();
    assert_eq!(kept.title, "Renamed while away");
    assert!(kept.pinned_at.is_some());
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_thread_created_offline_reaches_the_hub_with_its_state_and_events_in_order() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    write_fake_claude(&mut env, home.path());
    let rig = rig().await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    rig.gate.set(false);
    app.wait_for(|m| reaches_hub(m) == Some(false)).await;
    let (made, provisional) = create_offline_thread(&mut app, rig.project, home.path()).await;
    rig.gate.set(true);
    let copy = open_copy(&data_dir);
    wait_laptop_copy_matches(&copy, &data_dir, made.id, provisional.len() as i64).await;
    let hub_thread = rig
        .hub
        .db()
        .thread(made.id)
        .await
        .unwrap()
        .expect("the hub got the offline thread");
    assert_eq!(hub_thread.machine, Some(rig.laptop));
    assert_eq!(hub_thread.title, "Offline title");
    assert!(hub_thread.pinned_at.is_some());
    assert!(hub_thread.settled_at.is_some());
    assert!(hub_thread.hidden_at.is_some());
    let hub_events = rig.hub.db().events_after(made.id, 0, 100).await.unwrap();
    assert_offline_events_in_order(&hub_events, &provisional);
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_pin_made_on_the_hub_survives_an_old_laptop_database_that_never_knew_of_it() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let thread_id: ThreadId = "01a289ae-408e-7775-8c81-54d81252e26d".parse().unwrap();
    let mut pinned = thread_row(rig.project, Some(rig.laptop), "Pinned on the hub");
    pinned.id = thread_id;
    pinned.pinned_at = Some(now_ms() - 500);
    rig.hub.db().insert_thread(&pinned).await.unwrap();
    let data = tempfile::tempdir().unwrap();
    let old = data.path().join("local.db");
    std::fs::copy(fixture_path("renamed_synced_local.db"), &old).unwrap();
    rusqlite::Connection::open(&old)
        .unwrap()
        .execute("UPDATE threads SET pinned_at = NULL", [])
        .unwrap();
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data.path().to_path_buf(), sock.clone()).await;
    let copy = open_copy(data.path());
    wait_until("the old rename reaches the hub", || {
        (copy.outbox().ok()?.is_empty() && copy.cursor().ok()? > 0).then_some(())
    })
    .await;
    let there = rig.hub.db().thread(thread_id).await.unwrap().unwrap();
    assert_eq!(there.title, "Renamed while away");
    assert!(there.pinned_at.is_some(), "the move unpinned it");
    abort_runner(runner).await;
}
