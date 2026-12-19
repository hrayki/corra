use std::collections::HashSet;
use std::time::Duration;

use corra_hub::calls::exec_call;
use corra_hub::hub::{HubRef, NewProject, ProjectChange};
use corra_proto::app::{AppCall, SettingChange};
use corra_proto::runner::{HubMsg, MachineSetup, RunnerRequest};
use corra_proto::*;
use serde_json::Value;
use tokio::sync::mpsc;

async fn connect_runner(hub: &HubRef, machine: MachineId) -> mpsc::UnboundedReceiver<HubMsg> {
    let (tx, rx) = mpsc::unbounded_channel();
    hub.db()
        .move_machine(machine, MachineStatus::Connected)
        .await
        .unwrap();
    hub.attach_runner(machine, tx, HashSet::new()).await;
    rx
}

async fn prompt_on(
    hub: &HubRef,
    machine: MachineId,
    rx: &mut mpsc::UnboundedReceiver<HubMsg>,
) -> StartSpec {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("timed out waiting for the prompt")
            .expect("runner channel closed");
        if let HubMsg::Prompt { spec, .. } = msg {
            return *spec;
        }
        if let HubMsg::Request { id, body } = msg {
            let answer = if matches!(body, RunnerRequest::Title { .. }) {
                serde_json::json!({ "title": "" })
            } else {
                serde_json::json!({ "ok": true, "log": "" })
            };
            hub.resolve_pending(machine, id, Ok(answer));
        }
    }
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

async fn pair(hub: &HubRef, base_url: &str, name: &str) -> MachineId {
    let created = exec_call(
        hub,
        AppCall::CreatePairingCode {
            name: Some(name.into()),
        },
    )
    .await
    .unwrap();
    let code = created["code"].as_str().unwrap().to_string();
    assert_eq!(created["hub_url"], base_url);
    let client = reqwest::Client::new();
    let paired: Value = client
        .post(format!("{base_url}/pair/machine"))
        .json(&serde_json::json!({ "code": format!("{}-{}", &code[..4], &code[4..]) }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let again = client
        .post(format!("{base_url}/pair/machine"))
        .json(&serde_json::json!({ "code": code }))
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), 401, "a pairing code works once");
    assert!(
        hub.auth_machine_token(paired["token"].as_str().unwrap())
            .await
            .unwrap()
            .is_some()
    );
    paired["machine_id"].as_str().unwrap().parse().unwrap()
}

async fn pair_with_key(
    hub: &HubRef,
    base_url: &str,
    name: &str,
    machine_key: Option<&str>,
) -> (MachineId, String) {
    let created = exec_call(
        hub,
        AppCall::CreatePairingCode {
            name: Some(name.into()),
        },
    )
    .await
    .unwrap();
    let code = created["code"].as_str().unwrap().to_string();
    let mut body = serde_json::json!({ "code": code });
    if let Some(key) = machine_key {
        body["machine_key"] = serde_json::json!(key);
    }
    let paired: Value = reqwest::Client::new()
        .post(format!("{base_url}/pair/machine"))
        .json(&body)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = paired["machine_id"].as_str().unwrap().parse().unwrap();
    let token = paired["token"].as_str().unwrap().to_string();
    (id, token)
}

async fn own_project(hub: &HubRef, machine: MachineId) -> Project {
    hub.db()
        .projects()
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.computer == Some(machine))
        .expect("pairing gives the computer its own project")
}

async fn start(hub: &HubRef, project: ProjectId, cwd: Option<&str>) -> Thread {
    let made = exec_call(
        hub,
        AppCall::CreateThread {
            project,
            agent: AgentKind::Claude,
            machine: None,
            cwd: cwd.map(String::from),
            settings: AgentSettings::default(),
            input: vec![InputPart::Text {
                text: "check the tests".into(),
            }],
            fresh: None,
            max_hours: None,
            client_id: None,
        },
    )
    .await
    .unwrap();
    serde_json::from_value(made).unwrap()
}

fn has_hub_claude(spec: &StartSpec) -> bool {
    spec.agent_env
        .iter()
        .any(|(k, v)| k == "CLAUDE_CODE_OAUTH_TOKEN" && v == "hub-oauth-secret")
}

#[tokio::test]
async fn pairing_gives_a_computer_a_project_named_after_it_at_its_home() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let machine = pair(&hub, &base_url, "workstation").await;
    let project = own_project(&hub, machine).await;
    assert_eq!(project.name, "workstation");
    assert_eq!(project.path.as_deref(), Some("~"));
    let mut rx = connect_runner(&hub, machine).await;
    let t = start(&hub, project.id, None).await;
    assert_eq!((t.cwd.as_str(), t.machine), ("~", Some(machine)));
    assert_eq!(prompt_on(&hub, machine, &mut rx).await.cwd, "~");
}

#[tokio::test]
async fn pairing_the_same_computer_again_reuses_its_machine_and_project() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let (first, old_token) = pair_with_key(&hub, &base_url, "os", Some("host-key-one")).await;
    let project = own_project(&hub, first).await;
    hub.change_project(
        project.id,
        ProjectChange {
            rules: Some("Run the checks.".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    hub.change_machine(first, None, Some(true), Some(true))
        .await
        .unwrap();
    let thread = start(&hub, project.id, None).await;
    let _rx = connect_runner(&hub, first).await;
    assert!(hub.runner_connected(first));

    let (second, new_token) = pair_with_key(&hub, &base_url, "os", Some("host-key-one")).await;

    assert!(!hub.runner_connected(second));

    assert_eq!(second, first, "re-pairing keeps the machine's id");
    assert_ne!(new_token, old_token);
    assert!(
        hub.auth_machine_token(&old_token).await.unwrap().is_none(),
        "re-pairing revokes the old token"
    );
    assert_eq!(
        hub.auth_machine_token(&new_token)
            .await
            .unwrap()
            .unwrap()
            .id,
        first
    );
    let kept = own_project(&hub, second).await;
    assert_eq!(
        kept.id, project.id,
        "re-pairing keeps the computer's project"
    );
    assert_eq!(kept.name, "os");
    assert_eq!(kept.rules, "Run the checks.");
    assert_eq!(
        (
            hub.machine_prefs(second).await.use_hub_logins,
            hub.machine_prefs(second).await.apply_setup
        ),
        (true, true),
        "re-pairing keeps the machine's settings"
    );
    assert_eq!(
        hub.db().thread(thread.id).await.unwrap().unwrap().project,
        project.id,
        "re-pairing keeps the computer's threads"
    );
    assert_eq!(hub.db().machines().await.unwrap().len(), 1);
    assert_eq!(hub.db().projects().await.unwrap().len(), 1);
}

#[tokio::test]
async fn two_computers_with_the_same_name_stay_separate() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let (one, one_token) = pair_with_key(&hub, &base_url, "os", Some("host-key-one")).await;
    let (two, two_token) = pair_with_key(&hub, &base_url, "os", Some("host-key-two")).await;
    assert_ne!(one, two);
    assert_ne!(
        own_project(&hub, one).await.id,
        own_project(&hub, two).await.id
    );
    assert_eq!(own_project(&hub, one).await.name, "os");
    assert_eq!(own_project(&hub, two).await.name, "os-2");
    assert_eq!(
        hub.auth_machine_token(&one_token)
            .await
            .unwrap()
            .unwrap()
            .id,
        one
    );
    assert_eq!(
        hub.auth_machine_token(&two_token)
            .await
            .unwrap()
            .unwrap()
            .id,
        two
    );
}

#[tokio::test]
async fn an_older_runner_without_a_machine_key_pairs_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let (one, _) = pair_with_key(&hub, &base_url, "os", None).await;
    let (two, _) = pair_with_key(&hub, &base_url, "os", None).await;
    assert_ne!(one, two);
    assert_eq!(own_project(&hub, one).await.name, "os");
    assert_eq!(own_project(&hub, two).await.name, "os-2");
}

#[tokio::test]
async fn a_thread_picks_its_folder_in_any_project() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let machine = pair(&hub, &base_url, "workstation").await;
    let project = own_project(&hub, machine).await;
    let mut rx = connect_runner(&hub, machine).await;
    for folder in ["/home/alex/code/my-app", "/home/alex/scripts"] {
        let t = start(&hub, project.id, Some(folder)).await;
        assert_eq!(t.cwd, folder);
        assert_eq!(prompt_on(&hub, machine, &mut rx).await.cwd, folder);
    }
    let cloud = hub
        .create_project(NewProject {
            name: "cloud-app".into(),
            provider: Some("modal".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        start(&hub, cloud.id, Some("~/scratch")).await.cwd,
        "~/scratch"
    );
    assert_eq!(
        start(&hub, cloud.id, None).await.cwd,
        "~/projects/cloud-app"
    );
}

#[tokio::test]
async fn a_computer_gets_the_hubs_agent_keys_only_once_turned_on() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    hub.secrets()
        .set("claude.token", "hub-oauth-secret")
        .await
        .unwrap();
    let machine = pair(&hub, &base_url, "workstation").await;
    let project = own_project(&hub, machine).await.id;
    let mut m = hub.db().machine(machine).await.unwrap().unwrap();
    hub.decorate_machine(&mut m);
    assert!(!m.use_hub_logins);
    let mut rx = connect_runner(&hub, machine).await;
    start(&hub, project, None).await;
    assert!(!has_hub_claude(&prompt_on(&hub, machine, &mut rx).await));

    exec_call(
        &hub,
        AppCall::UpdateMachine {
            machine,
            name: None,
            use_hub_logins: Some(true),
            apply_setup: None,
        },
    )
    .await
    .unwrap();
    start(&hub, project, None).await;
    assert!(has_hub_claude(&prompt_on(&hub, machine, &mut rx).await));
}

async fn setup_then_prompt(
    hub: &HubRef,
    machine: MachineId,
    rx: &mut mpsc::UnboundedReceiver<HubMsg>,
) -> (MachineSetup, StartSpec) {
    let mut setup = None;
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("timed out waiting for the runner's next message")
            .expect("runner channel closed");
        if let HubMsg::Prompt { spec, .. } = msg {
            return (setup.expect("the thread started before its setup"), *spec);
        }
        if let HubMsg::Request { id, body } = msg {
            let answer = if let RunnerRequest::Prepare { setup: s, .. } = body {
                setup = Some(*s);
                serde_json::json!({ "ok": true, "log": "" })
            } else if matches!(body, RunnerRequest::Title { .. }) {
                serde_json::json!({ "title": "" })
            } else {
                serde_json::json!({ "ok": true })
            };
            hub.resolve_pending(machine, id, Ok(answer));
        }
    }
}

#[tokio::test]
async fn a_computers_switch_gates_what_corra_installs_there_but_not_its_threads_settings() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    for change in [
        SettingChange::AgentRules("Answer plainly.".into()),
        SettingChange::GitIdentity {
            name: "Ada".into(),
            email: "ada@example.com".into(),
        },
    ] {
        hub.change_setting(change).await.unwrap();
    }
    hub.set_skill(
        "review",
        vec![corra_proto::app::SkillFile {
            path: "SKILL.md".into(),
            data: "LS0tCm5hbWU6IHJldmlldwotLS0K".into(),
            executable: false,
        }],
    )
    .await
    .unwrap();
    let machine = pair(&hub, &base_url, "workstation").await;
    let project = own_project(&hub, machine).await.id;
    hub.change_project(
        project,
        ProjectChange {
            tools: Some(vec!["node@22".into()]),
            packages: Some(vec!["ripgrep".into()]),
            script: Some("echo hi\n".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let mut rx = connect_runner(&hub, machine).await;
    start(&hub, project, None).await;
    let (setup, spec) = setup_then_prompt(&hub, machine, &mut rx).await;
    assert_eq!(
        (
            setup.tools.len(),
            setup.packages.len(),
            setup.script.as_str(),
            setup.skills.is_some()
        ),
        (0, 0, "", false),
        "with the switch off, corra installs and writes nothing on the computer"
    );
    let shared = spec
        .shared
        .expect("a thread's own settings apply whatever the switch says");
    assert_eq!(
        (shared.rules.as_str(), shared.git_name.as_str()),
        ("Answer plainly.", "Ada")
    );
    assert!(!shared.memory && !shared.attribution && !shared.telemetry);

    hub.change_machine(machine, None, None, Some(true))
        .await
        .unwrap();
    start(&hub, project, None).await;
    let (setup, _) = setup_then_prompt(&hub, machine, &mut rx).await;
    assert_eq!(
        (setup.tools, setup.packages, setup.script.as_str()),
        (
            vec!["node@22".to_string()],
            vec!["ripgrep".to_string()],
            "echo hi\n"
        )
    );
    assert_eq!(
        setup.skills.map(|s| s.len()),
        Some(1),
        "with the switch on, the shared skills land too"
    );
}

#[tokio::test]
async fn a_projects_rules_reach_its_threads_in_their_system_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let machine = pair(&hub, &base_url, "workstation").await;
    let project = own_project(&hub, machine).await.id;
    hub.change_project(
        project,
        ProjectChange {
            rules: Some("Run make check before pushing.".into()),
            repos: Some(vec![
                Repo {
                    name: "web".into(),
                    github: Some("o/web".into()),
                },
                Repo {
                    name: "api".into(),
                    github: Some("o/api".into()),
                },
            ]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let mut rx = connect_runner(&hub, machine).await;
    start(&hub, project, None).await;
    let (setup, spec) = setup_then_prompt(&hub, machine, &mut rx).await;
    assert_eq!(spec.rules, "Run make check before pushing.");
    assert_eq!(spec.project, Some(project));
    let context = spec.context.unwrap();
    assert!(
        context.contains("`web/` (o/web), `api/` (o/api)"),
        "{context}"
    );
    assert_eq!(setup.repos.len(), 2);
}
