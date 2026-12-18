use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use corra_core::threads::ThreadChange;
use corra_proto::app::{AppCall, AppRequest, HubToApp};
use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use corra_runner::copy::Copy;
use corra_runner::local::store::{LocalStore, LocalThread};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::Message;

const FAKE_CLAUDE: &str = r#"#!/usr/bin/env python3
import sys, json, uuid
if "--version" in sys.argv:
    print("2.1.330 (Claude Code)")
    sys.exit(0)
for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    if msg.get("type") != "user":
        continue
    turn = msg.get("uuid", str(uuid.uuid4()))
    sid = msg.get("session_id", "fake-session")
    print(json.dumps({"type":"assistant","uuid":str(uuid.uuid4()),"session_id":sid,"message":{"id":"msg_"+turn.replace("-",""),"role":"assistant","model":"claude-opus-5-5","content":[{"type":"text","text":"offline reply"}]}}), flush=True)
    print(json.dumps({"type":"result","subtype":"success","is_error":False,"result":"done","session_id":sid,"user_message_uuids":[turn],"num_turns":1,"total_cost_usd":0}), flush=True)
"#;

fn write_fake_claude(env: &mut crate::EnvGuard, home: &std::path::Path) -> std::path::PathBuf {
    let bin = home.join("fake-claude");
    std::fs::write(&bin, FAKE_CLAUDE).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    env.set("CORRA_CLAUDE_BIN", &bin);
    bin
}

async fn spawn_unpaired(
    db_path: &std::path::Path,
    sock_path: &std::path::Path,
) -> tokio::task::JoinHandle<anyhow::Result<()>> {
    let handle = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: String::new(),
        token: String::new(),
        sync: false,
        update: false,
        local_socket: Some(sock_path.to_path_buf()),
        local_db: Some(db_path.to_path_buf()),
    }));
    socket_made(sock_path).await;
    handle
}

fn grab_events(msg: &HubToApp, thread: ThreadId, out: &mut Vec<StoredEvent>) {
    if let HubToApp::Events { thread: t, events } = msg
        && *t == thread
    {
        out.extend(events.iter().cloned());
    } else if let HubToApp::Window {
        thread: t, events, ..
    } = msg
        && *t == thread
    {
        out.extend(events.iter().cloned());
    }
}

async fn abort_runner(handle: tokio::task::JoinHandle<anyhow::Result<()>>) {
    handle.abort();
    assert!(handle.await.unwrap_err().is_cancelled());
}

async fn events_until_complete(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    thread: ThreadId,
    pushed: Vec<HubToApp>,
) -> Vec<StoredEvent> {
    let mut events = vec![];
    for msg in &pushed {
        grab_events(msg, thread, &mut events);
    }
    while !events
        .iter()
        .any(|e| matches!(e.event, Event::TurnCompleted { .. }))
    {
        let msg = next_app(reader).await;
        grab_events(&msg, thread, &mut events);
    }
    events
}

fn local_thread(id: ThreadId, title: &str, at: i64) -> LocalThread {
    LocalThread {
        id,
        title: title.into(),
        agent: AgentKind::Claude,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        session_id: None,
        status: ThreadStatus::Idle,
        created_at: at,
        updated_at: at,
        last_seq: 0,
        synced_thread: false,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
    }
}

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

async fn connect_client(
    sock_path: &std::path::Path,
) -> (
    BufReader<tokio::net::unix::OwnedReadHalf>,
    tokio::net::unix::OwnedWriteHalf,
    HubToApp,
) {
    let stream = UnixStream::connect(sock_path).await.unwrap();
    let (rh, wh) = stream.into_split();
    let mut reader = BufReader::new(rh);
    let snapshot = next_app(&mut reader).await;
    (reader, wh, snapshot)
}

async fn create_and_send_unlinked(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    wh: &mut tokio::net::unix::OwnedWriteHalf,
    project: ProjectId,
    dir: &std::path::Path,
) -> (Thread, Vec<StoredEvent>) {
    let (made, _) = call_app(
        reader,
        wh,
        1,
        AppCall::CreateThread {
            project,
            agent: AgentKind::Claude,
            machine: None,
            cwd: Some(dir.to_string_lossy().into()),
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
    let (sent, pushed) = call_app(
        reader,
        wh,
        2,
        AppCall::Send {
            thread: made.id,
            input: vec![InputPart::Text {
                text: "hello from an unlinked client".into(),
            }],
            settings: None,
            queue: false,
            client_id: None,
        },
    )
    .await;
    assert_eq!(sent["queued"], false);
    let events = events_until_complete(reader, made.id, pushed).await;
    let seqs: Vec<i64> = events.iter().map(|e| e.seq).collect();
    assert!(
        seqs.windows(2).all(|w| w[0] < w[1]),
        "events must come in order: {seqs:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(&e.event, Event::TurnCompleted { .. })),
        "the turn finished"
    );
    (made, events)
}

async fn rename_and_settle(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    wh: &mut tokio::net::unix::OwnedWriteHalf,
    thread: ThreadId,
) {
    let (renamed, pushed) = call_app(
        reader,
        wh,
        3,
        AppCall::UpdateThread {
            thread,
            title: Some("renamed local".into()),
            pinned: None,
            settled: None,
            hidden: None,
            settings: None,
        },
    )
    .await;
    assert!(renamed.is_null());
    assert!(
        pushed.iter().any(
            |m| matches!(m, HubToApp::Thread { thread: t } if t.id == thread && t.title == "renamed local")
        ),
        "the rename was pushed: {pushed:?}"
    );
    let (settled, pushed) = call_app(
        reader,
        wh,
        4,
        AppCall::UpdateThread {
            thread,
            title: None,
            pinned: None,
            settled: Some(true),
            hidden: None,
            settings: None,
        },
    )
    .await;
    assert!(settled.is_null());
    assert!(
        pushed.iter().any(
            |m| matches!(m, HubToApp::Thread { thread: t } if t.id == thread && t.settled_at.is_some())
        ),
        "the settle was pushed: {pushed:?}"
    );
}

async fn check_replayed_events(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    wh: &mut tokio::net::unix::OwnedWriteHalf,
    thread: ThreadId,
    events: &[StoredEvent],
) {
    let seqs: Vec<i64> = events.iter().map(|e| e.seq).collect();
    let (sub, pushed) = call_app(
        reader,
        wh,
        1,
        AppCall::Subscribe {
            thread,
            after_seq: 0,
            tail: None,
            after_ts: None,
        },
    )
    .await;
    assert_eq!(sub["last_seq"], *seqs.last().unwrap());
    let mut replayed = vec![];
    for msg in &pushed {
        grab_events(msg, thread, &mut replayed);
    }
    assert_eq!(
        replayed.iter().map(|e| e.seq).collect::<Vec<_>>(),
        seqs,
        "the events survived the restart"
    );
    assert_eq!(
        replayed
            .iter()
            .map(|e| serde_json::to_string(&e.event).unwrap())
            .collect::<Vec<_>>(),
        events
            .iter()
            .map(|e| serde_json::to_string(&e.event).unwrap())
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn a_never_paired_client_keeps_its_thread_and_events_across_a_restart() {
    let mut env = crate::EnvGuard::lock().await;
    let dir = tempfile::tempdir().unwrap();
    env.set("HOME", dir.path());
    env.set("XDG_DATA_HOME", dir.path().join(".local/share"));
    write_fake_claude(&mut env, dir.path());
    let sock_path = dir.path().join("local.sock");
    let db_path = dir.path().join("local.db");
    let runner = spawn_unpaired(&db_path, &sock_path).await;
    let (mut reader, mut wh, snapshot) = connect_client(&sock_path).await;
    let HubToApp::Snapshot {
        projects,
        machines,
        local,
        ..
    } = snapshot
    else {
        panic!("expected immediate Snapshot on connect");
    };
    let local = local.expect("the runner says how it's syncing");
    assert!(!local.hub_connected);
    assert!(projects.iter().any(|p| Some(p.id) == local.project_id));
    assert!(machines.iter().any(|m| Some(m.id) == local.machine_id));
    let (made, events) =
        create_and_send_unlinked(&mut reader, &mut wh, projects[0].id, dir.path()).await;
    rename_and_settle(&mut reader, &mut wh, made.id).await;

    abort_runner(runner).await;
    std::fs::remove_file(&sock_path).ok();
    let runner = spawn_unpaired(&db_path, &sock_path).await;
    let (mut reader, mut wh, snapshot) = connect_client(&sock_path).await;
    let HubToApp::Snapshot { threads, .. } = snapshot else {
        panic!("expected immediate Snapshot on connect");
    };
    let kept = threads
        .iter()
        .find(|t| t.id == made.id)
        .expect("the thread survived the restart");
    assert_eq!(kept.title, "renamed local");
    assert!(kept.settled_at.is_some());
    check_replayed_events(&mut reader, &mut wh, made.id, &events).await;

    let (hidden, _) = call_app(
        &mut reader,
        &mut wh,
        2,
        AppCall::UpdateThread {
            thread: made.id,
            title: None,
            pinned: None,
            settled: None,
            hidden: Some(true),
            settings: None,
        },
    )
    .await;
    assert!(hidden.is_null());
    let (deleted, _) = call_app(
        &mut reader,
        &mut wh,
        3,
        AppCall::DeleteThread { thread: made.id },
    )
    .await;
    assert!(deleted.is_null());

    abort_runner(runner).await;
    std::fs::remove_file(&sock_path).ok();
    let runner = spawn_unpaired(&db_path, &sock_path).await;
    let (_reader, _wh, snapshot) = connect_client(&sock_path).await;
    let HubToApp::Snapshot { threads, .. } = snapshot else {
        panic!("expected immediate Snapshot on connect");
    };
    assert!(threads.iter().all(|t| t.id != made.id));
    assert!(
        LocalStore::open(&db_path)
            .unwrap()
            .get_thread(made.id)
            .unwrap()
            .is_none()
    );
    runner.abort();
}

fn prepare_existing_copy(db_path: &std::path::Path) -> (ThreadId, ThreadId, ThreadId, ThreadId) {
    let store = LocalStore::open(db_path).unwrap();
    let now = now_ms();
    let kept = new_id();
    let doomed = new_id();
    let only_local = new_id();
    store
        .upsert_thread(&local_thread(kept, "kept", now))
        .unwrap();
    store
        .append_event(
            kept,
            1,
            now + 1,
            &Event::Notice {
                level: NoticeLevel::Info,
                text: "kept event".into(),
            },
        )
        .unwrap();
    store
        .upsert_thread(&local_thread(doomed, "already deleted", now))
        .unwrap();
    store
        .append_event(
            doomed,
            1,
            now + 1,
            &Event::Notice {
                level: NoticeLevel::Info,
                text: "deleted event".into(),
            },
        )
        .unwrap();

    let copy_path = corra_runner::copy::db_path(db_path);
    let copy = Copy::open_with_local(&copy_path, &store).unwrap();
    assert!(copy.thread(kept).unwrap().is_some());
    assert!(copy.thread(doomed).unwrap().is_some());
    copy.change(
        doomed,
        &ThreadChange {
            hidden: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    copy.delete(doomed).unwrap();
    assert!(copy.thread(doomed).unwrap().is_none());
    drop(copy);

    store
        .upsert_thread(&local_thread(only_local, "only local", now + 5))
        .unwrap();
    store
        .append_event(
            only_local,
            1,
            now + 6,
            &Event::Notice {
                level: NoticeLevel::Info,
                text: "new local event".into(),
            },
        )
        .unwrap();
    let hub_deleted = new_id();
    store
        .upsert_thread(&LocalThread {
            synced_thread: true,
            ..local_thread(hub_deleted, "deleted on the hub earlier", now + 7)
        })
        .unwrap();
    (kept, doomed, only_local, hub_deleted)
}

#[tokio::test]
async fn opening_an_existing_copy_seeds_new_local_threads_and_drops_deleted_ones() {
    let mut env = crate::EnvGuard::lock().await;
    let dir = tempfile::tempdir().unwrap();
    env.set("HOME", dir.path());
    env.set("XDG_DATA_HOME", dir.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let sock_path = dir.path().join("local.sock");
    let db_path = dir.path().join("local.db");
    let (kept, doomed, only_local, hub_deleted) = prepare_existing_copy(&db_path);

    let runner = spawn_unpaired(&db_path, &sock_path).await;
    let (mut reader, mut wh, snapshot) = connect_client(&sock_path).await;
    let HubToApp::Snapshot { threads, .. } = snapshot else {
        panic!("expected immediate Snapshot on connect");
    };
    assert!(threads.iter().any(|t| t.id == kept));
    assert!(
        threads
            .iter()
            .any(|t| t.id == only_local && t.title == "only local"),
        "a thread that was only in local.db shows after restart: {threads:?}"
    );
    assert!(
        threads.iter().all(|t| t.id != doomed),
        "a thread the copy deleted must not come back: {threads:?}"
    );
    assert!(
        threads.iter().all(|t| t.id != hub_deleted),
        "a thread the hub already had is the hub's to send, so one it deleted stays gone: {threads:?}"
    );
    let (sub, pushed) = call_app(
        &mut reader,
        &mut wh,
        1,
        AppCall::Subscribe {
            thread: only_local,
            after_seq: 0,
            tail: None,
            after_ts: None,
        },
    )
    .await;
    assert_eq!(sub["last_seq"], 1);
    let mut seen = vec![];
    for msg in &pushed {
        grab_events(msg, only_local, &mut seen);
    }
    assert!(
        seen.iter()
            .any(|e| matches!(&e.event, Event::Notice { text, .. } if text == "new local event")),
        "the seeded thread's events came with it: {seen:?}"
    );

    let local = LocalStore::open(&db_path).unwrap();
    assert!(local.get_thread(doomed).unwrap().is_none());
    assert!(local.events_after(doomed, 0).unwrap().is_empty());
    assert!(local.get_thread(only_local).unwrap().is_some());
    assert!(local.get_thread(kept).unwrap().is_some());
    runner.abort();
}
