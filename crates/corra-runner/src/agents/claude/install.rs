use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::agents::Harness;
use crate::agents::updates::{
    PART, Places, RUN_WAIT, Release, client, expose, fetch_checked, installed_version, musl,
    parse_version, point, prune, try_binary,
};

pub fn adopt(places: &Places) -> Result<()> {
    let old = places.home.join(".local/share/claude/versions");
    let link = places.home.join(".local/bin/claude");
    let versions = places.claude_versions();
    let Some(version) = std::fs::read_link(&link)
        .ok()
        .filter(|to| to.parent() == Some(&old) && to.is_file() && !versions.exists())
        .and_then(|to| to.file_name().map(|n| versions.join(n)))
    else {
        return Ok(());
    };
    std::fs::create_dir_all(places.claude_root())?;
    std::fs::rename(&old, &versions)?;
    point(&places.claude_launcher(), &version)?;
    point(&link, &places.claude_launcher())
}

static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) async fn install(places: &Places, say: impl FnOnce(String)) -> Result<()> {
    let missing = || super::Claude.installed().is_none() && !super::Claude.pinned();
    if !missing() {
        return Ok(());
    }
    let _one = INSTALL.lock().await;
    if !missing() {
        return Ok(());
    }
    let client = client();
    let version = latest(&client, places).await?.version;
    say(format!("Installing Claude Code {version} on this machine."));
    put(&client, places, &version).await.map(drop)
}

pub(super) async fn latest(client: &reqwest::Client, places: &Places) -> Result<Release> {
    let text = client
        .get(format!(
            "{}/latest",
            places.claude_releases.trim_end_matches('/')
        ))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let v = text.trim();
    if parse_version(v).as_deref() != Some(v) {
        bail!("Claude Code's releases didn't name a version");
    }
    Ok(Release {
        version: v.to_string(),
        download: None,
    })
}

fn platform() -> Result<String> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        a => bail!("Claude Code has no build for {a}"),
    };
    Ok(format!("linux-{arch}{}", if musl() { "-musl" } else { "" }))
}

pub(super) async fn update(
    client: &reqwest::Client,
    places: &Places,
    version: &str,
) -> Result<String> {
    let _one = INSTALL.lock().await;
    if let Some(here) = already_here(places, version).await {
        return Ok(here);
    }
    put(client, places, version).await
}

async fn already_here(places: &Places, version: &str) -> Option<String> {
    let dest = places.claude_versions().join(version);
    let current = places.claude_launcher().canonicalize().ok()?;
    if dest.canonicalize().ok()? != current {
        return None;
    }
    tokio::task::spawn_blocking(move || installed_version(&dest, RUN_WAIT))
        .await
        .ok()?
}

async fn put(client: &reqwest::Client, places: &Places, version: &str) -> Result<String> {
    let platform = platform()?;
    let base = places.claude_releases.trim_end_matches('/');
    let manifest: Value = client
        .get(format!("{base}/{version}/manifest.json"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await
        .context("reading Claude Code's release manifest")?;
    let build = &manifest["platforms"][&platform];
    let (Some(sum), Some(size)) = (build["checksum"].as_str(), build["size"].as_u64()) else {
        bail!("Claude Code {version} has no build for {platform}");
    };
    let versions = places.claude_versions();
    tokio::fs::create_dir_all(&versions).await?;
    let part = places.claude_root().join(format!("{version}.{PART}"));
    fetch_checked::<sha2::Sha256>(
        client,
        &format!("{base}/{version}/{platform}/claude"),
        &part,
        size,
        sum,
    )
    .await?;
    let reported = try_binary(&part).await?;
    let dest = versions.join(version);
    tokio::fs::rename(&part, &dest).await?;
    point(&places.claude_launcher(), &dest)?;
    expose(places, "claude", &places.claude_launcher());
    prune(&versions, &[dest]);
    Ok(reported)
}
