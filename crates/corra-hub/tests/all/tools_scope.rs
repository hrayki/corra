use corra_hub::db::{Db, NewMachine};
use corra_hub::hub::{Hub, HubRef, NewProject};
use corra_hub::providers::Providers;
use corra_hub::secrets::Secrets;
use corra_proto::*;
use serde_json::json;

async fn test_hub() -> (tempfile::TempDir, HubRef) {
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
    (dir, hub)
}

async fn add_thread(hub: &HubRef, project: ProjectId, machine: MachineId, title: &str) -> Thread {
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
        worker: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    t
}

async fn cloud_project(hub: &HubRef, name: &str, trusted: bool) -> (Project, MachineId) {
    let p = hub
        .create_project(NewProject {
            name: name.into(),
            provider: Some("modal".into()),
            trusted,
            ..Default::default()
        })
        .await
        .unwrap();
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: format!("m-{name}"),
            provider: "modal".into(),
            kind: Some("vm".into()),
            status: MachineStatus::Connected,
            project: Some(p.id),
            size: "4x8".into(),
            token_hash: format!("h-{name}"),
            provider_ref: None,
        })
        .await
        .unwrap();
    (p, m.id)
}

#[tokio::test]
async fn a_normal_thread_reaches_every_project_but_controls_no_manager_thread() {
    let (_dir, hub) = test_hub().await;
    let (alpha, m_alpha) = cloud_project(&hub, "alpha", false).await;
    let (beta, m_beta) = cloud_project(&hub, "beta", false).await;
    let (ops, m_ops) = cloud_project(&hub, "ops", true).await;

    let defs = corra_hub::tools::defs_for(&hub, &alpha).await;
    let actions: Vec<&str> = defs.iter().map(|d| d.action.as_str()).collect();
    for expected in [
        "threads.list",
        "threads.read",
        "threads.start",
        "threads.send",
        "threads.stop",
        "threads.follow",
        "threads.settle",
    ] {
        assert!(actions.contains(&expected), "missing {expected}");
    }
    for forbidden in ["threads.move", "projects.list", "machines.list", "env.list"] {
        assert!(!actions.contains(&forbidden), "unexpected {forbidden}");
    }

    let caller = add_thread(&hub, alpha.id, m_alpha, "alpha caller").await;
    let foreign = add_thread(&hub, beta.id, m_beta, "beta work").await;
    let managed = add_thread(&hub, ops.id, m_ops, "ops work").await;
    for (t, text) in [(&foreign, "beta prompt"), (&managed, "ops prompt")] {
        hub.append(
            t.id,
            None,
            now_ms(),
            Event::TurnStarted {
                turn: "t1".into(),
                input: vec![InputPart::Text { text: text.into() }],
                settings: AgentSettings::default(),
                cause: None,
            },
        )
        .await
        .unwrap();
    }
    let call = |action: &'static str, input: serde_json::Value| {
        let hub = hub.clone();
        async move { corra_hub::tools::call(&hub, m_alpha, caller.id, "t1", action, input).await }
    };

    let list = call("threads.list", json!({})).await.unwrap();
    let projects: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["project"].as_str().unwrap())
        .collect();
    for name in ["alpha", "beta", "ops"] {
        assert!(projects.contains(&name), "{name} in {projects:?}");
    }
    for (t, asked) in [(&foreign, "beta prompt"), (&managed, "ops prompt")] {
        let read = call("threads.read", json!({ "thread": t.id.to_string() }))
            .await
            .unwrap();
        assert_eq!(read["turns"][0]["asked"], asked);
    }

    let followed = call(
        "threads.follow",
        json!({ "thread": foreign.id.to_string() }),
    )
    .await
    .unwrap();
    assert_eq!(followed["following"], "beta work");
    assert_eq!(hub.follower(foreign.id).await, Some(caller.id));
    let started = call(
        "threads.start",
        json!({ "project": "beta", "prompt": "help" }),
    )
    .await
    .unwrap();
    let child: ThreadId = started["thread"].as_str().unwrap().parse().unwrap();
    let child = hub.db().thread(child).await.unwrap().unwrap();
    assert_eq!(child.project, beta.id);

    let managed_id = managed.id.to_string();
    for (action, payload) in [
        (
            "threads.send",
            json!({ "thread": managed_id, "message": "hi" }),
        ),
        ("threads.stop", json!({ "thread": managed_id })),
        ("threads.follow", json!({ "thread": managed_id })),
        ("threads.settle", json!({ "thread": managed_id })),
        ("threads.start", json!({ "project": "ops", "prompt": "hi" })),
        ("threads.start", json!({ "on": "m-ops", "prompt": "hi" })),
        ("projects.list", json!({})),
        ("env.list", json!({})),
    ] {
        let refused = call(action, payload).await;
        assert!(refused.is_err(), "{action} was let through: {refused:?}");
    }
    assert_eq!(hub.follower(managed.id).await, None);
    assert!(
        hub.db()
            .threads()
            .await
            .unwrap()
            .iter()
            .all(|t| t.project != ops.id || t.id == managed.id)
    );
}

#[tokio::test]
async fn a_normal_thread_controls_nothing_on_a_paired_computer_or_a_machine_holding_the_github_sign_in()
 {
    let (_dir, hub) = test_hub().await;
    let (alpha, m_alpha) = cloud_project(&hub, "alpha", false).await;
    let (beta, m_beta) = cloud_project(&hub, "beta", false).await;
    let (ops, _) = cloud_project(&hub, "ops", true).await;
    let caller = add_thread(&hub, alpha.id, m_alpha, "alpha caller").await;
    add_thread(&hub, ops.id, m_beta, "ops lead").await;
    let parked = add_thread(&hub, beta.id, m_beta, "beta parked").await;
    hub.change_thread(
        parked.id,
        corra_hub::hub::ThreadChange {
            settled: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(hub.holds_github(m_beta).await.unwrap());

    let laptop = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            status: MachineStatus::Connected,
            project: None,
            size: String::new(),
            token_hash: "laptop-hash".into(),
            provider_ref: None,
        })
        .await
        .unwrap();
    let home = hub.computer_project(laptop.id).await.unwrap();
    let local = add_thread(&hub, home.id, laptop.id, "on the laptop").await;

    let call = |from: &Thread, action: &'static str, input: serde_json::Value| {
        let (hub, thread, machine) = (hub.clone(), from.id, from.machine.unwrap());
        async move { corra_hub::tools::call(&hub, machine, thread, "t1", action, input).await }
    };
    let (parked_id, local_id) = (parked.id.to_string(), local.id.to_string());
    for (action, payload, why) in [
        (
            "threads.send",
            json!({ "thread": parked_id, "message": "hi" }),
            "holding the hub's GitHub sign-in",
        ),
        (
            "threads.settle",
            json!({ "thread": parked_id, "settled": false }),
            "holding the hub's GitHub sign-in",
        ),
        (
            "threads.send",
            json!({ "thread": local_id, "message": "hi" }),
            "paired computer",
        ),
        (
            "threads.start",
            json!({ "project": home.name, "prompt": "hi" }),
            "paired computer",
        ),
        (
            "threads.start",
            json!({ "on": "laptop", "prompt": "hi" }),
            "paired computer",
        ),
    ] {
        let refused = call(&caller, action, payload.clone()).await;
        let err = refused
            .as_ref()
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(err.contains(why), "{action} {payload}: {refused:?}");
    }
    let parked = hub.db().thread(parked.id).await.unwrap().unwrap();
    assert!(parked.settled_at.is_some());
    assert!(
        hub.db()
            .threads()
            .await
            .unwrap()
            .iter()
            .all(|t| t.project != home.id || t.id == local.id)
    );

    let mine = call(&local, "threads.start", json!({ "prompt": "help" }))
        .await
        .unwrap();
    let child: ThreadId = mine["thread"].as_str().unwrap().parse().unwrap();
    let child = hub.db().thread(child).await.unwrap().unwrap();
    assert_eq!(
        child.machine,
        Some(laptop.id),
        "its own computer is in reach"
    );
}

#[tokio::test]
async fn a_manager_thread_and_a_normal_thread_never_share_a_cloud_machine() {
    let (_dir, hub) = test_hub().await;
    let (web, m_web) = cloud_project(&hub, "web", false).await;
    let (ops, m_ops) = cloud_project(&hub, "ops", true).await;
    let work = add_thread(&hub, web.id, m_web, "web work").await;
    let lead = add_thread(&hub, ops.id, m_ops, "ops lead").await;
    let start = |p: &Project, m: MachineId| {
        let (hub, project) = (hub.clone(), p.id);
        async move {
            hub.create_thread_full(
                project,
                AgentKind::Claude,
                Some(m),
                corra_hub::hub::Cwd::Project,
                AgentSettings::default(),
                vec![InputPart::Text { text: "hi".into() }],
                false,
                None,
            )
            .await
            .map_err(|e| e.to_string())
        }
    };
    let with_normal = "m-web has open threads of projects that aren't managers";
    let with_manager = "m-ops has open manager threads";

    let refused = start(&ops, m_web).await.unwrap_err();
    assert!(refused.contains(with_normal), "{refused}");
    let refused = start(&web, m_ops).await.unwrap_err();
    assert!(refused.contains(with_manager), "{refused}");
    let placed = corra_hub::tools::call(
        &hub,
        m_ops,
        lead.id,
        "t1",
        "threads.start",
        json!({ "project": "ops", "on": "m-web", "prompt": "hi" }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(placed.contains(with_normal), "{placed}");

    hub.set_thread_status(work.id, ThreadStatus::Running)
        .await
        .unwrap();
    hub.change_thread(
        work.id,
        corra_hub::hub::ThreadChange {
            settled: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let refused = start(&ops, m_web).await.unwrap_err();
    assert!(
        refused.contains(with_normal),
        "a turn still runs: {refused}"
    );
    hub.set_thread_status(work.id, ThreadStatus::Idle)
        .await
        .unwrap();
    start(&ops, m_web).await.unwrap();
    let reopened = hub
        .change_thread(
            work.id,
            corra_hub::hub::ThreadChange {
                settled: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        reopened.contains("m-web has open manager threads"),
        "{reopened}"
    );

    let laptop = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            status: MachineStatus::Connected,
            project: None,
            size: String::new(),
            token_hash: "laptop-hash".into(),
            provider_ref: None,
        })
        .await
        .unwrap();
    add_thread(&hub, web.id, laptop.id, "web on the laptop").await;
    start(&ops, laptop.id).await.unwrap();
}

#[test]
fn runner_update_pending_reflects_connected_build_mismatch() {
    let base = Machine {
        id: new_id(),
        name: "m1".into(),
        provider: "modal".into(),
        kind: Some("vm".into()),
        status: MachineStatus::Connected,
        project: None,
        size: "4x8".into(),
        info: Some(MachineInfo {
            runner_build: Some("old-sha".into()),
            ..Default::default()
        }),
        created_at: 0,
        last_seen: None,
        update_pending: false,
        sleeping: false,
        ephemeral: false,
        expires_at: None,
        use_hub_logins: false,
        apply_setup: false,
    };

    assert!(Hub::machine_update_pending(&base, Some("new-sha")));
    assert!(!Hub::machine_update_pending(&base, Some("old-sha")));
    assert!(!Hub::machine_update_pending(&base, None));

    let asleep = Machine {
        status: MachineStatus::Asleep,
        ..base.clone()
    };
    assert!(!Hub::machine_update_pending(&asleep, Some("new-sha")));

    let legacy = Machine {
        info: Some(MachineInfo {
            runner_build: None,
            ..Default::default()
        }),
        ..base
    };
    assert!(Hub::machine_update_pending(&legacy, Some("new-sha")));
}

#[tokio::test]
async fn a_computer_hosting_a_manager_project_gives_manager_tools_only_to_its_threads() {
    let (_dir, hub) = test_hub().await;
    let laptop = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            status: MachineStatus::Connected,
            project: None,
            size: String::new(),
            token_hash: "laptop-hash".into(),
            provider_ref: None,
        })
        .await
        .unwrap();
    let on_laptop = async |name: &str, trusted: bool| {
        hub.create_project(NewProject {
            name: name.into(),
            machine: Some(laptop.id),
            trusted,
            ..Default::default()
        })
        .await
        .unwrap()
    };
    let manager = on_laptop("manager", true).await;
    let app = on_laptop("app", false).await;
    let lead = add_thread(&hub, manager.id, laptop.id, "lead").await;
    let worker = add_thread(&hub, app.id, laptop.id, "worker").await;

    let has = async |p: &Project| {
        corra_hub::tools::defs_for(&hub, p)
            .await
            .iter()
            .any(|d| d.action == "projects.list")
    };
    assert!(has(&manager).await);
    assert!(
        !has(&app).await,
        "a thread of another project on the same computer got manager tools"
    );
    let call = |thread: ThreadId| {
        corra_hub::tools::call(&hub, laptop.id, thread, "", "projects.list", json!({}))
    };
    assert!(call(lead.id).await.is_ok());
    let refused = call(worker.id).await.unwrap_err();
    assert!(refused.to_string().contains("unknown tool"), "{refused:#}");
}
