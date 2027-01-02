use corra_hub::hub::HubRef;
use corra_proto::app::{HubToApp, Step};
use corra_proto::*;
use serde_json::json;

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
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    t.id
}

fn call(id: &str, parent: Option<&str>, status: ToolStatus) -> Item {
    Item {
        id: id.into(),
        parent: parent.map(Into::into),
        body: ItemBody::ToolCall {
            name: "Edit".into(),
            input: json!({ "file_path": id, "old_string": "secret", "new_string": "secret", "content": "secret" }),
            output: None,
            status,
            subagent: None,
        },
    }
}

async fn append(hub: &HubRef, thread: ThreadId, event: Event) {
    hub.append(thread, None, now_ms(), event).await.unwrap();
}

async fn starts(hub: &HubRef, thread: ThreadId, id: &str, parent: Option<&str>) {
    let item = call(id, parent, ToolStatus::Running);
    let turn = "t1".into();
    append(hub, thread, Event::ItemStarted { turn, item }).await;
}

async fn ends(hub: &HubRef, thread: ThreadId, id: &str) {
    let item = call(id, None, ToolStatus::Completed);
    let turn = "t1".into();
    append(hub, thread, Event::ItemCompleted { turn, item }).await;
}

async fn doing(hub: &HubRef, thread: ThreadId) -> Option<Step> {
    hub.doing_messages().await.into_iter().find_map(|m| {
        let HubToApp::Doing { thread: t, step } = m else {
            return None;
        };
        step.filter(|_| t == thread)
    })
}

#[tokio::test]
async fn a_working_threads_latest_step_survives_a_restart_and_ends_with_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let hub = open(dir.path()).await;
    let thread = working_thread(&hub).await;
    starts(&hub, thread, "first", None).await;
    starts(&hub, thread, "second", None).await;
    starts(&hub, thread, "inside", Some("second")).await;
    ends(&hub, thread, "first").await;
    let second = Step {
        name: "Edit".into(),
        input: json!({ "file_path": "second" }),
        status: ToolStatus::Running,
    };
    assert_eq!(doing(&hub, thread).await, Some(second.clone()));

    drop(hub);
    let hub = open(dir.path()).await;
    assert_eq!(doing(&hub, thread).await, Some(second));
    ends(&hub, thread, "second").await;
    let ended = doing(&hub, thread).await.unwrap();
    assert_eq!(ended.status, ToolStatus::Completed);

    let over = Event::TurnCompleted {
        turn: "t1".into(),
        outcome: TurnOutcome::Completed,
        usage: None,
        error: None,
        anchor: None,
        resets_at: None,
        summary: None,
        session_lost: false,
    };
    append(&hub, thread, over).await;
    assert_eq!(doing(&hub, thread).await, None);
}
