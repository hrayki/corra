use corra_hub::calls::exec_call;
use corra_hub::hub::{HubRef, NewProject, Outbound};
use corra_proto::app::{AppCall, HubToApp};
use corra_proto::*;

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

#[tokio::test]
async fn remove_repo_runtime_info_and_delete_project_clean_up_everything() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    hub.secrets().set("env.FOO", "1").await.unwrap();
    crate::sign_in_to_github(&hub, "ghp_test").await;

    let p = hub
        .create_project(NewProject {
            name: "alpha".into(),
            repos: vec!["acme/one".into(), "acme/two".into()],
            provider: Some("existing".into()),
            env: vec!["FOO".into(), "MISSING".into()],
            ..Default::default()
        })
        .await
        .unwrap();

    let info = exec_call(&hub, AppCall::ProjectSetupLog { project: p.id })
        .await
        .unwrap();
    assert_eq!(info["env_injected"], serde_json::json!(["FOO"]));
    let chips = |info: &serde_json::Value| -> Vec<String> {
        serde_json::from_value(info["tools"].clone()).unwrap()
    };
    let untrusted = chips(&info);
    for given in [
        "threads.*",
        "reminders.*",
        "files.*",
        "usage.limits",
        "secret.request",
    ] {
        assert!(
            untrusted.iter().any(|c| c == given),
            "{given} missing from {untrusted:?}"
        );
    }
    assert!(!untrusted.iter().any(|c| c == "projects.*" || c == "exa.*"));

    let mut p_trusted = p.clone();
    p_trusted.trusted = true;
    let row = p_trusted.clone();
    hub.db()
        .change_project(p_trusted.id, move |p| {
            *p = row;
            Ok(Some(()))
        })
        .await
        .unwrap();
    let info2 = exec_call(&hub, AppCall::ProjectSetupLog { project: p.id })
        .await
        .unwrap();
    assert!(chips(&info2).iter().any(|c| c == "projects.*"));
    hub.secrets()
        .set(corra_hub::keys::EXA, "exa-key")
        .await
        .unwrap();
    let info3 = exec_call(&hub, AppCall::ProjectSetupLog { project: p.id })
        .await
        .unwrap();
    assert!(chips(&info3).iter().any(|c| c == "exa.*"));

    exec_call(
        &hub,
        AppCall::RemoveRepo {
            project: p.id,
            name: "one".into(),
        },
    )
    .await
    .unwrap();
    let after = hub.db().project(p.id).await.unwrap().unwrap();
    assert_eq!(after.repos.len(), 1);
    assert_eq!(after.repos[0].name, "two");
    assert!(
        exec_call(
            &hub,
            AppCall::RemoveRepo {
                project: p.id,
                name: "nope".into(),
            },
        )
        .await
        .is_err()
    );

    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "t1".into(),
        agent: AgentKind::Claude,
        machine: None,
        session_id: None,
        cwd: "~/projects/alpha".into(),
        settings: Default::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: now_ms(),
        updated_at: now_ms(),
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();

    let mut rx = hub.subscribe();
    exec_call(&hub, AppCall::DeleteProject { project: p.id })
        .await
        .unwrap();
    assert!(hub.db().project(p.id).await.unwrap().is_none());
    assert!(hub.db().thread(t.id).await.unwrap().is_none());

    let mut saw_thread_removed = false;
    let mut saw_project_removed = false;
    while let Ok(msg) = rx.try_recv() {
        if let Outbound::All(HubToApp::ThreadRemoved { thread }) = &*msg
            && *thread == t.id
        {
            saw_thread_removed = true;
        }
        if let Outbound::All(HubToApp::ProjectRemoved { project }) = &*msg
            && *project == p.id
        {
            saw_project_removed = true;
        }
    }
    assert!(saw_thread_removed);
    assert!(saw_project_removed);
}

#[tokio::test]
async fn project_stage_and_setup_log_stream_and_replay_on_connect() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "beta".into(),
            provider: Some("existing".into()),
            ..Default::default()
        })
        .await
        .unwrap();

    let mut rx = hub.subscribe();
    hub.set_project_stage(p.id, Some("Waking Modal machine…".into()))
        .await;
    let log = SetupLog {
        ok: false,
        at: now_ms(),
        log: "cargo failed\n".into(),
    };
    hub.save_project_setup_log(p.id, &log).await;

    let mut saw_stage = false;
    let mut saw_log = false;
    while let Ok(msg) = rx.try_recv() {
        if let Outbound::All(HubToApp::ProjectStatus {
            project,
            stage,
            setup,
        }) = &*msg
            && *project == p.id
        {
            if stage.as_deref() == Some("Waking Modal machine…") {
                saw_stage = true;
            }
            if setup.as_ref() == Some(&log) {
                saw_log = true;
            }
        }
    }
    assert!(saw_stage);
    assert!(saw_log);

    let replayed = hub.project_status_messages().await;
    assert!(replayed.iter().any(|m| matches!(
        m,
        HubToApp::ProjectStatus { project, stage, setup }
            if *project == p.id
                && stage.as_deref() == Some("Waking Modal machine…")
                && setup.as_ref() == Some(&log)
    )));
}

#[tokio::test]
async fn migrating_projects_fills_in_todays_disk_sizes() {
    let dir = super::schema::fixture_of("corra-v54.db");
    let conn = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
    for (id, name, provider, kind, size) in [
        (
            "11111111-1111-4111-8111-111111111111",
            "disk-container",
            "agent37",
            Some("container"),
            "4x8",
        ),
        (
            "22222222-2222-4222-8222-222222222222",
            "disk-vm",
            "agent37",
            Some("vm"),
            "8x64",
        ),
        (
            "33333333-3333-4333-8333-333333333333",
            "disk-daytona",
            "daytona",
            Some("sandbox"),
            "4x8",
        ),
        (
            "44444444-4444-4444-8444-444444444444",
            "disk-modal",
            "modal",
            Some("vm"),
            "4x8",
        ),
    ] {
        conn.execute(
            "INSERT INTO projects (id, name, provider, size, created_at, kind) VALUES (?1, ?2, ?3, ?4, 1, ?5)",
            rusqlite::params![id, name, provider, size, kind],
        )
        .unwrap();
    }
    drop(conn);
    let hub = super::schema::migrate(dir.path()).await;
    for (name, disk) in [
        ("disk-container", Some(20)),
        ("disk-vm", Some(40)),
        ("disk-daytona", Some(256)),
        ("disk-modal", None),
    ] {
        let p = hub.db().project_by_name(name).await.unwrap().unwrap();
        assert_eq!(p.disk_gb, disk, "{name}");
    }
}

#[tokio::test]
async fn static_manage_actions_match_defs() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    for d in corra_hub::manage::defs(&hub).await {
        assert!(
            corra_hub::manage::is_manage(&d.action),
            "missing manage action {}",
            d.action
        );
    }
    assert!(!corra_hub::manage::is_manage("github.list"));
    assert!(!corra_hub::manage::is_manage("unknown.tool"));
}
