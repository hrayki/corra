use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use corra_hub::db::NewMachine;
use corra_hub::hub::{Hub, HubRef, NewProject};
use corra_hub::providers::{CreateRequest, Description, Provider};
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest};
use corra_proto::*;
use tokio::sync::{Notify, mpsc};

#[derive(Default)]
struct OrphanFake {
    destroyed: Mutex<Vec<String>>,
    unreachable: Mutex<bool>,
    token: Mutex<Option<String>>,
}

#[async_trait]
impl Provider for OrphanFake {
    fn name(&self) -> &'static str {
        "orphanfake"
    }
    fn describe(&self) -> Description {
        Description {
            label: "OrphanFake",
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
    async fn create(&self, _hub: &Hub, req: CreateRequest) -> Result<String> {
        *self.token.lock().unwrap() = req
            .env
            .into_iter()
            .find_map(|(k, v)| (k == "CORRA_TOKEN").then_some(v));
        anyhow::bail!("no answer")
    }
    async fn wake(&self, hub: &Hub, _sleep_ref: &str, req: CreateRequest) -> Result<String> {
        self.create(hub, req).await
    }
    async fn running(&self, _hub: &Hub) -> Result<Vec<String>> {
        Ok(vec!["ref-live".into()])
    }
    async fn find(&self, _hub: &Hub, m: &Machine) -> Result<Option<String>> {
        if *self.unreachable.lock().unwrap() {
            anyhow::bail!("no answer");
        }
        let there = m.name == "cut-short" && self.destroyed.lock().unwrap().is_empty();
        Ok(there.then(|| "ref-live".into()))
    }
    async fn destroy(&self, _hub: &Hub, provider_ref: &str) -> Result<()> {
        self.destroyed.lock().unwrap().push(provider_ref.into());
        Ok(())
    }
}

async fn test_hub(dir: &std::path::Path) -> HubRef {
    corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub
}

fn hello() -> RunnerMsg {
    RunnerMsg::Hello {
        protocol: PROTOCOL_VERSION,
        info: MachineInfo {
            runner_api: Some(RUNNER_API),
            ..Default::default()
        },
        threads: vec![],
        waiting: vec![],
        unsaved: vec![],
        fresh: false,
        copy: false,
        terms: vec![],
    }
}

async fn status(hub: &HubRef, machine: MachineId) -> MachineStatus {
    hub.db().machine(machine).await.unwrap().unwrap().status
}

async fn paired_machine(hub: &HubRef, status: MachineStatus) -> Machine {
    hub.db()
        .insert_machine(NewMachine {
            name: "paired".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: None,
            status,
            kind: None,
        })
        .await
        .unwrap()
}

async fn next_prepare(rx: &mut mpsc::UnboundedReceiver<HubMsg>) -> u64 {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(15), rx.recv())
            .await
            .expect("no setup reached the machine")
            .expect("the runner channel closed");
        if let HubMsg::Request {
            id,
            body: RunnerRequest::Prepare { .. },
        } = msg
        {
            return id;
        }
    }
}

#[tokio::test]
async fn orphans_do_not_destroy_a_live_machine_when_its_ref_cannot_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let fake = Arc::new(OrphanFake::default());
    hub.providers().add(fake.clone());
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "live".into(),
            provider: "orphanfake".into(),
            project: None,
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: Some("ref-live".into()),
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    {
        let conn = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute_batch(
            "ALTER TABLE machines RENAME COLUMN provider_ref TO provider_ref_hidden",
        )
        .unwrap();
    }
    assert!(hub.db().machines().await.is_ok());
    assert!(hub.db().machine_provider_ref(m.id).await.is_err());
    corra_hub::lifecycle::orphans(&hub).await;
    assert!(fake.destroyed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn sweep_repairs_a_disconnected_paired_computer_marked_connected() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let m = paired_machine(&hub, MachineStatus::Connected).await;
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(status(&hub, m.id).await, MachineStatus::Offline);
}

#[tokio::test]
async fn stale_welcome_does_not_mark_a_gone_runner_connected() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let m = paired_machine(&hub, MachineStatus::Offline).await;
    let (tx, rx) = mpsc::unbounded_channel();
    drop(rx);
    let welcomed = hub.runner_hello(m.id, 77, &tx, hello()).await;
    assert!(welcomed.is_err());
    assert_eq!(status(&hub, m.id).await, MachineStatus::Offline);
    assert!(!hub.runner_connected(m.id));
}

async fn attach_paired_machine(hub: &HubRef) -> (Machine, mpsc::UnboundedReceiver<HubMsg>) {
    let m = paired_machine(hub, MachineStatus::Offline).await;
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(m.id, tx, HashSet::new()).await;
    hub.db()
        .move_machine(m.id, MachineStatus::Connected)
        .await
        .unwrap();
    (m, rx)
}

#[tokio::test(start_paused = true)]
async fn concurrent_wake_project_runs_setup_once_for_a_paired_machine() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let (m, mut rx) = attach_paired_machine(&hub).await;
    let p = hub
        .create_project(NewProject {
            name: "paired-project".into(),
            machine: Some(m.id),
            ..Default::default()
        })
        .await
        .unwrap();

    let first_hub = hub.clone();
    let first = tokio::spawn(async move { first_hub.wake_project(p.id).await });
    let first_id = next_prepare(&mut rx).await;

    let entered = Arc::new(Notify::new());
    let second_hub = hub.clone();
    let second_entered = entered.clone();
    let second = tokio::spawn(async move {
        second_entered.notify_one();
        second_hub.wake_project(p.id).await
    });
    tokio::time::timeout(Duration::from_secs(15), entered.notified())
        .await
        .expect("the second wake never started");
    let another = tokio::time::timeout(Duration::from_millis(500), next_prepare(&mut rx)).await;
    assert!(
        another.is_err(),
        "a second setup started while the first was still running"
    );

    hub.resolve_pending(
        m.id,
        first_id,
        Ok(serde_json::json!({ "ok": true, "log": "" })),
    );
    let first_done = tokio::time::timeout(Duration::from_secs(15), first)
        .await
        .expect("the first wake never finished")
        .unwrap();
    let second_done = tokio::time::timeout(Duration::from_secs(15), second)
        .await
        .expect("the second wake never finished")
        .unwrap();
    assert!(first_done.is_ok());
    assert!(second_done.is_ok());
    while let Ok(msg) = rx.try_recv() {
        assert!(
            !matches!(
                msg,
                HubMsg::Request {
                    body: RunnerRequest::Prepare { .. },
                    ..
                }
            ),
            "setup ran more than once"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn disconnecting_mid_setup_fails_pending_prepare_and_unblocks_lock() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let (m, mut rx) = attach_paired_machine(&hub).await;
    let p = hub
        .create_project(NewProject {
            name: "paired-disconnect".into(),
            machine: Some(m.id),
            ..Default::default()
        })
        .await
        .unwrap();

    let first_hub = hub.clone();
    let first = tokio::spawn(async move { first_hub.rerun_setup(p.id, None).await });
    let _first_id = next_prepare(&mut rx).await;

    hub.detach_runner(m.id);
    let setup = tokio::time::timeout(Duration::from_secs(5), first)
        .await
        .expect("setup hung after runner disconnected")
        .unwrap()
        .unwrap();
    assert!(!setup.ok);

    let (tx2, mut rx2) = mpsc::unbounded_channel();
    hub.attach_runner(m.id, tx2, HashSet::new()).await;
    hub.db()
        .move_machine(m.id, MachineStatus::Connected)
        .await
        .unwrap();
    let second_hub = hub.clone();
    let second = tokio::spawn(async move { second_hub.rerun_setup(p.id, None).await });
    let second_id = next_prepare(&mut rx2).await;
    hub.resolve_pending(
        m.id,
        second_id,
        Ok(serde_json::json!({ "ok": true, "log": "done" })),
    );
    let done = tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .expect("rerun_setup stayed blocked after disconnect")
        .unwrap()
        .unwrap();
    assert!(done.ok);
}

async fn cut_short(hub: &HubRef) -> (Arc<OrphanFake>, Machine) {
    let fake = Arc::new(OrphanFake::default());
    hub.providers().add(fake.clone());
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "cut-short".into(),
            provider: "orphanfake".into(),
            project: None,
            size: "2x4".into(),
            disk_gb: None,
            token_hash: "cut-short".into(),
            provider_ref: None,
            status: MachineStatus::Creating,
            kind: None,
        })
        .await
        .unwrap();
    hub.db()
        .set_machine_starting(m.id, now_ms() - 60_000)
        .await
        .unwrap();
    (fake, m)
}

#[tokio::test]
async fn a_machine_the_hub_restarted_under_is_known_again_once_it_connects() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let (fake, m) = cut_short(&hub).await;
    let (tx, _rx) = mpsc::unbounded_channel();
    hub.runner_hello(m.id, 1, &tx, hello()).await.unwrap();

    corra_hub::lifecycle::orphans(&hub).await;
    assert!(
        fake.destroyed.lock().unwrap().is_empty(),
        "a machine at work was deleted as unknown"
    );
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(
        hub.db().machine_provider_ref(m.id).await.unwrap(),
        Some("ref-live".into())
    );
    assert_eq!(status(&hub, m.id).await, MachineStatus::Connected);
}

#[tokio::test]
async fn a_start_that_fails_deletes_what_it_or_the_start_before_a_restart_made() {
    for started_ago in [60_000, 0] {
        let dir = tempfile::tempdir().unwrap();
        let hub = test_hub(dir.path()).await;
        let (fake, m) = cut_short(&hub).await;
        hub.db()
            .set_machine_starting(m.id, now_ms() - started_ago)
            .await
            .unwrap();
        assert!(hub.providers().start_machine(&hub, &m).await.is_err());
        assert_eq!(*fake.destroyed.lock().unwrap(), ["ref-live"]);
    }
}

#[tokio::test]
async fn a_machine_made_by_a_start_that_got_no_answer_never_joins_and_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let (fake, m) = cut_short(&hub).await;
    hub.db().set_machine_starting(m.id, now_ms()).await.unwrap();
    *fake.unreachable.lock().unwrap() = true;
    assert!(hub.providers().start_machine(&hub, &m).await.is_err());
    assert!(fake.destroyed.lock().unwrap().is_empty());

    let token = fake.token.lock().unwrap().take().unwrap();
    assert!(hub.auth_machine_token(&token).await.unwrap().is_none());
    corra_hub::lifecycle::orphans(&hub).await;
    assert_eq!(*fake.destroyed.lock().unwrap(), ["ref-live"]);
}

#[tokio::test]
async fn a_copy_started_by_a_wake_that_got_no_answer_is_deleted_and_the_machine_stays_asleep() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let (fake, m) = cut_short(&hub).await;
    hub.db()
        .set_machine_sleep_ref(m.id, Some("snap"))
        .await
        .unwrap();
    hub.db()
        .move_machine(m.id, MachineStatus::Asleep)
        .await
        .unwrap();
    hub.db().set_machine_starting(m.id, now_ms()).await.unwrap();
    assert!(hub.providers().start_machine(&hub, &m).await.is_err());
    assert_eq!(*fake.destroyed.lock().unwrap(), ["ref-live"]);
    assert_eq!(status(&hub, m.id).await, MachineStatus::Asleep);
}

struct Silent;

#[async_trait]
impl Provider for Silent {
    fn name(&self) -> &'static str {
        "a-silent-cloud"
    }
    fn describe(&self) -> Description {
        OrphanFake::default().describe()
    }
    fn creates_machines(&self) -> bool {
        true
    }
    async fn running(&self, _hub: &Hub) -> Result<Vec<String>> {
        std::future::pending().await
    }
}

#[tokio::test]
async fn a_cloud_that_never_answers_keeps_no_other_clouds_lost_machine_running() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let fake = Arc::new(OrphanFake::default());
    hub.providers().add(Arc::new(Silent));
    hub.providers().add(fake.clone());
    let looking = {
        let hub = hub.clone();
        tokio::spawn(async move { corra_hub::lifecycle::orphans(&hub).await })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while fake.destroyed.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the lost machine still runs");
    assert!(!looking.is_finished());
}
