use corra_hub::hub::{HubRef, NewProject, RunnerConn};
use corra_proto::runner::HubMsg;
use corra_proto::*;
use serde_json::json;
use tokio::sync::mpsc;

fn open(dir: &std::path::Path) -> HubRef {
    corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
    })
    .unwrap()
    .state
    .hub
}

fn request(id: &str) -> Event {
    Event::Request {
        id: id.into(),
        turn: "turn".into(),
        request: AgentRequest::HubAction {
            action: "github.pr.merge".into(),
            input: json!({}),
        },
    }
}

fn cancelled(hub: &HubRef, thread: ThreadId) -> Vec<String> {
    hub.db
        .events_after(thread, 0, 1000)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.event {
            Event::RequestResolved {
                id,
                response: RequestResponse::Cancelled,
            } => Some(id),
            _ => None,
        })
        .collect()
}

fn notices(hub: &HubRef, thread: ThreadId) -> Vec<String> {
    hub.db
        .events_after(thread, 0, 1000)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.event {
            Event::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn open_hub_requests(hub: &HubRef, thread: ThreadId) -> Vec<String> {
    hub.db
        .open_requests(thread)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.event {
            Event::Request { id, .. } if id.starts_with("hub-") => Some(id),
            _ => None,
        })
        .collect()
}

fn left_open(dir: &std::path::Path, runner_said: Option<ThreadStatus>) -> ThreadId {
    let hub = open(dir);
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("existing".into()),
            ..Default::default()
        })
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
        created_at: 0,
        updated_at: 0,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
    };
    hub.db.insert_thread(&t).unwrap();
    for e in [
        request("hub-answered"),
        Event::RequestResolved {
            id: "hub-answered".into(),
            response: RequestResponse::Allow { always: false },
        },
        request("perm-from-claude"),
        request("hub-open"),
    ] {
        hub.append(t.id, None, now_ms(), e).unwrap();
    }
    assert_eq!(
        hub.db.thread(t.id).unwrap().unwrap().status,
        ThreadStatus::Waiting
    );
    if let Some(s) = runner_said {
        hub.runner_status(t.id, s).unwrap();
        assert_eq!(hub.db.thread(t.id).unwrap().unwrap().status, s);
    }
    hub.begin_shutdown();
    t.id
}

#[tokio::test]
async fn an_approval_left_open_by_a_restart_is_closed_with_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let thread = left_open(dir.path(), None);

    let hub = open(dir.path());
    assert_eq!(cancelled(&hub, thread), ["hub-open"]);
    assert!(
        notices(&hub, thread)
            .last()
            .unwrap()
            .contains("hub restarted")
    );
}

#[tokio::test]
async fn an_approval_left_open_while_the_runner_reported_running_is_closed_too() {
    let dir = tempfile::tempdir().unwrap();
    let thread = left_open(dir.path(), Some(ThreadStatus::Running));

    let hub = open(dir.path());
    assert_eq!(cancelled(&hub, thread), ["hub-open"]);
    assert!(
        notices(&hub, thread)
            .last()
            .unwrap()
            .contains("hub restarted")
    );
    assert!(open_hub_requests(&hub, thread).is_empty());

    let machine = new_id();
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.runners.lock().unwrap().insert(
        machine,
        RunnerConn {
            tx,
            live: Default::default(),
            prepared: Default::default(),
            conn_id: 1,
            takes: false,
            prompt: false,
        },
    );
    let mut t = hub.db.thread(thread).unwrap().unwrap();
    t.machine = Some(machine);
    hub.db.update_thread(&t).unwrap();
    let late = hub.respond(
        thread,
        "hub-open".into(),
        RequestResponse::Allow { always: false },
    );
    assert!(late.is_err());
    assert!(
        std::iter::from_fn(|| rx.try_recv().ok()).all(|m| !matches!(m, HubMsg::Respond { .. })),
        "a hub request's answer went to the runner"
    );
}
