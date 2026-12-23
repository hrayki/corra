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
        nested: false,
        worktree: None,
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

async fn waiting(hub: &HubRef, thread: ThreadId) -> Vec<String> {
    hub.queued(thread)
        .await
        .into_iter()
        .map(|q| match &q.input[0] {
            InputPart::Text { text } => text.clone(),
            _ => String::new(),
        })
        .collect()
}

async fn sent_notices(hub: &HubRef, thread: ThreadId) -> usize {
    hub.db()
        .events_after(thread, 0, 1000)
        .await
        .unwrap()
        .iter()
        .filter(
            |e| matches!(&e.event, Event::Notice { text, .. } if text.starts_with("Couldn't send")),
        )
        .count()
}

async fn settled<F, Fut>(hub: &HubRef, thread: ThreadId, mut count: F) -> usize
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = usize>,
{
    let mut last = count().await;
    let mut stable = 0usize;
    for _ in 0..10_000 {
        tokio::task::yield_now().await;
        let now = count().await;
        if now != last {
            last = now;
            stable = 0;
            continue;
        }
        if hub.delivering(thread).await {
            stable = 0;
            continue;
        }
        stable += 1;
        if stable >= 50 {
            return now;
        }
    }
    last
}

async fn tried_to_send(hub: &HubRef, thread: ThreadId) -> usize {
    let hub = hub.clone();
    settled(&hub.clone(), thread, move || {
        let hub = hub.clone();
        async move { sent_notices(&hub, thread).await }
    })
    .await
}

#[tokio::test(start_paused = true)]
async fn queued_messages_wait_for_the_turn_to_end_and_go_one_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;

    hub.send(thread, text("while idle"), None, true)
        .await
        .unwrap();
    assert!(waiting(&hub, thread).await.is_empty(), "queued while idle");
    assert_eq!(tried_to_send(&hub, thread).await, 1);

    turn(&hub, thread, "a", None).await;
    hub.send(thread, text("first"), None, true).await.unwrap();
    hub.send(thread, text("second"), None, true).await.unwrap();
    hub.send(thread, text("third"), None, true).await.unwrap();
    assert_eq!(waiting(&hub, thread).await, ["first", "second", "third"]);
    assert_eq!(tried_to_send(&hub, thread).await, 1, "sent mid-turn");

    let second = hub.queued(thread).await[1].id.clone();
    assert!(hub.unqueue(thread, &second).await.unwrap().is_some());
    assert!(hub.unqueue(thread, &second).await.unwrap().is_none());

    turn(&hub, thread, "a", Some(TurnOutcome::Completed)).await;
    assert_eq!(waiting(&hub, thread).await, ["third"]);
    assert_eq!(tried_to_send(&hub, thread).await, 2);

    turn(&hub, thread, "b", None).await;
    turn(&hub, thread, "b", Some(TurnOutcome::Interrupted)).await;
    assert!(waiting(&hub, thread).await.is_empty(), "kept after a stop");
    assert_eq!(tried_to_send(&hub, thread).await, 3);
}

#[tokio::test(start_paused = true)]
async fn a_failed_turn_holds_the_queue_until_a_turn_completes() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;

    turn(&hub, thread, "a", None).await;
    hub.send(thread, text("first"), None, true).await.unwrap();
    hub.send(thread, text("second"), None, true).await.unwrap();
    turn(&hub, thread, "a", Some(TurnOutcome::Failed)).await;
    assert_eq!(waiting(&hub, thread).await, ["first", "second"]);
    assert_eq!(tried_to_send(&hub, thread).await, 0, "sent after a failure");

    turn(&hub, thread, "b", None).await;
    turn(&hub, thread, "b", Some(TurnOutcome::Completed)).await;
    assert_eq!(waiting(&hub, thread).await, ["second"]);
    assert_eq!(tried_to_send(&hub, thread).await, 1);
}

#[tokio::test(start_paused = true)]
async fn a_stop_hands_the_queue_back_and_nothing_is_sent_after_it() {
    use corra_proto::runner::HubMsg;
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    let machine = new_id();
    let mut t = hub.db().thread(thread).await.unwrap().unwrap();
    t.machine = Some(machine);
    let row = t.clone();
    hub.db()
        .modify_thread(t.id, move |t| {
            *t = row;
            true
        })
        .await
        .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, Default::default()).await;

    turn(&hub, thread, "a", None).await;
    hub.send(thread, text("first"), None, true).await.unwrap();
    hub.send(thread, text("second"), None, true).await.unwrap();
    let unsent = hub.interrupt(thread).await.unwrap();
    assert_eq!(
        unsent.iter().map(|q| q.input.clone()).collect::<Vec<_>>(),
        [text("first"), text("second")]
    );
    assert!(matches!(rx.try_recv(), Ok(HubMsg::Interrupt { .. })));
    assert!(waiting(&hub, thread).await.is_empty());

    turn(&hub, thread, "a", Some(TurnOutcome::Interrupted)).await;
    for i in 0..5000 {
        if !hub.delivering(thread).await {
            break;
        }
        assert!(i < 4999, "delivery stayed in flight after stop");
        tokio::task::yield_now().await;
    }
    assert!(rx.try_recv().is_err(), "something was sent after the stop");
}

#[tokio::test(start_paused = true)]
async fn a_queued_message_that_cannot_be_sent_now_stays_in_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    turn(&hub, thread, "a", None).await;
    hub.send(thread, text("first"), None, true).await.unwrap();
    hub.send(thread, text("second"), None, true).await.unwrap();
    let first = hub.queued(thread).await[0].id.clone();
    let side = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
    side.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON deliveries BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;",
    )
    .unwrap();
    assert!(hub.send_queued_now(thread, &first).await.is_err());
    assert_eq!(waiting(&hub, thread).await, ["first", "second"]);

    side.execute_batch("DROP TRIGGER full").unwrap();
    assert!(hub.send_queued_now(thread, &first).await.unwrap());
    assert_eq!(waiting(&hub, thread).await, ["second"]);
    assert!(!hub.send_queued_now(thread, &first).await.unwrap());
    assert_eq!(tried_to_send(&hub, thread).await, 1);
}

#[tokio::test]
async fn a_queue_survives_a_hub_restart() {
    let dir = tempfile::tempdir().unwrap();
    let thread = {
        let (hub, thread) = setup(dir.path()).await;
        turn(&hub, thread, "a", None).await;
        hub.send(thread, text("later"), None, true).await.unwrap();
        thread
    };
    let hub = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub;
    assert_eq!(waiting(&hub, thread).await, ["later"]);
}

#[tokio::test(start_paused = true)]
async fn a_message_sent_twice_goes_once_and_a_lost_turn_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;

    turn(&hub, thread, "a", None).await;
    for _ in 0..3 {
        hub.send_once(thread, text("retry me"), None, true, Some("same-id".into()))
            .await
            .unwrap();
    }
    assert_eq!(waiting(&hub, thread).await, ["retry me"]);
    assert_eq!(hub.queued(thread).await[0].id, "same-id");

    hub.append(
        thread,
        None,
        now_ms(),
        Event::Request {
            id: "perm-1".into(),
            turn: "a".into(),
            request: AgentRequest::ToolApproval {
                tool: "Bash".into(),
                input: serde_json::json!({}),
                reason: None,
                tool_call: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(hub.close_open_turn(thread).await.unwrap());
    assert!(!hub.close_open_turn(thread).await.unwrap(), "closed twice");
    let events = hub.db().events_after(thread, 0, 100).await.unwrap();
    let resolved = events
        .iter()
        .position(|e| matches!(
            &e.event,
            Event::RequestResolved { id, response: RequestResponse::CANCELLED } if id == "perm-1"
        ))
        .expect("the request was left open");
    assert!(matches!(
        &events[resolved + 1].event,
        Event::TurnCompleted { turn, outcome: TurnOutcome::Interrupted, .. } if turn == "a"
    ));
    let status = hub.db().thread(thread).await.unwrap().unwrap().status;
    assert!(
        !matches!(status, ThreadStatus::Running | ThreadStatus::Waiting),
        "the lost turn left the thread {status:?}"
    );
    assert!(
        waiting(&hub, thread).await.is_empty(),
        "a lost turn kept the queue"
    );
    assert_eq!(tried_to_send(&hub, thread).await, 1);
}

async fn limited(hub: &HubRef, thread: ThreadId, id: &str, resets_at: i64) {
    turn(hub, thread, id, None).await;
    hub.append(
        thread,
        None,
        now_ms(),
        Event::TurnCompleted {
            turn: id.into(),
            outcome: TurnOutcome::Failed,
            usage: None,
            error: Some("You've hit your limit · resets 1pm (UTC)".into()),
            anchor: None,
            resets_at: Some(resets_at),
            summary: None,
            session_lost: false,
        },
    )
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_limit_continues_once_at_its_reset_then_the_queue_drains() {
    use corra_hub::schedule::{continue_limited, planned_continue};
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    let now = now_ms();
    let reset = now + 10 * 60 * 1000;

    turn(&hub, thread, "a", None).await;
    hub.send(thread, text("later"), None, true).await.unwrap();
    hub.append(
        thread,
        None,
        now_ms(),
        Event::TurnCompleted {
            turn: "a".into(),
            outcome: TurnOutcome::Failed,
            usage: None,
            error: Some("You've hit your limit".into()),
            anchor: None,
            resets_at: Some(reset),
            summary: None,
            session_lost: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(planned_continue(&hub, thread).await, Some(reset));
    assert_eq!(
        waiting(&hub, thread).await,
        ["later"],
        "a failed turn sent the queue"
    );

    continue_limited(&hub, reset).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        0,
        "continued before the reset"
    );
    continue_limited(&hub, reset + 61_000).await.unwrap();
    continue_limited(&hub, reset + 120_000).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        1,
        "continued other than once"
    );
    assert_eq!(planned_continue(&hub, thread).await, None);
    turn(&hub, thread, "b", None).await;
    turn(&hub, thread, "b", Some(TurnOutcome::Completed)).await;
    assert!(waiting(&hub, thread).await.is_empty());
    assert_eq!(
        tried_to_send(&hub, thread).await,
        2,
        "the queue didn't drain"
    );
}

async fn set_row(
    hub: &HubRef,
    thread: ThreadId,
    change: impl FnOnce(&mut Thread) + Send + 'static,
) {
    hub.db()
        .modify_thread(thread, move |t| {
            change(t);
            true
        })
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_limit_doesnt_continue_a_settled_trashed_waiting_or_resumed_thread_or_loop() {
    use corra_hub::schedule::{continue_limited, planned_continue};
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    let reset = now_ms() + 60_000;
    let later = reset + 61_000;

    limited(&hub, thread, "a", reset).await;
    turn(&hub, thread, "b", None).await;
    assert_eq!(
        planned_continue(&hub, thread).await,
        None,
        "a new turn kept the plan"
    );
    turn(&hub, thread, "b", Some(TurnOutcome::Completed)).await;

    limited(&hub, thread, "c", reset).await;
    hub.set_thread_status(thread, ThreadStatus::Waiting)
        .await
        .unwrap();
    continue_limited(&hub, later).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        0,
        "continued a thread waiting on me"
    );
    hub.set_thread_status(thread, ThreadStatus::Error)
        .await
        .unwrap();

    limited(&hub, thread, "d", reset).await;
    set_row(&hub, thread, |t| t.hidden_at = Some(now_ms())).await;
    continue_limited(&hub, later).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        0,
        "continued a trashed thread"
    );
    set_row(&hub, thread, |t| t.hidden_at = None).await;

    limited(&hub, thread, "s", reset).await;
    set_row(&hub, thread, |t| t.settled_at = Some(now_ms())).await;
    continue_limited(&hub, later).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        0,
        "continued a settled thread"
    );
    let t = hub.db().thread(thread).await.unwrap().unwrap();
    assert!(t.settled_at.is_some(), "reopened a settled thread");
    set_row(&hub, thread, |t| t.settled_at = None).await;

    limited(&hub, thread, "e", reset).await;
    continue_limited(&hub, later).await.unwrap();
    assert_eq!(tried_to_send(&hub, thread).await, 1);
    limited(&hub, thread, "f", reset).await;
    continue_limited(&hub, later).await.unwrap();
    assert_eq!(tried_to_send(&hub, thread).await, 2);
    limited(&hub, thread, "g", reset).await;
    assert_eq!(
        planned_continue(&hub, thread).await,
        None,
        "kept continuing into the limit"
    );
}

#[tokio::test(start_paused = true)]
async fn an_idle_thread_compacts_once_before_its_cache_expires() {
    use corra_hub::schedule::{compact_idle, note_cache_use};
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    let small = {
        let mut t = hub.db().thread(thread).await.unwrap().unwrap();
        t.id = new_id();
        hub.db().insert_thread(&t).await.unwrap();
        t.id
    };
    let minutes = |m: i64| now_ms() + m * 60 * 1000;
    hub.change_setting(corra_proto::app::SettingChange::CompactIdle(false))
        .await
        .unwrap();
    hub.change_setting(corra_proto::app::SettingChange::CompactOver(100_000))
        .await
        .unwrap();
    note_cache_use(&hub, thread, 150_000, now_ms()).await;
    note_cache_use(&hub, small, 90_000, now_ms()).await;
    compact_idle(&hub, minutes(52)).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        0,
        "compacted when disabled"
    );

    hub.change_setting(corra_proto::app::SettingChange::CompactIdle(true))
        .await
        .unwrap();
    hub.change_setting(corra_proto::app::SettingChange::CompactOver(100_000))
        .await
        .unwrap();
    compact_idle(&hub, minutes(30)).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        0,
        "compacted while the cache was fresh"
    );
    compact_idle(&hub, minutes(52)).await.unwrap();
    compact_idle(&hub, minutes(53)).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        1,
        "compacted other than once"
    );
    let told = hub
        .db()
        .events_after(thread, 0, 1000)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| matches!(&e.event, Event::Notice { text, .. } if text.contains("holds 150k tokens, over the 100k")))
        .count();
    assert_eq!(told, 1, "the thread doesn't say who compacted it and why");
    assert_eq!(
        tried_to_send(&hub, small).await,
        0,
        "compacted a small thread"
    );

    hub.set_thread_status(thread, ThreadStatus::Idle)
        .await
        .unwrap();
    note_cache_use(&hub, thread, 150_000, now_ms()).await;
    compact_idle(&hub, minutes(65)).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        1,
        "compacted after the cache expired"
    );

    hub.secrets()
        .set("anthropic.api_key", "sk-ant-test")
        .await
        .unwrap();
    let offline_machine = new_id();
    let mut t = hub.db().thread(thread).await.unwrap().unwrap();
    t.machine = Some(offline_machine);
    t.status = ThreadStatus::Idle;
    let row = t.clone();
    hub.db()
        .modify_thread(t.id, move |t| {
            *t = row;
            true
        })
        .await
        .unwrap();
    let t0 = now_ms();
    note_cache_use(&hub, thread, 150_000, t0).await;
    compact_idle(&hub, t0 + 180_000).await.unwrap();
    assert_eq!(tried_to_send(&hub, thread).await, 1, "compacted at 3m00s");
    compact_idle(&hub, t0 + 225_000).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        2,
        "didn't compact inside 5m TTL 3m30s..4m45s window"
    );
    assert!(hub.awake_only_to_compact(offline_machine));
    hub.send(thread, text("real prompt"), None, false)
        .await
        .unwrap();
    assert!(!hub.awake_only_to_compact(offline_machine));
}

#[tokio::test(start_paused = true)]
async fn a_thread_that_was_just_compacted_isnt_compacted_again_until_its_used() {
    use corra_hub::schedule::{compact_idle, note_cache_use};
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    for change in [
        corra_proto::app::SettingChange::CompactIdle(true),
        corra_proto::app::SettingChange::CompactOver(100_000),
    ] {
        hub.change_setting(change).await.unwrap();
    }
    let run = |id: &'static str, said: &'static str, context: Option<u64>| {
        let hub = hub.clone();
        async move {
            let started = Event::TurnStarted {
                turn: id.into(),
                input: text(said),
                settings: AgentSettings::default(),
                cause: None,
            };
            hub.append(thread, None, now_ms(), started).await.unwrap();
            if let Some(used) = context {
                hub.set_live_status(
                    thread,
                    serde_json::json!({ "context": { "used_tokens": used } }),
                )
                .await;
            }
            turn(&hub, thread, id, Some(TurnOutcome::Completed)).await;
            hub.set_thread_status(thread, ThreadStatus::Idle)
                .await
                .unwrap();
        }
    };
    let soon = || now_ms() + 52 * 60 * 1000;

    note_cache_use(&hub, thread, 150_000, now_ms()).await;
    run("a", "/compact", None).await;
    compact_idle(&hub, soon()).await.unwrap();
    assert_eq!(tried_to_send(&hub, thread).await, 0, "no size was reported");

    run("b", "/compact", Some(140_000)).await;
    compact_idle(&hub, soon()).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        0,
        "the size reported was the compaction's own request"
    );

    run("c", "carry on", Some(140_000)).await;
    compact_idle(&hub, soon()).await.unwrap();
    assert_eq!(tried_to_send(&hub, thread).await, 1);
}

#[tokio::test(start_paused = true)]
async fn a_settled_thread_is_never_compacted_or_woken_for_it() {
    use corra_hub::schedule::{compact_idle, note_cache_use};
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    let asleep = new_id();
    set_row(&hub, thread, move |t| {
        t.machine = Some(asleep);
        t.status = ThreadStatus::Idle;
        t.settled_at = Some(now_ms());
    })
    .await;
    let t0 = now_ms();
    note_cache_use(&hub, thread, 400_000, t0).await;
    compact_idle(&hub, t0 + 52 * 60 * 1000).await.unwrap();
    assert_eq!(tried_to_send(&hub, thread).await, 0);
    assert!(!hub.awake_only_to_compact(asleep));
    let t = hub.db().thread(thread).await.unwrap().unwrap();
    assert!(t.settled_at.is_some(), "reopened a settled thread");

    set_row(&hub, thread, |t| t.settled_at = None).await;
    compact_idle(&hub, t0 + 52 * 60 * 1000).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        1,
        "the same thread open compacts"
    );
}

async fn told(hub: &HubRef, follower: ThreadId) -> usize {
    let hub = hub.clone();
    settled(&hub.clone(), follower, move || {
        let hub = hub.clone();
        async move { sent_notices(&hub, follower).await }
    })
    .await
}

#[tokio::test(start_paused = true)]
async fn a_turn_that_leaves_subagents_running_is_reported_once_they_finish() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    let follower = {
        let mut t = hub.db().thread(thread).await.unwrap().unwrap();
        t.id = new_id();
        hub.db().insert_thread(&t).await.unwrap();
        t.id
    };
    hub.set_follower(thread, Some(follower)).await;
    let settle = || tokio::time::sleep(Duration::from_millis(200));

    turn(&hub, thread, "a", None).await;
    hub.set_live_status(thread, serde_json::json!({ "working": 1 }))
        .await;
    turn(&hub, thread, "a", Some(TurnOutcome::Completed)).await;
    settle().await;
    assert_eq!(hub.working(thread), 1);
    assert_eq!(
        told(&hub, follower).await,
        0,
        "told while a subagent still ran"
    );

    hub.set_live_status(thread, serde_json::json!({ "working": 0 }))
        .await;
    settle().await;
    turn(&hub, thread, "b", None).await;
    turn(&hub, thread, "b", Some(TurnOutcome::Completed)).await;
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert_eq!(
        told(&hub, follower).await,
        1,
        "not told once, after the wake turn"
    );

    turn(&hub, thread, "c", None).await;
    hub.set_live_status(thread, serde_json::json!({ "working": 2 }))
        .await;
    turn(&hub, thread, "c", Some(TurnOutcome::Completed)).await;
    hub.set_live_status(thread, serde_json::json!({ "working": 0 }))
        .await;
    settle().await;
    assert_eq!(
        told(&hub, follower).await,
        1,
        "told before the agents' wake could start"
    );
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert_eq!(
        told(&hub, follower).await,
        2,
        "never told when no wake turn came"
    );
}

#[tokio::test(start_paused = true)]
async fn no_thread_compacts_while_claude_is_limited() {
    use corra_hub::schedule::{compact_idle, note_cache_use};
    use corra_hub::usage::record_limit_hit;
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    let minutes = |m: i64| now_ms() + m * 60 * 1000;
    hub.change_setting(corra_proto::app::SettingChange::CompactIdle(true))
        .await
        .unwrap();
    hub.change_setting(corra_proto::app::SettingChange::CompactOver(100_000))
        .await
        .unwrap();
    note_cache_use(&hub, thread, 150_000, now_ms()).await;

    record_limit_hit(
        &hub,
        &hub.db().thread(thread).await.unwrap().unwrap(),
        Some(minutes(90)),
        Some("You've hit your limit"),
    )
    .await;
    compact_idle(&hub, minutes(52)).await.unwrap();
    compact_idle(&hub, minutes(58)).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        0,
        "compacted while the limit outlasts the cache"
    );

    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    hub.change_setting(corra_proto::app::SettingChange::CompactIdle(true))
        .await
        .unwrap();
    hub.change_setting(corra_proto::app::SettingChange::CompactOver(100_000))
        .await
        .unwrap();
    note_cache_use(&hub, thread, 150_000, now_ms()).await;
    record_limit_hit(
        &hub,
        &hub.db().thread(thread).await.unwrap().unwrap(),
        Some(minutes(53)),
        None,
    )
    .await;
    compact_idle(&hub, minutes(52)).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        0,
        "compacted before the limit reset"
    );
    compact_idle(&hub, minutes(55)).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        1,
        "didn't compact once the limit reset in time"
    );
}

#[tokio::test]
async fn a_thread_waits_on_its_background_commands_from_the_end_of_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;

    turn(&hub, thread, "a", None).await;
    hub.set_live_status(thread, serde_json::json!({ "working": 0, "commands": 1 }))
        .await;
    assert_eq!(hub.background(thread).commands, 1);
    assert_eq!(
        hub.background(thread).since,
        None,
        "waiting while still working"
    );
    let ended = now_ms();
    turn(&hub, thread, "a", Some(TurnOutcome::Completed)).await;
    let since = hub
        .background(thread)
        .since
        .expect("not waiting after the turn");
    assert!(since >= ended);

    hub.set_live_status(thread, serde_json::json!({ "working": 1, "commands": 1 }))
        .await;
    assert_eq!(
        hub.background(thread).since,
        Some(since),
        "an agent reset the wait"
    );
    hub.set_live_status(thread, serde_json::json!({ "working": 0, "commands": 0 }))
        .await;
    assert_eq!(hub.background(thread), Default::default());

    hub.set_live_status(thread, serde_json::json!({ "commands": 1 }))
        .await;
    assert!(
        hub.background(thread).since.is_some(),
        "a command reported while idle didn't start the wait"
    );
}

#[tokio::test(start_paused = true)]
async fn a_send_says_whether_it_queued_and_its_id_outlives_a_hub_restart() {
    let dir = tempfile::tempdir().unwrap();
    let thread = {
        let (hub, thread) = setup(dir.path()).await;
        assert!(
            !hub.send_once(thread, text("now"), None, true, Some("idle-id".into()))
                .await
                .unwrap()
        );
        assert_eq!(tried_to_send(&hub, thread).await, 1, "sent while idle");
        turn(&hub, thread, "a", None).await;
        assert!(
            hub.send_once(thread, text("later"), None, true, Some("busy-id".into()))
                .await
                .unwrap()
        );
        thread
    };
    let hub = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub;
    assert!(
        !hub.send_once(thread, text("now"), None, false, Some("idle-id".into()))
            .await
            .unwrap()
    );
    assert!(
        hub.send_once(thread, text("later"), None, true, Some("busy-id".into()))
            .await
            .unwrap()
    );
    assert_eq!(waiting(&hub, thread).await, ["later"]);
    assert_eq!(tried_to_send(&hub, thread).await, 1, "sent twice");
}

#[tokio::test]
async fn a_send_that_cant_be_delivered_tells_the_app_which_one() {
    use corra_hub::hub::Outbound;
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    let mut apps = hub.subscribe();
    hub.send_once(thread, text("hello"), None, false, Some("mine".into()))
        .await
        .unwrap();
    let failed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Outbound::Thread(
                t,
                corra_proto::app::HubToApp::NotSent {
                    client_id, input, ..
                },
            ) = &*apps.recv().await.unwrap()
                && *t == thread
            {
                return (client_id.clone(), input.clone());
            }
        }
    })
    .await
    .expect("the app was never told");
    assert_eq!(failed, ("mine".into(), text("hello")));
}

#[tokio::test]
async fn a_message_that_fails_when_it_goes_again_tells_the_app_that_sent_it() {
    use corra_hub::hub::Outbound;
    use corra_proto::app::HubToApp;
    for by_thread in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (hub, thread) = setup(dir.path()).await;
        let c = crate::db_file(dir.path());
        let input = serde_json::to_string(&text("hello")).unwrap();
        c.execute(
            "INSERT INTO deliveries (id, thread, input, at) VALUES ('mine', ?1, ?2, ?3)",
            rusqlite::params![thread.to_string(), input, now_ms()],
        )
        .unwrap();
        if by_thread {
            c.execute(
                "INSERT INTO sent_by_threads (thread, message) VALUES (?1, 'mine')",
                [thread.to_string()],
            )
            .unwrap();
        }
        let mut apps = hub.subscribe();
        hub.redeliver_left().await;
        crate::until(&hub, "the error", || async {
            let t = hub.db().thread(thread).await.unwrap().unwrap();
            t.status == ThreadStatus::Error
        })
        .await;
        crate::all_quiet().await;
        let given_back: Vec<String> = std::iter::from_fn(|| apps.try_recv().ok())
            .filter_map(|said| {
                let Outbound::Thread(_, HubToApp::NotSent { client_id, .. }) = &*said else {
                    return None;
                };
                Some(client_id.clone())
            })
            .collect();
        let expected: &[&str] = if by_thread { &[] } else { &["mine"] };
        assert_eq!(given_back, expected);
    }
}

#[tokio::test]
async fn a_long_turn_is_closed_and_its_old_request_answered_however_many_events_followed() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    turn(&hub, thread, "a", None).await;
    let asking = {
        let hub = hub.clone();
        tokio::spawn(async move {
            hub.ask(thread, "a", "github.pr_merge", &serde_json::json!({}))
                .await
                .unwrap()
        })
    };
    let h = &hub;
    crate::until(&hub, "the merge asking", move || async move {
        !h.db().open_requests(thread).await.unwrap().is_empty()
    })
    .await;
    let ask = hub.db().open_requests(thread).await.unwrap();
    let Event::Request { id, .. } = &ask[0].event else {
        panic!()
    };
    for i in 0..2100 {
        hub.append(
            thread,
            None,
            now_ms(),
            Event::ItemCompleted {
                turn: "a".into(),
                item: Item {
                    id: format!("i{i}"),
                    parent: None,
                    body: ItemBody::AgentMessage { text: ".".into() },
                },
            },
        )
        .await
        .unwrap();
    }
    hub.respond(thread, id.clone(), RequestResponse::Allow { always: false })
        .await
        .unwrap();
    assert!(matches!(
        asking.await.unwrap(),
        RequestResponse::Allow { .. }
    ));
    assert!(
        hub.close_open_turn(thread).await.unwrap(),
        "the turn was left open"
    );
    assert!(hub.db().open_turn(thread).await.unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn a_resume_switched_off_sends_nothing_at_the_reset_and_switched_on_does() {
    use corra_hub::schedule::{continue_limited, planned_continue, set_resume};
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    assert!(set_resume(&hub, thread, false).await.is_err());
    let limited = async |id: &str, reset: i64| {
        turn(&hub, thread, id, None).await;
        hub.append(
            thread,
            None,
            now_ms(),
            Event::TurnCompleted {
                turn: id.into(),
                outcome: TurnOutcome::Failed,
                usage: None,
                error: Some("You've hit your limit".into()),
                anchor: None,
                resets_at: Some(reset),
                summary: None,
                session_lost: false,
            },
        )
        .await
        .unwrap();
    };
    let reset = now_ms() + 10 * 60 * 1000;
    limited("a", reset).await;
    set_resume(&hub, thread, false).await.unwrap();
    assert_eq!(hub.live_status(thread).await.unwrap()["continue_off"], true);
    continue_limited(&hub, reset + 61_000).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        0,
        "a resume switched off still sent"
    );
    assert_eq!(
        planned_continue(&hub, thread).await,
        None,
        "the plan outlived its reset"
    );

    let reset = now_ms() + 10 * 60 * 1000;
    limited("b", reset).await;
    assert_eq!(
        hub.live_status(thread).await.unwrap()["continue_off"],
        false,
        "a new limit kept the old switch"
    );
    set_resume(&hub, thread, false).await.unwrap();
    set_resume(&hub, thread, true).await.unwrap();
    continue_limited(&hub, reset + 61_000).await.unwrap();
    assert_eq!(
        tried_to_send(&hub, thread).await,
        1,
        "a resume switched back on didn't send"
    );
}

#[tokio::test(start_paused = true)]
async fn with_auto_resume_off_a_limit_plans_nothing_and_a_planned_continue_never_fires() {
    use corra_hub::schedule::{continue_limited, planned_continue};
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    let reset = now_ms() + 10 * 60 * 1000;

    limited(&hub, thread, "a", reset).await;
    assert_eq!(planned_continue(&hub, thread).await, Some(reset));
    hub.change_setting(corra_proto::app::SettingChange::AutoResume(false))
        .await
        .unwrap();
    continue_limited(&hub, now_ms()).await.unwrap();
    assert_eq!(
        planned_continue(&hub, thread).await,
        None,
        "a continue planned before auto-resume was turned off is still planned"
    );
    assert_eq!(hub.live_status(thread).await.unwrap()["continue_at"], 0);
    continue_limited(&hub, reset + 61_000).await.unwrap();
    assert_eq!(tried_to_send(&hub, thread).await, 0);

    limited(&hub, thread, "b", reset).await;
    assert_eq!(
        planned_continue(&hub, thread).await,
        None,
        "a limit planned a continue with auto-resume off"
    );

    hub.change_setting(corra_proto::app::SettingChange::AutoResume(true))
        .await
        .unwrap();
    limited(&hub, thread, "c", reset).await;
    continue_limited(&hub, reset + 61_000).await.unwrap();
    assert_eq!(tried_to_send(&hub, thread).await, 1);
}

#[tokio::test(start_paused = true)]
async fn an_unreadable_queued_message_is_skipped_and_the_rest_still_go() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    turn(&hub, thread, "a", None).await;
    hub.send(thread, text("first"), None, true).await.unwrap();
    crate::db_file(dir.path())
        .execute(
            "INSERT INTO queue (thread, id, input, at) VALUES (?1, 'bad', '\"plain\"', 0)",
            [thread.to_string()],
        )
        .unwrap();
    hub.send(thread, text("second"), None, true).await.unwrap();
    assert_eq!(waiting(&hub, thread).await, ["first", "second"]);

    turn(&hub, thread, "a", Some(TurnOutcome::Completed)).await;
    assert_eq!(waiting(&hub, thread).await, ["second"]);
    assert_eq!(tried_to_send(&hub, thread).await, 1);
    turn(&hub, thread, "b", None).await;
    turn(&hub, thread, "b", Some(TurnOutcome::Completed)).await;
    assert!(waiting(&hub, thread).await.is_empty());
    assert_eq!(tried_to_send(&hub, thread).await, 2);
}

#[tokio::test(start_paused = true)]
async fn each_agent_compacts_before_its_own_cache_expires_and_one_with_no_known_cache_never_does() {
    use corra_hub::schedule::{compact_idle, note_cache_use};
    let dir = tempfile::tempdir().unwrap();
    let (hub, claude) = setup(dir.path()).await;
    let of = |agent: AgentKind| {
        let hub = hub.clone();
        async move {
            let mut t = hub.db().thread(claude).await.unwrap().unwrap();
            t.id = new_id();
            t.agent = agent;
            hub.db().insert_thread(&t).await.unwrap();
            t.id
        }
    };
    let codex = of(AgentKind::Codex).await;
    let opencode = of(AgentKind::Opencode).await;
    let antigravity = of(AgentKind::Antigravity).await;
    hub.change_setting(corra_proto::app::SettingChange::CompactIdle(true))
        .await
        .unwrap();
    hub.change_setting(corra_proto::app::SettingChange::CompactOver(100_000))
        .await
        .unwrap();
    let t0 = now_ms();
    for t in [claude, codex, opencode, antigravity] {
        note_cache_use(&hub, t, 150_000, t0).await;
    }
    let minutes = |m: i64| t0 + m * 60 * 1000;
    compact_idle(&hub, minutes(20)).await.unwrap();
    let sent = |t: ThreadId| tried_to_send(&hub, t);
    assert_eq!(
        (sent(claude).await, sent(codex).await),
        (0, 1),
        "Codex's 30-minute cache is due, Claude's hour isn't"
    );
    compact_idle(&hub, minutes(52)).await.unwrap();
    assert_eq!(sent(claude).await, 1);
    assert_eq!(
        (sent(opencode).await, sent(antigravity).await),
        (0, 0),
        "compacted an agent whose cache lifetime isn't known"
    );
}

#[tokio::test]
async fn two_messages_sent_at_once_to_an_idle_thread_go_one_now_and_one_queued() {
    use corra_proto::runner::HubMsg;
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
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
    let mut t = hub.db().thread(thread).await.unwrap().unwrap();
    t.machine = Some(machine);
    let project = t.project;
    hub.db()
        .modify_thread(thread, move |row| {
            *row = t;
            true
        })
        .await
        .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, Default::default()).await;
    hub.mark_prepared(machine, project);

    let (a, b) = tokio::join!(
        hub.send_once(thread, text("first"), None, true, None),
        hub.send_once(thread, text("second"), None, true, None),
    );
    let mut queued = [a.unwrap(), b.unwrap()];
    queued.sort();
    assert_eq!(queued, [false, true]);
    assert_eq!(waiting(&hub, thread).await.len(), 1);
    let sent = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("nothing reached the runner")
        .unwrap();
    assert!(matches!(sent, HubMsg::Prompt { .. }), "{sent:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_sends_to_idle_threads_never_deliver_more_than_one_now() {
    use corra_proto::runner::HubMsg;
    use futures_util::stream::{FuturesOrdered, StreamExt};
    let dir = tempfile::tempdir().unwrap();
    let (hub, original) = setup(dir.path()).await;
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
    let template = hub.db().thread(original).await.unwrap().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, Default::default()).await;
    hub.mark_prepared(machine, template.project);
    for round in 0..32 {
        let mut fresh = template.clone();
        fresh.id = new_id();
        fresh.machine = Some(machine);
        let thread = fresh.id;
        hub.db().insert_thread(&fresh).await.unwrap();
        let sent: Vec<bool> = (0..8)
            .map(|i| {
                let input = text(&format!("m{i}"));
                hub.send_once(thread, input, None, true, None)
            })
            .collect::<FuturesOrdered<_>>()
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .map(|sent| sent.unwrap())
            .collect();
        let now = sent.iter().filter(|queued| !**queued).count();
        assert_eq!(now, 1, "round {round}: {sent:?}");
        assert_eq!(waiting(&hub, thread).await.len(), 7);
        let prompt = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("nothing reached the runner")
            .unwrap();
        assert!(matches!(prompt, HubMsg::Prompt { .. }), "{prompt:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_stop_right_after_a_send_takes_the_message_back_before_it_reaches_the_machine() {
    use corra_proto::runner::HubMsg;
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread) = setup(dir.path()).await;
    let machine = new_id();
    hub.db()
        .modify_thread(thread, move |t| {
            t.machine = Some(machine);
            true
        })
        .await
        .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, Default::default()).await;

    hub.send(thread, text("right away"), None, false)
        .await
        .unwrap();
    let unsent = hub.interrupt(thread).await.unwrap();
    assert_eq!(
        unsent.iter().map(|q| q.input.clone()).collect::<Vec<_>>(),
        [text("right away")]
    );
    for i in 0..5000 {
        if !hub.delivering(thread).await {
            break;
        }
        assert!(i < 4999, "delivery stayed in flight after stop");
        tokio::task::yield_now().await;
    }
    while let Ok(m) = rx.try_recv() {
        assert!(
            !matches!(m, HubMsg::Prompt { .. }),
            "the stopped message reached the machine"
        );
    }
    assert_eq!(sent_notices(&hub, thread).await, 0);
}
