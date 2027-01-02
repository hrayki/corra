use std::time::Duration;

use corra_hub::hub::HubRef;
use corra_proto::*;

fn text(s: &str) -> Vec<InputPart> {
    vec![InputPart::Text { text: s.into() }]
}

async fn setup(dir: &std::path::Path) -> (HubRef, ThreadId) {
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
    (hub, t.id)
}

async fn turn(hub: &HubRef, thread: ThreadId, id: &str, outcome: Option<TurnOutcome>) {
    let event = match outcome {
        None => Event::TurnStarted {
            turn: id.into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
        Some(outcome) => Event::TurnCompleted {
            turn: id.into(),
            outcome,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        },
    };
    hub.append(thread, None, now_ms(), event).await.unwrap();
}

async fn status(hub: &HubRef, thread: ThreadId) -> ThreadStatus {
    hub.db().thread(thread).await.unwrap().unwrap().status
}

fn ask(hub: &HubRef, thread: ThreadId, turn: &str) -> tokio::task::JoinHandle<Option<String>> {
    let (hub, turn) = (hub.clone(), turn.to_string());
    tokio::spawn(async move { hub.ask_secret(thread, &turn, "KEY", "why").await.unwrap() })
}

async fn open(hub: &HubRef, thread: ThreadId, n: usize) -> Vec<String> {
    async fn ids(hub: &HubRef, thread: ThreadId) -> Vec<String> {
        hub.db()
            .open_requests(thread)
            .await
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.event {
                Event::Request { id, .. } => Some(id),
                _ => None,
            })
            .collect()
    }
    crate::until(hub, "the requests opening", move || async move {
        ids(hub, thread).await.len() >= n && status(hub, thread).await == ThreadStatus::Waiting
    })
    .await;
    ids(hub, thread).await
}

fn no() -> RequestResponse {
    RequestResponse::Deny { message: None }
}

async fn error_notices(hub: &HubRef, thread: ThreadId) -> usize {
    let events = hub.db().events_after(thread, 0, 1000).await.unwrap();
    let errors = events.iter().filter(|e| {
        matches!(
            e.event,
            Event::Notice {
                level: NoticeLevel::Error,
                ..
            }
        )
    });
    errors.count()
}

#[tokio::test(start_paused = true)]
async fn an_answer_after_its_turn_ended_leaves_the_thread_idle_and_sends_what_waited() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    turn(&hub, thread, "a", None).await;
    turn(&hub, thread, "a", Some(TurnOutcome::Completed)).await;

    let asking = ask(&hub, thread, "a");
    let id = open(&hub, thread, 1).await.remove(0);
    assert_eq!(status(&hub, thread).await, ThreadStatus::Waiting);
    hub.send(thread, text("next"), None, true).await.unwrap();
    assert_eq!(hub.queued(thread).await.len(), 1);

    hub.respond(thread, id, no()).await.unwrap();
    assert_eq!(asking.await.unwrap(), None);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(
        error_notices(&hub, thread).await,
        1,
        "the queue didn't move"
    );
    assert!(hub.queued(thread).await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_answer_after_a_failed_turn_shows_the_error_and_keeps_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    turn(&hub, thread, "a", None).await;
    turn(&hub, thread, "a", Some(TurnOutcome::Failed)).await;

    let _asking = ask(&hub, thread, "a");
    let id = open(&hub, thread, 1).await.remove(0);
    hub.send(thread, text("next"), None, true).await.unwrap();
    hub.respond(thread, id, no()).await.unwrap();
    assert_eq!(status(&hub, thread).await, ThreadStatus::Error);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(error_notices(&hub, thread).await, 0);
    assert_eq!(hub.queued(thread).await.len(), 1);
}

#[tokio::test]
async fn an_answer_mid_turn_shows_running_unless_another_request_still_waits() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    turn(&hub, thread, "a", None).await;
    let _one = ask(&hub, thread, "a");
    let _two = ask(&hub, thread, "a");
    let ids = open(&hub, thread, 2).await;

    hub.respond(thread, ids[0].clone(), no()).await.unwrap();
    assert_eq!(status(&hub, thread).await, ThreadStatus::Waiting);
    hub.respond(thread, ids[1].clone(), no()).await.unwrap();
    assert_eq!(status(&hub, thread).await, ThreadStatus::Running);
}

#[tokio::test]
async fn stopping_a_turn_cancels_its_secret_requests() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    turn(&hub, thread, "a", None).await;
    let secret = ask(&hub, thread, "a");
    open(&hub, thread, 1).await;

    turn(&hub, thread, "a", Some(TurnOutcome::Interrupted)).await;
    let given = tokio::time::timeout(Duration::from_secs(2), secret);
    assert_eq!(given.await.expect("it still waits").unwrap(), None);
    assert!(hub.db().open_requests(thread).await.unwrap().is_empty());
    assert_eq!(status(&hub, thread).await, ThreadStatus::Idle);
}
