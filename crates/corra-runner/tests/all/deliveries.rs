use std::time::Duration;

use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

async fn next(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> RunnerMsg {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("the runner went quiet")
            .expect("the runner hung up")
            .unwrap();
        if let Message::Text(t) = m {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

async fn send(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>, m: &HubMsg) {
    ws.send(Message::Text(serde_json::to_string(m).unwrap().into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_message_for_a_thread_the_runner_doesnt_have_is_handed_back_not_dropped() {
    let home = tempfile::tempdir().unwrap();
    let mut env = crate::EnvGuard::lock().await;
    env.set("HOME", home.path());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{addr}"),
        token: "t".into(),
        sync: false,
        update: false,
        connected: None,
        local_socket: None,
        local_db: None,
    }));
    let (sock, _) = listener.accept().await.unwrap();
    let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
    let RunnerMsg::Hello { takes, prompt, .. } = next(&mut ws).await else {
        panic!("no hello");
    };
    assert!(takes);
    assert!(prompt);
    send(
        &mut ws,
        &HubMsg::Welcome {
            machine: new_id(),
            acks: vec![],
            runner: None,
            git_token: None,
            managed: false,
        },
    )
    .await;
    for _ in 0..2 {
        send(
            &mut ws,
            &HubMsg::Send {
                thread: new_id(),
                input: vec![InputPart::Text { text: "hi".into() }],
                settings: None,
                delivery: Some("d1".into()),
            },
        )
        .await;
        let took = loop {
            if let RunnerMsg::Took { delivery, taken } = next(&mut ws).await {
                break (delivery, taken);
            }
        };
        assert_eq!(took, ("d1".to_string(), false));
    }
    send(
        &mut ws,
        &HubMsg::Request {
            id: 42,
            body: corra_proto::runner::RunnerRequest::Stop { thread: new_id() },
        },
    )
    .await;
    let reply_id = loop {
        if let RunnerMsg::Reply { id, err, .. } = next(&mut ws).await {
            assert!(err.is_none(), "stop request returned error: {err:?}");
            break id;
        }
    };
    assert_eq!(reply_id, 42);
    runner.abort();
}

#[tokio::test]
async fn deleting_a_thread_removes_its_uploads_and_no_one_elses() {
    let home = tempfile::tempdir().unwrap();
    let mut env = crate::EnvGuard::lock().await;
    env.set("HOME", home.path());
    let (gone, kept) = (new_id(), new_id());
    let uploads = home.path().join(".corra/uploads");
    for t in [gone, kept] {
        std::fs::create_dir_all(uploads.join(t.to_string())).unwrap();
        std::fs::write(uploads.join(t.to_string()).join("a1-notes.txt"), "notes").unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{addr}"),
        token: "t".into(),
        sync: false,
        update: false,
        connected: None,
        local_socket: None,
        local_db: None,
    }));
    let (sock, _) = listener.accept().await.unwrap();
    let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
    let RunnerMsg::Hello { .. } = next(&mut ws).await else {
        panic!("no hello");
    };
    send(
        &mut ws,
        &HubMsg::Welcome {
            machine: new_id(),
            acks: vec![],
            runner: None,
            git_token: None,
            managed: false,
        },
    )
    .await;
    send(&mut ws, &HubMsg::CleanupUploads { thread: gone }).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while uploads.join(gone.to_string()).exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the deleted thread's uploads stayed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(uploads.join(kept.to_string()).join("a1-notes.txt").exists());
    runner.abort();
}
