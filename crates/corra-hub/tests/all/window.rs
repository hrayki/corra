use corra_hub::hub::{HubRef, NewProject};
use corra_proto::app::AppCall;
use corra_proto::*;
use serde_json::{Value, json};

fn ev(v: Value) -> Event {
    serde_json::from_value(v).unwrap()
}

async fn thread(hub: &HubRef, turns: usize) -> ThreadId {
    let p = hub
        .create_project(NewProject {
            name: format!("p{turns}"),
            ..Default::default()
        })
        .await
        .unwrap();
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "day".into(),
        agent: AgentKind::Claude,
        machine: None,
        session_id: Some("s".into()),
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
    let add = async |e: Value| hub.append(t.id, None, 1, ev(e)).await.unwrap();
    add(
        json!({ "kind": "session", "session_id": "s", "cwd": "~", "model": "opus", "tools": [], "slash_commands": [], "models": [], "efforts": [], "modes": [] }),
    ).await;
    for i in 1..=turns {
        let turn = format!("t{i}");
        add(
            json!({ "kind": "turn_started", "turn": turn, "settings": {}, "input": [{ "type": "text", "text": format!("ask {i}") }] }),
        ).await;
        for k in 0..3 {
            add(
                json!({ "kind": "item_completed", "turn": turn, "item": { "id": format!("{turn}-{k}"), "type": "agent_message", "text": "step" } }),
            ).await;
        }
        add(json!({ "kind": "turn_completed", "turn": turn, "outcome": "completed" })).await;
    }
    add(
        json!({ "kind": "item_completed", "turn": "t2", "item": { "id": "late", "type": "agent_message", "text": "a background agent of turn 2 finished" } }),
    ).await;
    t.id
}

fn started(events: &[StoredEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match &e.event {
            Event::TurnStarted { turn, .. } => Some(turn.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_long_thread_opens_on_its_last_turns_and_pages_back_to_its_first() {
    let dir = tempfile::tempdir().unwrap();
    let hub = corra_hub::build(corra_hub::Options {
        data: dir.path().into(),
        public_url: "http://x".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub;
    let id = thread(&hub, 20).await;
    let all = hub.db().events_after(id, 0, 100_000).await.unwrap();

    let w = hub.history_before(id, i64::MAX, 4).await.unwrap();
    assert!(w.earlier);
    assert!(
        matches!(&w.events[0].event, Event::Session { model: Some(m), .. } if m == "opus"),
        "the window lost the session it runs in"
    );
    assert_eq!(started(&w.events), ["t17", "t18", "t19", "t20"]);
    assert_eq!(w.events.last().unwrap().seq, all.last().unwrap().seq);

    let mut seen: Vec<i64> = w.events[1..].iter().map(|e| e.seq).collect();
    let mut from = w.from_seq;
    let mut pages = 0;
    loop {
        let h = hub.history_before(id, from, 6).await.unwrap();
        pages += 1;
        assert!(h.events.iter().all(|e| e.seq < from));
        seen.extend(h.events.iter().map(|e| e.seq));
        if !h.earlier {
            break;
        }
        from = h.from_seq;
        assert!(pages < 10, "paging back never reached the first turn");
    }
    seen.sort();
    let want: Vec<i64> = all.iter().map(|e| e.seq).collect();
    assert_eq!(seen, want, "paging back skipped or repeated events");
}

#[tokio::test]
async fn a_short_thread_is_sent_whole() {
    let dir = tempfile::tempdir().unwrap();
    let hub = corra_hub::build(corra_hub::Options {
        data: dir.path().into(),
        public_url: "http://x".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub;
    let id = thread(&hub, 4).await;
    assert!(!hub.history_before(id, i64::MAX, 4).await.unwrap().earlier);
}

async fn blank(hub: &HubRef, name: &str) -> ThreadId {
    let p = hub
        .create_project(NewProject {
            name: name.into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: name.into(),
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
    t.id
}

async fn add_steps(hub: &HubRef, id: ThreadId, turn: &str, steps: usize) {
    let add = async |v: Value| {
        let e: Event = serde_json::from_value(v).unwrap();
        hub.append(id, None, 1, e).await.unwrap();
    };
    add(json!({
        "kind": "item_completed",
        "turn": turn,
        "item": { "id": format!("{turn}:input"), "type": "user_message", "content": [{ "type": "text", "text": "go" }] }
    }))
    .await;
    for i in 0..steps {
        let item = format!("tool-{i}");
        add(json!({
            "kind": "item_started",
            "turn": turn,
            "item": { "id": item, "type": "tool_call", "name": "Bash", "input": { "command": "cargo test" }, "status": "running" }
        }))
        .await;
        add(json!({
            "kind": "item_completed",
            "turn": turn,
            "item": {
                "id": item,
                "type": "tool_call",
                "name": "Bash",
                "input": { "command": "cargo test" },
                "output": { "text": "ok ".repeat(200), "is_error": false, "images": [] },
                "status": "completed"
            }
        }))
        .await;
    }
}

async fn start_turn(hub: &HubRef, id: ThreadId, turn: &str) -> i64 {
    let add = async |v: Value| {
        let e: Event = serde_json::from_value(v).unwrap();
        hub.append(id, None, 1, e).await.unwrap();
        hub.db().thread(id).await.unwrap().unwrap().last_seq
    };
    add(json!({ "kind": "session", "session_id": "s", "cwd": "~", "model": "opus", "tools": [], "slash_commands": [], "models": [], "efforts": [], "modes": [] })).await;
    add(json!({ "kind": "turn_started", "turn": turn, "settings": {}, "input": [{ "type": "text", "text": "go" }] })).await
}

#[tokio::test]
async fn a_completed_folded_turn_arrives_folded_and_fetches_its_steps() {
    let dir = tempfile::tempdir().unwrap();
    let hub = corra_hub::build(corra_hub::Options {
        data: dir.path().into(),
        public_url: "http://x".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub;
    let id = blank(&hub, "folded").await;
    start_turn(&hub, id, "t1").await;
    add_steps(&hub, id, "t1", 30).await;
    let add = async |v: Value| {
        let e: Event = serde_json::from_value(v).unwrap();
        hub.append(id, None, 1, e).await.unwrap();
    };
    add(json!({ "kind": "item_completed", "turn": "t1", "item": { "id": "answer", "type": "agent_message", "text": "Done." } })).await;
    add(json!({ "kind": "turn_completed", "turn": "t1", "outcome": "completed" })).await;
    let last = hub.db().thread(id).await.unwrap().unwrap().last_seq;
    let w = hub
        .tail_window_if_needed(id, 0, last, 4)
        .await
        .unwrap()
        .unwrap();
    let folds = w.folds.unwrap();
    assert_eq!(folds.len(), 1);
    assert_eq!(folds[0].turn, "t1");
    assert_eq!(folds[0].steps, 30);
    assert_eq!(folds[0].at, 0);
    assert!(w.events.iter().all(|e| match &e.event {
        Event::ItemStarted { item, .. } | Event::ItemCompleted { item, .. } => {
            !matches!(item.body, ItemBody::ToolCall { .. })
        }
        Event::Session { .. }
        | Event::TurnStarted { .. }
        | Event::Request { .. }
        | Event::RequestResolved { .. }
        | Event::TurnCompleted { .. }
        | Event::SettingsChanged { .. }
        | Event::Checkpoint { .. }
        | Event::Status { .. }
        | Event::Compacted { .. }
        | Event::Notice { .. }
        | Event::Unread { .. } => true,
    }));
    assert!(
        w.events
            .iter()
            .any(|e| matches!(&e.event, Event::ItemCompleted { item, .. } if item.id == "answer"))
    );
    let folded: Vec<i64> = folds[0]
        .ranges
        .iter()
        .flat_map(|r| r.from_seq..=r.to_seq)
        .collect();
    let got = corra_hub::calls::exec_call(
        &hub,
        AppCall::FoldEvents {
            thread: id,
            ranges: folds[0].ranges.clone(),
        },
    )
    .await
    .unwrap();
    let got: Vec<StoredEvent> = serde_json::from_value(got).unwrap();
    assert_eq!(got.iter().map(|e| e.seq).collect::<Vec<_>>(), folded);
    let mut deferred = 0;
    for e in &got {
        if let Event::ItemCompleted { item, .. } = &e.event
            && let ItemBody::ToolCall { output, .. } = &item.body
        {
            assert_eq!(output.as_ref().unwrap().deferred, Some(true));
            deferred += 1;
        }
    }
    assert_eq!(deferred, 30);
    assert!(!folded.contains(&folded[0].saturating_sub(1)));
    assert!(folds[0].ranges.iter().all(|r| r.from_seq <= r.to_seq));
    assert_eq!(w.events.last().unwrap().seq, last);
}

#[tokio::test]
async fn a_running_turn_folds_finished_steps_and_keeps_its_live_step_whole() {
    let dir = tempfile::tempdir().unwrap();
    let hub = corra_hub::build(corra_hub::Options {
        data: dir.path().into(),
        public_url: "http://x".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub;
    let id = blank(&hub, "running").await;
    start_turn(&hub, id, "t1").await;
    add_steps(&hub, id, "t1", 3).await;
    let last = hub.db().thread(id).await.unwrap().unwrap().last_seq;
    let w = hub
        .tail_window_if_needed(id, 0, last, 4)
        .await
        .unwrap()
        .unwrap();
    let folds = w.folds.expect("finished steps should fold");
    assert_eq!(folds.len(), 1);
    assert_eq!((folds[0].at, folds[0].steps), (0, 2));
    let hidden: Vec<i64> = folds[0]
        .ranges
        .iter()
        .flat_map(|r| r.from_seq..=r.to_seq)
        .collect();
    assert!(
        w.events.iter().all(|e| !hidden.contains(&e.seq)),
        "folded steps must not be sent"
    );
    assert!(
        w.events
            .iter()
            .any(|e| matches!(&e.event, Event::ItemCompleted { item, .. } if item.id == "tool-2"))
    );
    let got = corra_hub::calls::exec_call(
        &hub,
        AppCall::FoldEvents {
            thread: id,
            ranges: folds[0].ranges.clone(),
        },
    )
    .await
    .unwrap();
    let got: Vec<StoredEvent> = serde_json::from_value(got).unwrap();
    assert_eq!(got.iter().map(|e| e.seq).collect::<Vec<_>>(), hidden);
    let shared = blank(&hub, "shared").await;
    start_turn(&hub, shared, "t1").await;
    let add = async |v: Value| {
        let e: Event = serde_json::from_value(v).unwrap();
        hub.append(shared, None, 1, e).await.unwrap();
    };
    add(json!({
        "kind": "item_completed",
        "turn": "t1",
        "item": { "id": "tool-shared", "type": "tool_call", "name": "corra.threads_start", "input": { "prompt": "go" }, "output": { "text": "{\"thread\":\"t\"}", "is_error": false, "images": [] }, "status": "completed" }
    }))
    .await;
    add(json!({ "kind": "turn_completed", "turn": "t1", "outcome": "completed" })).await;
    let last = hub.db().thread(shared).await.unwrap().unwrap().last_seq;
    let w = hub
        .tail_window_if_needed(shared, 0, last, 4)
        .await
        .unwrap()
        .unwrap();
    assert!(w.folds.is_none());
    assert!(w.events.iter().any(
        |e| matches!(&e.event, Event::ItemCompleted { item, .. } if item.id == "tool-shared")
    ));
}
