use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;

use corra_proto::runner::{GhSignIn, GithubAccount};
use corra_runner::{gh, git};

fn login_for(host: &str) -> String {
    let mut ask = std::process::Command::new("git")
        .args(["credential", "fill"])
        .envs(git::with_github(std::env::var_os("PATH")))
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = ask.stdin.take().unwrap();
    write!(stdin, "protocol=https\nhost={host}\n\n").unwrap();
    drop(stdin);
    let said = ask.wait_with_output().unwrap().stdout;
    String::from_utf8(said).unwrap()
}

#[tokio::test]
async fn git_and_gh_use_the_hubs_sign_in_for_github_and_nothing_else() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    let home = home.path().join("it's a home");
    std::fs::create_dir(&home).unwrap();
    env.set("HOME", &home);
    let config = corra_runner::paths::gh_config();

    let given = GhSignIn::Given(GithubAccount {
        login: "octocat".into(),
        token: "gho_1".into(),
    });
    gh::apply(&given).unwrap();
    assert!(gh::signed_in());
    for file in ["hosts.yml", "git-login"] {
        let mode = std::fs::metadata(config.join(file)).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600, "{file}");
    }
    for host in ["github.com", "gist.github.com"] {
        let said = login_for(host);
        assert!(
            said.contains("username=octocat\npassword=gho_1\n"),
            "{host}: {said}"
        );
    }
    assert!(!login_for("gitlab.example").contains("gho_1"));

    gh::apply(&GhSignIn::Withheld {
        why: "signed out".into(),
    })
    .unwrap();
    assert!(!gh::signed_in());
    assert!(!config.join("hosts.yml").exists());
    assert!(!login_for("github.com").contains("gho_1"));
}
