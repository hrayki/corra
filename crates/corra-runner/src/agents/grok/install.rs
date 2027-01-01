use std::path::PathBuf;

use anyhow::{Result, bail};

use crate::agents::Harness;
use crate::agents::updates::{
    MAX_DOWNLOAD, PART, Places, RUN_WAIT, Release, client, expose, fetch_checked,
    installed_version, musl, parse_version, point, prune, try_binary,
};

static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) async fn install(say: crate::agents::Say) -> Result<PathBuf> {
    if let Some(bin) = super::Grok.installed() {
        return Ok(bin);
    }
    let _one = INSTALL.lock().await;
    if let Some(bin) = super::Grok.installed() {
        return Ok(bin);
    }
    let places = Places::here(false);
    let client = client();
    let version = latest(&client, &places).await?.version;
    say(format!("Installing Grok Build {version} on this machine."));
    put(&client, &places, &version).await?;
    Ok(places.grok_bin())
}

async fn text_at(client: &reqwest::Client, url: String) -> Result<String> {
    let answer = client.get(url).send().await?.error_for_status()?;
    Ok(answer.text().await?.trim().to_string())
}

pub(super) async fn latest(client: &reqwest::Client, places: &Places) -> Result<Release> {
    let base = places.grok_releases.trim_end_matches('/');
    let version = text_at(client, format!("{base}/latest")).await?;
    if parse_version(&version).as_deref() != Some(version.as_str()) {
        bail!("Grok Build's releases didn't name a version");
    }
    Ok(Release {
        version,
        download: None,
    })
}

pub(super) async fn update(
    client: &reqwest::Client,
    places: &Places,
    version: &str,
) -> Result<String> {
    let _one = INSTALL.lock().await;
    let dest = places.grok_versions().join(version);
    let here = places.grok_bin().canonicalize().ok();
    if here.is_some() && here == dest.canonicalize().ok() {
        let asked = tokio::task::spawn_blocking(move || installed_version(&dest, RUN_WAIT)).await?;
        if let Some(said) = asked {
            return Ok(said);
        }
    }
    put(client, places, version).await
}

async fn put(client: &reqwest::Client, places: &Places, version: &str) -> Result<String> {
    if musl() {
        bail!("Grok Build needs glibc, which this machine doesn't have");
    }
    let arch = std::env::consts::ARCH;
    let base = places.grok_releases.trim_end_matches('/');
    let url = format!("{base}/agent-host-{version}-linux-{arch}");
    let sums = text_at(client, format!("{url}.sha256")).await?;
    let Some(sum) = sums.split_whitespace().next() else {
        bail!("Grok Build {version} has no checksum for linux-{arch}");
    };
    let versions = places.grok_versions();
    tokio::fs::create_dir_all(&versions).await?;
    let part = places.grok_dir().join(format!("{version}.{PART}"));
    fetch_checked::<sha2::Sha256>(client, &url, &part, MAX_DOWNLOAD, sum).await?;
    let reported = try_binary(&part).await?;
    let dest = versions.join(version);
    tokio::fs::rename(&part, &dest).await?;
    point(&places.grok_bin(), &dest)?;
    expose(places, "grok", &places.grok_bin());
    prune(&versions, &[dest]);
    Ok(reported)
}
