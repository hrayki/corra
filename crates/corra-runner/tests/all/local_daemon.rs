use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use corra_proto::app::{AppCall, AppRequest, HubToApp};
use corra_proto::runner::{CopiedEvent, CopyItem, HubMsg, RunnerMsg};
use corra_proto::*;
use corra_runner::copy::Copy;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::Message;

use super::linked::{
    meta_value, own_state, queue_acked, queue_event, queue_events, queue_unacked_count,
    record_folder, set_own_state, wait_until,
};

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
    data_dir: &std::path::Path,
    sock_path: &std::path::Path,
) -> tokio::task::JoinHandle<anyhow::Result<()>> {
    let handle = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: String::new(),
        token: String::new(),
        sync: false,
        update: false,
        local_socket: Some(sock_path.to_path_buf()),
        data_dir: Some(data_dir.to_path_buf()),
        first_retry: crate::RETRY,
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
    env.set("XDG_DATA_HOME", dir.path().join(".local/share"));
    let sock_path = dir.path().join("local.sock");
    let data_dir = dir.path().join("data");
    let work_dir = dir.path().join("work-repo");
    std::fs::create_dir_all(&work_dir).unwrap();
    std::fs::write(work_dir.join("README.md"), "# Offline project\n").unwrap();

    let offline_tid = new_id();
    let now = now_ms();
    {
        let copy = Copy::open(&data_dir.join("copy.db")).unwrap();
        let machine: MachineId = meta_value(&data_dir, "machine_id")
            .unwrap()
            .parse()
            .unwrap();
        let thread = Thread {
            id: offline_tid,
            project: new_id(),
            title: "Offline work".into(),
            agent: AgentKind::Claude,
            machine: Some(machine),
            session_id: None,
            cwd: work_dir.to_string_lossy().into(),
            settings: AgentSettings::default(),
            status: ThreadStatus::Running,
            last_seq: 0,
            last_reply_seq: 0,
            seen_seq: 0,
            created_at: now,
            updated_at: now,
            pinned_at: None,
            settled_at: Some(now),
            hidden_at: None,
            started_by: None,
            nested: false,
            worktree: None,
        };
        copy.seed_thread(&thread).unwrap();
        set_own_state(
            &data_dir,
            offline_tid,
            ThreadStatus::Running,
            Some("local-sess"),
        );
        queue_event(
            &data_dir,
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
        );
        queue_event(
            &data_dir,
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
                session_lost: false,
            },
        );
        record_folder(&data_dir, &work_dir.to_string_lossy());
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);

    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{addr}"),
        token: "test-tok".into(),
        sync: false,
        update: false,
        local_socket: Some(sock_path.clone()),
        data_dir: Some(data_dir.clone()),
        first_retry: crate::RETRY,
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
        api: Some(RUNNER_API),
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
                session_id,
                settled_at,
                ..
            } if thread == offline_tid => {
                assert_eq!(title, "Offline work");
                assert_eq!(session_id.as_deref(), Some("local-sess"));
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

    let HubToApp::Snapshot {
        local: Some(local), ..
    } = next_app(&mut reader).await
    else {
        panic!("expected the reconnect Snapshot to be pushed");
    };
    assert!(local.hub_connected);
    assert_eq!(local.machine_id, Some(hub_machine_id));

    wait_until("the offline events are acked", || {
        (queue_unacked_count(&data_dir) == 0).then_some(())
    })
    .await;
    let (st, _) = call_app(&mut reader, &mut wh, 5, AppCall::GetSettings).await;
    assert_eq!(st["hub_connected"], true);
    assert_eq!(st["unsynced_events"], 0);
    assert_eq!(st["machine_id"], hub_machine_id.to_string());

    assert_eq!(queue_unacked_count(&data_dir), 0);
    assert!(
        queue_acked(&data_dir, offline_tid)
            .iter()
            .all(|(_, acked)| *acked)
    );
    runner.abort();
}

#[tokio::test]
async fn a_local_thread_made_before_its_attachments_waits_for_its_first_message_and_is_named_by_it()
{
    let mut env = crate::EnvGuard::lock().await;
    let dir = tempfile::tempdir().unwrap();
    env.set("HOME", dir.path());
    env.set("XDG_DATA_HOME", dir.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let sock_path = dir.path().join("local.sock");
    let data_dir = dir.path().join("data");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{addr}"),
        token: "test-tok".into(),
        sync: false,
        update: false,
        local_socket: Some(sock_path.clone()),
        data_dir: Some(data_dir.clone()),
        first_retry: crate::RETRY,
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
    let stored = Copy::open(&data_dir.join("copy.db"))
        .unwrap()
        .thread(made.id)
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
    env.set("XDG_DATA_HOME", dir.path().join(".local/share"));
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
        data_dir: Some(dir.path().join("data")),
        first_retry: crate::RETRY,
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
    let data_dir = dir.path().join("data");
    let runner = spawn_unpaired(&data_dir, &sock_path).await;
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
    let runner = spawn_unpaired(&data_dir, &sock_path).await;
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
    let runner = spawn_unpaired(&data_dir, &sock_path).await;
    let (_reader, _wh, snapshot) = connect_client(&sock_path).await;
    let HubToApp::Snapshot { threads, .. } = snapshot else {
        panic!("expected immediate Snapshot on connect");
    };
    assert!(threads.iter().all(|t| t.id != made.id));
    let copy = Copy::open(&data_dir.join("copy.db")).unwrap();
    assert!(copy.thread(made.id).unwrap().is_none());
    assert!(queue_events(&data_dir, made.id, 0).is_empty());
    runner.abort();
}

#[tokio::test]
async fn opening_an_existing_copy_seeds_new_local_threads_and_drops_deleted_ones() {
    let mut env = crate::EnvGuard::lock().await;
    let dir = tempfile::tempdir().unwrap();
    env.set("HOME", dir.path());
    env.set("XDG_DATA_HOME", dir.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let sock_path = dir.path().join("local.sock");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/old/existing");
    std::fs::copy(fixture.join("local.db"), data_dir.join("local.db")).unwrap();
    std::fs::copy(fixture.join("copy.db"), data_dir.join("copy.db")).unwrap();
    let kept: ThreadId = "01900000-0000-7000-8000-000000000031".parse().unwrap();
    let doomed: ThreadId = "01900000-0000-7000-8000-000000000032".parse().unwrap();
    let only_local: ThreadId = "01900000-0000-7000-8000-000000000033".parse().unwrap();
    let hub_deleted: ThreadId = "01900000-0000-7000-8000-000000000034".parse().unwrap();

    let runner = spawn_unpaired(&data_dir, &sock_path).await;
    let (mut reader, mut wh, snapshot) = connect_client(&sock_path).await;
    let HubToApp::Snapshot { threads, local, .. } = snapshot else {
        panic!("expected immediate Snapshot on connect");
    };
    let local = local.expect("the runner reports local state");
    assert_eq!(
        local.machine_id,
        Some("01900000-0000-7000-8000-0000000000a3".parse().unwrap())
    );
    assert!(
        local
            .recent_folders
            .iter()
            .any(|f| f == "/home/tester/existing"),
        "{:?}",
        local.recent_folders
    );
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

    assert!(!data_dir.join("local.db").exists());
    assert!(data_dir.join("local.db.old").exists());
    let copy = Copy::open(&data_dir.join("copy.db")).unwrap();
    assert!(copy.thread(doomed).unwrap().is_none());
    assert!(copy.events_after(doomed, 0).unwrap().is_empty());
    assert!(queue_events(&data_dir, doomed, 0).is_empty());
    assert!(
        own_state(&data_dir, doomed).is_none(),
        "a gone thread must not keep own-state rows"
    );
    assert!(copy.thread(only_local).unwrap().is_some());
    assert!(copy.thread(kept).unwrap().is_some());
    runner.abort();
}

fn old_id(n: u128) -> ThreadId {
    uuid::Uuid::from_u128(0x0199_0000_0000_7000_8000_0000_0000_0000 + n)
}

fn fixture_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/old")
        .join(name)
}

#[tokio::test]
async fn a_never_paired_laptop_upgrade_keeps_its_threads_and_events_across_a_restart() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let data = tempfile::tempdir().unwrap();
    std::fs::copy(
        fixture_path("never_paired_local.db"),
        data.path().join("local.db"),
    )
    .unwrap();
    let sock = home.path().join("local.sock");
    let thread_id = old_id(0x201);
    let runner = spawn_unpaired(data.path(), &sock).await;
    let (mut reader, mut wh, snapshot) = connect_client(&sock).await;
    let HubToApp::Snapshot { threads, local, .. } = snapshot else {
        panic!("expected a snapshot");
    };
    let local = local.expect("local state");
    assert!(!local.hub_connected);
    assert_eq!(local.machine_id, Some(old_id(0x11)));
    assert_eq!(local.project_id, Some(old_id(0x12)));
    assert_eq!(local.recent_folders, vec!["/work/never".to_string()]);
    let shown = threads
        .iter()
        .find(|t| t.id == thread_id)
        .expect("the migrated thread is visible");
    assert_eq!(shown.title, "Never paired work");
    let (sub, pushed) = call_app(
        &mut reader,
        &mut wh,
        1,
        AppCall::Subscribe {
            thread: thread_id,
            after_seq: 0,
            tail: None,
            after_ts: None,
        },
    )
    .await;
    assert_eq!(sub["last_seq"], 2);
    let mut seen = vec![];
    for msg in &pushed {
        grab_events(msg, thread_id, &mut seen);
    }
    assert_eq!(seen.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2]);
    assert!(matches!(
        &seen[0].event,
        Event::Notice { text, .. } if text == "first local"
    ));
    assert!(matches!(
        &seen[1].event,
        Event::Notice { text, .. } if text == "second local"
    ));
    assert!(!data.path().join("local.db").exists());
    assert!(data.path().join("local.db.old").exists());
    abort_runner(runner).await;
    std::fs::remove_file(&sock).ok();

    let runner = spawn_unpaired(data.path(), &sock).await;
    let (mut reader, mut wh, snapshot) = connect_client(&sock).await;
    let HubToApp::Snapshot { threads, .. } = snapshot else {
        panic!("expected a snapshot");
    };
    assert!(
        threads
            .iter()
            .any(|t| t.id == thread_id && t.title == "Never paired work")
    );
    let (sub, pushed) = call_app(
        &mut reader,
        &mut wh,
        1,
        AppCall::Subscribe {
            thread: thread_id,
            after_seq: 0,
            tail: None,
            after_ts: None,
        },
    )
    .await;
    assert_eq!(sub["last_seq"], 2);
    let mut seen = vec![];
    for msg in &pushed {
        grab_events(msg, thread_id, &mut seen);
    }
    assert_eq!(seen.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2]);
    assert!(matches!(
        &seen[0].event,
        Event::Notice { text, .. } if text == "first local"
    ));
    assert!(matches!(
        &seen[1].event,
        Event::Notice { text, .. } if text == "second local"
    ));
    assert!(!data.path().join("local.db").exists());
    assert!(data.path().join("local.db.old").exists());
    abort_runner(runner).await;
}

type HubWs = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

fn seed_welcome_event(data_dir: &std::path::Path, thread_id: ThreadId, event_ts: i64) {
    std::fs::create_dir_all(data_dir).unwrap();
    let copy = Copy::open(&data_dir.join("copy.db")).unwrap();
    let machine: MachineId = meta_value(data_dir, "machine_id").unwrap().parse().unwrap();
    let thread = Thread {
        id: thread_id,
        project: new_id(),
        title: "Acked by welcome".into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 1,
        updated_at: 2,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    copy.seed_thread(&thread).unwrap();
    set_own_state(data_dir, thread_id, ThreadStatus::Idle, None);
    queue_event(
        data_dir,
        thread_id,
        1,
        event_ts,
        &Event::Notice {
            level: NoticeLevel::Info,
            text: "acked through welcome".into(),
        },
    );
}

async fn welcome_acked_runner(
    sock_path: &std::path::Path,
    data_dir: &std::path::Path,
    thread_id: ThreadId,
) -> (
    tokio::task::JoinHandle<anyhow::Result<()>>,
    HubWs,
    MachineId,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let runner = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{addr}"),
        token: "test-tok".into(),
        sync: false,
        update: false,
        local_socket: Some(sock_path.to_path_buf()),
        data_dir: Some(data_dir.to_path_buf()),
        first_retry: crate::RETRY,
    }));
    socket_made(sock_path).await;
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    let (sock, _) = listener.accept().await.unwrap();
    let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
    let RunnerMsg::Hello { threads, .. } = next_ws(&mut ws).await else {
        panic!("expected Hello");
    };
    assert!(
        threads
            .iter()
            .any(|t| t.thread == thread_id && t.last_seq == 1)
    );
    let hub_machine = new_id();
    let welcome = HubMsg::Welcome {
        machine: hub_machine,
        acks: vec![(thread_id, 1)],
        runner: None,
        git_token: None,
        managed: false,
        api: Some(RUNNER_API),
        github: None,
    };
    ws.send(Message::Text(
        serde_json::to_string(&welcome).unwrap().into(),
    ))
    .await
    .unwrap();
    let mut saw_sync = false;
    loop {
        let msg = next_ws(&mut ws).await;
        if let RunnerMsg::Pull { .. } = msg {
            break;
        }
        if let RunnerMsg::SyncLocalThread { thread, .. } = &msg
            && *thread == thread_id
        {
            saw_sync = true;
        }
        if let RunnerMsg::Event { thread, .. } = &msg
            && *thread == thread_id
        {
            panic!("the event acked by Welcome was sent again");
        }
    }
    assert!(saw_sync);
    (runner, ws, hub_machine)
}

fn assert_welcome_event(seen: &[StoredEvent]) {
    assert_eq!(seen.iter().map(|e| e.seq).collect::<Vec<_>>(), [1]);
    assert!(matches!(
        &seen[0].event,
        Event::Notice { text, .. } if text == "acked through welcome"
    ));
}

async fn subscribe_welcome_event(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    wh: &mut tokio::net::unix::OwnedWriteHalf,
    id: u64,
    thread_id: ThreadId,
) {
    let (sub, pushed) = call_app(
        reader,
        wh,
        id,
        AppCall::Subscribe {
            thread: thread_id,
            after_seq: 0,
            tail: None,
            after_ts: None,
        },
    )
    .await;
    assert_eq!(sub["last_seq"], 1);
    let mut seen = vec![];
    for msg in &pushed {
        grab_events(msg, thread_id, &mut seen);
    }
    assert_welcome_event(&seen);
}

async fn check_welcome_event_visible(
    sock_path: &std::path::Path,
    data_dir: &std::path::Path,
    thread_id: ThreadId,
) -> (
    BufReader<tokio::net::unix::OwnedReadHalf>,
    tokio::net::unix::OwnedWriteHalf,
    Copy,
) {
    let (mut reader, mut wh, _snapshot) = connect_client(sock_path).await;
    let (settings, _) = call_app(&mut reader, &mut wh, 1, AppCall::GetSettings).await;
    assert_eq!(settings["hub_connected"], true);
    assert_eq!(settings["unsynced_events"], 0);
    subscribe_welcome_event(&mut reader, &mut wh, 2, thread_id).await;
    let copy = Copy::open(&data_dir.join("copy.db")).unwrap();
    assert!(copy.events_after(thread_id, 0).unwrap().is_empty());
    (reader, wh, copy)
}

async fn fetch_welcome_event(
    ws: &mut HubWs,
    copy: &Copy,
    data_dir: &std::path::Path,
    thread_id: ThreadId,
    hub_machine: MachineId,
    event_ts: i64,
) {
    let mut hub_thread = copy.thread(thread_id).unwrap().unwrap();
    hub_thread.machine = Some(hub_machine);
    hub_thread.last_seq = 1;
    let pulled = HubMsg::Pulled {
        items: vec![CopyItem::Thread {
            n: 1,
            thread: hub_thread,
            clocks: BTreeMap::new(),
            resume_at: None,
        }],
        last: 1,
        more: false,
    };
    ws.send(Message::Text(
        serde_json::to_string(&pulled).unwrap().into(),
    ))
    .await
    .unwrap();
    loop {
        if let RunnerMsg::Fetch { thread, .. } = next_ws(ws).await
            && thread == thread_id
        {
            break;
        }
    }
    let fetched = HubMsg::Fetched {
        thread: thread_id,
        start: 1,
        events: vec![CopiedEvent {
            seq: 1,
            ts: event_ts,
            event: Event::Notice {
                level: NoticeLevel::Info,
                text: "acked through welcome".into(),
            },
            runner_seq: Some(1),
        }],
        last_seq: 1,
        more: false,
    };
    ws.send(Message::Text(
        serde_json::to_string(&fetched).unwrap().into(),
    ))
    .await
    .unwrap();
    wait_until("welcome event fetched", || {
        let events = copy.events_after(thread_id, 0).ok()?;
        (events.len() == 1 && events[0].seq == 1 && queue_events(data_dir, thread_id, 0).is_empty())
            .then_some(())
    })
    .await;
}

#[tokio::test]
async fn an_event_acked_through_welcome_stays_visible_until_the_copy_has_it() {
    let mut env = crate::EnvGuard::lock().await;
    let dir = tempfile::tempdir().unwrap();
    env.set("HOME", dir.path());
    env.set("XDG_DATA_HOME", dir.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let sock_path = dir.path().join("local.sock");
    let data_dir = dir.path().join("data");
    let thread_id = new_id();
    let event_ts = now_ms();
    seed_welcome_event(&data_dir, thread_id, event_ts);
    let (runner, mut ws, hub_machine) =
        welcome_acked_runner(&sock_path, &data_dir, thread_id).await;
    let (mut reader, mut wh, copy) =
        check_welcome_event_visible(&sock_path, &data_dir, thread_id).await;
    fetch_welcome_event(&mut ws, &copy, &data_dir, thread_id, hub_machine, event_ts).await;
    subscribe_welcome_event(&mut reader, &mut wh, 3, thread_id).await;
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_create_and_a_send_the_app_repeats_after_losing_the_answer_run_once() {
    let mut env = crate::EnvGuard::lock().await;
    let dir = tempfile::tempdir().unwrap();
    env.set("HOME", dir.path());
    env.set("XDG_DATA_HOME", dir.path().join(".local/share"));
    write_fake_claude(&mut env, dir.path());
    let sock_path = dir.path().join("local.sock");
    let data_dir = dir.path().join("data");
    let runner = spawn_unpaired(&data_dir, &sock_path).await;
    let said = |s: &str| vec![InputPart::Text { text: s.into() }];
    let create = AppCall::CreateThread {
        project: new_id(),
        agent: AgentKind::Claude,
        machine: None,
        cwd: Some(dir.path().to_string_lossy().into()),
        settings: AgentSettings::default(),
        input: said("first"),
        fresh: None,
        max_hours: None,
        client_id: Some(new_id().to_string()),
    };
    let (mut reader, mut wh, _) = connect_client(&sock_path).await;
    let (made, pushed) = call_app(&mut reader, &mut wh, 1, create.clone()).await;
    let made: Thread = serde_json::from_value(made).unwrap();
    events_until_complete(&mut reader, made.id, pushed).await;
    let send = AppCall::Send {
        thread: made.id,
        input: said("second"),
        settings: None,
        queue: false,
        client_id: Some(new_id().to_string()),
    };
    let (_, pushed) = call_app(&mut reader, &mut wh, 2, send.clone()).await;
    events_until_complete(&mut reader, made.id, pushed).await;
    let ran = queue_events(&data_dir, made.id, 0).len();

    abort_runner(runner).await;
    std::fs::remove_file(&sock_path).ok();
    let runner = spawn_unpaired(&data_dir, &sock_path).await;
    let (mut reader, mut wh, _) = connect_client(&sock_path).await;
    let (again, _) = call_app(&mut reader, &mut wh, 1, create).await;
    let again: Thread = serde_json::from_value(again).unwrap();
    assert_eq!(again.id, made.id, "the repeat made a second thread");
    call_app(&mut reader, &mut wh, 2, send).await;
    let last = AppCall::Send {
        thread: made.id,
        input: said("third"),
        settings: None,
        queue: false,
        client_id: Some(new_id().to_string()),
    };
    let (_, pushed) = call_app(&mut reader, &mut wh, 3, last).await;
    let events = events_until_complete(&mut reader, made.id, pushed).await;
    let asked: Vec<_> = events
        .iter()
        .filter_map(|e| {
            let Event::TurnStarted { input, .. } = &e.event else {
                return None;
            };
            Some(input.clone())
        })
        .collect();
    assert_eq!(asked, [said("third")], "a repeated message ran again");
    assert!(queue_events(&data_dir, made.id, 0).len() > ran);
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_starting_runner_keeps_images_and_uploads_private() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let corra = corra_runner::paths::corra_dir_in(home.path());
    let older = corra.join("blobs/ab");
    std::fs::create_dir_all(&older).unwrap();
    std::fs::set_permissions(corra.join("blobs"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let runner = spawn_unpaired(
        &home.path().join("data"),
        &home.path().join("s/runner.sock"),
    )
    .await;
    for name in ["blobs", "uploads"] {
        let mode = std::fs::metadata(corra.join(name))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700, "{name}");
    }
    runner.abort();
}
