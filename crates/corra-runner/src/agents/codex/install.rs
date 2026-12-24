use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use corra_proto::NoticeLevel;

use super::super::SessionCtx;
use super::super::updates::{
    MAX_DOWNLOAD, PART, Places, RUN_WAIT, Release, discard, expose, fetch_checked,
    installed_version, npm_download, npm_latest, point, prune_dirs, unpack_tree,
};

pub const PACKAGE: &str = "@openai/codex";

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

fn platform() -> Result<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok(("linux-x64", "x86_64-unknown-linux-musl")),
        ("linux", "aarch64") => Ok(("linux-arm64", "aarch64-unknown-linux-musl")),
        (os, arch) => bail!("Codex has no build for {os} on {arch}"),
    }
}

pub async fn latest(client: &reqwest::Client, places: &Places) -> Result<Release> {
    let version = npm_latest(client, places, PACKAGE).await?;
    let build = format!("{version}-{}", platform()?.0);
    let download = Some(npm_download(client, places, PACKAGE, &build).await?);
    Ok(Release { version, download })
}

pub async fn install(ctx: &SessionCtx) -> Result<PathBuf> {
    if let Some(p) = installed() {
        return Ok(p);
    }
    let places = Places::here(false);
    let client = super::super::updates::client();
    let release = latest(&client, &places).await?;
    ctx.out.notice(
        NoticeLevel::Info,
        format!("Installing Codex {} on this machine.", release.version),
    );
    install_missing(&client, &places, &release).await
}

pub async fn ensure() -> Result<PathBuf> {
    if let Some(p) = installed() {
        return Ok(p);
    }
    let places = Places::here(false);
    let client = super::super::updates::client();
    let release = latest(&client, &places).await?;
    install_missing(&client, &places, &release).await
}

static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn update(client: &reqwest::Client, places: &Places, rel: &Release) -> Result<String> {
    let _one = INSTALL.lock().await;
    put(client, places, rel).await
}

async fn install_missing(
    client: &reqwest::Client,
    places: &Places,
    rel: &Release,
) -> Result<PathBuf> {
    let _one = INSTALL.lock().await;
    if !places.codex_bin().is_file() {
        put(client, places, rel).await?;
    }
    Ok(places.codex_bin())
}

async fn put(client: &reqwest::Client, places: &Places, rel: &Release) -> Result<String> {
    let Some(d) = &rel.download else {
        bail!("the Codex release has no download");
    };
    let version = rel.version.as_str();
    let root = places.codex_root();
    tokio::fs::create_dir_all(&root).await?;
    let archive = root.join(format!("codex.tgz.{PART}"));
    fetch_checked::<sha2::Sha512>(client, &d.url, &archive, MAX_DOWNLOAD, &d.sha512).await?;
    let part = root.join(format!("{version}.{PART}"));
    if part.exists() {
        tokio::fs::remove_dir_all(&part).await?;
    }
    let inside = Path::new("package/vendor").join(platform()?.1);
    unpack_tree(&archive, inside, &part, "Codex").await?;
    let bin = part.join("bin/codex");
    let reported = tokio::task::spawn_blocking(move || installed_version(&bin, RUN_WAIT))
        .await
        .ok()
        .flatten();
    let Some(reported) = reported else {
        discard(std::fs::remove_dir_all(&part), &part);
        bail!("the new Codex doesn't run on this machine");
    };
    let dest = root.join(version);
    if dest.exists() {
        tokio::fs::remove_dir_all(&dest).await?;
    }
    tokio::fs::rename(&part, &dest).await?;
    let before = std::fs::read_link(places.codex_current()).ok();
    point(&places.codex_current(), Path::new(version))?;
    expose(places, "codex", &places.codex_bin());
    let mut keep = vec![PathBuf::from(version)];
    keep.extend(before);
    prune_dirs(&root, &keep);
    Ok(reported)
}
