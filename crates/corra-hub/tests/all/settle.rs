use std::sync::{Arc, Mutex};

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
        || {},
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
            disk_gb: None,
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
        started_in: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    t
}

async fn change(
    hub: &HubRef,
    machine: MachineId,
    caller: ThreadId,
    input: Value,
) -> anyhow::Result<Value> {
    corra_hub::tools::call(hub, machine, caller, "turn", "threads.change", input).await
}

async fn settle(
    hub: &HubRef,
    machine: MachineId,
    caller: ThreadId,
    target: ThreadId,
    settled: bool,
) -> anyhow::Result<Value> {
    let input = json!({ "threads": [target.to_string()], "settled": settled });
    change(hub, machine, caller, input).await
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

    settle(&hub, m_alpha, caller.id, peer.id, true)
        .await
        .unwrap();
    assert!(settled_at(&hub, peer.id).await.is_some());
    assert_eq!(hub.follower(peer.id).await, None);

    let h = &hub;
    crate::until(&hub, "the fresh machine retiring", move || async move {
        h.db().machine(m_fresh).await.unwrap().unwrap().status == MachineStatus::Destroyed
    })
    .await;
    assert_eq!(*cloud.destroyed.lock().unwrap(), vec!["ref-fresh"]);
    assert!(!hub.is_ephemeral(m_fresh).await);
    assert_eq!(
        hub.db().machine(m_alpha).await.unwrap().unwrap().status,
        MachineStatus::Connected
    );

    settle(&hub, m_alpha, caller.id, peer.id, false)
        .await
        .unwrap();
    assert!(settled_at(&hub, peer.id).await.is_none());

    let own = settle(&hub, m_alpha, caller.id, caller.id, true).await;
    assert!(own.is_err());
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

    settle(&hub, m_alpha, outsider.id, foreign.id, true)
        .await
        .unwrap();
    assert!(settled_at(&hub, foreign.id).await.is_some());
    assert_eq!(hub.follower(foreign.id).await, Some(watcher.id));

    let refused = settle(&hub, m_alpha, outsider.id, helper.id, true).await;
    assert!(refused.is_err());
    assert!(settled_at(&hub, helper.id).await.is_none());

    settle(&hub, m_boss, manager.id, helper.id, true)
        .await
        .unwrap();
    assert!(settled_at(&hub, helper.id).await.is_some());
    settle(&hub, m_boss, manager.id, foreign.id, false)
        .await
        .unwrap();
    assert!(settled_at(&hub, foreign.id).await.is_none());
}

#[tokio::test]
async fn one_call_changes_many_threads_and_says_which_it_couldnt() {
    let (_dir, hub, _cloud) = test_hub().await;
    let alpha = project(&hub, "alpha", false).await;
    let beta = project(&hub, "beta", false).await;
    let boss = project(&hub, "boss", true).await;
    let m = machine(&hub, "m-alpha", alpha.id, None).await;
    let m_boss = machine(&hub, "m-boss", boss.id, None).await;
    let caller = thread(&hub, alpha.id, m, "caller").await;
    let one = thread(&hub, alpha.id, m, "one").await;
    let two = thread(&hub, alpha.id, m, "two").await;
    let secret = thread(&hub, boss.id, m_boss, "secret").await;
    let ids = [one.id, two.id, secret.id].map(|id| id.to_string());

    let done = json!({ "threads": ids, "project": "beta", "settled": true });
    let done = change(&hub, m, caller.id, done).await.unwrap();
    assert_eq!(done["changed"], 2);
    assert_eq!(done["failed"][0]["thread"], json!(secret.id.to_string()));
    for t in [one.id, two.id] {
        let t = hub.db().thread(t).await.unwrap().unwrap();
        assert_eq!((t.project, t.settled_at.is_some()), (beta.id, true));
    }
    assert!(settled_at(&hub, secret.id).await.is_none());

    let into_boss = json!({ "threads": [ids[0]], "project": "boss" });
    assert!(change(&hub, m, caller.id, into_boss).await.is_err());
    let both = json!({ "threads": [ids[0], ids[1]], "title": "Same" });
    assert!(change(&hub, m, caller.id, both).await.is_err());
    let name = json!({ "threads": [ids[0]], "title": "Better name", "pinned": true });
    change(&hub, m, caller.id, name).await.unwrap();
    let t = hub.db().thread(one.id).await.unwrap().unwrap();
    assert_eq!(
        (t.title.as_str(), t.pinned_at.is_some()),
        ("Better name", true)
    );
}

#[tokio::test]
async fn sub_threads_are_counted_with_the_thread_that_started_them() {
    let (_dir, hub, _cloud) = test_hub().await;
    let alpha = project(&hub, "alpha", false).await;
    let m = machine(&hub, "m-alpha", alpha.id, None).await;
    let lead = thread(&hub, alpha.id, m, "lead").await;
    for (title, status, settled) in [
        ("works", ThreadStatus::Running, false),
        ("done", ThreadStatus::Idle, true),
    ] {
        let mut t = lead.clone();
        t.id = new_id();
        t.title = title.into();
        t.status = status;
        t.session_id = None;
        t.nested = true;
        t.started_by = Some(lead.id);
        t.settled_at = settled.then_some(1);
        hub.db().insert_thread(&t).await.unwrap();
    }
    let list = async |input: Value| {
        let v = corra_hub::tools::call(&hub, m, lead.id, "turn", "threads.list", input)
            .await
            .unwrap();
        let titles: Vec<String> = v["threads"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["title"].as_str().unwrap().to_string())
            .collect();
        (titles, v)
    };
    let (titles, v) = list(json!({})).await;
    assert_eq!(titles, ["lead"]);
    assert_eq!(
        v["threads"][0]["sub_threads"],
        json!({ "total": 2, "working": 1, "settled": 1 })
    );
    assert_eq!(
        list(json!({ "settled": true })).await.0,
        Vec::<String>::new()
    );
    assert_eq!(list(json!({ "status": "running" })).await.0, ["lead"]);
    let mut mine = list(json!({ "started_by": "me" })).await.0;
    mine.sort();
    assert_eq!(mine, ["done", "works"]);
    let open = json!({ "started_by": lead.id.to_string(), "settled": false });
    assert_eq!(list(open).await.0, ["works"]);

    let quiet = |t: &mut Thread| {
        t.settled_at = Some(1);
        true
    };
    hub.db().modify_thread(lead.id, quiet).await.unwrap();
    assert_eq!(list(json!({})).await.0, ["lead"]);
}
