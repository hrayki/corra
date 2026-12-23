use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use corra_hub::calls::exec_call;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, ProjectChange, ThreadChange};
use corra_proto::app::AppCall;
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

pub(super) const VALUE: &str = "cloud-value-7f3a9c";

type Merged = Arc<Mutex<Vec<String>>>;

async fn repo(Path((owner, name)): Path<(String, String)>) -> Result<Json<Value>, StatusCode> {
    let full = format!("{owner}/{name}")
        .to_lowercase()
        .replace("/old-", "/");
    if ["acme/api", "acme/site", "acme/docs", "other/site"].contains(&full.as_str()) {
        Ok(Json(json!({
            "full_name": full,
            "default_branch": "main",
            "private": full != "acme/docs",
            "permissions": { "pull": true, "push": full != "acme/docs" }
        })))
    } else if full == "acme/blocked" {
        Err(StatusCode::FORBIDDEN)
    } else {
        Err(StatusCode::NOT_FOUND)
    }
}

async fn merge(
    State(merged): State<Merged>,
    Path((owner, name)): Path<(String, String)>,
) -> Json<Value> {
    merged.lock().unwrap().push(format!("{owner}/{name}"));
    Json(json!({ "merged": true }))
}

async fn fake_github() -> (String, Merged) {
    let merged = Merged::default();
    let app = Router::new()
        .route("/repos/{owner}/{name}", get(repo))
        .route(
            "/user/repos",
            get(|| async {
                Json(json!([
                    { "full_name": "acme/api", "private": true },
                    { "full_name": "acme/site", "private": true },
                    { "full_name": "acme/docs", "private": false },
                    { "full_name": "acme/handbook", "private": false }
                ]))
            }),
        )
        .route(
            "/repos/{owner}/{name}/pulls/7",
            get(|| async {
                Json(json!({
                    "number": 7, "state": "open", "merged_at": null, "title": "Add it",
                    "head": { "ref": "feature", "sha": "a".repeat(40) }, "base": { "ref": "main" }
                }))
            }),
        )
        .route("/repos/{owner}/{name}/pulls/7/merge", put(merge))
        .with_state(merged.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, merged)
}

pub(super) struct Rig {
    pub(super) dir: tempfile::TempDir,
    pub(super) hub: HubRef,
    pub(super) url: String,
    pub(super) merged: Merged,
    pub(super) project: Project,
    pub(super) cloud: MachineId,
    pub(super) runner: mpsc::UnboundedReceiver<HubMsg>,
    pub(super) asker: Thread,
}

pub(super) async fn serve(dir: &std::path::Path) -> (HubRef, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: url.clone(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    tokio::spawn(async move { axum::serve(listener, built.router).await.unwrap() });
    (hub, url)
}

pub(super) async fn machine(
    hub: &HubRef,
    name: &str,
    provider: &str,
    project: Option<ProjectId>,
) -> Machine {
    hub.db()
        .insert_machine(NewMachine {
            name: name.into(),
            provider: provider.into(),
            project,
            size: "4x8".into(),
            disk_gb: None,
            token_hash: format!("hash-{name}"),
            provider_ref: Some(format!("ref-{name}")),
            status: MachineStatus::Connected,
            kind: (provider != EXISTING_PROVIDER).then(|| "vm".into()),
        })
        .await
        .unwrap()
}

pub(super) async fn thread(
    hub: &HubRef,
    project: ProjectId,
    machine: MachineId,
    title: &str,
) -> Thread {
    let t = Thread {
        id: new_id(),
        project,
        title: title.into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: Some(format!("session-{}", title.replace(' ', "-"))),
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: now_ms(),
        updated_at: now_ms(),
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

pub(super) async fn turn_starts(hub: &HubRef, thread: ThreadId, turn: &str) {
    let event = Event::TurnStarted {
        turn: turn.into(),
        input: vec![InputPart::Text { text: "go".into() }],
        settings: AgentSettings::default(),
        cause: None,
    };
    hub.append(thread, None, now_ms(), event).await.unwrap();
}

pub(super) async fn turn_ends(hub: &HubRef, thread: ThreadId, turn: &str) {
    let event = Event::TurnCompleted {
        turn: turn.into(),
        outcome: TurnOutcome::Completed,
        usage: None,
        error: None,
        anchor: Some(format!("after-{turn}")),
        resets_at: None,
        summary: None,
        session_lost: false,
    };
    hub.append(thread, None, now_ms(), event).await.unwrap();
}

pub(super) async fn turn_says(hub: &HubRef, thread: ThreadId, turn: &str, text: &str) {
    let event = Event::ItemCompleted {
        turn: turn.into(),
        item: Item {
            id: format!("{turn}-said"),
            parent: None,
            body: ItemBody::AgentMessage { text: text.into() },
        },
    };
    hub.append(thread, None, now_ms(), event).await.unwrap();
}

pub(super) async fn attach(hub: &HubRef, machine: MachineId) -> mpsc::UnboundedReceiver<HubMsg> {
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, HashSet::new()).await;
    rx
}

pub(super) async fn rig_with(allow_main: bool) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let (hub, url) = serve(dir.path()).await;
    let (github, merged) = fake_github().await;
    hub.set_github_api(github);
    crate::sign_in_to_github(&hub, "fake").await;
    hub.save_env(None, "Cloud token", "CLOUD_TOKEN", Some(VALUE))
        .await
        .unwrap();
    hub.save_env(None, "Cloud account", "CLOUD_ACCOUNT", Some("acct-1"))
        .await
        .unwrap();
    let project = hub
        .create_project(NewProject {
            name: "site".into(),
            repos: vec!["acme/site".into()],
            provider: Some("modal".into()),
            kind: Some("vm".into()),
            allow_main,
            ..Default::default()
        })
        .await
        .unwrap();
    let cloud = machine(&hub, "cloud", "modal", Some(project.id)).await.id;
    let runner = attach(&hub, cloud).await;
    let asker = thread(&hub, project.id, cloud, "asker").await;
    turn_starts(&hub, asker.id, "t1").await;
    Rig {
        dir,
        hub,
        url,
        merged,
        project,
        cloud,
        runner,
        asker,
    }
}

pub(super) async fn rig() -> Rig {
    rig_with(false).await
}

pub(super) async fn call(
    hub: &HubRef,
    t: &Thread,
    action: &str,
    input: Value,
) -> anyhow::Result<Value> {
    corra_hub::tools::call(hub, t.machine.unwrap(), t.id, "t1", action, input).await
}

pub(super) async fn ask(r: &Rig, input: Value) -> String {
    let mut input = input;
    input["why"] = json!("deploy the site");
    let answer = call(&r.hub, &r.asker, "access.request", input)
        .await
        .unwrap();
    assert_eq!(answer["status"], "waiting", "{answer}");
    answer["request"].as_str().unwrap().to_string()
}

pub(super) async fn shown(hub: &HubRef, thread: ThreadId, request: &str) -> Value {
    hub.db()
        .events_after(thread, 0, 1000)
        .await
        .unwrap()
        .into_iter()
        .find_map(|e| match serde_json::to_value(e.event).unwrap() {
            v if v["kind"] == "request" && v["id"] == request => {
                Some(v["request"]["input"].clone())
            }
            _ => None,
        })
        .unwrap_or_default()
}

pub(super) async fn respond_to(
    hub: &HubRef,
    thread: ThreadId,
    request: &str,
    response: Value,
    shown: Value,
) -> anyhow::Result<()> {
    let mut call =
        json!({ "op": "respond", "thread": thread, "request": request, "response": response });
    if shown["things"].is_array() {
        call["shown"] = shown;
    }
    exec_call(hub, serde_json::from_value(call).unwrap())
        .await
        .map(drop)
}

pub(super) async fn respond(
    hub: &HubRef,
    thread: ThreadId,
    request: &str,
    response: RequestResponse,
) -> anyhow::Result<()> {
    let shown = shown(hub, thread, request).await;
    let response = serde_json::to_value(response).unwrap();
    respond_to(hub, thread, request, response, shown).await
}

pub(super) async fn allow(r: &Rig, request: &str) {
    let yes = RequestResponse::Allow { always: false };
    respond(&r.hub, r.asker.id, request, yes).await.unwrap();
}

pub(super) async fn lend(r: &Rig, input: Value) -> String {
    let request = ask(r, input).await;
    allow(r, &request).await;
    request
}

pub(super) async fn end_now(r: &Rig, request: &str) -> anyhow::Result<()> {
    let call = AppCall::EndAccess {
        thread: r.asker.id,
        request: request.into(),
    };
    exec_call(&r.hub, call).await.map(drop)
}

async fn answers(hub: &HubRef, thread: ThreadId, request: &str) -> Vec<RequestResponse> {
    hub.db()
        .events_after(thread, 0, 1000)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| {
            if let Event::RequestResolved { id, response } = e.event
                && id == request
            {
                Some(response)
            } else {
                None
            }
        })
        .collect()
}

pub(super) async fn status(hub: &HubRef, thread: ThreadId) -> ThreadStatus {
    hub.db().thread(thread).await.unwrap().unwrap().status
}

pub(super) async fn request_waits(hub: &HubRef, thread: ThreadId, request: &str) -> bool {
    let open = hub.db().open_requests(thread).await.unwrap();
    open.iter()
        .any(|e| matches!(&e.event, Event::Request { id, .. } if id == request))
}

pub(super) fn text_of(input: &[InputPart]) -> String {
    corra_hub::hub::input_text(input)
}

pub(super) async fn next(
    hub: &HubRef,
    machine: MachineId,
    runner: &mut mpsc::UnboundedReceiver<HubMsg>,
) -> HubMsg {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), runner.recv())
            .await
            .expect("the runner heard nothing more")
            .unwrap();
        if let HubMsg::Request { id, body } = &msg {
            let title = matches!(body, RunnerRequest::Title { .. });
            let answer = if title {
                json!({ "title": "" })
            } else {
                json!({ "ok": true, "log": "" })
            };
            hub.resolve_pending(machine, *id, Ok(answer));
        }
        if matches!(
            msg,
            HubMsg::Prompt { .. }
                | HubMsg::Request {
                    body: RunnerRequest::GiveAccess { .. } | RunnerRequest::EndAccess { .. },
                    ..
                }
        ) {
            return msg;
        }
    }
}

pub(super) fn deleted(msg: &HubMsg) -> Option<&str> {
    if let HubMsg::Request {
        body: RunnerRequest::EndAccess { file },
        ..
    } = msg
    {
        Some(file)
    } else {
        None
    }
}

pub(super) async fn heard(r: &mut Rig) -> HubMsg {
    next(&r.hub, r.cloud, &mut r.runner).await
}

pub(super) async fn told(r: &mut Rig) -> String {
    loop {
        if let HubMsg::Prompt {
            input, delivery, ..
        } = heard(r).await
        {
            r.hub.took(&delivery).await;
            return text_of(&input);
        }
    }
}

async fn given(r: &mut Rig) -> (String, Vec<(String, String)>) {
    let HubMsg::Request {
        body: RunnerRequest::GiveAccess { file, env, .. },
        ..
    } = heard(r).await
    else {
        panic!("the env vars never came");
    };
    (file, env)
}

pub(super) fn reads(v: anyhow::Result<Value>) -> String {
    v.map_or_else(|e| format!("{e:#}"), |v| panic!("went through: {v}"))
}

#[tokio::test]
async fn allowed_env_vars_reach_the_running_turn_and_go_when_the_user_ends_them() {
    let mut r = rig().await;
    let wanted = json!({ "env": ["CLOUD_TOKEN", "cloud account"], "hours": 3 });
    let request = ask(&r, wanted.clone()).await;
    assert_eq!(ask(&r, json!({ "env": ["Cloud token"] })).await, request);
    let open = r.hub.db().open_requests(r.asker.id).await.unwrap();
    assert_eq!(open.len(), 1);
    let Event::Request {
        request: AgentRequest::HubAction { input, .. },
        ..
    } = &open[0].event
    else {
        panic!("{open:?}");
    };
    let shown: AccessAsk = serde_json::from_value(input.clone()).unwrap();
    assert_eq!(
        (
            shown.project.as_str(),
            shown.why.as_str(),
            shown.hours,
            shown.always
        ),
        ("site", "deploy the site", 3, true)
    );
    assert_eq!(status(&r.hub, r.asker.id).await, ThreadStatus::Running);
    assert!(r.hub.live_access(r.asker.id).await.unwrap().is_empty());

    allow(&r, &request).await;
    let (file, env) = given(&mut r).await;
    assert_eq!(
        env,
        [
            ("CLOUD_TOKEN".to_string(), VALUE.to_string()),
            ("CLOUD_ACCOUNT".to_string(), "acct-1".to_string())
        ]
    );
    let text = told(&mut r).await;
    assert!(
        text.contains(&format!("( . {ACCESS_DIR}/{file} && command )")),
        "{text}"
    );
    assert!(!text.contains(VALUE));
    assert_eq!(status(&r.hub, r.asker.id).await, ThreadStatus::Running);
    let left = r.hub.live_access(r.asker.id).await.unwrap()[0].until - now_ms();
    assert!((3 * 3_600_000 - 60_000..=3 * 3_600_000).contains(&left));

    let (hub, asker) = (r.hub.clone(), r.asker.clone());
    let again = tokio::spawn(async move {
        let what = json!({ "env": ["CLOUD_TOKEN"], "why": "more" });
        call(&hub, &asker, "access.request", what).await.unwrap()
    });
    assert_eq!(given(&mut r).await.0, file);
    let again = again.await.unwrap();
    assert_eq!(again["status"], "allowed");
    assert!(!again.to_string().contains(VALUE));

    let events = r.hub.db().events_after(r.asker.id, 0, 1000).await.unwrap();
    assert!(!serde_json::to_string(&events).unwrap().contains(VALUE));
    let snapshot = r.dir.path().join("snapshot.db");
    crate::db_file(r.dir.path())
        .execute("VACUUM INTO ?1", [snapshot.to_string_lossy().to_string()])
        .unwrap();
    let bytes = std::fs::read(&snapshot).unwrap();
    assert!(!bytes.windows(VALUE.len()).any(|w| w == VALUE.as_bytes()));

    end_now(&r, &request).await.unwrap();
    assert!(r.hub.live_access(r.asker.id).await.unwrap().is_empty());
    assert_eq!(deleted(&heard(&mut r).await), Some(file.as_str()));
    assert!(told(&mut r).await.contains("has ended: the user ended it"));
    assert_eq!(
        answers(&r.hub, r.asker.id, &request).await,
        [
            RequestResponse::Allow { always: false },
            RequestResponse::Cancelled {
                why: Some(AccessEnd::User)
            }
        ]
    );
    assert!(end_now(&r, &request).await.is_err());
}

#[tokio::test]
async fn a_card_outlives_its_turn_and_holds_up_nothing() {
    let mut r = rig().await;
    let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    turn_ends(&r.hub, r.asker.id, "t1").await;
    r.hub
        .runner_status(r.asker.id, ThreadStatus::Idle)
        .await
        .unwrap();
    assert_eq!(status(&r.hub, r.asker.id).await, ThreadStatus::Idle);

    let words = vec![InputPart::Text {
        text: "carry on".into(),
    }];
    r.hub.send(r.asker.id, words, None, true).await.unwrap();
    assert_eq!(told(&mut r).await, "carry on");
    turn_starts(&r.hub, r.asker.id, "t2").await;
    assert_eq!(status(&r.hub, r.asker.id).await, ThreadStatus::Running);
    turn_ends(&r.hub, r.asker.id, "t2").await;

    allow(&r, &request).await;
    given(&mut r).await;
    assert!(told(&mut r).await.contains("The user allowed Cloud token"));
}

#[tokio::test]
async fn a_request_survives_a_restart_and_a_runner_that_comes_back() {
    let r = rig().await;
    let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    let Rig { dir, hub, .. } = r;
    hub.begin_shutdown();
    drop(hub);
    let (hub, _) = serve(dir.path()).await;
    let (tx, mut runner) = mpsc::unbounded_channel();
    hub.runner_hello(r.cloud, 1, &tx, hello()).await.unwrap();
    assert!(request_waits(&hub, r.asker.id, &request).await);
    let yes = RequestResponse::Allow { always: false };
    respond(&hub, r.asker.id, &request, yes).await.unwrap();
    let HubMsg::Request {
        body: RunnerRequest::GiveAccess { file, .. },
        ..
    } = next(&hub, r.cloud, &mut runner).await
    else {
        panic!("the env vars never came");
    };

    hub.detach_runner(r.cloud);
    let listed = async |hub: &HubRef, conn: u64| {
        let (tx, mut rx) = mpsc::unbounded_channel();
        hub.runner_hello(r.cloud, conn, &tx, hello()).await.unwrap();
        loop {
            if let HubMsg::Welcome { access, .. } = rx.recv().await.unwrap() {
                hub.detach_runner(r.cloud);
                return access.unwrap();
            }
        }
    };
    assert_eq!(listed(&hub, 2).await, [file]);
    let settle = ThreadChange {
        settled: Some(true),
        ..Default::default()
    };
    hub.change_thread(r.asker.id, settle).await.unwrap();
    assert!(listed(&hub, 3).await.is_empty());
}

pub(super) fn hello() -> RunnerMsg {
    RunnerMsg::Hello {
        protocol: PROTOCOL_VERSION,
        info: MachineInfo {
            runner_api: Some(RUNNER_API),
            ..Default::default()
        },
        threads: vec![],
        waiting: vec![],
        unsaved: vec![],
        fresh: false,
        copy: false,
        terms: vec![],
    }
}

#[tokio::test]
async fn nothing_but_the_user_in_the_asking_thread_answers() {
    let mut r = rig().await;
    let other = thread(&r.hub, r.project.id, r.cloud, "other").await;
    let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    let yes = RequestResponse::Allow { always: false };

    assert!(
        respond(&r.hub, other.id, &request, yes.clone())
            .await
            .is_err()
    );
    for wrong in [
        RequestResponse::CANCELLED,
        RequestResponse::Answers { answers: vec![] },
        RequestResponse::Cancelled {
            why: Some(AccessEnd::User),
        },
    ] {
        assert!(respond(&r.hub, r.asker.id, &request, wrong).await.is_err());
    }

    let (tx, _acks) = mpsc::unbounded_channel();
    let harmless =
        json!({ "project": "site", "things": [], "why": "x", "hours": 1, "always": false });
    for (seq, event) in [
        Event::RequestResolved {
            id: request.clone(),
            response: yes.clone(),
        },
        Event::Request {
            id: request.clone(),
            turn: "t1".into(),
            request: AgentRequest::HubAction {
                action: ACCESS_REQUEST.into(),
                input: harmless.clone(),
            },
        },
        Event::Request {
            id: "made-up".into(),
            turn: "t1".into(),
            request: AgentRequest::HubAction {
                action: ACCESS_REQUEST.into(),
                input: harmless,
            },
        },
    ]
    .into_iter()
    .enumerate()
    {
        let msg = RunnerMsg::Event {
            thread: r.asker.id,
            seq: seq as i64 + 1,
            ts: now_ms(),
            event,
        };
        r.hub.from_runner(r.cloud, &tx, msg).await.unwrap();
    }
    assert!(answers(&r.hub, r.asker.id, &request).await.is_empty());
    assert_eq!(r.hub.db().open_requests(r.asker.id).await.unwrap().len(), 1);
    assert!(r.hub.live_access(r.asker.id).await.unwrap().is_empty());

    let ops = r
        .hub
        .create_project(NewProject {
            name: "ops".into(),
            provider: Some("modal".into()),
            trusted: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let ops_box = machine(&r.hub, "ops-box", "modal", Some(ops.id)).await.id;
    let manager = thread(&r.hub, ops.id, ops_box, "manager").await;
    let offered = async |p: &Project| {
        corra_hub::tools::defs_for(&r.hub, p)
            .await
            .iter()
            .any(|d| d.action == "access.request")
    };
    assert!(offered(&r.project).await && !offered(&ops).await);
    let asked = call(
        &r.hub,
        &manager,
        "access.request",
        json!({ "env": ["CLOUD_TOKEN"], "why": "x" }),
    );
    assert!(reads(asked.await).contains("has no tool access_request"));

    respond(
        &r.hub,
        r.asker.id,
        &request,
        RequestResponse::Deny { message: None },
    )
    .await
    .unwrap();
    assert!(told(&mut r).await.contains("said no to Cloud token"));
    assert!(respond(&r.hub, r.asker.id, &request, yes).await.is_err());
    assert!(r.hub.live_access(r.asker.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn what_changed_since_the_card_was_shown_is_not_allowed() {
    let r = rig().await;
    let laptop = machine(&r.hub, "laptop", EXISTING_PROVIDER, None).await;
    let key = |label: &str| {
        let (hub, label) = (r.hub.clone(), label.to_string());
        async move {
            let saved = hub.env_secrets().await.unwrap();
            saved.into_iter().find(|e| e.label == label).unwrap().key
        }
    };
    let token = key("Cloud token").await;
    let account = key("Cloud account").await;

    let by_var = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    r.hub
        .save_env(Some(&token), "Cloud token", "OTHER_TOKEN", None)
        .await
        .unwrap();
    let removed = ask(&r, json!({ "env": ["CLOUD_ACCOUNT"] })).await;
    r.hub.delete_env(&account).await.unwrap();
    let renamed = ask(&r, json!({ "computers": ["laptop"] })).await;
    r.hub
        .change_machine(laptop.id, Some("old laptop"), None, None)
        .await
        .unwrap();
    for request in [by_var, removed, renamed] {
        let yes = RequestResponse::Allow { always: false };
        let refused = respond(&r.hub, r.asker.id, &request, yes).await;
        let why = refused.unwrap_err().to_string();
        assert!(why.contains("changed or removed"), "{why}");
        assert_eq!(
            answers(&r.hub, r.asker.id, &request).await,
            [RequestResponse::CANCELLED]
        );
    }
    assert!(r.hub.live_access(r.asker.id).await.unwrap().is_empty());
}

async fn git(r: &Rig, repo: &str, as_thread: Option<ThreadId>) -> String {
    let token = r.hub.git_token(r.cloud).await.unwrap();
    let mut req = reqwest::Client::new()
        .get(format!(
            "{}/git/{repo}.git/info/refs?service=git-upload-pack",
            r.url
        ))
        .bearer_auth(token);
    if let Some(t) = as_thread {
        req = req.header("x-corra-thread", t.to_string());
    }
    req.send().await.unwrap().text().await.unwrap()
}

fn push(r: &Rig, token: &str, body: Vec<u8>) -> tokio::task::JoinHandle<String> {
    let req = reqwest::Client::new()
        .post(format!("{}/git/acme/api.git/git-receive-pack", r.url))
        .bearer_auth(token)
        .header("x-corra-thread", r.asker.id.to_string())
        .body(body);
    tokio::spawn(async move {
        let bytes = req.send().await.unwrap().bytes().await.unwrap();
        String::from_utf8_lossy(&bytes).to_string()
    })
}

pub(super) async fn card(hub: &HubRef, thread: ThreadId, wanted: &str) -> String {
    let find = |events: Vec<StoredEvent>| {
        events.into_iter().find_map(|e| {
            if let Event::Request {
                id,
                request: AgentRequest::HubAction { action, .. },
                ..
            } = e.event
                && action == wanted
            {
                Some(id)
            } else {
                None
            }
        })
    };
    crate::until(hub, wanted, || async {
        find(hub.db().open_requests(thread).await.unwrap()).is_some()
    })
    .await;
    find(hub.db().open_requests(thread).await.unwrap()).unwrap()
}

#[tokio::test]
async fn a_lent_repo_is_the_asking_threads_alone_until_it_ends() {
    let r = rig().await;
    let other = thread(&r.hub, r.project.id, r.cloud, "other").await;
    turn_starts(&r.hub, other.id, "t1").await;
    let refused = "acme/api isn't one of this machine's project repos";
    assert!(
        git(&r, "acme/api", Some(r.asker.id))
            .await
            .contains(refused)
    );
    let request = lend(&r, json!({ "repos": ["Acme/API"] })).await;
    r.hub
        .secrets()
        .delete(corra_hub::keys::GITHUB_SIGN_IN)
        .await
        .unwrap();
    let passed = "isn't signed in to GitHub";
    assert!(git(&r, "acme/api", Some(r.asker.id)).await.contains(passed));
    assert!(git(&r, "acme/api", Some(other.id)).await.contains(refused));
    assert!(git(&r, "acme/api", None).await.contains(refused));
    assert!(
        git(&r, "other/site", Some(r.asker.id))
            .await
            .contains("isn't one of")
    );
    crate::sign_in_to_github(&r.hub, "fake").await;

    let view = json!({ "repo": "acme/api", "number": 7 });
    let theirs = call(&r.hub, &other, "github.pr.merge", view.clone()).await;
    assert!(reads(theirs).contains("isn't one of this project's repos"));

    turn_ends(&r.hub, r.asker.id, "t1").await;
    let fork = r.hub.fork_thread(r.asker.id, None).await.unwrap();
    assert!(r.hub.lent_repos(fork.id).await.unwrap().is_empty());
    assert_eq!(
        answers(&r.hub, fork.id, &request).await.last(),
        Some(&RequestResponse::Cancelled {
            why: Some(AccessEnd::Fork)
        })
    );
    assert!(
        respond(
            &r.hub,
            fork.id,
            &request,
            RequestResponse::Allow { always: true }
        )
        .await
        .is_err()
    );

    crate::db_file(r.dir.path())
        .execute("UPDATE access_grants SET until = ?1", [now_ms() - 1])
        .unwrap();
    assert!(
        git(&r, "acme/api", Some(r.asker.id))
            .await
            .contains(refused)
    );
    let late = call(&r.hub, &r.asker, "github.pr.merge", view).await;
    assert!(reads(late).contains("isn't one of this project's repos"));
    r.hub.end_due_access(now_ms()).await.unwrap();
    assert_eq!(
        answers(&r.hub, r.asker.id, &request).await.last(),
        Some(&RequestResponse::Cancelled {
            why: Some(AccessEnd::Time)
        })
    );
}

#[tokio::test]
async fn the_default_branch_and_merges_of_a_lent_repo_ask_even_where_the_project_never_does() {
    let r = rig_with(true).await;
    crate::seed_default_branch(r.dir.path(), "acme/api", "main");
    let request = lend(&r, json!({ "repos": ["acme/api"] })).await;
    let token = r.hub.git_token(r.cloud).await.unwrap();
    let main = std::fs::read(format!(
        "{}/tests/pushes/main.bin",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();

    let refused = push(&r, &token, main.clone());
    let asked = card(&r.hub, r.asker.id, "git.push").await;
    let no = RequestResponse::Deny { message: None };
    respond(&r.hub, r.asker.id, &asked, no).await.unwrap();
    assert!(refused.await.unwrap().contains("ng refs/heads/main"));

    let merging = |r: &Rig| {
        let (hub, t) = (r.hub.clone(), r.asker.clone());
        tokio::spawn(async move {
            let what = json!({ "repo": "api", "number": 7 });
            call(&hub, &t, "github.pr.merge", what).await
        })
    };
    let merge = merging(&r);
    let asked = card(&r.hub, r.asker.id, "github.pr.merge").await;
    assert!(r.merged.lock().unwrap().is_empty());
    let yes = RequestResponse::Allow { always: false };
    respond(&r.hub, r.asker.id, &asked, yes.clone())
        .await
        .unwrap();
    merge.await.unwrap().unwrap();
    assert_eq!(*r.merged.lock().unwrap(), ["acme/api"]);

    let merge = merging(&r);
    let merge_card = card(&r.hub, r.asker.id, "github.pr.merge").await;
    let pushing = push(&r, &token, main);
    let push_card = card(&r.hub, r.asker.id, "git.push").await;
    end_now(&r, &request).await.unwrap();
    for closed in [&merge_card, &push_card] {
        let late = respond(&r.hub, r.asker.id, closed, yes.clone()).await;
        assert!(late.is_err());
    }
    assert!(reads(merge.await.unwrap()).contains("cancelled"));
    assert!(pushing.await.unwrap().contains("cancelled"));
    assert_eq!(r.merged.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_lent_computer_takes_work_from_the_asking_thread_and_nothing_else() {
    let mut r = rig().await;
    let laptop = machine(&r.hub, "laptop", EXISTING_PROVIDER, None).await;
    let home = r.hub.computer_project(laptop.id).await.unwrap();
    let local = thread(&r.hub, home.id, laptop.id, "local work").await;
    let ops = r
        .hub
        .create_project(NewProject {
            name: "ops".into(),
            provider: Some(EXISTING_PROVIDER.into()),
            machine: Some(laptop.id),
            trusted: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let managed = thread(&r.hub, ops.id, laptop.id, "ops work").await;
    let other = thread(&r.hub, r.project.id, r.cloud, "other").await;
    let mut on_laptop = attach(&r.hub, laptop.id).await;
    let to = |t: &Thread| json!({ "thread": t.id.to_string(), "message": "hi" });
    let start = json!({ "project": home.name, "prompt": "look around", "wake": "never" });

    for (action, input) in [
        ("threads.send", to(&local)),
        ("threads.start", start.clone()),
    ] {
        let refused = call(&r.hub, &r.asker, action, input).await;
        assert!(reads(refused).contains("paired computer"), "{action}");
    }
    let request = lend(&r, json!({ "computers": ["Laptop"] })).await;
    told(&mut r).await;

    let made = call(&r.hub, &r.asker, "threads.start", start.clone())
        .await
        .unwrap();
    let id = made["threads"][0]["thread"].as_str().unwrap();
    let ours = r.hub.db().thread(id.parse().unwrap()).await.unwrap();
    let ours = ours.unwrap();
    for words in ["look around", "hi"] {
        let HubMsg::Prompt {
            input, delivery, ..
        } = next(&r.hub, laptop.id, &mut on_laptop).await
        else {
            panic!("the message never reached the laptop");
        };
        assert_eq!(text_of(&input), words);
        r.hub.took(&delivery).await;
        if words == "look around" {
            turn_starts(&r.hub, ours.id, "o1").await;
            call(&r.hub, &r.asker, "threads.send", to(&ours))
                .await
                .unwrap();
        }
    }
    call(&r.hub, &r.asker, "threads.stop", to(&ours))
        .await
        .unwrap();

    let on_ops = json!({ "project": "ops", "on": "laptop", "prompt": "x" });
    for (from, action, input) in [
        (&r.asker, "threads.follow", to(&local)),
        (&r.asker, "threads.settle", to(&local)),
        (&r.asker, "files.list", to(&local)),
        (&r.asker, "files.fetch", to(&local)),
        (&r.asker, "threads.send", to(&local)),
        (&r.asker, "threads.stop", to(&local)),
        (&ours, "threads.send", to(&local)),
        (&ours, "threads.stop", to(&local)),
        (&ours, "threads.start", start.clone()),
        (&ours, "files.list", to(&local)),
        (&r.asker, "threads.send", to(&managed)),
        (&r.asker, "threads.stop", to(&managed)),
        (&r.asker, "threads.start", on_ops),
        (&other, "threads.send", to(&local)),
        (&other, "threads.start", start.clone()),
    ] {
        let refused = call(&r.hub, from, action, input).await;
        assert!(reads(refused).contains("only manager threads"), "{action}");
    }

    r.hub.detach_runner(laptop.id);
    let sent = call(&r.hub, &r.asker, "threads.send", to(&ours))
        .await
        .unwrap();
    assert_eq!(sent["waits_for"], "laptop");
    end_now(&r, &request).await.unwrap();
    for (action, input) in [
        ("threads.send", to(&ours)),
        ("threads.stop", to(&ours)),
        ("threads.start", start),
    ] {
        let refused = call(&r.hub, &r.asker, action, input).await;
        assert!(reads(refused).contains("paired computer"), "{action}");
    }
    let (tx, _late) = mpsc::unbounded_channel();
    r.hub
        .runner_hello(laptop.id, 9, &tx, hello())
        .await
        .unwrap();
    let hub = r.hub.clone();
    let not_sent = || async {
        let events = hub.db().events_after(ours.id, 0, 1000).await.unwrap();
        events.iter().any(|e| {
            matches!(&e.event, Event::Notice { text, .. } if text.contains("the access another thread sent this with has ended"))
        })
    };
    crate::until(&r.hub, "the late message being refused", not_sent).await;
}

#[tokio::test]
async fn always_joins_the_project_and_the_running_turn_gets_it_until_it_ends() {
    let mut r = rig().await;
    let clash = ask(&r, json!({ "repos": ["other/site"] })).await;
    let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"], "repos": ["acme/api"] })).await;
    let forever = RequestResponse::Allow { always: true };
    assert!(
        respond(&r.hub, r.asker.id, &clash, forever.clone())
            .await
            .is_err()
    );
    assert!(answers(&r.hub, r.asker.id, &clash).await.is_empty());
    respond(&r.hub, r.asker.id, &request, forever)
        .await
        .unwrap();
    let p = r.hub.db().project(r.project.id).await.unwrap().unwrap();
    assert_eq!(p.env.len(), 1);
    let repos: Vec<_> = p.repos.iter().filter_map(|r| r.github.clone()).collect();
    assert_eq!(repos, ["acme/site", "acme/api"]);
    let (file, env) = given(&mut r).await;
    assert_eq!(env[0].0, "CLOUD_TOKEN");
    let HubMsg::Prompt { input, spec, .. } = heard(&mut r).await else {
        panic!("the agent wasn't told");
    };
    assert!(text_of(&input).contains(&file));
    assert!(spec.agent_env.iter().any(|(k, _)| k == "CLOUD_TOKEN"));
    assert!(r.hub.lent_repos(r.asker.id).await.unwrap().is_empty());

    turn_ends(&r.hub, r.asker.id, "t1").await;
    assert_eq!(deleted(&heard(&mut r).await), Some(file.as_str()));
    assert_eq!(
        answers(&r.hub, r.asker.id, &request).await,
        [RequestResponse::Allow { always: true }]
    );
}

#[tokio::test]
async fn settling_trashing_or_rewinding_the_thread_ends_what_it_was_allowed() {
    for how in ["settled", "hidden", "rewound"] {
        let mut r = rig().await;
        turn_ends(&r.hub, r.asker.id, "t1").await;
        turn_starts(&r.hub, r.asker.id, "t2").await;
        let request = lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
        let waiting = ask(&r, json!({ "repos": ["acme/api"] })).await;
        let (file, _) = given(&mut r).await;
        told(&mut r).await;
        turn_ends(&r.hub, r.asker.id, "t2").await;
        if how == "rewound" {
            let hub = r.hub.clone();
            let asker = r.asker.id;
            let rewinding =
                tokio::spawn(async move { hub.rewind_thread(asker, "t2".into()).await });
            assert_eq!(deleted(&heard(&mut r).await), Some(file.as_str()));
            rewinding.await.unwrap().unwrap();
        } else {
            let change = ThreadChange {
                settled: (how == "settled").then_some(true),
                hidden: (how == "hidden").then_some(true),
                ..Default::default()
            };
            r.hub.change_thread(r.asker.id, change).await.unwrap();
            assert_eq!(deleted(&heard(&mut r).await), Some(file.as_str()));
            assert_eq!(
                answers(&r.hub, r.asker.id, &request).await.last(),
                Some(&RequestResponse::Cancelled {
                    why: Some(AccessEnd::Thread)
                })
            );
        }
        assert!(
            r.hub.live_access(r.asker.id).await.unwrap().is_empty(),
            "{how}"
        );
        assert!(!request_waits(&r.hub, r.asker.id, &waiting).await, "{how}");
        let yes = RequestResponse::Allow { always: false };
        assert!(
            respond(&r.hub, r.asker.id, &waiting, yes).await.is_err(),
            "{how}"
        );
        let t = r.hub.db().thread(r.asker.id).await.unwrap().unwrap();
        assert_eq!(t.settled_at.is_some(), how == "settled");
        assert_eq!(t.status, ThreadStatus::Idle, "{how}");
    }
}

#[tokio::test]
async fn a_rewind_that_ends_access_lets_a_note_on_its_way_through() {
    let mut r = rig().await;
    turn_ends(&r.hub, r.asker.id, "t1").await;
    turn_starts(&r.hub, r.asker.id, "t2").await;
    lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    let (file, _) = given(&mut r).await;
    told(&mut r).await;
    turn_ends(&r.hub, r.asker.id, "t2").await;
    crate::db_file(r.dir.path())
        .execute(
            "INSERT INTO hub_notes (id, thread, text, at, needs_grant, reopens, state)
             VALUES ('late', ?1, 'a late answer', 1, 0, 0, 'due')",
            [r.asker.id.to_string()],
        )
        .unwrap();
    let (hub, asker) = (r.hub.clone(), r.asker.id);
    let rewinding = tokio::spawn(async move { hub.rewind_thread(asker, "t2".into()).await });
    assert_eq!(deleted(&heard(&mut r).await), Some(file.as_str()));
    assert!(
        matches!(heard(&mut r).await, HubMsg::Prompt { input, .. } if text_of(&input).contains("a late answer"))
    );
    rewinding.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_name_that_is_wrong_odd_or_already_the_projects_is_refused() {
    let r = rig().await;
    machine(&r.hub, "laptop", EXISTING_PROVIDER, None).await;
    let refused = async |input: Value| {
        let mut input = input;
        input["why"] = json!("x");
        reads(call(&r.hub, &r.asker, "access.request", input).await)
    };
    for odd in ["acme/../user", "acme", "acme/api/pulls"] {
        assert!(
            refused(json!({ "repos": [odd] }))
                .await
                .contains("reaches no repo")
        );
    }
    let computer = refused(json!({ "computers": ["cloud"] })).await;
    assert!(
        computer.contains("No paired computer is called cloud"),
        "{computer}"
    );
    assert!(
        refused(json!({ "repos": ["acme/site"] }))
            .await
            .contains("already")
    );
    for hours in [json!(0), json!(25), json!(1.5), json!("2")] {
        let long = refused(json!({ "env": ["CLOUD_TOKEN"], "hours": hours })).await;
        assert!(long.contains("1 to 24"), "{long}");
    }
    let env = r.hub.env_secrets().await.unwrap();
    let attach = ProjectChange {
        env: Some(env.iter().map(|e| e.key.clone()).collect()),
        ..Default::default()
    };
    r.hub.change_project(r.project.id, attach).await.unwrap();
    assert!(
        refused(json!({ "env": ["CLOUD_TOKEN"] }))
            .await
            .contains("already")
    );
    assert!(
        r.hub
            .db()
            .open_requests(r.asker.id)
            .await
            .unwrap()
            .is_empty()
    );
}
