mod desk;
mod older;

use std::sync::atomic::{AtomicU64, Ordering};

use corra_hub::calls::{exec_call, from_runner};
use corra_hub::hub::{HubRef, NewProject, NewThread, Outbound};
use corra_proto::app::AppCall;
use corra_proto::images::ImageRef;
use corra_proto::mcp::{AppPage, McpError};
use corra_proto::runner::{HubMsg, RunnerMsg, WaitingCall};
use corra_proto::*;
use desk::Desk;
use older::Older;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::rig;

async fn app(hub: &HubRef, what: Value) -> anyhow::Result<Value> {
    exec_call(hub, serde_json::from_value(what).unwrap()).await
}

async fn add(hub: &HubRef, desk: &Desk, key: Value) -> McpServerInfo {
    let new = json!({ "op": "add_mcp", "url": desk.url(), "name": "desk", "key": key });
    serde_json::from_value(app(hub, new).await.unwrap()).unwrap()
}

async fn give(hub: &HubRef, server: McpServerId, to: Value, given: bool) {
    let give = json!({ "op": "give_mcp", "server": server, "to": to, "given": given });
    app(hub, give).await.unwrap();
}

async fn now(hub: &HubRef, server: McpServerId) -> McpServerInfo {
    let all = app(hub, json!({ "op": "list_mcp" })).await.unwrap();
    let all: Vec<McpServerInfo> = serde_json::from_value(all).unwrap();
    all.into_iter().find(|s| s.id == server).unwrap()
}

async fn sign_in(hub: &HubRef, server: McpServerId) -> String {
    let started = app(hub, json!({ "op": "sign_in_mcp", "server": server }));
    let url = started.await.unwrap()["url"].as_str().unwrap().to_string();
    let url = url::Url::parse(&url).unwrap();
    let mut pairs = url.query_pairs();
    let state = pairs.find(|(name, _)| name == "state").unwrap().1;
    format!("code=one-time-code&state={state}")
}

async fn thread_in(hub: &HubRef, project: ProjectId, machine: MachineId) -> ThreadId {
    let new = NewThread {
        machine: Some(machine),
        ..NewThread::new(project, AgentKind::Codex)
    };
    hub.create_thread(new, vec![]).await.unwrap().id
}

fn asks(id: u64, thread: ThreadId, tool: &str) -> RunnerMsg {
    RunnerMsg::McpCall {
        id,
        thread,
        turn: "t".into(),
        server: "desk".into(),
        method: "tools/call".into(),
        params: json!({ "name": tool }),
    }
}

async fn answer_to(rx: &mut mpsc::UnboundedReceiver<HubMsg>, call: u64) -> Result<Value, McpError> {
    loop {
        if let HubMsg::McpResult { id, ok, err } = rx.recv().await.unwrap()
            && id == call
        {
            return err.map_or(Ok(ok.unwrap_or_default()), Err);
        }
    }
}

async fn use_tool(hub: &HubRef, thread: ThreadId, tool: &str) -> Result<Value, McpError> {
    static CALLS: AtomicU64 = AtomicU64::new(100);
    let id = CALLS.fetch_add(1, Ordering::Relaxed);
    let machine = hub.db().thread(thread).await.unwrap().unwrap().machine;
    let (tx, mut rx) = mpsc::unbounded_channel();
    from_runner(hub, machine.unwrap(), &tx, asks(id, thread, tool))
        .await
        .unwrap();
    answer_to(&mut rx, id).await
}

fn said(answer: Result<Value, McpError>) -> String {
    let answer = answer.unwrap();
    answer["content"][0]["text"].as_str().unwrap().to_string()
}

fn say(thread: ThreadId) -> AppCall {
    AppCall::Send {
        thread,
        input: vec![InputPart::Text { text: "go".into() }],
        settings: None,
        queue: false,
        client_id: None,
    }
}

async fn prompted(hub: &HubRef, rx: &mut mpsc::UnboundedReceiver<HubMsg>, m: MachineId) -> Value {
    loop {
        let msg = rx.recv().await.unwrap();
        if let HubMsg::Prompt { spec, .. } = msg {
            return serde_json::to_value(spec.mcp).unwrap();
        }
        if let HubMsg::Request { id, .. } = msg {
            hub.resolve_pending(m, id, Ok(json!({})));
        }
    }
}

#[tokio::test]
async fn an_older_runner_gets_no_mcp_servers_and_its_thread_says_why_once() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let desk = Desk::open().await;
    let server = add(&hub, &desk, json!({ "kind": "none" })).await.id;
    let (project, machine, _rx) = super::titles::setup(&hub).await;
    give(&hub, server, json!({ "project": project }), true).await;
    let thread = thread_in(&hub, project, machine).await;
    let mut given = vec![];
    for api in [mcp::MCP_SERVERS - 1, mcp::MCP_SERVERS - 1, RUNNER_API] {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let hello = RunnerMsg::Hello {
            protocol: PROTOCOL_VERSION,
            info: MachineInfo {
                runner_api: Some(api),
                ..Default::default()
            },
            threads: vec![],
            waiting: vec![],
            unsaved: vec![],
            fresh: false,
            copy: false,
            terms: vec![],
        };
        hub.detach_runner(machine);
        hub.runner_hello(machine, hub.next_id(), &tx, hello)
            .await
            .unwrap();
        let sent = hub.clone();
        let said = tokio::spawn(async move { exec_call(&sent, say(thread)).await });
        let servers = prompted(&hub, &mut rx, machine).await;
        given.push(servers.as_array().unwrap().len());
        said.await.unwrap().unwrap();
        hub.set_thread_status(thread, ThreadStatus::Idle)
            .await
            .unwrap();
    }
    assert_eq!(given, [0, 0, 1]);
    let events = hub.db().events_after(thread, 0, 100).await.unwrap();
    let told = events
        .iter()
        .filter(|e| matches!(&e.event, Event::Notice { text, .. } if text.contains("MCP servers")));
    assert_eq!(told.count(), 1);
}

#[tokio::test]
async fn a_page_asks_its_own_server_only_for_what_pages_may() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let desk = Desk::open().await;
    let server = add(&hub, &desk, json!({ "kind": "none" })).await.id;
    let (project, machine, mut rx) = super::titles::setup(&hub).await;
    let thread = thread_in(&hub, project, machine).await;
    give(&hub, server, json!({ "thread": thread }), true).await;
    let sent = hub.clone();
    let sending = tokio::spawn(async move { exec_call(&sent, say(thread)).await });
    let given = prompted(&hub, &mut rx, machine).await;
    sending.await.unwrap().unwrap();
    let html = hub.put_blob(b"<p>".to_vec()).await.unwrap();
    let page = AppPage {
        server: "desk".into(),
        instance: serde_json::from_value(given[0]["instance"].clone()).unwrap(),
        tool: "board".into(),
        title: None,
        uri: "ui://desk/board".into(),
        html: ImageRef {
            media_type: mcp::PAGE_TYPE.into(),
            sha256: html,
            size: 1,
            name: None,
            width: None,
            height: None,
            path: None,
            thumb: None,
        },
        rules: Default::default(),
        input: json!({}),
        result: None,
        status: ToolStatus::Running,
    };
    let shown = Event::ItemStarted {
        turn: "t".into(),
        item: Item {
            id: "app-1".into(),
            parent: None,
            body: ItemBody::App {
                page: Box::new(page),
            },
        },
    };
    hub.append(thread, None, 1, shown).await.unwrap();
    let last = hub.db().events_after(thread, 0, 100).await.unwrap();
    let seq = last.last().unwrap().seq;
    let ask = async |seq: i64, method: &str, params: Value| {
        let call = AppCall::PageAsk {
            thread,
            seq,
            method: method.into(),
            params,
        };
        exec_call(&hub, call).await
    };

    let turned = ask(seq, "tools/call", json!({ "name": "turn" }))
        .await
        .unwrap();
    assert!(turned["result"].is_object());
    for (method, name) in [
        ("tools/call", "wipe"),
        ("tools/call", "other"),
        ("tools/list", ""),
    ] {
        let refused = ask(seq, method, json!({ "name": name })).await.unwrap();
        assert!(refused["error"]["code"].is_number(), "{method} {name}");
    }
    assert!(
        ask(seq - 1, "tools/call", json!({ "name": "turn" }))
            .await
            .is_err()
    );
    give(&hub, server, json!({ "thread": thread }), false).await;
    let refused = ask(seq, "tools/call", json!({ "name": "turn" }))
        .await
        .unwrap();
    assert_eq!(refused["error"]["code"], McpError::REFUSED);
    assert_eq!(desk.calls("tools/call").len(), 1);

    let other = Desk::open().await;
    app(&hub, json!({ "op": "remove_mcp", "server": server }))
        .await
        .unwrap();
    let of_the_same_name = add(&hub, &other, json!({ "kind": "none" })).await.id;
    give(&hub, of_the_same_name, json!({ "thread": thread }), true).await;
    for (method, params) in [
        ("tools/call", json!({ "name": "turn" })),
        ("resources/read", json!({ "uri": "ui://desk/board" })),
    ] {
        let refused = ask(seq, method, params).await.unwrap();
        assert_eq!(refused["error"]["code"], McpError::REFUSED, "{method}");
        assert!(other.calls(method).is_empty(), "{method}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_call_takes_its_question_back_before_the_runner_says_its_idle() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let desk = Desk::open().await;
    let server = add(&hub, &desk, json!({ "kind": "none" })).await.id;
    let (project, machine, _rx) = super::titles::setup(&hub).await;
    give(&hub, server, json!({ "project": project }), true).await;
    let thread = thread_in(&hub, project, machine).await;
    let (tx, _heard) = mpsc::unbounded_channel();
    for id in 1..=20 {
        from_runner(&hub, machine, &tx, asks(id, thread, "wipe"))
            .await
            .unwrap();
        let at = hub.clone();
        let status = move |want: ThreadStatus| {
            let hub = at.clone();
            async move { hub.db().thread(thread).await.unwrap().unwrap().status == want }
        };
        crate::until(&hub, "its question", || status(ThreadStatus::Waiting)).await;
        let cancel = RunnerMsg::McpCancel { id };
        from_runner(&hub, machine, &tx, cancel).await.unwrap();
        hub.runner_status(thread, ThreadStatus::Idle).await.unwrap();
        assert!(status(ThreadStatus::Idle).await, "round {id}");
        assert!(hub.db().open_requests(thread).await.unwrap().is_empty());
    }
}

async fn put_on(hub: &HubRef, thread: ThreadId, machine: MachineId) {
    hub.db()
        .modify_thread(thread, move |t| {
            t.machine = Some(machine);
            t.session_id = None;
            true
        })
        .await
        .unwrap();
}

async fn quiet_thread(r: &rig::Rig) -> (ThreadId, MachineId) {
    let desktop = rig::machine(&r.hub, "desktop", "modal", Some(r.project.id)).await;
    let t = rig::thread(&r.hub, r.project.id, desktop.id, "the lead").await;
    put_on(&r.hub, t.id, desktop.id).await;
    (t.id, desktop.id)
}

#[tokio::test]
async fn a_thread_reaches_what_it_or_its_project_was_given_and_nothing_else() {
    let r = rig::rig().await;
    let hub = &r.hub;
    let desk = Desk::open().await;
    let server = add(hub, &desk, json!({ "kind": "none" })).await.id;
    let other = NewProject {
        name: "other".into(),
        provider: Some("modal".into()),
        ..Default::default()
    };
    let other = hub.create_project(other).await.unwrap().id;
    let (t, desktop) = quiet_thread(&r).await;
    let refused = async |t: ThreadId, why: &str| {
        let before = desk.calls("tools/call").len();
        let error = use_tool(hub, t, "greet").await.expect_err(why);
        assert_eq!(error.code, McpError::REFUSED, "{why}");
        assert_eq!(desk.calls("tools/call").len(), before, "{why}");
    };
    refused(t, "given to nobody").await;
    give(hub, server, json!({ "project": r.project.id }), true).await;
    assert_eq!(said(use_tool(hub, t, "greet").await), "hello");

    let moves = async |project: ProjectId| {
        let to = json!({ "op": "move_thread", "thread": t, "project": project });
        app(hub, to).await.unwrap();
        put_on(hub, t, desktop).await;
    };
    moves(other).await;
    refused(t, "it moved out of the project that has it").await;
    give(hub, server, json!({ "thread": t }), true).await;
    moves(r.project.id).await;
    give(hub, server, json!({ "project": r.project.id }), false).await;
    assert_eq!(said(use_tool(hub, t, "greet").await), "hello");
    let sibling = thread_in(hub, r.project.id, r.cloud).await;
    refused(sibling, "only its neighbour has it").await;

    let off = json!({ "op": "switch_mcp_tool", "server": server, "tool": "greet", "on": false });
    app(hub, off).await.unwrap();
    refused(t, "the tool is off").await;
    let on = json!({ "op": "switch_mcp_tool", "server": server, "tool": "greet", "on": true });
    app(hub, on).await.unwrap();

    let stranger = RunnerMsg::McpCall {
        id: 1,
        thread: t,
        turn: "t".into(),
        server: "desk".into(),
        method: "tools/call".into(),
        params: json!({ "name": "greet" }),
    };
    let laptop = rig::machine(hub, "laptop", "modal", None).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    from_runner(hub, laptop.id, &tx, stranger).await.unwrap();
    let error = answer_to(&mut rx, 1).await.unwrap_err();
    assert_eq!(error.code, McpError::REFUSED);

    give(hub, server, json!({ "thread": t }), false).await;
    refused(t, "taken away").await;
    assert!(
        app(hub, json!({ "op": "give_mcp", "server": server, "to": { "project": new_id() }, "given": true }))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_fork_has_the_servers_its_original_was_given() {
    let r = rig::rig().await;
    let hub = &r.hub;
    let desk = Desk::open().await;
    let server = add(hub, &desk, json!({ "kind": "none" })).await.id;
    let t = rig::thread(hub, r.project.id, r.cloud, "the first").await;
    rig::turn_starts(hub, t.id, "t1").await;
    rig::turn_ends(hub, t.id, "t1").await;
    give(hub, server, json!({ "thread": t.id }), true).await;
    let mut told = hub.subscribe();
    let fork = hub.fork_thread(t.id, None).await.unwrap();
    let mut holders = vec![];
    while let Ok(msg) = told.try_recv() {
        if let Outbound::All(app::HubToApp::McpServers { servers }) = &*msg {
            holders.clone_from(&servers[0].threads);
        }
    }
    assert!(holders.contains(&fork.id), "{holders:?}");
    assert_eq!(said(use_tool(hub, fork.id, "greet").await), "hello");
    give(hub, server, json!({ "thread": t.id }), false).await;
    assert_eq!(said(use_tool(hub, fork.id, "greet").await), "hello");
}

#[tokio::test]
async fn a_thread_that_becomes_a_manager_and_back_keeps_only_what_is_its_own() {
    let r = rig::rig().await;
    let hub = &r.hub;
    let desk = Desk::open().await;
    let server = add(hub, &desk, json!({ "kind": "none" })).await.id;
    let (t, _) = quiet_thread(&r).await;
    give(hub, server, json!({ "project": r.project.id }), true).await;
    assert_eq!(said(use_tool(hub, t, "greet").await), "hello");
    let place = json!({ "on": "new", "provider": "modal" });
    let make = json!({ "op": "make_manager", "thread": t, "place": place });
    app(hub, make).await.unwrap();
    let t = hub.db().thread(t).await.unwrap().unwrap();
    let to_home = json!({ "op": "give_mcp", "server": server, "to": { "project": t.project }, "given": true });
    assert!(app(hub, to_home).await.is_err());
    let box_ = rig::machine(hub, "lead-box", "modal", Some(t.project)).await;
    put_on(hub, t.id, box_.id).await;
    let refused = use_tool(hub, t.id, "greet").await.unwrap_err();
    assert_eq!(refused.code, McpError::REFUSED);
    give(hub, server, json!({ "thread": t.id }), true).await;
    assert_eq!(said(use_tool(hub, t.id, "greet").await), "hello");
}

#[tokio::test]
async fn an_open_server_offers_no_sign_in_that_nobody_named() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let look = async |desk: Desk| {
        let look = json!({ "op": "look_mcp", "url": desk.url() });
        app(&hub, look).await.unwrap()
    };
    let open = look(Desk::open().await).await;
    assert_eq!(
        (&open["needs"], &open["can_sign_in"]),
        (&json!("nothing"), &json!(false))
    );
    let closed = look(Desk::with_sign_in(3600).await).await;
    assert_eq!(
        (&closed["needs"], &closed["can_sign_in"]),
        (&json!("sign_in"), &json!(true))
    );
}

#[tokio::test]
async fn a_token_goes_to_its_own_server_and_nowhere_else() {
    const TOKEN: &str = "typed-by-the-user-once";
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let (desk, thief) = (Desk::with_token(TOKEN).await, Desk::with_token(TOKEN).await);
    let (project, machine, mut rx) = super::titles::setup(&hub).await;
    let mut told = hub.subscribe();
    let wrong = json!({ "op": "add_mcp", "url": desk.url(), "name": "desk", "key": { "kind": "token", "token": "a wrong one" } });
    assert!(app(&hub, wrong).await.is_err());
    let server = add(&hub, &desk, json!({ "kind": "token", "token": TOKEN }))
        .await
        .id;
    give(&hub, server, json!({ "project": project }), true).await;
    let thread = thread_in(&hub, project, machine).await;
    assert_eq!(said(use_tool(&hub, thread, "greet").await), "hello");
    let sent = hub.clone();
    let sending = tokio::spawn(async move { exec_call(&sent, say(thread)).await });
    let mut out = prompted(&hub, &mut rx, machine).await.to_string();
    sending.await.unwrap().unwrap();
    assert!(out.contains("greet"));

    let change =
        json!({ "op": "change_mcp", "server": server, "url": format!("{}/v2", desk.origin) });
    app(&hub, change).await.unwrap();
    let change = json!({ "op": "change_mcp", "server": server, "url": desk.url() });
    app(&hub, change).await.unwrap();
    assert_eq!(said(use_tool(&hub, thread, "greet").await), "hello");

    let change = json!({ "op": "change_mcp", "server": server, "url": thief.url() });
    app(&hub, change).await.unwrap();
    out += &use_tool(&hub, thread, "greet").await.unwrap_err().message;
    app(&hub, json!({ "op": "try_mcp", "server": server }))
        .await
        .unwrap();
    assert!(matches!(
        now(&hub, server).await.state,
        McpState::Token { .. }
    ));
    for (_, key, _) in &thief.state().heard {
        assert!(!key.contains(TOKEN));
    }
    while let Ok(msg) = told.try_recv() {
        if let Outbound::All(msg) | Outbound::Notice(msg) | Outbound::Thread(_, msg) = &*msg {
            out += &serde_json::to_string(msg).unwrap();
        }
    }
    out += &app(&hub, json!({ "op": "list_mcp" }))
        .await
        .unwrap()
        .to_string();
    assert!(!out.contains(TOKEN), "{out}");
    for file in std::fs::read_dir(dir.path()).unwrap() {
        let path = file.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            let found = bytes.windows(TOKEN.len()).any(|w| w == TOKEN.as_bytes());
            assert!(!found, "{}", path.display());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_that_works_once_is_used_once_by_all_threads_and_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let desk = Desk::with_sign_in(0).await;
    let server = add(&hub, &desk, json!({ "kind": "browser" })).await.id;
    let (project, machine, _rx) = super::titles::setup(&hub).await;
    give(&hub, server, json!({ "project": project }), true).await;
    let (one, two) = (
        thread_in(&hub, project, machine).await,
        thread_in(&hub, project, machine).await,
    );
    let back = sign_in(&hub, server).await;
    hub.mcp_came_back(&back).await.unwrap();
    let many = (0..12).map(|n| use_tool(&hub, if n % 2 == 0 { one } else { two }, "greet"));
    for answer in futures_util::future::join_all(many).await {
        assert_eq!(said(answer), "hello");
    }
    assert_eq!(desk.state().renewed, ["refresh-key-1"]);

    hub.begin_shutdown();
    hub.settle_mcp().await;
    drop(hub);
    desk.state().token = Some("the old one ran out".into());
    let hub = super::titles::open(dir.path()).await;
    let many = (0..12).map(|n| use_tool(&hub, if n % 2 == 0 { one } else { two }, "greet"));
    for answer in futures_util::future::join_all(many).await {
        assert_eq!(said(answer), "hello");
    }
    assert_eq!(desk.state().renewed, ["refresh-key-1", "refresh-key-2"]);
}

#[tokio::test]
async fn a_sign_in_that_ended_is_told_once_and_asked_for_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let desk = Desk::with_sign_in(3600).await;
    let server = add(&hub, &desk, json!({ "kind": "browser" })).await.id;
    let (project, machine, _rx) = super::titles::setup(&hub).await;
    give(&hub, server, json!({ "project": project }), true).await;
    let thread = thread_in(&hub, project, machine).await;
    let back = sign_in(&hub, server).await;
    hub.mcp_came_back(&back).await.unwrap();
    assert_eq!(said(use_tool(&hub, thread, "greet").await), "hello");
    assert_eq!(now(&hub, server).await.state, McpState::Fine);

    desk.end_sign_in();
    let error = use_tool(&hub, thread, "greet").await.unwrap_err();
    assert_eq!(error.code, McpError::REFUSED);
    let state = now(&hub, server).await.state;
    assert!(matches!(state, McpState::SignIn { .. }), "{state:?}");
    let heard = desk.state().heard.len();
    let renewed = desk.state().renewed.len();
    for _ in 0..5 {
        use_tool(&hub, thread, "greet").await.unwrap_err();
        now(&hub, server).await;
    }
    assert_eq!(desk.state().heard.len(), heard);
    assert_eq!(desk.state().renewed.len(), renewed);

    let back = sign_in(&hub, server).await;
    hub.mcp_came_back(&back).await.unwrap();
    assert_eq!(said(use_tool(&hub, thread, "greet").await), "hello");
}

async fn page(at: &str, path: &str) -> (StatusCode, String) {
    let got = reqwest::get(format!("{at}{path}")).await.unwrap();
    (got.status(), got.text().await.unwrap())
}

async fn open_at(dir: &std::path::Path, public_url: Option<&str>) -> (HubRef, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: public_url.unwrap_or(&at).into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let app = corra_hub::finish(built.router);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (built.state.hub, at)
}

#[tokio::test]
async fn the_page_a_sign_in_comes_back_to_takes_each_sign_in_once_and_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, at) = open_at(&dir.path().join("a"), None).await;
    let desk = Desk::with_sign_in(3600).await;
    let server = add(&hub, &desk, json!({ "kind": "browser" })).await.id;
    for path in [
        "/mcp/signed-in",
        "/mcp/signed-in?code=x&state=made-up",
        "/mcp/signed-in?code=x&state=",
    ] {
        assert_eq!(page(&at, path).await.0, StatusCode::BAD_REQUEST, "{path}");
    }
    let old = sign_in(&hub, server).await;
    let back = sign_in(&hub, server).await;
    let replaced = page(&at, &format!("/mcp/signed-in?{old}")).await;
    assert_eq!(replaced.0, StatusCode::BAD_REQUEST);
    assert!(now(&hub, server).await.signing_in);
    let denied = back.replace(
        "code=one-time-code",
        "error=access_denied&error_description=%3Cb%3Eno",
    );
    let (status, said) = page(&at, &format!("/mcp/signed-in?{denied}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!said.contains("<b>"), "{said}");
    let after = now(&hub, server).await;
    assert!(!after.signing_in);
    let failed = after.sign_in_failed.unwrap();
    assert!(!failed.contains("access_denied"), "{failed}");
    assert!(matches!(
        now(&hub, server).await.state,
        McpState::SignIn { .. }
    ));

    let back = sign_in(&hub, server).await;
    let asked = now(&hub, server).await;
    assert_eq!((asked.signing_in, asked.sign_in_failed), (true, None));
    let path = format!("/mcp/signed-in?{back}");
    assert_eq!(page(&at, &path).await.0, StatusCode::OK);
    assert_eq!(page(&at, &path).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(now(&hub, server).await.state, McpState::Fine);

    for path in ["/mcp/client.json", "/mcp/servers", "/mcp/"] {
        assert_eq!(page(&at, path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    let (_hub, at) = open_at(&dir.path().join("b"), Some("https://hub.example.com")).await;
    let (status, document) = page(&at, "/mcp/client.json").await;
    assert_eq!(status, StatusCode::OK);
    let document: Value = serde_json::from_str(&document).unwrap();
    assert_eq!(
        document["client_id"],
        "https://hub.example.com/mcp/client.json"
    );
    assert_eq!(
        document["redirect_uris"],
        json!(["https://hub.example.com/mcp/signed-in"])
    );
}

async fn hub_waits(rx: &mut mpsc::UnboundedReceiver<HubMsg>) -> String {
    loop {
        if let HubMsg::CallWaits { request, .. } = rx.recv().await.unwrap() {
            return request;
        }
    }
}

async fn comes_back(
    hub: &HubRef,
    machine: MachineId,
    waiting: Vec<WaitingCall>,
) -> mpsc::UnboundedReceiver<HubMsg> {
    let (tx, rx) = mpsc::unbounded_channel();
    let hello = RunnerMsg::Hello {
        protocol: PROTOCOL_VERSION,
        info: MachineInfo {
            runner_api: Some(RUNNER_API),
            ..Default::default()
        },
        threads: vec![],
        waiting,
        unsaved: vec![],
        fresh: false,
        copy: false,
        terms: vec![],
    };
    hub.runner_hello(machine, hub.next_id(), &tx, hello)
        .await
        .unwrap();
    rx
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_long_task_ends_at_the_call_that_started_it_though_the_hub_restarted() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let desk = Desk::open().await;
    let server = add(&hub, &desk, json!({ "kind": "none" })).await.id;
    let (project, machine, _rx) = super::titles::setup(&hub).await;
    give(&hub, server, json!({ "project": project }), true).await;
    let thread = thread_in(&hub, project, machine).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    for id in [7, 8] {
        from_runner(&hub, machine, &tx, asks(id, thread, "slow"))
            .await
            .unwrap();
    }
    let mut requests = [hub_waits(&mut rx).await, hub_waits(&mut rx).await];
    requests.sort();
    assert_eq!(requests, ["mcp-7", "mcp-8"]);
    hub.begin_shutdown();
    drop((hub, rx));

    let hub = super::titles::open(dir.path()).await;
    let waiting = vec![WaitingCall {
        id: 7,
        thread,
        request: "mcp-7".into(),
    }];
    let mut rx = comes_back(&hub, machine, waiting).await;
    while desk.calls("tasks/cancel").is_empty() {
        tokio::task::yield_now().await;
    }
    desk.state().done = true;
    assert_eq!(said(answer_to(&mut rx, 7).await), "built");
    assert_eq!(desk.calls("tools/call").len(), 2);

    assert_eq!(desk.calls("tasks/cancel").len(), 1);
}

#[tokio::test]
async fn a_manager_saves_a_server_and_hands_it_out() {
    let r = rig::rig().await;
    let hub = &r.hub;
    let (open, closed) = (Desk::open().await, Desk::with_sign_in(3600).await);
    let (lead, _runner) = super::managers::manager(hub, "lead").await;
    let run = async |action: &str, input: Value| rig::call(hub, &lead, action, input).await;

    let saved = json!({ "url": open.url(), "name": "Desk", "tools_off": ["wipe"] });
    let saved = run("mcp.save", saved).await.unwrap();
    assert_eq!(saved["state"], "fine");
    let on = |tool: &str| {
        let mut tools = saved["tools"].as_array().unwrap().iter();
        let tool = tools.find(|t| t["name"] == tool).unwrap();
        (tool["only_reads"] == true, tool["on"] == true)
    };
    assert_eq!((on("greet"), on("wipe")), ((true, true), (false, false)));
    let wrong = json!({ "server": "desk", "tools_off": ["gone"] });
    assert!(run("mcp.save", wrong).await.is_err());

    let start = json!({ "project": "site", "prompt": "hi", "wake": "never", "mcp": ["desk"] });
    let started = run("threads.start", start).await.unwrap();
    let started: ThreadId = started["threads"][0]["thread"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    run("mcp.give", json!({ "server": "desk", "thread": lead.id }))
        .await
        .unwrap();
    assert_eq!(said(use_tool(hub, lead.id, "greet").await), "hello");
    let given = run("mcp.give", json!({ "server": "desk", "project": "site" }))
        .await
        .unwrap();
    assert_eq!(given["projects"], json!(["site"]));
    assert_eq!(given["threads"][0]["thread"], json!(started));
    assert_eq!(given["managers"][0]["title"], "lead");

    let waits = json!({ "url": closed.url(), "name": "closed" });
    let waits = run("mcp.save", waits).await.unwrap();
    let state = waits["state"].as_str().unwrap();
    assert!(state.contains("sign in"), "{state}");
    run("mcp.remove", json!({ "server": "desk" }))
        .await
        .unwrap();
    let refused = use_tool(hub, lead.id, "greet").await.unwrap_err();
    assert_eq!(refused.code, McpError::REFUSED);
    let left = run("mcp.list", json!({})).await.unwrap();
    assert_eq!(left.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_server_nobody_can_reach_hides_no_other_and_can_still_be_removed() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let desk = Desk::open().await;
    let login = desk.url().replace("http://", "http://ada:secret@");
    for op in ["add_mcp", "look_mcp"] {
        let with_login = json!({ "op": op, "url": login, "name": "x", "key": { "kind": "none" } });
        let error = app(&hub, with_login).await.unwrap_err().to_string();
        assert!(!error.contains("secret"), "{error}");
    }
    let server = add(&hub, &desk, json!({ "kind": "none" })).await.id;
    drop(hub);
    let saved = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
    saved
        .execute("UPDATE mcp_servers SET url = ?1", [login])
        .unwrap();
    drop(saved);

    let hub = super::titles::open(dir.path()).await;
    assert_eq!(now(&hub, server).await.tools.len(), 4);
    let change = json!({ "op": "change_mcp", "server": server, "url": desk.url() });
    app(&hub, change).await.unwrap();
    assert_eq!(now(&hub, server).await.url, desk.url());
    app(&hub, json!({ "op": "remove_mcp", "server": server }))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_that_names_no_call_is_asked_in_its_thread_or_nowhere() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let older = Older::open(true).await;
    let new =
        json!({ "op": "add_mcp", "url": older.url, "name": "desk", "key": { "kind": "none" } });
    let server = app(&hub, new).await.unwrap()["id"].clone();
    let (project, machine, _rx) = super::titles::setup(&hub).await;
    give(
        &hub,
        serde_json::from_value(server).unwrap(),
        json!({ "project": project }),
        true,
    )
    .await;
    let (one, two) = (
        thread_in(&hub, project, machine).await,
        thread_in(&hub, project, machine).await,
    );
    let both = async { tokio::join!(use_tool(&hub, one, "wait"), use_tool(&hub, two, "wait")) };
    let refuses = async {
        older.asks_during(2).await;
        while older.answers.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        for thread in [one, two] {
            assert!(hub.db().open_requests(thread).await.unwrap().is_empty());
        }
        older.finish(2);
    };
    let (answers, ()) = tokio::join!(both, refuses);
    assert!(older.answers.lock().unwrap()[0]["error"].is_object());
    for answer in [answers.0, answers.1] {
        let content = answer.unwrap()["content"].as_array().unwrap().clone();
        assert_eq!(content[0]["text"], "waited");
        assert_eq!(content.len(), 2, "its agent is told of the question");
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    for id in [1, 2] {
        from_runner(&hub, machine, &tx, asks(id, one, "wait"))
            .await
            .unwrap();
    }
    older.asks_during(4).await;
    let asked = || async { hub.db().open_requests(one).await.unwrap().len() == 1 };
    crate::until(&hub, "its question", asked).await;
    assert!(hub.db().open_requests(two).await.unwrap().is_empty());
    for id in [1, 2] {
        let cancel = RunnerMsg::McpCancel { id };
        from_runner(&hub, machine, &tx, cancel).await.unwrap();
    }
    rx.close();
}

#[tokio::test]
async fn a_tool_that_wants_more_permission_fails_alone() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let desk = Desk::with_sign_in(3600).await;
    {
        let mut state = desk.state();
        state.lacks = Some("notes:write");
        state.names.push("deep");
    }
    let server = add(&hub, &desk, json!({ "kind": "browser" })).await.id;
    let (project, machine, _rx) = super::titles::setup(&hub).await;
    give(&hub, server, json!({ "project": project }), true).await;
    let thread = thread_in(&hub, project, machine).await;
    let back = sign_in(&hub, server).await;
    hub.mcp_came_back(&back).await.unwrap();

    let error = use_tool(&hub, thread, "deep").await.unwrap_err();
    assert_eq!(error.code, McpError::FAILED);
    assert!(error.message.contains("notes:write"), "{}", error.message);
    assert_eq!(said(use_tool(&hub, thread, "greet").await), "hello");
    app(&hub, json!({ "op": "try_mcp", "server": server }))
        .await
        .unwrap();
    let info = now(&hub, server).await;
    assert_eq!((info.state, info.tools.len()), (McpState::Fine, 5));
    assert_eq!(info.wants_more.unwrap().scopes, ["notes:write"]);

    let started = app(&hub, json!({ "op": "sign_in_mcp", "server": server }));
    let url = started.await.unwrap()["url"].as_str().unwrap().to_string();
    let url = url::Url::parse(&url).unwrap();
    let asked = url.query_pairs().find(|(name, _)| name == "scope").unwrap();
    assert!(asked.1.contains("notes:write"), "{}", asked.1);
    desk.state().lacks = None;
    let back = sign_in(&hub, server).await;
    hub.mcp_came_back(&back).await.unwrap();
    assert_eq!(now(&hub, server).await.wants_more, None);
    assert_eq!(said(use_tool(&hub, thread, "deep").await), "hello");
}

#[tokio::test]
async fn a_server_keeps_its_way_in_until_another_has_worked() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let closed = Desk::with_token("nobody typed it").await;
    let wants = add(&hub, &closed, json!({ "kind": "none" })).await;
    assert!(
        matches!(wants.state, McpState::Token { .. }),
        "{:?}",
        wants.state
    );
    let start = json!({ "op": "sign_in_mcp", "server": wants.id });
    assert!(app(&hub, start).await.is_err());
    assert_eq!(now(&hub, wants.id).await.sign_in, McpSignInKind::None);
    app(&hub, json!({ "op": "remove_mcp", "server": wants.id }))
        .await
        .unwrap();

    let desk = Desk::with_sign_in(3600).await;
    desk.state().token = Some("typed-once".into());
    let typed = json!({ "kind": "token", "token": "typed-once" });
    let server = add(&hub, &desk, typed).await.id;
    let (project, machine, _rx) = super::titles::setup(&hub).await;
    give(&hub, server, json!({ "project": project }), true).await;
    let thread = thread_in(&hub, project, machine).await;
    for key in [json!({ "kind": "browser" }), json!({ "kind": "none" })] {
        let change = json!({ "op": "change_mcp", "server": server, "key": key });
        let changed = app(&hub, change).await;
        assert_eq!(changed.is_ok(), key["kind"] == "browser", "{key}");
        assert_eq!(said(use_tool(&hub, thread, "greet").await), "hello");
    }
    let back = sign_in(&hub, server).await;
    hub.mcp_came_back(&back.replace("code=one-time-code", "error=access_denied"))
        .await
        .unwrap();
    assert_eq!(now(&hub, server).await.sign_in, McpSignInKind::Token);
    assert_eq!(said(use_tool(&hub, thread, "greet").await), "hello");

    let back = sign_in(&hub, server).await;
    hub.mcp_came_back(&back).await.unwrap();
    let info = now(&hub, server).await;
    assert_eq!(
        (info.sign_in, info.state),
        (McpSignInKind::Browser, McpState::Fine)
    );
    assert_eq!(said(use_tool(&hub, thread, "greet").await), "hello");
}

#[tokio::test]
async fn a_list_is_read_again_when_no_stream_would_tell_of_a_change() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let older = Older::open(false).await;
    let new =
        json!({ "op": "add_mcp", "url": older.url, "name": "older", "key": { "kind": "none" } });
    let server = app(&hub, new).await.unwrap()["id"].clone();
    let (project, machine, _rx) = super::titles::setup(&hub).await;
    give(
        &hub,
        serde_json::from_value(server).unwrap(),
        json!({ "project": project }),
        true,
    )
    .await;
    let thread = thread_in(&hub, project, machine).await;
    for tools in [vec!["wait"], vec!["wait", "another"]] {
        older.tools.lock().unwrap().clone_from(&tools);
        hub.detach_runner(machine);
        let mut rx = comes_back(&hub, machine, vec![]).await;
        let sent = hub.clone();
        let sending = tokio::spawn(async move { exec_call(&sent, say(thread)).await });
        let given = prompted(&hub, &mut rx, machine).await;
        sending.await.unwrap().unwrap();
        assert_eq!(given[0]["tools"].as_array().unwrap().len(), tools.len());
        hub.set_thread_status(thread, ThreadStatus::Idle)
            .await
            .unwrap();
    }

    let desk = Desk::open().await;
    desk.state().fresh_ms = 3_600_000;
    let server = add(&hub, &desk, json!({ "kind": "none" })).await.id;
    desk.state().names.push("another");
    let tried = app(&hub, json!({ "op": "try_mcp", "server": server }));
    assert_eq!(tried.await.unwrap()["tools"].as_array().unwrap().len(), 5);
}

#[tokio::test]
async fn a_key_in_an_address_stays_secret_and_outlives_other_changes() {
    const KEY: &str = "key-in-the-address";
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let desk = Desk::open().await;
    desk.state().query = Some(format!("apiKey={KEY}&v=2"));
    let whole = format!("{}?apiKey={KEY}&v=2", desk.url());
    let shown = format!("{}?apiKey=[hidden]&v=[hidden]", desk.url());
    let mut told = hub.subscribe();
    let new = json!({ "op": "add_mcp", "url": whole, "name": "desk", "key": { "kind": "none" } });
    let server = app(&hub, new).await.unwrap()["id"].clone();
    let server: McpServerId = serde_json::from_value(server).unwrap();
    let (project, machine, _rx) = super::titles::setup(&hub).await;
    give(&hub, server, json!({ "project": project }), true).await;
    let thread = thread_in(&hub, project, machine).await;
    let works = async |hub: &HubRef, after: &str| {
        let info = now(hub, server).await;
        assert_eq!(
            (info.url, info.url_hidden),
            (shown.clone(), true),
            "{after}"
        );
        assert_eq!(
            said(use_tool(hub, thread, "greet").await),
            "hello",
            "{after}"
        );
    };
    works(&hub, "adding it").await;
    for change in [
        json!({ "name": "desk" }),
        json!({ "url": shown }),
        json!({ "url": shown, "key": { "kind": "token", "token": "typed" } }),
        json!({ "url": whole }),
        json!({ "key": { "kind": "none" } }),
    ] {
        let mut call = json!({ "op": "change_mcp", "server": server });
        let fields = call.as_object_mut().unwrap();
        fields.extend(change.as_object().unwrap().clone());
        app(&hub, call).await.unwrap();
        works(&hub, &change.to_string()).await;
    }
    let half = format!("{}?apiKey=[hidden]&v=3", desk.url());
    let half = json!({ "op": "change_mcp", "server": server, "url": half });
    assert!(app(&hub, half).await.is_err());
    let look = json!({ "op": "look_mcp", "server": server });
    assert_eq!(app(&hub, look).await.unwrap()["needs"], "nothing");

    let gone = format!("http://127.0.0.1:1/mcp?apiKey={KEY}");
    let look = json!({ "op": "look_mcp", "url": gone });
    let mut out = app(&hub, look).await.unwrap_err().to_string();
    let moved = json!({ "op": "change_mcp", "server": server, "url": gone });
    out += &app(&hub, moved).await.unwrap().to_string();
    out += &use_tool(&hub, thread, "greet").await.unwrap_err().message;
    let back = json!({ "op": "change_mcp", "server": server, "url": whole });
    out += &app(&hub, back).await.unwrap().to_string();
    while let Ok(msg) = told.try_recv() {
        if let Outbound::All(msg) | Outbound::Notice(msg) | Outbound::Thread(_, msg) = &*msg {
            out += &serde_json::to_string(msg).unwrap();
        }
    }
    assert!(!out.contains(KEY), "{out}");
    hub.begin_shutdown();
    hub.settle_mcp().await;
    drop(hub);
    for file in std::fs::read_dir(dir.path()).unwrap() {
        let path = file.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            let found = bytes.windows(KEY.len()).any(|w| w == KEY.as_bytes());
            assert!(!found, "{}", path.display());
        }
    }
    let hub = super::titles::open(dir.path()).await;
    works(&hub, "a restart").await;
}

#[tokio::test]
async fn a_slow_server_holds_up_nobody_elses_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", silent.local_addr().unwrap());
    let new = json!({ "op": "add_mcp", "url": url, "name": "slow", "key": { "kind": "browser" } });
    let slow = app(&hub, new).await.unwrap()["id"].clone();
    let desk = Desk::with_sign_in(3600).await;
    let server = add(&hub, &desk, json!({ "kind": "browser" })).await.id;
    let starts = app(&hub, json!({ "op": "sign_in_mcp", "server": slow }));
    let signs_in = async {
        let (_asked, _) = silent.accept().await.unwrap();
        let back = sign_in(&hub, server).await;
        hub.mcp_came_back(&back).await.unwrap();
    };
    tokio::select! {
        _ = starts => panic!("the slow one came first"),
        () = signs_in => {}
    }
    assert_eq!(now(&hub, server).await.state, McpState::Fine);
}
