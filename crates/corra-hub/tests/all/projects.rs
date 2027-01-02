use corra_hub::calls::exec_call;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, Outbound, ThreadChange};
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
async fn removing_a_repo_or_a_project_takes_only_what_is_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    crate::sign_in_to_github(&hub, "ghp_test").await;

    let p = hub
        .create_project(NewProject {
            name: "alpha".into(),
            repos: vec!["acme/one".into(), "acme/two".into()],
            provider: Some("existing".into()),
            ..Default::default()
        })
        .await
        .unwrap();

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
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
    };
    hub.db().insert_thread(&t).await.unwrap();

    let mut rx = hub.subscribe();
    exec_call(&hub, AppCall::DeleteProject { project: p.id })
        .await
        .unwrap();
    assert!(hub.db().project(p.id).await.unwrap().is_none());
    let kept = hub.db().thread(t.id).await.unwrap().unwrap();
    assert!(kept.settled_at.is_some());

    let mut saw_thread_settled = false;
    let mut saw_project_removed = false;
    while let Ok(msg) = rx.try_recv() {
        if let Outbound::All(HubToApp::Thread { thread }) = &*msg
            && thread.id == t.id
            && thread.settled_at.is_some()
        {
            saw_thread_settled = true;
        }
        if let Outbound::All(HubToApp::ProjectRemoved { project, kept }) = &*msg
            && *project == p.id
        {
            saw_project_removed = kept.as_ref().is_some_and(|k| k.name == p.name);
        }
    }
    assert!(saw_thread_settled);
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
}

#[tokio::test]
async fn a_deleted_projects_threads_stay_and_carry_on_in_another() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let make = async |name: &str| {
        hub.create_project(NewProject {
            name: name.into(),
            provider: Some("modal".into()),
            rules: "Be brief.".into(),
            ..Default::default()
        })
        .await
        .unwrap()
    };
    let (alpha, beta) = (make("alpha").await, make("beta").await);
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "alpha-1".into(),
            provider: "modal".into(),
            project: Some(alpha.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "alpha-token-hash".into(),
            provider_ref: None,
            status: MachineStatus::Asleep,
            kind: Some("vm".into()),
        })
        .await
        .unwrap()
        .id;
    let add = async |project: ProjectId, status: ThreadStatus, parent: Option<ThreadId>| {
        let t = Thread {
            id: new_id(),
            project,
            title: "t".into(),
            agent: AgentKind::Claude,
            machine: (project == alpha.id).then_some(machine),
            session_id: None,
            cwd: "~/projects/alpha".into(),
            settings: Default::default(),
            status,
            last_seq: 0,
            last_reply_seq: 0,
            seen_seq: 0,
            created_at: now_ms(),
            updated_at: now_ms(),
            pinned_at: None,
            settled_at: None,
            hidden_at: None,
            started_by: parent,
            started_in: parent.map(|_| "t1".into()),
            nested: parent.is_some(),
            worktree: None,
            rules: None,
        };
        hub.db().insert_thread(&t).await.unwrap();
        t.id
    };
    let running = add(alpha.id, ThreadStatus::Running, None).await;
    let trashed = add(alpha.id, ThreadStatus::Idle, None).await;
    let elsewhere = add(beta.id, ThreadStatus::Idle, Some(running)).await;
    let bystander = add(beta.id, ThreadStatus::Idle, None).await;
    let under_beta = add(alpha.id, ThreadStatus::Idle, Some(bystander)).await;
    let change = |thread: ThreadId, c: ThreadChange| hub.change_thread(thread, c);
    let hide = |hidden: bool| ThreadChange {
        hidden: Some(hidden),
        ..Default::default()
    };
    change(trashed, hide(true)).await.unwrap();

    hub.delete_project(alpha.id).await.unwrap();
    let now = async |id: ThreadId| hub.db().thread(id).await.unwrap().unwrap();
    for id in [running, trashed, elsewhere, under_beta] {
        assert!(now(id).await.settled_at.is_some());
    }
    assert_eq!(now(running).await.status, ThreadStatus::Idle);
    crate::until(&hub, "the machine's deletion", async || {
        let machine = hub.db().machine(machine).await.unwrap().unwrap();
        machine.status == MachineStatus::Destroyed
    })
    .await;
    assert!(now(trashed).await.hidden_at.is_some());
    assert!(now(bystander).await.settled_at.is_none());
    let again = make("alpha").await;
    assert_ne!(again.id, alpha.id);
    let gone = hub.db().deleted_projects().await.unwrap();
    assert_eq!((gone.len(), gone[0].name.as_str()), (1, "alpha"));

    let hello = || vec![InputPart::Text { text: "hi".into() }];
    assert!(hub.send(running, hello(), None, false).await.is_err());
    let reopen = ThreadChange {
        settled: Some(false),
        ..Default::default()
    };
    assert!(change(running, reopen.clone()).await.is_err());
    assert!(now(running).await.settled_at.is_some());

    hub.move_thread(running, again.id, false).await.unwrap();
    assert_eq!(now(elsewhere).await.project, beta.id);
    change(running, reopen).await.unwrap();
    hub.move_thread(under_beta, again.id, false).await.unwrap();
    assert_eq!(hub.db().deleted_projects().await.unwrap().len(), 1);
    hub.delete_thread(trashed).await.unwrap();
    assert!(hub.db().deleted_projects().await.unwrap().is_empty());
    assert!(hub.db().thread(running).await.unwrap().is_some());
}
