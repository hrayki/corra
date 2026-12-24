use corra_hub::calls::exec_call;
use corra_hub::db::NewMachine;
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
async fn each_machine_keeps_its_own_setup_result_until_its_dismissed() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "beta".into(),
            provider: Some(EXISTING_PROVIDER.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut machines = vec![];
    for name in ["own", "laptop"] {
        let machine = hub
            .db()
            .insert_machine(NewMachine {
                name: name.into(),
                provider: EXISTING_PROVIDER.into(),
                kind: None,
                status: MachineStatus::Connected,
                project: None,
                size: String::new(),
                disk_gb: None,
                token_hash: format!("hash-{name}"),
                provider_ref: None,
            })
            .await
            .unwrap();
        machines.push(machine.id);
    }
    let [own, laptop] = machines[..] else {
        panic!("{machines:?}")
    };
    hub.db()
        .change_project(p.id, move |p| {
            p.default_machine = Some(own);
            Ok(Some(()))
        })
        .await
        .unwrap();
    hub.set_project_stage(p.id, Some("Waking Modal machine…".into()))
        .await;
    for (machine, ok, at) in [(own, true, 1), (laptop, false, 2)] {
        let log = SetupLog {
            machine,
            ok,
            at,
            log: "the end".into(),
            dismissed: false,
        };
        hub.save_setup(p.id, &log).await.unwrap();
    }
    let seen = async || {
        let messages = hub.project_status_messages().await;
        let [HubToApp::ProjectStatus { stage, setups, .. }] = &messages[..] else {
            panic!("{messages:?}")
        };
        assert_eq!(stage.as_deref(), Some("Waking Modal machine…"));
        setups
            .iter()
            .map(|s| (s.machine, s.ok, s.dismissed))
            .collect::<Vec<_>>()
    };
    assert_eq!(seen().await, [(own, true, false), (laptop, false, false)]);

    exec_call(
        &hub,
        AppCall::DismissSetupFailure {
            project: p.id,
            machine: laptop,
        },
    )
    .await
    .unwrap();
    assert_eq!(seen().await, [(own, true, false), (laptop, false, true)]);

    let again = SetupLog {
        machine: laptop,
        ok: false,
        at: 3,
        log: "failed again".into(),
        dismissed: false,
    };
    hub.save_setup(p.id, &again).await.unwrap();
    assert_eq!(seen().await, [(own, true, false), (laptop, false, false)]);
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
