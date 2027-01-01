use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use corra_core::versions::newer;
use corra_proto::{AgentAvailability, AgentKind, AgentUpdate, HarnessInfo, now_ms};
use futures_util::StreamExt;
use futures_util::future::join_all;
use reqwest::header::{CONTENT_RANGE, ETAG, HeaderValue, IF_RANGE, RANGE};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Digest;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

const CLAUDE_RELEASES: &str = "https://downloads.claude.ai/claude-code-releases";

const AGY_MANIFESTS: &str =
    "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests";

const GROK_RELEASES: &str = "https://x.ai/cli/unified";

const NPM_REGISTRY: &str = "https://registry.npmjs.org";

const EVERY_MS: i64 = 60 * 60 * 1000;

const RETRY_MS: i64 = 24 * 60 * 60 * 1000;

const STALE_PART: Duration = Duration::from_secs(60 * 60);

pub(crate) const PART: &str = "corra-part";

pub(crate) const MAX_DOWNLOAD: u64 = 1 << 30;

pub(crate) const RUN_WAIT: Duration = Duration::from_secs(30);

pub(super) const NPM_WAIT: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone)]
pub struct Places {
    pub home: PathBuf,
    pub managed: bool,
    pub claude_releases: String,
    pub agy_manifests: String,
    pub grok_releases: String,
    pub npm_registry: String,
}

impl Places {
    pub fn here(managed: bool) -> Places {
        Places {
            home: crate::paths::home(),
            managed,
            claude_releases: CLAUDE_RELEASES.into(),
            agy_manifests: AGY_MANIFESTS.into(),
            grok_releases: GROK_RELEASES.into(),
            npm_registry: NPM_REGISTRY.into(),
        }
    }

    pub(super) fn corra(&self) -> PathBuf {
        self.home.join(".corra")
    }

    pub(super) fn keeps(&self, program: &Path) -> bool {
        let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        real(program).starts_with(real(&self.corra()))
    }

    pub(super) fn came_with(&self) -> PathBuf {
        self.corra().join("came-with.json")
    }

    fn versions(&self) -> Versions {
        Versions(self.corra().join("agent-versions.json"))
    }

    pub(super) fn codex_root(&self) -> PathBuf {
        self.corra().join("codex")
    }

    pub(super) fn codex_current(&self) -> PathBuf {
        self.codex_root().join("current")
    }

    pub fn codex_bin(&self) -> PathBuf {
        self.codex_current().join("bin/codex")
    }

    pub(super) fn opencode_dir(&self) -> PathBuf {
        self.corra().join("opencode")
    }

    pub fn opencode_bin(&self) -> PathBuf {
        self.opencode_dir().join("opencode")
    }

    pub fn opencode_context(&self, name: &str) -> PathBuf {
        self.opencode_dir()
            .join("context")
            .join(format!("{name}.md"))
    }

    pub(super) fn registry(&self, package: &str) -> String {
        format!(
            "{}/{}",
            self.npm_registry.trim_end_matches('/'),
            package.replace('/', "%2f")
        )
    }

    pub(super) fn record(&self) -> PathBuf {
        self.corra().join("agent-updates.json")
    }

    pub(super) fn claude_launcher(&self) -> PathBuf {
        self.claude_root().join("claude")
    }

    pub(super) fn claude_root(&self) -> PathBuf {
        self.corra().join("claude")
    }

    pub(super) fn claude_versions(&self) -> PathBuf {
        self.claude_root().join("versions")
    }

    pub(super) fn agy_dir(&self) -> PathBuf {
        self.corra().join("agy")
    }

    pub fn agy_bin(&self) -> PathBuf {
        self.agy_dir().join("agy")
    }

    pub(super) fn grok_dir(&self) -> PathBuf {
        self.corra().join("grok")
    }

    pub(super) fn grok_auth(&self) -> PathBuf {
        self.grok_dir().join("auth.json")
    }

    pub(super) fn grok_versions(&self) -> PathBuf {
        self.grok_dir().join("versions")
    }

    pub fn grok_bin(&self) -> PathBuf {
        self.grok_dir().join("grok")
    }
}

#[derive(Debug, Clone, Default)]
pub struct Found {
    bins: HashMap<AgentKind, PathBuf>,
    pinned: HashSet<AgentKind>,
}

impl Found {
    pub fn new(bins: HashMap<AgentKind, PathBuf>, pinned: HashSet<AgentKind>) -> Found {
        Found { bins, pinned }
    }

    pub fn bin(&self, kind: AgentKind) -> Option<&PathBuf> {
        self.bins.get(&kind)
    }

    pub fn pinned(&self, kind: AgentKind) -> bool {
        self.pinned.contains(&kind)
    }
}

pub struct Release {
    pub version: String,
    pub download: Option<Download>,
}

pub struct Download {
    pub url: String,
    pub sha512: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Record {
    #[serde(default)]
    pub checked_at: i64,
    #[serde(default)]
    pub agents: Vec<AgentAvailability>,
    #[serde(default)]
    pub failed: Vec<FailedAt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FailedAt {
    pub agent: AgentKind,
    pub to: String,
    pub at: i64,
}

impl Record {
    pub fn load(places: &Places) -> Record {
        std::fs::read(places.record())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save(&self, places: &Places) -> Result<()> {
        let path = places.record();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(PART);
        std::fs::write(&tmp, serde_json::to_vec(self)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

pub fn due(checked_at: i64, now: i64) -> bool {
    !(0..EVERY_MS).contains(&(now - checked_at))
}

pub(super) fn parse_version(out: &str) -> Option<String> {
    out.split_whitespace()
        .map(|w| {
            w.trim_start_matches(['v', 'V'])
                .trim_end_matches(|c: char| !c.is_ascii_alphanumeric())
        })
        .find(|w| {
            let core = w.split(['-', '+']).next().unwrap_or_default();
            let parts: Vec<&str> = core.split('.').collect();
            parts.len() >= 2
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                && w.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
        })
        .map(str::to_string)
}

fn shown_version(out: &str) -> Option<String> {
    parse_version(out).or_else(|| {
        out.lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(|l| l.chars().take(40).collect())
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Stamp {
    size: u64,
    modified: i64,
    changed: i64,
}

#[derive(Serialize, Deserialize)]
struct KeptVersion {
    stamp: Stamp,
    version: String,
}

#[cfg(unix)]
pub(super) fn stamp(program: &Path) -> Option<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(program).ok()?;
    let nanos = |s: i64, n: i64| s.saturating_mul(1_000_000_000).saturating_add(n);
    Some(Stamp {
        size: m.size(),
        modified: nanos(m.mtime(), m.mtime_nsec()),
        changed: nanos(m.ctime(), m.ctime_nsec()),
    })
}

#[cfg(not(unix))]
pub(super) fn stamp(_: &Path) -> Option<Stamp> {
    None
}

struct Versions(PathBuf);

impl Versions {
    fn load(&self) -> HashMap<PathBuf, KeptVersion> {
        std::fs::read(&self.0)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn keep(&self, program: PathBuf, said: KeptVersion) -> Result<()> {
        let mut all = self.load();
        all.retain(|p, _| p.exists());
        all.insert(program, said);
        let tmp = self.0.with_extension(PART);
        std::fs::write(&tmp, serde_json::to_vec(&all)?)?;
        std::fs::rename(&tmp, &self.0)?;
        Ok(())
    }
}

static VERSIONS: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn installed_version(bin: &Path, wait: Duration) -> Option<String> {
    version_kept_in(&Places::here(false), bin, wait)
}

fn version_kept_in(places: &Places, bin: &Path, wait: Duration) -> Option<String> {
    let kept = places.versions();
    let program = bin.canonicalize().ok().filter(|p| places.keeps(p));
    let before = program.as_deref().and_then(stamp);
    if let (Some(p), Some(s)) = (&program, &before) {
        let _one = VERSIONS.lock().unwrap();
        if let Some(said) = kept.load().remove(p).filter(|k| k.stamp == *s) {
            return Some(said.version);
        }
    }
    let version = asked_version(bin, wait)?;
    if let (Some(program), Some(stamp)) = (program, before) {
        let _one = VERSIONS.lock().unwrap();
        let said = KeptVersion {
            stamp,
            version: version.clone(),
        };
        if let Err(e) = kept.keep(program, said) {
            tracing::debug!("couldn't keep the version of {}: {e:#}", bin.display());
        }
    }
    Some(version)
}

fn asked_version(bin: &Path, wait: Duration) -> Option<String> {
    let mut tries = 0;
    let mut child = loop {
        match std::process::Command::new(bin)
            .arg("--version")
            .env_remove("CORRA_TOKEN")
            .env_remove("CORRA_TOKEN_FILE")
            .env("DISABLE_AUTOUPDATER", "1")
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            .env("OPENCODE_DISABLE_AUTOUPDATE", "1")
            .env("GROK_DISABLE_AUTOUPDATER", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(c) => break c,
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return None,
        }
    };
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if start.elapsed() < wait => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let killed = child.kill();
                if let Err(e) = killed.and(child.wait().map(drop)) {
                    tracing::debug!("couldn't stop {}: {e}", bin.display());
                }
                return None;
            }
        }
    }
    let mut out = String::new();
    std::io::Read::read_to_string(child.stdout.as_mut()?, &mut out).ok()?;
    shown_version(&out)
}

pub fn recall(mut agents: Vec<AgentAvailability>, record: &Record) -> Vec<AgentAvailability> {
    for a in &mut agents {
        let Some(kept) = record.agents.iter().find(|r| r.kind == a.kind) else {
            a.update = None;
            continue;
        };
        a.latest.clone_from(&kept.latest);
        a.update = kept.update.clone().filter(|u| match u {
            AgentUpdate::Updating { .. } => false,
            AgentUpdate::Failed { to, .. } => to.is_none() || *to != a.version,
            AgentUpdate::Outdated { latest } => {
                a.version.as_deref().is_some_and(|v| newer(latest, v))
            }
        });
    }
    agents
}

pub(crate) fn set(
    agents: &mut Vec<AgentAvailability>,
    kind: AgentKind,
    version: Option<String>,
    update: Option<AgentUpdate>,
) {
    match agents.iter_mut().find(|a| a.kind == kind) {
        Some(a) => {
            a.version = version;
            a.update = update;
        }
        None if version.is_some() || update.is_some() => agents.push(AgentAvailability {
            kind,
            version,
            update,
            latest: None,
            harness: Some(HarnessInfo::of(kind)),
        }),
        None => {}
    }
}

pub fn client() -> reqwest::Client {
    crate::tls::third_party_http_builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(120))
        .build()
        .unwrap_or_default()
}

pub(super) fn musl() -> bool {
    ["/lib/libc.musl-x86_64.so.1", "/lib/libc.musl-aarch64.so.1"]
        .iter()
        .any(|p| Path::new(p).exists())
}

pub(super) fn avx2() -> bool {
    std::fs::read_to_string("/proc/cpuinfo")
        .is_ok_and(|c| c.split_whitespace().any(|w| w == "avx2"))
}

pub(super) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

const TRIES: u32 = 5;
const TRY_AGAIN: Duration = Duration::from_millis(500);

enum Stopped {
    ForGood(anyhow::Error),
    Dropped(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for Stopped {
    fn from(e: E) -> Stopped {
        Stopped::ForGood(e.into())
    }
}

struct Part<D> {
    file: tokio::fs::File,
    hash: D,
    size: u64,
    tag: Option<HeaderValue>,
}

impl<D: Digest> Part<D> {
    async fn create(to: &Path) -> Result<Part<D>> {
        Ok(Part {
            file: tokio::fs::File::create(to).await?,
            hash: D::new(),
            size: 0,
            tag: None,
        })
    }

    async fn go_on(
        &mut self,
        client: &reqwest::Client,
        url: &str,
        max: u64,
    ) -> Result<(), Stopped> {
        let mut asked = client.get(url);
        if self.size > 0 {
            asked = asked.header(RANGE, format!("bytes={}-", self.size));
            if let Some(tag) = &self.tag {
                asked = asked.header(IF_RANGE, tag);
            }
        }
        let answer = asked.send().await.map_err(|e| Stopped::Dropped(e.into()))?;
        let status = answer.status();
        if let Err(e) = answer.error_for_status_ref() {
            return Err(match status.as_u16() {
                408 | 429 | 500.. => Stopped::Dropped(e.into()),
                _ => e.into(),
            });
        }
        let from_here = answer
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|r| r.to_str().ok())
            .is_some_and(|r| r.starts_with(&format!("bytes {}-", self.size)));
        if self.size > 0 && !(status == reqwest::StatusCode::PARTIAL_CONTENT && from_here) {
            self.file.set_len(0).await?;
            self.file.rewind().await?;
            self.hash = D::new();
            self.size = 0;
        }
        self.tag = answer.headers().get(ETAG).cloned();
        let mut body = answer.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| Stopped::Dropped(e.into()))?;
            if self.size + chunk.len() as u64 > max {
                return Err(anyhow!("the download is bigger than its release says").into());
            }
            self.file.write_all(&chunk).await?;
            self.hash.update(&chunk);
            self.size += chunk.len() as u64;
        }
        Ok(())
    }

    async fn finish(mut self) -> Result<String> {
        self.file.flush().await?;
        self.file.sync_all().await?;
        let kept = self.file.metadata().await?.len();
        if kept != self.size {
            bail!("the disk kept {kept} of the download's {} bytes", self.size);
        }
        drop(self.file.into_std().await);
        Ok(hex(&self.hash.finalize()))
    }
}

pub(crate) async fn fetch_checked<D: Digest>(
    client: &reqwest::Client,
    url: &str,
    to: &Path,
    max: u64,
    want: &str,
) -> Result<()> {
    let got = tokio::time::timeout(Duration::from_secs(30 * 60), async {
        let mut part = Part::<D>::create(to).await?;
        let mut tries = 0;
        loop {
            let had = part.size;
            let e = match part.go_on(client, url, max).await {
                Ok(()) => break,
                Err(Stopped::ForGood(e)) => return Err(e),
                Err(Stopped::Dropped(e)) => e,
            };
            tries = if part.size > had { 1 } else { tries + 1 };
            if tries == TRIES {
                return Err(e);
            }
            tracing::info!("a download stopped at {} bytes, going on: {e:#}", part.size);
            tokio::time::sleep(TRY_AGAIN * 2u32.pow(tries - 1)).await;
        }
        part.finish().await
    })
    .await
    .map_err(|_| anyhow!("the download took over 30 minutes"))
    .and_then(|r| r);
    match got {
        Ok(sum) if sum.eq_ignore_ascii_case(want) => Ok(()),
        Ok(_) => {
            discard(std::fs::remove_file(to), to);
            bail!("the download doesn't match its checksum")
        }
        Err(e) => {
            discard(std::fs::remove_file(to), to);
            Err(e)
        }
    }
}

pub(crate) async fn try_binary(path: &Path) -> Result<String> {
    use std::os::unix::fs::PermissionsExt;
    let ran = async {
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).await?;
        let p = path.to_path_buf();
        tokio::task::spawn_blocking(move || installed_version(&p, RUN_WAIT))
            .await?
            .ok_or_else(|| anyhow!("the new build doesn't run on this machine"))
    }
    .await;
    if ran.is_err() {
        discard(std::fs::remove_file(path), path);
    }
    ran
}

pub(super) fn point(launcher: &Path, target: &Path) -> Result<()> {
    let dir = launcher
        .parent()
        .ok_or_else(|| anyhow!("{} has no folder", launcher.display()))?;
    let name = launcher
        .file_name()
        .ok_or_else(|| anyhow!("{} has no name", launcher.display()))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.{PART}", name.to_string_lossy()));
    discard(std::fs::remove_file(&tmp), &tmp);
    std::os::unix::fs::symlink(target, &tmp)?;
    std::fs::rename(&tmp, launcher)?;
    Ok(())
}

fn running() -> HashSet<PathBuf> {
    let Ok(procs) = std::fs::read_dir("/proc") else {
        return HashSet::new();
    };
    procs
        .flatten()
        .filter(|p| {
            p.file_name()
                .to_string_lossy()
                .bytes()
                .all(|b| b.is_ascii_digit())
        })
        .filter_map(|p| std::fs::read_link(p.path().join("exe")).ok())
        .map(|exe| {
            let s = exe.to_string_lossy();
            PathBuf::from(s.strip_suffix(" (deleted)").unwrap_or(&s))
        })
        .collect()
}

pub(super) fn prune(versions: &Path, keep: &[PathBuf]) {
    let Ok(entries) = std::fs::read_dir(versions) else {
        return;
    };
    let keep: HashSet<PathBuf> = keep.iter().filter_map(|p| p.canonicalize().ok()).collect();
    let busy = running();
    for e in entries.flatten() {
        let Ok(path) = e.path().canonicalize() else {
            continue;
        };
        let name = e.file_name().to_string_lossy().to_string();
        if keep.contains(&path)
            || busy.contains(&path)
            || parse_version(&name).as_deref() != Some(name.as_str())
        {
            continue;
        }
        discard(std::fs::remove_file(&path), &path);
    }
}

pub(crate) async fn unpack_one(
    archive: &Path,
    to: &Path,
    what: &'static str,
    pick: impl Fn(&Path) -> bool + Send + 'static,
) -> Result<()> {
    let (from, dest) = (archive.to_path_buf(), to.to_path_buf());
    let unpacked = tokio::task::spawn_blocking(move || -> Result<()> {
        let file = std::fs::File::open(&from)?;
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
        for entry in tar.entries()? {
            let mut entry = entry?;
            if pick(&entry.path()?) {
                entry.unpack(&dest)?;
                return Ok(());
            }
        }
        bail!("the {what} download has no binary")
    })
    .await
    .map_err(|e| anyhow!("unpacking stopped: {e}"))
    .and_then(|r| r);
    discard(std::fs::remove_file(archive), archive);
    if unpacked.is_err() {
        discard(std::fs::remove_file(to), to);
    }
    unpacked
}

pub(super) async fn unpack_tree(
    archive: &Path,
    inside: PathBuf,
    to: &Path,
    what: &'static str,
) -> Result<()> {
    let (from, dest) = (archive.to_path_buf(), to.to_path_buf());
    let unpacked = tokio::task::spawn_blocking(move || -> Result<()> {
        std::fs::create_dir_all(&dest)?;
        let file = std::fs::File::open(&from)?;
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
        let mut any = false;
        for entry in tar.entries()? {
            let mut entry = entry?;
            let path = entry.path()?.into_owned();
            let Ok(rest) = path.strip_prefix(&inside) else {
                continue;
            };
            if rest.as_os_str().is_empty() || !entry.header().entry_type().is_file() {
                continue;
            }
            if rest
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                bail!("the {what} download names a file outside its folder");
            }
            let file = dest.join(rest);
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            entry.unpack(&file)?;
            any = true;
        }
        if any {
            Ok(())
        } else {
            bail!("the {what} download has no files for this machine")
        }
    })
    .await
    .map_err(|e| anyhow!("unpacking stopped: {e}"))
    .and_then(|r| r);
    discard(std::fs::remove_file(archive), archive);
    if unpacked.is_err() {
        discard(std::fs::remove_dir_all(to), to);
    }
    unpacked
}

pub(crate) async fn npm_download(
    client: &reqwest::Client,
    places: &Places,
    package: &str,
    version: &str,
) -> Result<Download> {
    let meta: Value = client
        .get(format!("{}/{version}", places.registry(package)))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await
        .with_context(|| format!("reading {package}'s npm release"))?;
    let (Some(url), Some(sha512)) = (
        meta["dist"]["tarball"].as_str(),
        meta["dist"]["integrity"]
            .as_str()
            .and_then(sha512_of_integrity),
    ) else {
        bail!("{package} {version} has no download with a checksum");
    };
    Ok(Download {
        url: url.to_string(),
        sha512,
    })
}

pub(super) fn sha512_of_integrity(integrity: &str) -> Option<String> {
    use base64::Engine;
    let b64 = integrity
        .split_whitespace()
        .find_map(|s| s.strip_prefix("sha512-"))?;
    let raw = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    (raw.len() == 64).then(|| hex(&raw))
}

pub(crate) async fn npm_latest(
    client: &reqwest::Client,
    places: &Places,
    package: &str,
) -> Result<String> {
    let meta: Value = client
        .get(format!("{}/latest", places.registry(package)))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await
        .with_context(|| format!("reading {package}'s npm release"))?;
    let v = meta["version"].as_str().unwrap_or_default();
    if parse_version(v).as_deref() != Some(v) {
        bail!("{package}'s npm release didn't name a version");
    }
    Ok(v.to_string())
}

pub(super) fn prune_dirs(root: &Path, keep: &[PathBuf]) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let busy = running();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let path = e.path();
        if keep.iter().any(|k| k.as_os_str() == name.as_str())
            || parse_version(&name).as_deref() != Some(name.as_str())
            || path.is_symlink()
            || !path.is_dir()
            || busy.iter().any(|exe| exe.starts_with(&path))
        {
            continue;
        }
        discard(std::fs::remove_dir_all(&path), &path);
    }
}

pub(super) fn expose(places: &Places, name: &str, target: &Path) {
    let link = places.home.join(".local/bin").join(name);
    let ours = std::fs::read_link(&link).is_ok_and(|to| to.starts_with(places.corra()));
    if !ours && (link.symlink_metadata().is_ok() || super::came_with::on_path(name).is_some()) {
        return;
    }
    if let Err(e) = point(&link, target) {
        tracing::warn!("couldn't put {name} in ~/.local/bin: {e:#}");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Hourly,
    Now,
    Update(AgentKind),
    Before(AgentKind),
}

impl Ask {
    fn covers(self, kind: AgentKind) -> bool {
        match self {
            Ask::Hourly | Ask::Now => true,
            Ask::Update(k) | Ask::Before(k) => k == kind,
        }
    }

    fn retries(self) -> bool {
        matches!(self, Ask::Now | Ask::Update(_))
    }

    fn installs(self, kind: AgentKind) -> bool {
        match self {
            Ask::Hourly | Ask::Now => false,
            Ask::Update(k) | Ask::Before(k) => k == kind,
        }
    }

    fn may_touch_theirs(self) -> bool {
        matches!(self, Ask::Update(_))
    }
}

struct Checked {
    kind: AgentKind,
    installed: Option<String>,
    owned: bool,
    replaces: bool,
    bin: Option<PathBuf>,
    release: Result<Release>,
}

async fn check(
    client: &reqwest::Client,
    places: &Places,
    found: &Found,
    kind: AgentKind,
    ask: Ask,
) -> Option<Checked> {
    let harness = super::harness(kind);
    let bin = found.bin(kind).cloned();
    let owned = harness.owns(places, found) || (bin.is_none() && ask.installs(kind));
    let replaces = owned && bin.as_ref().is_some_and(|b| !harness.ours(places, b));
    if bin.is_none() && !owned {
        return None;
    }
    let version = async {
        let b = bin.clone()?;
        tokio::task::spawn_blocking(move || installed_version(&b, RUN_WAIT))
            .await
            .ok()
            .flatten()
    };
    let (installed, release) = tokio::join!(version, harness.latest(client, places));
    Some(Checked {
        kind,
        installed,
        owned,
        replaces,
        bin,
        release,
    })
}

async fn update_theirs(kind: AgentKind, bin: &Path, to: &str) -> Result<String> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(super::harness(kind).own_update())
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let out = tokio::time::timeout(NPM_WAIT, unless_it_asks(cmd.spawn()?, QUIET))
        .await
        .map_err(|_| anyhow!("its own update took over 30 minutes"))??;
    let b = bin.to_path_buf();
    let now = tokio::task::spawn_blocking(move || installed_version(&b, RUN_WAIT)).await?;
    match now {
        Some(v) if !newer(to, &v) => Ok(v),
        _ => bail!("{}", said(&out)),
    }
}

const QUIET: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Said {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

async fn unless_it_asks(mut child: tokio::process::Child, quiet: Duration) -> Result<Said> {
    use tokio::io::AsyncReadExt;
    let (Some(mut out), Some(mut err)) = (child.stdout.take(), child.stderr.take()) else {
        bail!("its own update can't be read");
    };
    let mut said = Said::default();
    let (mut from_out, mut from_err) = ([0; 4096], [0; 4096]);
    let (mut out_open, mut err_open) = (true, true);
    while out_open || err_open {
        let asks = question(&said.stdout).or_else(|| question(&said.stderr));
        tokio::select! {
            n = out.read(&mut from_out), if out_open => {
                let n = n?;
                out_open = n > 0;
                said.stdout.extend_from_slice(&from_out[..n]);
            }
            n = err.read(&mut from_err), if err_open => {
                let n = n?;
                err_open = n > 0;
                said.stderr.extend_from_slice(&from_err[..n]);
            }
            () = tokio::time::sleep(quiet), if asks.is_some() => {
                bail!(
                    "its own update asks \"{}\", which can't be answered from here. Update it where it was installed, like the project's setup script.",
                    asks.unwrap_or_default()
                );
            }
        }
    }
    child.wait().await?;
    Ok(said)
}

fn question(said: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(said);
    let last: Vec<&str> = text
        .lines()
        .map(|l| l.trim_matches(|c: char| !c.is_alphanumeric() && c != '?'))
        .filter(|l| !l.is_empty())
        .collect();
    let asked = last
        .iter()
        .rev()
        .take(6)
        .find(|l| l.ends_with('?') && l.contains(' '))?;
    Some(asked.chars().take(200).collect())
}

fn said(out: &Said) -> String {
    let text = [&out.stderr, &out.stdout].map(|b| String::from_utf8_lossy(b).into_owned());
    let line = text
        .iter()
        .flat_map(|t| t.lines().rev())
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("its own update changed nothing");
    line.chars().take(300).collect()
}

type Alone = tokio::sync::OwnedMutexGuard<()>;

pub type Known = std::sync::Mutex<Option<Vec<AgentAvailability>>>;

async fn alone_with(kind: AgentKind, ask: Ask) -> Option<Alone> {
    static EACH: LazyLock<HashMap<AgentKind, Arc<tokio::sync::Mutex<()>>>> =
        LazyLock::new(|| AgentKind::ALL.map(|k| (k, Arc::default())).into());
    let one = EACH[&kind].clone();
    match ask {
        Ask::Hourly | Ask::Now => one.try_lock_owned().ok(),
        Ask::Update(_) | Ask::Before(_) => Some(one.lock_owned().await),
    }
}

struct Due {
    kind: AgentKind,
    installed: Option<String>,
    theirs: Option<PathBuf>,
    release: Release,
    alone: Alone,
}

pub async fn run(
    places: &Places,
    found: &Found,
    known: &Known,
    ask: Ask,
    report: impl Fn(&[AgentAvailability]),
) -> Record {
    tidy(places);
    let client = client();
    let now_is = |kind, version, update| {
        let mut known = known.lock().unwrap();
        set(known.get_or_insert_default(), kind, version, update);
    };
    let tell = || report(known.lock().unwrap().get_or_insert_default());
    let checks = AgentKind::ALL
        .into_iter()
        .filter(|kind| ask.covers(*kind))
        .map(|kind| {
            let client = &client;
            async move {
                let alone = alone_with(kind, ask).await?;
                Some((check(client, places, found, kind, ask).await?, alone))
            }
        });
    let checked = join_all(checks).await;
    let before = Record::load(places);
    let gone: Vec<AgentKind> = AgentKind::ALL
        .into_iter()
        .filter(|k| matches!(ask, Ask::Hourly | Ask::Now) && found.bin(*k).is_none())
        .collect();
    for a in known.lock().unwrap().iter_mut().flatten() {
        if gone.contains(&a.kind) {
            (a.version, a.update) = (None, None);
        }
    }
    let mut failed: HashMap<AgentKind, Option<FailedAt>> = HashMap::new();
    let mut due = vec![];
    let mut seen = vec![];
    for (c, alone) in checked.into_iter().flatten() {
        let release = match c.release {
            Ok(r) => r,
            Err(e) => {
                let failed = c.owned.then(|| AgentUpdate::Failed {
                    to: None,
                    error: format!("{e:#}"),
                });
                now_is(c.kind, c.installed, failed);
                continue;
            }
        };
        let latest = release.version.clone();
        seen.push((c.kind, latest.clone()));
        if !c.replaces && c.installed.as_deref().is_some_and(|v| !newer(&latest, v)) {
            failed.insert(c.kind, None);
            now_is(c.kind, c.installed, None);
            continue;
        }
        let theirs = (!c.owned && ask.may_touch_theirs())
            .then_some(c.bin)
            .flatten();
        if !c.owned && theirs.is_none() {
            let outdated = c
                .installed
                .is_some()
                .then_some(AgentUpdate::Outdated { latest });
            now_is(c.kind, c.installed, outdated);
            continue;
        }
        let failed_lately = before.failed.iter().any(|f| {
            f.agent == c.kind && f.to == latest && (0..RETRY_MS).contains(&(now_ms() - f.at))
        });
        if failed_lately && !ask.retries() {
            continue;
        }
        now_is(
            c.kind,
            c.installed.clone(),
            Some(AgentUpdate::Updating { to: latest }),
        );
        due.push(Due {
            kind: c.kind,
            installed: c.installed,
            theirs,
            release,
            alone,
        });
    }
    for (kind, latest) in seen {
        let mut known = known.lock().unwrap();
        let agents = known.get_or_insert_default();
        if let Some(a) = agents.iter_mut().find(|a| a.kind == kind) {
            a.latest = Some(latest);
        }
    }
    tell();
    let updates = due.into_iter().map(|d| {
        let (client, now_is, tell) = (&client, &now_is, &tell);
        async move {
            let latest = d.release.version.clone();
            let updated = match &d.theirs {
                Some(bin) => update_theirs(d.kind, bin, &latest).await,
                None => {
                    let harness = super::harness(d.kind);
                    harness.update(client, places, &d.release).await
                }
            };
            let failed = match updated {
                Ok(v) => {
                    now_is(d.kind, Some(v), None);
                    None
                }
                Err(e) => {
                    tracing::warn!("couldn't update {}: {e:#}", d.kind.name());
                    let failed = AgentUpdate::Failed {
                        to: Some(latest.clone()),
                        error: format!("{e:#}"),
                    };
                    now_is(d.kind, d.installed, Some(failed));
                    Some(FailedAt {
                        agent: d.kind,
                        to: latest,
                        at: now_ms(),
                    })
                }
            };
            tell();
            drop(d.alone);
            (d.kind, failed)
        }
    });
    failed.extend(join_all(updates).await);
    noted(places, known, ask, failed)
}

fn noted(
    places: &Places,
    known: &Known,
    ask: Ask,
    failed: HashMap<AgentKind, Option<FailedAt>>,
) -> Record {
    static RECORD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = RECORD.lock().unwrap();
    let mut record = Record::load(places);
    if matches!(ask, Ask::Hourly | Ask::Now) {
        record.checked_at = now_ms();
    }
    record.agents = known.lock().unwrap().clone().unwrap_or_default();
    record.failed.retain(|f| !failed.contains_key(&f.agent));
    record.failed.extend(failed.into_values().flatten());
    if let Err(e) = record.save(places) {
        tracing::warn!("couldn't save when the agents were last updated: {e:#}");
    }
    record
}

fn stale(path: &Path) -> bool {
    path.symlink_metadata()
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > STALE_PART))
}

fn tidy(places: &Places) {
    let dirs = AgentKind::ALL
        .into_iter()
        .flat_map(|kind| super::harness(kind).install_dirs(places))
        .chain([places.home.join(".local/bin")]);
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            if !e.file_name().to_string_lossy().ends_with(PART) || !stale(&path) {
                continue;
            }
            let gone = if path.is_dir() && !path.is_symlink() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            discard(gone, &path);
        }
    }
}

pub(super) fn discard(gone: std::io::Result<()>, path: &Path) {
    if let Err(e) = gone
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::debug!("couldn't remove {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;

    type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

    const OPENCODE_TARGETS: [&str; 8] = [
        "linux-x64",
        "linux-x64-baseline",
        "linux-x64-musl",
        "linux-x64-baseline-musl",
        "linux-arm64",
        "linux-arm64-musl",
        "darwin-x64",
        "darwin-arm64",
    ];

    fn by(kind: AgentKind) -> &'static dyn crate::agents::Harness {
        super::super::harness(kind)
    }

    async fn updated(kind: AgentKind, places: &Places) -> Result<String> {
        let client = client();
        let release = by(kind).latest(&client, places).await?;
        by(kind).update(&client, places, &release).await
    }

    fn found_at(bins: &[(AgentKind, &Path)]) -> Found {
        Found::new(
            bins.iter().map(|(k, p)| (*k, p.to_path_buf())).collect(),
            HashSet::new(),
        )
    }

    async fn serve(files: Files) -> String {
        use axum::extract::{Request, State};
        use axum::http::StatusCode;
        let app = axum::Router::new()
            .fallback(|State(files): State<Files>, req: Request| async move {
                match files.lock().unwrap().get(req.uri().path()) {
                    Some(b) => (StatusCode::OK, b.clone()),
                    None => (StatusCode::NOT_FOUND, vec![]),
                }
            })
            .with_state(files);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    fn script(says: &str, ok: bool) -> Vec<u8> {
        format!(
            "#!/bin/sh\necho '{says}'\nexit {}\n",
            if ok { 0 } else { 1 }
        )
        .into_bytes()
    }

    fn sha256(b: &[u8]) -> String {
        hex(&sha2::Sha256::digest(b))
    }

    fn release_claude(files: &Files, version: &str, served: Vec<u8>, sum_of: &[u8]) {
        let platforms = [
            "linux-x64",
            "linux-arm64",
            "linux-x64-musl",
            "linux-arm64-musl",
        ];
        let build = serde_json::json!({ "checksum": sha256(sum_of), "size": sum_of.len() });
        let mut f = files.lock().unwrap();
        f.insert("/claude/latest".into(), format!("{version}\n").into_bytes());
        f.insert(
            format!("/claude/{version}/manifest.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": version,
                "platforms": platforms.map(|p| (p.to_string(), build.clone())).into_iter().collect::<serde_json::Map<_, _>>()
            }))
            .unwrap(),
        );
        for platform in platforms {
            f.insert(
                format!("/claude/{version}/{platform}/claude"),
                served.clone(),
            );
        }
    }

    fn tgz(bin: &[u8]) -> Vec<u8> {
        tgz_at("cli/antigravity", bin)
    }

    fn tgz_at(path: &str, bin: &[u8]) -> Vec<u8> {
        let mut tgz = vec![];
        let gz = flate2::write::GzEncoder::new(&mut tgz, flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        let mut readme = tar::Header::new_gnu();
        readme.set_size(2);
        readme.set_mode(0o644);
        readme.set_cksum();
        tar.append_data(&mut readme, "package/README.md", &b"hi"[..])
            .unwrap();
        let mut h = tar::Header::new_gnu();
        h.set_size(bin.len() as u64);
        h.set_mode(0o755);
        h.set_cksum();
        tar.append_data(&mut h, path, bin).unwrap();
        tar.into_inner().unwrap().finish().unwrap();
        tgz
    }

    fn release_codex(files: &Files, base: &str, version: &str, bin: &[u8]) {
        use base64::Engine;
        let (platform, triple) = match std::env::consts::ARCH {
            "aarch64" => ("linux-arm64", "aarch64-unknown-linux-musl"),
            _ => ("linux-x64", "x86_64-unknown-linux-musl"),
        };
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            vec![],
            flate2::Compression::fast(),
        ));
        for (name, body) in [("bin/codex", bin), ("codex-path/rg", b"rg".as_slice())] {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o755);
            h.set_cksum();
            let path = format!("package/vendor/{triple}/{name}");
            tar.append_data(&mut h, path, body).unwrap();
        }
        let tgz = tar.into_inner().unwrap().finish().unwrap();
        let sum = base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(&tgz));
        let mut f = files.lock().unwrap();
        f.insert(
            "/npm/@openai%2fcodex/latest".into(),
            serde_json::to_vec(&serde_json::json!({ "version": version })).unwrap(),
        );
        f.insert(
            format!("/npm/@openai%2fcodex/{version}-{platform}"),
            serde_json::to_vec(&serde_json::json!({ "dist": {
                "tarball": format!("{base}/codex.tgz"),
                "integrity": format!("sha512-{sum}"),
            } }))
            .unwrap(),
        );
        f.insert("/codex.tgz".into(), tgz);
    }

    fn release_opencode(files: &Files, base: &str, version: &str, served: &[u8], sum_of: &[u8]) {
        use base64::Engine;
        let integrity = format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD
                .encode(sha2::Sha512::digest(tgz_at("package/bin/opencode", sum_of)))
        );
        let mut f = files.lock().unwrap();
        f.insert(
            "/npm/@opencode%2fcli/latest".into(),
            serde_json::to_vec(&serde_json::json!({ "name": "@opencode/cli", "version": version }))
                .unwrap(),
        );
        for target in OPENCODE_TARGETS {
            f.insert(
                format!("/npm/@opencode%2fcli-{target}/{version}"),
                serde_json::to_vec(&serde_json::json!({
                    "version": version,
                    "dist": { "tarball": format!("{base}/oc.tgz"), "integrity": integrity }
                }))
                .unwrap(),
            );
        }
        f.insert("/oc.tgz".into(), tgz_at("package/bin/opencode", served));
    }

    fn release_agy(files: &Files, base: &str, version: &str, served: &[u8], sum_of: &[u8]) {
        let tgz_served = tgz(served);
        let sum = hex(&sha2::Sha512::digest(tgz(sum_of)));
        let arch = if std::env::consts::ARCH == "aarch64" {
            "arm64"
        } else {
            "amd64"
        };
        let mut f = files.lock().unwrap();
        f.insert(
            format!("/agy/linux_{arch}.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": version, "url": format!("{base}/agy/cli.tar.gz"), "sha512": sum
            }))
            .unwrap(),
        );
        f.insert("/agy/cli.tar.gz".into(), tgz_served);
    }

    fn places(home: &Path, base: &str, managed: bool) -> Places {
        Places {
            home: home.to_path_buf(),
            managed,
            claude_releases: format!("{base}/claude"),
            agy_manifests: format!("{base}/agy"),
            grok_releases: format!("{base}/grok"),
            npm_registry: format!("{base}/npm"),
        }
    }

    fn put(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn leftovers(home: &Path) -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() && !p.is_symlink() {
                    walk(&p, out);
                } else if p.to_string_lossy().contains(PART) {
                    out.push(p);
                }
            }
        }
        let mut out = vec![];
        walk(home, &mut out);
        out
    }

    #[test]
    fn an_unchanged_program_of_ours_is_asked_its_version_once() {
        let home = tempfile::tempdir().unwrap();
        let asked = home.path().join("asked");
        let says = |v: &str| {
            format!("#!/bin/sh\necho x >> '{}'\necho '{v}'\n", asked.display()).into_bytes()
        };
        let times = || std::fs::read_to_string(&asked).unwrap().lines().count();
        let p = places(home.path(), "", true);
        let version = |bin: &Path| version_kept_in(&p, bin, RUN_WAIT);

        let ours = p.agy_bin();
        put(&ours, &says("1.6.4"));
        assert_eq!(version(&ours).as_deref(), Some("1.6.4"));
        assert_eq!(version(&ours).as_deref(), Some("1.6.4"));
        assert_eq!(times(), 1);

        let next = p.agy_dir().join("next");
        put(&next, &says("1.6.5"));
        let old = std::fs::metadata(&ours).unwrap().modified().unwrap();
        let file = std::fs::File::options().write(true).open(&next).unwrap();
        file.set_modified(old).unwrap();
        drop(file);
        std::fs::rename(&next, &ours).unwrap();
        assert_eq!(version(&ours).as_deref(), Some("1.6.5"));
        assert_eq!(times(), 2);

        let theirs = home.path().join("bin/agy");
        put(&theirs, &says("1.6.4"));
        version(&theirs);
        version(&theirs);
        assert_eq!(times(), 4);
    }

    #[test]
    fn versions_are_read_from_what_each_agent_prints() {
        for (said, want) in [
            ("2.1.332 (Claude Code)", Some("2.1.332")),
            ("1.5.18\n", Some("1.5.18")),
            ("antigravity version v1.6.0-rc.1", Some("1.6.0-rc.1")),
            ("codex-cli 2.13.0", Some("2.13.0")),
            ("opencode v2.4.5\n", Some("2.4.5")),
            ("../../2.1.0", None),
            ("Claude Code", None),
        ] {
            assert_eq!(parse_version(said).as_deref(), want, "{said}");
        }
        assert!(newer("2.10.0", "2.9.9"));
        assert!(!newer("2.1.330", "2.1.330"));
        assert!(!newer("2.1.330", "2.1.332"));
        assert!(newer("2.1.330", "weird build"));
        assert!(!newer("garbage", "2.1.330"));
    }

    #[tokio::test]
    async fn a_failed_download_waits_a_day_unless_someone_asks() {
        let home = tempfile::tempdir().unwrap();
        let files: Files = Default::default();
        let base = serve(files.clone()).await;
        let good = script("2.1.2 (Claude Code)", true);
        release_claude(&files, "2.1.2", b"not the build".to_vec(), &good);
        let modal = places(home.path(), &base, true);
        put(
            &modal.claude_launcher(),
            &script("2.1.1 (Claude Code)", true),
        );
        let found = found_at(&[(AgentKind::Claude, &modal.claude_launcher())]);
        let check = async |ask| {
            let record = run(
                &modal,
                &found,
                &Mutex::new(Some(Record::load(&modal).agents)),
                ask,
                |_: &[AgentAvailability]| {},
            )
            .await;
            let claude = record
                .agents
                .into_iter()
                .find(|a| a.kind == AgentKind::Claude);
            claude.unwrap()
        };
        assert!(matches!(
            check(Ask::Hourly).await.update,
            Some(AgentUpdate::Failed { to: Some(v), .. }) if v == "2.1.2"
        ));
        release_claude(&files, "2.1.2", good.clone(), &good);
        for ask in [Ask::Hourly, Ask::Before(AgentKind::Claude)] {
            let still = check(ask).await;
            assert_eq!(still.version.as_deref(), Some("2.1.1"), "{ask:?}");
            assert!(matches!(still.update, Some(AgentUpdate::Failed { .. })));
        }
        let now = check(Ask::Now).await;
        assert_eq!(now.version.as_deref(), Some("2.1.2"));
        assert_eq!(now.update, None);
        assert!(Record::load(&modal).failed.is_empty());
    }

    #[tokio::test]
    async fn the_button_runs_an_agent_s_own_update_and_says_why_it_failed() {
        let home = tempfile::tempdir().unwrap();
        let files: Files = Default::default();
        let base = serve(files.clone()).await;
        let good = script("2.1.2 (Claude Code)", true);
        release_claude(&files, "2.1.2", good.clone(), &good);
        let theirs = home.path().join("bin/claude");
        let cloud = places(home.path(), &base, true);
        let found = found_at(&[(AgentKind::Claude, &theirs)]);
        let version_file = home.path().join("version");
        let with_update = |update: &str| {
            format!(
                "#!/bin/sh\nif [ \"$1\" = update ]; then {update}; exit; fi\ncat {}\n",
                version_file.display()
            )
            .into_bytes()
        };
        std::fs::write(&version_file, "2.1.1 (Claude Code)").unwrap();
        let click = async || {
            let ask = Ask::Update(AgentKind::Claude);
            let record = run(
                &cloud,
                &found,
                &Known::default(),
                ask,
                |_: &[AgentAvailability]| {},
            )
            .await;
            record.agents.into_iter().next().unwrap()
        };

        put(
            &theirs,
            &with_update("echo Checking; echo Managed by pacman >&2"),
        );
        assert_eq!(
            click().await.update,
            Some(AgentUpdate::Failed {
                to: Some("2.1.2".into()),
                error: "Managed by pacman".into()
            })
        );

        let write = format!("echo '2.1.2 (Claude Code)' > {}", version_file.display());
        put(&theirs, &with_update(&write));
        let done = click().await;
        assert_eq!(done.version.as_deref(), Some("2.1.2"));
        assert_eq!(done.update, None);
        assert!(!cloud.claude_launcher().exists());
    }

    #[tokio::test]
    async fn an_update_that_asks_a_question_ends_with_what_it_asked() {
        let asks = "printf '\\033[0m\\n\\342\\224\\202\\n\\342\\227\\206  Install anyways?\\n\\342\\224\\202  Yes\\n\\342\\224\\202  No\\n'; exec sleep 600";
        let child = tokio::process::Command::new("sh")
            .args(["-c", asks])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let ended = unless_it_asks(child, Duration::from_millis(20)).await;
        let error = ended.err().unwrap().to_string();
        assert!(error.contains("\"Install anyways?\""), "{error}");
    }

    fn start_running(bin: &Path, args: &[&str]) -> std::process::Child {
        let child = loop {
            match std::process::Command::new(bin)
                .args(args)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(c) => break c,
                Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) => std::thread::yield_now(),
                Err(e) => panic!("{e}"),
            }
        };
        let exe = PathBuf::from(format!("/proc/{}/exe", child.id()));
        while std::fs::read_link(&exe).unwrap() != bin {
            std::thread::yield_now();
        }
        child
    }

    #[test]
    fn a_version_still_running_is_not_removed() {
        let home = tempfile::tempdir().unwrap();
        for v in ["0.1.0", "0.2.0", "0.3.0"] {
            std::fs::create_dir_all(home.path().join(v)).unwrap();
        }
        let bin = home.path().join("0.1.0/agent");
        std::fs::copy("/bin/sleep", &bin).unwrap();
        let mut child = start_running(&bin, &["600"]);
        prune_dirs(home.path(), &[PathBuf::from("0.3.0")]);
        assert!(bin.exists());
        assert!(!home.path().join("0.2.0").exists());
        child.kill().unwrap();
        child.wait().unwrap();
        prune_dirs(home.path(), &[PathBuf::from("0.3.0")]);
        assert!(!bin.exists());
    }

    #[test]
    fn corra_keeps_its_own_copies_on_a_paired_computer_and_leaves_a_cloud_setup_s_agents() {
        let home = Path::new("/home/me");
        let modal = places(home, "http://x", true);
        let paired = places(home, "http://x", false);
        let claude = |p: &str| found_at(&[(AgentKind::Claude, Path::new(p))]);
        let agy = |p: &str| found_at(&[(AgentKind::Antigravity, Path::new(p))]);
        let owns = |kind, places: &Places, found: &Found| by(kind).owns(places, found);
        let none = found_at(&[]);
        let own = modal.claude_launcher();
        assert!(owns(
            AgentKind::Claude,
            &modal,
            &claude(&own.to_string_lossy())
        ));
        assert!(!owns(AgentKind::Claude, &modal, &none));
        assert!(!owns(
            AgentKind::Claude,
            &modal,
            &claude("/root/.local/share/mise/shims/claude")
        ));
        let pinned = Found::new(
            [(AgentKind::Claude, own)].into(),
            [AgentKind::Claude].into(),
        );
        assert!(!owns(AgentKind::Claude, &modal, &pinned));
        assert!(!owns(AgentKind::Claude, &paired, &pinned));
        assert!(!owns(AgentKind::Claude, &paired, &none));
        assert!(owns(AgentKind::Antigravity, &paired, &agy("/usr/bin/agy")));
        assert!(!owns(AgentKind::Antigravity, &modal, &agy("/usr/bin/agy")));
        assert!(!owns(AgentKind::Antigravity, &modal, &none));
    }

    #[tokio::test]
    async fn a_bad_claude_download_leaves_the_working_one_in_place() {
        let home = tempfile::tempdir().unwrap();
        let files: Files = Default::default();
        let base = serve(files.clone()).await;
        let p = places(home.path(), &base, true);
        let old = p.claude_versions().join("2.1.1");
        put(&old, &script("2.1.1 (Claude Code)", true));
        point(&p.claude_launcher(), &old).unwrap();

        let good = script("2.1.2 (Claude Code)", true);
        let tampered = script("6.6.6 (Claude Code)", true);
        release_claude(&files, "2.1.2", tampered, &good);
        assert!(updated(AgentKind::Claude, &p).await.is_err());

        let broken = script("Segmentation fault", false);
        release_claude(&files, "2.1.2", broken.clone(), &broken);
        assert!(updated(AgentKind::Claude, &p).await.is_err());

        let mut endless = good.clone();
        endless.extend_from_slice(b"\n# more");
        release_claude(&files, "2.1.2", endless, &good);
        assert!(updated(AgentKind::Claude, &p).await.is_err());

        assert_eq!(std::fs::read_link(p.claude_launcher()).unwrap(), old);
        assert_eq!(
            installed_version(&p.claude_launcher(), RUN_WAIT).as_deref(),
            Some("2.1.1")
        );
        assert!(!p.claude_versions().join("2.1.2").exists());
        assert_eq!(leftovers(home.path()), Vec::<PathBuf>::new());

        release_claude(&files, "2.1.2", good.clone(), &good);
        assert_eq!(updated(AgentKind::Claude, &p).await.unwrap(), "2.1.2");
        assert_eq!(
            installed_version(&p.claude_launcher(), RUN_WAIT).as_deref(),
            Some("2.1.2")
        );
        assert!(
            !old.exists(),
            "the build it replaced goes once nothing runs it"
        );
        assert_eq!(leftovers(home.path()), Vec::<PathBuf>::new());
    }

    #[tokio::test]
    async fn claude_asked_for_twice_at_once_is_downloaded_once_and_both_get_it() {
        use axum::extract::Request;
        let home = tempfile::tempdir().unwrap();
        let files: Files = Default::default();
        let good = script("2.1.2 (Claude Code)", true);
        release_claude(&files, "2.1.2", good.clone(), &good);
        let downloads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = downloads.clone();
        let app = axum::Router::new().fallback(move |req: Request| {
            let path = req.uri().path().to_string();
            if path.ends_with("/claude") {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            let body = files.lock().unwrap().get(&path).cloned();
            async move { body.ok_or(axum::http::StatusCode::NOT_FOUND) }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let p = places(home.path(), &base, true);
        let (one, other) = tokio::join!(
            updated(AgentKind::Claude, &p),
            updated(AgentKind::Claude, &p)
        );
        assert_eq!(
            (one.unwrap(), other.unwrap()),
            ("2.1.2".into(), "2.1.2".into())
        );
        assert_eq!(downloads.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(leftovers(home.path()), Vec::<PathBuf>::new());
    }

    #[tokio::test]
    async fn a_dropped_download_goes_on_where_it_stopped() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let whole = b"the first half and the second half".to_vec();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/agent", listener.local_addr().unwrap());
        let served = whole.clone();
        let server = tokio::spawn(async move {
            let head = |status: &str, length: usize, more: &str| {
                format!(
                    "HTTP/1.1 {status}\r\nconnection: close\r\netag: \"v1\"\r\ncontent-length: {length}\r\n{more}\r\n"
                )
            };
            let mut asked = vec![];
            for turn in 0..3 {
                let (mut conn, _) = listener.accept().await.unwrap();
                let mut lines = BufReader::new(&mut conn).lines();
                let mut wants = vec![];
                while let Some(line) = lines.next_line().await.unwrap().filter(|l| !l.is_empty()) {
                    let line = line.to_ascii_lowercase();
                    if line.starts_with("range") || line.starts_with("if-range") {
                        wants.push(line);
                    }
                }
                asked.push(wants);
                let said = match turn {
                    0 => [head("200 OK", 34, "").as_bytes(), &served[..15]].concat(),
                    1 => head("503 Service Unavailable", 0, "").into_bytes(),
                    _ => {
                        let range = "content-range: bytes 15-33/34\r\n";
                        let head = head("206 Partial Content", 19, range);
                        [head.as_bytes(), &served[15..]].concat()
                    }
                };
                conn.write_all(&said).await.unwrap();
            }
            asked
        });
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("agent");
        fetch_checked::<sha2::Sha256>(&client(), &url, &to, 100, &sha256(&whole))
            .await
            .unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), whole);
        let again = ["range: bytes=15-", "if-range: \"v1\""];
        let asked = server.await.unwrap();
        assert_eq!(asked, [vec![], again.to_vec(), again.to_vec()]);
    }

    #[tokio::test]
    async fn an_agent_is_updated_once_at_a_time_and_doesnt_wait_for_another() {
        let home = tempfile::tempdir().unwrap();
        let files: Files = Default::default();
        let good = script("2.1.2 (Claude Code)", true);
        release_claude(&files, "2.1.2", good.clone(), &good);
        let (stuck, go) = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        let (reached, passes) = (stuck.clone(), go.clone());
        let served = files.clone();
        let downloads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = downloads.clone();
        let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
            let path = req.uri().path().to_string();
            let body = served.lock().unwrap().get(&path).cloned();
            let (reached, passes) = (reached.clone(), passes.clone());
            let counted = counted.clone();
            async move {
                if path.ends_with("/claude") {
                    reached.notify_one();
                    passes.notified().await;
                }
                if path.ends_with("cli.tar.gz") {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                body.ok_or(axum::http::StatusCode::NOT_FOUND)
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let agy = script("1.5.20", true);
        release_agy(&files, &base, "1.5.20", &agy, &agy);
        let p = places(home.path(), &base, true);
        put(&p.agy_bin(), &script("1.5.18", true));
        let found = found_at(&[(AgentKind::Antigravity, &p.agy_bin())]);
        let known = Known::default();
        let quiet = |_: &[AgentAvailability]| {};
        let version = |r: &Record, kind| {
            let agent = r.agents.iter().find(|a| a.kind == kind);
            agent.and_then(|a| a.version.clone())
        };

        let claude = run(&p, &found, &known, Ask::Update(AgentKind::Claude), quiet);
        let waits = async {
            stuck.notified().await;
            let before = Ask::Before(AgentKind::Antigravity);
            let two = futures_util::future::join(
                run(&p, &found, &known, before, quiet),
                run(&p, &found, &known, before, quiet),
            );
            let two = tokio::time::timeout(Duration::from_secs(5), two).await;
            let (one, other) = two.expect("it waited for Claude Code");
            for record in [one, other] {
                let agy = version(&record, AgentKind::Antigravity);
                assert_eq!(agy.as_deref(), Some("1.5.20"));
            }
            assert_eq!(downloads.load(std::sync::atomic::Ordering::SeqCst), 1);
            go.notify_one();
        };
        let (record, ()) = tokio::join!(claude, waits);
        assert_eq!(
            version(&record, AgentKind::Claude).as_deref(),
            Some("2.1.2")
        );
        assert_eq!(
            version(&Record::load(&p), AgentKind::Antigravity).as_deref(),
            Some("1.5.20")
        );
    }

    #[test]
    fn old_claude_builds_go_unless_a_process_still_runs_them() {
        let home = tempfile::tempdir().unwrap();
        let p = places(home.path(), "http://127.0.0.1:1", true);
        let versions = p.claude_versions();
        let shell = std::fs::read("/bin/sh").unwrap();
        for v in ["2.1.1", "2.1.2", "2.1.3", "2.1.4"] {
            put(&versions.join(v), &shell);
        }
        put(&versions.join("notes"), b"x");
        let mut held = start_running(&versions.join("2.1.1"), &["-c", "read _"]);
        prune(&versions, &[versions.join("2.1.4"), versions.join("2.1.3")]);
        let _ = held.kill();
        let _ = held.wait();
        let mut left: Vec<String> = std::fs::read_dir(&versions)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        left.sort();
        assert_eq!(left, ["2.1.1", "2.1.3", "2.1.4", "notes"]);
    }

    #[tokio::test]
    async fn a_bad_antigravity_download_leaves_the_working_one_in_place() {
        let home = tempfile::tempdir().unwrap();
        let files: Files = Default::default();
        let base = serve(files.clone()).await;
        let p = places(home.path(), &base, false);
        put(&p.agy_bin(), &script("1.5.18", true));

        release_agy(
            &files,
            &base,
            "1.5.20",
            &script("6.6.66", true),
            &script("1.5.20", true),
        );
        assert!(updated(AgentKind::Antigravity, &p).await.is_err());
        release_agy(
            &files,
            &base,
            "1.5.20",
            &script("nope", false),
            &script("nope", false),
        );
        assert!(updated(AgentKind::Antigravity, &p).await.is_err());
        assert_eq!(
            installed_version(&p.agy_bin(), RUN_WAIT).as_deref(),
            Some("1.5.18")
        );
        assert_eq!(leftovers(home.path()), Vec::<PathBuf>::new());

        release_agy(
            &files,
            &base,
            "1.5.20",
            &script("1.5.20", true),
            &script("1.5.20", true),
        );
        assert_eq!(updated(AgentKind::Antigravity, &p).await.unwrap(), "1.5.20");
        assert_eq!(
            installed_version(&p.agy_bin(), RUN_WAIT).as_deref(),
            Some("1.5.20")
        );
    }

    #[tokio::test]
    async fn grok_build_updates_to_the_build_its_checksum_names_and_refuses_a_tampered_one() {
        let home = tempfile::tempdir().unwrap();
        let files: Files = Default::default();
        let base = serve(files.clone()).await;
        let p = places(home.path(), &base, false);
        put(&p.grok_versions().join("2.0.31"), &script("2.0.31", true));
        point(&p.grok_bin(), &p.grok_versions().join("2.0.31")).unwrap();
        let build = format!("/grok/agent-host-2.0.33-linux-{}", std::env::consts::ARCH);
        let good = script("2.0.33", true);
        let sum = hex(&sha2::Sha256::digest(&good));
        files.lock().unwrap().extend([
            ("/grok/latest".to_string(), b"2.0.33\n".to_vec()),
            (build.clone(), script("6.6.66", true)),
            (
                format!("{build}.sha256"),
                format!("{sum}  agent-host-2.0.33\n").into_bytes(),
            ),
        ]);
        assert!(updated(AgentKind::Grok, &p).await.is_err());
        let now = || installed_version(&p.grok_bin(), RUN_WAIT);
        assert_eq!(now().as_deref(), Some("2.0.31"));
        assert_eq!(leftovers(home.path()), Vec::<PathBuf>::new());

        files.lock().unwrap().insert(build, good);
        assert_eq!(updated(AgentKind::Grok, &p).await.unwrap(), "2.0.33");
        assert_eq!(now().as_deref(), Some("2.0.33"));
    }

    #[tokio::test]
    async fn opencode_installs_the_build_npm_lists_for_this_platform_and_refuses_a_tampered_one() {
        let home = tempfile::tempdir().unwrap();
        let files: Files = Default::default();
        let base = serve(files.clone()).await;
        let p = places(home.path(), &base, false);
        put(&p.opencode_bin(), &script("opencode v2.4.4", true));

        release_opencode(
            &files,
            &base,
            "2.4.5",
            &script("opencode v6.6.6", true),
            &script("opencode v2.4.5", true),
        );
        assert!(updated(AgentKind::Opencode, &p).await.is_err());
        assert_eq!(
            installed_version(&p.opencode_bin(), RUN_WAIT).as_deref(),
            Some("2.4.4")
        );
        assert_eq!(leftovers(home.path()), Vec::<PathBuf>::new());

        let good = script("opencode v2.4.5", true);
        release_opencode(&files, &base, "2.4.5", &good, &good);
        assert_eq!(updated(AgentKind::Opencode, &p).await.unwrap(), "2.4.5");
        assert_eq!(
            installed_version(&p.opencode_bin(), RUN_WAIT).as_deref(),
            Some("2.4.5")
        );
        let linked = home.path().join(".local/bin/opencode");
        if super::super::on_path("opencode").is_none() {
            assert_eq!(std::fs::read_link(&linked).unwrap(), p.opencode_bin());
        }
        assert_eq!(leftovers(home.path()), Vec::<PathBuf>::new());

        files.lock().unwrap().insert(
            "/npm/@opencode%2fcli/latest".into(),
            br#"{"version":"../../etc"}"#.to_vec(),
        );
        assert!(updated(AgentKind::Opencode, &p).await.is_err());
    }

    #[tokio::test]
    async fn an_hourly_check_gives_a_paired_computer_corra_s_own_copies_beside_the_user_s() {
        let home = tempfile::tempdir().unwrap();
        let files: Files = Default::default();
        let base = serve(files.clone()).await;
        let good = script("2.1.2 (Claude Code)", true);
        release_claude(&files, "2.1.2", good.clone(), &good);
        let agy_good = script("1.5.20", true);
        release_agy(&files, &base, "1.5.20", &agy_good, &agy_good);

        let theirs = home.path().join("bin/claude");
        put(&theirs, &script("2.1.1 (Claude Code)", true));
        let their_codex = home.path().join("bin/codex");
        put(&their_codex, &script("codex-cli 2.12.0", true));
        release_codex(&files, &base, "2.12.0", &script("codex-cli 2.12.0", true));
        let paired = places(home.path(), &base, false);
        put(&paired.agy_bin(), &script("1.5.18", true));
        let found = found_at(&[
            (AgentKind::Claude, &theirs),
            (AgentKind::Antigravity, &paired.agy_bin()),
            (AgentKind::Codex, &their_codex),
        ]);
        let reports = Mutex::new(vec![]);
        let record = run(
            &paired,
            &found,
            &Known::default(),
            Ask::Hourly,
            |a: &[AgentAvailability]| reports.lock().unwrap().push(a.to_vec()),
        )
        .await;
        assert_eq!(
            installed_version(&theirs, RUN_WAIT).as_deref(),
            Some("2.1.1")
        );
        assert_eq!(
            installed_version(&paired.claude_launcher(), RUN_WAIT).as_deref(),
            Some("2.1.2")
        );
        let by = |kind| {
            record
                .agents
                .iter()
                .find(|a| a.kind == kind)
                .cloned()
                .unwrap()
        };
        assert_eq!(by(AgentKind::Claude).version.as_deref(), Some("2.1.2"));
        assert_eq!(by(AgentKind::Claude).update, None);
        assert_eq!(
            by(AgentKind::Antigravity).version.as_deref(),
            Some("1.5.20")
        );
        assert_eq!(by(AgentKind::Antigravity).update, None);
        assert_eq!(by(AgentKind::Antigravity).latest.as_deref(), Some("1.5.20"));
        assert_eq!(by(AgentKind::Codex).version.as_deref(), Some("2.12.0"));
        assert_eq!(by(AgentKind::Codex).update, None);
        assert!(paired.codex_bin().exists(), "Codex stayed the user's own");
        assert!(their_codex.exists());
        assert!(paired.codex_current().join("codex-path/rg").exists());
        assert!(record.agents.iter().all(|a| a.kind != AgentKind::Opencode));
        let reports = reports.into_inner().unwrap();
        assert!(
            reports
                .iter()
                .any(|r| r.iter().any(|a| a.kind == AgentKind::Antigravity
                    && a.update
                        == Some(AgentUpdate::Updating {
                            to: "1.5.20".into()
                        })))
        );
        assert_eq!(reports.last().unwrap(), &record.agents);

        let saved = Record::load(&paired);
        assert!(now_ms() - saved.checked_at < 60_000);
        assert!(!due(saved.checked_at, now_ms()));
        let modal = places(home.path(), &base, true);
        files.lock().unwrap().remove("/agy/cli.tar.gz");
        let found = found_at(&[(AgentKind::Antigravity, &modal.agy_bin())]);
        std::fs::write(modal.agy_bin(), script("1.5.19", true)).unwrap();
        let record = run(
            &modal,
            &found,
            &Known::default(),
            Ask::Hourly,
            |_: &[AgentAvailability]| {},
        )
        .await;
        let by = |kind| {
            record
                .agents
                .iter()
                .find(|a| a.kind == kind)
                .cloned()
                .unwrap()
        };
        assert!(record.agents.iter().all(|a| a.kind != AgentKind::Claude));
        assert_eq!(
            by(AgentKind::Antigravity).version.as_deref(),
            Some("1.5.19")
        );
        assert!(matches!(
            by(AgentKind::Antigravity).update,
            Some(AgentUpdate::Failed { to: Some(ref v), .. }) if v == "1.5.20"
        ));
        assert_eq!(
            installed_version(&modal.agy_bin(), RUN_WAIT).as_deref(),
            Some("1.5.19")
        );
    }

    const FULL_DISK: &str = "agents::updates::tests::a_download_the_disk_cuts_short_is_refused";

    #[test]
    fn a_download_the_disk_cuts_short_is_refused() {
        if std::env::var_os("CORRA_TEST_FULL_DISK").is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", FULL_DISK, "--test-threads=1"])
                .env("CORRA_TEST_FULL_DISK", "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && said.contains("1 passed"),
                "{said}{}",
                String::from_utf8_lossy(&out.stderr)
            );
            return;
        }
        let data: Vec<u8> = (0..(3u32 << 20)).map(|i| (i * 7 % 251) as u8).collect();
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            let mut limit = std::mem::zeroed::<libc::rlimit>();
            libc::getrlimit(libc::RLIMIT_FSIZE, &mut limit);
            limit.rlim_cur = data.len() as u64 - 100;
            assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
        }
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("agent");
        let got = tokio::runtime::Runtime::new().unwrap().block_on(async {
            let files = Files::default();
            files.lock().unwrap().insert("/agent".into(), data.clone());
            let base = serve(files).await;
            fetch_checked::<sha2::Sha256>(
                &client(),
                &format!("{base}/agent"),
                &to,
                8 << 20,
                &sha256(&data),
            )
            .await
        });
        assert!(got.is_err(), "a download the disk cut short was kept");
        assert!(!to.exists());
    }
}
