use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::routing::{get, put};
use axum::{Json, Router};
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
            action: "github.pr.merge".into(),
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
                response: RequestResponse::CANCELLED,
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
        nested: false,
        worktree: None,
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
    let dir = tempfile::tempdir().unwrap();
    let thread = left_open(dir.path(), None).await;

    let hub = open(dir.path()).await;
    assert_eq!(cancelled(&hub, thread).await, [OPEN]);
    assert!(
        notices(&hub, thread)
            .await
            .last()
            .unwrap()
            .contains("hub restarted")
    );
}

#[tokio::test]
async fn an_approval_left_open_while_the_runner_reported_running_is_closed_too() {
    let dir = tempfile::tempdir().unwrap();
    let thread = left_open(dir.path(), Some(ThreadStatus::Running)).await;

    let hub = open(dir.path()).await;
    assert_eq!(cancelled(&hub, thread).await, [OPEN]);
    assert!(
        notices(&hub, thread)
            .await
            .last()
            .unwrap()
            .contains("hub restarted")
    );
    assert!(open_hub_requests(&hub, thread).await.is_empty());

    let machine = new_id();
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, Default::default()).await;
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
    let late = hub
        .respond(
            thread,
            OPEN.into(),
            RequestResponse::Allow { always: false },
        )
        .await;
    assert!(late.is_err());
    assert!(
        std::iter::from_fn(|| rx.try_recv().ok()).all(|m| !matches!(m, HubMsg::Respond { .. })),
        "a hub request's answer went to the runner"
    );
}

type Merges = Arc<Mutex<Vec<Value>>>;

async fn fake_github() -> (String, Merges) {
    let merges: Merges = Default::default();
    let app = Router::new()
        .route(
            "/repos/o/r/pulls/7",
            get(|| async {
                Json(json!({
                    "number": 7,
                    "state": "open",
                    "merged_at": null,
                    "title": "Add the thing",
                    "head": { "ref": "feature", "sha": "a".repeat(40) },
                    "base": { "ref": "main" }
                }))
            }),
        )
        .route(
            "/repos/o/r/pulls/7/merge",
            put(
                |State(m): State<Merges>, Json(body): Json<Value>| async move {
                    m.lock().unwrap().push(body);
                    Json(json!({ "merged": true, "sha": "m".repeat(40), "message": "merged" }))
                },
            ),
        )
        .with_state(merges.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), merges)
}

struct Rig {
    dir: tempfile::TempDir,
    github: String,
    merges: Merges,
    pushes: tokio::sync::watch::Sender<usize>,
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
    hub.set_github_api(rig.github.clone());
    let pushes = rig.pushes.clone();
    let app = corra_hub::finish(built.router).layer(axum::middleware::from_fn(
        move |req: axum::extract::Request, next: axum::middleware::Next| {
            let pushes = pushes.clone();
            async move {
                if !req.uri().path().ends_with("/git-receive-pack") {
                    return next.run(req).await;
                }
                let (parts, body) = req.into_parts();
                let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
                pushes.send_modify(|n| *n += 1);
                next.run(axum::extract::Request::from_parts(parts, body.into()))
                    .await
            }
        },
    ));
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
    let (github, merges) = fake_github().await;
    let mut rig = Rig {
        dir: tempfile::tempdir().unwrap(),
        github,
        merges,
        pushes: tokio::sync::watch::channel(0).0,
        token: new_token("cm"),
        machine: new_id(),
        thread: new_id(),
    };
    let (url, hub) = serve(&rig).await;
    crate::sign_in_to_github(&hub, "fake").await;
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
            nested: false,
            worktree: None,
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

async fn result(ws: &mut Ws, id: u64) -> Result<Value, String> {
    loop {
        if let HubMsg::CallResult { id: i, ok, err } = next(ws).await
            && i == id
        {
            return match err {
                Some(e) => Err(e),
                None => Ok(ok.unwrap_or_default()),
            };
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
async fn a_merge_waiting_for_a_yes_survives_a_hub_restart() {
    let (rig, url, hub) = rig().await;
    let (mut ws, _) = connect(&rig, &url, vec![]).await;
    let request = call(&mut ws, &rig, 5, "github.pr.merge", json!({ "number": 7 })).await;
    drop(ws);

    let (url, hub) = restart(&rig, hub).await;
    assert_eq!(
        open_hub_requests(&hub, rig.thread).await,
        std::slice::from_ref(&request)
    );
    assert!(notices(&hub, rig.thread).await.is_empty());

    let (mut ws, before) = connect(&rig, &url, waiting(&rig, 5, &request)).await;
    assert!(
        before
            .iter()
            .any(|m| matches!(m, HubMsg::CallWaits { id: 5, request: r } if *r == request)),
        "{before:?}"
    );
    hub.respond(
        rig.thread,
        request.clone(),
        RequestResponse::Allow { always: false },
    )
    .await
    .unwrap();
    assert_eq!(result(&mut ws, 5).await.unwrap()["merged"], true);
    let merges = rig.merges.lock().unwrap().clone();
    assert_eq!(merges.len(), 1);
    assert_eq!(merges[0]["sha"], "a".repeat(40));
    assert_eq!(merges[0]["merge_method"], "squash");

    assert!(
        hub.respond(
            rig.thread,
            request.clone(),
            RequestResponse::Allow { always: false }
        )
        .await
        .is_err()
    );
    ws.close(None).await.unwrap();
    gone(&hub, rig.machine).await;
    let (_ws, before) = connect(&rig, &url, waiting(&rig, 5, &request)).await;
    assert!(
        before.iter().any(|m| matches!(
            m,
            HubMsg::CallResult {
                id: 5,
                err: Some(_),
                ..
            }
        )),
        "{before:?}"
    );
    assert_eq!(rig.merges.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_merge_declined_after_a_hub_restart_is_not_merged() {
    let (rig, url, hub) = rig().await;
    let (mut ws, _) = connect(&rig, &url, vec![]).await;
    let request = call(&mut ws, &rig, 3, "github.pr.merge", json!({ "number": 7 })).await;
    drop(ws);

    let (url, hub) = restart(&rig, hub).await;
    let (mut ws, _) = connect(&rig, &url, waiting(&rig, 3, &request)).await;
    hub.respond(rig.thread, request, RequestResponse::Deny { message: None })
        .await
        .unwrap();
    assert_eq!(
        result(&mut ws, 3).await.unwrap_err(),
        "The user declined this."
    );
    assert!(rig.merges.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_approval_whose_call_doesnt_come_back_after_a_restart_is_cancelled() {
    let (rig, url, hub) = rig().await;
    let (mut ws, _) = connect(&rig, &url, vec![]).await;
    let request = call(&mut ws, &rig, 1, "github.pr.merge", json!({ "number": 7 })).await;
    drop(ws);

    let (url, hub) = restart(&rig, hub).await;
    let early = hub
        .respond(
            rig.thread,
            request.clone(),
            RequestResponse::Allow { always: false },
        )
        .await
        .unwrap_err();
    assert!(early.to_string().contains("hasn't reconnected"), "{early}");
    assert_eq!(
        open_hub_requests(&hub, rig.thread).await,
        std::slice::from_ref(&request)
    );

    let (_ws, _) = connect(&rig, &url, vec![]).await;
    assert_eq!(
        cancelled(&hub, rig.thread).await,
        std::slice::from_ref(&request)
    );
    assert!(
        notices(&hub, rig.thread)
            .await
            .last()
            .unwrap()
            .contains("stopped waiting")
    );
    assert!(
        hub.respond(
            rig.thread,
            request,
            RequestResponse::Allow { always: false }
        )
        .await
        .is_err()
    );
    assert!(rig.merges.lock().unwrap().is_empty());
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
                body: RunnerRequest::Secret { name, value },
            } => {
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

fn push_body() -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/pushes/main.bin",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn push_grant(rig: &Rig) -> Option<i64> {
    use rusqlite::OptionalExtension;
    let commands = corra_hub::gitproxy::push_commands(&push_body()).unwrap();
    let key = corra_hub::gitproxy::approval_key("o/r", &commands, "main");
    crate::db_file(rig.dir.path())
        .query_row("SELECT at FROM push_grants WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()
        .unwrap()
}

fn push(rig: &Rig, url: &str) -> tokio::task::JoinHandle<String> {
    let req = reqwest::Client::new()
        .post(format!("{url}/git/o/r.git/git-receive-pack"))
        .bearer_auth(&rig.token)
        .header("content-type", "application/x-git-receive-pack-request")
        .body(push_body());
    tokio::spawn(async move { req.send().await.unwrap().text().await.unwrap() })
}

async fn asked(hub: &HubRef, thread: ThreadId) -> String {
    crate::until(hub, "the push asking", move || async move {
        !open_hub_requests(hub, thread).await.is_empty()
    })
    .await;
    open_hub_requests(hub, thread).await.pop().unwrap()
}

async fn pushed_before_restart(rig: &Rig, url: &str, hub: HubRef) -> (String, String, HubRef) {
    crate::seed_default_branch(rig.dir.path(), "o/r", "main");
    let first = push(rig, url);
    let request = asked(&hub, rig.thread).await;
    let (url, hub) = restart(rig, hub).await;
    let said = tokio::time::timeout(Duration::from_secs(10), first)
        .await
        .unwrap()
        .unwrap();
    assert!(said.contains("restarting"), "{said}");
    assert_eq!(
        open_hub_requests(&hub, rig.thread).await,
        std::slice::from_ref(&request)
    );
    (request, url, hub)
}

#[tokio::test]
async fn a_push_that_comes_in_while_the_hub_shuts_down_is_told_to_run_again() {
    let (rig, url, hub) = rig().await;
    crate::seed_default_branch(rig.dir.path(), "o/r", "main");
    hub.begin_shutdown();
    let said = tokio::time::timeout(Duration::from_secs(5), push(&rig, &url))
        .await
        .expect("the push waited past the shutdown")
        .unwrap();
    assert!(said.contains("the hub is restarting"), "{said}");
}

#[tokio::test]
async fn a_yes_after_a_hub_restart_lets_the_same_push_through() {
    let (rig, url, hub) = rig().await;
    let (request, _, hub) = pushed_before_restart(&rig, &url, hub).await;
    assert_eq!(push_grant(&rig), None);
    hub.respond(
        rig.thread,
        request,
        RequestResponse::Allow { always: false },
    )
    .await
    .unwrap();
    for _ in 0..100 {
        if push_grant(&rig).is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the yes didn't let the push through");
}

#[tokio::test]
async fn a_push_run_again_after_a_hub_restart_waits_on_the_same_card() {
    let (rig, url, hub) = rig().await;
    let (request, url, hub) = pushed_before_restart(&rig, &url, hub).await;
    let before = *rig.pushes.borrow();
    let again = push(&rig, &url);
    rig.pushes
        .subscribe()
        .wait_for(|n| *n > before)
        .await
        .unwrap();
    crate::all_quiet().await;
    assert!(!again.is_finished());
    assert_eq!(
        open_hub_requests(&hub, rig.thread).await,
        std::slice::from_ref(&request)
    );
    hub.respond(
        rig.thread,
        request,
        RequestResponse::Deny {
            message: Some("not before the release".into()),
        },
    )
    .await
    .unwrap();
    let said = tokio::time::timeout(Duration::from_secs(10), again)
        .await
        .unwrap()
        .unwrap();
    assert!(said.contains("not before the release"), "{said}");
    assert_eq!(push_grant(&rig), None);
    let asked: usize = hub
        .db()
        .events_after(rig.thread, 0, 1000)
        .await
        .unwrap()
        .iter()
        .filter(|e| matches!(e.event, Event::Request { .. }))
        .count();
    assert_eq!(asked, 1);
}

#[tokio::test]
async fn antigravity_usage_is_checked_on_a_working_machine_at_most_every_five_minutes() {
    let (rig, url, hub) = rig().await;
    let mut t = hub.db().thread(rig.thread).await.unwrap().unwrap();
    t.id = new_id();
    t.agent = AgentKind::Antigravity;
    t.status = ThreadStatus::Running;
    hub.db().insert_thread(&t).await.unwrap();
    let (mut ws, _) = connect(&rig, &url, vec![]).await;
    corra_hub::usage::antigravity::check(&hub, true).await;
    hub.set_thread_status(t.id, ThreadStatus::Running)
        .await
        .unwrap();

    corra_hub::usage::antigravity::check(&hub, true).await;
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

    corra_hub::usage::antigravity::check(&hub, true).await;
    corra_hub::usage::refresh_for(&hub, None).await;
    let after = crate::heard_once_quiet(&mut ws).await;
    assert!(
        !after.iter().any(|m| m.contains("agent_usage")),
        "checked Antigravity's usage again within a minute"
    );
}
