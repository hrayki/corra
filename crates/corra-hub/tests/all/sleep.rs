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
    destroyed: Mutex<Vec<String>>,
    lose_the_answer: std::sync::atomic::AtomicBool,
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
    async fn destroy(&self, _hub: &Hub, provider_ref: &str) -> Result<()> {
        self.destroyed.lock().unwrap().push(provider_ref.into());
        if self
            .lose_the_answer
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            anyhow::bail!("the connection closed before an answer");
        }
        Ok(())
    }
    async fn forget(&self, _hub: &Hub, sleep_ref: &str) -> Result<()> {
        self.forgotten.lock().unwrap().push(sleep_ref.into());
        Ok(())
    }
}

async fn slept_before(
    dir: &std::path::Path,
    provider: std::sync::Arc<Snapshots>,
) -> (HubRef, Project, MachineId) {
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    hub.providers().add(provider);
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
    (hub, p, m)
}

#[tokio::test]
async fn a_sleep_the_database_cannot_record_leaves_the_machine_running() {
    let dir = tempfile::tempdir().unwrap();
    let provider = std::sync::Arc::new(Snapshots::default());
    let (hub, p, m) = slept_before(dir.path(), provider.clone()).await;
    corra_core::packed::open(dir.path().join("corra.db"))
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER no_sleep_ref BEFORE UPDATE OF sleep_ref ON machines
             BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;",
        )
        .unwrap();

    corra_hub::lifecycle::sleep_project(&hub, p.id)
        .await
        .unwrap_err();

    assert_eq!(
        hub.db().machine_sleep_ref(m).await.unwrap().as_deref(),
        Some("snap-old")
    );
    assert_eq!(*provider.destroyed.lock().unwrap(), Vec::<String>::new());
    assert_eq!(
        hub.db().machine(m).await.unwrap().unwrap().status,
        MachineStatus::Connected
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

#[tokio::test]
async fn a_lost_answer_to_the_delete_keeps_the_new_sleep() {
    let dir = tempfile::tempdir().unwrap();
    let provider = std::sync::Arc::new(Snapshots {
        lose_the_answer: true.into(),
        ..Default::default()
    });
    let (hub, p, m) = slept_before(dir.path(), provider.clone()).await;

    corra_hub::lifecycle::sleep_project(&hub, p.id)
        .await
        .unwrap_err();

    assert_eq!(*provider.destroyed.lock().unwrap(), vec!["box-1"]);
    assert_eq!(
        hub.db().machine_sleep_ref(m).await.unwrap().as_deref(),
        Some("snap-new")
    );
    assert_eq!(*provider.forgotten.lock().unwrap(), vec!["snap-old"]);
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
    corra_hub::lifecycle::delete_machine(&hub, m)
        .await
        .unwrap_err();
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

#[tokio::test]
async fn an_open_thread_lets_its_machine_sleep_and_a_waiting_question_holds_it_an_hour() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, p, m) = flaky_hub(dir.path(), snapshots()).await;
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(m),
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Waiting,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 0,
        updated_at: now_ms(),
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    hub.watch(t.id, true);
    let after = async |minutes: i64| {
        hub.touch_machine_at(m, now_ms() - minutes * 60 * 1000);
        corra_hub::lifecycle::sweep(&hub).await.unwrap();
        hub.db().machine(m).await.unwrap().unwrap().status
    };
    assert_eq!(after(59).await, MachineStatus::Connected);
    let answered = hub.db().modify_thread(t.id, |t| {
        t.status = ThreadStatus::Idle;
        true
    });
    answered.await.unwrap();
    assert_eq!(after(14).await, MachineStatus::Connected);
    assert_eq!(after(16).await, MachineStatus::Asleep);
}
