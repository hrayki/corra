use corra_proto::*;
use corra_runner::local::store::{LocalStore, LocalThread};

fn thread(id: ThreadId, status: ThreadStatus) -> LocalThread {
    LocalThread {
        id,
        title: "Offline work".into(),
        agent: AgentKind::Claude,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        session_id: None,
        status,
        created_at: 1,
        updated_at: 1,
        last_seq: 0,
        synced_thread: false,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
    }
}

#[test]
fn turns_cut_off_by_a_runner_restart_are_closed_at_startup() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalStore::open(&dir.path().join("local.db")).unwrap();
    let cut = new_id();
    let done = new_id();
    store
        .upsert_thread(&thread(cut, ThreadStatus::Waiting))
        .unwrap();
    store
        .upsert_thread(&thread(done, ThreadStatus::Idle))
        .unwrap();
    let started = |turn: &str| Event::TurnStarted {
        turn: turn.into(),
        input: vec![],
        settings: AgentSettings::default(),
        cause: None,
    };
    store.append_event(cut, 1, 1, &started("t1")).unwrap();
    store
        .append_event(
            cut,
            2,
            2,
            &Event::Request {
                id: "r1".into(),
                turn: "t1".into(),
                request: AgentRequest::Question { questions: vec![] },
            },
        )
        .unwrap();
    store.append_event(done, 1, 1, &started("t9")).unwrap();

    let settled = store.settle_interrupted().unwrap();
    assert_eq!(settled, vec![cut]);

    let t = store.get_thread(cut).unwrap().unwrap();
    assert_eq!(t.status, ThreadStatus::Idle);
    assert_eq!(t.last_seq, 5);
    let closing: Vec<Event> = store
        .events_after(cut, 2)
        .unwrap()
        .into_iter()
        .map(|e| e.event)
        .collect();
    assert!(matches!(
        &closing[0],
        Event::RequestResolved { id, response: RequestResponse::Cancelled } if id == "r1"
    ));
    assert!(matches!(&closing[1], Event::Notice { .. }));
    assert!(matches!(
        &closing[2],
        Event::TurnCompleted { turn, outcome: TurnOutcome::Interrupted, .. } if turn == "t1"
    ));
    assert!(store.events_after(done, 1).unwrap().is_empty());

    assert!(store.settle_interrupted().unwrap().is_empty());
    assert_eq!(store.get_thread(cut).unwrap().unwrap().last_seq, 5);
}

#[test]
fn a_store_from_before_versions_keeps_its_threads_and_gets_canonical_tool_names() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.db");
    let id = new_id();
    {
        let store = LocalStore::open(&path).unwrap();
        store
            .upsert_thread(&thread(id, ThreadStatus::Idle))
            .unwrap();
        let call = |name: &str| Event::ItemCompleted {
            turn: "t1".into(),
            item: Item {
                id: format!("i-{name}"),
                parent: None,
                body: ItemBody::ToolCall {
                    name: name.into(),
                    input: serde_json::json!({ "description": "Count files" }),
                    output: None,
                    status: ToolStatus::Completed,
                    subagent: None,
                },
            },
        };
        store
            .append_event(id, 1, 1, &call("mcp__corra__threads_list"))
            .unwrap();
        store
            .append_event(id, 2, 2, &call("Run mcp_corra_github_checks"))
            .unwrap();
        store.append_event(id, 3, 3, &call("Bash")).unwrap();
        store.append_event(id, 5, 5, &call("Agent")).unwrap();
        store
            .append_event(
                id,
                4,
                4,
                &Event::Request {
                    id: "r1".into(),
                    turn: "t1".into(),
                    request: AgentRequest::ToolApproval {
                        tool: "mcp__browser__browser_click".into(),
                        input: serde_json::json!({}),
                        reason: None,
                        tool_call: None,
                    },
                },
            )
            .unwrap();
    }
    let c = rusqlite::Connection::open(&path).unwrap();
    c.pragma_update(None, "user_version", 0).unwrap();
    drop(c);

    let store = LocalStore::open(&path).unwrap();
    assert_eq!(store.get_thread(id).unwrap().unwrap().title, "Offline work");
    let names: Vec<String> = store
        .events_after(id, 0)
        .unwrap()
        .into_iter()
        .map(|e| {
            if let Event::ItemCompleted {
                item:
                    Item {
                        body: ItemBody::ToolCall { name, subagent, .. },
                        ..
                    },
                ..
            } = e.event
            {
                subagent.map_or(name.clone(), |s| format!("{name}: {}", s.description))
            } else if let Event::Request {
                request: AgentRequest::ToolApproval { tool, .. },
                ..
            } = e.event
            {
                tool
            } else {
                panic!("{:?}", e.event)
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
}
