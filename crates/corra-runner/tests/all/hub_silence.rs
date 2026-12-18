use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;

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
    }));
    fake_hub.await.unwrap();
    runner.abort();
    assert!(runner.await.unwrap_err().is_cancelled());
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
    }));
    reconnected_rx
        .await
        .expect("the runner never reconnected to the fake hub");
    runner.abort();
    assert!(runner.await.unwrap_err().is_cancelled());
    fake_hub.abort();
    fake_hub.await.ok();
}
