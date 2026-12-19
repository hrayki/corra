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
        nested: false,
        worktree: None,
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
    for forbidden in ["projects.list", "machines.list", "env.list"] {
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
    let projects: Vec<&str> = list["threads"]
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
        assert_eq!(read["asked"], asked);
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
    let child: ThreadId = started["threads"][0]["thread"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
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
async fn a_normal_thread_starts_no_thread_of_any_kind_in_a_manager_project() {
    let (_dir, hub) = test_hub().await;
    let (alpha, m_alpha) = cloud_project(&hub, "alpha", false).await;
    let (ops, _) = cloud_project(&hub, "ops", true).await;
    let caller = add_thread(&hub, alpha.id, m_alpha, "alpha caller").await;
    let call = |input: serde_json::Value| {
        let hub = hub.clone();
        async move {
            corra_hub::tools::call(&hub, m_alpha, caller.id, "t1", "threads.start", input).await
        }
    };
    let in_ops = "a manager project, which only manager threads can start threads in";
    let on_ops = "only manager threads can start threads there from another machine";
    for (payload, why) in [
        (json!({ "project": "ops", "prompt": "hi" }), in_ops),
        (
            json!({ "project": "ops", "prompt": "hi", "under_me": true }),
            in_ops,
        ),
        (
            json!({ "project": "ops", "prompt": "hi", "workspace": "fresh" }),
            in_ops,
        ),
        (
            json!({ "project": "ops", "on": "m-alpha", "prompt": "hi", "workspace": "worktree" }),
            in_ops,
        ),
        (
            json!({ "project": "ops", "threads": [{ "prompt": "a" }, { "prompt": "b" }] }),
            in_ops,
        ),
        (json!({ "on": "m-ops", "prompt": "hi" }), on_ops),
        (
            json!({ "on": "m-ops", "prompt": "hi", "under_me": true }),
            on_ops,
        ),
        (
            json!({ "on": "m-ops", "threads": [{ "prompt": "a" }, { "prompt": "b" }], "wake": "each" }),
            on_ops,
        ),
    ] {
        let refused = call(payload.clone()).await;
        let err = refused
            .as_ref()
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(err.contains(why), "{payload}: {refused:?}");
    }
    assert!(
        hub.db()
            .threads()
            .await
            .unwrap()
            .iter()
            .all(|t| t.project != ops.id),
        "a thread was started in the manager project"
    );
}

async fn paired_laptop(hub: &HubRef) -> (Machine, Project) {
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
    (laptop, home)
}

#[tokio::test]
async fn a_normal_thread_starts_no_thread_of_any_kind_on_another_paired_computer() {
    let (_dir, hub) = test_hub().await;
    let (alpha, m_alpha) = cloud_project(&hub, "alpha", false).await;
    let caller = add_thread(&hub, alpha.id, m_alpha, "alpha caller").await;
    let (_, home) = paired_laptop(&hub).await;
    for payload in [
        json!({ "on": "laptop", "prompt": "hi", "under_me": true }),
        json!({ "on": "laptop", "prompt": "hi", "workspace": "worktree" }),
        json!({ "on": "laptop", "threads": [{ "prompt": "a" }, { "prompt": "b" }], "wake": "never" }),
        json!({ "project": home.name, "threads": [{ "prompt": "a" }, { "prompt": "b" }] }),
    ] {
        let refused = corra_hub::tools::call(
            &hub,
            m_alpha,
            caller.id,
            "t1",
            "threads.start",
            payload.clone(),
        )
        .await;
        let err = refused
            .as_ref()
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(
            err.contains("is a paired computer"),
            "{payload}: {refused:?}"
        );
    }
    assert!(
        hub.db()
            .threads()
            .await
            .unwrap()
            .iter()
            .all(|t| t.project != home.id),
        "a thread was started on the paired computer"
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

    let (laptop, home) = paired_laptop(&hub).await;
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
    let child: ThreadId = mine["threads"][0]["thread"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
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
            hub.create_thread(
                corra_hub::hub::NewThread {
                    machine: Some(m),
                    ..corra_hub::hub::NewThread::new(project, AgentKind::Claude)
                },
                vec![InputPart::Text { text: "hi".into() }],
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
    for payload in [
        json!({ "project": "ops", "on": "m-web", "prompt": "hi" }),
        json!({ "project": "ops", "on": "m-web", "prompt": "hi", "under_me": true }),
        json!({ "project": "ops", "on": "m-web", "threads": [{ "prompt": "a" }, { "prompt": "b" }] }),
    ] {
        let placed = corra_hub::tools::call(&hub, m_ops, lead.id, "t1", "threads.start", payload)
            .await
            .unwrap_err()
            .to_string();
        assert!(placed.contains(with_normal), "{placed}");
    }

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
    let starts = async |p: &Project| {
        corra_hub::tools::defs_for(&hub, p)
            .await
            .into_iter()
            .find(|d| d.action == "threads.start")
            .unwrap()
            .description
    };
    assert!(
        starts(&app)
            .await
            .contains("in any project but a manager one")
    );
    assert!(starts(&manager).await.contains("in any project."));
    let call = |thread: ThreadId| {
        corra_hub::tools::call(&hub, laptop.id, thread, "", "projects.list", json!({}))
    };
    assert!(call(lead.id).await.is_ok());
    let refused = call(worker.id).await.unwrap_err().to_string();
    assert!(refused.contains("no tool projects_list"), "{refused}");
    assert!(
        refused.contains("github_list") && !refused.contains("projects_save"),
        "{refused}"
    );
}

#[tokio::test]
async fn a_turn_calling_a_tool_that_was_renamed_hears_the_current_names() {
    let (_dir, hub) = test_hub().await;
    let (ops, m) = cloud_project(&hub, "ops", true).await;
    let caller = add_thread(&hub, ops.id, m, "manager").await;
    for old in ["github.pr.list", "github.issue.view", "projects.create"] {
        let refused = corra_hub::tools::call(&hub, m, caller.id, "t1", old, json!({}))
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains("tools changed"), "{refused}");
        assert!(
            refused.contains("github_list, github_view") && refused.contains("projects_save"),
            "{refused}"
        );
    }
}

#[tokio::test]
async fn the_thread_list_shows_open_threads_latest_first_a_page_at_a_time() {
    let (_dir, hub) = test_hub().await;
    let (alpha, m) = cloud_project(&hub, "alpha", false).await;
    let caller = add_thread(&hub, alpha.id, m, "caller").await;
    for i in 0..40 {
        let t = add_thread(&hub, alpha.id, m, &format!("t{i:02}")).await;
        hub.db()
            .modify_thread(t.id, move |t| {
                t.updated_at = 1_000_000 + i;
                t.settled_at = (i % 10 == 0).then_some(1);
                true
            })
            .await
            .unwrap();
    }
    let call = |input: serde_json::Value| {
        let hub = hub.clone();
        async move {
            corra_hub::tools::call(&hub, m, caller.id, "t1", "threads.list", input)
                .await
                .unwrap()
        }
    };
    let titles = |v: &serde_json::Value| -> Vec<String> {
        v["threads"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["title"].as_str().unwrap().to_string())
            .collect()
    };

    let first = call(json!({})).await;
    assert_eq!(
        (first["page"].as_u64(), first["pages"].as_u64()),
        (Some(1), Some(2))
    );
    let shown = titles(&first);
    assert_eq!(shown.len(), 30);
    assert_eq!(&shown[..3], ["caller", "t39", "t38"]);
    assert!(!shown.contains(&"t30".to_string()));
    let second = titles(&call(json!({ "page": 2 })).await);
    assert_eq!(second.len(), 7);
    assert_eq!(second.last().map(String::as_str), Some("t01"));

    let settled = call(json!({ "settled": true, "limit": 2 })).await;
    assert_eq!(titles(&settled), ["t30", "t20"]);
    assert_eq!(settled["pages"], 2);
    assert_eq!(settled["threads"][0]["settled"], true);
    assert!(first["threads"][1].get("settled").is_none());
    assert!(
        first["threads"][1]
            .as_object()
            .unwrap()
            .values()
            .all(|v| !v.is_null()),
        "{}",
        first["threads"][1]
    );
}

#[tokio::test]
async fn a_manager_creates_a_project_and_changes_it_with_one_tool() {
    let (_dir, hub) = test_hub().await;
    let (ops, m) = cloud_project(&hub, "ops", true).await;
    let caller = add_thread(&hub, ops.id, m, "manager").await;
    let call = |input: serde_json::Value| {
        let hub = hub.clone();
        async move { corra_hub::tools::call(&hub, m, caller.id, "t1", "projects.save", input).await }
    };

    let made = call(json!({ "project": "site", "create": true, "provider": "modal", "tools": ["node@22"], "repos": ["o/site"] }))
        .await
        .unwrap();
    assert_eq!(
        (made["name"].as_str(), made["provider"].as_str()),
        (Some("site"), Some("modal"))
    );
    let changed = call(json!({ "project": "site", "packages": ["ffmpeg"] }))
        .await
        .unwrap();
    assert_eq!(changed["tools"], json!(["node@22"]));
    assert_eq!(changed["packages"], json!(["ffmpeg"]));
    assert_eq!(changed["repos"], json!(["o/site"]));
    assert!(
        call(json!({ "project": "nope", "packages": [] }))
            .await
            .is_err()
    );
    assert!(
        call(json!({ "project": "site", "create": true }))
            .await
            .is_err()
    );
    let paired =
        call(json!({ "project": "laptop", "create": true, "provider": EXISTING_PROVIDER }))
            .await
            .unwrap_err();
    assert!(paired.to_string().contains("use one of: "), "{paired}");
    assert!(hub.db().project_by_name("laptop").await.unwrap().is_none());
}

#[tokio::test]
async fn projects_save_takes_disk_gb_for_providers_with_disks() {
    let (_dir, hub) = test_hub().await;
    let (ops, m) = cloud_project(&hub, "ops", true).await;
    let caller = add_thread(&hub, ops.id, m, "manager").await;
    let call = |action: &'static str, input: serde_json::Value| {
        let hub = hub.clone();
        async move { corra_hub::tools::call(&hub, m, caller.id, "t1", action, input).await }
    };
    let made = call(
        "projects.save",
        json!({
            "project": "perf", "create": true, "provider": "agent37",
            "kind": "performance", "size": "8x64", "disk_gb": 100
        }),
    )
    .await
    .unwrap();
    assert_eq!(made["disk_gb"], 100);
    assert_eq!(made["kind"], "performance");
    let list = call("projects.list", json!({})).await.unwrap();
    let perf = list
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "perf")
        .unwrap();
    assert_eq!(perf["disk_gb"], 100);
    let refused = call(
        "projects.save",
        json!({ "project": "perf", "disk_gb": 101 }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(refused.contains("2 to 100 GB"), "{refused}");
    let lowered = call("projects.save", json!({ "project": "perf", "disk_gb": 60 }))
        .await
        .unwrap();
    assert_eq!(lowered["disk_gb"], 60);
    let modal = call(
        "projects.save",
        json!({ "project": "modapp", "create": true, "provider": "modal", "size": "4x8" }),
    )
    .await
    .unwrap();
    assert!(modal["disk_gb"].is_null());
    let refused = call(
        "projects.save",
        json!({ "project": "modapp", "disk_gb": 20 }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(refused.contains("doesn't take a disk size"), "{refused}");
}
