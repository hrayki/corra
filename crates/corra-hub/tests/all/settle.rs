use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use corra_hub::db::{Db, NewMachine};
use corra_hub::hub::{EphemeralMachine, Hub, HubRef, NewProject};
use corra_hub::providers::{Description, Provider, Providers};
use corra_hub::secrets::Secrets;
use corra_proto::*;
use serde_json::{Value, json};

#[derive(Default)]
struct Cloud {
    destroyed: Mutex<Vec<String>>,
}

#[async_trait]
impl Provider for Cloud {
    fn name(&self) -> &'static str {
        "settlecloud"
    }

    fn describe(&self) -> Description {
        Description {
            label: "SettleCloud",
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

    async fn destroy(&self, _hub: &Hub, provider_ref: &str) -> anyhow::Result<()> {
        self.destroyed
            .lock()
            .unwrap()
            .push(provider_ref.to_string());
        Ok(())
    }
}

async fn test_hub() -> (tempfile::TempDir, HubRef, Arc<Cloud>) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(
        &dir.path().join("corra.db"),
        corra_hub::db::Checkpoints::Sqlite,
    )
    .unwrap();
    let secrets = Secrets::open(db.clone(), dir.path()).await.unwrap();
    let hub = Hub::new(
        db,
        Providers::new("http://127.0.0.1".into()),
        secrets,
        dir.path().to_path_buf(),
        corra_hub::blobs::Store::new(dir.path(), None),
    );
    let cloud = Arc::new(Cloud::default());
    hub.providers().add(cloud.clone());
    (dir, hub, cloud)
}

async fn project(hub: &HubRef, name: &str, trusted: bool) -> Project {
    hub.create_project(NewProject {
        name: name.into(),
        provider: Some("settlecloud".into()),
        trusted,
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn machine(
    hub: &HubRef,
    name: &str,
    project: ProjectId,
    provider_ref: Option<&str>,
) -> MachineId {
    hub.db()
        .insert_machine(NewMachine {
            name: name.into(),
            provider: "settlecloud".into(),
            kind: None,
            status: MachineStatus::Connected,
            project: Some(project),
            size: "4x8".into(),
            token_hash: format!("hash-{name}"),
            provider_ref: provider_ref.map(String::from),
        })
        .await
        .unwrap()
        .id
}

async fn thread(hub: &HubRef, project: ProjectId, machine: MachineId, title: &str) -> Thread {
    let now = now_ms();
    let t = Thread {
        id: new_id(),
        project,
        title: title.into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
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
    hub.db().insert_thread(&t).await.unwrap();
    t
}

async fn settle(
    hub: &HubRef,
    machine: MachineId,
    caller: ThreadId,
    target: ThreadId,
    settled: Option<bool>,
) -> anyhow::Result<Value> {
    let mut input = json!({ "thread": target.to_string() });
    if let Some(s) = settled {
        input["settled"] = json!(s);
    }
    corra_hub::tools::call(hub, machine, caller, "turn", "threads.settle", input).await
}

async fn settled_at(hub: &HubRef, t: ThreadId) -> Option<i64> {
    hub.db().thread(t).await.unwrap().unwrap().settled_at
}

#[tokio::test]
async fn a_thread_settles_a_peer_it_follows_retires_its_fresh_machine_and_reopens_it() {
    let (_dir, hub, cloud) = test_hub().await;
    let alpha = project(&hub, "alpha", false).await;
    let m_alpha = machine(&hub, "m-alpha", alpha.id, None).await;
    let m_fresh = machine(&hub, "m-fresh", alpha.id, Some("ref-fresh")).await;
    let caller = thread(&hub, alpha.id, m_alpha, "caller").await;
    let peer = thread(&hub, alpha.id, m_fresh, "peer").await;
    hub.set_ephemeral(
        m_fresh,
        &EphemeralMachine {
            thread: peer.id,
            expires_at: now_ms() + 3_600_000,
        },
    )
    .await
    .unwrap();
    hub.set_follower(peer.id, Some(caller.id)).await;

    let defs = corra_hub::tools::defs_for(&hub, &alpha).await;
    assert!(defs.iter().any(|d| d.action == "threads.settle"));

    let done = settle(&hub, m_alpha, caller.id, peer.id, None)
        .await
        .unwrap();
    assert_eq!(done["settled"], true);
    assert_eq!(done["title"], "peer");
    assert!(settled_at(&hub, peer.id).await.is_some());
    assert_eq!(hub.follower(peer.id).await, None);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while hub.db().machine(m_fresh).await.unwrap().unwrap().status != MachineStatus::Destroyed {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the fresh machine was never retired"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(*cloud.destroyed.lock().unwrap(), vec!["ref-fresh"]);
    assert!(!hub.is_ephemeral(m_fresh).await);
    assert_eq!(
        hub.db().machine(m_alpha).await.unwrap().unwrap().status,
        MachineStatus::Connected
    );

    let reopened = settle(&hub, m_alpha, caller.id, peer.id, Some(false))
        .await
        .unwrap();
    assert_eq!(reopened["settled"], false);
    assert!(settled_at(&hub, peer.id).await.is_none());

    let own = settle(&hub, m_alpha, caller.id, caller.id, None)
        .await
        .unwrap_err();
    assert!(own.to_string().contains("this thread"), "{own}");
    assert!(settled_at(&hub, caller.id).await.is_none());
}

#[tokio::test]
async fn a_thread_settles_threads_in_other_projects_but_not_a_managers() {
    let (_dir, hub, _cloud) = test_hub().await;
    let alpha = project(&hub, "alpha", false).await;
    let beta = project(&hub, "beta", false).await;
    let boss = project(&hub, "boss", true).await;
    let m_alpha = machine(&hub, "m-alpha", alpha.id, None).await;
    let m_beta = machine(&hub, "m-beta", beta.id, None).await;
    let m_boss = machine(&hub, "m-boss", boss.id, None).await;
    let outsider = thread(&hub, alpha.id, m_alpha, "outsider").await;
    let foreign = thread(&hub, beta.id, m_beta, "foreign").await;
    let watcher = thread(&hub, beta.id, m_beta, "watcher").await;
    let manager = thread(&hub, boss.id, m_boss, "manager").await;
    let helper = thread(&hub, boss.id, m_boss, "helper").await;
    hub.set_follower(foreign.id, Some(watcher.id)).await;

    let done = settle(&hub, m_alpha, outsider.id, foreign.id, None)
        .await
        .unwrap();
    assert_eq!(done["settled"], true);
    assert!(settled_at(&hub, foreign.id).await.is_some());
    assert_eq!(hub.follower(foreign.id).await, Some(watcher.id));

    let refused = settle(&hub, m_alpha, outsider.id, helper.id, None)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("manager"), "{refused}");
    assert!(settled_at(&hub, helper.id).await.is_none());

    settle(&hub, m_boss, manager.id, helper.id, None)
        .await
        .unwrap();
    assert!(settled_at(&hub, helper.id).await.is_some());
    settle(&hub, m_boss, manager.id, foreign.id, Some(false))
        .await
        .unwrap();
    assert!(settled_at(&hub, foreign.id).await.is_none());
}
