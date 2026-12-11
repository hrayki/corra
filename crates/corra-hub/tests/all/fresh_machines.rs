use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use corra_hub::hub::{EphemeralMachine, Hub, NewProject};
use corra_hub::providers::{CreateRequest, Description, Provider};
use corra_proto::app::AppCall;
use corra_proto::runner::HubMsg;
use corra_proto::*;
use tokio::sync::mpsc;

#[derive(Default)]
struct FakeCloud {
    created: Mutex<Vec<MachineId>>,
    woken: Mutex<Vec<MachineId>>,
    destroyed: Mutex<Vec<String>>,
    forgotten: Mutex<Vec<String>>,
    hub: Mutex<Option<Arc<Hub>>>,
}

#[async_trait]
impl Provider for FakeCloud {
    fn name(&self) -> &'static str {
        "fakecloud"
    }

    fn describe(&self) -> Description {
        Description {
            label: "FakeCloud",
            about: "test provider",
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

    async fn create(&self, hub: &Hub, req: CreateRequest) -> anyhow::Result<String> {
        self.created.lock().unwrap().push(req.machine);
        let id = req.machine;
        let hub_arc = self.hub.lock().unwrap().clone().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        hub.attach_runner(id, tx, Default::default()).await;
        let _ = hub.db().move_machine(id, MachineStatus::Connected).await;
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if let HubMsg::Request { id: req_id, .. } = msg {
                    hub_arc.resolve_pending(
                        id,
                        req_id,
                        Ok(serde_json::json!({ "ok": true, "log": "" })),
                    );
                }
            }
        });
        Ok(format!("ref-{id}"))
    }

    async fn wake(
        &self,
        hub: &Hub,
        _sleep_ref: &str,
        req: CreateRequest,
    ) -> anyhow::Result<String> {
        self.woken.lock().unwrap().push(req.machine);
        self.create(hub, req).await
    }

    async fn destroy(&self, _hub: &Hub, provider_ref: &str) -> anyhow::Result<()> {
        self.destroyed
            .lock()
            .unwrap()
            .push(provider_ref.to_string());
        Ok(())
    }

    async fn forget(&self, _hub: &Hub, sleep_ref: &str) -> anyhow::Result<()> {
        self.forgotten.lock().unwrap().push(sleep_ref.to_string());
        Ok(())
    }
}

async fn owner(hub: &Hub, project: ProjectId, machine: MachineId) -> ThreadId {
    let t = Thread {
        id: new_id(),
        project,
        title: "owner".into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: now_ms(),
        updated_at: now_ms(),
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    t.id
}

#[tokio::test]
async fn fresh_machine_threads_stay_isolated_enforce_caps_wake_and_retire() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let fake = Arc::new(FakeCloud::default());
    *fake.hub.lock().unwrap() = Some(hub.clone());
    hub.providers().add(fake.clone());

    let p = hub
        .create_project(NewProject {
            name: "cloudproj".into(),
            provider: Some("fakecloud".into()),
            ..Default::default()
        })
        .await
        .unwrap();

    let t1 = hub
        .create_thread(
            corra_hub::hub::NewThread {
                fresh: Some(corra_hub::hub::Fresh { max_hours: Some(2) }),
                ..corra_hub::hub::NewThread::new(p.id, AgentKind::Claude)
            },
            vec![InputPart::Text { text: "one".into() }],
        )
        .await
        .unwrap();
    let m1 = t1.machine.expect("ephemeral machine reserved");
    assert!(hub.is_ephemeral(m1).await);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if fake.created.lock().unwrap().contains(&m1) && hub.runner_connected(m1) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "m1 never booted");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let primary = hub.providers().start_for_project(&hub, &p).await.unwrap();
    assert_ne!(primary, m1);
    assert!(!hub.is_ephemeral(primary).await);

    let t2 = hub
        .create_thread(
            corra_hub::hub::NewThread {
                fresh: Some(corra_hub::hub::Fresh { max_hours: Some(4) }),
                ..corra_hub::hub::NewThread::new(p.id, AgentKind::Claude)
            },
            vec![InputPart::Text { text: "two".into() }],
        )
        .await
        .unwrap();
    let t3 = hub
        .create_thread(
            corra_hub::hub::NewThread {
                fresh: Some(corra_hub::hub::Fresh { max_hours: Some(4) }),
                ..corra_hub::hub::NewThread::new(p.id, AgentKind::Claude)
            },
            vec![InputPart::Text {
                text: "three".into(),
            }],
        )
        .await
        .unwrap();
    let m2 = t2.machine.unwrap();
    let m3 = t3.machine.unwrap();
    assert_ne!(m1, m2);
    assert_ne!(m2, m3);

    let over_cap = hub
        .create_thread(
            corra_hub::hub::NewThread {
                fresh: Some(corra_hub::hub::Fresh { max_hours: Some(4) }),
                ..corra_hub::hub::NewThread::new(p.id, AgentKind::Claude)
            },
            vec![InputPart::Text {
                text: "four".into(),
            }],
        )
        .await
        .unwrap_err();
    assert!(over_cap.to_string().contains("limit"));

    hub.detach_runner(m1);
    hub.db()
        .set_machine_sleep_ref(m1, Some("snap-m1"))
        .await
        .unwrap();
    hub.db()
        .move_machine(m1, MachineStatus::Asleep)
        .await
        .unwrap();
    let woken_id = hub
        .providers()
        .ensure_ephemeral(&hub, &p, m1)
        .await
        .unwrap();
    assert_eq!(woken_id, m1);
    assert!(fake.woken.lock().unwrap().contains(&m1));

    corra_hub::calls::exec_call(
        &hub,
        AppCall::UpdateThread {
            thread: t1.id,
            title: None,
            pinned: None,
            settled: Some(true),
            hidden: None,
            settings: None,
        },
    )
    .await
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if hub.db().machine(m1).await.unwrap().unwrap().status == MachineStatus::Destroyed {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "m1 never retired on settle"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        fake.forgotten
            .lock()
            .unwrap()
            .contains(&"snap-m1".to_string())
    );
    assert!(!hub.is_ephemeral(m1).await);

    hub.set_ephemeral(
        m2,
        &EphemeralMachine {
            thread: t2.id,
            expires_at: now_ms() - 1000,
        },
    )
    .await
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if !hub.providers().is_starting(m2) && !hub.providers().is_starting(m3) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(
        hub.db().machine(m2).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    assert_ne!(
        hub.db().machine(m3).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
}

#[tokio::test]
async fn a_removed_machine_keeps_no_token_sleep_or_temporary_state() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let fake = Arc::new(FakeCloud::default());
    *fake.hub.lock().unwrap() = Some(hub.clone());
    hub.providers().add(fake.clone());
    let p = hub
        .create_project(NewProject {
            name: "cloudproj".into(),
            provider: Some("fakecloud".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let token = corra_hub::hub::new_token("cm");
    let cloud = hub
        .db()
        .insert_machine(corra_hub::db::NewMachine {
            name: "cloud".into(),
            provider: "fakecloud".into(),
            project: Some(p.id),
            size: "2x4".into(),
            token_hash: corra_hub::hub::hash_token(&token),
            provider_ref: Some("ref-cloud".into()),
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(cloud.id, Some("sleep-cloud"))
        .await
        .unwrap();
    hub.db()
        .set_machine_awake(cloud.id, Some(now_ms()))
        .await
        .unwrap();
    hub.set_ephemeral(
        cloud.id,
        &EphemeralMachine {
            thread: owner(&hub, p.id, cloud.id).await,
            expires_at: now_ms() + 3_600_000,
        },
    )
    .await
    .unwrap();

    corra_hub::lifecycle::delete_machine(&hub, cloud.id)
        .await
        .unwrap();
    assert_eq!(*fake.destroyed.lock().unwrap(), ["ref-cloud"]);
    assert_eq!(*fake.forgotten.lock().unwrap(), ["sleep-cloud"]);
    let m = hub.db().machine(cloud.id).await.unwrap().unwrap();
    assert_eq!(m.status, MachineStatus::Destroyed);
    assert!(!m.ephemeral && hub.ephemeral_info(cloud.id).await.is_none());
    assert_eq!(hub.db().machine_sleep_ref(cloud.id).await.unwrap(), None);
    assert_eq!(hub.db().machine_since(cloud.id).await.unwrap().awake, None);
    assert_eq!(hub.db().machine_provider_ref(cloud.id).await.unwrap(), None);
    assert!(hub.auth_machine_token(&token).await.unwrap().is_none());
    let again = corra_hub::lifecycle::delete_machine(&hub, cloud.id).await;
    assert!(again.is_err(), "deleted a removed machine again");
    assert_eq!(*fake.destroyed.lock().unwrap(), ["ref-cloud"]);

    let token = corra_hub::hub::new_token("cm");
    let laptop = hub
        .db()
        .insert_machine(corra_hub::db::NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            token_hash: corra_hub::hub::hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap();
    let removed = hub.subscribe_removed();
    corra_hub::lifecycle::remove_paired(&hub, laptop.id)
        .await
        .unwrap();
    assert!(removed.has_changed().unwrap());
    assert_eq!(
        hub.db().machine(laptop.id).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    assert!(hub.auth_machine_token(&token).await.unwrap().is_none());
    assert!(
        corra_hub::lifecycle::remove_paired(&hub, laptop.id)
            .await
            .is_err()
    );
    assert_eq!(fake.destroyed.lock().unwrap().len(), 1);
}
