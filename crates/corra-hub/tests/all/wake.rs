use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use corra_hub::db::NewMachine;
use corra_hub::hub::{Hub, HubRef, NewProject, Outbound, hash_token, new_token};
use corra_hub::providers::{CreateRequest, Description, Provider, ProviderStatus};
use corra_proto::app::HubToApp;
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

struct Fake {
    status: Mutex<ProviderStatus>,
    status_script: Mutex<std::collections::VecDeque<ProviderStatus>>,
    release: tokio::sync::Notify,
    token: Mutex<Option<String>>,
    gone: Mutex<Vec<String>>,
    calls: Mutex<Vec<String>>,
    naps: Mutex<bool>,
    nap: tokio::sync::Notify,
    asked: std::sync::atomic::AtomicUsize,
    fail_wake: Mutex<bool>,
    unreachable: Mutex<bool>,
    undeletable: Mutex<bool>,
    keeps_machine: Mutex<bool>,
    require_wake: Mutex<bool>,
    wake_calls: std::sync::atomic::AtomicUsize,
    create_gate: Mutex<Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
    waking: tokio::sync::Notify,
    awake: tokio::sync::Notify,
}

impl Fake {
    async fn asked_to_wake(&self) {
        tokio::time::timeout(Duration::from_secs(5), self.waking.notified())
            .await
            .expect("the hub never asked for a wake");
    }

    async fn wakes(&self) -> String {
        self.release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), self.awake.notified())
            .await
            .expect("the machine never woke");
        self.token.lock().unwrap().clone().unwrap()
    }
}

fn machine_token(req: CreateRequest) -> Option<String> {
    req.env
        .into_iter()
        .find_map(|(k, v)| (k == "CORRA_TOKEN").then_some(v))
}

#[async_trait]
impl Provider for Fake {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn describe(&self) -> Description {
        Description {
            label: "Fake",
            about: "",
            keys_url: None,
            credentials: &[],
            kinds: vec![],
            listed: true,
        }
    }
    fn creates_machines(&self) -> bool {
        true
    }
    fn sleeps(&self) -> bool {
        true
    }
    fn sleep_keeps_machine(&self) -> bool {
        *self.keeps_machine.lock().unwrap()
    }
    async fn create(&self, _hub: &Hub, req: CreateRequest) -> Result<String> {
        let gate = self.create_gate.lock().unwrap().take();
        if let Some((started, release)) = gate {
            started.notify_one();
            release.notified().await;
        }
        self.calls.lock().unwrap().push("create".into());
        *self.token.lock().unwrap() = machine_token(req);
        Ok("box-1".into())
    }
    async fn wake(&self, _hub: &Hub, sleep_ref: &str, req: CreateRequest) -> Result<String> {
        self.calls.lock().unwrap().push(format!("wake {sleep_ref}"));
        self.wake_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.waking.notify_one();
        if *self.fail_wake.lock().unwrap() {
            anyhow::bail!("wake refused");
        }
        self.release.notified().await;
        *self.token.lock().unwrap() = machine_token(req);
        self.awake.notify_one();
        if self.sleep_keeps_machine() {
            Ok(sleep_ref.into())
        } else {
            Ok("box-2".into())
        }
    }
    async fn sleep(&self, _hub: &Hub, provider_ref: &str) -> Result<String> {
        if *self.unreachable.lock().unwrap() {
            anyhow::bail!("nothing answers");
        }
        let keeps = self.sleep_keeps_machine();
        if !keeps && !*self.naps.lock().unwrap() {
            anyhow::bail!("fake machines don't sleep here");
        }
        self.calls
            .lock()
            .unwrap()
            .push(format!("sleep {provider_ref}"));
        if *self.naps.lock().unwrap() {
            self.nap.notified().await;
        }
        if keeps {
            Ok(provider_ref.into())
        } else {
            Ok("snap-1".into())
        }
    }
    async fn destroy(&self, _hub: &Hub, provider_ref: &str) -> Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("destroy {provider_ref}"));
        if *self.undeletable.lock().unwrap() {
            anyhow::bail!("not now");
        }
        Ok(())
    }
    async fn status(&self, _hub: &Hub, provider_ref: &str) -> Result<ProviderStatus> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if *self.unreachable.lock().unwrap() {
            anyhow::bail!("nothing answers");
        }
        if self.gone.lock().unwrap().iter().any(|r| r == provider_ref) {
            return Ok(ProviderStatus::Gone);
        }
        if let Some(s) = self.status_script.lock().unwrap().pop_front() {
            return Ok(s);
        }
        if *self.require_wake.lock().unwrap()
            && self.wake_calls.load(std::sync::atomic::Ordering::SeqCst) == 0
        {
            return Ok(ProviderStatus::Gone);
        }
        Ok(*self.status.lock().unwrap())
    }
}

async fn setup(dir: &std::path::Path, status: ProviderStatus) -> (HubRef, Arc<Fake>, Project) {
    let (built, fake, p) = build(dir, status).await;
    (built.state.hub, fake, p)
}

async fn faked(dir: &std::path::Path, status: ProviderStatus) -> (corra_hub::Built, Arc<Fake>) {
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let fake = Arc::new(Fake {
        status: Mutex::new(status),
        status_script: Mutex::new(std::collections::VecDeque::new()),
        release: tokio::sync::Notify::new(),
        token: Mutex::new(None),
        gone: Mutex::new(vec![]),
        calls: Mutex::new(vec![]),
        naps: Mutex::new(false),
        nap: tokio::sync::Notify::new(),
        asked: Default::default(),
        fail_wake: Mutex::new(false),
        unreachable: Mutex::new(false),
        undeletable: Mutex::new(false),
        keeps_machine: Mutex::new(false),
        require_wake: Mutex::new(false),
        wake_calls: Default::default(),
        create_gate: Mutex::new(None),
        waking: tokio::sync::Notify::new(),
        awake: tokio::sync::Notify::new(),
    });
    hub.providers().add(fake.clone());
    hub.providers().set_status_every(Duration::from_millis(50));
    (built, fake)
}

async fn build(
    dir: &std::path::Path,
    status: ProviderStatus,
) -> (corra_hub::Built, Arc<Fake>, Project) {
    let (built, fake) = faked(dir, status).await;
    let hub = built.state.hub.clone();
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("fake".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    (built, fake, p)
}

async fn status(hub: &HubRef, m: MachineId) -> MachineStatus {
    hub.db().machine(m).await.unwrap().unwrap().status
}

#[tokio::test]
async fn the_sweep_leaves_a_machine_alone_while_it_wakes() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, p) = setup(dir.path(), ProviderStatus::Running).await;
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "old".into(),
            provider: "fake".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: None,
            status: MachineStatus::Asleep,
            kind: None,
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(m.id, Some("snap"))
        .await
        .unwrap();
    let day_ago = now_ms() - 24 * 3600 * 1000;
    rusqlite::Connection::open(dir.path().join("corra.db"))
        .unwrap()
        .execute(
            "UPDATE machines SET created_at = ?1 WHERE id = ?2",
            rusqlite::params![day_ago, m.id.to_string()],
        )
        .unwrap();

    let waking = {
        let hub = hub.clone();
        let p = p.clone();
        tokio::spawn(async move { hub.providers().start_for_project(&hub, &p).await })
    };
    for _ in 0..200 {
        if status(&hub, m.id).await == MachineStatus::Creating {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(status(&hub, m.id).await, MachineStatus::Creating);

    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(status(&hub, m.id).await, MachineStatus::Creating);

    *fake.status.lock().unwrap() = ProviderStatus::Gone;
    fake.release.notify_one();
    tokio::time::timeout(Duration::from_secs(15), waking)
        .await
        .expect("the wake should fail fast once the machine is gone")
        .unwrap()
        .unwrap_err();

    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(status(&hub, m.id).await, MachineStatus::Asleep);
}

#[tokio::test]
async fn a_wake_whose_runner_never_connects_goes_back_to_its_last_sleep() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, p) = setup(dir.path(), ProviderStatus::Gone).await;
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "old".into(),
            provider: "fake".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: None,
            status: MachineStatus::Asleep,
            kind: None,
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(m.id, Some("snap"))
        .await
        .unwrap();
    fake.release.notify_one();
    hub.providers()
        .start_for_project(&hub, &p)
        .await
        .unwrap_err();
    assert_eq!(status(&hub, m.id).await, MachineStatus::Asleep);
    assert_eq!(*fake.calls.lock().unwrap(), ["wake snap", "destroy box-2"]);
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(status(&hub, m.id).await, MachineStatus::Asleep);
    assert_eq!(*fake.calls.lock().unwrap(), ["wake snap", "destroy box-2"]);

    fake.release.notify_one();
    hub.providers()
        .start_for_project(&hub, &p)
        .await
        .unwrap_err();
    assert_eq!(fake.calls.lock().unwrap()[2], "wake snap");
    assert_eq!(hub.db().machines().await.unwrap().len(), 1);
}

async fn listen(built: corra_hub::Built) -> String {
    let app = corra_hub::finish(built.router);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/runner", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    url
}

async fn serve(dir: &std::path::Path) -> (String, HubRef, Arc<Fake>, Project) {
    let (built, fake, p) = build(dir, ProviderStatus::Stopped).await;
    let hub = built.state.hub.clone();
    (listen(built).await, hub, fake, p)
}

async fn serve_again(dir: &std::path::Path) -> (String, HubRef, Arc<Fake>) {
    let (built, fake) = faked(dir, ProviderStatus::Stopped).await;
    let hub = built.state.hub.clone();
    (listen(built).await, hub, fake)
}

async fn machine(hub: &HubRef, p: &Project, status: MachineStatus, token: &str) -> MachineId {
    hub.db()
        .insert_machine(NewMachine {
            name: "m".into(),
            provider: "fake".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: hash_token(token),
            provider_ref: Some("box-0".into()),
            status,
            kind: None,
        })
        .await
        .unwrap()
        .id
}

pub(crate) async fn thread(hub: &HubRef, p: &Project, machine: MachineId) -> ThreadId {
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: None,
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
        started_in: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    t.id
}

pub(crate) fn text(s: &str) -> Vec<InputPart> {
    vec![InputPart::Text { text: s.into() }]
}

pub(crate) async fn notices(hub: &HubRef, thread: ThreadId) -> Vec<String> {
    hub.db()
        .events_after(thread, 0, 1000)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.event {
            Event::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

async fn thread_status(hub: &HubRef, thread: ThreadId) -> ThreadStatus {
    hub.db().thread(thread).await.unwrap().unwrap().status
}

async fn until(what: &str, mut done: impl AsyncFnMut() -> bool) {
    for _ in 0..500 {
        if done().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{what} never happened");
}

async fn woken_token(fake: &Fake) -> String {
    until("the wake", async || fake.token.lock().unwrap().is_some()).await;
    fake.token.lock().unwrap().clone().unwrap()
}

async fn asked_twice(fake: &Fake) {
    let from = fake.asked.load(std::sync::atomic::Ordering::SeqCst);
    until("the provider asked twice", async || {
        fake.asked.load(std::sync::atomic::Ordering::SeqCst) >= from + 2
    })
    .await;
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn say(ws: &mut Ws, m: &RunnerMsg) {
    ws.send(Message::Text(serde_json::to_string(m).unwrap().into()))
        .await
        .unwrap();
}

async fn heard(ws: &mut Ws) -> HubMsg {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("the hub went quiet")
            .expect("the hub hung up")
            .unwrap();
        if let Message::Text(t) = m {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

async fn fresh_runner(url: &str, token: &str) -> Ws {
    let mut req = url.into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    say(
        &mut ws,
        &RunnerMsg::Hello {
            protocol: PROTOCOL_VERSION,
            info: MachineInfo {
                runner_api: Some(corra_proto::RUNNER_API),
                ..Default::default()
            },
            threads: vec![],
            waiting: vec![],
            unsaved: vec![],
            fresh: false,
            copy: false,
            terms: vec![],
        },
    )
    .await;
    ws
}

async fn set_up(ws: &mut Ws, id: u64) {
    say(
        ws,
        &RunnerMsg::Reply {
            id,
            ok: Some(serde_json::json!({ "ok": true, "log": "" })),
            err: None,
        },
    )
    .await
}

async fn message_for(ws: &mut Ws, thread: ThreadId) -> Vec<InputPart> {
    loop {
        match heard(ws).await {
            HubMsg::Request {
                id,
                body: RunnerRequest::Prepare { .. },
            } => set_up(ws, id).await,
            HubMsg::Prompt { spec, input, .. } if spec.thread == thread => return input,
            _ => {}
        }
    }
}

fn is_prompt(m: &str) -> bool {
    matches!(serde_json::from_str(m).unwrap(), HubMsg::Prompt { .. })
}

async fn machines(hub: &HubRef) -> usize {
    hub.db().machines().await.unwrap().len()
}

fn age(dir: &std::path::Path, m: MachineId, ms: i64) {
    rusqlite::Connection::open(dir.join("corra.db"))
        .unwrap()
        .execute(
            "UPDATE machines SET created_at = ?1 WHERE id = ?2",
            rusqlite::params![now_ms() - ms, m.to_string()],
        )
        .unwrap();
}

#[tokio::test]
async fn a_woken_machine_runs_its_setup_before_it_gets_the_message() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    let m = asleep(&hub, &p).await;
    let t = thread(&hub, &p, m).await;
    fake.release.notify_one();
    hub.send(t, text("hello"), None, false).await.unwrap();

    let token = woken_token(&fake).await;
    let mut ws = fresh_runner(&url, &token).await;
    let setup = loop {
        match heard(&mut ws).await {
            HubMsg::Request {
                id,
                body: RunnerRequest::Prepare { .. },
            } => break id,
            HubMsg::Prompt { .. } => {
                panic!("the message reached the machine before its setup")
            }
            _ => {}
        }
    };
    let early = crate::heard_once_quiet(&mut ws).await;
    assert!(
        !early.iter().any(|m| is_prompt(m)),
        "the message reached the machine while its setup ran: {early:?}"
    );
    set_up(&mut ws, setup).await;
    assert_eq!(message_for(&mut ws, t).await, text("hello"));
}

#[tokio::test]
async fn looking_for_unpushed_work_waits_for_no_setup_and_the_next_message_still_does() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    let m = asleep(&hub, &p).await;
    let t = thread(&hub, &p, m).await;
    fake.release.notify_one();
    let looking = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.unpushed_work(p.id).await })
    };
    let token = woken_token(&fake).await;
    let mut ws = fresh_runner(&url, &token).await;
    let mut heard_first = async |wanted: fn(&HubMsg) -> bool| loop {
        let m = heard(&mut ws).await;
        if let HubMsg::Request { id, body } = &m {
            let ok = if matches!(body, RunnerRequest::Prepare { .. }) {
                serde_json::json!({ "ok": true, "log": "" })
            } else {
                serde_json::json!([])
            };
            let done = RunnerMsg::Reply {
                id: *id,
                ok: Some(ok),
                err: None,
            };
            say(&mut ws, &done).await;
        }
        if wanted(&m) {
            return m;
        }
    };
    let setup_or = |m: &HubMsg| {
        matches!(
            m,
            HubMsg::Prompt { .. }
                | HubMsg::Request {
                    body: RunnerRequest::Prepare { .. } | RunnerRequest::Unpushed { .. },
                    ..
                }
        )
    };
    let first = heard_first(setup_or).await;
    assert!(matches!(
        first,
        HubMsg::Request {
            body: RunnerRequest::Unpushed { .. },
            ..
        }
    ));
    assert!(looking.await.unwrap().unwrap().is_empty());

    hub.send(t, text("hello"), None, false).await.unwrap();
    let next = heard_first(setup_or).await;
    assert!(matches!(
        next,
        HubMsg::Request {
            body: RunnerRequest::Prepare { .. },
            ..
        }
    ));
}

#[tokio::test]
async fn a_setup_the_connection_dropped_in_runs_before_the_message_goes() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    *fake.status.lock().unwrap() = ProviderStatus::Running;
    let m = asleep(&hub, &p).await;
    let t = thread(&hub, &p, m).await;
    hub.send(t, text("hello"), None, false).await.unwrap();
    fake.asked_to_wake().await;
    let token = fake.wakes().await;
    let mut ws = fresh_runner(&url, &token).await;
    let setup = async |ws: &mut Ws| loop {
        let msg = heard(ws).await;
        let went = matches!(msg, HubMsg::Prompt { .. });
        assert!(!went, "the message went before the setup");
        if let HubMsg::Request {
            id,
            body: RunnerRequest::Prepare { .. },
        } = msg
        {
            return id;
        }
    };
    setup(&mut ws).await;
    drop(ws);
    crate::until(&hub, "the drop", || async {
        status(&hub, m).await == MachineStatus::Offline
    })
    .await;

    let mut ws = fresh_runner(&url, &token).await;
    let id = setup(&mut ws).await;
    set_up(&mut ws, id).await;
    assert_eq!(message_for(&mut ws, t).await, text("hello"));
}

#[tokio::test]
async fn a_message_waits_for_a_running_machine_that_dropped_instead_of_replacing_it() {
    for was in [MachineStatus::Connected, MachineStatus::Offline] {
        let offline = was == MachineStatus::Offline;
        let dir = tempfile::tempdir().unwrap();
        let (url, hub, fake, p) = serve(dir.path()).await;
        *fake.status.lock().unwrap() = ProviderStatus::Running;
        let token = new_token("cm");
        let m = machine(&hub, &p, was, &token).await;
        if offline {
            hub.db()
                .set_machine_sleep_ref(m, Some("snap"))
                .await
                .unwrap();
            age(dir.path(), m, 3 * 60 * 1000);
        }
        let t = thread(&hub, &p, m).await;
        hub.send(t, text("hello"), None, false).await.unwrap();
        until("the message waiting for its machine", async || {
            thread_status(&hub, t).await == ThreadStatus::Starting
        })
        .await;
        if offline {
            asked_twice(&fake).await;
        } else {
            until("the hub waiting for the machine", async || {
                hub.project_stage(p.id).is_some()
            })
            .await;
        }
        assert_eq!(*fake.calls.lock().unwrap(), Vec::<String>::new());

        let mut ws = fresh_runner(&url, &token).await;
        assert_eq!(message_for(&mut ws, t).await, text("hello"));
        assert_eq!(machines(&hub).await, 1, "{was:?}");
        assert_eq!(status(&hub, m).await, MachineStatus::Connected);
        assert_eq!(*fake.calls.lock().unwrap(), Vec::<String>::new());
    }
}

#[tokio::test]
async fn a_runner_back_without_a_running_turn_still_says_it_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    *fake.status.lock().unwrap() = ProviderStatus::Running;
    let token = new_token("cm");
    let m = machine(&hub, &p, MachineStatus::Offline, &token).await;
    let running = thread(&hub, &p, m).await;
    let sent_to = thread(&hub, &p, m).await;
    for t in [running, sent_to] {
        hub.append(
            t,
            None,
            now_ms(),
            Event::TurnStarted {
                turn: "turn".into(),
                input: vec![],
                settings: AgentSettings::default(),
                cause: None,
            },
        )
        .await
        .unwrap();
    }
    hub.send(sent_to, text("and this"), None, false)
        .await
        .unwrap();
    until("the message waiting for its machine", async || {
        thread_status(&hub, sent_to).await == ThreadStatus::Starting
    })
    .await;

    let mut ws = fresh_runner(&url, &token).await;
    while !matches!(heard(&mut ws).await, HubMsg::Welcome { .. }) {}
    for t in [running, sent_to] {
        assert!(!notices(&hub, t).await.is_empty());
        assert_eq!(hub.db().open_turn(t).await.unwrap(), None);
    }
    assert_eq!(thread_status(&hub, running).await, ThreadStatus::Idle);
    assert_eq!(message_for(&mut ws, sent_to).await, text("and this"));
    assert_eq!(machines(&hub).await, 1);
}

#[tokio::test]
async fn a_message_for_a_machine_offline_too_long_wakes_it_from_its_last_sleep() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    *fake.status.lock().unwrap() = ProviderStatus::Running;
    let m = machine(&hub, &p, MachineStatus::Offline, &new_token("cm")).await;
    hub.db()
        .set_machine_sleep_ref(m, Some("snap"))
        .await
        .unwrap();
    age(dir.path(), m, 11 * 60 * 1000);
    let t = thread(&hub, &p, m).await;
    fake.release.notify_one();
    hub.send(t, text("hello"), None, false).await.unwrap();

    until("the wake", async || fake.token.lock().unwrap().is_some()).await;
    assert_eq!(*fake.calls.lock().unwrap(), ["destroy box-0", "wake snap"]);
    let token = fake.token.lock().unwrap().clone().unwrap();
    let mut ws = fresh_runner(&url, &token).await;
    assert_eq!(message_for(&mut ws, t).await, text("hello"));
    assert_eq!(machines(&hub).await, 1);
    assert_eq!(status(&hub, m).await, MachineStatus::Connected);
    assert_eq!(notices(&hub, t).await, Vec::<String>::new());
}

#[tokio::test]
async fn a_message_for_a_machine_that_died_before_it_ever_slept_gets_a_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    *fake.status.lock().unwrap() = ProviderStatus::Running;
    fake.gone.lock().unwrap().push("box-0".into());
    let m = machine(&hub, &p, MachineStatus::Offline, &new_token("cm")).await;
    let t = thread(&hub, &p, m).await;
    hub.send(t, text("hello"), None, false).await.unwrap();

    until("the new machine", async || {
        fake.token.lock().unwrap().is_some()
    })
    .await;
    assert_eq!(status(&hub, m).await, MachineStatus::Destroyed);
    let token = fake.token.lock().unwrap().clone().unwrap();
    let mut ws = fresh_runner(&url, &token).await;
    assert_eq!(message_for(&mut ws, t).await, text("hello"));
    assert_ne!(hub.db().thread(t).await.unwrap().unwrap().machine, Some(m));
    assert_eq!(machines(&hub).await, 1);
    assert_eq!(notices(&hub, t).await.len(), 1, "its files went unsaid");
}

#[tokio::test]
async fn a_message_for_a_running_turn_whose_machine_died_ends_that_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    *fake.status.lock().unwrap() = ProviderStatus::Running;
    *fake.undeletable.lock().unwrap() = true;
    fake.gone.lock().unwrap().push("box-0".into());
    let m = machine(&hub, &p, MachineStatus::Offline, &new_token("cm")).await;
    let t = thread(&hub, &p, m).await;
    let turn = Event::TurnStarted {
        turn: "a".into(),
        input: text("look around"),
        settings: AgentSettings::default(),
        cause: None,
    };
    hub.append(t, None, now_ms(), turn).await.unwrap();
    assert_eq!(thread_status(&hub, t).await, ThreadStatus::Running);
    hub.send(t, text("hello"), None, false).await.unwrap();

    crate::until(&hub, "the new machine", || async {
        fake.token.lock().unwrap().is_some()
    })
    .await;
    let token = fake.token.lock().unwrap().clone().unwrap();
    let mut ws = fresh_runner(&url, &token).await;
    assert_eq!(message_for(&mut ws, t).await, text("hello"));
    assert_ne!(hub.db().thread(t).await.unwrap().unwrap().machine, Some(m));
    assert_eq!(hub.db().open_turn(t).await.unwrap(), None);
}

struct Answering {
    task: tokio::task::JoinHandle<()>,
    pings: tokio::sync::mpsc::UnboundedSender<tokio::sync::oneshot::Sender<bool>>,
}

impl Answering {
    async fn prompted_until_pong(&self) -> bool {
        let (ponged, pong) = tokio::sync::oneshot::channel();
        self.pings.send(ponged).unwrap();
        tokio::time::timeout(Duration::from_secs(5), pong)
            .await
            .expect("the hub never answered a ping")
            .unwrap()
    }

    async fn prompted_once_quiet(&self) -> bool {
        self.prompted_until_pong().await;
        crate::all_quiet().await;
        self.prompted_until_pong().await
    }
}

fn answering(mut ws: Ws, thread: ThreadId) -> Answering {
    let (pings, mut asked) =
        tokio::sync::mpsc::unbounded_channel::<tokio::sync::oneshot::Sender<bool>>();
    let task = tokio::spawn(async move {
        let mut prompted = false;
        let mut waiting = std::collections::VecDeque::new();
        loop {
            let m = tokio::select! {
                Some(ponged) = asked.recv() => {
                    ws.send(Message::Ping("so far".into())).await.unwrap();
                    waiting.push_back(ponged);
                    continue;
                }
                m = ws.next() => m,
            };
            let t = match m {
                Some(Ok(Message::Text(t))) => t,
                Some(Ok(Message::Pong(_))) => {
                    waiting.pop_front().unwrap().send(prompted).unwrap();
                    continue;
                }
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => return,
            };
            match serde_json::from_str::<HubMsg>(&t).unwrap() {
                HubMsg::Prompt { spec, .. } if spec.thread == thread => prompted = true,
                HubMsg::Request { id, .. } => {
                    say(
                        &mut ws,
                        &RunnerMsg::Reply {
                            id,
                            ok: Some(serde_json::json!({})),
                            err: None,
                        },
                    )
                    .await
                }
                _ => {}
            }
        }
    });
    Answering { task, pings }
}

#[tokio::test]
async fn a_message_sent_while_its_machine_goes_to_sleep_waits_and_then_wakes_it() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    *fake.status.lock().unwrap() = ProviderStatus::Running;
    *fake.naps.lock().unwrap() = true;
    let token = new_token("cm");
    let m = machine(&hub, &p, MachineStatus::Connected, &token).await;
    let t = thread(&hub, &p, m).await;
    let dying = fresh_runner(&url, &token).await;
    let dying = answering(dying, t);
    assert!(!dying.prompted_once_quiet().await);
    hub.touch_machine_at(m, now_ms() - 60 * 60 * 1000);
    let sweep = {
        let hub = hub.clone();
        tokio::spawn(async move { corra_hub::lifecycle::sweep(&hub).await })
    };
    until("the snapshot", async || {
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c == "sleep box-0")
    })
    .await;
    assert!(hub.going_to_sleep(m));

    hub.send(t, text("/compact"), None, false).await.unwrap();
    until("the message waiting", async || {
        thread_status(&hub, t).await == ThreadStatus::Starting
    })
    .await;
    assert!(
        !dying.prompted_once_quiet().await,
        "the message went to a machine on its way to sleep"
    );
    dying.task.abort();
    until("the runner gone", async || !hub.runner_connected(m)).await;
    fake.release.notify_one();
    fake.nap.notify_one();
    sweep.await.unwrap().unwrap();

    until("the wake", async || fake.token.lock().unwrap().is_some()).await;
    assert!(!hub.going_to_sleep(m));
    assert!(
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c == "wake snap-1"),
        "{:?}",
        fake.calls.lock().unwrap()
    );
    let token = fake.token.lock().unwrap().clone().unwrap();
    let mut ws = fresh_runner(&url, &token).await;
    assert_eq!(message_for(&mut ws, t).await, text("/compact"));
    assert_eq!(machines(&hub).await, 1);
}

#[tokio::test]
async fn a_stop_while_the_machine_goes_to_sleep_ends_the_wait_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    *fake.status.lock().unwrap() = ProviderStatus::Running;
    *fake.naps.lock().unwrap() = true;
    let token = new_token("cm");
    let m = machine(&hub, &p, MachineStatus::Connected, &token).await;
    let t = thread(&hub, &p, m).await;
    let dying = answering(fresh_runner(&url, &token).await, t);
    assert!(!dying.prompted_once_quiet().await);
    hub.touch_machine_at(m, now_ms() - 60 * 60 * 1000);
    let sweep = {
        let hub = hub.clone();
        tokio::spawn(async move { corra_hub::lifecycle::sweep(&hub).await })
    };
    crate::until(&hub, "the sleep", || async { hub.going_to_sleep(m) }).await;

    hub.send(t, text("oops"), None, false).await.unwrap();
    crate::until(&hub, "the message waiting", || async {
        thread_status(&hub, t).await == ThreadStatus::Starting
    })
    .await;
    assert_eq!(hub.interrupt(t).await.unwrap().len(), 1);
    crate::until(&hub, "the thread idle again", || async {
        thread_status(&hub, t).await == ThreadStatus::Idle
    })
    .await;
    assert!(hub.going_to_sleep(m));
    fake.nap.notify_one();
    sweep.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_message_its_machine_never_took_wakes_it_once_it_sleeps() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    *fake.naps.lock().unwrap() = true;
    let token = new_token("cm");
    let m = machine(&hub, &p, MachineStatus::Connected, &token).await;
    let t = thread(&hub, &p, m).await;
    let mut dying = fresh_runner(&url, &token).await;
    hub.send(t, text("water the plants"), None, false)
        .await
        .unwrap();
    assert_eq!(message_for(&mut dying, t).await, text("water the plants"));
    drop(dying);
    while hub.runner_connected(m) {
        tokio::task::yield_now().await;
    }

    fake.nap.notify_one();
    corra_hub::lifecycle::sleep_machine(&hub, m, "slept")
        .await
        .unwrap();
    fake.asked_to_wake().await;
    let token = fake.wakes().await;
    let mut ws = fresh_runner(&url, &token).await;
    assert_eq!(message_for(&mut ws, t).await, text("water the plants"));
}

#[tokio::test]
async fn a_message_that_costs_three_machines_is_given_back() {
    let dir = tempfile::tempdir().unwrap();
    let (mut url, mut hub, mut fake, p) = serve(dir.path()).await;
    let mut token = new_token("cm");
    let m = machine(&hub, &p, MachineStatus::Connected, &token).await;
    let t = thread(&hub, &p, m).await;
    let id = new_id().to_string();
    let mut ws = fresh_runner(&url, &token).await;
    hub.send_once(t, text("eat all memory"), None, false, Some(id.clone()))
        .await
        .unwrap();
    for cost in 1..=3 {
        assert_eq!(message_for(&mut ws, t).await, text("eat all memory"));
        drop(ws);
        while hub.runner_connected(m) {
            tokio::task::yield_now().await;
        }
        if cost == 2 {
            hub.begin_shutdown();
            (url, hub, fake) = serve_again(dir.path()).await;
        }
        hub.offline_if_gone(m).await.unwrap();
        crate::db_file(dir.path())
            .execute("UPDATE machines SET last_seen = last_seen - 3600000", [])
            .unwrap();
        let mut apps = hub.subscribe();
        corra_hub::lifecycle::sweep(&hub).await.unwrap();
        if cost < 3 {
            fake.asked_to_wake().await;
            token = fake.wakes().await;
            ws = fresh_runner(&url, &token).await;
            continue;
        }
        crate::until(&hub, "the message coming back", || async {
            hub.deliveries().await.is_empty() && thread_status(&hub, t).await == ThreadStatus::Error
        })
        .await;
        crate::all_quiet().await;
        let back: Vec<_> = std::iter::from_fn(|| apps.try_recv().ok())
            .filter_map(|out| {
                let Outbound::Thread(
                    _,
                    HubToApp::NotSent {
                        client_id, input, ..
                    },
                ) = &*out
                else {
                    return None;
                };
                Some((client_id.clone(), input.clone()))
            })
            .collect();
        assert_eq!(back, [(id.clone(), text("eat all memory"))]);
        assert!(!notices(&hub, t).await.is_empty());
        let woken = fake.wake_calls.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(woken, 1, "a fourth machine was started for it");
        return;
    }
}

#[tokio::test]
async fn settling_while_waiting_for_a_machine_reverts_starting_to_idle() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    *fake.status.lock().unwrap() = ProviderStatus::Running;
    *fake.naps.lock().unwrap() = true;
    let token = new_token("cm");
    let m = machine(&hub, &p, MachineStatus::Connected, &token).await;
    let t = thread(&hub, &p, m).await;
    let dying = fresh_runner(&url, &token).await;
    let dying = answering(dying, t);
    assert!(!dying.prompted_once_quiet().await);
    hub.touch_machine_at(m, now_ms() - 60 * 60 * 1000);
    let sweep = {
        let hub = hub.clone();
        tokio::spawn(async move { corra_hub::lifecycle::sweep(&hub).await })
    };
    until("the snapshot", async || {
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c == "sleep box-0")
    })
    .await;
    hub.send(t, text("never mind"), None, false).await.unwrap();
    until("the thread starting", async || {
        thread_status(&hub, t).await == ThreadStatus::Starting
    })
    .await;
    hub.change_thread(
        t,
        corra_hub::hub::ThreadChange {
            settled: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    dying.task.abort();
    until("the runner gone", async || !hub.runner_connected(m)).await;
    fake.release.notify_one();
    fake.nap.notify_one();
    sweep.await.unwrap().unwrap();
    until("reverted to idle", async || {
        thread_status(&hub, t).await == ThreadStatus::Idle
    })
    .await;
    assert!(
        fake.token.lock().unwrap().is_none(),
        "a settled delivery woke a sleeping machine anyway"
    );
    assert!(hub.deliveries().await.is_empty());
}

#[tokio::test]
async fn changes_made_while_a_thread_waits_for_its_machine_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    let m = asleep(&hub, &p).await;
    let t = thread(&hub, &p, m).await;
    hub.db()
        .modify_thread(t, |t| {
            t.machine = None;
            true
        })
        .await
        .unwrap();
    hub.send(t, text("hello"), None, false).await.unwrap();
    until("the wake", async || !fake.calls.lock().unwrap().is_empty()).await;
    hub.change_thread(
        t,
        corra_hub::hub::ThreadChange {
            title: Some("renamed".into()),
            pinned: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    fake.release.notify_one();

    let token = woken_token(&fake).await;
    let mut ws = fresh_runner(&url, &token).await;
    assert_eq!(message_for(&mut ws, t).await, text("hello"));
    let after = hub.db().thread(t).await.unwrap().unwrap();
    assert_eq!(after.machine, Some(m));
    assert_eq!(after.title, "renamed");
    assert!(after.pinned_at.is_some());
}

async fn manager_thread(hub: &HubRef) -> (ThreadId, MachineId) {
    let ops = hub
        .create_project(NewProject {
            name: "ops".into(),
            provider: Some("fake".into()),
            trusted: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "ops-box".into(),
            provider: "fake".into(),
            project: Some(ops.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap();
    (thread(hub, &ops, m.id).await, m.id)
}

async fn tool(
    hub: &HubRef,
    caller: (ThreadId, MachineId),
    action: &str,
    input: serde_json::Value,
) -> serde_json::Value {
    corra_hub::tools::call(hub, caller.1, caller.0, "t1", action, input)
        .await
        .unwrap()
}

fn on_m(
    hub: &HubRef,
    caller: (ThreadId, MachineId),
    action: &'static str,
) -> tokio::task::JoinHandle<serde_json::Value> {
    let hub = hub.clone();
    tokio::spawn(
        async move { tool(&hub, caller, action, serde_json::json!({ "machine": "m" })).await },
    )
}

#[tokio::test]
async fn a_manager_puts_a_machine_to_sleep_and_wakes_it() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    *fake.status.lock().unwrap() = ProviderStatus::Running;
    *fake.naps.lock().unwrap() = true;
    let token = new_token("cm");
    let m = machine(&hub, &p, MachineStatus::Offline, &token).await;
    let caller = manager_thread(&hub).await;
    let running = fresh_runner(&url, &token).await;
    until("the runner", async || hub.runner_connected(m)).await;

    fake.nap.notify_one();
    on_m(&hub, caller, "machines.sleep").await.unwrap();
    assert_eq!(status(&hub, m).await, MachineStatus::Asleep);
    drop(running);
    until("the runner stopping", async || !hub.runner_connected(m)).await;

    fake.release.notify_one();
    let waking = on_m(&hub, caller, "machines.wake");
    let token = woken_token(&fake).await;
    let mut ws = fresh_runner(&url, &token).await;
    loop {
        if let HubMsg::Request {
            id,
            body: RunnerRequest::Prepare { .. },
        } = heard(&mut ws).await
        {
            set_up(&mut ws, id).await;
            break;
        }
    }
    waking.await.unwrap();
    assert_eq!(status(&hub, m).await, MachineStatus::Connected);
    assert!(
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c == "wake snap-1"),
        "{:?}",
        fake.calls.lock().unwrap()
    );
}

#[tokio::test]
async fn sleeping_a_machine_with_nothing_to_sleep_to_says_it_was_removed() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, _fake, p) = serve(dir.path()).await;
    let token = new_token("cm");
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "m".into(),
            provider: "fake".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let caller = manager_thread(&hub).await;
    let _ws = fresh_runner(&url, &token).await;
    until("the runner", async || hub.runner_connected(m)).await;

    let slept = tool(
        &hub,
        caller,
        "machines.sleep",
        serde_json::json!({ "machine": "m" }),
    )
    .await;
    assert_eq!(slept["status"], "removed", "{slept}");
    assert_eq!(status(&hub, m).await, MachineStatus::Destroyed);
}

#[tokio::test]
async fn a_download_wakes_its_sleeping_machine_and_answers_once_the_file_starts() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    let m = asleep(&hub, &p).await;
    let t = thread(&hub, &p, m).await;
    fake.release.notify_one();
    let prepared = {
        let hub = hub.clone();
        tokio::spawn(async move {
            corra_hub::calls::exec_call(
                &hub,
                corra_proto::app::AppCall::PrepareDownload {
                    thread: t,
                    path: "out/report.csv".into(),
                },
            )
            .await
        })
    };

    let token = woken_token(&fake).await;
    let mut ws = fresh_runner(&url, &token).await;
    let (id, transfer, path) = loop {
        let HubMsg::Request { id, body } = heard(&mut ws).await else {
            continue;
        };
        if matches!(body, RunnerRequest::Prepare { .. }) {
            set_up(&mut ws, id).await;
        } else if let RunnerRequest::StreamFile { transfer, path } = body {
            break (id, transfer, path);
        }
    };
    assert_eq!(path, "~/projects/p/out/report.csv");
    assert!(!prepared.is_finished());
    set_up(&mut ws, id).await;
    let base = url.replace("ws://", "http://").replace("/runner", "");
    let sent = tokio::spawn(async move {
        reqwest::Client::new()
            .put(format!("{base}/runner/download/{transfer}"))
            .bearer_auth(&token)
            .header("content-length", 4)
            .header("x-corra-filename", "report.csv")
            .body("a,b\n")
            .send()
            .await
            .unwrap()
            .status()
    });
    let reply = tokio::time::timeout(Duration::from_secs(10), prepared)
        .await
        .expect("the download never started")
        .unwrap()
        .unwrap();
    assert!(
        reply["url"].as_str().unwrap().starts_with("/download/"),
        "{reply}"
    );
    assert_eq!(status(&hub, m).await, MachineStatus::Connected);
    assert_eq!(sent.await.unwrap(), 204);
}

#[tokio::test]
async fn a_wake_that_fails_with_a_gone_instance_marks_the_machine_failed() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, p) = setup(dir.path(), ProviderStatus::Gone).await;
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "old".into(),
            provider: "fake".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: None,
            status: MachineStatus::Asleep,
            kind: None,
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(m.id, Some("snap"))
        .await
        .unwrap();
    *fake.fail_wake.lock().unwrap() = true;
    hub.providers()
        .start_for_project(&hub, &p)
        .await
        .unwrap_err();
    assert_eq!(status(&hub, m.id).await, MachineStatus::Failed);
}

async fn asleep(hub: &HubRef, p: &Project) -> MachineId {
    let m = machine(hub, p, MachineStatus::Asleep, &new_token("cm")).await;
    hub.db()
        .set_machine_sleep_ref(m, Some("snap"))
        .await
        .unwrap();
    m
}

async fn sleeper(hub: &HubRef, p: &Project) -> MachineId {
    let m = machine(hub, p, MachineStatus::Asleep, "t").await;
    hub.db()
        .set_machine_sleep_ref(m, Some("box-0"))
        .await
        .unwrap();
    m
}

#[tokio::test(start_paused = true)]
async fn a_hub_that_loses_its_network_during_a_wake_keeps_the_machine() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, p) = setup(dir.path(), ProviderStatus::Running).await;
    *fake.keeps_machine.lock().unwrap() = true;
    let m = sleeper(&hub, &p).await;
    fake.release.notify_one();
    let starting = {
        let (hub, p) = (hub.clone(), p.clone());
        tokio::spawn(async move { hub.providers().start_for_project(&hub, &p).await })
    };
    fake.awake.notified().await;
    *fake.unreachable.lock().unwrap() = true;
    starting.await.unwrap().unwrap_err();
    let row = hub.db().machine(m).await.unwrap().unwrap();
    assert_eq!(row.status, MachineStatus::Failed);
    assert!(
        matches!(hub.approve(Some(m), &p).await.unwrap().machines[..], [only] if only == m),
        "its threads would leave a machine that is still there"
    );

    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(status(&hub, m).await, MachineStatus::Failed);
    *fake.unreachable.lock().unwrap() = false;
    crate::until(&hub, "the machine to be put to sleep", || async {
        corra_hub::lifecycle::sweep(&hub).await.unwrap();
        status(&hub, m).await == MachineStatus::Asleep
    })
    .await;
    assert_eq!(
        *fake.calls.lock().unwrap(),
        ["wake box-0", "sleep box-0"],
        "it may have been awake and billed"
    );
}

#[tokio::test]
async fn a_failed_machine_that_is_still_there_is_woken_again_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, p) = setup(dir.path(), ProviderStatus::Stopped).await;
    *fake.keeps_machine.lock().unwrap() = true;
    *fake.fail_wake.lock().unwrap() = true;
    *fake.unreachable.lock().unwrap() = true;
    let m = sleeper(&hub, &p).await;
    for _ in 0..2 {
        hub.providers()
            .start_for_project(&hub, &p)
            .await
            .unwrap_err();
        assert_eq!(status(&hub, m).await, MachineStatus::Failed);
    }
    assert_eq!(
        *fake.calls.lock().unwrap(),
        ["wake box-0", "wake box-0"],
        "a second machine was made while the first still exists"
    );
}

#[tokio::test]
async fn a_machine_that_drops_while_the_hub_writes_to_it_goes_offline() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, _, p) = setup(dir.path(), ProviderStatus::Running).await;
    let m = machine(&hub, &p, MachineStatus::Connected, "t").await;
    let (tx, written) = tokio::sync::mpsc::unbounded_channel();
    let connection = hub.attach_runner(m, tx, Default::default()).await;
    drop(written);
    hub.runner_gone(m, connection, None).await;
    assert!(!hub.runner_connected(m));
    assert_eq!(status(&hub, m).await, MachineStatus::Offline);
}

#[tokio::test]
async fn a_lost_machine_is_put_to_sleep_not_deleted_or_only_marked_asleep() {
    for slept_before in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (hub, fake, p) = setup(dir.path(), ProviderStatus::Running).await;
        *fake.keeps_machine.lock().unwrap() = true;
        let m = machine(&hub, &p, MachineStatus::Offline, "t").await;
        if slept_before {
            hub.db()
                .set_machine_sleep_ref(m, Some("box-0"))
                .await
                .unwrap();
        } else {
            hub.db()
                .set_machine_info(m, &MachineInfo::default())
                .await
                .unwrap();
        }
        rusqlite::Connection::open(dir.path().join("corra.db"))
            .unwrap()
            .execute(
                "UPDATE machines SET last_seen = ?1 WHERE id = ?2",
                rusqlite::params![now_ms() - 11 * 60 * 1000, m.to_string()],
            )
            .unwrap();
        corra_hub::lifecycle::sweep(&hub).await.unwrap();
        crate::until(&hub, "the lost machine to sleep", || async {
            status(&hub, m).await == MachineStatus::Asleep
        })
        .await;
        assert_eq!(*fake.calls.lock().unwrap(), ["sleep box-0"]);
    }
}

#[tokio::test]
async fn a_thread_whose_machine_cant_come_back_is_told_before_it_moves() {
    let dir = tempfile::tempdir().unwrap();
    let (_, hub, fake, p) = serve(dir.path()).await;
    *fake.keeps_machine.lock().unwrap() = true;
    *fake.fail_wake.lock().unwrap() = true;
    *fake.status.lock().unwrap() = ProviderStatus::Gone;
    let m = machine(&hub, &p, MachineStatus::Asleep, "t").await;
    hub.db()
        .set_machine_sleep_ref(m, Some("box-1"))
        .await
        .unwrap();
    let t = thread(&hub, &p, m).await;
    let making = Arc::new(tokio::sync::Notify::new());
    *fake.create_gate.lock().unwrap() = Some((making.clone(), Arc::default()));
    hub.send(t, text("carry on"), None, false).await.unwrap();
    making.notified().await;
    let told = notices(&hub, t).await;
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("wake refused"), "{told:?}");
}

#[tokio::test]
async fn a_wake_right_after_sleep_replaces_the_still_open_runner_socket() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    *fake.status.lock().unwrap() = ProviderStatus::Running;
    *fake.naps.lock().unwrap() = true;
    let token = new_token("cm");
    let m = machine(&hub, &p, MachineStatus::Connected, &token).await;
    let mut ws = fresh_runner(&url, &token).await;
    until("the runner connected", async || hub.runner_connected(m)).await;
    assert_eq!(status(&hub, m).await, MachineStatus::Connected);
    fake.nap.notify_one();
    hub.sleep_project(p.id).await.unwrap();
    assert_eq!(status(&hub, m).await, MachineStatus::Asleep);
    assert!(!hub.runner_connected(m));
    assert!(!hub.runner_attached(m));
    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(
        closed.is_ok(),
        "the hub left the sleeping runner's socket open"
    );

    let waking = tokio::spawn({
        let hub = hub.clone();
        let p = p.clone();
        async move { hub.wake_project(p.id).await }
    });
    fake.release.notify_one();
    until("the provider wake", async || {
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c == "wake snap-1")
    })
    .await;
    until("the woken runner's token", async || {
        fake.token.lock().unwrap().is_some()
    })
    .await;
    let token = fake.token.lock().unwrap().clone().unwrap();
    let mut woken = fresh_runner(&url, &token).await;
    let setup = loop {
        if let HubMsg::Request {
            id,
            body: RunnerRequest::Prepare { .. },
        } = heard(&mut woken).await
        {
            break id;
        }
    };
    set_up(&mut woken, setup).await;
    let woke = tokio::time::timeout(Duration::from_secs(10), waking)
        .await
        .expect("the wake didn't finish")
        .unwrap()
        .unwrap();
    assert_eq!(woke, m);
    assert_eq!(status(&hub, m).await, MachineStatus::Connected);
}

#[tokio::test]
async fn a_runner_back_on_a_new_connection_replaces_the_one_that_died_silently() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, _, p) = serve(dir.path()).await;
    let token = new_token("cm");
    let m = machine(&hub, &p, MachineStatus::Offline, &token).await;
    let died = fresh_runner(&url, &token).await;
    crate::until(&hub, "the runner connected", async || {
        hub.runner_connected(m)
    })
    .await;

    tokio::time::pause();
    let answers = hub.runner_answers(m).await;
    assert!(!answers, "a dead connection kept the machine");
    tokio::time::resume();
    assert_eq!(status(&hub, m).await, MachineStatus::Offline);

    let mut back = fresh_runner(&url, &token).await;
    crate::until(&hub, "the runner back", async || hub.runner_connected(m)).await;
    let answering = tokio::spawn(async move { while back.next().await.is_some() {} });
    let mut second = url.as_str().into_client_request().unwrap();
    second
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    match tokio_tungstenite::connect_async(second).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => {
            assert_eq!(r.status().as_u16(), 409)
        }
        other => panic!("a second runner took a live one's place: {other:?}"),
    }
    assert!(hub.runner_connected(m));
    assert!(!answering.is_finished());
    drop(died);
}

#[tokio::test]
async fn a_runner_whose_old_connection_closes_or_errors_on_ping_is_let_back_in() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for frame in [[0x88, 0x80, 0, 0, 0, 0], [0x0b, 0x80, 0, 0, 0, 0]] {
        let dir = tempfile::tempdir().unwrap();
        let (url, hub, _, p) = serve(dir.path()).await;
        let token = new_token("cm");
        let m = machine(&hub, &p, MachineStatus::Offline, &token).await;
        let closing = fresh_runner(&url, &token).await;
        crate::until(&hub, "the runner connected", async || {
            hub.runner_connected(m)
        })
        .await;

        let end_on_ping = tokio::spawn(async move {
            let tokio_tungstenite::MaybeTlsStream::Plain(mut tcp) = closing.into_inner() else {
                panic!("expected plain local socket");
            };
            let mut seen = vec![];
            let mut buf = [0u8; 256];
            while !seen.windows(2).any(|w| w == [0x89, 0x00]) {
                let n = tcp.read(&mut buf).await.unwrap();
                assert!(n > 0, "the hub closed before pinging");
                seen.extend_from_slice(&buf[..n]);
            }
            tcp.write_all(&frame).await.unwrap();
        });

        let _back = fresh_runner(&url, &token).await;
        end_on_ping.await.unwrap();
        crate::until(&hub, "the runner back", async || hub.runner_connected(m)).await;
    }
}

#[tokio::test]
async fn ready_refuses_a_runner_attached_to_an_asleep_machine() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, p) = setup(dir.path(), ProviderStatus::Running).await;
    let token = new_token("cm");
    let m = machine(&hub, &p, MachineStatus::Asleep, &token).await;
    hub.db()
        .set_machine_sleep_ref(m, Some("snap"))
        .await
        .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    hub.attach_runner(m, tx, Default::default()).await;
    assert!(hub.runner_connected(m));
    let responder = {
        let hub = hub.clone();
        tokio::spawn(async move {
            while let Some(HubMsg::Request { id, .. }) = rx.recv().await {
                hub.resolve_pending(m, id, Ok(serde_json::json!({ "ok": true, "log": "" })));
            }
        })
    };
    fake.release.notify_one();
    let woke = hub.providers().start_for_project(&hub, &p).await.unwrap();
    assert_eq!(woke, m);
    assert!(
        fake.calls.lock().unwrap().iter().any(|c| c == "wake snap"),
        "{:?}",
        fake.calls.lock().unwrap()
    );
    responder.abort();
}

#[tokio::test]
async fn a_restart_while_waking_still_wakes_the_persistent_machine() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    *fake.status.lock().unwrap() = ProviderStatus::Running;
    *fake.keeps_machine.lock().unwrap() = true;
    *fake.require_wake.lock().unwrap() = true;
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "old".into(),
            provider: "fake".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: Some("box-1".into()),
            status: MachineStatus::Creating,
            kind: None,
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(m.id, Some("box-1"))
        .await
        .unwrap();
    fake.release.notify_one();
    let waking = {
        let hub = hub.clone();
        let p = p.clone();
        tokio::spawn(async move { hub.providers().start_for_project(&hub, &p).await })
    };
    crate::until(&hub, "the resumed wake", || async {
        waking.is_finished() || !fake.calls.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(
        *fake.calls.lock().unwrap(),
        vec!["wake box-1".to_string()],
        "the restart skipped the wake"
    );
    crate::until(&hub, "the woken machine's token", || async {
        fake.token.lock().unwrap().is_some()
    })
    .await;
    let token = fake.token.lock().unwrap().clone().unwrap();
    let _runner = fresh_runner(&url, &token).await;
    let id = waking.await.unwrap().unwrap();
    assert_eq!(id, m.id);
    assert_eq!(status(&hub, m.id).await, MachineStatus::Connected);
    assert_eq!(
        hub.db().machine_sleep_ref(m.id).await.unwrap().as_deref(),
        Some("box-1")
    );
    assert!(
        !fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("destroy")),
        "{:?}",
        fake.calls.lock().unwrap()
    );
}

#[tokio::test]
async fn a_wake_without_a_runner_returns_the_persistent_machine_to_sleep() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, p) = setup(dir.path(), ProviderStatus::Running).await;
    *fake.keeps_machine.lock().unwrap() = true;
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "old".into(),
            provider: "fake".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: Some("box-1".into()),
            status: MachineStatus::Asleep,
            kind: None,
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(m.id, Some("box-1"))
        .await
        .unwrap();
    fake.status_script
        .lock()
        .unwrap()
        .extend([ProviderStatus::Gone, ProviderStatus::Running]);
    fake.release.notify_one();
    hub.providers()
        .start_for_project(&hub, &p)
        .await
        .unwrap_err();
    assert_eq!(status(&hub, m.id).await, MachineStatus::Asleep);
    assert_eq!(
        *fake.calls.lock().unwrap(),
        vec!["wake box-1".to_string(), "sleep box-1".to_string()]
    );
    assert_eq!(
        hub.db().machine_sleep_ref(m.id).await.unwrap().as_deref(),
        Some("box-1")
    );
}

#[tokio::test]
async fn deleting_a_machine_while_its_create_is_in_flight_leaves_no_instance_or_usage_span() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, p) = setup(dir.path(), ProviderStatus::Gone).await;
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *fake.create_gate.lock().unwrap() = Some((started.clone(), release.clone()));
    let starting = {
        let hub = hub.clone();
        let p = p.clone();
        tokio::spawn(async move { hub.providers().start_for_project(&hub, &p).await })
    };
    started.notified().await;
    let m = hub.db().machines().await.unwrap()[0].id;
    corra_hub::lifecycle::delete_machine(&hub, m).await.unwrap();
    assert_eq!(status(&hub, m).await, MachineStatus::Destroyed);
    release.notify_one();
    starting.await.unwrap().unwrap_err();
    assert_eq!(status(&hub, m).await, MachineStatus::Destroyed);
    assert_eq!(hub.db().machine_provider_ref(m).await.unwrap(), None);
    assert!(
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c == "destroy box-1"),
        "the in-flight instance was never deleted: {:?}",
        fake.calls.lock().unwrap()
    );
    let open: i64 = rusqlite::Connection::open(dir.path().join("corra.db"))
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM machine_usage WHERE machine = ?1 AND end_at IS NULL",
            [m.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(open, 0, "the deleted machine kept an open usage span");
}

#[tokio::test]
async fn waking_a_machine_that_is_going_to_sleep_waits_and_then_wakes_it() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    *fake.status.lock().unwrap() = ProviderStatus::Running;
    *fake.naps.lock().unwrap() = true;
    let token = new_token("cm");
    let m = machine(&hub, &p, MachineStatus::Connected, &token).await;
    let mut ws = fresh_runner(&url, &token).await;
    crate::heard_once_quiet(&mut ws).await;
    fake.release.notify_one();
    hub.touch_machine_at(m, now_ms() - 60 * 60 * 1000);
    let sweeping = {
        let hub = hub.clone();
        tokio::spawn(async move { corra_hub::lifecycle::sweep(&hub).await })
    };
    until("the sleep to start", async || {
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c == "sleep box-0")
    })
    .await;
    let waking = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.wake_project(p.id).await })
    };
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
    fake.nap.notify_one();
    sweeping.await.unwrap().unwrap();
    crate::until(&hub, "the wake or its finish", || async {
        waking.is_finished() || fake.token.lock().unwrap().is_some()
    })
    .await;
    let mut woken_runner = None;
    if !waking.is_finished() {
        let token = fake.token.lock().unwrap().clone().unwrap();
        let mut ws = fresh_runner(&url, &token).await;
        loop {
            if let HubMsg::Request {
                id,
                body: RunnerRequest::Prepare { .. },
            } = heard(&mut ws).await
            {
                set_up(&mut ws, id).await;
                break;
            }
        }
        woken_runner = Some(ws);
    }
    let woke = waking.await.unwrap().unwrap();
    assert_eq!(woke, m);
    assert_eq!(status(&hub, m).await, MachineStatus::Connected);
    drop(woken_runner);
}

#[tokio::test]
async fn a_stop_while_the_machine_wakes_gives_the_message_back_and_never_runs_it() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    let m = asleep(&hub, &p).await;
    let t = thread(&hub, &p, m).await;
    hub.send(t, text("oops"), None, false).await.unwrap();
    fake.asked_to_wake().await;
    assert_eq!(thread_status(&hub, t).await, ThreadStatus::Starting);

    let mut apps = hub.subscribe();
    let unsent = hub.interrupt(t).await.unwrap();
    assert_eq!(
        unsent.iter().map(|q| q.input.clone()).collect::<Vec<_>>(),
        [text("oops")]
    );
    let taken_back = std::iter::from_fn(|| apps.try_recv().ok()).any(|out| {
        matches!(&*out, Outbound::Thread(_, HubToApp::TakenBack { messages, .. }) if *messages == [unsent[0].id.clone()])
    });
    assert!(taken_back, "the app that sent it wasn't told");

    let token = fake.wakes().await;
    let ws = fresh_runner(&url, &token).await;
    let runner = answering(ws, t);
    until("the delivery ending", async || !hub.delivering(t).await).await;
    assert!(
        !runner.prompted_once_quiet().await,
        "the stopped message reached the machine"
    );
    assert_eq!(thread_status(&hub, t).await, ThreadStatus::Idle);
}

#[tokio::test]
async fn a_stop_before_a_thread_has_its_machine_gives_the_message_back() {
    let dir = tempfile::tempdir().unwrap();
    let (_url, hub, fake, p) = serve(dir.path()).await;
    let gate = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    *fake.create_gate.lock().unwrap() = Some(gate.clone());
    let mut threads = vec![];
    for says in ["first", "second"] {
        let new = corra_hub::hub::NewThread::new(p.id, AgentKind::Claude);
        let t = hub.create_thread_once(new, text(says), None).await.unwrap();
        threads.push(t.id);
        if says == "first" {
            gate.0.notified().await;
        }
    }
    let second = threads[1];
    let row = hub.db().thread(second).await.unwrap().unwrap();
    assert_eq!(row.machine, None);
    let unsent = hub.interrupt(second).await.unwrap();
    assert_eq!(
        unsent.into_iter().map(|q| q.input).collect::<Vec<_>>(),
        [text("second")]
    );
    while hub.delivering(second).await {
        tokio::task::yield_now().await;
    }
    assert_eq!(thread_status(&hub, second).await, ThreadStatus::Idle);
    gate.1.notify_one();
}

#[tokio::test]
async fn a_message_sent_after_stopping_a_wake_goes_as_soon_as_the_machine_is_up() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    let m = asleep(&hub, &p).await;
    let t = thread(&hub, &p, m).await;
    hub.send(t, text("oops"), None, false).await.unwrap();
    fake.asked_to_wake().await;
    hub.interrupt(t).await.unwrap();
    hub.send(t, text("this instead"), None, false)
        .await
        .unwrap();
    let token = fake.wakes().await;
    let mut ws = fresh_runner(&url, &token).await;
    assert_eq!(message_for(&mut ws, t).await, text("this instead"));
    assert!(hub.queued(t).await.is_empty());
}

#[tokio::test]
async fn a_mode_chosen_while_the_machine_wakes_reaches_it_with_the_message() {
    let dir = tempfile::tempdir().unwrap();
    let (url, hub, fake, p) = serve(dir.path()).await;
    let m = asleep(&hub, &p).await;
    let t = thread(&hub, &p, m).await;
    let mode = |mode: &str| AgentSettings {
        permission_mode: Some(mode.into()),
        ..Default::default()
    };
    hub.send(t, text("go"), Some(mode("bypassPermissions")), false)
        .await
        .unwrap();
    fake.asked_to_wake().await;
    let token = fake.wakes().await;
    let mut ws = fresh_runner(&url, &token).await;
    let given = loop {
        let msg = heard(&mut ws).await;
        if let HubMsg::Prompt { spec, .. } = msg {
            break spec.settings.permission_mode;
        } else if let HubMsg::Request { id, .. } = msg {
            let change = corra_hub::hub::ThreadChange {
                settings: Some(mode("plan")),
                ..Default::default()
            };
            hub.change_thread(t, change).await.unwrap();
            set_up(&mut ws, id).await;
        }
    };
    assert_eq!(given.as_deref(), Some("plan"));
}

#[tokio::test]
async fn whoever_waits_on_a_thread_hears_when_it_is_stopped_before_it_started() {
    let dir = tempfile::tempdir().unwrap();
    let (_url, hub, fake, p) = serve(dir.path()).await;
    let m = asleep(&hub, &p).await;
    let worker = thread(&hub, &p, m).await;
    let manager = thread(&hub, &p, m).await;
    let follower = thread(&hub, &p, m).await;
    hub.wait_on(manager, vec![worker]).await.unwrap();
    hub.set_follower(worker, Some(follower)).await;
    for t in [manager, follower] {
        hub.set_thread_status(t, ThreadStatus::Starting)
            .await
            .unwrap();
    }
    hub.send(worker, text("go"), None, false).await.unwrap();
    fake.asked_to_wake().await;
    hub.interrupt(worker).await.unwrap();
    for t in [manager, follower] {
        crate::until(&hub, "word of the stop", || async {
            !hub.queued(t).await.is_empty()
        })
        .await;
    }
}

#[tokio::test]
async fn a_stop_that_cant_reach_a_running_turn_keeps_the_message_on_its_way() {
    let dir = tempfile::tempdir().unwrap();
    let (_url, hub, fake, p) = serve(dir.path()).await;
    let m = asleep(&hub, &p).await;
    let t = thread(&hub, &p, m).await;
    let started = Event::TurnStarted {
        turn: "open".into(),
        input: text("earlier"),
        settings: AgentSettings::default(),
        cause: None,
    };
    hub.append(t, None, now_ms(), started).await.unwrap();
    hub.send(t, text("keep me"), None, false).await.unwrap();
    fake.asked_to_wake().await;
    hub.interrupt(t).await.unwrap_err();
    let kept: Vec<_> = hub
        .deliveries()
        .await
        .into_iter()
        .map(|(_, d)| d.input)
        .collect();
    assert_eq!(kept, [text("keep me")], "a failed stop dropped the message");
}

#[tokio::test]
async fn a_message_taken_back_by_stop_raises_no_error_when_its_wake_fails_later() {
    let dir = tempfile::tempdir().unwrap();
    let (_url, hub, fake, p) = serve(dir.path()).await;
    let m = asleep(&hub, &p).await;
    let t = thread(&hub, &p, m).await;
    hub.send(t, text("oops"), None, false).await.unwrap();
    fake.asked_to_wake().await;
    let unsent = hub.interrupt(t).await.unwrap();
    assert_eq!(unsent.len(), 1);
    *fake.status.lock().unwrap() = ProviderStatus::Gone;
    fake.release.notify_one();
    until("the delivery ending", async || !hub.delivering(t).await).await;
    crate::all_quiet().await;
    assert_eq!(notices(&hub, t).await, Vec::<String>::new());
    assert_eq!(thread_status(&hub, t).await, ThreadStatus::Idle);
}

#[tokio::test]
async fn a_new_machine_is_waited_for_as_long_as_it_downloads_its_runner() {
    let dir = tempfile::tempdir().unwrap();
    let runner = dir.path().join("a-runner");
    std::fs::write(&runner, b"runner").unwrap();
    let mut env = crate::EnvGuard::lock().await;
    env.set("CORRA_RUNNER_BIN", &runner);
    let (url, hub, fake, p) = serve(dir.path()).await;
    let at = url.replace("ws://", "http://").replace("/runner", "");
    *fake.status.lock().unwrap() = ProviderStatus::Running;
    let token = new_token("cm");
    let m = machine(&hub, &p, MachineStatus::Creating, &token).await;
    let waiting = {
        let hub = hub.clone();
        tokio::spawn(async move {
            corra_hub::providers::await_runner(&hub, fake.as_ref(), m, "box-1").await
        })
    };
    let later = async |minutes: u64| {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(minutes * 60)).await;
        tokio::time::resume();
    };
    for _ in 0..3 {
        let sent = reqwest::Client::new()
            .get(format!("{at}/dist/runner"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(sent.bytes().await.unwrap(), "runner");
        later(4).await;
        assert!(!waiting.is_finished());
    }
    later(2).await;
    waiting.await.unwrap().unwrap_err();
}
