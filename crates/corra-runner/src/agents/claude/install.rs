use std::path::Path;

use anyhow::{Context, Result, bail};
use corra_proto::AgentKind;
use serde_json::Value;

use crate::agents::updates::{
    Found, PART, Places, Release, fetch_checked, musl, parse_version, point, prune, try_binary,
};

const IMAGE_CLAUDE: &str = "/usr/local/bin/claude";

pub(super) fn owns(places: &Places, found: &Found) -> bool {
    places.managed
        && !found.pinned(AgentKind::Claude)
        && found
            .bin(AgentKind::Claude)
            .is_none_or(|p| *p == places.claude_launcher() || p == Path::new(IMAGE_CLAUDE))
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
    prune(&versions, &[dest]);
    Ok(reported)
}
