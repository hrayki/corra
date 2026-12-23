use std::time::Duration;

use corra_hub::hub::{HubRef, Outbound};
use corra_proto::app::{HubToApp, Speaker};
use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use tokio::sync::mpsc;

async fn setup(dir: &std::path::Path) -> (HubRef, ThreadId, MachineId) {
    let hub = open(dir).await;
    let p = hub
        .create_project(corra_hub::hub::NewProject {
            name: "p".into(),
            provider: Some("existing".into()),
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
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Running,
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
    (hub, t.id, machine)
}

async fn open(dir: &std::path::Path) -> HubRef {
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

async fn connect(
    hub: &HubRef,
    machine: MachineId,
    live: &[ThreadId],
) -> mpsc::UnboundedReceiver<HubMsg> {
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, live.iter().copied().collect())
        .await;
    for t in live {
        hub.mark_prepared(machine, hub.db().thread(*t).await.unwrap().unwrap().project);
    }
    rx
}

async fn got(rx: &mut mpsc::UnboundedReceiver<HubMsg>) -> HubMsg {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("nothing reached the runner")
        .unwrap()
}

fn delivery_of(m: &HubMsg) -> Option<String> {
    match m {
        HubMsg::Prompt { delivery, .. } => Some(delivery.clone()),
        _ => None,
    }
}

fn text(s: &str) -> Vec<InputPart> {
    vec![InputPart::Text { text: s.into() }]
}

#[tokio::test]
async fn a_message_the_runner_hasnt_taken_goes_again_when_it_reconnects() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    let mut rx = connect(&hub, machine, &[thread]).await;
    hub.send(thread, text("hello"), None, false).await.unwrap();
    let first = got(&mut rx).await;
    assert!(matches!(first, HubMsg::Prompt { .. }), "{first:?}");
    let id = delivery_of(&first).expect("no delivery id");
    assert!(hub.delivering(thread).await);

    let mut rx = connect(&hub, machine, &[thread]).await;
    hub.redeliver_to(machine).await;
    let again = got(&mut rx).await;
    assert_eq!(delivery_of(&again).as_deref(), Some(id.as_str()));

    report(&hub, machine, status(thread, ThreadStatus::Starting)).await;
    assert_eq!(
        hub.deliveries().await.len(),
        1,
        "forgotten before anything saved it"
    );
    report(&hub, machine, turn_event(thread, &id, 1, None)).await;
    assert!(hub.deliveries().await.is_empty());
    assert!(!hub.delivering(thread).await);
}

#[tokio::test]
async fn a_message_waiting_for_its_runner_survives_a_hub_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (thread, machine, id) = {
        let (hub, thread, machine) = setup(dir.path()).await;
        let mut rx = connect(&hub, machine, &[thread]).await;
        hub.send(thread, text("hello"), None, false).await.unwrap();
        let id = delivery_of(&got(&mut rx).await).unwrap();
        (thread, machine, id)
    };
    let hub = open(dir.path()).await;
    assert!(hub.delivering(thread).await);
    let mut rx = connect(&hub, machine, &[thread]).await;
    hub.redeliver_to(machine).await;
    let again = got(&mut rx).await;
    assert_eq!(delivery_of(&again), Some(id));
    assert!(matches!(again, HubMsg::Prompt { input, .. } if input == text("hello")));
}

#[tokio::test]
async fn a_prompt_keeps_resume_at_until_the_runner_takes_it() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    hub.set_resume_at(thread, "msg-1").await.unwrap();
    let mut rx = connect(&hub, machine, &[thread]).await;
    let notes = |m: &HubMsg| match m {
        HubMsg::Prompt { spec, delivery, .. } => (spec.resume_at.clone(), delivery.clone()),
        other => panic!("expected HubMsg::Prompt, got {other:?}"),
    };
    hub.send(thread, text("hello"), None, false).await.unwrap();
    let (resume_at, _) = notes(&got(&mut rx).await);
    assert_eq!(resume_at.as_deref(), Some("msg-1"));

    hub.send(thread, text("again"), None, false).await.unwrap();
    let (resume_at, id) = notes(&got(&mut rx).await);
    assert_eq!(
        resume_at.as_deref(),
        Some("msg-1"),
        "a prompt the runner hasn't taken yet leaves it for the next"
    );

    hub.took(&id).await;
    hub.send(thread, text("third"), None, false).await.unwrap();
    let (resume_at, _) = notes(&got(&mut rx).await);
    assert_eq!(resume_at, None);
}

#[tokio::test(start_paused = true)]
async fn stop_session_awaits_runner_stop_request_without_sleeping() {
    use corra_proto::runner::RunnerRequest;
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, [thread].into_iter().collect())
        .await;
    let hub2 = hub.clone();
    let responder = tokio::spawn(async move {
        if let Some(HubMsg::Request {
            id,
            body: RunnerRequest::Stop { thread: t },
        }) = rx.recv().await
        {
            assert_eq!(t, thread);
            hub2.resolve_pending(machine, id, Ok(serde_json::json!({})));
        }
    });
    tokio::time::timeout(Duration::from_secs(1), hub.stop_session(machine, thread))
        .await
        .expect("stop_session returns once the runner answers");
    responder.await.unwrap();
}

#[tokio::test]
async fn an_unreadable_message_on_its_way_leaves_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, _) = setup(dir.path()).await;
    let c = crate::db_file(dir.path());
    for (id, input) in [("good", r#"[{"type":"text","text":"hi"}]"#), ("bad", "{}")] {
        c.execute(
            "INSERT INTO deliveries (id, thread, input, at) VALUES (?1, ?2, ?3, 1)",
            rusqlite::params![id, thread.to_string(), input],
        )
        .unwrap();
    }
    let ids: Vec<String> = hub
        .deliveries()
        .await
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids, ["good"]);
}

#[tokio::test]
async fn messages_waiting_with_an_old_inline_image_read_back_after_the_update() {
    use base64::Engine;
    let dir = tempfile::tempdir().unwrap();
    let (_, thread, _) = setup(dir.path()).await;
    let picture = b"\xff\xd8\xffan old picture".to_vec();
    let old = serde_json::json!([
        { "type": "text", "text": "look" },
        {
            "type": "image",
            "media_type": "image/jpeg",
            "data": base64::engine::general_purpose::STANDARD.encode(&picture),
        },
    ])
    .to_string();
    let c = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
    c.execute(
        "INSERT INTO queue (thread, id, input, at) VALUES (?1, 'q1', ?2, 1)",
        rusqlite::params![thread.to_string(), old],
    )
    .unwrap();
    c.execute(
        "INSERT INTO deliveries (id, thread, input, at) VALUES ('d1', ?1, ?2, 1)",
        rusqlite::params![thread.to_string(), old],
    )
    .unwrap();
    drop(c);

    let hub = open(dir.path()).await;
    let sha = corra_hub::blobs::sha256_hex(&picture);
    let kept = InputPart::File {
        name: "image-1.jpg".into(),
        path: corra_proto::files::hub_copy_path("image-1.jpg", &sha),
        size: picture.len() as u64,
        media_type: Some("image/jpeg".into()),
        hub_copy: Some(sha.clone()),
    };
    let queued = hub.queued(thread).await;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].input[1], kept);
    let waiting = hub.deliveries().await;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].1.input[1], kept);
    assert_eq!(hub.blob(&sha).await.unwrap(), picture);
}

#[tokio::test]
async fn an_older_apps_new_thread_with_an_inline_image_keeps_it_on_the_hub() {
    use base64::Engine;
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, _) = setup(dir.path()).await;
    let project = hub.db().thread(thread).await.unwrap().unwrap().project;
    let picture = b"an old picture".to_vec();
    let mut create = serde_json::to_value(corra_proto::app::AppRequest {
        id: 1,
        body: corra_proto::app::AppCall::CreateThread {
            project,
            agent: AgentKind::Claude,
            machine: None,
            cwd: None,
            settings: AgentSettings::default(),
            input: text("look"),
            fresh: None,
            max_hours: None,
            client_id: None,
        },
    })
    .unwrap();
    create["input"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "type": "image",
            "media_type": "image/png",
            "data": base64::engine::general_purpose::STANDARD.encode(&picture),
        }));
    let read: corra_proto::app::AppRequest = hub.read_sent(&create.to_string()).await.unwrap();
    let corra_proto::app::AppCall::CreateThread { input, .. } = read.body else {
        panic!("{:?}", read.body);
    };
    let sha = corra_hub::blobs::sha256_hex(&picture);
    assert!(
        matches!(&input[1], InputPart::File { hub_copy: Some(s), media_type: Some(m), .. } if *s == sha && m == "image/png"),
        "{input:?}"
    );
    assert_eq!(hub.blob(&sha).await.unwrap(), picture);
}

async fn report(hub: &HubRef, machine: MachineId, msg: RunnerMsg) {
    let (tx, _rx) = mpsc::unbounded_channel();
    hub.from_runner(machine, &tx, msg).await.unwrap();
}

fn status(thread: ThreadId, status: ThreadStatus) -> RunnerMsg {
    RunnerMsg::ThreadStatus { thread, status }
}

fn turn_event(thread: ThreadId, turn: &str, seq: i64, outcome: Option<TurnOutcome>) -> RunnerMsg {
    let event = match outcome {
        None => Event::TurnStarted {
            turn: turn.into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
        Some(outcome) => Event::TurnCompleted {
            turn: turn.into(),
            outcome,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        },
    };
    RunnerMsg::Event {
        thread,
        seq,
        ts: now_ms(),
        event,
    }
}

async fn queued(hub: &HubRef, thread: ThreadId, s: &str) -> bool {
    hub.send_once(thread, text(s), None, true, None)
        .await
        .unwrap()
}

async fn idle_and_connected(
    dir: &std::path::Path,
) -> (HubRef, ThreadId, MachineId, mpsc::UnboundedReceiver<HubMsg>) {
    let (hub, thread, machine) = setup(dir).await;
    hub.set_thread_status(thread, ThreadStatus::Idle)
        .await
        .unwrap();
    let rx = connect(&hub, machine, &[thread]).await;
    (hub, thread, machine, rx)
}

#[tokio::test]
async fn a_message_sent_while_an_earlier_one_starts_its_turn_waits_for_that_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    assert!(!queued(&hub, thread, "first").await);
    let first = delivery_of(&got(&mut rx).await).expect("no delivery id");
    report(&hub, machine, status(thread, ThreadStatus::Idle)).await;

    assert!(
        queued(&hub, thread, "second").await,
        "sent into the turn that's starting"
    );
    assert!(rx.try_recv().is_err());

    report(&hub, machine, status(thread, ThreadStatus::Running)).await;
    report(&hub, machine, turn_event(thread, &first, 1, None)).await;
    report(
        &hub,
        machine,
        turn_event(thread, &first, 2, Some(TurnOutcome::Completed)),
    )
    .await;
    let next = got(&mut rx).await;
    assert!(
        matches!(&next, HubMsg::Prompt { input, .. } if *input == text("second")),
        "{next:?}"
    );
}

#[tokio::test]
async fn a_message_sent_after_a_stop_while_the_turn_starts_waits_for_the_stopped_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    assert!(!queued(&hub, thread, "first").await);
    let first = delivery_of(&got(&mut rx).await).expect("no delivery id");
    assert!(hub.interrupt(thread).await.unwrap().is_empty());
    assert!(matches!(got(&mut rx).await, HubMsg::Interrupt { .. }));

    assert!(
        queued(&hub, thread, "second").await,
        "sent into the stopped turn"
    );

    report(&hub, machine, turn_event(thread, &first, 1, None)).await;
    report(
        &hub,
        machine,
        turn_event(thread, &first, 2, Some(TurnOutcome::Interrupted)),
    )
    .await;
    let next = got(&mut rx).await;
    assert!(
        matches!(&next, HubMsg::Prompt { input, .. } if *input == text("second")),
        "{next:?}"
    );
}

fn asks(thread: ThreadId, turn: &str, seq: i64, id: &str) -> RunnerMsg {
    RunnerMsg::Event {
        thread,
        seq,
        ts: now_ms(),
        event: Event::Request {
            id: id.into(),
            turn: turn.into(),
            request: AgentRequest::ToolApproval {
                tool: "Bash".into(),
                input: serde_json::json!({}),
                reason: None,
                tool_call: None,
            },
        },
    }
}

#[tokio::test]
async fn an_answer_lost_with_its_connection_goes_again_while_the_agent_still_asks() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    let yes = RequestResponse::Allow { always: false };
    report(&hub, machine, turn_event(thread, "a", 1, None)).await;
    report(&hub, machine, asks(thread, "a", 2, "perm-1")).await;
    hub.respond(thread, "perm-1".into(), yes.clone())
        .await
        .unwrap();
    assert!(matches!(got(&mut rx).await, HubMsg::Respond { .. }));
    report(&hub, machine, status(thread, ThreadStatus::Waiting)).await;
    assert!(rx.try_recv().is_err(), "it went twice on one connection");

    let mut rx = connect(&hub, machine, &[thread]).await;
    report(&hub, machine, status(thread, ThreadStatus::Waiting)).await;
    let again = rx.try_recv().expect("the answer was lost");
    assert!(
        matches!(&again, HubMsg::Respond { request, response, .. } if request == "perm-1" && *response == yes),
        "{again:?}"
    );
    report(&hub, machine, status(thread, ThreadStatus::Waiting)).await;
    assert!(rx.try_recv().is_err(), "it went twice on one connection");

    report(
        &hub,
        machine,
        RunnerMsg::Event {
            thread,
            seq: 3,
            ts: now_ms(),
            event: Event::RequestResolved {
                id: "perm-1".into(),
                response: yes,
            },
        },
    )
    .await;
    let mut rx = connect(&hub, machine, &[thread]).await;
    report(&hub, machine, status(thread, ThreadStatus::Running)).await;
    assert!(rx.try_recv().is_err(), "a settled request was answered");
}

#[tokio::test]
async fn a_stop_lost_with_its_connection_goes_again_while_the_turn_runs() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    report(&hub, machine, turn_event(thread, "a", 1, None)).await;
    hub.interrupt(thread).await.unwrap();
    assert!(matches!(got(&mut rx).await, HubMsg::Interrupt { .. }));

    let mut rx = connect(&hub, machine, &[thread]).await;
    report(&hub, machine, status(thread, ThreadStatus::Running)).await;
    assert!(
        matches!(rx.try_recv(), Ok(HubMsg::Interrupt { .. })),
        "the stop was lost"
    );
    report(&hub, machine, status(thread, ThreadStatus::Running)).await;
    assert!(rx.try_recv().is_err(), "it went twice on one connection");

    report(
        &hub,
        machine,
        turn_event(thread, "a", 2, Some(TurnOutcome::Interrupted)),
    )
    .await;
    report(&hub, machine, turn_event(thread, "b", 3, None)).await;
    let mut rx = connect(&hub, machine, &[thread]).await;
    report(&hub, machine, status(thread, ThreadStatus::Running)).await;
    assert!(rx.try_recv().is_err(), "a later turn was stopped");
}

#[derive(Clone, Copy)]
enum Through {
    App,
    ThreadsSend,
}

async fn send_via(hub: &HubRef, thread: ThreadId, s: &str, queue: bool, through: Through) -> bool {
    match through {
        Through::App => {
            let v = corra_hub::calls::exec_call(
                hub,
                corra_proto::app::AppCall::Send {
                    thread,
                    input: text(s),
                    settings: None,
                    queue,
                    client_id: None,
                },
            )
            .await
            .unwrap();
            serde_json::from_value::<corra_proto::reply::Sent>(v)
                .unwrap()
                .queued
        }
        Through::ThreadsSend => {
            hub.send_checked(thread, text(s), queue, None)
                .await
                .unwrap();
            !hub.queued(thread).await.is_empty()
        }
    }
}

#[tokio::test]
async fn a_message_sent_now_after_a_stop_waits_for_the_stopped_turn() {
    for through in [Through::App, Through::ThreadsSend] {
        for queue in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
            assert!(
                !hub.send_once(thread, text("first"), None, false, None)
                    .await
                    .unwrap()
            );
            let first = delivery_of(&got(&mut rx).await).expect("no delivery id");
            report(&hub, machine, turn_event(thread, &first, 1, None)).await;
            assert!(hub.interrupt(thread).await.unwrap().is_empty());
            assert!(matches!(got(&mut rx).await, HubMsg::Interrupt { .. }));

            assert!(
                send_via(&hub, thread, "second", queue, through).await,
                "a message sent after a stop while the turn ends must be queued"
            );
            assert_eq!(hub.queued(thread).await.len(), 1);
            assert!(rx.try_recv().is_err(), "a prompt went to the stopping turn");
            report(
                &hub,
                machine,
                turn_event(thread, &first, 2, Some(TurnOutcome::Interrupted)),
            )
            .await;
            let next = got(&mut rx).await;
            assert!(
                matches!(&next, HubMsg::Prompt { input, .. } if *input == text("second")),
                "{next:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_message_sent_now_while_a_turn_starts_waits_for_that_turn() {
    for through in [Through::App, Through::ThreadsSend] {
        let dir = tempfile::tempdir().unwrap();
        let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
        assert!(
            !hub.send_once(thread, text("first"), None, false, None)
                .await
                .unwrap()
        );
        let first = delivery_of(&got(&mut rx).await).expect("no delivery id");

        assert!(
            send_via(&hub, thread, "second", false, through).await,
            "a message sent while the first turn starts must be queued"
        );
        assert_eq!(hub.queued(thread).await.len(), 1);
        assert!(
            rx.try_recv().is_err(),
            "a prompt slipped into the starting turn"
        );
        report(&hub, machine, turn_event(thread, &first, 2, None)).await;
        report(
            &hub,
            machine,
            turn_event(thread, &first, 3, Some(TurnOutcome::Completed)),
        )
        .await;
        let next = got(&mut rx).await;
        assert!(
            matches!(&next, HubMsg::Prompt { input, .. } if *input == text("second")),
            "{next:?}"
        );
    }
}

#[tokio::test]
async fn a_message_sent_after_a_stop_runs_when_the_runner_reports_idle() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    assert!(
        !hub.send_once(thread, text("first"), None, false, None)
            .await
            .unwrap()
    );
    let first = delivery_of(&got(&mut rx).await).expect("no delivery id");
    assert!(hub.interrupt(thread).await.unwrap().is_empty());
    assert!(matches!(got(&mut rx).await, HubMsg::Interrupt { .. }));
    assert!(
        send_via(&hub, thread, "second", false, Through::App).await,
        "a message sent after a stop must wait"
    );
    assert!(rx.try_recv().is_err());
    report(&hub, machine, turn_event(thread, &first, 1, None)).await;
    report(&hub, machine, status(thread, ThreadStatus::Idle)).await;
    let next = got(&mut rx).await;
    assert!(
        matches!(&next, HubMsg::Prompt { input, .. } if *input == text("second")),
        "{next:?}"
    );
}

#[tokio::test]
async fn a_message_sent_now_while_the_thread_status_is_starting_waits() {
    for through in [Through::App, Through::ThreadsSend] {
        let dir = tempfile::tempdir().unwrap();
        let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
        hub.set_thread_status(thread, ThreadStatus::Starting)
            .await
            .unwrap();
        assert!(
            send_via(&hub, thread, "second", false, through).await,
            "a message sent while the thread is starting must be queued"
        );
        assert_eq!(hub.queued(thread).await.len(), 1);
        assert!(
            rx.try_recv().is_err(),
            "a prompt went out while the thread was starting"
        );
        report(&hub, machine, turn_event(thread, "a", 1, None)).await;
        report(
            &hub,
            machine,
            turn_event(thread, "a", 2, Some(TurnOutcome::Completed)),
        )
        .await;
        let next = got(&mut rx).await;
        assert!(
            matches!(&next, HubMsg::Prompt { input, .. } if *input == text("second")),
            "{next:?}"
        );
    }
}

#[tokio::test]
async fn a_message_added_to_a_running_turn_is_kept_until_the_runner_shows_it() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    assert!(!queued(&hub, thread, "first").await);
    let first = delivery_of(&got(&mut rx).await).expect("no delivery id");
    report(&hub, machine, turn_event(thread, &first, 1, None)).await;
    assert!(
        !send_via(&hub, thread, "second", false, Through::App).await,
        "a message for the running turn was queued"
    );
    let second = delivery_of(&got(&mut rx).await).expect("no delivery id");
    assert_eq!(hub.deliveries().await[0].0, second);
    let shown = RunnerMsg::Event {
        thread,
        seq: 2,
        ts: now_ms(),
        event: Event::ItemCompleted {
            turn: first,
            item: Item {
                id: format!("{second}:input"),
                parent: None,
                body: ItemBody::UserMessage {
                    content: text("second"),
                },
            },
        },
    };
    report(&hub, machine, shown).await;
    assert!(hub.deliveries().await.is_empty());
}

#[tokio::test]
async fn retry_after_failed_queue_write_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, _) = setup(dir.path()).await;
    let c = crate::db_file(dir.path());
    c.execute_batch("CREATE TRIGGER unavailable BEFORE INSERT ON queue BEGIN SELECT RAISE(ABORT, 'queue offline'); END;").unwrap();
    let send = |hub: HubRef| async move {
        hub.send_once(thread, text("retry this"), None, true, Some("train".into()))
            .await
    };
    assert!(
        send(hub.clone())
            .await
            .unwrap_err()
            .to_string()
            .contains("queue offline")
    );
    c.execute_batch("DROP TRIGGER unavailable").unwrap();
    drop(c);
    drop(hub);
    let hub = open(dir.path()).await;
    assert!(send(hub.clone()).await.unwrap());
    assert!(send(hub.clone()).await.unwrap());
    let saved = hub.queued(thread).await;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].id, "train");
}

#[tokio::test]
async fn retry_after_failed_delivery_write_reaches_the_runner_once() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, _, mut rx) = idle_and_connected(dir.path()).await;
    let c = crate::db_file(dir.path());
    c.execute_batch("CREATE TRIGGER unavailable BEFORE INSERT ON deliveries BEGIN SELECT RAISE(ABORT, 'delivery offline'); END;").unwrap();
    let send = || {
        hub.send_once(
            thread,
            text("retry this"),
            None,
            false,
            Some("direct".into()),
        )
    };
    assert!(
        send()
            .await
            .unwrap_err()
            .to_string()
            .contains("delivery offline")
    );
    c.execute_batch("DROP TRIGGER unavailable").unwrap();
    assert!(!send().await.unwrap());
    let id = delivery_of(&got(&mut rx).await).unwrap();
    assert!(!send().await.unwrap());
    assert_eq!(
        hub.deliveries()
            .await
            .into_iter()
            .map(|(i, _)| i)
            .collect::<Vec<_>>(),
        [id]
    );
}

#[tokio::test]
async fn creating_a_thread_cannot_commit_without_its_first_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, _rx) = idle_and_connected(dir.path()).await;
    let project = hub.db().thread(thread).await.unwrap().unwrap().project;
    let c = crate::db_file(dir.path());
    c.execute_batch("CREATE TRIGGER unavailable BEFORE INSERT ON deliveries BEGIN SELECT RAISE(ABORT, 'delivery offline'); END;").unwrap();
    let id = uuid::Uuid::now_v7();
    let create = || {
        hub.create_thread_once(
            corra_hub::hub::NewThread {
                machine: Some(machine),
                ..corra_hub::hub::NewThread::new(project, AgentKind::Claude)
            },
            text("first prompt"),
            Some(id.to_string()),
        )
    };
    assert!(create().await.is_err());
    assert!(hub.db().thread(id).await.unwrap().is_none());
    c.execute_batch("DROP TRIGGER unavailable").unwrap();
    assert_eq!(create().await.unwrap().id, id);
    assert_eq!(create().await.unwrap().id, id);
    let waiting = hub.deliveries().await;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].1.thread, id);
}

#[tokio::test]
async fn a_failed_queue_promotion_keeps_the_message_for_retry() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    report(&hub, machine, turn_event(thread, "a", 1, None)).await;
    assert!(queued(&hub, thread, "next").await);
    let c = crate::db_file(dir.path());
    c.execute_batch("CREATE TRIGGER unavailable BEFORE INSERT ON deliveries BEGIN SELECT RAISE(ABORT, 'delivery offline'); END;").unwrap();
    report(
        &hub,
        machine,
        turn_event(thread, "a", 2, Some(TurnOutcome::Completed)),
    )
    .await;
    assert_eq!(hub.queued(thread).await.len(), 1);
    assert!(hub.deliveries().await.is_empty());
    c.execute_batch("DROP TRIGGER unavailable").unwrap();
    hub.settle_strays(now_ms() + 61_000).await.unwrap();
    let next = got(&mut rx).await;
    assert!(matches!(&next, HubMsg::Prompt { input, .. } if *input == text("next")));
    assert!(hub.queued(thread).await.is_empty());
    assert_eq!(hub.deliveries().await.len(), 1);
}

#[tokio::test]
async fn a_second_queued_send_to_an_idle_thread_with_an_in_flight_delivery_waits_in_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, _, mut rx) = idle_and_connected(dir.path()).await;
    assert!(
        !hub.send_once(thread, text("first"), None, true, None)
            .await
            .unwrap()
    );
    assert!(
        hub.send_once(thread, text("second"), None, true, None)
            .await
            .unwrap(),
        "a second queued send raced an in-flight delivery to an idle thread"
    );
    let first = got(&mut rx).await;
    assert!(matches!(&first, HubMsg::Prompt { input, .. } if *input == text("first")));
    assert_eq!(hub.deliveries().await.len(), 1);
    assert_eq!(hub.queued(thread).await.len(), 1);
}

#[tokio::test]
async fn promoting_a_queue_does_not_dispatch_over_an_in_flight_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    assert!(
        !hub.send_once(thread, text("first"), None, false, None)
            .await
            .unwrap()
    );
    hub.enqueue(thread, text("queued"), None).await.unwrap();
    report(
        &hub,
        machine,
        turn_event(thread, "a", 1, Some(TurnOutcome::Completed)),
    )
    .await;
    let first = got(&mut rx).await;
    assert!(matches!(&first, HubMsg::Prompt { input, .. } if *input == text("first")));
    assert_eq!(
        hub.queued(thread).await.len(),
        1,
        "promote_queued popped a queued message while another delivery was already in flight"
    );
    assert_eq!(hub.deliveries().await.len(), 1);
}

#[tokio::test]
async fn resolving_a_post_turn_request_clears_stopping() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    report(
        &hub,
        machine,
        RunnerMsg::Event {
            thread,
            seq: 1,
            ts: now_ms(),
            event: Event::Request {
                id: "req-1".into(),
                turn: "t0".into(),
                request: AgentRequest::ToolApproval {
                    tool: "Bash".into(),
                    input: serde_json::json!({}),
                    reason: None,
                    tool_call: None,
                },
            },
        },
    )
    .await;
    assert_eq!(
        hub.db().thread(thread).await.unwrap().unwrap().status,
        ThreadStatus::Waiting
    );
    hub.interrupt(thread).await.unwrap();
    let _ = got(&mut rx).await;
    report(
        &hub,
        machine,
        RunnerMsg::Event {
            thread,
            seq: 2,
            ts: now_ms(),
            event: Event::RequestResolved {
                id: "req-1".into(),
                response: RequestResponse::Deny { message: None },
            },
        },
    )
    .await;
    assert_eq!(
        hub.db().thread(thread).await.unwrap().unwrap().status,
        ThreadStatus::Idle
    );
    assert!(
        !hub.send_once(thread, text("after"), None, false, None)
            .await
            .unwrap(),
        "stopping stayed stuck after RequestResolved returned the thread to Idle"
    );
}

#[tokio::test]
async fn a_sessions_limits_show_under_the_login_the_hub_gave_it() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    hub.set_credential("claude.token", "sk-ant-oat01-one")
        .await
        .unwrap();
    let mut rx = connect(&hub, machine, &[thread]).await;
    hub.send(thread, text("hello"), None, false).await.unwrap();
    let account = loop {
        if let HubMsg::Prompt { spec, .. } = got(&mut rx).await {
            break spec.account;
        }
    };
    let (tx, _answers) = mpsc::unbounded_channel();
    corra_hub::calls::from_runner(
        &hub,
        machine,
        &tx,
        RunnerMsg::AgentUsage {
            usage: AgentUsage {
                source: None,
                account,
                agent: AgentKind::Claude,
                updated_at: now_ms(),
                windows: vec![UsageWindow {
                    source: None,
                    key: "five_hour".into(),
                    label: "5-hour".into(),
                    used_pct: Some(34.0),
                    resets_at: Some(now_ms() + 3_600_000),
                    blocked: false,
                    detail: None,
                }],
                error: None,
                refreshable: false,
                complete: false,
            },
        },
    )
    .await
    .unwrap();
    let read = corra_hub::tools::call(
        &hub,
        machine,
        thread,
        "t1",
        "usage.limits",
        serde_json::json!({}),
    )
    .await
    .unwrap();
    assert_eq!(read[0]["windows"][0]["used_pct"], 34.0, "{read}");
}

fn started_with(thread: ThreadId, turn: &str, seq: i64, s: &str) -> RunnerMsg {
    RunnerMsg::Event {
        thread,
        seq,
        ts: now_ms(),
        event: Event::TurnStarted {
            turn: turn.into(),
            input: text(s),
            settings: AgentSettings::default(),
            cause: None,
        },
    }
}

async fn who_said(hub: &HubRef, thread: ThreadId, words: &str) -> Vec<Speaker> {
    let found = hub.search(words.into()).await.unwrap();
    let of = found.threads.iter().find(|t| t.thread == thread);
    of.map_or_else(Vec::new, |t| t.hits.iter().map(|h| h.who).collect())
}

#[tokio::test]
async fn search_tells_what_another_thread_sent_from_what_the_user_did() {
    for (through, who) in [
        (Through::App, Speaker::User),
        (Through::ThreadsSend, Speaker::Thread),
    ] {
        for (queue, now) in [(false, false), (true, false), (true, true)] {
            let dir = tempfile::tempdir().unwrap();
            let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
            hub.send(thread, text("hello"), None, false).await.unwrap();
            let first = delivery_of(&got(&mut rx).await).expect("no delivery id");
            report(&hub, machine, turn_event(thread, &first, 1, None)).await;
            let queued = send_via(&hub, thread, "count the pelicans", queue, through).await;
            assert_eq!(queued, queue);
            if now {
                let item = hub.queued(thread).await[0].id.clone();
                let call = corra_proto::app::AppCall::Unqueue {
                    thread,
                    item,
                    send: true,
                };
                corra_hub::calls::exec_call(&hub, call).await.unwrap();
            } else {
                let done = turn_event(thread, &first, 2, Some(TurnOutcome::Completed));
                report(&hub, machine, done).await;
            }
            let turn = delivery_of(&got(&mut rx).await).expect("no delivery id");
            let read_mid_turn = RunnerMsg::Event {
                thread,
                seq: 3,
                ts: now_ms(),
                event: Event::ItemCompleted {
                    turn: first.clone(),
                    item: Item {
                        id: format!("{turn}:input"),
                        parent: None,
                        body: ItemBody::UserMessage {
                            content: text("count the pelicans"),
                        },
                    },
                },
            };
            report(&hub, machine, read_mid_turn).await;
            let what = format!("queued: {queue}, sent now: {now}");
            assert_eq!(who_said(&hub, thread, "pelicans").await, [who], "{what}");
            let own = started_with(thread, &turn, 4, "count the pelicans");
            report(&hub, machine, own).await;
            assert_eq!(
                who_said(&hub, thread, "pelicans").await,
                [who],
                "{what}, in its own turn"
            );
        }
    }
}

#[tokio::test]
async fn a_fork_and_a_rewind_keep_who_sent_each_message() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    let t = hub.db().thread(thread).await.unwrap().unwrap();
    hub.db().set_started_by(thread, thread).await.unwrap();
    hub.start_thread(&t, text("count the pelicans"), None)
        .await
        .unwrap();
    let first = delivery_of(&got(&mut rx).await).expect("no delivery id");
    report(
        &hub,
        machine,
        started_with(thread, &first, 1, "count the pelicans"),
    )
    .await;
    let done = turn_event(thread, &first, 2, Some(TurnOutcome::Completed));
    report(&hub, machine, done).await;
    hub.send(thread, text("the pelicans again"), None, false)
        .await
        .unwrap();
    let second = delivery_of(&got(&mut rx).await).expect("no delivery id");
    report(
        &hub,
        machine,
        started_with(thread, &second, 3, "the pelicans again"),
    )
    .await;

    let fork = Thread {
        id: new_id(),
        session_id: None,
        started_by: None,
        ..t.clone()
    };
    hub.db().insert_thread(&fork).await.unwrap();
    hub.db().copy_events(thread, fork.id, 9).await.unwrap();
    hub.index_messages().await.unwrap();
    for id in [thread, fork.id] {
        assert_eq!(
            who_said(&hub, id, "count pelicans").await[0],
            Speaker::Thread
        );
        assert_eq!(who_said(&hub, id, "pelicans again").await[0], Speaker::User);
    }

    hub.db().delete_events_after(thread, 0).await.unwrap();
    report(
        &hub,
        machine,
        turn_event(thread, &second, 4, Some(TurnOutcome::Completed)),
    )
    .await;
    hub.send(thread, text("feed the pelicans"), None, false)
        .await
        .unwrap();
    let own = delivery_of(&got(&mut rx).await).expect("no delivery id");
    report(
        &hub,
        machine,
        started_with(thread, &own, 5, "feed the pelicans"),
    )
    .await;
    assert_eq!(
        who_said(&hub, thread, "feed pelicans").await,
        [Speaker::User]
    );
}

#[tokio::test(start_paused = true)]
async fn a_message_and_a_rewind_wait_for_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    for (turn, seq) in [("a", 1), ("b", 3)] {
        report(&hub, machine, started_with(thread, turn, seq, turn)).await;
        let done = turn_event(thread, turn, seq + 1, Some(TurnOutcome::Completed));
        report(&hub, machine, done).await;
    }

    let rewinding = tokio::spawn({
        let hub = hub.clone();
        async move { hub.rewind_thread(thread, "b".into()).await }
    });
    let mut sending = None;
    let delivery = loop {
        let msg = got(&mut rx).await;
        let HubMsg::Request { id, .. } = msg else {
            break delivery_of(&msg).expect("not a message");
        };
        if sending.is_none() {
            let hub = hub.clone();
            sending = Some(tokio::spawn(async move {
                hub.send(thread, text("on another way"), None, false).await
            }));
            let early = tokio::time::timeout(Duration::from_secs(1), rx.recv()).await;
            assert!(early.is_err(), "sent in the middle of a rewind");
        }
        hub.resolve_pending(machine, id, Ok(serde_json::json!({})));
    };
    rewinding.await.unwrap().unwrap();
    sending.unwrap().await.unwrap().unwrap();

    let refused = hub.rewind_thread(thread, "a".into()).await.unwrap_err();
    assert_eq!(refused.to_string(), "stop the agent first");

    let own = started_with(thread, &delivery, 5, "on another way");
    report(&hub, machine, own).await;
    let turns: Vec<String> = hub
        .db()
        .turn_marks(thread)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| {
            let Event::TurnStarted { turn, .. } = e.event else {
                return None;
            };
            Some(turn)
        })
        .collect();
    assert_eq!(turns, ["a".to_string(), delivery]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thread_deleted_while_its_runner_reports_leaves_nothing_working() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, first, machine) = setup(dir.path()).await;
    let _rx = connect(&hub, machine, &[first]).await;
    let row = hub.db().thread(first).await.unwrap().unwrap();
    for _ in 0..40 {
        let t = Thread {
            id: new_id(),
            ..row.clone()
        };
        hub.db().insert_thread(&t).await.unwrap();
        let reporting = tokio::spawn({
            let hub = hub.clone();
            async move {
                for commands in 1..20 {
                    let status = serde_json::json!({ "kind": "status", "commands": commands });
                    let said = RunnerMsg::Status {
                        thread: t.id,
                        status,
                    };
                    report(&hub, machine, said).await;
                }
            }
        });
        hub.remove_thread(t.id).await.unwrap();
        reporting.await.unwrap();
        assert_eq!(hub.background(t.id), Default::default());
        let shown = hub.live_status(t.id).await.unwrap();
        assert!(shown.get("commands").is_none(), "{shown}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_going_out_as_its_thread_is_deleted_leaves_no_agent() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, first, machine) = setup(dir.path()).await;
    let mut rx = connect(&hub, machine, &[first]).await;
    let row = hub.db().thread(first).await.unwrap().unwrap();
    for turn in 0..400 {
        let t = Thread {
            id: new_id(),
            status: ThreadStatus::Idle,
            hidden_at: Some(1),
            ..row.clone()
        };
        hub.db().insert_thread(&t).await.unwrap();
        let sending = tokio::spawn({
            let hub = hub.clone();
            async move { hub.send(t.id, text("hello"), None, false).await }
        });
        for _ in 0..turn {
            tokio::task::yield_now().await;
        }
        hub.delete_thread(t.id).await.unwrap();
        sending.await.unwrap().ok();
        while hub.delivering(t.id).await {
            tokio::task::yield_now().await;
        }
    }
    let mut running = std::collections::HashSet::new();
    while let Ok(msg) = rx.try_recv() {
        if let HubMsg::Prompt { spec, .. } = msg {
            running.insert(spec.thread);
        } else if let HubMsg::Stop { thread } = msg {
            running.remove(&thread);
        }
    }
    assert_eq!(running.len(), 0, "agents of deleted threads still run");
}

async fn settle(hub: &HubRef, thread: ThreadId) {
    let change = corra_hub::hub::ThreadChange {
        settled: Some(true),
        ..Default::default()
    };
    hub.change_thread(thread, change).await.unwrap();
}

async fn status_of(hub: &HubRef, thread: ThreadId) -> ThreadStatus {
    hub.db().thread(thread).await.unwrap().unwrap().status
}

#[tokio::test]
async fn a_thread_settled_before_its_message_goes_again_is_idle() {
    for picked_up in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (hub, thread, machine) = setup(dir.path()).await;
        hub.set_thread_status(thread, ThreadStatus::Starting)
            .await
            .unwrap();
        crate::db_file(dir.path())
            .execute(
                "INSERT INTO deliveries (id, thread, input, at) VALUES ('left', ?1, '[]', ?2)",
                rusqlite::params![thread.to_string(), now_ms()],
            )
            .unwrap();
        if picked_up {
            hub.redeliver_to(machine).await;
        }
        settle(&hub, thread).await;
        while hub.delivering(thread).await {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            status_of(&hub, thread).await,
            ThreadStatus::Idle,
            "{picked_up}"
        );
    }
}

#[tokio::test]
async fn a_message_left_by_a_restart_goes_even_if_its_thread_got_a_machine_since() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    let mut rx = connect(&hub, machine, &[thread]).await;
    let input = serde_json::to_string(&text("hello")).unwrap();
    crate::db_file(dir.path())
        .execute(
            "INSERT INTO deliveries (id, thread, input, at) VALUES ('left', ?1, ?2, ?3)",
            rusqlite::params![thread.to_string(), input, now_ms()],
        )
        .unwrap();
    hub.redeliver_left().await;
    assert_eq!(delivery_of(&got(&mut rx).await).as_deref(), Some("left"));
}

#[tokio::test]
async fn a_thread_with_an_open_question_waits_whatever_its_runner_says() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, _rx) = idle_and_connected(dir.path()).await;
    report(&hub, machine, turn_event(thread, "a", 1, None)).await;
    report(&hub, machine, asks(thread, "a", 2, "q")).await;
    report(&hub, machine, status(thread, ThreadStatus::Running)).await;
    assert_eq!(status_of(&hub, thread).await, ThreadStatus::Waiting);
}

#[tokio::test]
async fn an_app_that_opens_a_fork_early_is_told_to_load_its_history() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, _rx) = idle_and_connected(dir.path()).await;
    hub.db()
        .modify_thread(thread, |t| {
            t.session_id = Some("s1".into());
            true
        })
        .await
        .unwrap();
    report(&hub, machine, turn_event(thread, "a", 1, None)).await;
    let done = turn_event(thread, "a", 2, Some(TurnOutcome::Completed));
    report(&hub, machine, done).await;
    let mut apps = hub.subscribe();
    let fork = hub.fork_thread(thread, None).await.unwrap().id;
    let told = std::iter::from_fn(|| apps.try_recv().ok())
        .any(|out| matches!(&*out, Outbound::All(HubToApp::Reset { thread }) if *thread == fork));
    assert!(told, "an app that opened the fork at once shows no history");
}

fn stop_of(turn: &str, stop: &str) -> corra_hub::hub::Press {
    corra_hub::hub::Press {
        turn: Some(turn.into()),
        stop: Some(stop.into()),
    }
}

fn words(back: &[Queued]) -> Vec<&[InputPart]> {
    back.iter().map(|q| &q.input[..]).collect()
}

#[tokio::test]
async fn a_late_stop_for_a_turn_that_ended_stops_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    report(&hub, machine, turn_event(thread, "a", 1, None)).await;
    let done = turn_event(thread, "a", 2, Some(TurnOutcome::Completed));
    report(&hub, machine, done).await;
    report(&hub, machine, turn_event(thread, "b", 3, None)).await;
    assert!(queued(&hub, thread, "next").await);

    let late = hub.press_stop(thread, stop_of("a", "s1")).await.unwrap();
    assert!(late.is_empty());
    assert_eq!(hub.queued(thread).await.len(), 1);
    assert!(rx.try_recv().is_err(), "the runner was told to stop");

    let back = hub.press_stop(thread, stop_of("b", "s2")).await.unwrap();
    assert_eq!(words(&back), [text("next")]);
    let HubMsg::Interrupt { turn, .. } = got(&mut rx).await else {
        panic!("the running turn wasn't stopped");
    };
    assert_eq!(turn.as_deref(), Some("b"));
}

#[tokio::test]
async fn a_stop_takes_back_a_message_on_its_way_by_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, _, mut rx) = idle_and_connected(dir.path()).await;
    let id = new_id().to_string();
    hub.send_once(thread, text("first"), None, false, Some(id.clone()))
        .await
        .unwrap();
    assert_eq!(delivery_of(&got(&mut rx).await).as_deref(), Some(&id[..]));
    hub.press_stop(thread, stop_of(&id, "s1")).await.unwrap();
    let HubMsg::Interrupt { turn, .. } = got(&mut rx).await else {
        panic!("the message wasn't stopped");
    };
    assert_eq!(turn.as_deref(), Some(&id[..]));
}

#[tokio::test]
async fn what_a_stop_took_back_is_kept_until_the_app_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    report(&hub, machine, turn_event(thread, "a", 1, None)).await;
    for words in ["one", "two"] {
        assert!(queued(&hub, thread, words).await);
    }
    let press = stop_of("a", "s1");
    let back = hub.press_stop(thread, press.clone()).await.unwrap();
    assert_eq!(words(&back), [text("one"), text("two")]);
    got(&mut rx).await;
    assert!(queued(&hub, thread, "after").await);

    let again = hub.press_stop(thread, press.clone()).await.unwrap();
    assert_eq!(again, back);
    assert!(rx.try_recv().is_err(), "a repeated stop stopped again");
    assert_eq!(hub.queued(thread).await.len(), 1);
    drop(hub);

    let hub = open(dir.path()).await;
    let again = hub.press_stop(thread, press.clone()).await.unwrap();
    assert_eq!(again, back);
    let now = now_ms();
    assert!(hub.left_behind(thread, now).await.unwrap().is_empty());
    let left = hub.left_behind(thread, now + 61_000).await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!((&left[0].stop[..], &left[0].messages), ("s1", &back));

    hub.took_back(thread, "s1".into()).await.unwrap();
    assert!(
        hub.left_behind(thread, now + 61_000)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(hub.press_stop(thread, press).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_message_to_a_machine_without_the_agent_ends_the_turn_left_open() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, rx) = idle_and_connected(dir.path()).await;
    let project = hub.db().thread(thread).await.unwrap().unwrap().project;
    report(&hub, machine, turn_event(thread, "a", 1, None)).await;
    report(&hub, machine, asks(thread, "a", 2, "q")).await;
    hub.set_thread_status(thread, ThreadStatus::Error)
        .await
        .unwrap();
    drop(rx);
    let mut rx = connect(&hub, machine, &[]).await;
    hub.mark_prepared(machine, project);
    hub.send(thread, text("go on"), None, false).await.unwrap();
    assert!(delivery_of(&got(&mut rx).await).is_some());
    assert_eq!(hub.db().open_turn(thread).await.unwrap(), None);
    assert!(hub.db().open_requests(thread).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_hub_that_dies_as_a_turn_ends_tells_who_waits_for_it_once_it_is_back() {
    for waits in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (hub, thread, machine, _rx) = idle_and_connected(dir.path()).await;
        let boss = Thread {
            id: new_id(),
            ..hub.db().thread(thread).await.unwrap().unwrap()
        };
        hub.db().insert_thread(&boss).await.unwrap();
        if waits {
            hub.wait_on(boss.id, vec![thread]).await.unwrap();
        } else {
            hub.set_follower(thread, Some(boss.id)).await;
        }
        report(&hub, machine, turn_event(thread, "a", 1, None)).await;
        let c = crate::db_file(dir.path());
        c.execute_batch("CREATE TRIGGER dies BEFORE INSERT ON hub_notes BEGIN SELECT RAISE(ABORT, 'gone'); END;")
            .unwrap();
        let done = turn_event(thread, "a", 2, Some(TurnOutcome::Completed));
        report(&hub, machine, done).await;
        c.execute_batch("DROP TRIGGER dies").unwrap();
        drop(hub);

        for restart in 1..=2 {
            let hub = open(dir.path()).await;
            let kept = |what: &str| -> Vec<String> {
                c.prepare(what)
                    .unwrap()
                    .query_map([], |r| r.get(0))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap()
            };
            while kept("SELECT text FROM hub_notes WHERE state = 'sent'").is_empty() {
                tokio::task::yield_now().await;
            }
            let told = kept("SELECT thread || ' ' || text FROM hub_notes");
            assert_eq!(told.len(), 1, "restart {restart}, waits: {waits}: {told:?}");
            assert!(told[0].starts_with(&boss.id.to_string()), "{told:?}");
            assert!(told[0].contains("finished its turn"), "{told:?}");
            assert!(kept("SELECT thread FROM untold").is_empty());
            drop(hub);
        }
    }
}

#[tokio::test]
async fn a_queue_goes_once_the_runner_says_a_thread_whose_send_failed_is_idle() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine, mut rx) = idle_and_connected(dir.path()).await;
    hub.send(thread, text("fails"), None, false).await.unwrap();
    got(&mut rx).await;
    assert!(queued(&hub, thread, "next").await);
    crate::db_file(dir.path())
        .execute("DELETE FROM deliveries", [])
        .unwrap();
    hub.set_thread_status(thread, ThreadStatus::Error)
        .await
        .unwrap();
    report(&hub, machine, status(thread, ThreadStatus::Idle)).await;
    let next = got(&mut rx).await;
    assert!(matches!(&next, HubMsg::Prompt { input, .. } if *input == text("next")));
}

#[tokio::test]
async fn a_thread_whose_starter_is_deleted_tells_apps_and_copies_it_has_none() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, starter, _) = setup(dir.path()).await;
    let row = hub.db().thread(starter).await.unwrap().unwrap();
    let started = Thread {
        id: new_id(),
        started_by: Some(starter),
        ..row
    };
    hub.db().insert_thread(&started).await.unwrap();
    let before = hub.db().latest_change().await.unwrap();
    let mut apps = hub.subscribe();
    hub.remove_thread(starter).await.unwrap();

    let told = std::iter::from_fn(|| apps.try_recv().ok()).any(|out| {
        matches!(&*out, Outbound::All(HubToApp::Thread { thread }) if thread.id == started.id && thread.started_by.is_none())
    });
    assert!(told, "apps still show who started it");
    let noted: i64 = crate::db_file(dir.path())
        .query_row(
            "SELECT n FROM changes WHERE kind = 'thread' AND id = ?1",
            [started.id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(noted > before, "a laptop's copy never hears of it");
}

#[tokio::test]
async fn an_event_saved_only_in_part_is_taken_whole_when_the_runner_sends_it_again() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = RunnerMsg::Event {
        thread,
        seq: 1,
        ts: now_ms(),
        event: Event::Session {
            session_id: "0192e3a4-0000-7000-8000-000000000001".into(),
            model: None,
            cwd: "/work".into(),
            tools: vec![],
            slash_commands: vec![],
            permission_mode: None,
            models: vec![],
            efforts: vec![],
            modes: vec![],
            harness: None,
            version: None,
        },
    };
    let side = crate::db_file(dir.path());
    side.execute_batch(
        "CREATE TRIGGER full BEFORE UPDATE OF session_id ON threads WHEN new.session_id IS NOT NULL
         BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;",
    )
    .unwrap();
    assert!(
        hub.from_runner(machine, &tx, session.clone())
            .await
            .is_err()
    );
    side.execute_batch("DROP TRIGGER full").unwrap();
    hub.from_runner(machine, &tx, session).await.unwrap();
    assert_eq!(
        hub.db().thread(thread).await.unwrap().unwrap().session_id,
        Some("0192e3a4-0000-7000-8000-000000000001".into())
    );
}
