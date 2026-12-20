use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use corra_proto::NoticeLevel;
use tokio::process::Command;

use super::super::SessionCtx;
use super::super::updates::{
    NPM_WAIT, PART, Places, RUN_WAIT, Release, discard, expose, installed_version, npm_latest,
    parse_version, point, prune_dirs,
};

pub const PACKAGE: &str = "@openai/codex";

pub const NO_NPM: &str = "Codex installs with npm, and npm isn't on this machine. Install Node.js there, or install Codex yourself with `npm install -g @openai/codex`.";

pub fn installed() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CORRA_CODEX_BIN") {
        return Some(PathBuf::from(p));
    }
    let own = Places::here(false).codex_bin();
    if own.is_file() {
        return Some(own);
    }
    super::super::on_path("codex")
}

pub async fn latest(client: &reqwest::Client, places: &Places) -> Result<Release> {
    Ok(Release {
        version: npm_latest(client, places, PACKAGE).await?,
        download: None,
    })
}

pub async fn install(ctx: &SessionCtx) -> Result<PathBuf> {
    if let Some(p) = installed() {
        return Ok(p);
    }
    let places = Places::here(false);
    let version = latest(&super::super::updates::client(), &places)
        .await?
        .version;
    ctx.out.notice(
        NoticeLevel::Info,
        format!("Installing Codex {version} on this machine."),
    );
    install_missing(&places, &version).await
}

pub async fn ensure() -> Result<PathBuf> {
    if let Some(p) = installed() {
        return Ok(p);
    }
    let places = Places::here(false);
    let version = latest(&super::super::updates::client(), &places)
        .await?
        .version;
    install_missing(&places, &version).await
}

static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn update(places: &Places, version: &str) -> Result<String> {
    let _one = INSTALL.lock().await;
    put(places, version).await
}

async fn install_missing(places: &Places, version: &str) -> Result<PathBuf> {
    let _one = INSTALL.lock().await;
    if !places.codex_bin().is_file() {
        put(places, version).await?;
    }
    Ok(places.codex_bin())
}

fn last_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or_default()
        .chars()
        .take(300)
        .collect()
}

async fn put(places: &Places, version: &str) -> Result<String> {
    if parse_version(version).as_deref() != Some(version) {
        bail!("Codex's release didn't name a version");
    }
    let npm = crate::agents::on_path("npm").ok_or_else(|| anyhow!(NO_NPM))?;
    let root = places.codex_root();
    tokio::fs::create_dir_all(&root).await?;
    let part = root.join(format!("{version}.{PART}"));
    if let Err(e) = tokio::fs::remove_dir_all(&part).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::debug!("couldn't remove {}: {e}", part.display());
    }
    let mut cmd = Command::new(npm);
    cmd.arg("install")
        .arg("--prefix")
        .arg(&part)
        .args(["--no-audit", "--no-fund", "--omit=dev", "--loglevel=error"])
        .arg(format!("{PACKAGE}@{version}"))
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let ran = tokio::time::timeout(NPM_WAIT, cmd.output()).await;
    let fail = |e: anyhow::Error| {
        discard(std::fs::remove_dir_all(&part), &part);
        Err(e)
    };
    let out = match ran {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return fail(anyhow!("couldn't run npm: {e}")),
        Err(_) => return fail(anyhow!("npm took over 30 minutes")),
    };
    if !out.status.success() {
        return fail(anyhow!(
            "npm couldn't install Codex: {}",
            last_line(&out.stderr)
        ));
    }
    let bin = part.join("node_modules/.bin/codex");
    let reported = tokio::task::spawn_blocking(move || installed_version(&bin, RUN_WAIT))
        .await
        .ok()
        .flatten();
    let Some(reported) = reported else {
        return fail(anyhow!("the new Codex doesn't run on this machine"));
    };
    let dest = root.join(version);
    if dest.exists() {
        tokio::fs::remove_dir_all(&dest).await?;
    }
    tokio::fs::rename(&part, &dest).await?;
    let before = std::fs::read_link(places.codex_current()).ok();
    point(&places.codex_current(), Path::new(version))?;
    expose(
        places,
        "codex",
        &places.codex_current().join("node_modules/.bin/codex"),
    );
    let mut keep = vec![PathBuf::from(version)];
    keep.extend(before);
    prune_dirs(&root, &keep);
    Ok(reported)
}
