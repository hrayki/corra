use std::os::unix::fs::PermissionsExt;

use corra_proto::runner::{GhSignIn, GithubAccount};
use corra_runner::gh;

fn run_gh(path: &std::ffi::OsStr) -> std::process::Output {
    std::process::Command::new("gh")
        .args(["pr", "list"])
        .env("PATH", path)
        .output()
        .unwrap()
}

#[tokio::test]
async fn gh_says_why_it_has_no_sign_in_and_runs_the_real_gh_once_given_one() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    let real = home.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(real.join("gh"), "#!/bin/sh\necho \"real gh $*\"\n").unwrap();
    std::fs::set_permissions(real.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let base =
        std::env::join_paths([real.as_path(), "/usr/bin".as_ref(), "/bin".as_ref()]).unwrap();
    let path = gh::with_wrapper(Some(base)).unwrap();
    let config = corra_runner::paths::gh_config();

    gh::apply(&GhSignIn::Withheld {
        why: "this machine also runs other projects' threads".into(),
    })
    .unwrap();
    let out = run_gh(&path);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "this machine also runs other projects' threads\n"
    );
    assert!(!config.join("hosts.yml").exists());

    gh::apply(&GhSignIn::Given(GithubAccount {
        login: "octocat".into(),
        token: "ghu_1".into(),
    }))
    .unwrap();
    let hosts = std::fs::metadata(config.join("hosts.yml")).unwrap();
    assert_eq!(hosts.permissions().mode() & 0o777, 0o600);
    let out = run_gh(&path);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "real gh pr list\n");

    gh::apply(&GhSignIn::Withheld {
        why: "taken back".into(),
    })
    .unwrap();
    assert!(!config.join("hosts.yml").exists());
    assert_eq!(
        String::from_utf8_lossy(&run_gh(&path).stderr),
        "taken back\n"
    );
}
