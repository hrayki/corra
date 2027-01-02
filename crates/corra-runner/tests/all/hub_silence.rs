use std::time::Duration;

use corra_proto::app::{AppCall, HubToApp};
use corra_proto::runner::{HUB_PING_INTERVAL, HubMsg, RunnerMsg};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;

use super::linked::{LocalApp, abort_runner, wait_socket};

async fn next_text(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> String {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(text))) => return text.to_string(),
            Some(Ok(
                Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_),
            )) => {
                continue;
            }
            Some(Ok(Message::Close(_))) => panic!("the runner closed before its hello"),
            Some(Err(e)) => panic!("the runner's websocket failed: {e}"),
            None => panic!("the runner disconnected before its hello"),
        }
    }
}

fn welcome() -> String {
    serde_json::to_string(&HubMsg::Welcome {
        machine: new_id(),
        acks: vec![],
        runner: None,
        git_token: None,
        managed: false,
        api: None,
        github: None,
        access: vec![],
    })
    .unwrap()
}

#[tokio::test]
async fn a_runner_sends_no_copy_messages_to_an_older_hub() {
    let home = tempfile::tempdir().unwrap();
    let mut env = crate::EnvGuard::lock().await;
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let fake_hub = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
        let hello = next_text(&mut ws).await;
        let RunnerMsg::Hello { info, copy, .. } = serde_json::from_str(&hello).unwrap() else {
            panic!("expected Hello");
        };
        assert_eq!(info.runner_api, Some(RUNNER_API));
        assert!(copy);
        let mut welcome: serde_json::Value = serde_json::from_str(&welcome()).unwrap();
        welcome["api"] = serde_json::json!(3);
        ws.send(Message::Text(welcome.to_string().into()))
            .await
            .unwrap();
        let update = serde_json::to_string(&HubMsg::Request {
            id: 99,
            body: corra_proto::runner::RunnerRequest::UpdateRunner,
        })
        .unwrap();
        ws.send(Message::Text(update.into())).await.unwrap();
        let mut before_reply = vec![];
        loop {
            let msg: RunnerMsg = serde_json::from_str(&next_text(&mut ws).await).unwrap();
            if matches!(msg, RunnerMsg::Reply { id: 99, .. }) {
                break;
            }
            before_reply.push(msg);
        }
        assert!(
            before_reply.is_empty(),
            "the runner sent new protocol messages to an older hub: {before_reply:?}"
        );
    });
    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{addr}"),
        token: "t".into(),
        sync: false,
        update: false,
        local_socket: Some(home.path().join("local.sock")),
        data_dir: Some(home.path().join("data")),
        first_retry: crate::RETRY,
        managed: false,
    }));
    fake_hub.await.unwrap();
    runner.abort();
    assert!(runner.await.unwrap_err().is_cancelled());
}

#[expect(
    clippy::result_large_err,
    reason = "the websocket handshake callback fixes its error response type"
)]
fn accept_app_protocol(
    req: &tokio_tungstenite::tungstenite::handshake::server::Request,
    mut resp: tokio_tungstenite::tungstenite::handshake::server::Response,
) -> Result<
    tokio_tungstenite::tungstenite::handshake::server::Response,
    tokio_tungstenite::tungstenite::handshake::server::ErrorResponse,
> {
    if let Some(protocol) = req
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok())
        && let Some(first) = protocol.split(',').next()
        && let Ok(value) = first.trim().parse()
    {
        resp.headers_mut().insert("sec-websocket-protocol", value);
    }
    Ok(resp)
}

type AppWs = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

async fn joined(listener: &tokio::net::TcpListener) -> AppWs {
    let (sock, _) = listener.accept().await.unwrap();
    let mut main = tokio_tungstenite::accept_async(sock).await.unwrap();
    let hello = next_text(&mut main).await;
    assert!(matches!(
        serde_json::from_str::<RunnerMsg>(&hello).unwrap(),
        RunnerMsg::Hello { .. }
    ));
    main.send(Message::Text(welcome().into())).await.unwrap();
    main
}

async fn linked_app(listener: &tokio::net::TcpListener) -> AppWs {
    let (sock, _) = listener.accept().await.unwrap();
    tokio_tungstenite::accept_hdr_async(sock, accept_app_protocol)
        .await
        .unwrap()
}

async fn silent_hub(
    listener: tokio::net::TcpListener,
    main_ready: oneshot::Sender<()>,
    app_ready: oneshot::Sender<()>,
) {
    let main = joined(&listener).await;
    main_ready.send(()).unwrap();
    let (mut main_sink, mut main_stream) = main.split();
    tokio::spawn(async move {
        let mut ping = tokio::time::interval(HUB_PING_INTERVAL);
        loop {
            tokio::select! {
                _ = ping.tick() => {
                    if main_sink.send(Message::Ping(Default::default())).await.is_err() {
                        break;
                    }
                }
                frame = main_stream.next() => {
                    if frame.is_none() {
                        break;
                    }
                }
            }
        }
    });
    let mut app = linked_app(&listener).await;
    let snapshot = snapshot().to_string();
    app.send(Message::Text(snapshot.into())).await.unwrap();
    app_ready.send(()).unwrap();
    while app.next().await.is_some() {}
}

fn snapshot() -> Value {
    json!(HubToApp::Snapshot {
        projects: vec![],
        deleted_projects: vec![],
        machines: vec![],
        threads: vec![],
        build: None,
        settings: None,
        local: None,
        providers: vec![],
        picks: vec![],
        harnesses: vec![],
        logins: vec![],
        accounts: vec![],
        servers: vec![],
        choices: vec![],
        phone: None,
        speech: None,
        sent: None,
    })
}

#[tokio::test]
async fn desktop_and_a_newer_hub_hear_each_other_through_an_older_runner() {
    let home = tempfile::tempdir().unwrap();
    let mut env = crate::EnvGuard::lock().await;
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (main_ready, main_ready_rx) = oneshot::channel();
    let newer_hub = tokio::spawn(async move {
        let _main = joined(&listener).await;
        main_ready.send(()).unwrap();
        let mut ws = linked_app(&listener).await;
        let mut first = snapshot();
        first["harnesses"] = json!([{ "kind": "hermes", "protocol": "telepathy" }]);
        first["moods"] = json!(["calm"]);
        let news = json!({ "t": "weather", "sky": "clear" });
        for said in [first, news] {
            ws.send(Message::Text(said.to_string().into()))
                .await
                .unwrap();
        }
        let asked: Value = serde_json::from_str(&next_text(&mut ws).await).unwrap();
        let reply = json!({ "t": "reply", "id": asked["id"], "ok": asked });
        ws.send(Message::Text(reply.to_string().into()))
            .await
            .unwrap();
        while ws.next().await.is_some() {}
    });
    let sock = home.path().join("local.sock");
    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{addr}"),
        token: "t".into(),
        sync: false,
        update: false,
        local_socket: Some(sock.clone()),
        data_dir: Some(home.path().join("data")),
        first_retry: crate::RETRY,
        managed: false,
    }));
    main_ready_rx.await.unwrap();
    let mut app = LocalApp::connect(&sock).await;
    let fly = json!({ "id": 41, "op": "fly", "to": "the lake" });
    app.send_raw(fly.clone()).await;
    let refused = loop {
        let said = app.next_raw().await;
        if said["t"] == "reply" {
            break said;
        }
    };
    assert_eq!(refused["id"], 41);
    assert!(refused["err"].is_string(), "{refused}");

    app.send_raw(json!({ "id": 42, "op": "use_hub", "token": "t" }))
        .await;
    let mut heard = vec![];
    while heard.last().is_none_or(|m: &Value| m["t"] != "weather") {
        heard.push(app.next_raw().await);
    }
    let there = heard.iter().find(|m| m["moods"] == json!(["calm"]));
    let there = there.expect("Desktop never got the hub's first message");
    assert_eq!(there["harnesses"][0]["protocol"], "telepathy");
    assert_eq!(there["local"]["hub_connected"], true);
    assert_eq!(heard.last().unwrap()["sky"], "clear");

    app.send_raw(fly).await;
    let said = app.next_raw().await;
    assert_eq!(said["id"], 41);
    assert_eq!(
        (&said["ok"]["op"], &said["ok"]["to"]),
        (&json!("fly"), &json!("the lake"))
    );
    abort_runner(runner).await;
    newer_hub.abort();
    newer_hub.await.ok();
}

#[tokio::test]
async fn the_linked_app_connection_goes_offline_when_the_hub_stops_sending_frames() {
    let home = tempfile::tempdir().unwrap();
    let mut env = crate::EnvGuard::lock().await;
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (main_ready, main_ready_rx) = oneshot::channel();
    let (app_ready, app_ready_rx) = oneshot::channel();
    let fake_hub = tokio::spawn(silent_hub(listener, main_ready, app_ready));
    let sock = home.path().join("local.sock");
    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{addr}"),
        token: "t".into(),
        sync: false,
        update: false,
        local_socket: Some(sock.clone()),
        data_dir: Some(home.path().join("data")),
        first_retry: crate::RETRY,
        managed: false,
    }));
    wait_socket(&sock).await;
    main_ready_rx.await.unwrap();
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: "t".into(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    app_ready_rx.await.unwrap();
    app.wait_for(|m| {
        matches!(
            m,
            HubToApp::Snapshot {
                local: Some(local),
                ..
            } if local.hub_connected
        )
    })
    .await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(41)).await;
    tokio::time::resume();
    let offline = tokio::time::timeout(
        Duration::from_secs(10),
        app.wait_for(|m| {
            matches!(
                m,
                HubToApp::Snapshot {
                    local: Some(local),
                    ..
                } if !local.hub_connected
            )
        }),
    )
    .await;
    assert!(
        offline.is_ok(),
        "the linked app connection stayed online after the hub went silent"
    );
    abort_runner(runner).await;
    fake_hub.abort();
    fake_hub.await.ok();
}

#[tokio::test(start_paused = true)]
async fn the_runner_reconnects_when_the_hub_stops_sending_frames() {
    let home = tempfile::tempdir().unwrap();
    let mut env = crate::EnvGuard::lock().await;
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (reconnected, reconnected_rx) = oneshot::channel();
    let fake_hub = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
        let hello = next_text(&mut ws).await;
        assert!(matches!(
            serde_json::from_str::<RunnerMsg>(&hello).unwrap(),
            RunnerMsg::Hello { .. }
        ));
        ws.send(Message::Text(welcome().into())).await.unwrap();
        let held = ws;
        let (sock, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
        let hello = next_text(&mut ws).await;
        assert!(matches!(
            serde_json::from_str::<RunnerMsg>(&hello).unwrap(),
            RunnerMsg::Hello { .. }
        ));
        ws.send(Message::Text(welcome().into())).await.unwrap();
        reconnected.send(()).ok();
        drop(held);
        let _held = ws;
    });
    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{addr}"),
        token: "t".into(),
        sync: false,
        update: false,
        local_socket: None,
        data_dir: Some(home.path().join("data")),
        first_retry: crate::RETRY,
        managed: false,
    }));
    reconnected_rx
        .await
        .expect("the runner never reconnected to the fake hub");
    runner.abort();
    assert!(runner.await.unwrap_err().is_cancelled());
    fake_hub.abort();
    fake_hub.await.ok();
}
