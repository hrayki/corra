use corra_hub::db::{Db, NewMachine};
use corra_hub::hub::{EnvChange, Hub, HubRef, NewProject, ProjectChange};
use corra_hub::providers::Providers;
use corra_hub::secrets::Secrets;
use corra_proto::runner::{HubMsg, RunnerRequest};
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
        started_in: None,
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
            disk_gb: None,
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
        "threads.change",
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
        (
            "threads.change",
            json!({ "threads": [managed_id], "settled": true }),
        ),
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
    for payload in [
        json!({ "project": "ops", "prompt": "hi" }),
        json!({ "project": "ops", "prompt": "hi", "under_me": true }),
        json!({ "project": "ops", "prompt": "hi", "workspace": "fresh" }),
        json!({ "project": "ops", "on": "m-alpha", "prompt": "hi", "workspace": "worktree" }),
        json!({ "project": "ops", "threads": [{ "prompt": "a" }, { "prompt": "b" }] }),
        json!({ "on": "m-ops", "prompt": "hi" }),
        json!({ "on": "m-ops", "prompt": "hi", "under_me": true }),
        json!({ "on": "m-ops", "threads": [{ "prompt": "a" }, { "prompt": "b" }], "wake": "each" }),
    ] {
        let started = call(payload.clone()).await;
        assert!(started.is_err(), "{payload}: {started:?}");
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
            disk_gb: None,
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
        assert!(refused.is_err(), "{payload}: {refused:?}");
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
    for (action, payload) in [
        (
            "threads.send",
            json!({ "thread": parked_id, "message": "hi" }),
        ),
        (
            "threads.change",
            json!({ "threads": [parked_id], "settled": false }),
        ),
        (
            "threads.send",
            json!({ "thread": local_id, "message": "hi" }),
        ),
        (
            "threads.start",
            json!({ "project": home.name, "prompt": "hi" }),
        ),
        ("threads.start", json!({ "on": "laptop", "prompt": "hi" })),
    ] {
        let refused = call(&caller, action, payload.clone()).await;
        assert!(refused.is_err(), "{action} {payload}: {refused:?}");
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
        }
    };
    assert!(start(&ops, m_web).await.is_err());
    assert!(start(&web, m_ops).await.is_err());
    for payload in [
        json!({ "project": "ops", "on": "m-web", "prompt": "hi" }),
        json!({ "project": "ops", "on": "m-web", "prompt": "hi", "under_me": true }),
        json!({ "project": "ops", "on": "m-web", "threads": [{ "prompt": "a" }, { "prompt": "b" }] }),
    ] {
        let placed =
            corra_hub::tools::call(&hub, m_ops, lead.id, "t1", "threads.start", payload).await;
        assert!(placed.is_err(), "{placed:?}");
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
    assert!(start(&ops, m_web).await.is_err(), "a turn still runs");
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
        .await;
    assert!(reopened.is_err());

    let (laptop, _) = paired_laptop(&hub).await;
    add_thread(&hub, web.id, laptop.id, "web on the laptop").await;
    start(&ops, laptop.id).await.unwrap();
}

#[tokio::test]
async fn a_computer_hosting_a_manager_project_gives_manager_tools_only_to_its_threads() {
    let (_dir, hub) = test_hub().await;
    let (laptop, _) = paired_laptop(&hub).await;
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
    assert!(call(worker.id).await.is_err());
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

    let made = call(json!({ "project": "site", "create": true, "provider": "modal", "script": "mise use -g node@22\n", "repos": ["o/site"] }))
        .await
        .unwrap();
    assert_eq!(
        (made["name"].as_str(), made["provider"].as_str()),
        (Some("site"), Some("modal"))
    );
    let changed = call(json!({ "project": "site", "rules": "Be brief." }))
        .await
        .unwrap();
    assert_eq!(changed["script"], "mise use -g node@22\n");
    assert_eq!(changed["rules"], "Be brief.");
    assert_eq!(changed["repos"], json!(["o/site"]));
    assert!(
        call(json!({ "project": "nope", "rules": "" }))
            .await
            .is_err()
    );
    assert!(
        call(json!({ "project": "site", "create": true }))
            .await
            .is_err()
    );
    let paired =
        call(json!({ "project": "laptop", "create": true, "provider": EXISTING_PROVIDER })).await;
    assert!(paired.is_err());
    assert!(hub.db().project_by_name("laptop").await.unwrap().is_none());

    for wrong in [
        json!({ "size": "3x3" }),
        json!({ "env": ["NOPE"] }),
        json!({ "repos": ["website"] }),
        json!({ "repos": ["one/web", "two/web"] }),
        json!({ "allow_main": "sure" }),
        json!({ "repo": ["o/r"] }),
    ] {
        let mut new = wrong.clone();
        new["project"] = json!("half");
        new["create"] = json!(true);
        assert!(call(new).await.is_err(), "{wrong}");
        let made = hub.db().project_by_name("half").await.unwrap();
        assert!(made.is_none(), "{wrong} left a project behind");
    }

    let kept = json!({ "project": "site", "repos": ["o/web", "o/api"] });
    call(kept).await.unwrap();
    for wrong in [
        json!({ "provider": EXISTING_PROVIDER }),
        json!({ "env": ["NOPE"] }),
        json!({ "repos": ["web", "docs"] }),
    ] {
        let mut change = wrong.clone();
        change["project"] = json!("site");
        assert!(call(change).await.is_err(), "{wrong}");
    }
    let fewer = json!({ "project": "site", "repos": ["web"] });
    assert_eq!(call(fewer).await.unwrap()["repos"], json!(["o/web"]));
}

#[tokio::test]
async fn env_vars_attached_at_the_same_moment_all_stay() {
    let (_dir, hub) = test_hub().await;
    let (ops, m) = cloud_project(&hub, "ops", true).await;
    let caller = add_thread(&hub, ops.id, m, "manager").await;
    let vars: Vec<String> = (0..8).map(|n| format!("KEY_{n}")).collect();
    for var in &vars {
        hub.save_env(None, var, var, Some("v")).await.unwrap();
    }
    let attached = vars.iter().map(|var| {
        let input = json!({ "env": var, "project": "ops" });
        corra_hub::tools::call(&hub, m, caller.id, "t1", "env.attach", input)
    });
    for one in futures_util::future::join_all(attached).await {
        one.unwrap();
    }
    let p = hub.db().project(ops.id).await.unwrap().unwrap();
    assert_eq!(p.env.len(), vars.len());
}

#[tokio::test]
async fn a_normal_agent_keeps_env_vars_for_its_own_project_and_no_other() {
    let (_dir, hub) = test_hub().await;
    let (site, m) = cloud_project(&hub, "site", false).await;
    let (shop, _) = cloud_project(&hub, "shop", false).await;
    let agent = add_thread(&hub, site.id, m, "agent").await;
    let shared = hub
        .save_env(None, "Cloud", "CLOUD_TOKEN", Some("the user's"))
        .await
        .unwrap();
    for p in [&site, &shop] {
        hub.change_project(
            p.id,
            ProjectChange {
                env: Some(EnvChange::Keys(vec![shared.key.clone()])),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    hub.attach_runner(m, tx, Default::default()).await;
    let answers = hub.clone();
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let HubMsg::Request { id, body } = msg {
                let RunnerRequest::ReadFile { path, .. } = body else {
                    answers.resolve_pending(m, id, Ok(json!({ "ok": true, "log": "" })));
                    continue;
                };
                let text = format!("from {path}\n");
                answers.resolve_pending(
                    m,
                    id,
                    Ok(json!({ "text": text, "size": text.len(), "truncated": false })),
                );
            }
        }
    });
    let call = |action: &'static str, input: serde_json::Value| {
        let (hub, agent) = (hub.clone(), agent.id);
        async move { corra_hub::tools::call(&hub, m, agent, "t1", action, input).await }
    };
    let env = async |id: ProjectId| {
        let p = hub.db().project(id).await.unwrap().unwrap();
        let mut env = hub.project_env(&p).await.unwrap();
        env.sort();
        env
    };
    let pair = |k: &str, v: &str| (k.to_string(), v.to_string());

    call(
        "env.set",
        json!({ "var": "CLOUD_TOKEN", "file": "/k/cloud" }),
    )
    .await
    .unwrap();
    assert_eq!(env(site.id).await, [pair("CLOUD_TOKEN", "from /k/cloud")]);
    assert_eq!(env(shop.id).await, [pair("CLOUD_TOKEN", "the user's")]);
    call("env.set", json!({ "var": "CLOUD_TOKEN", "file": "/k/two" }))
        .await
        .unwrap();
    call(
        "env.set",
        json!({ "var": "STRIPE_KEY", "file": "/k/stripe" }),
    )
    .await
    .unwrap();
    assert_eq!(
        env(site.id).await,
        [
            pair("CLOUD_TOKEN", "from /k/two"),
            pair("STRIPE_KEY", "from /k/stripe")
        ]
    );
    assert_eq!(
        hub.env_secrets().await.unwrap().len(),
        3,
        "changing its own key made another one"
    );
    assert!(
        call("env.set", json!({ "var": "LD_PRELOAD", "file": "/k/x" }))
            .await
            .is_err()
    );
    assert!(
        call("env.set", json!({ "var": "STRIPE_KEY", "value": "sk_1" }))
            .await
            .is_err()
    );

    hub.change_project(
        shop.id,
        ProjectChange {
            env: Some(EnvChange::Keys(
                hub.db()
                    .project(site.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .env
                    .clone(),
            )),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let refused = call("env.remove", json!({ "var": "STRIPE_KEY" })).await;
    assert!(refused.unwrap_err().to_string().contains("other projects"));
    hub.change_project(
        shop.id,
        ProjectChange {
            env: Some(EnvChange::Keys(vec![])),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    call("env.remove", json!({ "var": "STRIPE_KEY" }))
        .await
        .unwrap();
    assert_eq!(env(site.id).await, [pair("CLOUD_TOKEN", "from /k/two")]);

    let elsewhere = call("projects.setup", json!({ "project": "shop" })).await;
    assert!(elsewhere.is_err());
    let shown = call("projects.setup", json!({})).await.unwrap();
    assert_eq!(shown["project"], "site");
    assert!(!shown.to_string().contains("/k/two"));
    call("projects.setup", json!({ "script": "make deps\n" }))
        .await
        .unwrap();
    let now = hub.db().project(site.id).await.unwrap().unwrap();
    assert_eq!(
        (now.script.as_str(), now.script_by),
        ("make deps\n", ScriptBy::Agent)
    );
    assert!(
        call("projects.save", json!({ "project": "site" }))
            .await
            .is_err()
    );
    assert!(call("env.attach", json!({})).await.is_err());
}
