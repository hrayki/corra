use std::net::SocketAddr;
use std::time::Duration;

use corra_hub::blobs::sha256_hex;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, hash_token, new_token};
use corra_proto::app::AppCall;
use corra_proto::runner::{HubMsg, LocalSession, RunnerMsg, RunnerRequest};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Rig {
    _dir: tempfile::TempDir,
    url: String,
    hub: HubRef,
    token: String,
    machine: MachineId,
    thread: ThreadId,
    build: String,
}

async fn rig(env: &mut crate::EnvGuard) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let runner = dir.path().join("corra-runner");
    std::fs::write(&runner, b"the hub's runner").unwrap();
    env.set("CORRA_RUNNER_BIN", &runner);
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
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
    let token = new_token("cm");
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            machine: Some(machine),
            provider: Some(EXISTING_PROVIDER.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let thread = new_id();
    hub.db()
        .insert_thread(&Thread {
            id: thread,
            project: p.id,
            title: "t".into(),
            agent: AgentKind::Claude,
            machine: Some(machine),
            session_id: Some("s1".into()),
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
            worker: None,
        })
        .await
        .unwrap();
    Rig {
        _dir: dir,
        url,
        hub,
        token,
        machine,
        thread,
        build: sha256_hex(b"the hub's runner"),
    }
}

async fn send(ws: &mut Ws, m: &RunnerMsg) {
    ws.send(Message::Text(serde_json::to_string(m).unwrap().into()))
        .await
        .unwrap();
}

async fn next(ws: &mut Ws) -> HubMsg {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(8), ws.next())
            .await
            .expect("the hub went quiet")
            .expect("the hub hung up")
            .unwrap();
        if let Message::Text(t) = m {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

async fn connect(rig: &Rig, build: &str, fresh: bool) -> Ws {
    let mut req = format!("{}/runner", rig.url.replace("http://", "ws://"))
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
                runner_build: Some(build.into()),
                ..Default::default()
            },
            threads: vec![],
            waiting: vec![],
            unsaved: vec![],
            fresh,
        },
    )
    .await;
    loop {
        if let HubMsg::Welcome { .. } = next(&mut ws).await {
            return ws;
        }
    }
}

fn asks_to_update(m: &HubMsg) -> bool {
    matches!(
        m,
        HubMsg::Request {
            body: RunnerRequest::UpdateRunner,
            ..
        }
    )
}

async fn kept(rig: &Rig) -> bool {
    let m = rig.hub.db().machine(rig.machine).await.unwrap().unwrap();
    rig.hub.holds_files(&m)
}

#[tokio::test]
async fn an_outdated_runner_gets_no_work_and_its_machine_is_kept_until_it_saves() {
    let mut env = crate::EnvGuard::lock().await;
    let rig = rig(&mut env).await;
    let mut old = connect(&rig, "an older build", false).await;
    let first = next(&mut old).await;
    assert!(asks_to_update(&first), "{first:?}");
    assert!(kept(&rig).await);

    let sending = {
        let hub = rig.hub.clone();
        let thread = rig.thread;
        tokio::spawn(async move {
            corra_hub::calls::exec_call(
                &hub,
                AppCall::Send {
                    thread,
                    input: vec![InputPart::Text {
                        text: "carry on".into(),
                    }],
                    settings: None,
                    queue: false,
                    client_id: None,
                },
            )
            .await
        })
    };
    let then = next(&mut old).await;
    assert!(asks_to_update(&then), "the outdated runner got {then:?}");
    drop(old);

    let mut new = connect(&rig, &rig.build, true).await;
    let mut prompted = false;
    let mut asked = vec![];
    while !prompted {
        let m = next(&mut new).await;
        if let HubMsg::SaveSessions { sessions } = &m {
            asked = sessions.clone();
            continue;
        }
        if let HubMsg::Request {
            id,
            body: RunnerRequest::Prepare { .. },
        } = &m
        {
            send(
                &mut new,
                &RunnerMsg::Reply {
                    id: *id,
                    ok: Some(json!({ "ok": true, "log": "" })),
                    err: None,
                },
            )
            .await;
            continue;
        }
        let HubMsg::Prompt { spec, .. } = m else {
            panic!("the current runner got {m:?}");
        };
        assert_eq!(spec.thread, rig.thread);
        prompted = true;
    }
    assert_eq!(
        asked,
        vec![LocalSession {
            thread: rig.thread,
            agent: AgentKind::Claude,
            cwd: "~/projects/p".into(),
            session_id: "s1".into(),
        }]
    );
    sending.await.unwrap().unwrap();

    for (ok, held) in [(false, true), (true, false)] {
        send(
            &mut new,
            &RunnerMsg::Saved {
                thread: rig.thread,
                ok,
            },
        )
        .await;
        let saw = tokio::time::timeout(Duration::from_secs(8), async {
            while kept(&rig).await != held {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(saw.is_ok(), "the machine is still kept={}", !held);
    }
}
