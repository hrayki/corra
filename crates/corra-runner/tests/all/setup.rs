use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use corra_proto::runner::MachineSetup;
use corra_proto::*;
use corra_runner::mise::session_env;
use corra_runner::setup::{HubAuth, prepare};

use crate::EnvGuard;

fn fake_mise(bin: &Path, log: &Path) {
    let script = format!(
        "#!/bin/sh\nprintf '%s|%s|%s|%s|%s\\n' \"$(pwd -P)\" \"$*\" \"${{MISE_GLOBAL_CONFIG_FILE:-}}\" \"${{MISE_SYSTEM_CONFIG_FILE:-}}\" \"${{MISE_CEILING_PATHS:-}}\" >> {}\nif [ \"$1\" = use ]; then echo \"$3\" >> \"$MISE_GLOBAL_CONFIG_FILE\"; fi\n",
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

fn app(project: ProjectId, script: &str) -> MachineSetup {
    MachineSetup {
        project,
        name: "app".into(),
        cwd: "~/projects/app".into(),
        repos: vec![Repo {
            name: "web".into(),
            github: None,
        }],
        script: script.into(),
        script_held: false,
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
    env.unset("MISE_GLOBAL_CONFIG_FILE");
    env.unset("MISE_SYSTEM_CONFIG_FILE");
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
    let own = home.path().join(".config/mise/config.toml");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, "mine\n").unwrap();
    let project = new_id();
    let tools = corra_runner::paths::project_tools(project);
    assert!(tools.starts_with(home.path()));
    let has = || std::fs::read_to_string(&tools).unwrap_or_default();

    let two = app(project, "mise use -g node@22\nmise use -g uv\n");
    let out = prepare(&two, hub(), false).await.unwrap();
    assert_eq!(out["ok"], true, "{}", out["log"]);
    assert_eq!(has(), "node@22\nuv\n");
    let none = corra_runner::paths::no_mise_config();
    let (none_s, web_s, own_s) = (
        none.display().to_string(),
        web.display().to_string(),
        own.display().to_string(),
    );
    let next = tools.with_file_name("mise.next.toml").display().to_string();
    let parent = home.path().join("projects/app").display().to_string();
    let calls: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(
        calls,
        [
            format!("{web_s}|trust {web_s}/mise.toml|||"),
            format!("{web_s}|trust {web_s}/.tool-versions|||"),
            format!("{web_s}|install|{none_s}|{none_s}|{parent}"),
            format!("{parent}|use -g node@22|{next}|{own_s}|"),
            format!("{parent}|use -g uv|{next}|{own_s}|"),
        ],
        "a repo's configs are trusted by name, not with --all, and the script's own tools go to the project's file"
    );

    let mises = async |setup: &MachineSetup, force| {
        std::fs::remove_file(&log).unwrap();
        std::fs::write(&log, "").unwrap();
        let out = prepare(setup, hub(), force).await.unwrap();
        assert_eq!(out["ok"], true, "{}", out["log"]);
        let calls = std::fs::read_to_string(&log).unwrap();
        (
            calls.lines().filter(|c| c.contains("|install|")).count(),
            out["log"].clone(),
        )
    };
    assert_eq!(mises(&two, false).await, (0, "".into()), "nothing changed");
    assert_eq!(mises(&two, true).await.0, 1);
    std::fs::write(web.join("mise.toml"), "[tools]\nyq = \"5\"\n").unwrap();
    assert_eq!(mises(&two, false).await.0, 1);
    assert_eq!(mises(&two, false).await.0, 0);

    let session = session_env(Some(project));
    assert!(session.contains(&(
        "MISE_SYSTEM_CONFIG_FILE".into(),
        tools.display().to_string()
    )));
    let path = &session.iter().find(|(k, _)| k == "PATH").unwrap().1;
    assert!(
        path.starts_with(&home.path().join("mise-data/shims").display().to_string()),
        "{path}"
    );
    assert!(session_env(Some(new_id())).is_empty());
    assert!(session_env(None).is_empty());

    let broken = app(project, "mise use -g go\nfalse\ntrue\n");
    let out = prepare(&broken, hub(), false).await.unwrap();
    assert_eq!(out["ok"], false);
    assert_eq!(
        has(),
        "node@22\nuv\n",
        "a script that failed took the tools"
    );

    let mut held = app(project, "");
    held.script_held = true;
    let out = prepare(&held, hub(), true).await.unwrap();
    assert_eq!(out["ok"], false);
    assert_eq!(has(), "node@22\nuv\n");

    prepare(&app(project, "mise use -g go\n"), hub(), false)
        .await
        .unwrap();
    assert_eq!(has(), "go\n");
    prepare(&app(project, ""), hub(), false).await.unwrap();
    assert!(!tools.exists());
    assert!(session_env(Some(project)).is_empty());
    assert_eq!(std::fs::read_to_string(&own).unwrap(), "mine\n");
}

#[tokio::test]
async fn a_long_setup_script_holds_up_another_projects_script_but_not_its_setup() {
    let mut env = EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    let at = |name: &str| home.path().join(name);
    for pipe in ["began", "go"] {
        let path = std::ffi::CString::new(at(pipe).to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    }
    let setup = |name: &str, script: String| MachineSetup {
        name: name.into(),
        cwd: format!("~/projects/{name}"),
        ..app(new_id(), &script)
    };
    let (began, go, order) = (at("began"), at("go"), at("order"));
    let long = setup(
        "long",
        format!("echo > {began:?}\nread _ < {go:?}\necho long >> {order:?}\n"),
    );
    let long = tokio::spawn(async move { prepare(&long, hub(), false).await });
    tokio::fs::read(&began).await.unwrap();

    let plain = setup("plain", String::new());
    let plain = prepare(&plain, hub(), false);
    let plain = tokio::time::timeout(std::time::Duration::from_secs(5), plain).await;
    assert_eq!(plain.expect("it waited").unwrap()["ok"], true);

    let short = setup("short", format!("echo short >> {order:?}\n"));
    let short = tokio::spawn(async move { prepare(&short, hub(), false).await });
    let tools = corra_runner::paths::project_tools(new_id());
    let setups = tools.ancestors().nth(2).unwrap();
    let written = || {
        let setups = std::fs::read_dir(setups).unwrap();
        setups
            .filter(|s| s.as_ref().unwrap().path().join("setup.sh").exists())
            .count()
    };
    while written() < 2 {
        tokio::task::yield_now().await;
    }
    for _ in 0..50 {
        let ran = tokio::process::Command::new("true").status().await;
        assert!(ran.unwrap().success());
    }
    assert!(!order.exists(), "two setup scripts ran at once");
    tokio::fs::write(&go, "\n").await.unwrap();
    assert_eq!(long.await.unwrap().unwrap()["ok"], true);
    assert_eq!(short.await.unwrap().unwrap()["ok"], true);
    assert_eq!(std::fs::read_to_string(&order).unwrap(), "long\nshort\n");
}
