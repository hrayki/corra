use std::time::Duration;

use corra_hub::db::NewMachine;
use corra_hub::hub::{NewProject, hash_token, new_token};
use corra_proto::app::AppCall;
use corra_proto::runner::HubMsg;
use corra_proto::*;
use serde_json::json;
use tokio::sync::mpsc;

#[tokio::test(start_paused = true)]
async fn reminders_schedule_persist_cancel_and_fire_once() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();

    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: "existing".into(),
            project: None,
            size: "existing".into(),
            disk_gb: None,
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    let project = hub
        .create_project(NewProject {
            name: "demo".into(),
            provider: Some("existing".into()),
            machine: Some(machine.id),
            ..Default::default()
        })
        .await
        .unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine.id, tx, Default::default()).await;
    hub.mark_prepared(machine.id, project.id);
    let thread = Thread {
        id: new_id(),
        project: project.id,
        title: "deploy check".into(),
        agent: AgentKind::Claude,
        machine: Some(machine.id),
        session_id: None,
        cwd: "/work".into(),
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
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&thread).await.unwrap();

    assert!(
        corra_hub::tools::call(
            &hub,
            machine.id,
            thread.id,
            "t1",
            "reminders.set",
            json!({ "message": "missing delay" }),
        )
        .await
        .is_err()
    );
    assert!(
        corra_hub::tools::call(
            &hub,
            machine.id,
            thread.id,
            "t1",
            "reminders.set",
            json!({ "in_minutes": 5, "at": "2099-01-01T00:00:00Z", "message": "both" }),
        )
        .await
        .is_err()
    );
    assert!(
        corra_hub::tools::call(
            &hub,
            machine.id,
            thread.id,
            "t1",
            "reminders.set",
            json!({ "in_minutes": 0.05, "message": "too soon" }),
        )
        .await
        .is_err()
    );

    let first = corra_hub::tools::call(
        &hub,
        machine.id,
        thread.id,
        "t1",
        "reminders.set",
        json!({ "in_minutes": 10, "message": "check CI status" }),
    )
    .await
    .unwrap();
    let first_id = first["id"].as_str().unwrap().to_string();
    let first_at = first["at"].as_i64().unwrap();

    let second = corra_hub::tools::call(
        &hub,
        machine.id,
        thread.id,
        "t1",
        "reminders.set",
        json!({ "in_minutes": 30, "message": "verify staging deploy" }),
    )
    .await
    .unwrap();
    let second_id = second["id"].as_str().unwrap().to_string();

    let listed = corra_hub::tools::call(
        &hub,
        machine.id,
        thread.id,
        "t1",
        "reminders.list",
        json!({}),
    )
    .await
    .unwrap();
    let arr = listed.as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["id"], first_id);
    assert_eq!(arr[1]["id"], second_id);

    let live = hub.live_status(thread.id).await.unwrap();
    assert_eq!(live["reminders"].as_array().unwrap().len(), 2);

    corra_hub::calls::exec_call(
        &hub,
        AppCall::CancelReminder {
            thread: thread.id,
            reminder: second_id.clone(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        corra_hub::reminders::list(&hub, thread.id)
            .await
            .unwrap()
            .len(),
        1
    );

    let not_due = corra_hub::reminders::fire_due(&hub, first_at - 1000)
        .await
        .unwrap();
    assert_eq!(not_due, 0);

    let fired = corra_hub::reminders::fire_due(&hub, first_at)
        .await
        .unwrap();
    assert_eq!(fired, 1);
    assert!(
        corra_hub::reminders::list(&hub, thread.id)
            .await
            .unwrap()
            .is_empty()
    );

    let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let (delivery, input) = match msg {
        HubMsg::Prompt {
            input, delivery, ..
        } => (delivery, input),
        other => panic!("unexpected msg: {other:?}"),
    };
    assert_eq!(
        input,
        vec![InputPart::Text {
            text: "[corra] Reminder: check CI status".into()
        }]
    );
    crate::run_turn(&hub, thread.id, &delivery, &input).await;

    let again = corra_hub::reminders::fire_due(&hub, first_at + 60_000)
        .await
        .unwrap();
    assert_eq!(again, 0);

    let third = corra_hub::tools::call(
        &hub,
        machine.id,
        thread.id,
        "t1",
        "reminders.set",
        json!({ "in_minutes": 5, "message": "look at the logs" }),
    )
    .await
    .unwrap();
    let fourth = corra_hub::tools::call(
        &hub,
        machine.id,
        thread.id,
        "t1",
        "reminders.set",
        json!({ "in_minutes": 5, "message": "and the deploy" }),
    )
    .await
    .unwrap();
    let due_at = fourth["at"].as_i64().unwrap();
    let side = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
    side.execute_batch(&format!(
        "CREATE TRIGGER keep_reminders BEFORE DELETE ON reminders WHEN old.id = '{}' \
         BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;",
        third["id"].as_str().unwrap()
    ))
    .unwrap();
    for expected in [1, 0] {
        assert_eq!(
            corra_hub::reminders::fire_due(&hub, due_at).await.unwrap(),
            expected
        );
    }
    side.execute_batch(
        "DROP TRIGGER keep_reminders;
         CREATE TRIGGER full BEFORE INSERT ON deliveries BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;
         CREATE TRIGGER full_queue BEFORE INSERT ON queue BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;",
    )
    .unwrap();
    assert_eq!(
        corra_hub::reminders::fire_due(&hub, due_at).await.unwrap(),
        0
    );
    side.execute_batch("DROP TRIGGER full; DROP TRIGGER full_queue;")
        .unwrap();
    assert_eq!(
        corra_hub::reminders::fire_due(&hub, due_at).await.unwrap(),
        1
    );
    let mut sent = vec![];
    while let Ok(Some(HubMsg::Prompt {
        input, delivery, ..
    })) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await
    {
        crate::run_turn(&hub, thread.id, &delivery, &input).await;
        sent.extend(input);
    }
    assert_eq!(sent.len(), 2, "{sent:?}");
    for text in [
        "[corra] Reminder: and the deploy",
        "[corra] Reminder: look at the logs",
    ] {
        assert!(
            sent.contains(&InputPart::Text { text: text.into() }),
            "{sent:?}"
        );
    }
}

#[tokio::test]
async fn reminder_queues_when_thread_is_busy_and_clears_when_hidden() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();

    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: "existing".into(),
            project: None,
            size: "existing".into(),
            disk_gb: None,
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    let project = hub
        .create_project(NewProject {
            name: "demo".into(),
            provider: Some("existing".into()),
            machine: Some(machine.id),
            ..Default::default()
        })
        .await
        .unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine.id, tx, Default::default()).await;
    hub.mark_prepared(machine.id, project.id);
    let thread = Thread {
        id: new_id(),
        project: project.id,
        title: "busy thread".into(),
        agent: AgentKind::Claude,
        machine: Some(machine.id),
        session_id: None,
        cwd: "/work".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Waiting,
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
    hub.db().insert_thread(&thread).await.unwrap();

    let now = now_ms();
    let r = corra_hub::reminders::schedule(&hub, thread.id, now + 60_000, "follow up", now)
        .await
        .unwrap();
    let fired = corra_hub::reminders::fire_due(&hub, r.at).await.unwrap();
    assert_eq!(fired, 1);
    let queued = hub.queued(thread.id).await;
    assert_eq!(queued.len(), 1);
    assert_eq!(
        queued[0].input,
        vec![InputPart::Text {
            text: "[corra] Reminder: follow up".into()
        }]
    );

    let r2 = corra_hub::reminders::schedule(&hub, thread.id, now + 120_000, "dropped", now)
        .await
        .unwrap();
    corra_hub::calls::exec_call(
        &hub,
        AppCall::UpdateThread {
            thread: thread.id,
            title: None,
            pinned: None,
            settled: None,
            hidden: Some(true),
            settings: None,
        },
    )
    .await
    .unwrap();
    assert!(
        corra_hub::reminders::list(&hub, thread.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        corra_hub::reminders::fire_due(&hub, r2.at).await.unwrap(),
        0
    );
}
