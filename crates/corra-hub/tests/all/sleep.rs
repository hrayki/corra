use std::sync::Mutex;

use anyhow::Result;
use async_trait::async_trait;
use corra_hub::db::{Db, NewMachine};
use corra_hub::hub::{Hub, HubRef, NewProject};
use corra_hub::providers::{CreateRequest, Description, Provider, Providers};
use corra_hub::secrets::Secrets;
use corra_proto::app::SettingChange;
use corra_proto::*;

#[derive(Default)]
struct Snapshots {
    forgotten: Mutex<Vec<String>>,
}

#[async_trait]
impl Provider for Snapshots {
    fn name(&self) -> &'static str {
        "snapshots"
    }
    fn describe(&self) -> Description {
        Description {
            label: "Snapshots",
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
    async fn create(&self, _hub: &Hub, _req: CreateRequest) -> Result<String> {
        Ok("box-1".into())
    }
    async fn sleep(&self, _hub: &Hub, _provider_ref: &str) -> Result<String> {
        Ok("snap-new".into())
    }
    async fn forget(&self, _hub: &Hub, sleep_ref: &str) -> Result<()> {
        self.forgotten.lock().unwrap().push(sleep_ref.into());
        Ok(())
    }
}

#[tokio::test]
async fn a_sleep_the_database_cannot_record_keeps_the_previous_one() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let provider = std::sync::Arc::new(Snapshots::default());
    hub.providers().add(provider.clone());
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("snapshots".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "m".into(),
            provider: "snapshots".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: Some("box-1".into()),
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let (runner, _heard) = tokio::sync::mpsc::unbounded_channel();
    hub.attach_runner(m, runner, Default::default()).await;
    assert!(
        hub.db()
            .move_machine(m, MachineStatus::Connected)
            .await
            .unwrap()
    );
    hub.db()
        .set_machine_sleep_ref(m, Some("snap-old"))
        .await
        .unwrap();
    rusqlite::Connection::open(dir.path().join("corra.db"))
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER no_sleep_ref BEFORE UPDATE OF sleep_ref ON machines
             BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;",
        )
        .unwrap();

    corra_hub::lifecycle::sleep_project(&hub, p.id)
        .await
        .unwrap();

    assert_eq!(
        hub.db().machine_sleep_ref(m).await.unwrap().as_deref(),
        Some("snap-old")
    );
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    let deleted = provider.forgotten.lock().unwrap().clone();
    assert!(!deleted.is_empty(), "the unrecorded sleep was left behind");
    assert!(
        deleted.iter().all(|s| s == "snap-new"),
        "the sleep the machine still points at was deleted: {deleted:?}"
    );
    assert_eq!(hub.db().sleep_cleanups().await.unwrap(), vec![]);
}

struct FlakySnapshots {
    fail_once: std::sync::atomic::AtomicBool,
    forgotten: Mutex<Vec<String>>,
}

#[async_trait]
impl Provider for FlakySnapshots {
    fn name(&self) -> &'static str {
        "flaky"
    }
    fn describe(&self) -> Description {
        Description {
            label: "Flaky",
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
    async fn create(&self, _hub: &Hub, _req: CreateRequest) -> Result<String> {
        Ok("box-1".into())
    }
    async fn sleep(&self, _hub: &Hub, _provider_ref: &str) -> Result<String> {
        Ok("snap-new".into())
    }
    async fn forget(&self, _hub: &Hub, sleep_ref: &str) -> Result<()> {
        self.forgotten.lock().unwrap().push(sleep_ref.into());
        if self
            .fail_once
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            anyhow::bail!("image delete failed");
        }
        Ok(())
    }
}

async fn flaky_hub(
    dir: &std::path::Path,
    provider: std::sync::Arc<FlakySnapshots>,
) -> (HubRef, Project, MachineId) {
    let db = Db::open(
        &dir.join("corra.db"),
        corra_hub::db::Checkpoints::Sqlite,
        || {},
    )
    .unwrap();
    let secrets = Secrets::open(db.clone(), dir).await.unwrap();
    let hub = Hub::new(
        db,
        Providers::new("http://127.0.0.1:1".into()),
        secrets,
        dir.to_path_buf(),
        corra_hub::blobs::Store::new(dir, None),
    );
    hub.providers().add(provider);
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("flaky".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "m".into(),
            provider: "flaky".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: Some("box-1".into()),
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let (runner, _heard) = tokio::sync::mpsc::unbounded_channel();
    hub.attach_runner(m, runner, Default::default()).await;
    hub.db()
        .set_machine_sleep_ref(m, Some("snap-old"))
        .await
        .unwrap();
    (hub, p, m)
}

#[tokio::test]
async fn a_previous_sleep_image_that_fails_to_delete_is_retried_by_the_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let provider = std::sync::Arc::new(FlakySnapshots {
        fail_once: true.into(),
        forgotten: Mutex::new(vec![]),
    });
    let (hub, p, m) = flaky_hub(dir.path(), provider.clone()).await;
    corra_hub::lifecycle::sleep_project(&hub, p.id)
        .await
        .unwrap();
    assert_eq!(
        hub.db().machine_sleep_ref(m).await.unwrap().as_deref(),
        Some("snap-new")
    );
    assert_eq!(
        *provider.forgotten.lock().unwrap(),
        vec!["snap-old".to_string()]
    );
    assert_eq!(hub.db().sleep_cleanups().await.unwrap().len(), 1);
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(
        *provider.forgotten.lock().unwrap(),
        vec!["snap-old".to_string(), "snap-old".to_string()]
    );
    assert!(hub.db().sleep_cleanups().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_sleep_image_that_cannot_be_deleted_on_retire_is_retried_by_the_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let provider = std::sync::Arc::new(FlakySnapshots {
        fail_once: true.into(),
        forgotten: Mutex::new(vec![]),
    });
    let (hub, _p, m) = flaky_hub(dir.path(), provider.clone()).await;
    let err = corra_hub::lifecycle::delete_machine(&hub, m)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("image delete failed"), "{err}");
    let row = hub.db().machine(m).await.unwrap().unwrap();
    assert_eq!(row.status, MachineStatus::Destroying);
    assert_eq!(
        hub.db().machine_sleep_ref(m).await.unwrap().as_deref(),
        Some("snap-old")
    );
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(
        hub.db().machine(m).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    assert_eq!(hub.db().machine_sleep_ref(m).await.unwrap(), None);
    assert_eq!(
        *provider.forgotten.lock().unwrap(),
        vec!["snap-old".to_string(), "snap-old".to_string()]
    );
    assert!(hub.db().sleep_cleanups().await.unwrap().is_empty());
}

fn snapshots() -> std::sync::Arc<FlakySnapshots> {
    std::sync::Arc::new(FlakySnapshots {
        fail_once: false.into(),
        forgotten: Mutex::new(vec![]),
    })
}

async fn idle_minutes(hub: &HubRef, minutes: u32) -> Result<()> {
    let change: SettingChange =
        serde_json::from_value(serde_json::json!({ "idle_minutes": minutes }))?;
    hub.change_setting(change).await?;
    Ok(())
}

fn saved_idle_minutes(hub: &HubRef) -> serde_json::Value {
    serde_json::to_value(hub.settings()).unwrap()["idle_minutes"].clone()
}

#[tokio::test]
async fn a_machine_sleeps_after_its_configured_idle_time_and_not_before() {
    let dir = tempfile::tempdir().unwrap();
    let provider = snapshots();
    let (hub, _p, m) = flaky_hub(dir.path(), provider.clone()).await;
    idle_minutes(&hub, 7).await.unwrap();
    let seven = 7 * 60 * 1000;
    hub.touch_machine_at(m, now_ms() - seven + 60_000);
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(
        hub.db().machine(m).await.unwrap().unwrap().status,
        MachineStatus::Connected
    );
    assert_eq!(
        hub.db().machine_sleep_ref(m).await.unwrap().as_deref(),
        Some("snap-old")
    );
    assert!(provider.forgotten.lock().unwrap().is_empty());

    hub.touch_machine_at(m, now_ms() - seven - 60_000);
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(
        hub.db().machine(m).await.unwrap().unwrap().status,
        MachineStatus::Asleep
    );
    assert_eq!(
        hub.db().machine_sleep_ref(m).await.unwrap().as_deref(),
        Some("snap-new")
    );
    assert_eq!(
        *provider.forgotten.lock().unwrap(),
        vec!["snap-old".to_string()]
    );
}

async fn swept_after_an_idle_hour(hub: &HubRef, m: MachineId) -> MachineStatus {
    hub.touch_machine_at(m, now_ms() - 60 * 60 * 1000);
    corra_hub::lifecycle::sweep(hub).await.unwrap();
    hub.db().machine(m).await.unwrap().unwrap().status
}

#[tokio::test]
async fn a_machine_stays_awake_while_work_runs_in_the_background_and_idles_from_its_end() {
    for work in ["commands", "working"] {
        let dir = tempfile::tempdir().unwrap();
        let (hub, p, m) = flaky_hub(dir.path(), snapshots()).await;
        let t = super::wake::thread(&hub, &p, m).await;
        hub.set_live_status(t, serde_json::json!({ work: 1 })).await;
        assert_eq!(
            swept_after_an_idle_hour(&hub, m).await,
            MachineStatus::Connected,
            "slept under background {work}"
        );

        hub.set_live_status(t, serde_json::json!({ work: 0 })).await;
        corra_hub::lifecycle::sweep(&hub).await.unwrap();
        assert_eq!(
            hub.db().machine(m).await.unwrap().unwrap().status,
            MachineStatus::Connected,
            "slept as soon as background {work} ended"
        );
        assert_eq!(
            swept_after_an_idle_hour(&hub, m).await,
            MachineStatus::Asleep
        );
    }
}

#[tokio::test]
async fn background_work_ends_with_the_agent_that_ran_it() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, p, m) = flaky_hub(dir.path(), snapshots()).await;
    let t = super::wake::thread(&hub, &p, m).await;
    hub.set_live_status(t, serde_json::json!({ "commands": 1 }))
        .await;
    let (tx, _heard) = tokio::sync::mpsc::unbounded_channel();
    let ended = corra_proto::runner::RunnerMsg::ThreadEnded {
        thread: t,
        error: Some("killed".into()),
    };
    hub.from_runner(m, &tx, ended).await.unwrap();
    assert_eq!(hub.background(t), Default::default());
    assert_eq!(
        swept_after_an_idle_hour(&hub, m).await,
        MachineStatus::Asleep
    );
}

#[tokio::test]
async fn changing_the_idle_time_applies_to_machines_already_awake() {
    let dir = tempfile::tempdir().unwrap();
    let provider = snapshots();
    let (hub, _p, m) = flaky_hub(dir.path(), provider).await;
    hub.touch_machine_at(m, now_ms() - 20 * 60 * 1000);
    idle_minutes(&hub, 30).await.unwrap();
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(
        hub.db().machine(m).await.unwrap().unwrap().status,
        MachineStatus::Connected
    );

    idle_minutes(&hub, 10).await.unwrap();
    corra_hub::lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(
        hub.db().machine(m).await.unwrap().unwrap().status,
        MachineStatus::Asleep
    );
}

#[tokio::test]
async fn the_idle_time_enforces_its_bounds_and_is_stored() {
    let dir = tempfile::tempdir().unwrap();
    let provider = snapshots();
    let (hub, _p, _m) = flaky_hub(dir.path(), provider).await;
    assert_eq!(saved_idle_minutes(&hub), serde_json::json!(15));
    for bad in [0, 1441] {
        let err = idle_minutes(&hub, bad).await.unwrap_err().to_string();
        assert!(err.contains("idle machines sleep after"), "{err}");
        assert_eq!(saved_idle_minutes(&hub), serde_json::json!(15));
    }
    for good in [1, 1440, 90] {
        idle_minutes(&hub, good).await.unwrap();
        assert_eq!(saved_idle_minutes(&hub), serde_json::json!(good));
    }
    drop(hub);
    let db = Db::open(
        &dir.path().join("corra.db"),
        corra_hub::db::Checkpoints::Sqlite,
        || {},
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(db.settings()).unwrap()["idle_minutes"],
        serde_json::json!(90)
    );
}
