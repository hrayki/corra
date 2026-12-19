use corra_hub::hub::{HubRef, NewProject};
use corra_proto::*;
use serde_json::{Value, json};

fn ev(v: Value) -> Event {
    serde_json::from_value(v).unwrap()
}

async fn long_thread(hub: &HubRef) -> Thread {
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
        title: "long".into(),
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
    let add = async |e: Event| hub.append(t.id, None, 1, e).await.unwrap();
    for i in 1..=4 {
        let turn = format!("t{i}");
        add(ev(json!({
            "kind": "turn_started", "turn": turn, "settings": {},
            "input": [{ "type": "text", "text": format!("ask {i}") }],
        })))
        .await;
        for n in 0..400 {
            add(ev(json!({
                "kind": "item_completed", "turn": turn,
                "item": { "id": format!("{turn}-{n}"), "type": "agent_message", "text": "working" },
            })))
            .await;
        }
        if i < 4 {
            add(ev(json!({
                "kind": "turn_completed", "turn": turn, "outcome": "completed", "anchor": format!("a{i}"),
            }))).await;
            for _ in 0..50 {
                add(ev(
                    json!({ "kind": "notice", "level": "info", "text": "between" }),
                ))
                .await;
            }
        }
    }
    hub.db().thread(t.id).await.unwrap().unwrap()
}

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

async fn completed_turn(hub: &HubRef, t: ThreadId) -> Option<String> {
    let all = hub.db().events_after(t, 0, i64::MAX).await.unwrap();
    match &all.last()?.event {
        Event::TurnCompleted { turn, .. } => Some(turn.clone()),
        _ => None,
    }
}

#[tokio::test]
async fn a_fork_ends_at_the_turn_it_was_made_from() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let t = long_thread(&hub).await;

    let f = hub.fork_thread(t.id, Some("t2".into())).await.unwrap();
    assert_eq!(completed_turn(&hub, f.id).await.as_deref(), Some("t2"));
    let fork_of = hub.launch_notes(f.id).await.unwrap().fork_of.unwrap();
    assert_eq!(
        (fork_of.at_message.as_deref(), fork_of.thread),
        (Some("a2"), Some(t.id))
    );

    let f = hub.fork_thread(t.id, None).await.unwrap();
    assert_eq!(completed_turn(&hub, f.id).await.as_deref(), Some("t3"));
}

#[tokio::test]
async fn a_rewind_cuts_before_its_turn_and_names_every_turn_after() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let t = long_thread(&hub).await;
    let all = hub.db().events_after(t.id, 0, i64::MAX).await.unwrap();
    let start = |name: &str| {
        all.iter()
            .find(|e| matches!(&e.event, Event::TurnStarted { turn, .. } if turn == name))
            .unwrap()
            .seq
    };

    let (seq, anchor, turns) = hub.rewind_point(t.id, "t3").await.unwrap();
    assert_eq!(seq, start("t3") - 1);
    assert_eq!(anchor.as_deref(), Some("a2"));
    assert_eq!(turns, ["t3", "t4"]);

    let (seq, anchor, turns) = hub.rewind_point(t.id, "t1").await.unwrap();
    assert_eq!(seq, start("t1") - 1);
    assert_eq!(anchor, None);
    assert_eq!(turns, ["t1", "t2", "t3", "t4"]);

    assert!(hub.rewind_point(t.id, "nope").await.is_err());
}

async fn read(hub: &HubRef, t: &Thread, input: Value) -> anyhow::Result<Value> {
    let mut input = input;
    input["thread"] = json!(t.id.to_string());
    corra_hub::tools::call(hub, new_id(), t.id, "turn", "threads.read", input).await
}

#[tokio::test]
async fn reading_a_thread_pages_one_turn_at_a_time_from_the_latest() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let t = long_thread(&hub).await;

    let latest = read(&hub, &t, json!({})).await.unwrap();
    assert_eq!(
        (latest["turn"].as_i64(), latest["turns"].as_i64()),
        (Some(1), Some(4))
    );
    assert_eq!(latest["asked"], "ask 4");
    assert_eq!(
        (latest["page"].as_i64(), latest["pages"].as_i64()),
        (Some(1), Some(10))
    );
    assert_eq!(latest["steps"].as_array().unwrap().len(), 40);
    assert!(latest.get("outcome").is_none() && latest.get("final").is_none());
    assert!(latest.get("effort").is_none() && latest.get("permission_mode").is_none());
    let running = read(&hub, &t, json!({ "final": true, "turn": 1 }))
        .await
        .unwrap_err();
    assert!(running.to_string().contains("still running"), "{running}");
    let finished = read(&hub, &t, json!({ "final": true })).await.unwrap();
    assert!(
        finished.as_str().unwrap().starts_with("[Turn 2 of 4,")
            && finished.as_str().unwrap().ends_with("]\n\nworking"),
        "{finished}"
    );
    hub.db()
        .modify_thread(t.id, |t| {
            t.status = ThreadStatus::Idle;
            true
        })
        .await
        .unwrap();
    let cut_off = read(&hub, &t, json!({})).await.unwrap();
    assert_eq!(cut_off["outcome"], "unfinished");
    assert_eq!(
        read(&hub, &t, json!({ "final": true })).await.unwrap(),
        json!("working")
    );

    let before = read(&hub, &t, json!({ "turn": 2, "page": 10 }))
        .await
        .unwrap();
    assert_eq!(before["asked"], "ask 3");
    assert_eq!(before["outcome"], "completed");
    assert_eq!(before["final"], "working");
    assert_eq!(before["steps"].as_array().unwrap().len(), 40);
    assert!(
        read(&hub, &t, json!({ "turn": 2, "page": 11 }))
            .await
            .is_err()
    );
    assert!(read(&hub, &t, json!({ "turn": 5 })).await.is_err());
    assert_eq!(
        read(&hub, &t, json!({ "turn": 2, "final": true }))
            .await
            .unwrap(),
        json!("working")
    );

    let newest = hub.db().last_turns_started(t.id, 1).await.unwrap();
    assert!(
        matches!(&newest[..], [e] if matches!(&e.event, Event::TurnStarted { turn, .. } if turn == "t4"))
    );
}

#[tokio::test]
async fn a_long_report_reaches_its_reader_whole_past_a_compact_turn() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let t = long_thread(&hub).await;
    let report: String = (0..500).map(|i| format!("line {i:04}\n")).collect();
    let add = async |e: Value| hub.append(t.id, None, 1, ev(e)).await.unwrap();
    add(json!({ "kind": "turn_completed", "turn": "t4", "outcome": "completed" })).await;
    add(json!({ "kind": "turn_started", "turn": "t5", "settings": {}, "input": [{ "type": "text", "text": "write the report" }] })).await;
    add(json!({ "kind": "item_completed", "turn": "t5", "item": { "id": "r", "type": "agent_message", "text": report } })).await;
    add(json!({ "kind": "turn_completed", "turn": "t5", "outcome": "completed" })).await;
    for (turn, compact) in [
        ("t6", "/compact\n"),
        ("t7", "\t/compact keep the API notes"),
    ] {
        add(json!({ "kind": "turn_started", "turn": turn, "settings": {}, "input": [{ "type": "text", "text": compact }] })).await;
        add(json!({ "kind": "item_completed", "turn": turn, "item": { "id": turn, "type": "agent_message", "text": "Compacted." } })).await;
        add(json!({ "kind": "turn_completed", "turn": turn, "outcome": "completed" })).await;
    }

    let latest = read(&hub, &t, json!({})).await.unwrap();
    assert_eq!(
        (latest["asked"].as_str(), latest["turns"].as_i64()),
        (Some("write the report"), Some(5))
    );
    assert_eq!(latest["final"].as_str(), Some(report.as_str()));
    assert_eq!(
        read(&hub, &t, json!({ "final": true })).await.unwrap(),
        json!(report)
    );
    add(json!({ "kind": "turn_started", "turn": "t8", "settings": {}, "input": [{ "type": "text", "text": "next" }] })).await;
    hub.set_thread_status(t.id, ThreadStatus::Running)
        .await
        .unwrap();
    let meanwhile = read(&hub, &t, json!({ "final": true })).await.unwrap();
    let meanwhile = meanwhile.as_str().unwrap();
    assert!(
        meanwhile.starts_with("[Turn 2 of 6, the latest that finished. Turn 1 is still running"),
        "{meanwhile}"
    );
    assert!(meanwhile.ends_with(report.as_str()));
    let refused = read(&hub, &t, json!({ "final": true, "turn": 1 }))
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("still running"), "{refused}");

    let p = hub.db().project(t.project).await.unwrap().unwrap();
    let done = Event::TurnCompleted {
        turn: "t5".into(),
        outcome: TurnOutcome::Completed,
        error: None,
        usage: None,
        anchor: None,
        resets_at: None,
        summary: None,
    };
    let note = corra_hub::follow::note(&t, &p.name, &done, Some(&report)).unwrap();
    assert!(note.contains("line 0199"), "{note}");
    assert!(!note.contains("line 0200"));
    assert!(
        note.ends_with(&format!(
            "[Cut at 2000 of {} characters. threads.read with final: true returns the whole message.]",
            report.trim_end().chars().count()
        )),
        "{note}"
    );
}

#[tokio::test]
async fn a_thread_an_agent_starts_knows_which_thread_started_it() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let parent = long_thread(&hub).await;
    let project = hub.db().project(parent.project).await.unwrap().unwrap();
    let started = corra_hub::tools::call(
        &hub,
        new_id(),
        parent.id,
        "turn",
        "threads.start",
        json!({ "project": project.name, "prompt": "check the logs", "wake": "never" }),
    )
    .await
    .unwrap();
    let child: ThreadId = started["threads"][0]["thread"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        hub.db().thread(child).await.unwrap().unwrap().started_by,
        Some(parent.id)
    );
    assert!(
        hub.db()
            .threads()
            .await
            .unwrap()
            .iter()
            .any(|t| t.id == child && t.started_by == Some(parent.id)),
        "the thread list lost which thread started it"
    );
    assert_eq!(
        hub.db()
            .thread(parent.id)
            .await
            .unwrap()
            .unwrap()
            .started_by,
        None
    );
}

#[tokio::test]
async fn slim_events_defers_large_tool_outputs_but_keeps_agent_and_thread_start_calls() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "slim".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "slim".into(),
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
    let big_text = "x".repeat(4000);
    let big_content = "y".repeat(4000);
    hub.append(
        t.id,
        None,
        10,
        Event::ItemCompleted {
            turn: "t1".into(),
            item: Item {
                id: "i-read".into(),
                parent: None,
                body: ItemBody::ToolCall {
                    name: "Write".into(),
                    input: json!({ "file_path": "src/main.rs", "content": big_content }),
                    output: Some(ToolOutput {
                        text: big_text.clone(),
                        is_error: false,
                        images: vec![],
                        deferred: None,
                    }),
                    status: ToolStatus::Completed,
                    subagent: None,
                },
            },
        },
    )
    .await
    .unwrap();
    for (ts, name) in [(11, "Agent"), (12, "corra.threads_start")] {
        hub.append(
            t.id,
            None,
            ts,
            Event::ItemCompleted {
                turn: "t1".into(),
                item: Item {
                    id: format!("i-{ts}"),
                    parent: None,
                    body: ItemBody::ToolCall {
                        name: name.into(),
                        input: json!({ "prompt": big_content }),
                        output: Some(ToolOutput {
                            text: big_text.clone(),
                            is_error: false,
                            images: vec![],
                            deferred: None,
                        }),
                        status: ToolStatus::Completed,
                        subagent: None,
                    },
                },
            },
        )
        .await
        .unwrap();
    }

    let mut events = hub.db().events_after(t.id, 0, 10).await.unwrap();
    corra_hub::hub::threads::slim_events(&mut events);

    match &events[0].event {
        Event::ItemCompleted { item, .. } => match &item.body {
            ItemBody::ToolCall { input, output, .. } => {
                assert_eq!(input["file_path"], "src/main.rs");
                assert!(input.get("content").is_none());
                let out = output.as_ref().unwrap();
                assert!(out.text.is_empty());
                assert_eq!(out.deferred, Some(true));
            }
            other => panic!("unexpected body {other:?}"),
        },
        other => panic!("unexpected event {other:?}"),
    }

    for kept in &events[1..] {
        match &kept.event {
            Event::ItemCompleted { item, .. } => match &item.body {
                ItemBody::ToolCall {
                    name,
                    input,
                    output,
                    ..
                } => {
                    let out = output.as_ref().unwrap();
                    assert_eq!(out.text.len(), 4000, "{name}");
                    assert_eq!(out.deferred, None, "{name}");
                    assert_eq!(input["prompt"].as_str().unwrap().len(), 4000, "{name}");
                }
                other => panic!("unexpected body {other:?}"),
            },
            other => panic!("unexpected event {other:?}"),
        }
    }

    let detail = corra_hub::calls::exec_call(
        &hub,
        corra_proto::app::AppCall::EventDetail {
            thread: t.id,
            seq: events[0].seq,
        },
    )
    .await
    .unwrap();
    let full: StoredEvent = serde_json::from_value(detail).unwrap();
    match full.event {
        Event::ItemCompleted { item, .. } => match item.body {
            ItemBody::ToolCall { input, output, .. } => {
                assert_eq!(input["content"].as_str().unwrap().len(), 4000);
                assert_eq!(output.unwrap().text.len(), 4000);
            }
            other => panic!("unexpected body {other:?}"),
        },
        other => panic!("unexpected event {other:?}"),
    }
}

async fn settle_thread(
    hub: &HubRef,
    project: ProjectId,
    now: i64,
    age_days: i64,
    status: ThreadStatus,
    pinned: bool,
) -> ThreadId {
    let at = now - age_days * 86_400_000;
    let t = Thread {
        id: new_id(),
        project,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: None,
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: at,
        updated_at: at,
        pinned_at: pinned.then_some(at),
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    let row = t.clone();
    hub.db()
        .modify_thread(t.id, move |t| {
            *t = row;
            true
        })
        .await
        .unwrap();
    t.id
}

async fn settled(hub: &HubRef, t: ThreadId) -> bool {
    hub.db()
        .thread(t)
        .await
        .unwrap()
        .unwrap()
        .settled_at
        .is_some()
}

#[tokio::test]
async fn auto_settle_settles_old_unpinned_idle_threads_after_3_days_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "settle".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .id;
    let now = 10 * 86_400_000_i64;
    let old_idle = settle_thread(&hub, p, now, 5, ThreadStatus::Idle, false).await;
    let three_days = settle_thread(&hub, p, now, 3, ThreadStatus::Idle, false).await;
    let two_days = settle_thread(&hub, p, now, 2, ThreadStatus::Idle, false).await;
    let old_pinned = settle_thread(&hub, p, now, 5, ThreadStatus::Idle, true).await;
    let old_running = settle_thread(&hub, p, now, 5, ThreadStatus::Running, false).await;

    assert_eq!(hub.auto_settle(now).await.unwrap(), 2);
    assert!(settled(&hub, old_idle).await);
    assert!(settled(&hub, three_days).await);
    assert!(!settled(&hub, two_days).await);
    assert!(!settled(&hub, old_pinned).await);
    assert!(!settled(&hub, old_running).await);

    hub.change_setting(corra_proto::app::SettingChange::AutoSettleDays(Some(1)))
        .await
        .unwrap();
    assert_eq!(hub.auto_settle(now).await.unwrap(), 1);
    assert!(settled(&hub, two_days).await);
}

#[tokio::test]
async fn auto_settle_saved_as_never_stays_off() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "settle".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .id;
    let now = 100 * 86_400_000_i64;
    let old_idle = settle_thread(&hub, p, now, 90, ThreadStatus::Idle, false).await;

    hub.change_setting(corra_proto::app::SettingChange::AutoSettleDays(None))
        .await
        .unwrap();
    assert_eq!(hub.auto_settle(now).await.unwrap(), 0);
    assert!(!settled(&hub, old_idle).await);
}

#[tokio::test]
async fn tail_window_caps_a_giant_older_turn_and_earlier_pages_back_whole() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "giant".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "giant".into(),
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
    let add = async |e: Value| hub.append(t.id, None, 1, ev(e)).await.unwrap();
    for (turn, count) in [("t1", 900_usize), ("t2", 40), ("t3", 20)] {
        add(json!({ "kind": "turn_started", "turn": turn, "settings": {}, "input": [{ "type": "text", "text": turn }] })).await;
        for i in 0..count {
            add(json!({ "kind": "item_completed", "turn": turn, "item": { "id": format!("{turn}-{i}"), "type": "agent_message", "text": "x" } })).await;
        }
        add(json!({ "kind": "turn_completed", "turn": turn, "outcome": "completed" })).await;
    }
    let last = hub.db().thread(t.id).await.unwrap().unwrap().last_seq;
    let w = hub
        .tail_window_if_needed(t.id, 0, last, 4)
        .await
        .unwrap()
        .unwrap();
    assert!(w.earlier);
    assert!(w.events.len() <= corra_hub::hub::threads::TAIL_MAX_EVENTS as usize);
    let page_val = corra_hub::calls::exec_call(
        &hub,
        corra_proto::app::AppCall::Earlier {
            thread: t.id,
            before_seq: w.from_seq,
            to_seq: None,
        },
    )
    .await
    .unwrap();
    let page: corra_proto::reply::History = serde_json::from_value(page_val).unwrap();
    assert!(!page.earlier);
    assert_eq!(page.events.len() + w.events.len(), last as usize);
    assert!(
        hub.tail_window_if_needed(t.id, last, last, 4)
            .await
            .unwrap()
            .is_none()
    );
}

async fn skeleton_thread(hub: &HubRef) -> Thread {
    let t = blank_thread(hub, "skeleton", ThreadStatus::Running).await;
    let add = async |e: Value| hub.append(t.id, None, 1, ev(e)).await.unwrap();
    let big = "z".repeat(4000);
    add(json!({ "kind": "turn_started", "turn": "t0", "settings": {}, "input": [{ "type": "text", "text": "first" }] })).await;
    add(json!({ "kind": "item_completed", "turn": "t0", "item": { "id": "t0-msg", "type": "agent_message", "text": "first done" } })).await;
    add(json!({ "kind": "turn_completed", "turn": "t0", "outcome": "completed" })).await;
    add(json!({ "kind": "turn_started", "turn": "t1", "settings": {}, "input": [{ "type": "text", "text": "giant" }] })).await;
    for i in 0..300 {
        let id = format!("t1-tool-{i}");
        add(json!({ "kind": "item_started", "turn": "t1", "item": { "id": id, "type": "tool_call", "name": "Bash", "input": { "command": big }, "status": "running" } })).await;
        add(json!({ "kind": "item_completed", "turn": "t1", "item": { "id": id, "type": "tool_call", "name": "Bash", "input": { "command": big }, "output": { "text": big, "is_error": false, "images": [] }, "status": "completed" } })).await;
    }
    add(json!({ "kind": "item_completed", "turn": "t1", "item": { "id": "t1-think", "type": "reasoning", "text": "thinking" } })).await;
    add(json!({ "kind": "item_completed", "turn": "t1", "item": { "id": "t1-todos", "type": "todos", "todos": [{ "content": "step", "status": "pending" }] } })).await;
    add(json!({ "kind": "item_started", "turn": "t1", "item": { "id": "t1-child", "type": "tool_call", "name": "corra.threads_start", "input": { "prompt": "child work" }, "status": "running" } })).await;
    add(json!({ "kind": "item_completed", "turn": "t1", "item": { "id": "t1-child", "type": "tool_call", "name": "corra.threads_start", "input": { "prompt": "child work" }, "output": { "text": "{\"thread\":\"child-1\"}", "is_error": false, "images": [] }, "status": "completed" } })).await;
    add(json!({ "kind": "item_completed", "turn": "t1", "item": { "id": "t1-msg", "type": "agent_message", "text": "giant done" } })).await;
    add(json!({ "kind": "turn_completed", "turn": "t1", "outcome": "completed" })).await;
    add(json!({ "kind": "turn_started", "turn": "t2", "settings": {}, "input": [{ "type": "text", "text": "running" }] })).await;
    add(json!({ "kind": "item_started", "turn": "t2", "item": { "id": "t2-tool", "type": "tool_call", "name": "Bash", "input": { "command": big }, "status": "running" } })).await;
    add(json!({ "kind": "item_completed", "turn": "t2", "item": { "id": "t2-msg", "type": "agent_message", "text": "still working" } })).await;
    t
}

async fn earlier_page(hub: &HubRef, t: &Thread) -> corra_proto::reply::History {
    let last = hub.db().thread(t.id).await.unwrap().unwrap().last_seq;
    let w = hub
        .tail_window_if_needed(t.id, 0, last, 4)
        .await
        .unwrap()
        .unwrap();
    assert!(w.earlier);
    assert_eq!(w.events.len(), 3, "only the running turn opens whole");
    assert!(matches!(
        &w.events[1].event,
        Event::ItemStarted { item, .. } if item.id == "t2-tool"
    ));
    let page_val = corra_hub::calls::exec_call(
        hub,
        corra_proto::app::AppCall::Earlier {
            thread: t.id,
            before_seq: w.from_seq,
            to_seq: None,
        },
    )
    .await
    .unwrap();
    serde_json::from_value(page_val).unwrap()
}

#[tokio::test]
async fn opening_windows_skeletonise_folded_steps() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let t = skeleton_thread(&hub).await;
    let page = earlier_page(&hub, &t).await;
    assert!(page.earlier);
    let stubs = page
        .events
        .iter()
        .filter(|e| {
            let Event::ItemCompleted { item, .. } = &e.event else {
                return false;
            };
            let ItemBody::ToolCall {
                name,
                input,
                output,
                ..
            } = &item.body
            else {
                return false;
            };
            name == "Bash"
                && input.is_null()
                && output.as_ref().is_some_and(|o| o.deferred == Some(true))
        })
        .count();
    assert_eq!(stubs, 300);
    assert!(
        !page.events.iter().any(|e| matches!(
            &e.event,
            Event::ItemStarted { item, .. } if item.id.starts_with("t1-tool-")
        )),
        "superseded starts of folded steps should not be sent"
    );
    assert!(page.events.iter().any(|e| matches!(
        &e.event,
        Event::ItemCompleted { item, .. } if item.id == "t1-think"
            && matches!(&item.body, ItemBody::Reasoning { text } if text.is_empty())
    )));
    assert!(page.events.iter().any(|e| matches!(
        &e.event,
        Event::ItemCompleted { item, .. } if item.id == "t1-todos"
            && matches!(&item.body, ItemBody::Todos { todos } if todos.is_empty())
    )));
    assert!(page.events.iter().any(|e| matches!(
        &e.event,
        Event::ItemCompleted { item, .. } if item.id == "t1-child"
            && matches!(&item.body, ItemBody::ToolCall { output: Some(out), .. } if out.text.contains("child-1") && out.deferred.is_none())
    )));
    assert!(page.events.iter().any(|e| matches!(
        &e.event,
        Event::ItemCompleted { item, .. } if item.id == "t1-msg"
            && matches!(&item.body, ItemBody::AgentMessage { text } if text == "giant done")
    )));
    assert!(page.events.iter().any(|e| matches!(
        &e.event,
        Event::TurnCompleted { turn, .. } if turn == "t1"
    )));
    let first_val = corra_hub::calls::exec_call(
        &hub,
        corra_proto::app::AppCall::Earlier {
            thread: t.id,
            before_seq: page.from_seq,
            to_seq: None,
        },
    )
    .await
    .unwrap();
    let first: corra_proto::reply::History = serde_json::from_value(first_val).unwrap();
    assert!(!first.earlier);
    assert!(first.events.iter().any(|e| matches!(
        &e.event,
        Event::TurnStarted { turn, .. } if turn == "t0"
    )));
}

#[tokio::test]
async fn turn_detail_restores_a_skeletonised_turn() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let t = skeleton_thread(&hub).await;
    let detail_val = corra_hub::calls::exec_call(
        &hub,
        corra_proto::app::AppCall::TurnDetail {
            thread: t.id,
            turn: "t1".into(),
        },
    )
    .await
    .unwrap();
    let detail: Vec<StoredEvent> = serde_json::from_value(detail_val).unwrap();
    assert_eq!(detail.len(), 607);
    assert_eq!(
        detail
            .iter()
            .filter(|e| matches!(&e.event, Event::ItemStarted { item, .. } if item.id.starts_with("t1-tool-")))
            .count(),
        300
    );
    assert!(detail.iter().any(|e| matches!(
        &e.event,
        Event::ItemCompleted { item, .. } if item.id == "t1-think"
            && matches!(&item.body, ItemBody::Reasoning { text } if text == "thinking")
    )));
    assert!(detail.iter().any(|e| matches!(
        &e.event,
        Event::ItemCompleted { item, .. } if item.id == "t1-child"
            && matches!(&item.body, ItemBody::ToolCall { output: Some(out), .. } if out.text.contains("child-1"))
    )));
    let last_val = corra_hub::calls::exec_call(
        &hub,
        corra_proto::app::AppCall::TurnDetail {
            thread: t.id,
            turn: "t2".into(),
        },
    )
    .await
    .unwrap();
    let last_detail: Vec<StoredEvent> = serde_json::from_value(last_val).unwrap();
    assert_eq!(last_detail.len(), 3);
}

async fn blank_thread(hub: &HubRef, name: &str, status: ThreadStatus) -> Thread {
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
        status,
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
    t
}

#[tokio::test]
async fn slim_events_stubs_superseded_starts_and_defers_large_running_tools() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let t = blank_thread(&hub, "stubs", ThreadStatus::Running).await;
    let big = "z".repeat(4000);
    let add = async |ts: i64, e: Value| hub.append(t.id, None, ts, ev(e)).await.unwrap();
    add(100, json!({ "kind": "turn_started", "turn": "t1", "settings": {}, "input": [{ "type": "text", "text": "go" }] })).await;
    add(110, json!({ "kind": "item_started", "turn": "t1", "item": { "id": "a", "type": "tool_call", "name": "Bash", "input": { "command": big }, "status": "running" } })).await;
    add(120, json!({ "kind": "item_started", "turn": "t1", "item": { "id": "b", "type": "tool_call", "name": "Read", "input": { "file_path": "x.rs" }, "status": "running" } })).await;
    add(130, json!({ "kind": "item_completed", "turn": "t1", "item": { "id": "b", "type": "tool_call", "name": "Read", "input": { "file_path": "x.rs" }, "output": { "text": "ok", "is_error": false, "images": [] }, "status": "completed" } })).await;
    add(140, json!({ "kind": "item_completed", "turn": "t1", "item": { "id": "a", "type": "tool_call", "name": "Bash", "input": { "command": big }, "output": { "text": big, "is_error": false, "images": [] }, "status": "completed" } })).await;
    add(150, json!({ "kind": "item_started", "turn": "t1", "item": { "id": "run-small", "type": "tool_call", "name": "Read", "input": { "file_path": "a.rs", "note": "k".repeat(500) }, "status": "running" } })).await;
    add(160, json!({ "kind": "item_started", "turn": "t1", "item": { "id": "run-big", "type": "tool_call", "name": "Write", "input": { "file_path": "b.rs", "content": big }, "status": "running" } })).await;
    add(170, json!({ "kind": "item_started", "turn": "t1", "item": { "id": "u1", "type": "user_message", "content": [{ "type": "text", "text": "hi" }] } })).await;
    add(171, json!({ "kind": "item_completed", "turn": "t1", "item": { "id": "u1", "type": "user_message", "content": [{ "type": "text", "text": "hi" }] } })).await;

    let raw = hub.db().events_after(t.id, 0, 50).await.unwrap();
    let mut slim = raw.clone();
    corra_hub::hub::threads::slim_events(&mut slim);
    assert_eq!(slim.len(), raw.len());
    assert_eq!(slim[7], raw[7]);

    assert!(matches!(
        &slim[1].event,
        Event::ItemStarted { item, .. }
            if item.id == "a"
                && slim[1].ts == 110
                && matches!(
                    &item.body,
                    ItemBody::ToolCall { name, input, output: None, subagent: None, .. }
                        if name == "Bash" && input.is_null()
                )
    ));
    assert!(matches!(
        &slim[5].event,
        Event::ItemStarted { item, .. }
            if matches!(
                &item.body,
                ItemBody::ToolCall { input, output: None, .. }
                    if input["note"].as_str().map(str::len) == Some(500)
            )
    ));
    assert!(matches!(
        &slim[6].event,
        Event::ItemStarted { item, .. }
            if matches!(
                &item.body,
                ItemBody::ToolCall { input, output: Some(out), .. }
                    if input["file_path"] == "b.rs"
                        && input.get("content").is_none()
                        && out.deferred == Some(true)
            )
    ));

    let detail = corra_hub::calls::exec_call(
        &hub,
        corra_proto::app::AppCall::EventDetail {
            thread: t.id,
            seq: slim[6].seq,
        },
    )
    .await
    .unwrap();
    let full: StoredEvent = serde_json::from_value(detail).unwrap();
    assert!(matches!(
        &full.event,
        Event::ItemStarted { item, .. }
            if matches!(
                &item.body,
                ItemBody::ToolCall { input, .. }
                    if input["content"].as_str().map(str::len) == Some(4000)
            )
    ));
}
