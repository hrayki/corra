use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use corra_proto::runner::MachineSetup;
use corra_proto::*;
use corra_runner::mise::session_env;
use corra_runner::setup::{HubAuth, prepare};

use crate::EnvGuard;

fn fake_mise(bin: &Path, log: &Path) {
    let script = format!(
        "#!/bin/sh\nprintf '%s|%s|%s|%s|%s\\n' \"$(pwd -P)\" \"$*\" \"${{MISE_GLOBAL_CONFIG_FILE:-}}\" \"${{MISE_SYSTEM_CONFIG_FILE:-}}\" \"${{MISE_CEILING_PATHS:-}}\" >> {}\n",
        log.display()
    );
    let mise = bin.join("mise");
    std::fs::write(&mise, script).unwrap();
    std::fs::set_permissions(&mise, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn hub() -> HubAuth<'static> {
    HubAuth {
        url: "",
        token: "",
        git_token: "",
        git_proxy: None,
    }
}

fn app(project: ProjectId, tools: &[&str]) -> MachineSetup {
    MachineSetup {
        project,
        name: "app".into(),
        cwd: "~/projects/app".into(),
        repos: vec![Repo {
            name: "web".into(),
            github: None,
        }],
        tools: tools.iter().map(|t| t.to_string()).collect(),
        packages: vec![],
        script: String::new(),
        env: vec![],
        skills: None,
    }
}

#[tokio::test]
async fn a_projects_tools_stay_in_corras_folder_and_reach_only_its_own_sessions() {
    let mut env = EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("calls");
    fake_mise(bin.path(), &log);
    env.set("HOME", home.path());
    env.set("MISE_DATA_DIR", home.path().join("mise-data"));
    env.set(
        "PATH",
        format!(
            "{}:{}",
            bin.path().display(),
            std::env::var("PATH").unwrap_or_default()
        ),
    );
    let web = home.path().join("projects/app/web");
    std::fs::create_dir_all(web.join("vendor")).unwrap();
    std::fs::write(web.join("mise.toml"), "[tools]\nyq = \"4\"\n").unwrap();
    std::fs::write(web.join(".tool-versions"), "shellcheck 0.10.0\n").unwrap();
    std::fs::write(web.join("vendor/mise.toml"), "[env]\nX = \"1\"\n").unwrap();
    let project = new_id();

    let out = prepare(&app(project, &["node@22", "npm:prettier"]), hub(), false)
        .await
        .unwrap();
    assert_eq!(out["ok"], true, "{}", out["log"]);
    let tools = corra_runner::paths::project_tools(project);
    assert!(tools.starts_with(home.path()));
    assert_eq!(
        std::fs::read_to_string(&tools).unwrap(),
        "[tools]\n\"node\" = \"22\"\n\"npm:prettier\" = \"latest\"\n"
    );
    assert!(
        !home.path().join(".config").exists(),
        "corra wrote into the user's own config"
    );
    let none = corra_runner::paths::no_mise_config();
    let (tools_s, none_s, web_s) = (
        tools.display().to_string(),
        none.display().to_string(),
        web.display().to_string(),
    );
    let parent = home.path().join("projects/app").display().to_string();
    let calls: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(
        calls,
        [
            format!("/|install|{tools_s}|{none_s}|"),
            format!("{web_s}|trust {web_s}/mise.toml||{tools_s}|"),
            format!("{web_s}|trust {web_s}/.tool-versions||{tools_s}|"),
            format!("{web_s}|install|{none_s}|{tools_s}|{parent}"),
        ],
        "the project's tools install alone, and a repo's configs are trusted by name, not with --all"
    );

    let session = session_env(Some(project));
    assert!(session.contains(&("MISE_SYSTEM_CONFIG_FILE".into(), tools_s.clone())));
    let path = &session.iter().find(|(k, _)| k == "PATH").unwrap().1;
    assert!(
        path.starts_with(&home.path().join("mise-data/shims").display().to_string()),
        "{path}"
    );
    assert!(session_env(Some(new_id())).is_empty());
    assert!(session_env(None).is_empty());

    prepare(&app(project, &[]), hub(), false).await.unwrap();
    assert!(!tools.exists());
    assert!(session_env(Some(project)).is_empty());
}
