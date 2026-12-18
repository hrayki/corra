use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use corra_proto::app::{AppCall, AppRequest, HubToApp};
use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use corra_runner::local::store::{LocalStore, LocalThread};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::Message;

async fn next_app(reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>) -> HubToApp {
    let mut buf = String::new();
    let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut buf))
        .await
        .expect("timed out waiting for local HubToApp")
        .unwrap();
    assert!(n > 0, "local socket closed");
    serde_json::from_str(buf.trim()).unwrap()
}

async fn call_app(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    id: u64,
    body: AppCall,
) -> (Value, Vec<HubToApp>) {
    let mut line = serde_json::to_string(&AppRequest { id, body }).unwrap();
    line.push('\n');
    writer.write_all(line.as_bytes()).await.unwrap();
    let mut pushed = vec![];
    loop {
        let msg = next_app(reader).await;
        if let HubToApp::Reply { id: rid, ok, err } = msg {
            if rid == id {
                assert!(err.is_none(), "call {id} failed: {err:?}");
                return (ok.unwrap_or(Value::Null), pushed);
            }
        } else {
            pushed.push(msg);
        }
    }
}

async fn socket_made(path: &std::path::Path) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !path.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "socket never created"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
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
async fn local_daemon_speaks_app_protocol_offline_and_replays_on_reconnect() {
    let mut env = crate::EnvGuard::lock().await;
    let dir = tempfile::tempdir().unwrap();
    env.set("HOME", dir.path());
    let sock_path = dir.path().join("local.sock");
    let db_path = dir.path().join("local.db");
    let work_dir = dir.path().join("work-repo");
    std::fs::create_dir_all(&work_dir).unwrap();
    std::fs::write(work_dir.join("README.md"), "# Offline project\n").unwrap();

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
            status: ThreadStatus::Running,
            created_at: now,
            updated_at: now,
            last_seq: 0,
            synced_thread: false,
            pinned_at: None,
            settled_at: Some(now),
            hidden_at: None,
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
                    text: "hello offline searchterm".into(),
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
                summary: None,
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
        local_socket: Some(sock_path.clone()),
        local_db: Some(db_path.clone()),
    }));

    socket_made(&sock_path).await;
    let mode = std::fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "local socket must be owner-only 0600");

    let stream = UnixStream::connect(&sock_path).await.unwrap();
    let (rh, mut wh) = stream.into_split();
    let mut reader = BufReader::new(rh);

    let HubToApp::Snapshot {
        projects,
        machines,
        threads,
        local,
        providers,
        ..
    } = next_app(&mut reader).await
    else {
        panic!("expected immediate Snapshot on connect");
    };
    assert_eq!(projects.len(), 1);
    assert_eq!(machines.len(), 1);
    assert_eq!(machines[0].status, MachineStatus::Connected);
    assert!(
        providers
            .iter()
            .any(|p| p.name == machines[0].provider && !p.creates_machines),
        "offline app needs the provider of this computer to offer it for new threads"
    );
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].id, offline_tid);
    assert_eq!(
        threads[0].status,
        ThreadStatus::Idle,
        "a turn cut off by the last shutdown must not show as still running"
    );
    let local = local.expect("the local runner says how it's syncing");
    assert!(!local.hub_connected);
    assert_eq!(local.unsynced_events, 2);

    let (sub_reply, pushed) = call_app(
        &mut reader,
        &mut wh,
        1,
        AppCall::Subscribe {
            thread: offline_tid,
            after_seq: 0,
            tail: Some(4),
            after_ts: None,
        },
    )
    .await;
    assert_eq!(sub_reply["last_seq"], 2);
    assert!(pushed.iter().any(|m| matches!(
        m,
        HubToApp::Window { thread, events, .. } if *thread == offline_tid && events.len() == 2
    )));

    let (folders, _) = call_app(
        &mut reader,
        &mut wh,
        2,
        AppCall::ListFolders {
            machine: machines[0].id,
            path: dir.path().to_string_lossy().into(),
        },
    )
    .await;
    assert!(
        folders["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "work-repo")
    );

    let (file_val, _) = call_app(
        &mut reader,
        &mut wh,
        3,
        AppCall::ReadFile {
            thread: offline_tid,
            path: "README.md".into(),
        },
    )
    .await;
    assert!(
        file_val["text"]
            .as_str()
            .unwrap()
            .contains("Offline project")
    );

    let (found, _) = call_app(
        &mut reader,
        &mut wh,
        4,
        AppCall::Find {
            thread: offline_tid,
            query: "searchterm".into(),
        },
    )
    .await;
    assert_eq!(found["hits"].as_array().unwrap().len(), 1);

    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    let (sock, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept())
        .await
        .expect("runner did not reconnect to hub")
        .unwrap();
    let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
    let RunnerMsg::Hello {
        threads: hello_t, ..
    } = next_ws(&mut ws).await
    else {
        panic!("expected Hello");
    };
    assert!(hello_t.iter().any(|t| t.thread == offline_tid));

    let hub_machine_id = new_id();
    let welcome = HubMsg::Welcome {
        machine: hub_machine_id,
        acks: vec![],
        runner: None,
        git_token: None,
        managed: false,
        api: None,
        github: None,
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
            RunnerMsg::SyncLocalThread {
                thread,
                title,
                settled_at,
                ..
            } if thread == offline_tid => {
                assert_eq!(title, "Offline work");
                assert_eq!(settled_at, Some(now));
                saw_sync_thread = true;
                let ack = HubMsg::Ack {
                    thread,
                    seq: 0,
                    hub_seq: None,
                };
                ws.send(Message::Text(serde_json::to_string(&ack).unwrap().into()))
                    .await
                    .unwrap();
            }
            RunnerMsg::Event { thread, seq, .. } if thread == offline_tid => {
                synced_seqs.push(seq);
                let ack = HubMsg::Ack {
                    thread,
                    seq,
                    hub_seq: None,
                };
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
        let (st, _) = call_app(&mut reader, &mut wh, 5, AppCall::GetSettings).await;
        if st["hub_connected"] == true
            && st["unsynced_events"] == 0
            && st["machine_id"] == hub_machine_id.to_string()
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "local daemon did not reflect hub reconnect: {st}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert!(store.unsynced_threads().unwrap().is_empty());
    assert!(store.unsynced_events().unwrap().is_empty());
    runner.abort();
}

#[tokio::test]
async fn a_local_thread_made_before_its_attachments_waits_for_its_first_message_and_is_named_by_it()
{
    let mut env = crate::EnvGuard::lock().await;
    let dir = tempfile::tempdir().unwrap();
    env.set("HOME", dir.path());
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let sock_path = dir.path().join("local.sock");
    let db_path = dir.path().join("local.db");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{addr}"),
        token: "test-tok".into(),
        sync: false,
        update: false,
        local_socket: Some(sock_path.clone()),
        local_db: Some(db_path.clone()),
    }));
    socket_made(&sock_path).await;
    let stream = UnixStream::connect(&sock_path).await.unwrap();
    let (rh, mut wh) = stream.into_split();
    let mut reader = BufReader::new(rh);
    let HubToApp::Snapshot { projects, .. } = next_app(&mut reader).await else {
        panic!("expected immediate Snapshot on connect");
    };

    let (made, _) = call_app(
        &mut reader,
        &mut wh,
        1,
        AppCall::CreateThread {
            project: projects[0].id,
            agent: AgentKind::Claude,
            machine: None,
            cwd: Some(dir.path().to_string_lossy().into()),
            settings: AgentSettings::default(),
            input: vec![],
            fresh: None,
            max_hours: None,
            client_id: None,
        },
    )
    .await;
    let made: Thread = serde_json::from_value(made).unwrap();
    assert_eq!(made.status, ThreadStatus::Idle);

    let first = "Describe the photo I attached";
    let (_, mut pushed) = call_app(
        &mut reader,
        &mut wh,
        2,
        AppCall::Send {
            thread: made.id,
            input: vec![InputPart::Text { text: first.into() }],
            settings: None,
            queue: false,
            client_id: None,
        },
    )
    .await;
    let named = |m: &HubToApp| matches!(m, HubToApp::Thread { thread } if thread.id == made.id && thread.title == first);
    while !pushed.iter().any(named) {
        pushed.push(next_app(&mut reader).await);
    }
    let stored = LocalStore::open(&db_path)
        .unwrap()
        .get_thread(made.id)
        .unwrap()
        .unwrap();
    assert_eq!(stored.title, first);
    runner.abort();
}

#[tokio::test]
async fn an_older_desktops_inline_image_is_kept_as_an_upload() {
    use base64::Engine;
    let mut env = crate::EnvGuard::lock().await;
    let dir = tempfile::tempdir().unwrap();
    env.set("HOME", dir.path());
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let sock_path = dir.path().join("local.sock");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{addr}"),
        token: "test-tok".into(),
        sync: false,
        update: false,
        local_socket: Some(sock_path.clone()),
        local_db: Some(dir.path().join("local.db")),
    }));
    socket_made(&sock_path).await;
    let stream = UnixStream::connect(&sock_path).await.unwrap();
    let (rh, mut wh) = stream.into_split();
    let mut reader = BufReader::new(rh);
    let HubToApp::Snapshot { projects, .. } = next_app(&mut reader).await else {
        panic!("expected immediate Snapshot on connect");
    };
    let picture = b"\x89PNG\r\n\x1a\nan old picture".to_vec();
    let inline = serde_json::json!({
        "type": "image",
        "media_type": "image/png",
        "data": base64::engine::general_purpose::STANDARD.encode(&picture),
    });
    let mut create = serde_json::to_value(AppRequest {
        id: 1,
        body: AppCall::CreateThread {
            project: projects[0].id,
            agent: AgentKind::Claude,
            machine: None,
            cwd: Some(dir.path().to_string_lossy().into()),
            settings: AgentSettings::default(),
            input: vec![InputPart::Text {
                text: "what's this".into(),
            }],
            fresh: None,
            max_hours: None,
            client_id: None,
        },
    })
    .unwrap();
    create["input"].as_array_mut().unwrap().push(inline.clone());
    wh.write_all(format!("{create}\n").as_bytes())
        .await
        .unwrap();
    let made = loop {
        if let HubToApp::Reply { id: 1, ok, err } = next_app(&mut reader).await {
            assert_eq!(err, None);
            break serde_json::from_value::<Thread>(ok.unwrap()).unwrap();
        }
    };
    let uploads = corra_runner::paths::corra_dir().join("uploads");
    let first: Vec<Vec<u8>> = std::fs::read_dir(&uploads)
        .unwrap()
        .flat_map(|d| std::fs::read_dir(d.unwrap().path()).unwrap())
        .map(|f| std::fs::read(f.unwrap().path()).unwrap())
        .collect();
    assert_eq!(first, std::slice::from_ref(&picture));

    let mut line = serde_json::to_value(AppRequest {
        id: 2,
        body: AppCall::Send {
            thread: made.id,
            input: vec![InputPart::Text {
                text: "look".into(),
            }],
            settings: None,
            queue: false,
            client_id: None,
        },
    })
    .unwrap();
    line["input"].as_array_mut().unwrap().push(inline);
    wh.write_all(format!("{line}\n").as_bytes()).await.unwrap();
    loop {
        if let HubToApp::Reply { id: 2, err, .. } = next_app(&mut reader).await {
            assert_eq!(err, None);
            break;
        }
    }
    let kept: Vec<Vec<u8>> = std::fs::read_dir(uploads.join(made.id.to_string()))
        .unwrap()
        .map(|f| std::fs::read(f.unwrap().path()).unwrap())
        .collect();
    assert_eq!(kept, [picture]);
    runner.abort();
}
