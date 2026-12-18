use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use async_trait::async_trait;
use corra_hub::db::NewMachine;
use corra_hub::hub::{Hub, HubRef, NewProject};
use corra_hub::providers::{CreateRequest, Description, Provider, ProviderStatus};
use corra_proto::app::{AppCall, SettingChange};
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest};
use corra_proto::*;
use serde_json::json;
use tokio::sync::mpsc;

#[derive(Default)]
struct Fake {
    hub: Mutex<Option<HubRef>>,
    calls: Arc<Mutex<Vec<String>>>,
    machines: Arc<Mutex<HashMap<String, MachineId>>>,
    made: Mutex<u64>,
    senders: Arc<Mutex<HashMap<MachineId, mpsc::UnboundedSender<HubMsg>>>>,
    uploads: Arc<Mutex<HashMap<String, Vec<u8>>>>,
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
        let base = hub.providers().hub_url.clone();
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                match msg {
                    HubMsg::Request {
                        id,
                        body: RunnerRequest::Phone { action },
                    } => {
                        calls.lock().unwrap().push(format!("phone {action:?}"));
                        hub.resolve_pending(machine, id, Ok(json!({})));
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
        if let Some(machine) = self.machines.lock().unwrap().get(provider_ref).copied() {
            hub.detach_runner(machine);
        }
        Ok(provider_ref.to_string())
    }

    async fn wake(&self, _hub: &Hub, sleep_ref: &str, req: CreateRequest) -> Result<String> {
        self.calls.lock().unwrap().push(format!("wake {sleep_ref}"));
        self.machines
            .lock()
            .unwrap()
            .insert(sleep_ref.to_string(), req.machine);
        self.attach(req.machine).await;
        Ok(sleep_ref.to_string())
    }

    async fn destroy(&self, _hub: &Hub, provider_ref: &str) -> Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("destroy {provider_ref}"));
        self.machines.lock().unwrap().remove(provider_ref);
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
        Ok(ProviderStatus::Running)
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

async fn end_turn(hub: &HubRef, thread: ThreadId) {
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
        },
    )
    .await
    .unwrap();
}

struct Fixture {
    _dir: tempfile::TempDir,
    hub: HubRef,
    fake: Arc<Fake>,
    base: String,
    machine_a: MachineId,
    thread_a: ThreadId,
    machine_b: MachineId,
    thread_b: ThreadId,
}

async fn fixture() -> Fixture {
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

async fn start_as(f: &Fixture, machine: MachineId, thread: ThreadId) -> MachineId {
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
async fn the_phone_sleeps_when_idle_wakes_for_the_panel_and_is_deleted_when_off() {
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;

    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        f.hub.db().machine(phone_id).await.unwrap().unwrap().status,
        MachineStatus::Asleep
    );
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
    assert!(corra_hub::phone::status(&f.hub).await.machine.is_none());
    assert_eq!(
        f.hub.db().machine(phone_id).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    assert_eq!(
        f.hub.db().machine(phone_id).await.unwrap().unwrap().size,
        "4x16"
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
    assert_eq!(
        f.hub.db().machine(phone_id).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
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
        assert!(path.ends_with("app.apk"), "{path}");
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

struct Forwarded {
    phone_id: MachineId,
    phone_tx: mpsc::UnboundedSender<HubMsg>,
    caller_tx: mpsc::UnboundedSender<HubMsg>,
    caller_rx: mpsc::UnboundedReceiver<HubMsg>,
    id: String,
    port: u16,
}

async fn forwarded(f: &Fixture, port: u16) -> Forwarded {
    let phone_id = start_as(f, f.machine_a, f.thread_a).await;
    let (caller_tx, mut caller_rx) = mpsc::unbounded_channel();
    f.hub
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
        caller_tx,
        caller_rx,
        id,
        port,
    }
}

static TUNNELS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
    let tunnel = forwarded(&f, 38472).await;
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
