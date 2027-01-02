use std::time::Duration;

use corra_hub::hub::HubRef;
use corra_proto::runner::HubMsg;
use corra_proto::*;

fn text(s: &str) -> Vec<InputPart> {
    vec![InputPart::Text { text: s.into() }]
}

async fn setup(dir: &std::path::Path) -> (HubRef, ThreadId, MachineId) {
    let hub = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub;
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
    (hub, t.id, machine)
}

async fn connect(
    hub: &HubRef,
    machine: MachineId,
    live: &[ThreadId],
) -> tokio::sync::mpsc::UnboundedReceiver<HubMsg> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, live.iter().copied().collect())
        .await;
    rx
}

async fn started(hub: &HubRef, thread: ThreadId, turn: &str) {
    hub.append(
        thread,
        None,
        now_ms(),
        Event::TurnStarted {
            turn: turn.into(),
            input: text("go"),
            settings: AgentSettings::default(),
            cause: None,
        },
    )
    .await
    .unwrap();
}

async fn status(hub: &HubRef, thread: ThreadId) -> ThreadStatus {
    hub.db().thread(thread).await.unwrap().unwrap().status
}

fn later() -> i64 {
    now_ms() + 120_000
}

async fn last_outcome(hub: &HubRef, thread: ThreadId) -> Option<TurnOutcome> {
    hub.db().last_outcome(thread).await.unwrap()
}

async fn notices(hub: &HubRef, thread: ThreadId) -> usize {
    hub.db()
        .events_after(thread, 0, 1000)
        .await
        .unwrap()
        .iter()
        .filter(|e| matches!(e.event, Event::Notice { .. }))
        .count()
}

#[tokio::test]
async fn a_turn_whose_session_is_gone_is_ended_once_it_has_been_quiet_a_minute() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    let _rx = connect(&hub, machine, &[]).await;
    started(&hub, thread, "a").await;

    hub.settle_strays(now_ms()).await.unwrap();
    assert_eq!(
        status(&hub, thread).await,
        ThreadStatus::Running,
        "ended too soon"
    );

    hub.settle_strays(later()).await.unwrap();
    assert_eq!(status(&hub, thread).await, ThreadStatus::Idle);
    assert_eq!(
        last_outcome(&hub, thread).await,
        Some(TurnOutcome::Interrupted)
    );
    assert_eq!(notices(&hub, thread).await, 1);
}

#[tokio::test]
async fn a_live_session_keeps_its_turn_however_quiet() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    let _rx = connect(&hub, machine, &[thread]).await;
    started(&hub, thread, "a").await;
    hub.settle_strays(later()).await.unwrap();
    assert_eq!(status(&hub, thread).await, ThreadStatus::Running);
    assert!(hub.db().open_turn(thread).await.unwrap().is_some());
}

#[tokio::test]
async fn a_push_waiting_between_turns_keeps_the_thread_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    let _rx = connect(&hub, machine, &[]).await;
    started(&hub, thread, "a").await;
    hub.append(
        thread,
        None,
        now_ms(),
        Event::TurnCompleted {
            turn: "a".into(),
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        },
    )
    .await
    .unwrap();
    let asking = {
        let hub = hub.clone();
        tokio::spawn(async move {
            hub.ask_secret(thread, "a", "API_KEY", "to deploy")
                .await
                .unwrap()
        })
    };
    let h = &hub;
    crate::until(&hub, "the thread waiting", move || async move {
        status(h, thread).await == ThreadStatus::Waiting
    })
    .await;

    hub.settle_strays(later()).await.unwrap();
    hub.runner_status(thread, ThreadStatus::Idle).await.unwrap();
    assert_eq!(status(&hub, thread).await, ThreadStatus::Waiting);
    assert_eq!(hub.db().open_requests(thread).await.unwrap().len(), 1);
    assert!(!asking.is_finished());
    assert_eq!(notices(&hub, thread).await, 0);
}

#[tokio::test]
async fn a_runner_that_says_idle_ends_a_turn_the_hub_still_shows_open() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    let _rx = connect(&hub, machine, &[thread]).await;
    started(&hub, thread, "a").await;
    hub.append(
        thread,
        Some(1),
        now_ms(),
        Event::Request {
            id: "perm-1".into(),
            turn: "a".into(),
            request: AgentRequest::ToolApproval {
                tool: "Bash".into(),
                input: serde_json::json!({}),
                reason: None,
                tool_call: None,
                for_session: false,
            },
        },
    )
    .await
    .unwrap();
    hub.runner_status(thread, ThreadStatus::Idle).await.unwrap();
    assert_eq!(status(&hub, thread).await, ThreadStatus::Idle);
    assert!(hub.db().open_turn(thread).await.unwrap().is_none());
    assert!(hub.db().open_requests(thread).await.unwrap().is_empty());
    assert_eq!(notices(&hub, thread).await, 1);
}

#[tokio::test]
async fn an_idle_thread_with_a_queue_sends_the_next_message() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    let mut rx = connect(&hub, machine, &[thread]).await;
    started(&hub, thread, "a").await;
    hub.send(thread, text("waiting"), None, true).await.unwrap();
    hub.set_thread_status(thread, ThreadStatus::Idle)
        .await
        .unwrap();

    hub.settle_strays(later()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("nothing went to the machine")
        .unwrap();
    assert!(hub.queued(thread).await.is_empty());
}

#[tokio::test]
async fn a_thread_left_starting_with_nothing_on_the_way_goes_idle() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, _machine) = setup(dir.path()).await;
    hub.set_thread_status(thread, ThreadStatus::Starting)
        .await
        .unwrap();
    hub.settle_strays(later()).await.unwrap();
    assert_eq!(status(&hub, thread).await, ThreadStatus::Idle);
}

#[tokio::test]
async fn a_turn_on_a_paired_computer_outlives_a_hub_that_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    started(&hub, thread, "a").await;
    let request = Event::Request {
        id: "perm-1".into(),
        turn: "a".into(),
        request: AgentRequest::ToolApproval {
            tool: "Bash".into(),
            input: serde_json::json!({}),
            reason: None,
            tool_call: None,
            for_session: false,
        },
    };
    hub.append(thread, Some(1), now_ms(), request)
        .await
        .unwrap();
    hub.db().claim_phone(thread).await.unwrap().unwrap();

    hub.settle_strays(later()).await.unwrap();
    assert_eq!(hub.db().phone_holder().await.unwrap(), (None, false));
    assert_eq!(status(&hub, thread).await, ThreadStatus::Waiting);
    let mut rx = connect(&hub, machine, &[thread]).await;
    hub.respond(
        thread,
        "perm-1".into(),
        RequestResponse::Allow { always: false },
    )
    .await
    .unwrap();
    assert!(matches!(
        rx.recv().await,
        Some(HubMsg::Respond { request, .. }) if request == "perm-1"
    ));
    assert_eq!(notices(&hub, thread).await, 0);
}

#[tokio::test]
async fn a_turn_on_a_removed_computer_is_ended() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    started(&hub, thread, "a").await;
    hub.db()
        .move_machine(machine, MachineStatus::Destroyed)
        .await
        .unwrap();
    hub.settle_strays(later()).await.unwrap();
    assert_eq!(status(&hub, thread).await, ThreadStatus::Idle);
}
