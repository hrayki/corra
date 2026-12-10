use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use corra_hub::hub::{EphemeralMachine, Hub, NewProject, RunnerConn};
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
        hub.runners.lock().unwrap().insert(
            id,
            RunnerConn {
                tx,
                live: Default::default(),
                prepared: Default::default(),
                conn_id: 1,
                takes: true,
                prompt: true,
            },
        );
        let _ = hub.db.set_machine_status(id, MachineStatus::Connected);
        hub.runner_up.notify_waiters();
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

#[tokio::test]
async fn fresh_machine_threads_stay_isolated_enforce_caps_wake_and_retire() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        checkpoints: corra_hub::db::Checkpoints::Sqlite,
    })
    .unwrap();
    let hub = built.state.hub.clone();
    let fake = Arc::new(FakeCloud::default());
    *fake.hub.lock().unwrap() = Some(hub.clone());
    hub.providers.add(fake.clone());

    let p = hub
        .create_project(NewProject {
            name: "cloudproj".into(),
            provider: Some("fakecloud".into()),
            ..Default::default()
        })
        .unwrap();

    let t1 = hub
        .create_thread_with_options(
            p.id,
            AgentKind::Claude,
            None,
            AgentSettings::default(),
            vec![InputPart::Text { text: "one".into() }],
            true,
            Some(2),
        )
        .await
        .unwrap();
    let m1 = t1.machine.expect("ephemeral machine reserved");
    assert!(hub.is_ephemeral(m1));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if fake.created.lock().unwrap().contains(&m1) && hub.runner_connected(m1) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "m1 never booted");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let primary = hub.providers.start_for_project(&hub, &p).await.unwrap();
    assert_ne!(primary, m1);
    assert!(!hub.is_ephemeral(primary));

    let t2 = hub
        .create_thread_with_options(
            p.id,
            AgentKind::Claude,
            None,
            AgentSettings::default(),
            vec![InputPart::Text { text: "two".into() }],
            true,
            Some(4),
        )
        .await
        .unwrap();
    let t3 = hub
        .create_thread_with_options(
            p.id,
            AgentKind::Claude,
            None,
            AgentSettings::default(),
            vec![InputPart::Text {
                text: "three".into(),
            }],
            true,
            Some(4),
        )
        .await
        .unwrap();
    let m2 = t2.machine.unwrap();
    let m3 = t3.machine.unwrap();
    assert_ne!(m1, m2);
    assert_ne!(m2, m3);

    let over_cap = hub
        .create_thread_with_options(
            p.id,
            AgentKind::Claude,
            None,
            AgentSettings::default(),
            vec![InputPart::Text {
                text: "four".into(),
            }],
            true,
            Some(4),
        )
        .await
        .unwrap_err();
    assert!(over_cap.to_string().contains("limit"));

    hub.runners.lock().unwrap().remove(&m1);
    hub.db.set_machine_sleep_ref(m1, Some("snap-m1")).unwrap();
    hub.db
        .set_machine_status(m1, MachineStatus::Asleep)
        .unwrap();
    let woken_id = hub.providers.ensure_ephemeral(&hub, &p, m1).await.unwrap();
    assert_eq!(woken_id, m1);
    assert!(fake.woken.lock().unwrap().contains(&m1));

    corra_hub::ws::exec_call(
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
        if hub.db.machine(m1).unwrap().unwrap().status == MachineStatus::Destroyed {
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
    assert!(!hub.is_ephemeral(m1));

    hub.set_ephemeral(
        m2,
        &EphemeralMachine {
            thread: t2.id,
            expires_at: now_ms() - 1000,
        },
    )
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if !hub.providers.is_starting(m2) && !hub.providers.is_starting(m3) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(
        hub.db.machine(m2).unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    assert_ne!(
        hub.db.machine(m3).unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
}
