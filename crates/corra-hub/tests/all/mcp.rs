use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use corra_hub::hub::mcp::{Servers, Talk};
use corra_hub::hub::{HubRef, NewThread};
use corra_proto::app::AppCall;
use corra_proto::images::ImageRef;
use corra_proto::mcp::{AppPage, McpError, McpServer};
use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

#[derive(Default)]
struct Desk {
    gone: Mutex<bool>,
    asked: Mutex<Vec<(String, Value)>>,
}

#[async_trait]
impl Servers for Desk {
    async fn of(&self, _hub: &HubRef, _thread: &Thread) -> Vec<McpServer> {
        if *self.gone.lock().unwrap() {
            return vec![];
        }
        let desk = json!({
            "name": "desk",
            "tools": [
                { "name": "wipe", "_meta": { "ui": { "visibility": ["model"] } } },
                { "name": "turn", "_meta": { "ui": { "visibility": ["app"] } } },
            ],
        });
        vec![serde_json::from_value(desk).unwrap()]
    }

    async fn ask(&self, talk: &Talk, method: &str, params: Value) -> Result<Value, McpError> {
        if params["name"] == "wipe" {
            let question = json!({ "message": "Sure?", "requestedSchema": { "type": "object", "properties": {} } });
            return Ok(talk.elicit(&question).await);
        }
        self.asked.lock().unwrap().push((method.into(), params));
        Ok(json!({ "content": [] }))
    }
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

async fn prompted(hub: &HubRef, rx: &mut mpsc::UnboundedReceiver<HubMsg>, m: MachineId) -> usize {
    loop {
        let msg = rx.recv().await.unwrap();
        if let HubMsg::Prompt { spec, .. } = msg {
            return spec.mcp.len();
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
    hub.set_servers(Arc::new(Desk::default()));
    let (project, machine, _rx) = super::titles::setup(&hub).await;
    let new = NewThread {
        machine: Some(machine),
        ..NewThread::new(project, AgentKind::Codex)
    };
    let thread = hub.create_thread(new, vec![]).await.unwrap().id;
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
        let said =
            tokio::spawn(async move { corra_hub::calls::exec_call(&sent, say(thread)).await });
        given.push(prompted(&hub, &mut rx, machine).await);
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
    let desk = Arc::new(Desk::default());
    hub.set_servers(desk.clone());
    let (project, machine, _rx) = super::titles::setup(&hub).await;
    let new = NewThread {
        machine: Some(machine),
        ..NewThread::new(project, AgentKind::Codex)
    };
    let thread = hub.create_thread(new, vec![]).await.unwrap().id;
    let html = hub.put_blob(b"<p>".to_vec()).await.unwrap();
    let page = AppPage {
        server: "desk".into(),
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
        corra_hub::calls::exec_call(&hub, call).await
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
    *desk.gone.lock().unwrap() = true;
    let refused = ask(seq, "tools/call", json!({ "name": "turn" }))
        .await
        .unwrap();
    assert_eq!(refused["error"]["code"], McpError::REFUSED);
    assert_eq!(desk.asked.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_call_takes_its_question_back_before_the_runner_says_its_idle() {
    let dir = tempfile::tempdir().unwrap();
    let hub = super::titles::open(dir.path()).await;
    hub.set_servers(Arc::new(Desk::default()));
    let (project, machine, _rx) = super::titles::setup(&hub).await;
    let new = NewThread {
        machine: Some(machine),
        ..NewThread::new(project, AgentKind::Codex)
    };
    let thread = hub.create_thread(new, vec![]).await.unwrap().id;
    let (tx, _heard) = mpsc::unbounded_channel();
    for id in 1..=20 {
        let call = RunnerMsg::McpCall {
            id,
            thread,
            turn: "t".into(),
            server: "desk".into(),
            method: "tools/call".into(),
            params: json!({ "name": "wipe" }),
        };
        corra_hub::calls::from_runner(&hub, machine, &tx, call)
            .await
            .unwrap();
        let at = hub.clone();
        let status = move |want: ThreadStatus| {
            let hub = at.clone();
            async move { hub.db().thread(thread).await.unwrap().unwrap().status == want }
        };
        crate::until(&hub, "its question", || status(ThreadStatus::Waiting)).await;
        let cancel = RunnerMsg::McpCancel { id };
        corra_hub::calls::from_runner(&hub, machine, &tx, cancel)
            .await
            .unwrap();
        hub.runner_status(thread, ThreadStatus::Idle).await.unwrap();
        assert!(status(ThreadStatus::Idle).await, "round {id}");
        assert!(hub.db().open_requests(thread).await.unwrap().is_empty());
    }
}
