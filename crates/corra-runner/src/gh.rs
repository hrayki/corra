use std::ffi::OsString;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use corra_proto::runner::{GhSignIn, GithubAccount};

use crate::agents::updates::{MAX_DOWNLOAD, PART, client, fetch_checked, try_binary, unpack_one};

const RELEASES: &str = "https://github.com/cli/cli/releases";
const INSTALLS_WITHIN: Duration = Duration::from_secs(120);

fn folder() -> PathBuf {
    crate::paths::gh_config().join("cli")
}

fn git_login() -> PathBuf {
    crate::paths::gh_config().join("git-login")
}

pub fn signed_in() -> bool {
    git_login().is_file()
}

pub fn apply(sign_in: &GhSignIn) -> Result<()> {
    let dir = crate::paths::gh_config();
    let hosts = dir.join("hosts.yml");
    match sign_in {
        GhSignIn::Given(a) => {
            std::fs::create_dir_all(&dir)?;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
            write_atomic(&hosts, &hosts_yml(a))?;
            let GithubAccount { login, token } = a;
            write_atomic(
                &git_login(),
                &format!("username={login}\npassword={token}\n"),
            )
        }
        GhSignIn::Withheld { .. } => {
            remove(&git_login())?;
            remove(&hosts)
        }
    }
}

pub fn git_config() -> Vec<(String, String)> {
    let file = git_login().to_string_lossy().replace('\'', r"'\''");
    let helper = format!("!f() {{ test \"$1\" != get || cat '{file}'; }}; f");
    ["https://github.com", "https://gist.github.com"]
        .iter()
        .flat_map(|host| {
            let key = format!("credential.{host}.helper");
            [(key.clone(), String::new()), (key, helper.clone())]
        })
        .collect()
}

pub fn with_program(path: Option<OsString>) -> Option<OsString> {
    let path = path.unwrap_or_default();
    std::env::join_paths(std::iter::once(folder()).chain(std::env::split_paths(&path))).ok()
}

pub async fn ready() {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let theirs =
        crate::paths::on_path("gh").is_some_and(|gh| !gh.starts_with(crate::paths::mise_shims()));
    if theirs || folder().join("gh").is_file() || !cfg!(target_os = "linux") {
        return;
    }
    match tokio::time::timeout(INSTALLS_WITHIN, install(RELEASES, &folder())).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("couldn't install gh: {e:#}"),
        Err(_) => tracing::warn!("couldn't install gh within {INSTALLS_WITHIN:?}"),
    }
}

async fn install(releases: &str, to: &Path) -> Result<()> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        a => bail!("gh has no build for {a}"),
    };
    let client = client();
    let latest = client.get(format!("{releases}/latest")).send().await?;
    let latest = latest.error_for_status()?.url().path().to_string();
    let version = latest
        .rsplit_once("/tag/v")
        .map(|(_, v)| v)
        .with_context(|| format!("{latest} names no version"))?;
    let from = format!("{releases}/download/v{version}");
    let name = format!("gh_{version}_linux_{arch}");
    let sums = client
        .get(format!("{from}/gh_{version}_checksums.txt"))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let sum = sums
        .lines()
        .find_map(|l| l.strip_suffix(&format!("  {name}.tar.gz")))
        .with_context(|| format!("no checksum for {name}"))?;
    tokio::fs::create_dir_all(to).await?;
    let (archive, part) = (to.join(format!("gh.tgz.{PART}")), to.join(PART));
    let url = format!("{from}/{name}.tar.gz");
    fetch_checked::<sha2::Sha256>(&client, &url, &archive, MAX_DOWNLOAD, sum).await?;
    let inside = PathBuf::from(&name).join("bin/gh");
    unpack_one(&archive, &part, "gh", move |p| p == inside).await?;
    try_binary(&part).await?;
    tokio::fs::rename(&part, to.join("gh")).await?;
    Ok(())
}

fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let next = path.with_extension("next");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&next)?;
    f.write_all(text.as_bytes())?;
    f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    f.sync_all()?;
    std::fs::rename(&next, path)?;
    Ok(())
}

fn hosts_yml(a: &GithubAccount) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
    let (login, token) = (q(&a.login), q(&a.token));
    format!(
        "github.com:\n    users:\n        {login}:\n            oauth_token: {token}\n    git_protocol: https\n    oauth_token: {token}\n    user: {login}\n"
    )
}
