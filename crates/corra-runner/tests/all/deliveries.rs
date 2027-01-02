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
async fn a_stop_for_a_thread_the_runner_doesnt_have_is_answered() {
    let home = tempfile::tempdir().unwrap();
    let mut env = crate::EnvGuard::lock().await;
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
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
            api: None,
            github: None,
            access: vec![],
        },
    )
    .await;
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
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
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
        local_socket: None,
        data_dir: Some(home.path().join("data")),
        first_retry: crate::RETRY,
        managed: false,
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
            api: None,
            github: None,
            access: vec![],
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
