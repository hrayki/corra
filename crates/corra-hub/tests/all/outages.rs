use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use anyhow::{Result, bail};
use async_trait::async_trait;
use corra_hub::db::{Checkpoints, Db, NewMachine};
use corra_hub::hub::{EphemeralMachine, Hub, HubRef, NewProject};
use corra_hub::lifecycle;
use corra_hub::providers::{
    CreateRequest, Credential, Description, Provider, ProviderStatus, Providers, http,
};
use corra_hub::secrets::Secrets;
use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use tokio::sync::{Notify, mpsc};

use super::wake::{notices, thread};

const KEY: &str = "cloud.key";

#[derive(Default)]
struct Cloud {
    copies_disk: bool,
    cant_change: Mutex<bool>,
    never_deletes: Mutex<bool>,
    hangs_on: Mutex<Option<String>>,
    asked: Notify,
    answers: Notify,
    left: Mutex<HashSet<String>>,
}

impl Cloud {
    fn changes(&self) -> Result<()> {
        if *self.cant_change.lock().unwrap() {
            bail!("no answer");
        }
        Ok(())
    }

    fn has(&self, what: &str) -> bool {
        self.left.lock().unwrap().contains(what)
    }
}

#[async_trait]
impl Provider for Cloud {
    fn name(&self) -> &'static str {
        "cloud"
    }
    fn describe(&self) -> Description {
        Description {
            label: "Cloud",
            about: "",
            keys_url: None,
            credentials: &[Credential {
                name: KEY,
                label: "key",
                hint: "",
                optional: false,
                check: None,
            }],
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
        !self.copies_disk
    }
    async fn create(&self, _hub: &Hub, _req: CreateRequest) -> Result<String> {
        bail!("no room")
    }
    async fn sleep(&self, _hub: &Hub, r: &str) -> Result<String> {
        self.changes()?;
        let hangs = self.hangs_on.lock().unwrap().as_deref() == Some(r);
        if hangs {
            self.asked.notify_one();
            self.answers.notified().await;
        }
        if !self.copies_disk {
            return Ok(r.into());
        }
        let copy = format!("copy of {r}");
        self.left.lock().unwrap().insert(copy.clone());
        Ok(copy)
    }
    async fn destroy(&self, _hub: &Hub, r: &str) -> Result<()> {
        self.changes()?;
        let hangs = *self.never_deletes.lock().unwrap();
        if hangs {
            std::future::pending::<()>().await;
        }
        self.left.lock().unwrap().remove(r);
        Ok(())
    }
    async fn forget(&self, hub: &Hub, r: &str) -> Result<()> {
        self.destroy(hub, r).await
    }
    async fn status(&self, hub: &Hub, r: &str) -> Result<ProviderStatus> {
        let mine = http::secret(hub, KEY).await? == "mine";
        Ok(match mine && self.has(r) {
            true => ProviderStatus::Running,
            false => ProviderStatus::Gone,
        })
    }
}

async fn hub_with(dir: &std::path::Path, cloud: Cloud) -> (HubRef, Arc<Cloud>) {
    let db = Db::open(&dir.join("corra.db"), Checkpoints::Sqlite, || {}).unwrap();
    let secrets = Secrets::open(db.clone(), dir).await.unwrap();
    let hub = Hub::new(
        db,
        Providers::new("http://127.0.0.1:1".into()),
        secrets,
        dir.to_path_buf(),
        corra_hub::blobs::Store::new(dir, None),
    );
    let cloud = Arc::new(cloud);
    hub.providers().add(cloud.clone());
    hub.secrets().set(KEY, "mine").await.unwrap();
    (hub, cloud)
}

async fn project(hub: &HubRef, name: &str) -> Project {
    let new = NewProject {
        name: name.into(),
        provider: Some("cloud".into()),
        ..Default::default()
    };
    hub.create_project(new).await.unwrap()
}

type Runner = (
    mpsc::UnboundedSender<HubMsg>,
    mpsc::UnboundedReceiver<HubMsg>,
);

async fn awake(hub: &HubRef, cloud: &Cloud, p: &Project) -> (Machine, Runner) {
    let r = format!("box of {}", p.name);
    cloud.left.lock().unwrap().insert(r.clone());
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: r.clone(),
            provider: "cloud".into(),
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: r.clone(),
            provider_ref: Some(r),
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    let (tx, mut asked) = mpsc::unbounded_channel();
    hub.attach_runner(m.id, tx.clone(), Default::default())
        .await;
    let (rest, heard) = mpsc::unbounded_channel();
    let (answers, id, back) = (hub.clone(), m.id, tx.clone());
    tokio::spawn(async move {
        while let Some(msg) = asked.recv().await {
            if let HubMsg::Request { id: request, .. } = msg {
                let done = RunnerMsg::Reply {
                    id: request,
                    ok: Some(serde_json::json!({})),
                    err: None,
                };
                answers.from_runner(id, &back, done).await.unwrap();
            } else if rest.send(msg).is_err() {
                return;
            }
        }
    });
    hub.db()
        .set_machine_awake(m.id, Some(now_ms()))
        .await
        .unwrap();
    (m, (tx, heard))
}

async fn status(hub: &HubRef, m: &Machine) -> MachineStatus {
    hub.db().machine(m.id).await.unwrap().unwrap().status
}

async fn is(hub: &HubRef, t: ThreadId, status: ThreadStatus) {
    hub.db()
        .change_thread(t, move |t| {
            t.status = status;
            t.session_id = Some("s".into());
            Some(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_sleep_that_fails_says_so_where_it_stopped_an_agent() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, cloud) = hub_with(dir.path(), Cloud::default()).await;
    let p = project(&hub, "a").await;
    let (m, _runner) = awake(&hub, &cloud, &p).await;
    let (waits, idle) = (thread(&hub, &p, m.id).await, thread(&hub, &p, m.id).await);
    is(&hub, waits, ThreadStatus::Waiting).await;
    *cloud.cant_change.lock().unwrap() = true;

    lifecycle::sleep_project(&hub, p.id).await.unwrap_err();

    assert_eq!(status(&hub, &m).await, MachineStatus::Connected);
    let row = hub.db().thread(waits).await.unwrap().unwrap();
    assert_eq!(row.status, ThreadStatus::Idle);
    assert_eq!(notices(&hub, waits).await.len(), 1);
    assert!(notices(&hub, idle).await.is_empty());
    let mut shown = m.clone();
    hub.decorate_machine(&mut shown);
    assert_eq!(shown.trouble.as_ref().unwrap().step, MachineStep::Sleep);

    *cloud.cant_change.lock().unwrap() = false;
    lifecycle::sleep_project(&hub, p.id).await.unwrap();
    hub.decorate_machine(&mut shown);
    assert_eq!(shown.trouble, None);
}

#[tokio::test]
async fn an_agent_keeps_working_when_its_provider_answers_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, cloud) = hub_with(dir.path(), Cloud::default()).await;
    let p = project(&hub, "a").await;
    let (m, _runner) = awake(&hub, &cloud, &p).await;
    let t = thread(&hub, &p, m.id).await;
    is(&hub, t, ThreadStatus::Running).await;
    hub.secrets().delete(KEY).await.unwrap();

    lifecycle::sleep_project(&hub, p.id).await.unwrap_err();

    let row = hub.db().thread(t).await.unwrap().unwrap();
    assert_eq!(row.status, ThreadStatus::Running);
    assert!(notices(&hub, t).await.is_empty());
}

#[tokio::test]
async fn a_machine_deleted_while_its_disk_is_copied_leaves_no_copy() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud {
        copies_disk: true,
        hangs_on: Mutex::new(Some("box of a".into())),
        ..Default::default()
    };
    let (hub, cloud) = hub_with(dir.path(), cloud).await;
    let p = project(&hub, "a").await;
    let (m, _runner) = awake(&hub, &cloud, &p).await;
    let sleeping = {
        let (hub, p) = (hub.clone(), p.id);
        tokio::spawn(async move { lifecycle::sleep_project(&hub, p).await })
    };
    cloud.asked.notified().await;
    lifecycle::delete_machine(&hub, m.id).await.unwrap();
    cloud.answers.notify_one();
    sleeping.await.unwrap().unwrap();

    assert_eq!(status(&hub, &m).await, MachineStatus::Destroyed);
    assert_eq!(*cloud.left.lock().unwrap(), HashSet::new());
}

#[tokio::test]
async fn a_machine_that_wont_sleep_doesnt_keep_the_others_awake() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud {
        hangs_on: Mutex::new(Some("box of a".into())),
        ..Default::default()
    };
    let (hub, cloud) = hub_with(dir.path(), cloud).await;
    let (a, b) = (project(&hub, "a").await, project(&hub, "b").await);
    let (stuck, _one) = awake(&hub, &cloud, &a).await;
    let (other, _two) = awake(&hub, &cloud, &b).await;
    for m in [&stuck, &other] {
        hub.touch_machine_at(m.id, now_ms() - 24 * 3_600_000);
    }
    let sweeping = {
        let hub = hub.clone();
        tokio::spawn(async move { lifecycle::sweep(&hub).await })
    };
    crate::until(&hub, "the other machine to sleep", || async {
        status(&hub, &other).await == MachineStatus::Asleep
    })
    .await;
    assert_eq!(status(&hub, &stuck).await, MachineStatus::Connected);
    cloud.answers.notify_one();
    sweeping.await.unwrap().unwrap();
    assert_eq!(status(&hub, &stuck).await, MachineStatus::Asleep);
}

#[tokio::test]
async fn a_key_that_doesnt_reach_the_machines_made_with_the_last_one_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, cloud) = hub_with(dir.path(), Cloud::default()).await;
    hub.set_credential(KEY, "somebody else's").await.unwrap();
    hub.set_credential(KEY, "mine").await.unwrap();
    let p = project(&hub, "a").await;
    let (m, _runner) = awake(&hub, &cloud, &p).await;
    hub.set_credential(KEY, "somebody else's")
        .await
        .unwrap_err();
    let kept = hub.secrets().get(KEY).await.unwrap();
    assert_eq!(kept.as_deref(), Some("mine"));

    cloud.left.lock().unwrap().clear();
    hub.set_credential(KEY, "somebody else's").await.unwrap();
    hub.set_credential(KEY, "mine").await.unwrap();
    cloud.left.lock().unwrap().insert(m.name.clone());
    hub.delete_credential(KEY).await.unwrap();
    hub.set_credential(KEY, "somebody else's").await.unwrap();
}

#[tokio::test]
async fn a_machine_with_an_unsaved_conversation_goes_only_when_told_to_anyway() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, cloud) = hub_with(dir.path(), Cloud::default()).await;
    let p = project(&hub, "a").await;
    let (m, (tx, mut rx)) = awake(&hub, &cloud, &p).await;
    let t = thread(&hub, &p, m.id).await;
    is(&hub, t, ThreadStatus::Idle).await;
    let saved = |error: Option<&str>| RunnerMsg::Saved {
        thread: t,
        ok: error.is_none(),
        error: error.map(String::from),
    };
    hub.from_runner(m.id, &tx, saved(Some("offline")))
        .await
        .unwrap();
    let mut try_with = async |error: Option<&str>| {
        let deleting = lifecycle::delete_once_saved(&hub, m.id);
        let answering = async {
            while !matches!(rx.recv().await, Some(HubMsg::SaveSessions { .. })) {}
            hub.from_runner(m.id, &tx, saved(error)).await.unwrap();
        };
        let (left, ()) = tokio::join!(deleting, answering);
        left.unwrap()
    };

    let left = try_with(Some("still offline")).await;
    assert_eq!(left.iter().map(|t| t.id).collect::<Vec<_>>(), [t]);
    assert_eq!(status(&hub, &m).await, MachineStatus::Connected);

    hub.detach_runner(m.id);
    let left = lifecycle::reset_project(&hub, p.id, false).await.unwrap();
    assert_eq!(left.len(), 1, "it can't be saved without its runner");
    lifecycle::reset_project(&hub, p.id, true).await.unwrap();
    assert_eq!(status(&hub, &m).await, MachineStatus::Destroyed);
}

#[tokio::test]
async fn a_temporary_machine_whose_time_is_up_tells_its_idle_thread() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, cloud) = hub_with(dir.path(), Cloud::default()).await;
    let p = project(&hub, "a").await;
    let (m, _runner) = awake(&hub, &cloud, &p).await;
    let t = thread(&hub, &p, m.id).await;
    let temporary = EphemeralMachine {
        thread: t,
        expires_at: now_ms() - 1,
    };
    hub.set_ephemeral(m.id, &temporary).await.unwrap();
    lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(status(&hub, &m).await, MachineStatus::Destroyed);
    assert_eq!(notices(&hub, t).await.len(), 1);
}

#[tokio::test]
async fn a_project_goes_though_its_machine_can_only_be_deleted_later() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, cloud) = hub_with(dir.path(), Cloud::default()).await;
    let p = project(&hub, "a").await;
    let (m, _runner) = awake(&hub, &cloud, &p).await;
    *cloud.cant_change.lock().unwrap() = true;
    hub.delete_project(p.id).await.unwrap();
    assert!(hub.db().project(p.id).await.unwrap().is_none());
    assert_eq!(status(&hub, &m).await, MachineStatus::Destroying);
    *cloud.cant_change.lock().unwrap() = false;
    while status(&hub, &m).await != MachineStatus::Destroyed {
        lifecycle::sweep(&hub).await.unwrap();
    }
    assert_eq!(*cloud.left.lock().unwrap(), HashSet::new());
}

#[tokio::test(start_paused = true)]
async fn a_project_goes_at_once_and_a_restarted_hub_still_deletes_its_machine() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, cloud) = hub_with(dir.path(), Cloud::default()).await;
    let p = project(&hub, "a").await;
    let (m, _runner) = awake(&hub, &cloud, &p).await;
    *cloud.never_deletes.lock().unwrap() = true;
    tokio::time::timeout(std::time::Duration::from_secs(60), hub.delete_project(p.id))
        .await
        .expect("deleting the project waited for its provider")
        .unwrap();
    assert!(hub.db().project(p.id).await.unwrap().is_none());
    assert_eq!(status(&hub, &m).await, MachineStatus::Destroying);
    drop(hub);

    let (hub, again) = hub_with(dir.path(), Cloud::default()).await;
    again.left.lock().unwrap().insert("box of a".into());
    lifecycle::sweep(&hub).await.unwrap();
    assert_eq!(status(&hub, &m).await, MachineStatus::Destroyed);
    assert!(!again.has("box of a"));
}

#[tokio::test(start_paused = true)]
async fn a_conversation_still_on_its_way_to_the_hub_is_waited_for_before_its_machine_goes() {
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let (hub, cloud) = hub_with(dir.path(), Cloud::default()).await;
    let p = project(&hub, "a").await;
    let (m, (tx, mut rx)) = awake(&hub, &cloud, &p).await;
    let t = thread(&hub, &p, m.id).await;
    is(&hub, t, ThreadStatus::Idle).await;
    let saved = |ok: bool| RunnerMsg::Saved {
        thread: t,
        ok,
        error: (!ok).then(|| "offline".into()),
    };
    hub.from_runner(m.id, &tx, saved(false)).await.unwrap();
    let sending = async {
        while !matches!(rx.recv().await, Some(HubMsg::SaveSessions { .. })) {}
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_secs(15)).await;
            hub.saves_move(m.id, 0);
        }
        hub.saves_move(m.id, 1600);
        tokio::time::sleep(Duration::from_secs(100)).await;
        hub.from_runner(m.id, &tx, saved(true)).await.unwrap();
    };
    let (left, ()) = tokio::join!(lifecycle::delete_once_saved(&hub, m.id), sending);
    assert!(left.unwrap().is_empty());
    assert_eq!(status(&hub, &m).await, MachineStatus::Destroyed);
}

#[tokio::test]
async fn a_machine_that_leaves_while_it_saves_is_waited_for_no_longer() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, cloud) = hub_with(dir.path(), Cloud::default()).await;
    let p = project(&hub, "a").await;
    let (m, _) = awake(&hub, &cloud, &p).await;
    let t = thread(&hub, &p, m.id).await;
    is(&hub, t, ThreadStatus::Idle).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let conn = hub
        .attach_runner(m.id, tx.clone(), Default::default())
        .await;
    let failed = RunnerMsg::Saved {
        thread: t,
        ok: false,
        error: Some("offline".into()),
    };
    hub.from_runner(m.id, &tx, failed).await.unwrap();
    let leaving = async {
        while !matches!(rx.recv().await, Some(HubMsg::SaveSessions { .. })) {}
        hub.runner_gone(m.id, conn, None).await;
    };
    let (left, ()) = tokio::join!(lifecycle::delete_once_saved(&hub, m.id), leaving);
    assert_eq!(left.unwrap().len(), 1);
}
