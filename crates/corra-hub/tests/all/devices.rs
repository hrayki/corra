use std::net::SocketAddr;
use std::time::Duration;

use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, hash_token, new_token};
use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1";

async fn serve(dir: &std::path::Path) -> (String, HubRef) {
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let app = corra_hub::finish(built.router);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    (addr.to_string(), hub)
}

async fn app(addr: &str, token: &str) -> Ws {
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/app?token={token}"))
        .await
        .unwrap();
    ws
}

async fn ask(ws: &mut Ws, id: u64, call: Value) -> Result<Value, String> {
    let mut req = call;
    req["id"] = json!(id);
    ws.send(Message::Text(req.to_string().into()))
        .await
        .unwrap();
    loop {
        let m = tokio::time::timeout(Duration::from_secs(20), ws.next())
            .await
            .expect("the hub went quiet")
            .expect("the hub hung up")
            .unwrap();
        let Message::Text(t) = m else { continue };
        let v: Value = serde_json::from_str(&t).unwrap();
        if v["t"] == "reply" && v["id"] == id {
            return match v["err"].as_str() {
                Some(e) => Err(e.to_string()),
                None => Ok(v["ok"].clone()),
            };
        }
    }
}

async fn closed_with(ws: &mut Ws) -> Option<CloseCode> {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("the connection stayed open")
        {
            Some(Ok(Message::Close(frame))) => return frame.map(|f| f.code),
            Some(Ok(_)) => continue,
            Some(Err(_)) | None => return None,
        }
    }
}

fn sessions_by_id(list: &Value) -> std::collections::HashMap<String, Value> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|s| (s["id"].as_str().unwrap().to_string(), s.clone()))
        .collect()
}

#[tokio::test]
async fn a_signed_out_session_loses_its_open_app_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = serve(dir.path()).await;
    let mine = corra_hub::auth::create_device_session(hub.db(), "laptop")
        .await
        .unwrap();
    let phone = corra_hub::auth::create_device_session(hub.db(), "phone")
        .await
        .unwrap();
    let mut me = app(&addr, &mine).await;
    let mut lost = app(&addr, &phone).await;

    let list = ask(&mut me, 1, json!({ "op": "sessions" })).await.unwrap();
    assert_eq!(list.as_array().unwrap().len(), 2);
    ask(
        &mut me,
        2,
        json!({ "op": "revoke_session", "session": hash_token(&phone) }),
    )
    .await
    .unwrap();

    assert_eq!(closed_with(&mut lost).await, Some(CloseCode::from(4401)));
    let again = tokio_tungstenite::connect_async(format!("ws://{addr}/app?token={phone}")).await;
    assert!(again.is_err(), "a revoked token opened the app again");
    let list = ask(&mut me, 3, json!({ "op": "sessions" })).await.unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
}

#[tokio::test]
async fn signing_out_through_the_api_closes_that_devices_app_too() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = serve(dir.path()).await;
    let phone = corra_hub::auth::create_device_session(hub.db(), "phone")
        .await
        .unwrap();
    let mut open = app(&addr, &phone).await;
    let r = reqwest::Client::new()
        .post(format!("http://{addr}/auth/logout"))
        .bearer_auth(&phone)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());
    assert_eq!(closed_with(&mut open).await, Some(CloseCode::from(4401)));
    assert!(!corra_hub::auth::session_valid(&hub, &phone).await);
}

#[tokio::test]
async fn the_list_marks_the_callers_own_session() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = serve(dir.path()).await;
    let mine = corra_hub::auth::create_device_session(hub.db(), "laptop")
        .await
        .unwrap();
    let other = corra_hub::auth::create_device_session(hub.db(), "pixel")
        .await
        .unwrap();
    let mut ws = app(&addr, &mine).await;
    let list = ask(&mut ws, 1, json!({ "op": "sessions" })).await.unwrap();
    assert_eq!(list[0]["id"], hash_token(&mine), "{list}");
    let rows = sessions_by_id(&list);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[&hash_token(&mine)]["current"], true);
    assert_eq!(rows[&hash_token(&mine)]["title"], "laptop");
    assert!(rows[&hash_token(&mine)]["used"].as_i64().is_some());
    assert_eq!(rows[&hash_token(&other)]["current"], false);
    assert_eq!(rows[&hash_token(&other)]["method"], "cli");

    let mut theirs = app(&addr, &other).await;
    let list = ask(&mut theirs, 1, json!({ "op": "sessions" }))
        .await
        .unwrap();
    let rows = sessions_by_id(&list);
    assert_eq!(rows[&hash_token(&other)]["current"], true);
    assert_eq!(rows[&hash_token(&mine)]["current"], false);
}

#[tokio::test]
async fn a_paired_device_is_named_from_its_own_user_agent() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = serve(dir.path()).await;
    let mine = corra_hub::auth::create_device_session(hub.db(), "laptop")
        .await
        .unwrap();
    let http = reqwest::Client::new();
    let code: Value = http
        .post(format!("http://{addr}/auth/pair/start"))
        .bearer_auth(&mine)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let paired: Value = http
        .post(format!("http://{addr}/auth/pair/finish"))
        .header("user-agent", IPHONE)
        .json(&json!({ "code": code["code"], "name": "<b>Totally my laptop</b>" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = paired["token"].as_str().unwrap();

    let mut ws = app(&addr, &mine).await;
    let list = ask(&mut ws, 1, json!({ "op": "sessions" })).await.unwrap();
    let row = &sessions_by_id(&list)[&hash_token(token)];
    assert_eq!(row["title"], "Safari on iPhone");
    assert_eq!(row["method"], "pair");
    assert_eq!(row["form"], "phone");
}

async fn runner(addr: &str, token: &str) -> Ws {
    let mut req = format!("ws://{addr}/runner").into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let hello = RunnerMsg::Hello {
        protocol: PROTOCOL_VERSION,
        info: MachineInfo {
            runner_api: Some(corra_proto::RUNNER_API),
            ..Default::default()
        },
        threads: vec![],
        waiting: vec![],
        unsaved: vec![],
        fresh: false,
        copy: false,
        terms: vec![],
    };
    ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into()))
        .await
        .unwrap();
    loop {
        let m = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("no welcome")
            .expect("the hub hung up")
            .unwrap();
        if let Message::Text(t) = m
            && matches!(serde_json::from_str(&t).unwrap(), HubMsg::Welcome { .. })
        {
            return ws;
        }
    }
}

#[tokio::test]
async fn a_removed_paired_machine_is_cut_off_and_its_token_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = serve(dir.path()).await;
    let token = new_token("cm");
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "desk".into(),
            provider: "existing".into(),
            project: None,
            size: "existing".into(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let project = hub
        .create_project(NewProject {
            name: "p".into(),
            machine: Some(machine),
            path: Some("/tmp/p".into()),
            provider: Some("existing".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let thread = Thread {
        id: new_id(),
        project: project.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: None,
        cwd: "/tmp/p".into(),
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
    };
    hub.db().insert_thread(&thread).await.unwrap();

    let mut box_ws = runner(&addr, &token).await;
    let me = corra_hub::auth::create_device_session(hub.db(), "laptop")
        .await
        .unwrap();
    let mut ws = app(&addr, &me).await;
    let box_closed = tokio::spawn(async move {
        loop {
            match tokio::time::timeout(Duration::from_secs(5), box_ws.next())
                .await
                .expect("the removed machine's runner stayed connected")
            {
                Some(Ok(Message::Text(t))) => {
                    if let Ok(HubMsg::Request { id, .. }) = serde_json::from_str::<HubMsg>(&t) {
                        let reply = RunnerMsg::Reply {
                            id,
                            ok: Some(Value::Null),
                            err: None,
                        };
                        let _ = box_ws
                            .send(Message::Text(serde_json::to_string(&reply).unwrap().into()))
                            .await;
                    }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => continue,
            }
        }
    });
    ask(
        &mut ws,
        1,
        json!({ "op": "remove_machine", "machine": machine.to_string() }),
    )
    .await
    .unwrap();
    box_closed.await.unwrap();
    let mut req = format!("ws://{addr}/runner").into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    match tokio_tungstenite::connect_async(req).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => {
            assert_eq!(r.status(), 401)
        }
        other => panic!("the old token was let back in: {:?}", other.map(|_| ())),
    }
    assert!(hub.auth_machine_token(&token).await.unwrap().is_none());
    assert!(!hub.runner_connected(machine));
    assert_eq!(
        hub.db().machine(machine).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    assert!(hub.db().thread(thread.id).await.unwrap().is_some());

    let again = ask(
        &mut ws,
        2,
        json!({ "op": "remove_machine", "machine": machine.to_string() }),
    )
    .await;
    assert!(again.is_err());
}

#[tokio::test]
async fn a_machine_corra_made_cant_be_removed_as_paired() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = serve(dir.path()).await;
    let token = new_token("cm");
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "cloud".into(),
            provider: "modal".into(),
            project: None,
            size: "4x8".into(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: Some("sb-1".into()),
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let me = corra_hub::auth::create_device_session(hub.db(), "laptop")
        .await
        .unwrap();
    let mut ws = app(&addr, &me).await;
    let r = ask(
        &mut ws,
        1,
        json!({ "op": "remove_machine", "machine": machine.to_string() }),
    )
    .await;
    assert!(r.is_err());
    assert_ne!(
        hub.db().machine(machine).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    assert!(hub.auth_machine_token(&token).await.unwrap().is_some());
}

#[tokio::test]
async fn a_message_i_send_is_timed_and_one_an_agent_sends_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = serve(dir.path()).await;
    let token = corra_hub::auth::create_device_session(hub.db(), "laptop")
        .await
        .unwrap();
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("existing".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let thread = async |title: &str| {
        let t = Thread {
            id: new_id(),
            project: p.id,
            title: title.into(),
            agent: AgentKind::Claude,
            machine: None,
            session_id: None,
            cwd: "~".into(),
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
        };
        hub.db().insert_thread(&t).await.unwrap();
        t
    };
    let mine = thread("mine").await;
    let other = thread("other").await;
    let mut me = app(&addr, &token).await;

    let before = now_ms();
    ask(
        &mut me,
        1,
        json!({ "op": "send", "thread": mine.id, "input": [{ "type": "text", "text": "hi" }] }),
    )
    .await
    .unwrap();
    corra_hub::tools::call(
        &hub,
        new_id(),
        mine.id,
        "turn",
        "threads.send",
        json!({ "thread": other.id.to_string(), "message": "from an agent" }),
    )
    .await
    .unwrap();

    let mut fresh = app(&addr, &token).await;
    let mut sent = async || {
        while let Some(m) = fresh.next().await {
            let Message::Text(t) = m.unwrap() else {
                continue;
            };
            let v: Value = serde_json::from_str(&t).unwrap();
            if v["t"] == "sent" {
                return (v["thread"].clone(), v["at"].as_i64().unwrap());
            }
        }
        panic!("the hub hung up");
    };
    let (thread, at) = tokio::time::timeout(Duration::from_secs(5), sent())
        .await
        .expect("my message wasn't timed");
    assert_eq!(thread, mine.id.to_string());
    assert!(at >= before);
    let after = crate::heard_once_quiet(&mut fresh).await;
    assert!(
        !after.iter().any(|m| m.contains(r#""t":"sent""#)),
        "an agent's message counted as mine: {after:?}"
    );
}

struct FakeCloud {
    destroyed: std::sync::Mutex<Vec<String>>,
    forgotten: std::sync::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl corra_hub::providers::Provider for FakeCloud {
    fn name(&self) -> &'static str {
        "fakecloud"
    }
    fn describe(&self) -> corra_hub::providers::Description {
        corra_hub::providers::Description {
            label: "FakeCloud",
            about: "",
            keys_url: None,
            credentials: &[],
            kinds: vec![],
            listed: true,
        }
    }
    fn creates_machines(&self) -> bool {
        true
    }
    fn sleeps(&self) -> bool {
        true
    }
    async fn destroy(&self, _hub: &corra_hub::hub::Hub, r: &str) -> anyhow::Result<()> {
        self.destroyed.lock().unwrap().push(r.into());
        Ok(())
    }
    async fn forget(&self, _hub: &corra_hub::hub::Hub, s: &str) -> anyhow::Result<()> {
        self.forgotten.lock().unwrap().push(s.into());
        Ok(())
    }
}

#[tokio::test]
async fn deleting_a_cloud_machine_forgets_its_sleep_and_clears_its_token() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = serve(dir.path()).await;
    let fake = std::sync::Arc::new(FakeCloud {
        destroyed: Default::default(),
        forgotten: Default::default(),
    });
    hub.providers().add(fake.clone());
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("fakecloud".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "cloud-asleep".into(),
            provider: "fakecloud".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: hash_token("t"),
            provider_ref: Some("sb-1".into()),
            status: MachineStatus::Asleep,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    hub.db()
        .set_machine_sleep_ref(m, Some("snap-1"))
        .await
        .unwrap();
    hub.secrets()
        .set(&format!("machine_token.{m}"), "t")
        .await
        .unwrap();
    let thread = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(m),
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
    hub.db().insert_thread(&thread).await.unwrap();

    let me = corra_hub::auth::create_device_session(hub.db(), "laptop")
        .await
        .unwrap();
    let mut ws = app(&addr, &me).await;
    ask(
        &mut ws,
        1,
        json!({ "op": "destroy_machine", "machine": m.to_string() }),
    )
    .await
    .unwrap();

    assert!(fake.destroyed.lock().unwrap().is_empty());
    assert_eq!(*fake.forgotten.lock().unwrap(), vec!["snap-1"]);
    assert!(hub.db().machine_sleep_ref(m).await.unwrap().is_none());
    assert!(
        hub.secrets()
            .get(&format!("machine_token.{m}"))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        hub.db().machine(m).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    assert_eq!(
        hub.db().thread(thread.id).await.unwrap().unwrap().status,
        ThreadStatus::Idle
    );
}

#[tokio::test]
async fn an_app_that_goes_silent_without_closing_is_let_go() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let o = super::uploads::offline_computer().await;
    let mut app = tokio::net::TcpStream::connect(o.base.trim_start_matches("http://"))
        .await
        .unwrap();
    app.write_all(
        b"GET /app HTTP/1.1\r\nHost: hub\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
          Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
    )
    .await
    .unwrap();
    assert!(app.read_u8().await.is_ok());
    tokio::time::pause();
    let let_go = async {
        let mut heard = [0; 4096];
        while let Ok(1..) = app.read(&mut heard).await {}
    };
    tokio::time::timeout(std::time::Duration::from_secs(300), let_go)
        .await
        .expect("the hub kept a connection nobody answers on");
}
