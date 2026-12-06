use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use corra_runner::local::store::{LocalStore, LocalThread};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::Message;

async fn rpc(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    req: Value,
) -> Value {
    let id = req["id"].as_u64().unwrap();
    let mut line = serde_json::to_string(&req).unwrap();
    line.push('\n');
    writer.write_all(line.as_bytes()).await.unwrap();
    let mut buf = String::new();
    loop {
        buf.clear();
        let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut buf))
            .await
            .expect("timed out waiting for local reply")
            .unwrap();
        assert!(n > 0, "local socket closed");
        let v: Value = serde_json::from_str(buf.trim()).unwrap();
        if v.get("id").and_then(Value::as_u64) == Some(id) {
            return v;
        }
    }
}

async fn next_ws(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> RunnerMsg {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("runner went quiet")
            .expect("runner hung up")
            .unwrap();
        if let Message::Text(t) = m {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

#[tokio::test]
async fn local_daemon_serves_offline_and_replays_unsynced_events_on_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("local.sock");
    let db_path = dir.path().join("local.db");
    let work_dir = dir.path().join("work-repo");
    std::fs::create_dir_all(&work_dir).unwrap();

    let store = LocalStore::open(&db_path).unwrap();
    let offline_tid = new_id();
    let now = now_ms();
    store
        .upsert_thread(&LocalThread {
            id: offline_tid,
            title: "Offline work".into(),
            agent: AgentKind::Claude,
            cwd: work_dir.to_string_lossy().into(),
            settings: AgentSettings::default(),
            session_id: Some("local-sess".into()),
            status: ThreadStatus::Idle,
            created_at: now,
            updated_at: now,
            last_seq: 0,
            synced_thread: false,
        })
        .unwrap();
    store
        .append_event(
            offline_tid,
            1,
            now + 1,
            &Event::TurnStarted {
                turn: "t1".into(),
                input: vec![InputPart::Text {
                    text: "hello offline".into(),
                }],
                settings: AgentSettings::default(),
                cause: None,
            },
        )
        .unwrap();
    store
        .append_event(
            offline_tid,
            2,
            now + 2,
            &Event::TurnCompleted {
                turn: "t1".into(),
                outcome: TurnOutcome::Completed,
                usage: None,
                error: None,
                resets_at: None,
                anchor: None,
            },
        )
        .unwrap();
    store.record_folder(&work_dir.to_string_lossy()).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);

    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{addr}"),
        token: "test-tok".into(),
        sync: false,
        update: false,
        connected: None,
        local_socket: Some(sock_path.clone()),
        local_db: Some(db_path.clone()),
    }));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !sock_path.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "socket never created"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mode = std::fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "local socket must be owner-only 0600");

    let stream = UnixStream::connect(&sock_path).await.unwrap();
    let (rh, mut wh) = stream.into_split();
    let mut reader = BufReader::new(rh);

    let status = rpc(&mut reader, &mut wh, json!({ "id": 1, "op": "status" })).await;
    assert_eq!(status["ok"]["hub_connected"], false);
    assert_eq!(status["ok"]["unsynced_events"], 2);

    let list = rpc(
        &mut reader,
        &mut wh,
        json!({ "id": 2, "op": "list_threads" }),
    )
    .await;
    assert_eq!(list["ok"]["threads"].as_array().unwrap().len(), 1);
    assert_eq!(list["ok"]["threads"][0]["id"], offline_tid.to_string());

    let sub = rpc(
        &mut reader,
        &mut wh,
        json!({ "id": 3, "op": "subscribe", "thread": offline_tid, "after_seq": 0 }),
    )
    .await;
    assert_eq!(sub["ok"]["events"].as_array().unwrap().len(), 2);

    let folders = rpc(
        &mut reader,
        &mut wh,
        json!({ "id": 4, "op": "list_folders", "path": dir.path().to_string_lossy() }),
    )
    .await;
    assert!(
        folders["ok"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "work-repo")
    );

    let recent = rpc(
        &mut reader,
        &mut wh,
        json!({ "id": 5, "op": "recent_folders" }),
    )
    .await;
    assert_eq!(
        recent["ok"]["folders"][0],
        work_dir.to_string_lossy().as_ref()
    );

    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    let (sock, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept())
        .await
        .expect("runner did not reconnect to hub")
        .unwrap();
    let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
    let RunnerMsg::Hello { threads, .. } = next_ws(&mut ws).await else {
        panic!("expected Hello");
    };
    assert!(threads.iter().any(|t| t.thread == offline_tid));

    let welcome = HubMsg::Welcome {
        machine: new_id(),
        acks: vec![],
        runner: None,
        git_token: None,
        managed: false,
    };
    ws.send(Message::Text(
        serde_json::to_string(&welcome).unwrap().into(),
    ))
    .await
    .unwrap();

    let mut saw_sync_thread = false;
    let mut synced_seqs = vec![];
    while !saw_sync_thread || synced_seqs.len() < 2 {
        match next_ws(&mut ws).await {
            RunnerMsg::SyncLocalThread { thread, title, .. } if thread == offline_tid => {
                assert_eq!(title, "Offline work");
                saw_sync_thread = true;
                let ack = HubMsg::Ack { thread, seq: 0 };
                ws.send(Message::Text(serde_json::to_string(&ack).unwrap().into()))
                    .await
                    .unwrap();
            }
            RunnerMsg::Event { thread, seq, .. } if thread == offline_tid => {
                synced_seqs.push(seq);
                let ack = HubMsg::Ack { thread, seq };
                ws.send(Message::Text(serde_json::to_string(&ack).unwrap().into()))
                    .await
                    .unwrap();
            }
            _ => {}
        }
    }
    assert_eq!(synced_seqs, vec![1, 2]);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let st = rpc(&mut reader, &mut wh, json!({ "id": 6, "op": "status" })).await;
        if st["ok"]["hub_connected"] == true && st["ok"]["unsynced_events"] == 0 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "unsynced_events never drained: {st}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert!(store.unsynced_threads().unwrap().is_empty());
    assert!(store.unsynced_events().unwrap().is_empty());
    runner.abort();
}
