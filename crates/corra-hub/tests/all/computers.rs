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

async fn pair_raw(
    hub: &HubRef,
    base_url: &str,
    name: &str,
    computer_id: Option<&str>,
    previous_token_hash: Option<&str>,
) -> (MachineId, String, String) {
    let created = exec_call(
        hub,
        AppCall::CreatePairingCode {
            name: Some(name.into()),
        },
    )
    .await
    .unwrap();
    let code = created["code"].as_str().unwrap().to_string();
    let mut body = serde_json::json!({ "code": code, "name": name });
    if let Some(computer_id) = computer_id {
        body["computer_id"] = serde_json::json!(computer_id);
    }
    if let Some(previous) = previous_token_hash {
        body["previous_token_hash"] = serde_json::json!(previous);
    }
    let resp = reqwest::Client::new()
        .post(format!("{base_url}/pair/machine"))
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let paired: Value = resp.json().await.unwrap();
    assert!(status.is_success(), "{paired}");
    (
        paired["machine_id"].as_str().unwrap().parse().unwrap(),
        paired["token"].as_str().unwrap().to_string(),
        paired["name"].as_str().unwrap().to_string(),
    )
}

async fn pair_as(
    hub: &HubRef,
    base_url: &str,
    name: &str,
    computer_id: Option<&str>,
    previous_token: Option<&str>,
) -> (MachineId, String, String) {
    let hashed = previous_token.map(corra_hub::hub::hash_token);
    pair_raw(hub, base_url, name, computer_id, hashed.as_deref()).await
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
async fn the_pairing_script_works_until_its_code_is_used_and_guesses_are_locked_out() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let created = exec_call(&hub, AppCall::CreatePairingCode { name: None })
        .await
        .unwrap();
    let code = created["code"].as_str().unwrap();
    assert_eq!(
        created["command"],
        format!("curl -fsSL {base_url}/pair/{code} | sh")
    );
    let get = |path: String| {
        let url = format!("{base_url}/pair/{path}");
        async move {
            let r = reqwest::get(url).await.unwrap();
            (r.status().as_u16(), r.text().await.unwrap())
        }
    };
    let pairs = format!("pair --hub \"{base_url}\" --code \"{code}\" --service");
    for _ in 0..2 {
        let (status, script) = get(code.to_string()).await;
        assert_eq!(status, 200);
        assert!(script.contains(&pairs), "{script}");
    }
    let used = reqwest::Client::new()
        .post(format!("{base_url}/pair/machine"))
        .json(&serde_json::json!({ "code": code }))
        .send()
        .await
        .unwrap();
    assert!(used.status().is_success());
    let (_, after) = get(code.to_string()).await;
    assert!(after.contains("exit 1") && !after.contains("corra-runner"));
    assert_eq!(get(format!("{code}/runner")).await.0, 401);
    for _ in 0..10 {
        get("WRONGONE/runner".into()).await;
    }
    assert_eq!(get("WRONGONE/runner".into()).await.0, 429);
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

#[tokio::test]
async fn pairing_the_same_computer_again_reuses_its_machine_project_and_threads() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let computer_id = "0123456789abcdef".repeat(4);
    let (machine, token, name) = pair_as(&hub, &base_url, "os", Some(&computer_id), None).await;
    assert_eq!(name, "os");
    let project = own_project(&hub, machine).await;
    assert_eq!(project.name, "os");
    hub.change_machine(machine, Some("desk"), Some(true), Some(true))
        .await
        .unwrap();
    hub.change_project(
        project.id,
        ProjectChange {
            rules: Some("keep me".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let mut rx = connect_runner(&hub, machine).await;
    let thread = start(&hub, project.id, None).await;
    prompt_on(&hub, machine, &mut rx).await;
    drop(rx);
    let old_git = hub.git_token(machine).await.unwrap();
    assert_eq!(
        hub.auth_machine_token(&token).await.unwrap().map(|a| a.id),
        Some(machine)
    );
    let (again, new_token, again_name) =
        pair_as(&hub, &base_url, "os", Some(&computer_id), None).await;
    assert_eq!(again, machine);
    assert_eq!(again_name, "desk");
    assert_ne!(new_token, token);
    assert!(hub.auth_machine_token(&token).await.unwrap().is_none());
    assert_eq!(
        hub.auth_machine_token(&new_token)
            .await
            .unwrap()
            .map(|a| a.id),
        Some(machine)
    );
    assert!(hub.verify_git_token(&old_git).await.unwrap().is_none());
    let new_git = hub.git_token(machine).await.unwrap();
    assert_ne!(new_git, old_git);
    assert_eq!(
        hub.verify_git_token(&new_git).await.unwrap().map(|a| a.id),
        Some(machine)
    );
    let kept = hub.db().machine(machine).await.unwrap().unwrap();
    assert_eq!(kept.name, "desk");
    assert_eq!(kept.status, MachineStatus::Offline);
    assert!(kept.use_hub_logins && kept.apply_setup);
    assert_eq!(hub.db().machines().await.unwrap().len(), 1);
    assert_eq!(hub.db().projects().await.unwrap().len(), 1);
    let own = own_project(&hub, machine).await;
    assert_eq!(own.id, project.id);
    assert_eq!(own.name, "os");
    assert_eq!(own.rules, "keep me");
    let kept_thread = hub.db().thread(thread.id).await.unwrap().unwrap();
    assert_eq!(kept_thread.project, project.id);
    assert_eq!(kept_thread.machine, Some(machine));
    assert!(!hub.runner_attached(machine));
    let mut rx = connect_runner(&hub, machine).await;
    let next = start(&hub, project.id, None).await;
    assert_eq!(next.machine, Some(machine));
    prompt_on(&hub, machine, &mut rx).await;
}

#[tokio::test]
async fn two_computers_with_the_same_name_get_separate_machines_and_projects() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let first = "0123456789abcdef".repeat(4);
    let second = "fedcba9876543210".repeat(4);
    let (machine_a, token_a, _) = pair_as(&hub, &base_url, "os", Some(&first), None).await;
    let (machine_b, token_b, _) = pair_as(&hub, &base_url, "os", Some(&second), None).await;
    assert_ne!(machine_b, machine_a);
    assert_eq!(own_project(&hub, machine_a).await.name, "os");
    assert_eq!(own_project(&hub, machine_b).await.name, "os-2");
    assert_eq!(
        hub.auth_machine_token(&token_a)
            .await
            .unwrap()
            .map(|a| a.id),
        Some(machine_a)
    );
    assert_eq!(
        hub.auth_machine_token(&token_b)
            .await
            .unwrap()
            .map(|a| a.id),
        Some(machine_b)
    );
    let (machine_c, _, _) = pair_as(&hub, &base_url, "os", None, None).await;
    assert_ne!(machine_c, machine_a);
    assert_ne!(machine_c, machine_b);
    assert_eq!(own_project(&hub, machine_c).await.name, "os-3");
    let (machine_d, _, _) = pair_as(&hub, &base_url, "os", Some("not-a-computer-hash"), None).await;
    assert_ne!(machine_d, machine_a);
    assert_ne!(machine_d, machine_b);
    assert_ne!(machine_d, machine_c);
    assert_eq!(hub.db().machines().await.unwrap().len(), 4);
    assert_eq!(hub.db().projects().await.unwrap().len(), 4);
}

#[tokio::test]
async fn pairing_again_after_removing_a_computer_makes_a_fresh_machine() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let computer_id = "0123456789abcdef".repeat(4);
    let (machine, token, _) = pair_as(&hub, &base_url, "os", Some(&computer_id), None).await;
    let project = own_project(&hub, machine).await;
    corra_hub::lifecycle::remove_paired(&hub, machine)
        .await
        .unwrap();
    assert_eq!(
        hub.db().machine(machine).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    assert!(hub.auth_machine_token(&token).await.unwrap().is_none());
    let (again, new_token, _) = pair_as(&hub, &base_url, "os", Some(&computer_id), None).await;
    assert_ne!(again, machine);
    assert_eq!(
        hub.auth_machine_token(&new_token)
            .await
            .unwrap()
            .map(|a| a.id),
        Some(again)
    );
    assert_eq!(own_project(&hub, again).await.name, "os-2");
    assert_eq!(
        hub.db().project(project.id).await.unwrap().unwrap().id,
        project.id
    );
    assert_eq!(hub.db().machines().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_computer_paired_before_computer_ids_is_adopted_by_its_previous_token() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let computer_id = "0123456789abcdef".repeat(4);
    let other = "fedcba9876543210".repeat(4);
    let (machine, token, _) = pair_as(&hub, &base_url, "os", None, None).await;
    let project = own_project(&hub, machine).await;
    let (stranger, _, _) = pair_as(&hub, &base_url, "os", Some(&other), Some("cm_stranger")).await;
    assert_ne!(stranger, machine);
    assert_eq!(own_project(&hub, stranger).await.name, "os-2");
    let (adopted, new_token, name) =
        pair_as(&hub, &base_url, "os", Some(&computer_id), Some(&token)).await;
    assert_eq!(adopted, machine);
    assert_eq!(name, "os");
    assert_ne!(new_token, token);
    assert!(hub.auth_machine_token(&token).await.unwrap().is_none());
    let (again, _, _) = pair_as(&hub, &base_url, "os", Some(&computer_id), None).await;
    assert_eq!(again, machine);
    assert_eq!(own_project(&hub, machine).await.id, project.id);
    assert_eq!(hub.db().machines().await.unwrap().len(), 2);
    assert_eq!(hub.db().projects().await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_computer_id_wins_over_a_previous_token_from_another_computer() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let first_id = "0123456789abcdef".repeat(4);
    let second_id = "fedcba9876543210".repeat(4);
    let (first, first_token, _) = pair_as(&hub, &base_url, "os", Some(&first_id), None).await;
    let (second, second_token, _) = pair_as(&hub, &base_url, "os", Some(&second_id), None).await;
    let (again, new_token, _) =
        pair_as(&hub, &base_url, "os", Some(&first_id), Some(&second_token)).await;
    assert_eq!(again, first);
    assert_ne!(new_token, first_token);
    assert!(
        hub.auth_machine_token(&first_token)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        hub.auth_machine_token(&second_token)
            .await
            .unwrap()
            .map(|a| a.id),
        Some(second)
    );
    assert_eq!(own_project(&hub, second).await.name, "os-2");
    assert_eq!(hub.db().machines().await.unwrap().len(), 2);
    assert_eq!(hub.db().projects().await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_removed_computer_is_not_resurrected_by_its_old_token() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let (machine, token, _) = pair_as(&hub, &base_url, "os", None, None).await;
    corra_hub::lifecycle::remove_paired(&hub, machine)
        .await
        .unwrap();
    let (again, new_token, _) = pair_as(&hub, &base_url, "os", None, Some(&token)).await;
    assert_ne!(again, machine);
    assert_eq!(
        hub.auth_machine_token(&new_token)
            .await
            .unwrap()
            .map(|a| a.id),
        Some(again)
    );
    assert_eq!(
        hub.db().machine(machine).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    assert_eq!(own_project(&hub, again).await.name, "os-2");
    assert_eq!(hub.db().machines().await.unwrap().len(), 1);
}

#[tokio::test]
async fn malformed_identity_hashes_pair_as_fresh_computers() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base_url) = serve(dir.path()).await;
    let (machine, token, _) = pair_as(&hub, &base_url, "os", None, None).await;
    let (again, _, _) = pair_raw(
        &hub,
        &base_url,
        "os",
        Some(&"0".repeat(64)),
        Some(&corra_hub::hub::hash_token(&token)),
    )
    .await;
    assert_eq!(again, machine);
    let (fresh, _, _) = pair_raw(&hub, &base_url, "os", Some("junk"), Some("also-junk")).await;
    assert_ne!(fresh, machine);
    assert_eq!(own_project(&hub, fresh).await.name, "os-2");
    let (another, _, _) = pair_raw(
        &hub,
        &base_url,
        "os",
        Some(&"AB".repeat(32)),
        Some("not-a-token-hash"),
    )
    .await;
    assert_ne!(another, fresh);
    assert_ne!(another, machine);
    let (adopted, _, _) = pair_raw(&hub, &base_url, "os", Some(&"ab".repeat(32)), None).await;
    assert_eq!(adopted, another);
    assert_eq!(hub.db().machines().await.unwrap().len(), 3);
}
