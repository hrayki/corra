use std::net::SocketAddr;
use std::time::Duration;

use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, hash_token, new_token};
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest, RunningThread, WaitingCall};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const ANSWERED: &str = "hub-019b0000-0000-7000-8000-000000000001";
const OPEN: &str = "hub-019b0000-0000-7000-8000-000000000002";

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

fn request(id: &str) -> Event {
    Event::Request {
        id: id.into(),
        turn: "turn".into(),
        request: AgentRequest::HubAction {
            action: "secret.request".into(),
            input: json!({}),
        },
    }
}

async fn cancelled(hub: &HubRef, thread: ThreadId) -> Vec<String> {
    hub.db()
        .events_after(thread, 0, 1000)
        .await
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

async fn notices(hub: &HubRef, thread: ThreadId) -> Vec<String> {
    hub.db()
        .events_after(thread, 0, 1000)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.event {
            Event::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

async fn open_hub_requests(hub: &HubRef, thread: ThreadId) -> Vec<String> {
    hub.db()
        .open_requests(thread)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.event {
            Event::Request { id, .. } if id.starts_with("hub-") => Some(id),
            _ => None,
        })
        .collect()
}

async fn left_open(dir: &std::path::Path, runner_said: Option<ThreadStatus>) -> ThreadId {
    let hub = open(dir).await;
    let p = hub
        .create_project(NewProject {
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
        status: ThreadStatus::Running,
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
    for e in [
        request(ANSWERED),
        Event::RequestResolved {
            id: ANSWERED.into(),
            response: RequestResponse::Allow { always: false },
        },
        request("perm-from-claude"),
        request(OPEN),
    ] {
        hub.append(t.id, None, now_ms(), e).await.unwrap();
    }
    assert_eq!(
        hub.db().thread(t.id).await.unwrap().unwrap().status,
        ThreadStatus::Waiting
    );
    if let Some(s) = runner_said {
        hub.set_thread_status(t.id, s).await.unwrap();
        assert_eq!(hub.db().thread(t.id).await.unwrap().unwrap().status, s);
    }
    hub.begin_shutdown();
    t.id
}

#[tokio::test]
async fn an_approval_left_open_by_a_restart_is_closed_with_a_notice() {
    for runner_said in [None, Some(ThreadStatus::Running)] {
        let dir = tempfile::tempdir().unwrap();
        let thread = left_open(dir.path(), runner_said).await;

        let hub = open(dir.path()).await;
        assert_eq!(cancelled(&hub, thread).await, [OPEN]);
        assert!(!notices(&hub, thread).await.is_empty());
        assert!(open_hub_requests(&hub, thread).await.is_empty());

        let machine = new_id();
        let (tx, mut rx) = mpsc::unbounded_channel();
        hub.attach_runner(machine, tx, Default::default()).await;
        hub.db()
            .modify_thread(thread, move |t| {
                t.machine = Some(machine);
                true
            })
            .await
            .unwrap();
        let yes = RequestResponse::Allow { always: false };
        assert!(hub.respond(thread, OPEN.into(), yes).await.is_err());
        assert!(
            std::iter::from_fn(|| rx.try_recv().ok()).all(|m| !matches!(m, HubMsg::Respond { .. })),
            "a hub request's answer went to the runner"
        );
    }
}

struct Rig {
    dir: tempfile::TempDir,
    token: String,
    machine: MachineId,
    thread: ThreadId,
}

async fn serve(rig: &Rig) -> (String, HubRef) {
    let built = corra_hub::build(corra_hub::Options {
        data: rig.dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let app = corra_hub::finish(built.router);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (url, hub)
}

async fn rig() -> (Rig, String, HubRef) {
    let mut rig = Rig {
        dir: tempfile::tempdir().unwrap(),
        token: new_token("cm"),
        machine: new_id(),
        thread: new_id(),
    };
    let (url, hub) = serve(&rig).await;
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: "existing".into(),
            project: None,
            size: "existing".into(),
            disk_gb: None,
            token_hash: hash_token(&rig.token),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap();
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            repos: vec!["o/r".into()],
            machine: Some(m.id),
            provider: Some("existing".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    hub.db()
        .insert_thread(&Thread {
            id: rig.thread,
            project: p.id,
            title: "t".into(),
            agent: AgentKind::Claude,
            machine: Some(m.id),
            session_id: None,
            cwd: "~/projects/p".into(),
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
        })
        .await
        .unwrap();
    hub.append(
        rig.thread,
        None,
        now_ms(),
        Event::TurnStarted {
            turn: "turn".into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
    )
    .await
    .unwrap();
    rig.machine = m.id;
    (rig, url, hub)
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn send(ws: &mut Ws, m: &RunnerMsg) {
    ws.send(Message::Text(serde_json::to_string(m).unwrap().into()))
        .await
        .unwrap();
}

async fn next(ws: &mut Ws) -> HubMsg {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("the hub went quiet")
            .expect("the hub hung up")
            .unwrap();
        if let Message::Text(t) = m {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

async fn connect(rig: &Rig, url: &str, waiting: Vec<WaitingCall>) -> (Ws, Vec<HubMsg>) {
    let mut req = format!("{}/runner", url.replace("http://", "ws://"))
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "authorization",
        format!("Bearer {}", rig.token).parse().unwrap(),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    send(
        &mut ws,
        &RunnerMsg::Hello {
            protocol: PROTOCOL_VERSION,
            info: MachineInfo {
                runner_api: Some(corra_proto::RUNNER_API),
                ..Default::default()
            },
            threads: vec![RunningThread {
                thread: rig.thread,
                last_seq: 0,
                status: ThreadStatus::Running,
                agents: None,
                commands: None,
            }],
            waiting,
            unsaved: vec![],
            fresh: false,
            copy: false,
            terms: vec![],
        },
    )
    .await;
    let mut before = vec![];
    loop {
        match next(&mut ws).await {
            HubMsg::Welcome { .. } => return (ws, before),
            m => before.push(m),
        }
    }
}

async fn call(ws: &mut Ws, rig: &Rig, id: u64, action: &str, input: Value) -> String {
    send(
        ws,
        &RunnerMsg::Call {
            id,
            thread: rig.thread,
            turn: "turn".into(),
            action: action.into(),
            input,
        },
    )
    .await;
    loop {
        match next(ws).await {
            HubMsg::CallWaits { id: i, request } if i == id => return request,
            HubMsg::CallResult { id: i, ok, err } if i == id => {
                panic!("the call ended without asking: {ok:?} {err:?}")
            }
            _ => {}
        }
    }
}

async fn gone(hub: &HubRef, machine: MachineId) {
    for _ in 0..200 {
        if !hub.runner_connected(machine) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the runner's connection never closed");
}

async fn restart(rig: &Rig, hub: HubRef) -> (String, HubRef) {
    hub.begin_shutdown();
    gone(&hub, rig.machine).await;
    serve(rig).await
}

fn waiting(rig: &Rig, id: u64, request: &str) -> Vec<WaitingCall> {
    vec![WaitingCall {
        id,
        thread: rig.thread,
        request: request.into(),
    }]
}

#[tokio::test]
async fn an_approval_whose_call_doesnt_come_back_after_a_restart_is_cancelled() {
    let (rig, url, hub) = rig().await;
    let (mut ws, _) = connect(&rig, &url, vec![]).await;
    let request = call(
        &mut ws,
        &rig,
        1,
        "secret.request",
        json!({ "name": "API_KEY", "why": "to deploy" }),
    )
    .await;
    drop(ws);

    let (url, hub) = restart(&rig, hub).await;
    let early = hub
        .respond(
            rig.thread,
            request.clone(),
            RequestResponse::Allow { always: false },
        )
        .await;
    assert!(early.is_err());
    assert_eq!(
        open_hub_requests(&hub, rig.thread).await,
        std::slice::from_ref(&request)
    );

    let (_ws, _) = connect(&rig, &url, vec![]).await;
    assert_eq!(
        cancelled(&hub, rig.thread).await,
        std::slice::from_ref(&request)
    );
    assert!(!notices(&hub, rig.thread).await.is_empty());
    assert!(
        hub.respond(
            rig.thread,
            request,
            RequestResponse::Allow { always: false }
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn a_secret_request_survives_a_hub_restart() {
    let (rig, url, hub) = rig().await;
    let (mut ws, _) = connect(&rig, &url, vec![]).await;
    let request = call(
        &mut ws,
        &rig,
        9,
        "secret.request",
        json!({ "name": "API_KEY", "why": "to call the API" }),
    )
    .await;
    drop(ws);

    let (url, hub) = restart(&rig, hub).await;
    let (mut ws, _) = connect(&rig, &url, waiting(&rig, 9, &request)).await;
    hub.answer_secret(rig.thread, request, "s3cr3t".into())
        .await
        .unwrap();
    loop {
        match next(&mut ws).await {
            HubMsg::Request {
                id,
                body:
                    RunnerRequest::Secret {
                        thread,
                        name,
                        value,
                    },
            } => {
                assert_eq!(thread, rig.thread);
                assert_eq!((name.as_str(), value.as_str()), ("API_KEY", "s3cr3t"));
                send(
                    &mut ws,
                    &RunnerMsg::Reply {
                        id,
                        ok: Some(json!({ "path": "/home/me/.corra/secrets/API_KEY" })),
                        err: None,
                    },
                )
                .await;
            }
            HubMsg::CallResult { id: 9, ok, err } => {
                assert_eq!(err, None);
                assert_eq!(ok.unwrap()["file"], "/home/me/.corra/secrets/API_KEY");
                break;
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn antigravity_usage_is_read_from_a_working_machine() {
    let (rig, url, hub) = rig().await;
    let mut t = hub.db().thread(rig.thread).await.unwrap().unwrap();
    t.id = new_id();
    t.agent = AgentKind::Antigravity;
    t.status = ThreadStatus::Running;
    hub.db().insert_thread(&t).await.unwrap();
    let (mut ws, _) = connect(&rig, &url, vec![]).await;
    corra_hub::usage::antigravity::check(&hub, corra_hub::usage::Why::DuringTurns).await;
    hub.set_thread_status(t.id, ThreadStatus::Running)
        .await
        .unwrap();

    corra_hub::usage::antigravity::check(&hub, corra_hub::usage::Why::DuringTurns).await;
    let id = loop {
        if let HubMsg::Request {
            id,
            body: RunnerRequest::AgentUsage { agent },
        } = next(&mut ws).await
        {
            assert_eq!(agent, AgentKind::Antigravity);
            break id;
        }
    };
    let usage = AgentUsage {
        source: None,
        account: None,
        agent: AgentKind::Antigravity,
        updated_at: now_ms(),
        windows: vec![UsageWindow {
            source: None,
            key: "gemini-5h".into(),
            label: "Gemini 5-hour".into(),
            used_pct: Some(42.0),
            resets_at: Some(now_ms() + 3_600_000),
            blocked: false,
            detail: None,
        }],
        error: None,
        refreshable: false,
        complete: false,
    };
    send(
        &mut ws,
        &RunnerMsg::Reply {
            id,
            ok: Some(serde_json::to_value(&usage).unwrap()),
            err: None,
        },
    )
    .await;
    let h = &hub;
    crate::until(&hub, "the usage reading arriving", move || async move {
        corra_hub::usage::load(h, AgentKind::Antigravity, now_ms())
            .await
            .is_some_and(|u| u.windows.first().is_some_and(|w| w.used_pct == Some(42.0)))
    })
    .await;
}
