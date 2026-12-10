use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use anyhow::Result;
use corra_proto::runner::GithubAccount;

pub fn sign_in(account: Option<&GithubAccount>) -> Result<()> {
    let dir = crate::paths::gh_config();
    let hosts = dir.join("hosts.yml");
    let Some(a) = account else {
        match std::fs::remove_file(&hosts) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => return Ok(()),
        }
    };
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let next = dir.join("hosts.yml.next");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&next)?;
    f.write_all(hosts_yml(a).as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&next, &hosts)?;
    Ok(())
}

fn hosts_yml(a: &GithubAccount) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
    let (login, token) = (q(&a.login), q(&a.token));
    format!(
        "github.com:\n    users:\n        {login}:\n            oauth_token: {token}\n    git_protocol: https\n    oauth_token: {token}\n    user: {login}\n"
    )
}
