use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use corra_hub::db::{NewMachine, PhoneHolder};
use corra_hub::hub::{Hub, HubRef, NewProject};
use corra_hub::pricing;
use corra_hub::providers::{CreateRequest, Description, Provider, ProviderStatus};
use corra_proto::app::{AppCall, SettingChange, UsageFilter, UsageRange};
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest};
use corra_proto::*;
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Notify, mpsc, oneshot};

type Gate = (Arc<Notify>, Arc<Notify>);

#[derive(Default)]
struct Fake {
    hub: Mutex<Option<HubRef>>,
    calls: Arc<Mutex<Vec<String>>>,
    machines: Arc<Mutex<HashMap<String, MachineId>>>,
    made: Mutex<u64>,
    senders: Arc<Mutex<HashMap<MachineId, mpsc::UnboundedSender<HubMsg>>>>,
    uploads: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    create_gate: Mutex<Option<Gate>>,
    wake_gate: Mutex<Option<Gate>>,
    boot_gate: Arc<Mutex<Option<Gate>>>,
    fail_boot: Arc<AtomicBool>,
    fail_sleep: Arc<AtomicBool>,
    fail_wake: Arc<AtomicBool>,
    gone: Arc<AtomicBool>,
}

impl Fake {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the fake phone answers its own messages and ignores the rest"
    )]
    async fn attach(&self, machine: MachineId) {
        let hub = self.hub.lock().unwrap().clone().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        hub.attach_runner(machine, tx.clone(), Default::default())
            .await;
        self.senders.lock().unwrap().insert(machine, tx);
        hub.db()
            .move_machine(machine, MachineStatus::Connected)
            .await
            .unwrap();
        let calls = self.calls.clone();
        let uploads = self.uploads.clone();
        let boot_gate = self.boot_gate.clone();
        let fail_boot = self.fail_boot.clone();
        let base = hub.providers().hub_url.clone();
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                match msg {
                    HubMsg::Request {
                        id,
                        body: RunnerRequest::Phone { action },
                    } => {
                        let failed =
                            matches!(&action, PhoneOp::Boot) && fail_boot.load(Ordering::Relaxed);
                        calls.lock().unwrap().push(format!("phone {action:?}"));
                        let gate = if matches!(&action, PhoneOp::Boot) {
                            boot_gate.lock().unwrap().take()
                        } else {
                            None
                        };
                        if let Some((started, release)) = gate {
                            started.notify_one();
                            release.notified().await;
                        }
                        if failed {
                            hub.resolve_pending(
                                machine,
                                id,
                                Err("Android didn't finish booting".into()),
                            );
                        } else {
                            hub.resolve_pending(machine, id, Ok(json!({})));
                        }
                    }
                    HubMsg::Request {
                        id,
                        body:
                            RunnerRequest::ReceiveUpload {
                                transfer,
                                thread,
                                name,
                            },
                    } => {
                        let token = hub
                            .secrets()
                            .get(&corra_hub::keys::machine_token(machine))
                            .await
                            .unwrap()
                            .unwrap();
                        let got = reqwest::Client::new()
                            .get(format!("{base}/runner/upload/{transfer}"))
                            .bearer_auth(&token)
                            .send()
                            .await
                            .unwrap()
                            .error_for_status()
                            .unwrap()
                            .bytes()
                            .await
                            .unwrap();
                        uploads.lock().unwrap().insert(name.clone(), got.to_vec());
                        hub.resolve_pending(
                            machine,
                            id,
                            Ok(json!({
                                "name": name,
                                "path": format!("/uploads/{thread}/{name}"),
                                "size": got.len(),
                            })),
                        );
                    }
                    HubMsg::TunnelOpen { id, port } => calls
                        .lock()
                        .unwrap()
                        .push(format!("tunnel open {id} {port}")),
                    HubMsg::TunnelData { id, data } => calls
                        .lock()
                        .unwrap()
                        .push(format!("tunnel data {id} {data}")),
                    HubMsg::TunnelClose { id } => {
                        calls.lock().unwrap().push(format!("tunnel close {id}"))
                    }
                    HubMsg::PhoneStop => calls.lock().unwrap().push("phone stop".into()),
                    _ => {}
                }
            }
        });
    }
}

#[async_trait]
impl Provider for Fake {
    fn name(&self) -> &'static str {
        "agent37"
    }

    fn describe(&self) -> Description {
        Description {
            label: "Agent37",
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
        true
    }

    async fn create(&self, _hub: &Hub, req: CreateRequest) -> Result<String> {
        let gate = self.create_gate.lock().unwrap().take();
        if let Some((started, release)) = gate {
            started.notify_one();
            release.notified().await;
        }
        let reference = {
            let mut made = self.made.lock().unwrap();
            *made += 1;
            format!("agent37-{}", *made)
        };
        self.calls.lock().unwrap().push(format!(
            "create {} {} {}",
            req.kind, req.size.cpu, req.size.memory_gb
        ));
        self.machines
            .lock()
            .unwrap()
            .insert(reference.clone(), req.machine);
        self.attach(req.machine).await;
        Ok(reference)
    }

    async fn sleep(&self, hub: &Hub, provider_ref: &str) -> Result<String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("sleep {provider_ref}"));
        if self.fail_sleep.load(Ordering::Relaxed) {
            anyhow::bail!("Agent37 refused to sleep");
        }
        if let Some(machine) = self.machines.lock().unwrap().get(provider_ref).copied() {
            hub.detach_runner(machine);
        }
        Ok(provider_ref.to_string())
    }

    async fn wake(&self, _hub: &Hub, sleep_ref: &str, req: CreateRequest) -> Result<String> {
        let gate = self.wake_gate.lock().unwrap().take();
        if let Some((started, release)) = gate {
            started.notify_one();
            release.notified().await;
        }
        self.calls.lock().unwrap().push(format!(
            "wake {sleep_ref} {} {}",
            req.size.cpu, req.size.memory_gb
        ));
        if self.fail_wake.load(Ordering::Relaxed) {
            anyhow::bail!("Agent37 couldn't start the instance");
        }
        self.machines
            .lock()
            .unwrap()
            .insert(sleep_ref.to_string(), req.machine);
        self.attach(req.machine).await;
        Ok(sleep_ref.to_string())
    }

    async fn destroy(&self, hub: &Hub, provider_ref: &str) -> Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("destroy {provider_ref}"));
        if let Some(machine) = self.machines.lock().unwrap().remove(provider_ref) {
            hub.detach_runner(machine);
        }
        Ok(())
    }

    async fn forget(&self, hub: &Hub, sleep_ref: &str) -> Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("forget {sleep_ref}"));
        if let Some(machine) = self.machines.lock().unwrap().remove(sleep_ref) {
            hub.detach_runner(machine);
        }
        Ok(())
    }

    async fn status(&self, _hub: &Hub, _provider_ref: &str) -> Result<ProviderStatus> {
        Ok(if self.gone.load(Ordering::Relaxed) {
            ProviderStatus::Gone
        } else {
            ProviderStatus::Running
        })
    }

    async fn running(&self, _hub: &Hub) -> Result<Vec<String>> {
        Ok(vec![])
    }
}

async fn add_caller(hub: &HubRef, project: ProjectId, title: &str) -> (MachineId, ThreadId) {
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: format!("laptop-{title}"),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: format!("hash-{title}"),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let now = now_ms();
    let thread = Thread {
        id: new_id(),
        project,
        title: title.into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Running,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: now,
        updated_at: now,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&thread).await.unwrap();
    (machine, thread.id)
}

pub(super) async fn end_turn(hub: &HubRef, thread: ThreadId) {
    hub.append(
        thread,
        None,
        now_ms(),
        Event::TurnCompleted {
            turn: "t1".into(),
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

pub(super) struct Fixture {
    _dir: tempfile::TempDir,
    pub(super) hub: HubRef,
    fake: Arc<Fake>,
    pub(super) base: String,
    pub(super) machine_a: MachineId,
    pub(super) thread_a: ThreadId,
    machine_b: MachineId,
    thread_b: ThreadId,
}

impl Fixture {
    pub(super) fn stops(&self) -> usize {
        self.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.as_str() == "phone stop")
            .count()
    }
}

pub(super) async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: base.clone(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub;
    let app = corra_hub::finish(built.router);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let fake = Arc::new(Fake::default());
    *fake.hub.lock().unwrap() = Some(hub.clone());
    hub.providers().add(fake.clone());
    let project = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some(EXISTING_PROVIDER.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(
        !corra_hub::tools::defs_for(&hub, &project)
            .await
            .iter()
            .any(|d| d.action.starts_with("phone."))
    );
    hub.change_setting(SettingChange::Phone(true))
        .await
        .unwrap();
    let (machine_a, thread_a) = add_caller(&hub, project.id, "thread Alpha").await;
    let (machine_b, thread_b) = add_caller(&hub, project.id, "thread Beta").await;
    Fixture {
        _dir: dir,
        hub,
        fake,
        base,
        machine_a,
        thread_a,
        machine_b,
        thread_b,
    }
}

pub(super) async fn machine_status(f: &Fixture, id: MachineId) -> MachineStatus {
    f.hub.db().machine(id).await.unwrap().unwrap().status
}

pub(super) async fn start_as(f: &Fixture, machine: MachineId, thread: ThreadId) -> MachineId {
    corra_hub::tools::call(&f.hub, machine, thread, "t1", "phone.start", json!({}))
        .await
        .unwrap();
    corra_hub::phone::status(&f.hub)
        .await
        .machine
        .expect("the phone machine exists")
}

#[tokio::test]
async fn the_phone_is_made_once_held_by_one_thread_and_released_at_turn_end() {
    let f = fixture().await;
    let project = f
        .hub
        .db()
        .thread(f.thread_a)
        .await
        .unwrap()
        .unwrap()
        .project;
    let project = f.hub.db().project(project).await.unwrap().unwrap();
    let defs: Vec<String> = corra_hub::tools::defs_for(&f.hub, &project)
        .await
        .into_iter()
        .map(|d| d.action)
        .collect();
    for want in [
        "phone.start",
        "phone.stop",
        "phone.screenshot",
        "phone.ui",
        "phone.tap",
        "phone.swipe",
        "phone.type",
        "phone.key",
        "phone.install",
        "phone.forward",
    ] {
        assert!(defs.iter().any(|d| d == want), "missing {want}");
    }
    assert!(!defs.iter().any(|d| d == "phone.shell"));

    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    let machine = f.hub.db().machine(phone_id).await.unwrap().unwrap();
    assert_eq!(machine.provider, "agent37");
    assert_eq!(machine.kind.as_deref(), Some("android"));
    assert_eq!(machine.size, "4x8");
    assert_eq!(
        *f.fake.calls.lock().unwrap(),
        ["create android 4 8".to_string(), "phone Boot".to_string()]
    );
    assert_eq!(
        corra_hub::phone::status(&f.hub).await.holder,
        Some(f.thread_a)
    );

    for action in ["phone.start", "phone.screenshot", "phone.stop"] {
        let refused =
            corra_hub::tools::call(&f.hub, f.machine_b, f.thread_b, "t1", action, json!({}))
                .await
                .unwrap_err()
                .to_string();
        assert!(
            refused.contains("thread Alpha") && refused.contains(&f.thread_a.to_string()),
            "{action}: {refused}"
        );
    }

    end_turn(&f.hub, f.thread_a).await;
    assert_eq!(corra_hub::phone::status(&f.hub).await.holder, None);
    start_as(&f, f.machine_b, f.thread_b).await;
    assert_eq!(
        corra_hub::phone::status(&f.hub).await.holder,
        Some(f.thread_b)
    );
    end_turn(&f.hub, f.thread_b).await;
    assert_eq!(corra_hub::phone::status(&f.hub).await.holder, None);
}

#[tokio::test]
async fn the_phone_sleeps_after_the_configured_idle_time() {
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    let idle: SettingChange = serde_json::from_value(json!({ "idle_minutes": 5 })).unwrap();
    f.hub.change_setting(idle).await.unwrap();
    f.hub.touch_machine_at(phone_id, now_ms() - 4 * 60 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Connected);
    assert!(
        !f.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("sleep "))
    );
    f.hub.touch_machine_at(phone_id, now_ms() - 6 * 60 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
    assert!(
        f.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("sleep "))
    );
}

#[tokio::test]
async fn the_phone_sleeps_when_idle_wakes_for_the_panel_and_is_deleted_when_off() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;

    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
    assert!(
        f.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("sleep "))
    );

    let opened = corra_hub::calls::exec_call(&f.hub, AppCall::PhoneOpen)
        .await
        .unwrap();
    assert_eq!(opened["machine"], json!(phone_id));
    let hub = f.hub.clone();
    crate::until(&f.hub, "the phone waking for its panel", move || {
        let hub = hub.clone();
        async move {
            hub.db()
                .machine(phone_id)
                .await
                .ok()
                .flatten()
                .is_some_and(|m| {
                    m.status == MachineStatus::Connected && hub.runner_connected(phone_id)
                })
        }
    })
    .await;
    assert!(
        f.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("wake "))
    );
    corra_hub::calls::exec_call(&f.hub, AppCall::PhoneClose)
        .await
        .unwrap();

    f.hub
        .change_setting(SettingChange::PhoneSize("4x16".into()))
        .await
        .unwrap();
    assert_eq!(
        start_as(&f, f.machine_a, f.thread_a).await,
        phone_id,
        "a new size replaced the phone and its apps"
    );
    end_turn(&f.hub, f.thread_a).await;
    corra_hub::phone::down(&f.hub).await.unwrap();
    assert_eq!(start_as(&f, f.machine_a, f.thread_a).await, phone_id);
    assert_eq!(
        f.hub.db().machine(phone_id).await.unwrap().unwrap().size,
        "4x16"
    );
    assert!(
        f.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c == "wake agent37-1 4 16")
    );
    end_turn(&f.hub, f.thread_a).await;
    let taken = corra_hub::calls::exec_call(&f.hub, AppCall::PhoneTakeOver)
        .await
        .unwrap();
    assert_eq!(taken["user"], json!(true));
    let refused = corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t2",
        "phone.screenshot",
        json!({}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(refused.contains("Phone panel"), "{refused}");
    corra_hub::calls::exec_call(&f.hub, AppCall::PhoneTakeOver)
        .await
        .unwrap();

    f.hub
        .change_setting(SettingChange::Phone(false))
        .await
        .unwrap();
    assert!(corra_hub::phone::status(&f.hub).await.machine.is_none());
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Destroyed);
    assert!(!f.hub.runner_attached(phone_id));
    assert!(
        f.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("destroy "))
    );
}

#[tokio::test]
async fn the_phone_installs_an_apk_transferred_from_the_callers_machine() {
    let f = fixture().await;
    let token = corra_hub::hub::new_token("cm");
    f.hub
        .db()
        .set_machine_token(f.machine_a, &corra_hub::hub::hash_token(&token))
        .await
        .unwrap();
    let (tx_a, mut rx_a) = mpsc::unbounded_channel();
    f.hub
        .attach_runner(f.machine_a, tx_a, Default::default())
        .await;
    let payload = b"fake apk bytes".to_vec();
    let base = f.base.clone();
    let hub = f.hub.clone();
    let machine_a = f.machine_a;
    let sent = payload.clone();
    let source = tokio::spawn(async move {
        let Some(HubMsg::Request {
            id,
            body: RunnerRequest::StreamFile { transfer, path },
        }) = rx_a.recv().await
        else {
            panic!("expected StreamFile");
        };
        assert_eq!(path, "~/app.apk");
        hub.resolve_pending(machine_a, id, Ok(json!({ "ok": true })));
        let put = reqwest::Client::new()
            .put(format!("{base}/runner/download/{transfer}"))
            .bearer_auth(&token)
            .header("content-type", "application/vnd.android.package-archive")
            .header("x-corra-filename", "app.apk")
            .body(sent)
            .send()
            .await
            .unwrap();
        assert_eq!(put.status(), 204);
    });
    let out = corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t1",
        "phone.install",
        json!({ "paths": ["app.apk"] }),
    )
    .await
    .unwrap();
    source.await.unwrap();
    assert_eq!(out, json!({}));
    assert_eq!(
        f.fake.uploads.lock().unwrap().get("app.apk").unwrap(),
        &payload
    );
    let calls = f.fake.calls.lock().unwrap();
    assert!(
        calls.iter().any(|c| c.contains("phone Install")
            && c.contains(&format!("/uploads/{}/app.apk", f.thread_a))),
        "{calls:?}"
    );
}

#[tokio::test]
async fn turning_the_phone_off_while_a_start_waits_cancels_that_start() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *f.fake.create_gate.lock().unwrap() = Some((started.clone(), release.clone()));
    let first = {
        let hub = f.hub.clone();
        let (machine, thread) = (f.machine_a, f.thread_a);
        tokio::spawn(async move {
            corra_hub::tools::call(&hub, machine, thread, "t1", "phone.start", json!({})).await
        })
    };
    started.notified().await;
    let mut second = Box::pin(corra_hub::phone::up(&f.hub));
    let waker = futures_util::task::noop_waker();
    let mut cx = std::task::Context::from_waker(&waker);
    assert!(
        std::future::Future::poll(second.as_mut(), &mut cx).is_pending(),
        "the second start didn't wait for the first"
    );
    let hub = f.hub.clone();
    let off = tokio::spawn(async move { hub.change_setting(SettingChange::Phone(false)).await });
    let watch = f.hub.clone();
    crate::until(&f.hub, "the phone setting to turn off", move || {
        let watch = watch.clone();
        async move { !watch.settings().phone }
    })
    .await;
    off.await.unwrap().unwrap();
    release.notify_one();
    assert!(first.await.unwrap().is_err());
    assert!(second.await.is_err());
    assert!(corra_hub::phone::status(&f.hub).await.machine.is_none());
    assert!(
        !f.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.contains("phone Boot")),
        "the cancelled start still booted the phone"
    );
    assert!(
        !f.hub
            .db()
            .machines()
            .await
            .unwrap()
            .iter()
            .any(|m| m.kind.as_deref() == Some("android") && m.status != MachineStatus::Destroyed),
        "turning the phone off left a phone machine behind"
    );
}

#[tokio::test]
async fn a_creating_phone_machine_with_a_provider_ref_waits_instead_of_creating_again() {
    let f = fixture().await;
    let machine = f
        .hub
        .db()
        .insert_machine(NewMachine {
            name: "corra-phone-recovering".into(),
            provider: "agent37".into(),
            project: None,
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "recovering-phone".into(),
            provider_ref: Some("agent37-existing".into()),
            status: MachineStatus::Creating,
            kind: Some("android".into()),
        })
        .await
        .unwrap();
    let task = tokio::spawn({
        let hub = f.hub.clone();
        let machine = machine.clone();
        async move { hub.providers().start_machine(&hub, &machine).await }
    });
    loop {
        if task.is_finished() {
            break;
        }
        if f.hub.providers().is_starting(machine.id) {
            let (tx, _rx) = mpsc::unbounded_channel();
            f.hub
                .attach_runner(machine.id, tx, Default::default())
                .await;
            break;
        }
        tokio::task::yield_now().await;
    }
    let id = task.await.unwrap().unwrap();
    assert_eq!(id, machine.id);
    assert!(
        f.fake.calls.lock().unwrap().is_empty(),
        "a creating machine was created again: {:?}",
        f.fake.calls.lock().unwrap()
    );
}

#[tokio::test]
async fn a_wake_that_fails_on_a_gone_phone_replaces_it() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let old = start_as(&f, f.machine_a, f.thread_a).await;
    corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t1",
        "phone.stop",
        json!({}),
    )
    .await
    .unwrap();
    f.fake.fail_wake.store(true, Ordering::Relaxed);
    f.fake.gone.store(true, Ordering::Relaxed);
    let answer = corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t2",
        "phone.start",
        json!({}),
    )
    .await
    .expect("the dead phone should have been replaced");
    assert_eq!(answer, json!("The phone is ready."));
    let new = corra_hub::phone::status(&f.hub)
        .await
        .machine
        .expect("a new phone machine exists");
    assert_ne!(new, old);
    assert_eq!(
        f.hub.db().machine(old).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    assert_eq!(
        f.hub.db().machine(new).await.unwrap().unwrap().status,
        MachineStatus::Connected
    );
}

#[tokio::test]
async fn a_held_phone_never_sleeps_and_its_turn_end_starts_the_idle_clock() {
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the phone slept while its holder still had a turn open"
    );
    assert!(
        !f.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("sleep "))
    );
    end_turn(&f.hub, f.thread_a).await;
    assert_eq!(corra_hub::phone::status(&f.hub).await.holder, None);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the idle clock didn't start when the holder's turn ended"
    );
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
}

#[tokio::test]
async fn a_sweep_that_sees_the_turn_end_first_starts_the_idle_clock() {
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    f.hub
        .set_thread_status(f.thread_a, ThreadStatus::Idle)
        .await
        .unwrap();
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(corra_hub::phone::status(&f.hub).await.holder, None);
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the phone slept the moment its holder's turn ended"
    );
}

#[tokio::test]
async fn panel_pictures_do_not_keep_the_phone_awake_or_wake_it() {
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    let phone_tx = f
        .fake
        .senders
        .lock()
        .unwrap()
        .get(&phone_id)
        .cloned()
        .unwrap();
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::phone::panel_action(&f.hub, PhoneOp::Shot)
        .await
        .unwrap();
    f.hub
        .from_runner(
            phone_id,
            &phone_tx,
            RunnerMsg::PhoneVideo {
                width: 100,
                height: 200,
            },
        )
        .await
        .unwrap();
    f.hub
        .from_runner(
            phone_id,
            &phone_tx,
            RunnerMsg::PhoneFrame {
                data: "Z29vZA==".into(),
                config: true,
                key: true,
            },
        )
        .await
        .unwrap();
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
    f.hub
        .from_runner(
            phone_id,
            &phone_tx,
            RunnerMsg::PhoneFrame {
                data: "Z29vZA==".into(),
                config: false,
                key: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
    let err = corra_hub::phone::panel_action(&f.hub, PhoneOp::Shot)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("asleep"), "{err}");
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
}

#[tokio::test]
async fn panel_input_counts_as_activity_but_pictures_dont() {
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::phone::panel_action(&f.hub, PhoneOp::Tap { x: 10, y: 20 })
        .await
        .unwrap();
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Connected);
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::phone::panel_input(
        &f.hub,
        PhoneInput::Text {
            text: "hello".into(),
        },
    )
    .await
    .unwrap();
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Connected);
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::phone::panel_action(&f.hub, PhoneOp::Shot)
        .await
        .unwrap();
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
}

#[tokio::test]
async fn a_phone_that_fails_to_boot_is_replaced_on_the_next_start() {
    let f = fixture().await;
    f.fake.fail_boot.store(true, Ordering::Relaxed);
    let err = corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t1",
        "phone.start",
        json!({}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("booting"), "{err}");
    assert!(corra_hub::phone::status(&f.hub).await.machine.is_none());
    assert!(
        !f.hub
            .db()
            .machines()
            .await
            .unwrap()
            .iter()
            .any(|m| m.kind.as_deref() == Some("android") && m.status != MachineStatus::Destroyed)
    );
    f.fake.fail_boot.store(false, Ordering::Relaxed);
    corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t2",
        "phone.start",
        json!({}),
    )
    .await
    .unwrap();
    assert!(corra_hub::phone::status(&f.hub).await.machine.is_some());
}

#[tokio::test(start_paused = true)]
async fn a_phone_that_boots_after_the_old_timeout_is_not_deleted() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *f.fake.boot_gate.lock().unwrap() = Some((started.clone(), release.clone()));
    let hub = f.hub.clone();
    let (machine, thread) = (f.machine_a, f.thread_a);
    let start = tokio::spawn(async move {
        corra_hub::tools::call(&hub, machine, thread, "t1", "phone.start", json!({})).await
    });
    started.notified().await;
    tokio::time::advance(Duration::from_secs(650)).await;
    release.notify_one();
    let answer = start.await.unwrap().unwrap();
    assert_eq!(answer, json!("The phone is ready."));
    let phone = corra_hub::phone::status(&f.hub)
        .await
        .machine
        .expect("the booted phone wasn't deleted");
    assert_eq!(machine_status(&f, phone).await, MachineStatus::Connected);
}

#[tokio::test]
async fn a_stale_phone_holder_is_replaced_atomically() {
    let f = fixture().await;
    f.hub.db().claim_phone(f.thread_a).await.unwrap().unwrap();
    assert!(!f.hub.db().release_stale_phone(f.thread_a).await.unwrap());
    assert_eq!(
        f.hub.db().phone_holder().await.unwrap(),
        (Some(f.thread_a), false)
    );
    let refused = f.hub.db().claim_phone(f.thread_b).await.unwrap();
    assert!(
        matches!(refused, Err(PhoneHolder::Thread(h)) if h == f.thread_a),
        "{refused:?}"
    );
    f.hub
        .set_thread_status(f.thread_a, ThreadStatus::Idle)
        .await
        .unwrap();
    f.hub.db().claim_phone(f.thread_b).await.unwrap().unwrap();
    assert_eq!(
        f.hub.db().phone_holder().await.unwrap(),
        (Some(f.thread_b), false)
    );
}

#[tokio::test]
async fn a_failed_stop_reports_the_error_and_keeps_the_holder() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    f.fake.fail_sleep.store(true, Ordering::Relaxed);
    let err = corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t1",
        "phone.stop",
        json!({}),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("refused to sleep"), "{err}");
    let status = corra_hub::phone::status(&f.hub).await;
    assert_eq!(status.holder, Some(f.thread_a));
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Connected);
    f.fake.fail_sleep.store(false, Ordering::Relaxed);
    corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t2",
        "phone.stop",
        json!({}),
    )
    .await
    .unwrap();
    assert_eq!(corra_hub::phone::status(&f.hub).await.holder, None);
}

#[tokio::test]
async fn phone_install_refuses_files_that_are_not_apks() {
    let f = fixture().await;
    let err = corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t1",
        "phone.install",
        json!({ "paths": ["notes.txt"] }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains(".apk"), "{err}");
}

async fn put_download(
    base: &str,
    token: &str,
    transfer: &str,
    content_type: &str,
    filename: &str,
    content_length: u64,
    body: &[u8],
) -> tokio::net::TcpStream {
    let addr = base.strip_prefix("http://").unwrap();
    let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
    let head = format!(
        "PUT /runner/download/{transfer} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: {content_type}\r\nContent-Length: {content_length}\r\nx-corra-filename: {filename}\r\nConnection: close\r\n\r\n"
    );
    sock.write_all(head.as_bytes()).await.unwrap();
    sock.write_all(body).await.unwrap();
    sock
}

#[tokio::test]
async fn phone_install_rejects_an_oversized_apk() {
    let f = fixture().await;
    let token = corra_hub::hub::new_token("cm");
    f.hub
        .db()
        .set_machine_token(f.machine_a, &corra_hub::hub::hash_token(&token))
        .await
        .unwrap();
    let (tx_a, mut rx_a) = mpsc::unbounded_channel();
    f.hub
        .attach_runner(f.machine_a, tx_a, Default::default())
        .await;
    let base = f.base.clone();
    let hub = f.hub.clone();
    let machine_a = f.machine_a;
    let (written, written_rx) = oneshot::channel();
    let (done, done_rx) = oneshot::channel();
    let source = tokio::spawn(async move {
        let Some(HubMsg::Request {
            id,
            body: RunnerRequest::StreamFile { transfer, .. },
        }) = rx_a.recv().await
        else {
            panic!("expected StreamFile");
        };
        hub.resolve_pending(machine_a, id, Ok(json!({ "ok": true })));
        let sock = put_download(
            &base,
            &token,
            &transfer,
            "application/vnd.android.package-archive",
            "app.apk",
            500 * 1024 * 1024 + 1,
            &[],
        )
        .await;
        written.send(()).unwrap();
        done_rx.await.ok();
        drop(sock);
    });
    let err = corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t1",
        "phone.install",
        json!({ "paths": ["app.apk"] }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("over 500 MB"), "{err}");
    written_rx.await.unwrap();
    done.send(()).unwrap();
    source.await.unwrap();
}

#[tokio::test]
async fn phone_install_rejects_a_zipped_folder_named_apk() {
    let f = fixture().await;
    let token = corra_hub::hub::new_token("cm");
    f.hub
        .db()
        .set_machine_token(f.machine_a, &corra_hub::hub::hash_token(&token))
        .await
        .unwrap();
    let (tx_a, mut rx_a) = mpsc::unbounded_channel();
    f.hub
        .attach_runner(f.machine_a, tx_a, Default::default())
        .await;
    let base = f.base.clone();
    let hub = f.hub.clone();
    let machine_a = f.machine_a;
    let (written, written_rx) = oneshot::channel();
    let (done, done_rx) = oneshot::channel();
    let source = tokio::spawn(async move {
        let Some(HubMsg::Request {
            id,
            body: RunnerRequest::StreamFile { transfer, .. },
        }) = rx_a.recv().await
        else {
            panic!("expected StreamFile");
        };
        hub.resolve_pending(machine_a, id, Ok(json!({ "ok": true })));
        let sock = put_download(
            &base,
            &token,
            &transfer,
            "application/zip",
            "app.apk.zip",
            0,
            &[],
        )
        .await;
        written.send(()).unwrap();
        done_rx.await.ok();
        drop(sock);
    });
    let err = corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t1",
        "phone.install",
        json!({ "paths": ["app.apk"] }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("regular .apk file"), "{err}");
    written_rx.await.unwrap();
    done.send(()).unwrap();
    source.await.unwrap();
}

struct Forwarded {
    phone_id: MachineId,
    phone_tx: mpsc::UnboundedSender<HubMsg>,
    caller_conn: u64,
    caller_tx: mpsc::UnboundedSender<HubMsg>,
    caller_rx: mpsc::UnboundedReceiver<HubMsg>,
    id: String,
    port: u16,
}

async fn forwarded(f: &Fixture, port: u16) -> Forwarded {
    let phone_id = start_as(f, f.machine_a, f.thread_a).await;
    let (caller_tx, mut caller_rx) = mpsc::unbounded_channel();
    let caller_conn = f
        .hub
        .attach_runner(f.machine_a, caller_tx.clone(), Default::default())
        .await;
    let answer = corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t1",
        "phone.forward",
        json!({ "port": port }),
    )
    .await
    .unwrap();
    assert!(answer.as_str().unwrap().contains(&port.to_string()));
    assert!(
        f.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c == &format!("phone Forward {{ port: {port} }}"))
    );
    let phone_tx = f
        .fake
        .senders
        .lock()
        .unwrap()
        .get(&phone_id)
        .cloned()
        .unwrap();
    let id = corra_proto::new_id().simple().to_string();
    f.hub
        .from_runner(
            phone_id,
            &phone_tx,
            RunnerMsg::TunnelOpen {
                id: id.clone(),
                port,
            },
        )
        .await
        .unwrap();
    let Some(HubMsg::TunnelOpen {
        id: got,
        port: got_port,
    }) = caller_rx.recv().await
    else {
        panic!("expected TunnelOpen");
    };
    assert_eq!((got.as_str(), got_port), (id.as_str(), port));
    Forwarded {
        phone_id,
        phone_tx,
        caller_conn,
        caller_tx,
        caller_rx,
        id,
        port,
    }
}

pub(super) static TUNNELS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn flush_phone(f: &Fixture, phone_id: MachineId) {
    f.hub
        .runner_request(
            phone_id,
            RunnerRequest::Phone {
                action: PhoneOp::Boot,
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn the_phone_forwards_ports_through_tunnels() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let mut tunnel = forwarded(&f, 38471).await;
    f.hub
        .from_runner(
            tunnel.phone_id,
            &tunnel.phone_tx,
            RunnerMsg::TunnelData {
                id: tunnel.id.clone(),
                data: "aGk=".into(),
            },
        )
        .await
        .unwrap();
    let Some(HubMsg::TunnelData { id, data }) = tunnel.caller_rx.recv().await else {
        panic!("expected TunnelData");
    };
    assert_eq!((id.as_str(), data.as_str()), (tunnel.id.as_str(), "aGk="));
    f.hub
        .from_runner(
            f.machine_a,
            &tunnel.caller_tx,
            RunnerMsg::TunnelData {
                id: tunnel.id.clone(),
                data: "b2s=".into(),
            },
        )
        .await
        .unwrap();
    flush_phone(&f, tunnel.phone_id).await;
    let want = format!("tunnel data {} b2s=", tunnel.id);
    assert!(
        f.fake.calls.lock().unwrap().iter().any(|c| c == &want),
        "the tunnel data didn't reach the phone"
    );
    f.hub
        .from_runner(
            f.machine_a,
            &tunnel.caller_tx,
            RunnerMsg::TunnelClose {
                id: tunnel.id.clone(),
            },
        )
        .await
        .unwrap();
    flush_phone(&f, tunnel.phone_id).await;
    let want = format!("tunnel close {}", tunnel.id);
    assert!(
        f.fake.calls.lock().unwrap().iter().any(|c| c == &want),
        "the tunnel didn't close"
    );
}

#[tokio::test]
async fn the_phone_drops_forwarded_ports_when_it_sleeps() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let mut tunnel = forwarded(&f, 38472).await;
    corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t1",
        "phone.stop",
        json!({}),
    )
    .await
    .unwrap();
    let closed = tokio::time::timeout(Duration::from_secs(2), tunnel.caller_rx.recv())
        .await
        .expect("the caller didn't hear the tunnel close")
        .expect("the caller's channel closed");
    assert!(
        matches!(&closed, HubMsg::TunnelClose { id } if id == &tunnel.id),
        "{closed:?}"
    );
    f.hub
        .attach_runner(tunnel.phone_id, tunnel.phone_tx.clone(), Default::default())
        .await;
    let again = corra_proto::new_id().simple().to_string();
    f.hub
        .from_runner(
            tunnel.phone_id,
            &tunnel.phone_tx,
            RunnerMsg::TunnelOpen {
                id: again.clone(),
                port: tunnel.port,
            },
        )
        .await
        .unwrap();
    flush_phone(&f, tunnel.phone_id).await;
    let want = format!("tunnel close {again}");
    assert!(
        f.fake.calls.lock().unwrap().iter().any(|c| c == &want),
        "the forwarded port stayed open after the phone slept"
    );
}

async fn caller_msg(rx: &mut mpsc::UnboundedReceiver<HubMsg>, what: &str) -> HubMsg {
    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap_or_else(|_| panic!("{what}"))
        .expect("the caller's channel closed")
}

#[tokio::test]
async fn reforwarding_a_port_closes_the_old_tunnel_and_releasing_the_phone_closes_its_forward() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let mut tunnel = forwarded(&f, 38473).await;
    corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t1",
        "phone.forward",
        json!({ "port": tunnel.port }),
    )
    .await
    .unwrap();
    let closed = caller_msg(&mut tunnel.caller_rx, "the old tunnel didn't close").await;
    assert!(
        matches!(&closed, HubMsg::TunnelClose { id } if id == &tunnel.id),
        "{closed:?}"
    );
    let second = corra_proto::new_id().simple().to_string();
    f.hub
        .from_runner(
            tunnel.phone_id,
            &tunnel.phone_tx,
            RunnerMsg::TunnelOpen {
                id: second.clone(),
                port: tunnel.port,
            },
        )
        .await
        .unwrap();
    let opened = caller_msg(&mut tunnel.caller_rx, "the new tunnel didn't open").await;
    assert!(
        matches!(&opened, HubMsg::TunnelOpen { id, .. } if id == &second),
        "{opened:?}"
    );
    end_turn(&f.hub, f.thread_a).await;
    let closed = caller_msg(&mut tunnel.caller_rx, "the thread's tunnel didn't close").await;
    assert!(
        matches!(&closed, HubMsg::TunnelClose { id } if id == &second),
        "{closed:?}"
    );
    let third = corra_proto::new_id().simple().to_string();
    f.hub
        .from_runner(
            tunnel.phone_id,
            &tunnel.phone_tx,
            RunnerMsg::TunnelOpen {
                id: third.clone(),
                port: tunnel.port,
            },
        )
        .await
        .unwrap();
    flush_phone(&f, tunnel.phone_id).await;
    assert!(
        tunnel.caller_rx.try_recv().is_err(),
        "the released thread's forward opened another tunnel"
    );
    let want = format!("tunnel close {third}");
    assert!(
        f.fake.calls.lock().unwrap().iter().any(|c| c == &want),
        "the phone wasn't told its forward was gone"
    );
}

#[tokio::test]
async fn a_failed_send_closes_the_tunnel_at_the_sender() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let tunnel = forwarded(&f, 38474).await;
    f.hub.detach_runner(f.machine_a);
    f.hub
        .from_runner(
            tunnel.phone_id,
            &tunnel.phone_tx,
            RunnerMsg::TunnelData {
                id: tunnel.id.clone(),
                data: "aGk=".into(),
            },
        )
        .await
        .unwrap();
    flush_phone(&f, tunnel.phone_id).await;
    let want = format!("tunnel close {}", tunnel.id);
    assert!(
        f.fake.calls.lock().unwrap().iter().any(|c| c == &want),
        "the sender wasn't told that its tunnel peer was gone"
    );
}

#[tokio::test]
async fn a_disconnected_runner_closes_its_tunnels() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let mut tunnel = forwarded(&f, 38475).await;
    f.hub
        .runner_gone(f.machine_a, tunnel.caller_conn, None)
        .await;
    let closed = caller_msg(&mut tunnel.caller_rx, "the tunnel wasn't closed").await;
    assert!(
        matches!(&closed, HubMsg::TunnelClose { id } if id == &tunnel.id),
        "{closed:?}"
    );
    flush_phone(&f, tunnel.phone_id).await;
    let want = format!("tunnel close {}", tunnel.id);
    assert!(
        f.fake.calls.lock().unwrap().iter().any(|c| c == &want),
        "the phone wasn't told that the machine it forwarded to disconnected"
    );
}

#[tokio::test]
async fn a_stale_runner_gone_does_not_close_the_new_connections_tunnels() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let tunnel = forwarded(&f, 38476).await;
    let old_conn = tunnel.caller_conn;
    let (new_tx, mut new_rx) = mpsc::unbounded_channel();
    f.hub
        .attach_runner(f.machine_a, new_tx, Default::default())
        .await;
    f.hub.runner_gone(f.machine_a, old_conn, None).await;
    f.hub
        .from_runner(
            tunnel.phone_id,
            &tunnel.phone_tx,
            RunnerMsg::TunnelData {
                id: tunnel.id.clone(),
                data: "aGk=".into(),
            },
        )
        .await
        .unwrap();
    let HubMsg::TunnelData { id, data } = caller_msg(&mut new_rx, "the tunnel data").await else {
        panic!("expected TunnelData");
    };
    assert_eq!((id.as_str(), data.as_str()), (tunnel.id.as_str(), "aGk="));
}

#[tokio::test]
async fn the_phone_is_priced_and_shown_under_its_own_name_in_usage_spend() {
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    let phone = f.hub.db().machine(phone_id).await.unwrap().unwrap();
    assert_eq!(phone.project, None);
    assert_eq!(phone.provider, "agent37");
    assert_eq!(phone.kind.as_deref(), Some("android"));
    assert_eq!(phone.size, "4x8");
    assert!(phone.name.starts_with("corra-phone-"), "{}", phone.name);
    let start = 1_800_000_000_000i64;
    let hour = 3_600_000i64;
    let c = rusqlite::Connection::open(f._dir.path().join("corra.db")).unwrap();
    let changed = c
        .execute(
            "UPDATE machine_usage SET start_at = ?2, end_at = ?3 WHERE machine = ?1 AND state = 'awake' AND end_at IS NULL",
            rusqlite::params![phone_id.to_string(), start, start + hour],
        )
        .unwrap();
    assert_eq!(changed, 1);
    let report = f
        .hub
        .db()
        .usage_report(
            UsageRange::All,
            UsageFilter::default(),
            None,
            Some("UTC".into()),
            start + 2 * hour,
        )
        .await
        .unwrap();
    assert_eq!(report.machines.len(), 1, "{:?}", report.machines);
    let row = &report.machines[0];
    assert_eq!(row.machine, phone_id);
    assert_eq!(row.name, phone.name);
    assert_eq!(row.project, None);
    assert_eq!(row.provider, "agent37");
    assert_eq!(row.provider_label, "Agent37");
    assert_eq!(row.kind.as_deref(), Some("android"));
    assert_eq!(row.size, "4x8");
    assert_eq!(row.awake_ms, hour as u64);
    assert_eq!(row.asleep_ms, 0);
    let compute = (4.0 * pricing::AGENT37_CPU.usd + 8.0 * pricing::AGENT37_MEMORY.usd)
        * pricing::AGENT37_VM_COMPUTE.factor;
    let disk = 20.0 * pricing::AGENT37_DISK.usd;
    let expected = (compute + disk) * (60.0 / pricing::AGENT37_MINUTES_PER_MONTH);
    assert!(
        (row.usd - expected).abs() < 1e-12,
        "{} vs {expected}",
        row.usd
    );
}

#[tokio::test]
async fn stopping_the_phone_waits_for_an_in_progress_start_and_cancels_its_boot() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *f.fake.create_gate.lock().unwrap() = Some((started.clone(), release.clone()));
    corra_hub::phone::panel_open(&f.hub).await;
    started.notified().await;
    let hub = f.hub.clone();
    let stopping = tokio::spawn(async move { corra_hub::phone::down(&hub).await });
    for _ in 0..1000 {
        if stopping.is_finished() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        !stopping.is_finished(),
        "the stop ran while the phone was still starting"
    );
    release.notify_one();
    stopping.await.unwrap().unwrap();
    assert!(corra_hub::phone::status(&f.hub).await.machine.is_none());
    assert!(
        !f.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.contains("phone Boot")),
        "the stopped start still booted the phone"
    );
    assert!(
        !f.hub
            .db()
            .machines()
            .await
            .unwrap()
            .iter()
            .any(|m| m.kind.as_deref() == Some("android") && m.status != MachineStatus::Destroyed)
    );
}

#[tokio::test]
async fn stopping_the_phone_while_it_wakes_keeps_its_apps() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    corra_hub::phone::down(&f.hub).await.unwrap();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *f.fake.wake_gate.lock().unwrap() = Some((started.clone(), release.clone()));
    corra_hub::phone::panel_open(&f.hub).await;
    started.notified().await;
    let hub = f.hub.clone();
    let stopping = tokio::spawn(async move { corra_hub::phone::down(&hub).await });
    for _ in 0..1000 {
        if stopping.is_finished() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(!stopping.is_finished(), "the stop ran during the wake");
    release.notify_one();
    stopping.await.unwrap().unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
}

#[tokio::test]
async fn panel_open_wake_does_not_outlive_a_stop() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *f.fake.create_gate.lock().unwrap() = Some((started.clone(), release.clone()));
    corra_hub::phone::panel_open(&f.hub).await;
    corra_hub::phone::down(&f.hub).await.unwrap();
    for _ in 0..1000 {
        if f.fake.create_gate.lock().unwrap().is_none() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        f.fake.create_gate.lock().unwrap().is_some(),
        "the panel's wake reached the provider after stop"
    );
    release.notify_one();
    assert!(corra_hub::phone::status(&f.hub).await.machine.is_none());
    assert!(
        !f.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("create "))
    );
}

#[tokio::test]
async fn a_disabled_phone_left_behind_is_removed_by_the_sweep() {
    let f = fixture().await;
    let m = f
        .hub
        .db()
        .insert_machine(NewMachine {
            name: "corra-phone-left".into(),
            provider: "agent37".into(),
            project: None,
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "left".into(),
            provider_ref: Some("agent37-left".into()),
            status: MachineStatus::Asleep,
            kind: Some("android".into()),
        })
        .await
        .unwrap();
    f.hub
        .db()
        .set_machine_sleep_ref(m.id, Some("agent37-left"))
        .await
        .unwrap();
    f.hub
        .db()
        .change_setting(SettingChange::Phone(false))
        .await
        .unwrap();
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(machine_status(&f, m.id).await, MachineStatus::Destroyed);
    assert!(corra_hub::phone::status(&f.hub).await.machine.is_none());
}

#[tokio::test]
async fn frames_from_another_machine_are_ignored() {
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    let phone_tx = f
        .fake
        .senders
        .lock()
        .unwrap()
        .get(&phone_id)
        .cloned()
        .unwrap();
    let (bad_tx, _bad_rx) = mpsc::unbounded_channel();
    f.hub
        .attach_runner(f.machine_a, bad_tx.clone(), Default::default())
        .await;
    let mut app = f.hub.subscribe();
    f.hub
        .from_runner(
            f.machine_a,
            &bad_tx,
            RunnerMsg::PhoneFrame {
                data: "YmFk".into(),
                config: false,
                key: false,
            },
        )
        .await
        .unwrap();
    f.hub
        .from_runner(
            f.machine_a,
            &bad_tx,
            RunnerMsg::PhoneVideo {
                width: 1,
                height: 1,
            },
        )
        .await
        .unwrap();
    f.hub
        .from_runner(
            phone_id,
            &phone_tx,
            RunnerMsg::PhoneVideo {
                width: 100,
                height: 200,
            },
        )
        .await
        .unwrap();
    f.hub
        .from_runner(
            phone_id,
            &phone_tx,
            RunnerMsg::PhoneFrame {
                data: "Z29vZA==".into(),
                config: true,
                key: true,
            },
        )
        .await
        .unwrap();
    let mut got = vec![];
    while got.len() < 2 {
        let msg = app.recv().await.unwrap();
        if let corra_hub::hub::Outbound::PhonePanels(
            corra_proto::app::HubToApp::PhoneVideo { machine, .. }
            | corra_proto::app::HubToApp::PhoneFrame { machine, .. },
        ) = &*msg
        {
            got.push(*machine);
        }
    }
    assert_eq!(got, vec![phone_id, phone_id]);
}

#[tokio::test]
async fn the_panel_refuses_destructive_actions_and_input_while_a_thread_holds_the_phone() {
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    for action in [
        PhoneOp::Shell {
            command: "rm -rf /".into(),
        },
        PhoneOp::Install {
            paths: vec!["/etc/passwd".into()],
        },
        PhoneOp::Forward { port: 5037 },
    ] {
        let err = corra_hub::phone::panel_action(&f.hub, action)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("Phone panel"), "{err}");
    }
    let err = corra_hub::phone::panel_input(
        &f.hub,
        PhoneInput::Text {
            text: "hello".into(),
        },
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("held by thread") && err.contains(&f.thread_a.to_string()),
        "{err}"
    );
    assert!(
        !f.fake.calls.lock().unwrap().iter().any(|c| {
            c.starts_with("phone Shell")
                || c.starts_with("phone Install")
                || c.starts_with("phone Forward")
        }),
        "{:?}",
        f.fake.calls.lock().unwrap()
    );
    end_turn(&f.hub, f.thread_a).await;
    corra_hub::phone::panel_action(&f.hub, PhoneOp::Shot)
        .await
        .unwrap();
    corra_hub::phone::panel_action(&f.hub, PhoneOp::Tap { x: 1, y: 2 })
        .await
        .unwrap();
    corra_hub::phone::panel_input(&f.hub, PhoneInput::Text { text: "ok".into() })
        .await
        .unwrap();
    f.hub
        .change_setting(SettingChange::Phone(false))
        .await
        .unwrap();
    let err = corra_hub::phone::panel_action(&f.hub, PhoneOp::Shot)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("phone is off"), "{err}");
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Destroyed);
}

#[tokio::test]
async fn deleting_a_thread_or_project_closes_its_phone_forward() {
    for as_project in [false, true] {
        let _lock = TUNNELS.lock().await;
        let f = fixture().await;
        let mut tunnel = forwarded(&f, if as_project { 38481 } else { 38482 }).await;
        let project = f
            .hub
            .db()
            .thread(f.thread_a)
            .await
            .unwrap()
            .unwrap()
            .project;
        if as_project {
            f.hub.delete_project(project).await.unwrap();
        } else {
            f.hub
                .change_thread(
                    f.thread_a,
                    corra_hub::hub::ThreadChange {
                        hidden: Some(true),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            f.hub.delete_thread(f.thread_a).await.unwrap();
        }
        let closed = loop {
            let msg = caller_msg(
                &mut tunnel.caller_rx,
                "the deleted thread's tunnel didn't close",
            )
            .await;
            if matches!(&msg, HubMsg::TunnelClose { .. }) {
                break msg;
            }
        };
        assert!(
            matches!(&closed, HubMsg::TunnelClose { id } if id == &tunnel.id),
            "{closed:?}"
        );
        flush_phone(&f, tunnel.phone_id).await;
        let want = format!("tunnel close {}", tunnel.id);
        assert!(
            f.fake.calls.lock().unwrap().iter().any(|c| c == &want),
            "the phone wasn't told the forward's thread was deleted"
        );
        assert_eq!(corra_hub::phone::status(&f.hub).await.holder, None);
    }
}

async fn attach_old_runner(
    f: &Fixture,
    machine: MachineId,
    token: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    f.hub
        .db()
        .set_machine_token(machine, &corra_hub::hub::hash_token(token))
        .await
        .unwrap();
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let url = format!("{}/runner", f.base.replace("http://", "ws://"));
    let mut req = url.into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let hello = RunnerMsg::Hello {
        protocol: PROTOCOL_VERSION,
        info: MachineInfo {
            runner_api: Some(WORK_API - 1),
            ..Default::default()
        },
        threads: vec![],
        waiting: vec![],
        unsaved: vec![],
        fresh: false,
        copy: false,
        terms: vec![],
    };
    ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into()))
        .await
        .unwrap();
    loop {
        let msg = ws.next().await.unwrap().unwrap();
        if let Message::Text(t) = msg
            && let Ok(HubMsg::Welcome { .. }) = serde_json::from_str(&t)
        {
            break;
        }
    }
    ws
}

#[tokio::test]
async fn phone_forward_refuses_a_runner_that_cannot_read_tunnels() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let token = corra_hub::hub::new_token("cm");
    let _old = attach_old_runner(&f, f.machine_a, &token).await;
    let err = corra_hub::tools::call(
        &f.hub,
        f.machine_a,
        f.thread_a,
        "t1",
        "phone.forward",
        json!({ "port": 4000 }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("runner is older than the hub"), "{err}");
    assert!(
        !f.fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("phone Forward")),
        "{:?}",
        f.fake.calls.lock().unwrap()
    );
}
