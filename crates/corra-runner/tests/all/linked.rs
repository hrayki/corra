use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use corra_hub::db::NewMachine;
use corra_hub::hub::{Hub, HubRef, NewProject, hash_token, new_token};
use corra_proto::app::{AppCall, AppRequest, HubToApp};
use corra_proto::*;
use corra_runner::copy::Copy;
use futures_util::SinkExt;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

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

pub(super) struct Gate {
    addr: SocketAddr,
    on: watch::Sender<bool>,
    hold: watch::Sender<bool>,
    task: JoinHandle<()>,
}

async fn pipe(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    mut hold: watch::Receiver<bool>,
) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = match from.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        while *hold.borrow_and_update() {
            if hold.changed().await.is_err() {
                return;
            }
        }
        if to.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

impl Gate {
    async fn start(backend: SocketAddr) -> Gate {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (on, mut rx) = watch::channel(true);
        let (hold, held) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut conns: JoinSet<()> = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => match accepted {
                        Ok((inc, _)) => {
                            if *rx.borrow()
                                && let Ok(out) = TcpStream::connect(backend).await
                            {
                                let (inc_r, inc_w) = inc.into_split();
                                let (out_r, out_w) = out.into_split();
                                let never = watch::channel(false).1;
                                let held = held.clone();
                                conns.spawn(async move {
                                    tokio::join!(pipe(inc_r, out_w, never), pipe(out_r, inc_w, held));
                                });
                            }
                        }
                        Err(_) => return,
                    },
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        if !*rx.borrow() {
                            conns.abort_all();
                            while conns.join_next().await.is_some() {}
                        }
                    }
                    Some(_) = conns.join_next(), if !conns.is_empty() => {}
                }
            }
        });
        Gate {
            addr,
            on,
            hold,
            task,
        }
    }

    pub(super) fn set(&self, on: bool) {
        self.on.send(on).unwrap();
    }

    fn hold_replies(&self) {
        self.hold.send(true).unwrap();
    }

    fn release_replies(&self) {
        self.hold.send(false).unwrap();
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) struct Rig {
    _data: tempfile::TempDir,
    pub(super) hub: HubRef,
    pub(super) addr: SocketAddr,
    _server: JoinHandle<()>,
    pub(super) gate: Gate,
    pub(super) laptop: MachineId,
    pub(super) cloud: MachineId,
    pub(super) runner_token: String,
    pub(super) app_token: String,
    pub(super) project: ProjectId,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self._server.abort();
    }
}

pub(super) async fn rig() -> Rig {
    rig_with_cloud(EXISTING_PROVIDER).await
}

async fn rig_with_cloud(cloud_provider: &str) -> Rig {
    let data = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: data.path().to_path_buf(),
        public_url: format!("http://{addr}"),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let router = built.router;
    let server = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, router).await {
            eprintln!("the test hub stopped: {e}");
        }
    });
    let token = new_token("cm");
    let laptop = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
        })
        .await
        .unwrap();
    let cloud = hub
        .db()
        .insert_machine(NewMachine {
            name: "cloud".into(),
            provider: cloud_provider.into(),
            kind: None,
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Offline,
        })
        .await
        .unwrap();
    let project = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some(EXISTING_PROVIDER.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let app_token = corra_hub::auth::create_device_session(hub.db(), "desktop")
        .await
        .unwrap();
    let gate = Gate::start(addr).await;
    Rig {
        _data: data,
        hub,
        addr,
        _server: server,
        gate,
        laptop: laptop.id,
        cloud: cloud.id,
        runner_token: token,
        app_token,
        project: project.id,
    }
}

pub(super) fn thread_row(project: ProjectId, machine: Option<MachineId>, title: &str) -> Thread {
    Thread {
        id: new_id(),
        project,
        title: title.into(),
        agent: AgentKind::Claude,
        machine,
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 1,
        updated_at: 1,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    }
}

async fn add_thread(rig: &Rig, machine: Option<MachineId>, title: &str) -> Thread {
    let t = thread_row(rig.project, machine, title);
    rig.hub.db().insert_thread(&t).await.unwrap();
    t
}

async fn append_turn(hub: &Hub, thread: ThreadId, turn: &str, ts: i64) {
    hub.append(
        thread,
        None,
        ts,
        Event::TurnStarted {
            turn: turn.into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
    )
    .await
    .unwrap();
    hub.append(
        thread,
        None,
        ts + 1,
        Event::TurnCompleted {
            turn: turn.into(),
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        },
    )
    .await
    .unwrap();
}

fn copy_path(data_dir: &Path) -> PathBuf {
    data_dir.join("copy.db")
}

pub(super) fn open_copy(data_dir: &Path) -> Copy {
    Copy::open(&copy_path(data_dir)).unwrap()
}

pub(super) fn copy_conn(data_dir: &Path) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(copy_path(data_dir)).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    conn
}

pub(super) fn queue_event(data_dir: &Path, thread: ThreadId, seq: i64, ts: i64, event: &Event) {
    copy_conn(data_dir)
        .execute(
            "INSERT OR IGNORE INTO event_queue(thread, seq, ts, event, acked) VALUES (?1, ?2, ?3, ?4, 0)",
            rusqlite::params![
                thread.to_string(),
                seq,
                ts,
                serde_json::to_string(event).unwrap()
            ],
        )
        .unwrap();
}

pub(super) fn queue_events(
    data_dir: &Path,
    thread: ThreadId,
    after: i64,
) -> Vec<(i64, i64, Event)> {
    let conn = copy_conn(data_dir);
    let mut stmt = conn
        .prepare(
            "SELECT seq, ts, event FROM event_queue WHERE thread = ?1 AND seq > ?2 ORDER BY seq ASC",
        )
        .unwrap();
    let rows: Vec<(i64, i64, String)> = stmt
        .query_map(rusqlite::params![thread.to_string(), after], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    rows.into_iter()
        .map(|(seq, ts, raw)| (seq, ts, serde_json::from_str(&raw).unwrap()))
        .collect()
}

pub(super) fn queue_max_seq(data_dir: &Path, thread: ThreadId) -> i64 {
    copy_conn(data_dir)
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM event_queue WHERE thread = ?1",
            [thread.to_string()],
            |r| r.get(0),
        )
        .unwrap()
}

pub(super) fn queue_acked(data_dir: &Path, thread: ThreadId) -> Vec<(i64, bool)> {
    let conn = copy_conn(data_dir);
    let mut stmt = conn
        .prepare("SELECT seq, acked FROM event_queue WHERE thread = ?1 ORDER BY seq ASC")
        .unwrap();
    stmt.query_map([thread.to_string()], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?))
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

pub(super) fn queue_unacked_count(data_dir: &Path) -> i64 {
    copy_conn(data_dir)
        .query_row(
            "SELECT COUNT(*) FROM event_queue WHERE acked = 0",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

pub(super) fn unsynced_images(data_dir: &Path) -> std::collections::HashSet<String> {
    let conn = copy_conn(data_dir);
    let mut stmt = conn
        .prepare("SELECT event FROM event_queue WHERE acked = 0")
        .unwrap();
    let mut named = std::collections::HashSet::new();
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    for raw in rows {
        let Ok(event) = serde_json::from_str::<Event>(&raw) else {
            continue;
        };
        for image in event.images() {
            named.extend(image.blobs().into_iter().map(|(sha, _)| sha));
        }
    }
    named
}

pub(super) fn set_own_state(
    data_dir: &Path,
    thread: ThreadId,
    status: ThreadStatus,
    session: Option<&str>,
) {
    copy_conn(data_dir)
        .execute(
            "INSERT INTO own_state(thread, status, session_id) VALUES (?1, ?2, ?3)
             ON CONFLICT(thread) DO UPDATE SET
                 status = excluded.status,
                 session_id = COALESCE(excluded.session_id, own_state.session_id)",
            rusqlite::params![thread.to_string(), status.as_str(), session],
        )
        .unwrap();
}

pub(super) fn own_state(
    data_dir: &Path,
    thread: ThreadId,
) -> Option<(ThreadStatus, Option<String>)> {
    use rusqlite::OptionalExtension;
    let row: Option<(String, Option<String>)> = copy_conn(data_dir)
        .query_row(
            "SELECT status, session_id FROM own_state WHERE thread = ?1",
            [thread.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .unwrap();
    row.map(|(status, session)| (ThreadStatus::parse(&status), session))
}

pub(super) fn meta_value(data_dir: &Path, key: &str) -> Option<String> {
    use rusqlite::OptionalExtension;
    copy_conn(data_dir)
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()
        .unwrap()
}

pub(super) fn record_folder(data_dir: &Path, path: &str) {
    copy_conn(data_dir)
        .execute(
            "INSERT INTO folders(path, last_used) VALUES (?1, ?2)
             ON CONFLICT(path) DO UPDATE SET last_used = MAX(folders.last_used, excluded.last_used)",
            rusqlite::params![path, now_ms()],
        )
        .unwrap();
}

pub(super) fn insert_copy_event(
    data_dir: &Path,
    thread: ThreadId,
    seq: i64,
    ts: i64,
    event: &Event,
    runner_seq: Option<i64>,
) {
    copy_conn(data_dir)
        .execute(
            "INSERT OR IGNORE INTO events(thread, seq, ts, kind, data, runner_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                thread.to_string(),
                seq,
                ts,
                event_kind_for_test(event),
                corra_core::json(event),
                runner_seq
            ],
        )
        .unwrap();
}

fn event_kind_for_test(event: &Event) -> String {
    serde_json::to_value(event)
        .ok()
        .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_string))
        .unwrap_or_default()
}

pub(super) async fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::time::timeout(Duration::from_secs(10), async move {
        loop {
            if let Some(v) = check() {
                return v;
            }
            tick.tick().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} never happened"))
}

pub(super) async fn wait_socket(path: &Path) {
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if path.exists() {
                return;
            }
            tick.tick().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("socket at {} never appeared", path.display()));
}

pub(super) async fn spawn_runner(
    rig: &Rig,
    data_dir: PathBuf,
    sock: PathBuf,
) -> JoinHandle<anyhow::Result<()>> {
    let handle = tokio::spawn(corra_runner::run(corra_runner::Options {
        hub: format!("http://{}", rig.gate.addr),
        token: rig.runner_token.clone(),
        sync: false,
        update: false,
        local_socket: Some(sock.clone()),
        data_dir: Some(data_dir),
        first_retry: crate::RETRY,
    }));
    wait_socket(&sock).await;
    handle
}

pub(super) async fn abort_runner(handle: JoinHandle<anyhow::Result<()>>) {
    handle.abort();
    assert!(handle.await.unwrap_err().is_cancelled());
}

pub(super) fn write_fake_claude(env: &mut crate::EnvGuard, home: &Path) -> PathBuf {
    let bin = home.join("fake-claude");
    std::fs::write(&bin, FAKE_CLAUDE).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    env.set("CORRA_CLAUDE_BIN", &bin);
    bin
}

pub(super) struct LocalApp {
    reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: tokio::net::unix::OwnedWriteHalf,
    next_id: u64,
}

impl LocalApp {
    pub(super) async fn connect(sock: &Path) -> LocalApp {
        let stream = UnixStream::connect(sock).await.unwrap();
        let (rh, wh) = stream.into_split();
        LocalApp {
            reader: BufReader::new(rh),
            writer: wh,
            next_id: 0,
        }
    }

    pub(super) async fn next(&mut self) -> HubToApp {
        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(10), self.reader.read_line(&mut line))
            .await
            .expect("timed out waiting for local HubToApp")
            .unwrap();
        assert!(n > 0, "local socket closed");
        serde_json::from_str(line.trim()).unwrap()
    }

    async fn send_call(&mut self, body: AppCall) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let mut line = serde_json::to_string(&AppRequest { id, body }).unwrap();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await.unwrap();
        id
    }

    pub(super) async fn call(&mut self, body: AppCall) -> (Result<Value, String>, Vec<HubToApp>) {
        let id = self.send_call(body).await;
        let mut pushed = vec![];
        loop {
            let msg = self.next().await;
            if let HubToApp::Reply { id: rid, ok, err } = msg {
                if rid == id {
                    let result = match err {
                        Some(e) => Err(e),
                        None => Ok(ok.unwrap_or(Value::Null)),
                    };
                    return (result, pushed);
                }
                pushed.push(HubToApp::Reply { id: rid, ok, err });
            } else {
                pushed.push(msg);
            }
        }
    }

    pub(super) async fn until(&mut self, mut pred: impl FnMut(&HubToApp) -> bool) -> Vec<HubToApp> {
        let mut seen = vec![];
        loop {
            let msg = self.next().await;
            let done = pred(&msg);
            seen.push(msg);
            if done {
                return seen;
            }
        }
    }

    pub(super) async fn wait_for(&mut self, mut pred: impl FnMut(&HubToApp) -> bool) -> HubToApp {
        loop {
            let msg = self.next().await;
            if pred(&msg) {
                return msg;
            }
        }
    }
}

pub(super) fn reaches_hub(msg: &HubToApp) -> Option<bool> {
    if let HubToApp::Snapshot {
        local: Some(local), ..
    } = msg
    {
        Some(local.hub_connected)
    } else {
        None
    }
}

fn snapshot_parts(msg: &HubToApp) -> Option<(Vec<Thread>, Option<corra_proto::app::HubSettings>)> {
    if let HubToApp::Snapshot {
        threads, settings, ..
    } = msg
    {
        Some((threads.clone(), settings.clone()))
    } else {
        None
    }
}

fn window_for(msg: &HubToApp, thread: ThreadId) -> Option<(Vec<StoredEvent>, bool)> {
    if let HubToApp::Window {
        thread: t,
        events,
        earlier,
        ..
    } = msg
        && *t == thread
    {
        Some((events.clone(), *earlier))
    } else {
        None
    }
}

fn events_for(msg: &HubToApp, thread: ThreadId) -> Option<Vec<StoredEvent>> {
    if let HubToApp::Events { thread: t, events } = msg
        && *t == thread
    {
        return Some(events.clone());
    }
    if let HubToApp::Window {
        thread: t, events, ..
    } = msg
        && *t == thread
    {
        return Some(events.clone());
    }
    None
}

fn queue_for(msg: &HubToApp, thread: ThreadId) -> Option<Vec<Queued>> {
    if let HubToApp::Queue { thread: t, items } = msg
        && *t == thread
    {
        Some(items.clone())
    } else {
        None
    }
}

fn file_contains(path: &Path, needle: &[u8]) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    bytes.windows(needle.len()).any(|w| w == needle)
}

fn any_file_has(dir: &Path, needle: &[u8]) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            if any_file_has(&path, needle) {
                return true;
            }
        } else if kind.is_file() && file_contains(&path, needle) {
            return true;
        }
    }
    false
}

async fn wait_copy_turn(copy: &Copy, thread: ThreadId) {
    wait_until("copy has the turn", || {
        (copy.events(thread).ok()?.len() == 2).then_some(())
    })
    .await;
}

async fn wait_copy_cloud(copy: &Copy, cloud: ThreadId) {
    wait_until("copy has the cloud thread", || {
        copy.thread(cloud).ok().flatten().map(|_| ())
    })
    .await;
}

#[tokio::test]
async fn an_unlinked_client_gets_the_copy_snapshot_and_needs_the_hub() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    let cloud = add_thread(&rig, Some(rig.cloud), "cloud thread").await;
    wait_copy_cloud(&copy, cloud.id).await;
    wait_until("copy has the hub project", || {
        copy.projects()
            .ok()?
            .iter()
            .any(|p| p.id == rig.project)
            .then_some(())
    })
    .await;
    wait_until("copy has this computer's project", || {
        copy.projects()
            .ok()?
            .iter()
            .any(|p| p.computer == Some(rig.laptop))
            .then_some(())
    })
    .await;

    let mut app = LocalApp::connect(&sock).await;
    let first = app.next().await;
    let HubToApp::Snapshot {
        projects,
        machines,
        threads,
        local,
        ..
    } = first
    else {
        panic!("expected the copy snapshot");
    };
    let local = local.expect("the copy snapshot carries local state");
    assert!(local.hub_connected);
    let own_project = local.project_id.expect("the local project id");
    let own_machine = local.machine_id.expect("the local machine id");
    assert!(projects.iter().any(|p| p.id == rig.project));
    assert!(projects.iter().any(|p| p.computer == Some(own_machine)));
    assert!(
        !projects.iter().any(|p| p.id == own_project),
        "a paired runner shows the hub's project for this computer, not a second one"
    );
    assert!(machines.iter().any(|m| m.id == own_machine));
    assert!(threads.iter().any(|t| t.id == cloud.id));
    let (made, _) = app
        .call(AppCall::CreateThread {
            project: rig.project,
            agent: AgentKind::Claude,
            machine: None,
            cwd: Some(home.path().to_string_lossy().into()),
            settings: AgentSettings::default(),
            input: vec![],
            fresh: None,
            max_hours: None,
            client_id: None,
        })
        .await;
    assert!(made.is_ok(), "{made:?}");
    let made: Thread = serde_json::from_value(made.unwrap()).unwrap();
    assert!(
        copy.thread(made.id).unwrap().is_some(),
        "an unlinked client's new thread is seeded in the copy"
    );
    let (list_env, _) = app.call(AppCall::ListEnv).await;
    let err = list_env.expect_err("a hub-only call must fail");
    assert!(err.contains("needs the hub"), "{err}");
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_linked_client_gets_the_hubs_snapshot_and_passes_calls_through() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let cloud = add_thread(&rig, Some(rig.cloud), "cloud thread").await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;

    let (reply, before) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    assert!(
        !before.iter().any(|m| snapshot_parts(m).is_some()),
        "use_hub is answered before the hub's snapshot, so the app can drop what came first"
    );
    let pushed = app.until(|m| snapshot_parts(m).is_some()).await;
    let (threads, settings) = pushed
        .iter()
        .find_map(snapshot_parts)
        .expect("the hub's snapshot arrived");
    assert!(settings.is_some(), "the hub sends its settings");
    assert!(threads.iter().any(|t| t.id == cloud.id));

    let (env_reply, _) = app.call(AppCall::ListEnv).await;
    assert!(env_reply.is_ok(), "{env_reply:?}");

    let mut req = format!("ws://{}/app?client=web&mobile=0", rig.addr)
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "sec-websocket-protocol",
        format!("corra.v1, {}", rig.app_token).parse().unwrap(),
    );
    let (mut other, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let rename = AppRequest {
        id: 1,
        body: AppCall::UpdateThread {
            thread: cloud.id,
            title: Some("renamed elsewhere".into()),
            pinned: None,
            settled: None,
            hidden: None,
            settings: None,
        },
    };
    other
        .send(Message::Text(
            serde_json::to_string(&rename).unwrap().into(),
        ))
        .await
        .unwrap();
    let renamed = app
        .wait_for(|m| matches!(m, HubToApp::Thread { thread } if thread.id == cloud.id && thread.title == "renamed elsewhere"))
        .await;
    assert!(matches!(renamed, HubToApp::Thread { .. }));
    drop(other.close(None).await);
    abort_runner(runner).await;
}

#[tokio::test]
async fn local_file_calls_stay_local_while_linked_online() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let first = app.next().await;
    let (_, _) = snapshot_parts(&first).unwrap();

    let (made, _) = app
        .call(AppCall::CreateThread {
            project: rig.project,
            agent: AgentKind::Claude,
            machine: None,
            cwd: Some(home.path().to_string_lossy().into()),
            settings: AgentSettings::default(),
            input: vec![],
            fresh: None,
            max_hours: None,
            client_id: None,
        })
        .await;
    let thread: Thread = serde_json::from_value(made.unwrap()).unwrap();
    std::fs::write(home.path().join("README.md"), "local file contents\n").unwrap();

    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let (file, _) = app
        .call(AppCall::ReadFile {
            thread: thread.id,
            path: "README.md".into(),
        })
        .await;
    let file = file.unwrap();
    assert!(
        file["text"]
            .as_str()
            .unwrap_or_default()
            .contains("local file contents")
    );
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_refused_token_answers_use_hub_with_an_error_and_signs_out() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let cloud = add_thread(&rig, Some(rig.cloud), "cloud thread").await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_copy_cloud(&copy, cloud.id).await;

    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: "cs_not-a-real-session".into(),
            catches_up: false,
        })
        .await;
    let err = reply.expect_err("the hub refused this token");
    assert!(err.contains("refused"), "{err}");
    let pushed = app.until(|m| matches!(m, HubToApp::SignedOut)).await;
    assert!(
        pushed.iter().any(|m| matches!(m, HubToApp::SignedOut)),
        "the client was not signed out: {pushed:?}"
    );
    assert!(
        !pushed.iter().any(|m| matches!(m, HubToApp::Notify { .. })),
        "a refused sign-in must not be a notice: {pushed:?}"
    );
    let (threads, settings) = pushed
        .iter()
        .filter_map(snapshot_parts)
        .find(|(threads, settings)| settings.is_none() && threads.iter().any(|t| t.id == cloud.id))
        .expect("the copy snapshot arrived");
    assert!(settings.is_none());
    assert!(threads.iter().any(|t| t.id == cloud.id));
    let (renamed, _) = app
        .call(AppCall::UpdateThread {
            thread: cloud.id,
            title: Some("no".into()),
            pinned: None,
            settled: None,
            hidden: None,
            settings: None,
        })
        .await;
    let err = renamed.expect_err("the cloud thread is read-only offline");
    assert!(err.contains("needs the hub"), "{err}");
    abort_runner(runner).await;
}

#[tokio::test]
async fn linked_snapshots_say_whether_this_client_reaches_the_hub() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    app.wait_for(|m| {
        matches!(
            m,
            HubToApp::Snapshot {
                local: Some(local),
                ..
            } if local.hub_connected && local.machine_id == Some(rig.laptop)
        )
    })
    .await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let pushed = app.until(|m| snapshot_parts(m).is_some()).await;
    let online = pushed
        .iter()
        .find_map(|m| {
            if let HubToApp::Snapshot {
                local: Some(local), ..
            } = m
            {
                Some(local.clone())
            } else {
                None
            }
        })
        .expect("the hub snapshot carries local state");
    assert!(online.hub_connected);
    assert_eq!(online.machine_id, Some(rig.laptop));

    rig.gate.set(false);
    let msg = app
        .wait_for(|m| {
            matches!(
                m,
                HubToApp::Snapshot {
                    local: Some(local),
                    ..
                } if !local.hub_connected
            )
        })
        .await;
    let HubToApp::Snapshot {
        local: Some(offline),
        ..
    } = msg
    else {
        unreachable!()
    };
    assert!(!offline.hub_connected);
    assert_eq!(offline.machine_id, Some(rig.laptop));
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_session_signed_out_later_sends_signed_out() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let (listed, _) = app.call(AppCall::ListEnv).await;
    assert!(listed.is_ok(), "{listed:?}");
    corra_hub::auth::revoke_session(&rig.hub, &hash_token(&rig.app_token))
        .await
        .unwrap();
    let msg = app.wait_for(|m| matches!(m, HubToApp::SignedOut)).await;
    assert!(matches!(msg, HubToApp::SignedOut));
    abort_runner(runner).await;
}

#[tokio::test]
async fn offline_reads_come_from_the_copys_last_three_turns() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let cloud = add_thread(&rig, Some(rig.cloud), "cloud thread").await;
    for i in 1..=5 {
        append_turn(&rig.hub, cloud.id, &format!("t{i}"), i * 10).await;
    }
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_until("copy has the last three cloud turns", || {
        let events = copy.events(cloud.id).ok()?;
        (events.len() == 6 && events.first()?.seq == 5).then_some(())
    })
    .await;
    rig.gate.set(false);
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let pushed = app.until(|m| snapshot_parts(m).is_some()).await;
    let (threads, settings) = pushed
        .iter()
        .filter_map(snapshot_parts)
        .find(|(threads, settings)| settings.is_none() && threads.iter().any(|t| t.id == cloud.id))
        .expect("the copy snapshot arrived");
    assert!(settings.is_none());
    assert!(threads.iter().any(|t| t.id == cloud.id));

    let (sub, pushed) = app
        .call(AppCall::Subscribe {
            thread: cloud.id,
            after_seq: 0,
            tail: Some(3),
            after_ts: None,
        })
        .await;
    assert!(sub.is_ok(), "{sub:?}");
    let window = pushed
        .iter()
        .find_map(|m| window_for(m, cloud.id))
        .expect("a window from the copy");
    assert_eq!(window.0.len(), 6);
    assert_eq!(window.0.first().map(|e| e.seq), Some(5));
    assert_eq!(window.0.last().map(|e| e.seq), Some(10));
    assert!(!window.1, "the copy doesn't claim older turns it lacks");
    assert!(matches!(
        window.0.last().map(|e| &e.event),
        Some(Event::TurnCompleted { turn, .. }) if turn == "t5"
    ));
    abort_runner(runner).await;
}

#[tokio::test]
async fn an_app_that_catches_up_keeps_its_open_chat_through_a_lost_connection() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let cloud = add_thread(&rig, Some(rig.cloud), "cloud thread").await;
    append_turn(&rig.hub, cloud.id, "t1", 10).await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_copy_turn(&copy, cloud.id).await;
    let mut app = LocalApp::connect(&sock).await;
    let token = rig.app_token.clone();
    let (reply, _) = app
        .call(AppCall::UseHub {
            token,
            catches_up: true,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    app.until(|m| snapshot_parts(m).is_some()).await;
    let from = |after_seq, after_ts| AppCall::Subscribe {
        thread: cloud.id,
        after_seq,
        tail: Some(3),
        after_ts,
    };
    let (_, pushed) = app.call(from(0, None)).await;
    let (events, _) = pushed.iter().find_map(|m| window_for(m, cloud.id)).unwrap();
    let last = events.last().unwrap();
    let (seq, ts) = (last.seq, last.ts);

    for online in [false, true] {
        rig.gate.set(online);
        let mut heard = app
            .until(|m| {
                matches!(m, HubToApp::Snapshot { local: Some(l), .. } if l.hub_connected == online)
            })
            .await;
        let (sub, pushed) = app.call(from(seq, Some(ts))).await;
        assert!(sub.is_ok(), "{sub:?}");
        heard.extend(pushed);
        let again = heard.iter().any(|m| {
            matches!(m, HubToApp::Reset { .. } | HubToApp::Window { .. })
                || events_for(m, cloud.id).is_some_and(|e| !e.is_empty())
        });
        assert!(!again, "the chat was sent again when online = {online}");
    }
    append_turn(&rig.hub, cloud.id, "t2", 20).await;
    app.wait_for(|m| events_for(m, cloud.id).is_some_and(|e| e.iter().any(|e| e.seq > seq)))
        .await;
    abort_runner(runner).await;
}

#[tokio::test]
async fn offline_own_events_get_provisional_numbers_and_rejoin_the_hub() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    write_fake_claude(&mut env, home.path());
    let rig = rig().await;
    let own = own_thread_with_notices(&rig).await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_until("copy has the own thread", || {
        let events = copy.events(own.id).ok()?;
        (events.len() == 2 && events.last()?.seq == 2).then_some(())
    })
    .await;
    rig.gate.set(false);
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    app.until(|m| snapshot_parts(m).is_some()).await;
    let loaded = subscribe_copy(&mut app, own.id).await;
    assert_eq!(loaded.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2]);
    let provisional = make_offline_events(&mut app, own.id).await;
    let seqs: Vec<i64> = provisional.iter().map(|e| e.seq).collect();
    let expected: Vec<i64> = (3..3 + seqs.len() as i64).collect();
    assert_eq!(seqs, expected, "provisional numbers must follow the copy");
    assert_eq!(copy.events(own.id).unwrap().len(), 2);
    rig.gate.set(true);
    let hub_events = resubscribe_hub(&mut app, own.id).await;
    assert_eq!(hub_events.iter().map(|e| e.seq).collect::<Vec<_>>(), seqs);
    assert_eq!(
        hub_events
            .iter()
            .map(|e| serde_json::to_string(&e.event).unwrap())
            .collect::<Vec<_>>(),
        provisional
            .iter()
            .map(|e| serde_json::to_string(&e.event).unwrap())
            .collect::<Vec<_>>()
    );
    abort_runner(runner).await;
}

async fn own_thread_with_notices(rig: &Rig) -> Thread {
    let own = add_thread(rig, Some(rig.laptop), "own thread").await;
    for (at, text) in [(1, "first"), (2, "second")] {
        rig.hub
            .append(
                own.id,
                None,
                at,
                Event::Notice {
                    level: NoticeLevel::Info,
                    text: text.into(),
                },
            )
            .await
            .unwrap();
    }
    own
}

pub(super) async fn subscribe_copy(app: &mut LocalApp, thread: ThreadId) -> Vec<StoredEvent> {
    let (sub, pushed) = app
        .call(AppCall::Subscribe {
            thread,
            after_seq: 0,
            tail: None,
            after_ts: None,
        })
        .await;
    assert!(sub.is_ok(), "{sub:?}");
    pushed
        .iter()
        .find_map(|m| events_for(m, thread))
        .expect("the subscribed copy events")
}

async fn make_offline_events(app: &mut LocalApp, thread: ThreadId) -> Vec<StoredEvent> {
    let (sent, _) = app
        .call(AppCall::Send {
            thread,
            input: vec![InputPart::Text {
                text: "offline work".into(),
            }],
            settings: None,
            queue: false,
            client_id: None,
        })
        .await;
    assert!(sent.is_ok(), "{sent:?}");
    let mut provisional = vec![];
    loop {
        let msg = app.next().await;
        if let HubToApp::Events { thread: t, events } = msg
            && t == thread
        {
            for event in events {
                assert!(
                    event.seq > 2,
                    "a provisional event reused a copy sequence: {}",
                    event.seq
                );
                provisional.push(event);
            }
            if provisional
                .last()
                .is_some_and(|e| matches!(e.event, Event::TurnCompleted { .. }))
            {
                break;
            }
        }
    }
    provisional
}

async fn resubscribe_hub(app: &mut LocalApp, thread: ThreadId) -> Vec<StoredEvent> {
    app.wait_for(|m| matches!(m, HubToApp::Reset { thread: t } if *t == thread))
        .await;
    let (sub, pushed) = app
        .call(AppCall::Subscribe {
            thread,
            after_seq: 0,
            tail: None,
            after_ts: None,
        })
        .await;
    assert!(sub.is_ok(), "{sub:?}");
    pushed
        .iter()
        .filter_map(|m| events_for(m, thread))
        .flatten()
        .filter(|e| e.seq > 2)
        .collect()
}

#[tokio::test]
async fn a_queued_cloud_send_survives_a_restart_and_reaches_the_hub() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig_with_cloud(EXISTING_PROVIDER).await;
    let cloud = add_thread(&rig, Some(rig.cloud), "cloud thread").await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_copy_cloud(&copy, cloud.id).await;
    rig.gate.set(false);
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let input = "waiting for the hub";
    let (sent, pushed) = app
        .call(AppCall::Send {
            thread: cloud.id,
            input: vec![InputPart::Text { text: input.into() }],
            settings: None,
            queue: false,
            client_id: Some("queued-client".into()),
        })
        .await;
    let sent = sent.unwrap();
    assert_eq!(sent["queued"], serde_json::json!(true));
    let queue = pushed
        .iter()
        .find_map(|m| queue_for(m, cloud.id))
        .expect("the queued send was listed");
    assert_eq!(queue.len(), 1);
    assert_eq!(
        copy.queued_sends(None).unwrap().len(),
        1,
        "the queued send is in the copy"
    );
    abort_runner(runner).await;
    std::fs::remove_file(&sock).ok();
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    assert_eq!(copy.queued_sends(None).unwrap().len(), 1);
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    rig.gate.set(true);
    wait_until("the queued send reaches the hub", || {
        let rows = copy.queued_sends(None).ok()?;
        (rows.is_empty()).then_some(())
    })
    .await;
    let queued = rig.hub.queued(cloud.id).await;
    assert_eq!(queued.len(), 1);
    assert!(matches!(
        &queued[0].input[..],
        [InputPart::Text { text }] if text == input
    ));
    abort_runner(runner).await;
}

#[tokio::test]
async fn an_offline_thread_is_seeded_in_the_copy_and_reaches_the_hub() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_until("copy has the project", || {
        copy.projects()
            .ok()?
            .iter()
            .any(|p| p.id == rig.project)
            .then_some(())
    })
    .await;
    rig.gate.set(false);
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let (made, _) = app
        .call(AppCall::CreateThread {
            project: rig.project,
            agent: AgentKind::Claude,
            machine: None,
            cwd: Some(home.path().to_string_lossy().into()),
            settings: AgentSettings::default(),
            input: vec![],
            fresh: None,
            max_hours: None,
            client_id: None,
        })
        .await;
    let made: Thread = serde_json::from_value(made.unwrap()).unwrap();
    let seeded = copy.thread(made.id).unwrap().unwrap();
    assert_eq!(seeded.machine, Some(rig.laptop));
    assert!(copy.seeded().unwrap().contains(&made.id));
    let empty = rig
        .hub
        .db()
        .project_of_computer(rig.laptop)
        .await
        .unwrap()
        .map(|p| p.id);
    assert_ne!(empty, Some(rig.project));
    rig.gate.set(true);
    wait_until("the hub replaces the seeded thread", || {
        (!copy.seeded().ok()?.contains(&made.id) && copy.thread(made.id).ok().flatten().is_some())
            .then_some(())
    })
    .await;
    let there = rig.hub.db().thread(made.id).await.unwrap().unwrap();
    assert_eq!(
        there.project, rig.project,
        "the thread left the project it was made in"
    );
    abort_runner(runner).await;
}

#[tokio::test]
async fn offline_updates_and_deletes_of_own_threads_reach_the_hub() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let own = add_thread(&rig, Some(rig.laptop), "own to change").await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_until("copy has the own thread", || {
        copy.thread(own.id).ok().flatten().map(|_| ())
    })
    .await;
    rig.gate.set(false);
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let (renamed, _) = app
        .call(AppCall::UpdateThread {
            thread: own.id,
            title: Some("renamed offline".into()),
            pinned: None,
            settled: None,
            hidden: None,
            settings: None,
        })
        .await;
    assert!(renamed.is_ok(), "{renamed:?}");
    assert_eq!(
        copy.thread(own.id).unwrap().unwrap().title,
        "renamed offline"
    );
    assert!(!copy.outbox().unwrap().is_empty());
    let (hidden, _) = app
        .call(AppCall::UpdateThread {
            thread: own.id,
            title: None,
            pinned: None,
            settled: None,
            hidden: Some(true),
            settings: None,
        })
        .await;
    assert!(hidden.is_ok(), "{hidden:?}");
    let (deleted, _) = app.call(AppCall::DeleteThread { thread: own.id }).await;
    assert!(deleted.is_ok(), "{deleted:?}");
    assert!(copy.thread(own.id).unwrap().is_none());
    rig.gate.set(true);
    wait_until("the offline changes reach the hub", || {
        copy.outbox().ok()?.is_empty().then_some(())
    })
    .await;
    assert!(rig.hub.db().thread(own.id).await.unwrap().is_none());
    abort_runner(runner).await;
}

#[tokio::test]
async fn the_hub_token_is_never_written_to_the_runners_files() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let (env_reply, _) = app.call(AppCall::ListEnv).await;
    assert!(env_reply.is_ok(), "{env_reply:?}");
    drop(app);
    abort_runner(runner).await;
    assert!(
        !any_file_has(home.path(), rig.app_token.as_bytes()),
        "the hub token was written to a file"
    );
}

#[tokio::test]
async fn a_call_the_hub_never_answered_fails_when_the_connection_drops() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let (listed, _) = app.call(AppCall::ListEnv).await;
    assert!(listed.is_ok(), "{listed:?}");

    rig.gate.hold_replies();
    let id = app.send_call(AppCall::ListEnv).await;
    rig.gate.set(false);
    let reply = app
        .wait_for(|m| matches!(m, HubToApp::Reply { id: rid, .. } if *rid == id))
        .await;
    let HubToApp::Reply { err, .. } = reply else {
        unreachable!()
    };
    assert!(err.is_some(), "an unanswered call must fail, not hang");
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_hub_that_never_answers_still_lets_the_app_in_offline_then_online() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;

    rig.gate.hold_replies();
    let (reply, before) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    assert!(!before.iter().any(|m| snapshot_parts(m).is_some()));
    let copy = app.wait_for(|m| snapshot_parts(m).is_some()).await;
    assert!(
        matches!(
            &copy,
            HubToApp::Snapshot { local: Some(local), .. } if !local.hub_connected
        ),
        "the app gets the copy while the hub is silent"
    );

    rig.gate.release_replies();
    app.wait_for(|m| {
        matches!(
            m,
            HubToApp::Snapshot { local: Some(local), .. } if local.hub_connected
        )
    })
    .await;
    let (listed, _) = app.call(AppCall::ListEnv).await;
    assert!(listed.is_ok(), "{listed:?}");
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_message_queued_offline_reaches_the_hub_once_with_two_linked_apps() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig_with_cloud(EXISTING_PROVIDER).await;
    let cloud = add_thread(&rig, Some(rig.cloud), "cloud thread").await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_copy_cloud(&copy, cloud.id).await;
    let mut apps = vec![];
    for _ in 0..2 {
        let mut app = LocalApp::connect(&sock).await;
        let _ = app.next().await;
        let (reply, _) = app
            .call(AppCall::UseHub {
                token: rig.app_token.clone(),
                catches_up: false,
            })
            .await;
        assert!(reply.is_ok(), "{reply:?}");
        apps.push(app);
    }
    rig.gate.set(false);
    for app in &mut apps {
        app.wait_for(|m| reaches_hub(m) == Some(false)).await;
    }
    let (sent, _) = apps[0]
        .call(AppCall::Send {
            thread: cloud.id,
            input: vec![InputPart::Text {
                text: "once".into(),
            }],
            settings: None,
            queue: false,
            client_id: None,
        })
        .await;
    assert_eq!(sent.unwrap()["queued"], serde_json::json!(true));
    rig.gate.set(true);
    wait_until("the queued send reaches the hub", || {
        copy.queued_sends(None).ok()?.is_empty().then_some(())
    })
    .await;
    for app in &mut apps {
        app.wait_for(|m| reaches_hub(m) == Some(true)).await;
    }
    let (listed, _) = apps[1].call(AppCall::ListEnv).await;
    assert!(listed.is_ok(), "{listed:?}");
    assert_eq!(rig.hub.queued(cloud.id).await.len(), 1);
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_message_taken_back_while_the_hub_is_away_never_reaches_it() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig_with_cloud(EXISTING_PROVIDER).await;
    let cloud = add_thread(&rig, Some(rig.cloud), "cloud thread").await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_copy_cloud(&copy, cloud.id).await;
    let mut apps = vec![];
    for _ in 0..2 {
        let mut app = LocalApp::connect(&sock).await;
        let _ = app.next().await;
        let (reply, _) = app
            .call(AppCall::UseHub {
                token: rig.app_token.clone(),
                catches_up: false,
            })
            .await;
        assert!(reply.is_ok(), "{reply:?}");
        apps.push(app);
    }
    let subscribe = || AppCall::Subscribe {
        thread: cloud.id,
        after_seq: 0,
        tail: None,
        after_ts: None,
    };
    rig.gate.set(false);
    for app in &mut apps {
        app.wait_for(|m| reaches_hub(m) == Some(false)).await;
        let (sub, _) = app.call(subscribe()).await;
        assert!(sub.is_ok(), "{sub:?}");
    }
    for text in ["changed my mind", "still wanted"] {
        let (sent, _) = apps[0]
            .call(AppCall::Send {
                thread: cloud.id,
                input: vec![InputPart::Text { text: text.into() }],
                settings: None,
                queue: false,
                client_id: Some(text.into()),
            })
            .await;
        assert_eq!(sent.unwrap()["queued"], serde_json::json!(true));
    }
    apps[1]
        .wait_for(|m| queue_for(m, cloud.id).is_some_and(|q| q.len() == 2))
        .await;
    let unqueue = |item: &str, send| AppCall::Unqueue {
        thread: cloud.id,
        item: item.into(),
        send,
    };
    let (now, _) = apps[0].call(unqueue("still wanted", true)).await;
    assert_eq!(
        now.unwrap_err(),
        "The hub is offline. The message sends when it's back."
    );
    let (taken, pushed) = apps[1].call(unqueue("changed my mind", false)).await;
    assert!(taken.is_ok(), "{taken:?}");
    let left = |q: Vec<Queued>| q.len() == 1 && q[0].id == "still wanted";
    assert!(
        pushed
            .iter()
            .any(|m| queue_for(m, cloud.id).is_some_and(left)),
        "{pushed:?}"
    );
    apps[0]
        .wait_for(|m| queue_for(m, cloud.id).is_some_and(left))
        .await;
    rig.gate.set(true);
    apps[0].wait_for(|m| reaches_hub(m) == Some(true)).await;
    apps[0].send_call(subscribe()).await;
    apps[0]
        .wait_for(|m| queue_for(m, cloud.id).is_some_and(left))
        .await;
    let queued = rig.hub.queued(cloud.id).await;
    assert_eq!(
        queued.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(),
        ["still wanted"]
    );
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_second_sign_in_answers_the_calls_the_first_left_waiting() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");

    rig.gate.hold_replies();
    let waiting = app.send_call(AppCall::ListEnv).await;
    app.send_call(AppCall::UseHub {
        token: rig.app_token.clone(),
        catches_up: false,
    })
    .await;
    let reply = app
        .wait_for(|m| matches!(m, HubToApp::Reply { id, .. } if *id == waiting))
        .await;
    let HubToApp::Reply { err, .. } = reply else {
        unreachable!()
    };
    assert!(
        err.is_some(),
        "the replaced link's call must fail, not hang"
    );
    abort_runner(runner).await;
}

#[tokio::test]
async fn an_own_thread_offline_keeps_its_hub_title_and_project() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    write_fake_claude(&mut env, home.path());
    let rig = rig().await;
    let own = own_thread_with_notices(&rig).await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_copy_turn(&copy, own.id).await;
    rig.gate.set(false);
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let (settings, _) = app.call(AppCall::GetSettings).await;
    assert!(settings.is_ok(), "{settings:?}");
    subscribe_copy(&mut app, own.id).await;
    let (sent, _) = app
        .call(AppCall::Send {
            thread: own.id,
            input: vec![InputPart::Text {
                text: "offline work".into(),
            }],
            settings: None,
            queue: false,
            client_id: None,
        })
        .await;
    assert!(sent.is_ok(), "{sent:?}");
    let pushed = app
        .wait_for(|m| matches!(m, HubToApp::Thread { thread } if thread.id == own.id))
        .await;
    let HubToApp::Thread { thread } = pushed else {
        unreachable!()
    };
    assert_eq!(thread.title, "own thread");
    assert_eq!(thread.project, rig.project);
    abort_runner(runner).await;
}

#[tokio::test]
async fn an_unlinked_client_on_a_paired_runner_sees_the_copy_and_cannot_message_cloud_threads() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let cloud = add_thread(&rig, Some(rig.cloud), "cloud thread").await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_copy_cloud(&copy, cloud.id).await;
    wait_until("copy has the hub project", || {
        copy.projects()
            .ok()?
            .iter()
            .any(|p| p.id == rig.project)
            .then_some(())
    })
    .await;
    wait_until("copy has this computer's project", || {
        copy.projects()
            .ok()?
            .iter()
            .any(|p| p.computer == Some(rig.laptop))
            .then_some(())
    })
    .await;
    wait_until("copy has the laptop machine", || {
        copy.machines()
            .ok()?
            .iter()
            .any(|m| m.id == rig.laptop)
            .then_some(())
    })
    .await;

    let mut app = LocalApp::connect(&sock).await;
    let first = app.next().await;
    let HubToApp::Snapshot {
        projects,
        machines,
        threads,
        local,
        ..
    } = first
    else {
        panic!("expected the copy snapshot");
    };
    let local = local.expect("the copy snapshot carries local state");
    assert!(local.hub_connected);
    let own_project = local.project_id.expect("the local project id");
    let own_machine = local.machine_id.expect("the local machine id");
    assert_eq!(own_machine, rig.laptop);
    assert!(projects.iter().any(|p| p.id == rig.project));
    assert!(projects.iter().any(|p| p.computer == Some(own_machine)));
    assert!(
        !projects.iter().any(|p| p.id == own_project),
        "a paired runner shows the hub's project for this computer, not a second one"
    );
    assert!(machines.iter().any(|m| m.id == own_machine));
    assert!(threads.iter().any(|t| t.id == cloud.id));

    let (sent, _) = app
        .call(AppCall::Send {
            thread: cloud.id,
            input: vec![InputPart::Text {
                text: "from an unlinked client".into(),
            }],
            settings: None,
            queue: false,
            client_id: Some("unlinked-cloud".into()),
        })
        .await;
    let err = sent.expect_err("an unlinked client has no sign-in to deliver it with");
    assert!(err.contains("needs the hub"), "{err}");
    assert!(copy.queued_sends(None).unwrap().is_empty());
    abort_runner(runner).await;
}

fn screen(msgs: &[HubToApp]) -> String {
    use base64::Engine;
    let shown = msgs.iter().filter_map(|m| {
        let HubToApp::TermOutput { data, .. } = m else {
            return None;
        };
        let engine = base64::engine::general_purpose::STANDARD;
        Some(engine.decode(data).unwrap())
    });
    String::from_utf8_lossy(&shown.flatten().collect::<Vec<u8>>()).into_owned()
}

#[tokio::test]
async fn a_laptop_threads_terminal_is_the_same_in_the_app_and_on_the_web_and_prints_once() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    env.set("SHELL", "/bin/bash");
    let rig = rig().await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let mut web = rig.hub.subscribe();
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let made = AppCall::CreateThread {
        project: rig.project,
        agent: AgentKind::Claude,
        machine: None,
        cwd: Some(home.path().to_string_lossy().into()),
        settings: AgentSettings::default(),
        input: vec![],
        fresh: None,
        max_hours: None,
        client_id: None,
    };
    let made: Thread = serde_json::from_value(app.call(made).await.0.unwrap()).unwrap();
    let thread = made.id;
    loop {
        if let corra_hub::hub::Outbound::All(HubToApp::Thread { thread: t }) =
            &*web.recv().await.unwrap()
            && t.id == thread
        {
            break;
        }
    }
    let token = rig.app_token.clone();
    app.call(AppCall::UseHub {
        token,
        catches_up: false,
    })
    .await
    .0
    .unwrap();
    app.wait_for(|m| reaches_hub(m) == Some(true)).await;
    let subscribe = AppCall::Subscribe {
        thread,
        after_seq: 0,
        tail: None,
        after_ts: None,
    };
    app.call(subscribe).await.0.unwrap();

    let (cols, rows) = (80, 24);
    let open = AppCall::TermOpen { thread, cols, rows };
    let term = app.call(open).await.0.unwrap()["term"].clone();
    assert_eq!(rig.hub.open_term(thread, cols, rows).await.unwrap(), term);

    let term = term.as_str().unwrap().to_string();
    let data = "echo once-$((1+1))\n".to_string();
    let (_, mut seen) = app.call(AppCall::TermInput { thread, term, data }).await;
    let mut on_the_web = vec![];
    while !screen(&on_the_web).contains("once-2") {
        if let corra_hub::hub::Outbound::Thread(_, m) = &*web.recv().await.unwrap() {
            on_the_web.push(m.clone());
        }
    }
    while !screen(&seen).contains("once-2") {
        seen.push(app.next().await);
    }
    let (_, after) = app.call(AppCall::Ping).await;
    seen.extend(after);
    assert_eq!(screen(&seen).matches("once-2").count(), 1);
    abort_runner(runner).await;
}

fn has_turn_completed(msg: &HubToApp, thread: ThreadId) -> bool {
    matches!(
        msg,
        HubToApp::Events { thread: t, events }
            if *t == thread
                && events
                    .iter()
                    .any(|e| matches!(e.event, Event::TurnCompleted { .. }))
    )
}

#[tokio::test]
async fn an_agent_event_reaches_a_linked_and_an_unlinked_subscriber() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    write_fake_claude(&mut env, home.path());
    let rig = rig().await;
    let own = add_thread(&rig, Some(rig.laptop), "own thread").await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_until("copy has the own thread", || {
        copy.thread(own.id).ok().flatten().map(|_| ())
    })
    .await;

    let mut linked = LocalApp::connect(&sock).await;
    let _ = linked.next().await;
    let (reply, _) = linked
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    linked.wait_for(|m| reaches_hub(m) == Some(true)).await;
    let (sub, _) = linked
        .call(AppCall::Subscribe {
            thread: own.id,
            after_seq: 0,
            tail: None,
            after_ts: None,
        })
        .await;
    assert!(sub.is_ok(), "{sub:?}");

    let mut unlinked = LocalApp::connect(&sock).await;
    let _ = unlinked.next().await;
    let (sub, _) = unlinked
        .call(AppCall::Subscribe {
            thread: own.id,
            after_seq: 0,
            tail: None,
            after_ts: None,
        })
        .await;
    assert!(sub.is_ok(), "{sub:?}");

    let (sent, _) = unlinked
        .call(AppCall::Send {
            thread: own.id,
            input: vec![InputPart::Text {
                text: "hello both".into(),
            }],
            settings: None,
            queue: false,
            client_id: None,
        })
        .await;
    assert!(sent.is_ok(), "{sent:?}");
    linked.wait_for(|m| has_turn_completed(m, own.id)).await;
    unlinked.wait_for(|m| has_turn_completed(m, own.id)).await;
    abort_runner(runner).await;
}

#[tokio::test]
async fn an_unlinked_client_sees_when_the_runners_hub_connection_drops() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_until("copy has the hub project", || {
        copy.projects()
            .ok()?
            .iter()
            .any(|p| p.id == rig.project)
            .then_some(())
    })
    .await;
    wait_until("copy has this computer's project", || {
        copy.projects()
            .ok()?
            .iter()
            .any(|p| p.computer == Some(rig.laptop))
            .then_some(())
    })
    .await;

    let mut app = LocalApp::connect(&sock).await;
    let first = app.next().await;
    assert_eq!(
        reaches_hub(&first),
        Some(true),
        "the runner is connected to the hub: {first:?}"
    );
    rig.gate.set(false);
    let msg = app.wait_for(|m| reaches_hub(m) == Some(false)).await;
    assert_eq!(reaches_hub(&msg), Some(false));
    abort_runner(runner).await;
}

fn data_dir_has_thread(data_dir: &Path, thread: ThreadId) -> bool {
    open_copy(data_dir).thread(thread).unwrap().is_some()
}

#[tokio::test]
async fn a_laptop_thread_deleted_on_the_hub_leaves_the_laptop_and_stays_gone() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    let computer = wait_until("copy has this computer's project", || {
        copy.projects()
            .ok()?
            .into_iter()
            .find(|p| p.computer == Some(rig.laptop))
            .map(|p| p.id)
    })
    .await;
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let dir = tempfile::tempdir().unwrap();
    let mut news = rig.hub.subscribe();
    let (made, _) = app
        .call(AppCall::CreateThread {
            project: computer,
            agent: AgentKind::Claude,
            machine: Some(rig.laptop),
            cwd: Some(dir.path().to_string_lossy().into()),
            settings: AgentSettings::default(),
            input: vec![],
            fresh: None,
            max_hours: None,
            client_id: None,
        })
        .await;
    let made: Thread = serde_json::from_value(made.unwrap()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while rig.hub.db().thread(made.id).await.unwrap().is_none() {
            news.recv().await.unwrap();
        }
    })
    .await
    .expect("the hub never got the laptop thread");
    rig.hub
        .change_thread(
            made.id,
            corra_hub::hub::ThreadChange {
                hidden: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    rig.hub.delete_thread(made.id).await.unwrap();
    app.wait_for(|m| matches!(m, HubToApp::ThreadRemoved { thread } if *thread == made.id))
        .await;
    assert!(!data_dir_has_thread(&data_dir, made.id));
    abort_runner(runner).await;
    std::fs::remove_file(&sock).ok();

    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let mut app = LocalApp::connect(&sock).await;
    let (threads, _) = snapshot_parts(&app.next().await).expect("a snapshot on connect");
    assert!(!threads.iter().any(|t| t.id == made.id));
    assert!(!data_dir_has_thread(&data_dir, made.id));
    abort_runner(runner).await;
}

#[tokio::test]
async fn a_message_and_a_new_thread_the_hub_took_as_it_dropped_arrive_once() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    env.set("CORRA_CLAUDE_BIN", "/bin/false");
    let rig = rig().await;
    let cloud = add_thread(&rig, Some(rig.cloud), "cloud thread").await;
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    wait_copy_cloud(&open_copy(&data_dir), cloud.id).await;
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    let said = |s: &str| vec![InputPart::Text { text: s.into() }];
    let new_thread = new_id();
    let once = new_id().to_string();

    rig.gate.hold_replies();
    let sent = app
        .send_call(AppCall::Send {
            thread: cloud.id,
            input: said("once"),
            settings: None,
            queue: false,
            client_id: Some(once.clone()),
        })
        .await;
    let created = app
        .send_call(AppCall::CreateThread {
            project: rig.project,
            agent: AgentKind::Claude,
            machine: Some(rig.cloud),
            cwd: None,
            settings: AgentSettings::default(),
            input: said("start"),
            fresh: None,
            max_hours: None,
            client_id: Some(new_thread.to_string()),
        })
        .await;
    let hub = rig.hub.clone();
    tokio::time::timeout(Duration::from_secs(5), async {
        while hub.queued(cloud.id).await.is_empty() || hub.queued(new_thread).await.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the hub took both");
    rig.gate.set(false);
    rig.gate.release_replies();
    let reply = app
        .wait_for(|m| matches!(m, HubToApp::Reply { id, .. } if *id == sent))
        .await;
    assert!(
        matches!(&reply, HubToApp::Reply { err: None, .. }),
        "a message that wasn't lost was called lost: {reply:?}"
    );
    let (taken, _) = app
        .call(AppCall::Unqueue {
            thread: cloud.id,
            item: once,
            send: false,
        })
        .await;
    assert!(
        taken.is_err_and(|e| e.contains("may already have this message")),
        "a message the hub took was given back too"
    );
    rig.gate.set(true);
    let reply = app
        .wait_for(|m| matches!(m, HubToApp::Reply { id, .. } if *id == created))
        .await;
    let HubToApp::Reply { ok: Some(ok), .. } = reply else {
        panic!("{reply:?}");
    };
    assert_eq!(ok["id"], serde_json::json!(new_thread));
    let copy = open_copy(&data_dir);
    wait_until("the kept message reaches the hub", || {
        copy.queued_sends(None).ok()?.is_empty().then_some(())
    })
    .await;
    assert_eq!(rig.hub.queued(cloud.id).await.len(), 1);
    assert_eq!(rig.hub.queued(new_thread).await.len(), 1);
    let threads = rig.hub.db().threads().await.unwrap();
    assert_eq!(threads.len(), 2, "{threads:?}");
    abort_runner(runner).await;
}

async fn hub_news(
    news: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<corra_hub::hub::Outbound>>,
    what: &str,
    mut there: impl FnMut() -> bool,
) {
    while !there() {
        tokio::time::timeout(Duration::from_secs(10), news.recv())
            .await
            .unwrap_or_else(|_| panic!("{what} never happened"))
            .unwrap();
    }
}

#[tokio::test]
async fn a_removed_computer_keeps_no_key_its_threads_were_allowed() {
    let mut env = crate::EnvGuard::lock().await;
    for connected in [true, false] {
        let home = tempfile::tempdir().unwrap();
        env.set("HOME", home.path());
        write_fake_claude(&mut env, home.path());
        let rig = rig().await;
        rig.hub
            .save_env(None, "Cloud token", "CLOUD_TOKEN", Some("v"))
            .await
            .unwrap();
        let mut news = rig.hub.subscribe();
        let runner = spawn_runner(&rig, home.path().join("data"), home.path().join("r.sock")).await;
        let hub = rig.hub.clone();
        hub_news(&mut news, "the runner connecting", || {
            hub.runner_connected(rig.laptop)
        })
        .await;
        let t = add_thread(&rig, Some(rig.laptop), "local").await;
        let saved = rig.hub.env_secrets().await.unwrap().remove(0);
        let ask = AccessAsk {
            project: "p".into(),
            things: vec![AccessThing::Env {
                key: saved.key,
                label: saved.label,
                var: saved.var,
            }],
            why: "deploy".into(),
            hours: 2,
            always: true,
        };
        let asked = corra_hub::hub::access::Asked {
            ask: ask.clone(),
            hours_given: true,
        };
        let card = rig.hub.ask_access(t.id, "t1", asked).await.unwrap();
        let answer = AppCall::Respond {
            thread: t.id,
            request: card["request"].as_str().unwrap().into(),
            response: RequestResponse::Allow { always: false },
            shown: Some(ask),
        };
        corra_hub::calls::exec_call(&rig.hub, answer).await.unwrap();
        let keys = || {
            std::fs::read_dir(corra_runner::access::dir()).map_or(0, |files| {
                files
                    .filter(|f| {
                        f.as_ref()
                            .unwrap()
                            .file_name()
                            .to_string_lossy()
                            .ends_with(".env")
                    })
                    .count()
            })
        };
        hub_news(&mut news, "the file arriving", || keys() == 1).await;
        if !connected {
            rig.gate.set(false);
            hub_news(&mut news, "the connection dropping", || {
                !hub.runner_connected(rig.laptop)
            })
            .await;
        }
        corra_hub::lifecycle::remove_paired(&rig.hub, rig.laptop)
            .await
            .unwrap();
        if connected {
            assert_eq!(keys(), 0, "the key outlived the removal");
        } else {
            assert_eq!(keys(), 1);
            rig.gate.set(true);
            wait_until("the file going", || (keys() == 0).then_some(())).await;
        }
        abort_runner(runner).await;
    }
}
