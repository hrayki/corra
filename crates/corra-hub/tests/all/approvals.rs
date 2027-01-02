use corra_hub::hub::HubRef;
use corra_proto::runner::HubMsg;
use corra_proto::*;
use tokio::sync::mpsc;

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
    let machine = new_id();
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: None,
        cwd: "~".into(),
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
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    (hub, t.id, machine)
}

async fn connect(hub: &HubRef, machine: MachineId) -> mpsc::UnboundedReceiver<HubMsg> {
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, Default::default()).await;
    rx
}

async fn ask(hub: &HubRef, thread: ThreadId, id: &str) {
    hub.append(
        thread,
        None,
        now_ms(),
        Event::Request {
            id: id.into(),
            turn: "a".into(),
            request: AgentRequest::ToolApproval {
                tool: "Bash".into(),
                input: serde_json::json!({ "command": "ls" }),
                reason: None,
                tool_call: None,
                for_session: false,
            },
        },
    )
    .await
    .unwrap();
}

fn allow() -> RequestResponse {
    RequestResponse::Allow { always: false }
}

fn forwarded(rx: &mut mpsc::UnboundedReceiver<HubMsg>) -> usize {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter(|m| matches!(m, HubMsg::Respond { .. }))
        .count()
}

#[tokio::test]
async fn an_answer_goes_once_and_only_to_a_request_still_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    let mut runner = connect(&hub, machine).await;

    ask(&hub, thread, "perm-1").await;
    hub.respond(thread, "perm-1".into(), allow()).await.unwrap();
    let again = hub
        .respond(
            thread,
            "perm-1".into(),
            RequestResponse::Deny { message: None },
        )
        .await;
    assert!(again.is_err(), "a second answer went through");
    assert_eq!(forwarded(&mut runner), 1);

    assert!(
        hub.respond(thread, "never-asked".into(), allow())
            .await
            .is_err()
    );

    ask(&hub, thread, "perm-2").await;
    hub.append(
        thread,
        None,
        now_ms(),
        Event::RequestResolved {
            id: "perm-2".into(),
            response: RequestResponse::Cancelled,
        },
    )
    .await
    .unwrap();
    assert!(hub.respond(thread, "perm-2".into(), allow()).await.is_err());
    assert_eq!(forwarded(&mut runner), 0);

    hub.detach_runner(machine);
    ask(&hub, thread, "perm-3").await;
    assert!(hub.respond(thread, "perm-3".into(), allow()).await.is_err());
    let mut runner = connect(&hub, machine).await;
    hub.respond(thread, "perm-3".into(), allow())
        .await
        .expect("an answer that never left couldn't be sent again");
    assert_eq!(forwarded(&mut runner), 1);
}
