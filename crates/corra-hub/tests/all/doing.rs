use corra_hub::hub::HubRef;
use corra_proto::app::{HubToApp, Step};
use corra_proto::*;
use serde_json::{Value, json};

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

async fn working_thread(hub: &HubRef) -> ThreadId {
    let p = hub
        .create_project(corra_hub::hub::NewProject {
            name: "p".into(),
            provider: Some(EXISTING_PROVIDER.into()),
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
        status: ThreadStatus::Running,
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

fn call(id: &str, parent: Option<&str>, input: Value) -> Item {
    Item {
        id: id.into(),
        parent: parent.map(Into::into),
        body: ItemBody::ToolCall {
            name: "Edit".into(),
            input,
            output: None,
            status: ToolStatus::Running,
            subagent: None,
        },
    }
}

async fn starts(hub: &HubRef, thread: ThreadId, item: Item) {
    let event = Event::ItemStarted {
        turn: "t1".into(),
        item,
    };
    hub.append(thread, None, now_ms(), event).await.unwrap();
}

async fn doing(hub: &HubRef, thread: ThreadId) -> Vec<Step> {
    let said = hub.doing_messages().await;
    said.into_iter()
        .find_map(|m| {
            let HubToApp::Doing { thread: t, steps } = m else {
                return None;
            };
            (t == thread).then_some(steps)
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn a_threads_last_steps_survive_a_restart_and_end_with_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let hub = open(dir.path()).await;
    let thread = working_thread(&hub).await;
    for n in 1..=7 {
        starts(&hub, thread, call(&format!("s{n}"), None, json!({}))).await;
    }
    starts(&hub, thread, call("inner", Some("s7"), json!({}))).await;
    let ids = |steps: Vec<Step>| steps.into_iter().map(|s| s.id).collect::<Vec<_>>();
    let last = ["s3", "s4", "s5", "s6", "s7"];
    assert_eq!(ids(doing(&hub, thread).await), last);

    drop(hub);
    let hub = open(dir.path()).await;
    assert_eq!(ids(doing(&hub, thread).await), last);

    let ended = Event::TurnCompleted {
        turn: "t1".into(),
        outcome: TurnOutcome::Completed,
        usage: None,
        error: None,
        anchor: None,
        resets_at: None,
        summary: None,
        session_lost: false,
    };
    hub.append(thread, None, now_ms(), ended).await.unwrap();
    assert!(doing(&hub, thread).await.is_empty());
}

#[tokio::test]
async fn a_step_carries_how_much_it_changes_but_never_the_text() {
    let dir = tempfile::tempdir().unwrap();
    let hub = open(dir.path()).await;
    let thread = working_thread(&hub).await;
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../../../web/tests/steps/changed.json")).unwrap();
    for c in &cases {
        starts(&hub, thread, call("s", None, c["input"].clone())).await;
        let step = doing(&hub, thread).await.remove(0);
        assert_eq!(
            (json!(step.added), json!(step.removed)),
            (c["added"].clone(), c["removed"].clone()),
            "{}",
            c["says"]
        );
        let sent = step.input.to_string();
        for heavy in ["old_string", "new_string", "content", "diff"] {
            assert!(!sent.contains(heavy), "{sent}");
        }
    }
}
