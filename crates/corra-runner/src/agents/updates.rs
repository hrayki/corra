use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use corra_proto::{AgentAvailability, AgentKind, AgentUpdate, HarnessInfo, ThreadStatus, now_ms};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Digest;
use tokio::io::AsyncWriteExt;

use super::harness::Harness;

const CLAUDE_RELEASES: &str = "https://downloads.claude.ai/claude-code-releases";
const AGY_MANIFESTS: &str =
    "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests";
const NPM_REGISTRY: &str = "https://registry.npmjs.org";
const CODEX_PACKAGE: &str = "@agentclientprotocol/codex-acp";
const OPENCODE_PACKAGE: &str = "@opencode/cli";
const IMAGE_CLAUDE: &str = "/usr/local/bin/claude";
const EVERY_MS: i64 = 24 * 60 * 60 * 1000;
const PART: &str = "corra-part";
const MAX_DOWNLOAD: u64 = 1 << 30;
const RUN_WAIT: Duration = Duration::from_secs(30);
const NPM_WAIT: Duration = Duration::from_secs(30 * 60);

static AGY_INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static CODEX_INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static OPENCODE_INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone)]
pub struct Places {
    pub home: PathBuf,
    pub managed: bool,
    pub claude_releases: String,
    pub agy_manifests: String,
    pub npm_registry: String,
}

impl Places {
    pub fn here(managed: bool) -> Places {
        Places {
            home: crate::files::home(),
            managed,
            claude_releases: CLAUDE_RELEASES.into(),
            agy_manifests: AGY_MANIFESTS.into(),
            npm_registry: NPM_REGISTRY.into(),
        }
    }

    fn codex_root(&self) -> PathBuf {
        self.home.join(".corra/codex")
    }

    fn codex_current(&self) -> PathBuf {
        self.codex_root().join("current")
    }

    pub fn codex_bin(&self) -> PathBuf {
        self.codex_current().join("node_modules/.bin/codex-acp")
    }

    fn opencode_dir(&self) -> PathBuf {
        self.home.join(".corra/opencode")
    }

    pub fn opencode_bin(&self) -> PathBuf {
        self.opencode_dir().join("opencode")
    }

    pub fn opencode_context(&self, thread: &str) -> PathBuf {
        self.opencode_dir()
            .join("context")
            .join(format!("{thread}.md"))
    }

    fn registry(&self, package: &str) -> String {
        format!(
            "{}/{}",
            self.npm_registry.trim_end_matches('/'),
            package.replace('/', "%2f")
        )
    }

    fn record(&self) -> PathBuf {
        self.home.join(".corra/agent-updates.json")
    }

    fn claude_launcher(&self) -> PathBuf {
        self.home.join(".local/bin/claude")
    }

    fn claude_root(&self) -> PathBuf {
        self.home.join(".local/share/claude")
    }

    fn claude_versions(&self) -> PathBuf {
        self.claude_root().join("versions")
    }

    fn agy_dir(&self) -> PathBuf {
        self.home.join(".corra/agy")
    }

    pub fn agy_bin(&self) -> PathBuf {
        self.agy_dir().join("agy")
    }
}

#[derive(Debug, Clone, Default)]
pub struct Found {
    pub claude: Option<PathBuf>,
    pub claude_pinned: bool,
    pub agy: Option<PathBuf>,
    pub codex: Option<PathBuf>,
    pub opencode: Option<PathBuf>,
}

impl Found {
    pub fn here() -> Found {
        let claude = super::claude::Claude.installed().unwrap_or_default();
        Found {
            claude: (claude.is_absolute() && claude.is_file()).then_some(claude),
            claude_pinned: std::env::var_os("CORRA_CLAUDE_BIN").is_some(),
            agy: super::antigravity::Antigravity.installed(),
            codex: super::codex::Codex.installed(),
            opencode: super::opencode::Opencode.installed(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Record {
    #[serde(default)]
    pub checked_at: i64,
    #[serde(default)]
    pub agents: Vec<AgentAvailability>,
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

pub fn may_start(
    statuses: impl IntoIterator<Item = ThreadStatus>,
    checked_at: i64,
    now: i64,
) -> bool {
    let due = !(0..EVERY_MS).contains(&(now - checked_at));
    due && !statuses.into_iter().any(|s| {
        matches!(
            s,
            ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
        )
    })
}

fn parse_version(out: &str) -> Option<String> {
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

fn numbers(v: &str) -> Option<Vec<u64>> {
    v.split(['-', '+'])
        .next()?
        .split('.')
        .map(|p| p.parse().ok())
        .collect()
}

fn newer(latest: &str, installed: &str) -> bool {
    match (numbers(latest), numbers(installed)) {
        (Some(l), Some(i)) => l > i,
        (Some(_), None) => true,
        _ => false,
    }
}

fn shown_version(out: &str) -> Option<String> {
    parse_version(out).or_else(|| {
        out.lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(|l| l.chars().take(40).collect())
    })
}

pub fn installed_version(bin: &Path, wait: Duration) -> Option<String> {
    let mut tries = 0;
    let mut child = loop {
        match std::process::Command::new(bin)
            .arg("--version")
            .env_remove("CORRA_TOKEN")
            .env_remove("CORRA_TOKEN_FILE")
            .env("DISABLE_AUTOUPDATER", "1")
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            .env("OPENCODE_DISABLE_AUTOUPDATE", "1")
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
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    std::io::Read::read_to_string(child.stdout.as_mut()?, &mut out).ok()?;
    shown_version(&out)
}

fn owns_claude(places: &Places, found: &Found) -> bool {
    places.managed
        && !found.claude_pinned
        && found
            .claude
            .as_ref()
            .is_none_or(|p| *p == places.claude_launcher() || p == Path::new(IMAGE_CLAUDE))
}

fn owns_agy(places: &Places, found: &Found) -> bool {
    found.agy.as_ref().is_some_and(|p| *p == places.agy_bin())
}

fn owns_codex(places: &Places, found: &Found) -> bool {
    found
        .codex
        .as_ref()
        .is_some_and(|p| *p == places.codex_bin())
}

fn owns_opencode(places: &Places, found: &Found) -> bool {
    found
        .opencode
        .as_ref()
        .is_some_and(|p| *p == places.opencode_bin())
}

pub fn recall(mut agents: Vec<AgentAvailability>, record: &Record) -> Vec<AgentAvailability> {
    for a in &mut agents {
        let kept = record
            .agents
            .iter()
            .find(|r| r.kind == a.kind)
            .and_then(|r| r.update.clone());
        a.update = kept.filter(|u| match u {
            AgentUpdate::Updating { .. } => false,
            AgentUpdate::Failed { to, .. } => to.is_none() || *to != a.version,
            AgentUpdate::Outdated { latest } => {
                a.version.as_deref().is_some_and(|v| newer(latest, v))
            }
        });
    }
    agents
}

fn set(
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

enum Release {
    Claude(String),
    Agy(AgyRelease),
    Codex(String),
    Opencode(OpencodeRelease),
}

impl Release {
    fn version(&self) -> &str {
        match self {
            Release::Claude(v) | Release::Codex(v) => v,
            Release::Agy(r) => &r.version,
            Release::Opencode(r) => &r.version,
        }
    }
}

pub async fn run(
    places: &Places,
    found: &Found,
    mut agents: Vec<AgentAvailability>,
    report: impl Fn(&[AgentAvailability]),
) -> Record {
    tidy(places);
    let client = client();
    for kind in AgentKind::ALL {
        let (bin, owned) = match kind {
            AgentKind::Claude => (found.claude.clone(), owns_claude(places, found)),
            AgentKind::Antigravity => (found.agy.clone(), owns_agy(places, found)),
            AgentKind::Codex => (found.codex.clone(), owns_codex(places, found)),
            AgentKind::Opencode => (found.opencode.clone(), owns_opencode(places, found)),
        };
        if bin.is_none() && !owned {
            continue;
        }
        let installed = match bin {
            Some(b) => tokio::task::spawn_blocking(move || installed_version(&b, RUN_WAIT))
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let release = match kind {
            AgentKind::Claude => claude_latest(&client, places).await.map(Release::Claude),
            AgentKind::Antigravity => agy_latest(&client, places).await.map(Release::Agy),
            AgentKind::Codex => codex_latest(&client, places).await.map(Release::Codex),
            AgentKind::Opencode => opencode_latest(&client, places)
                .await
                .map(Release::Opencode),
        };
        let release = match release {
            Ok(r) => r,
            Err(e) => {
                let failed = owned.then(|| AgentUpdate::Failed {
                    to: None,
                    error: format!("{e:#}"),
                });
                set(&mut agents, kind, installed, failed);
                continue;
            }
        };
        let latest = release.version().to_string();
        if installed.as_deref().is_some_and(|v| !newer(&latest, v)) {
            set(&mut agents, kind, installed, None);
            continue;
        }
        if !owned {
            let outdated = installed
                .is_some()
                .then_some(AgentUpdate::Outdated { latest });
            set(&mut agents, kind, installed, outdated);
            continue;
        }
        set(
            &mut agents,
            kind,
            installed.clone(),
            Some(AgentUpdate::Updating { to: latest.clone() }),
        );
        report(&agents);
        let done = match &release {
            Release::Claude(v) => install_claude(&client, places, v).await,
            Release::Agy(rel) => install_agy(&client, places, rel).await,
            Release::Codex(v) => install_codex(places, v).await,
            Release::Opencode(rel) => install_opencode(&client, places, rel).await,
        };
        match done {
            Ok(v) => set(&mut agents, kind, Some(v), None),
            Err(e) => {
                tracing::warn!("couldn't update {}: {e:#}", kind.name());
                set(
                    &mut agents,
                    kind,
                    installed,
                    Some(AgentUpdate::Failed {
                        to: Some(latest),
                        error: format!("{e:#}"),
                    }),
                )
            }
        }
    }
    let record = Record {
        checked_at: now_ms(),
        agents,
    };
    if let Err(e) = record.save(places) {
        tracing::warn!("couldn't save when the agents were last updated: {e:#}");
    }
    report(&record.agents);
    record
}

fn tidy(places: &Places) {
    for dir in [
        places.claude_root(),
        places.agy_dir(),
        places.codex_root(),
        places.opencode_dir(),
        places.home.join(".local/bin"),
    ] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            if !e.file_name().to_string_lossy().ends_with(PART) {
                continue;
            }
            let path = e.path();
            if path.is_dir() && !path.is_symlink() {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

async fn claude_latest(client: &reqwest::Client, places: &Places) -> Result<String> {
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
    Ok(v.to_string())
}

fn claude_platform() -> Result<String> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        a => bail!("Claude Code has no build for {a}"),
    };
    Ok(format!("linux-{arch}{}", if musl() { "-musl" } else { "" }))
}

fn musl() -> bool {
    ["/lib/libc.musl-x86_64.so.1", "/lib/libc.musl-aarch64.so.1"]
        .iter()
        .any(|p| Path::new(p).exists())
}

fn avx2() -> bool {
    std::fs::read_to_string("/proc/cpuinfo")
        .is_ok_and(|c| c.split_whitespace().any(|w| w == "avx2"))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

async fn fetch_checked<D: Digest>(
    client: &reqwest::Client,
    url: &str,
    to: &Path,
    max: u64,
    want: &str,
) -> Result<()> {
    let got = tokio::time::timeout(Duration::from_secs(30 * 60), async {
        let mut body = client
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .bytes_stream();
        let mut file = tokio::fs::File::create(to).await?;
        let mut hash = D::new();
        let mut size = 0u64;
        while let Some(chunk) = body.next().await {
            let chunk = chunk?;
            size += chunk.len() as u64;
            if size > max {
                bail!("the download is bigger than its release says");
            }
            hash.update(&chunk);
            file.write_all(&chunk).await?;
        }
        file.sync_all().await?;
        drop(file.into_std().await);
        Ok(hex(&hash.finalize()))
    })
    .await
    .map_err(|_| anyhow!("the download took over 30 minutes"))
    .and_then(|r| r);
    match got {
        Ok(sum) if sum.eq_ignore_ascii_case(want) => Ok(()),
        Ok(_) => {
            let _ = std::fs::remove_file(to);
            bail!("the download doesn't match its checksum")
        }
        Err(e) => {
            let _ = std::fs::remove_file(to);
            Err(e)
        }
    }
}

async fn try_binary(path: &Path) -> Result<String> {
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
        let _ = std::fs::remove_file(path);
    }
    ran
}

async fn install_claude(
    client: &reqwest::Client,
    places: &Places,
    version: &str,
) -> Result<String> {
    let platform = claude_platform()?;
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

fn point(launcher: &Path, target: &Path) -> Result<()> {
    let dir = launcher
        .parent()
        .ok_or_else(|| anyhow!("{} has no folder", launcher.display()))?;
    let name = launcher
        .file_name()
        .ok_or_else(|| anyhow!("{} has no name", launcher.display()))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.{PART}", name.to_string_lossy()));
    let _ = std::fs::remove_file(&tmp);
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

fn prune(versions: &Path, keep: &[PathBuf]) {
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
        let _ = std::fs::remove_file(&path);
    }
}

pub struct AgyRelease {
    pub version: String,
    url: String,
    sha512: String,
}

pub async fn agy_latest(client: &reqwest::Client, places: &Places) -> Result<AgyRelease> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        a => bail!("Antigravity CLI has no build for {a}"),
    };
    let manifest: Value = client
        .get(format!(
            "{}/linux_{arch}.json",
            places.agy_manifests.trim_end_matches('/')
        ))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await
        .context("reading the Antigravity CLI release manifest")?;
    let (Some(url), Some(sha512)) = (manifest["url"].as_str(), manifest["sha512"].as_str()) else {
        bail!("the Antigravity CLI release manifest has no download");
    };
    Ok(AgyRelease {
        version: manifest["version"].as_str().unwrap_or_default().to_string(),
        url: url.to_string(),
        sha512: sha512.to_string(),
    })
}

async fn install_agy(
    client: &reqwest::Client,
    places: &Places,
    rel: &AgyRelease,
) -> Result<String> {
    let _one = AGY_INSTALL.lock().await;
    put_agy(client, places, rel).await
}

pub async fn install_missing_agy(
    client: &reqwest::Client,
    places: &Places,
    rel: &AgyRelease,
) -> Result<PathBuf> {
    let _one = AGY_INSTALL.lock().await;
    if !places.agy_bin().is_file() {
        put_agy(client, places, rel).await?;
    }
    Ok(places.agy_bin())
}

async fn put_agy(client: &reqwest::Client, places: &Places, rel: &AgyRelease) -> Result<String> {
    let dir = places.agy_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let archive = dir.join(format!("agy.tar.gz.{PART}"));
    fetch_checked::<sha2::Sha512>(client, &rel.url, &archive, MAX_DOWNLOAD, &rel.sha512).await?;
    let part = dir.join(format!("agy.{PART}"));
    unpack_one(&archive, &part, "the Antigravity CLI", |p| {
        p.file_name().is_some_and(|n| n == "antigravity")
    })
    .await?;
    let reported = try_binary(&part).await?;
    tokio::fs::rename(&part, places.agy_bin()).await?;
    Ok(reported)
}

async fn unpack_one(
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
    let _ = std::fs::remove_file(archive);
    if unpacked.is_err() {
        let _ = std::fs::remove_file(to);
    }
    unpacked
}

async fn npm_latest(client: &reqwest::Client, places: &Places, package: &str) -> Result<String> {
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

pub async fn codex_latest(client: &reqwest::Client, places: &Places) -> Result<String> {
    npm_latest(client, places, CODEX_PACKAGE).await
}

async fn install_codex(places: &Places, version: &str) -> Result<String> {
    let _one = CODEX_INSTALL.lock().await;
    put_codex(places, version).await
}

pub async fn install_missing_codex(places: &Places, version: &str) -> Result<PathBuf> {
    let _one = CODEX_INSTALL.lock().await;
    if !places.codex_bin().is_file() {
        put_codex(places, version).await?;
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

async fn put_codex(places: &Places, version: &str) -> Result<String> {
    if parse_version(version).as_deref() != Some(version) {
        bail!("Codex's release didn't name a version");
    }
    let npm = super::on_path("npm").ok_or_else(|| anyhow!(super::codex::NO_NPM))?;
    let root = places.codex_root();
    tokio::fs::create_dir_all(&root).await?;
    let part = root.join(format!("{version}.{PART}"));
    let _ = tokio::fs::remove_dir_all(&part).await;
    let mut cmd = tokio::process::Command::new(npm);
    cmd.arg("install")
        .arg("--prefix")
        .arg(&part)
        .args(["--no-audit", "--no-fund", "--omit=dev", "--loglevel=error"])
        .arg(format!("{CODEX_PACKAGE}@{version}"))
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let ran = tokio::time::timeout(NPM_WAIT, cmd.output()).await;
    let fail = |e: anyhow::Error| {
        let _ = std::fs::remove_dir_all(&part);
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
    let bin = part.join("node_modules/.bin/codex-acp");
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

fn prune_dirs(root: &Path, keep: &[PathBuf]) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let path = e.path();
        if keep.iter().any(|k| k.as_os_str() == name.as_str())
            || parse_version(&name).as_deref() != Some(name.as_str())
            || path.is_symlink()
            || !path.is_dir()
        {
            continue;
        }
        let _ = std::fs::remove_dir_all(&path);
    }
}

pub struct OpencodeRelease {
    pub version: String,
    url: String,
    sha512: String,
}

fn opencode_target() -> Result<String> {
    let os = match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "darwin",
        o => bail!("OpenCode has no build for {o}"),
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        a => bail!("OpenCode has no build for {a}"),
    };
    let mut target = format!("{os}-{arch}");
    if os == "linux" && arch == "x64" && !avx2() {
        target.push_str("-baseline");
    }
    if os == "linux" && musl() {
        target.push_str("-musl");
    }
    Ok(target)
}

fn sha512_of_integrity(integrity: &str) -> Option<String> {
    use base64::Engine;
    let b64 = integrity
        .split_whitespace()
        .find_map(|s| s.strip_prefix("sha512-"))?;
    let raw = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    (raw.len() == 64).then(|| hex(&raw))
}

pub async fn opencode_latest(client: &reqwest::Client, places: &Places) -> Result<OpencodeRelease> {
    let version = npm_latest(client, places, OPENCODE_PACKAGE).await?;
    let package = format!("{OPENCODE_PACKAGE}-{}", opencode_target()?);
    let meta: Value = client
        .get(format!("{}/{version}", places.registry(&package)))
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
    Ok(OpencodeRelease {
        version,
        url: url.to_string(),
        sha512,
    })
}

async fn install_opencode(
    client: &reqwest::Client,
    places: &Places,
    rel: &OpencodeRelease,
) -> Result<String> {
    let _one = OPENCODE_INSTALL.lock().await;
    put_opencode(client, places, rel).await
}

pub async fn install_missing_opencode(
    client: &reqwest::Client,
    places: &Places,
    rel: &OpencodeRelease,
) -> Result<PathBuf> {
    let _one = OPENCODE_INSTALL.lock().await;
    if !places.opencode_bin().is_file() {
        put_opencode(client, places, rel).await?;
    }
    Ok(places.opencode_bin())
}

async fn put_opencode(
    client: &reqwest::Client,
    places: &Places,
    rel: &OpencodeRelease,
) -> Result<String> {
    let dir = places.opencode_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let archive = dir.join(format!("opencode.tgz.{PART}"));
    fetch_checked::<sha2::Sha512>(client, &rel.url, &archive, MAX_DOWNLOAD, &rel.sha512).await?;
    let part = dir.join(format!("opencode.{PART}"));
    unpack_one(&archive, &part, "OpenCode", |p| {
        p == Path::new("package/bin/opencode")
    })
    .await?;
    let reported = try_binary(&part).await?;
    tokio::fs::rename(&part, places.opencode_bin()).await?;
    expose(places, "opencode", &places.opencode_bin());
    Ok(reported)
}

fn expose(places: &Places, name: &str, target: &Path) {
    let link = places.home.join(".local/bin").join(name);
    if link.symlink_metadata().is_ok() || super::on_path(name).is_some() {
        return;
    }
    if let Err(e) = point(&link, target) {
        tracing::warn!("couldn't put {name} in ~/.local/bin: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};

    type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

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
            let _ = axum::serve(listener, app).await;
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
        let platform = claude_platform().unwrap();
        let mut f = files.lock().unwrap();
        f.insert("/claude/latest".into(), format!("{version}\n").into_bytes());
        f.insert(
            format!("/claude/{version}/manifest.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": version,
                "platforms": { platform.clone(): { "checksum": sha256(sum_of), "size": sum_of.len() } }
            }))
            .unwrap(),
        );
        f.insert(format!("/claude/{version}/{platform}/claude"), served);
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

    fn release_opencode(files: &Files, base: &str, version: &str, served: &[u8], sum_of: &[u8]) {
        use base64::Engine;
        let target = opencode_target().unwrap();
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
        f.insert(
            format!("/npm/@opencode%2fcli-{target}/{version}"),
            serde_json::to_vec(&serde_json::json!({
                "version": version,
                "dist": { "tarball": format!("{base}/oc.tgz"), "integrity": integrity }
            }))
            .unwrap(),
        );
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
    fn versions_are_read_from_what_each_agent_prints() {
        assert_eq!(
            parse_version("2.1.332 (Claude Code)").as_deref(),
            Some("2.1.332")
        );
        assert_eq!(parse_version("1.5.18\n").as_deref(), Some("1.5.18"));
        assert_eq!(
            parse_version("antigravity version v1.6.0-rc.1").as_deref(),
            Some("1.6.0-rc.1")
        );
        assert_eq!(
            parse_version("@agentclientprotocol/codex-acp 2.13.0").as_deref(),
            Some("2.13.0")
        );
        assert_eq!(parse_version("opencode v2.4.5\n").as_deref(), Some("2.4.5"));
        assert_eq!(parse_version("../../2.1.0"), None);
        assert_eq!(parse_version("Claude Code"), None);
        assert_eq!(parse_version(""), None);
        assert_eq!(
            shown_version("weird build\n").as_deref(),
            Some("weird build")
        );
        assert!(newer("2.1.332", "2.1.330"));
        assert!(newer("2.10.0", "2.9.9"));
        assert!(!newer("2.1.330", "2.1.330"));
        assert!(!newer("2.1.330", "2.1.332"));
        assert!(newer("2.1.330", "weird build"));
        assert!(!newer("garbage", "2.1.330"));
    }

    #[test]
    fn a_check_runs_once_a_day_and_never_while_a_turn_is_on() {
        let day = EVERY_MS;
        let now = 10 * day;
        assert!(may_start([], 0, now));
        assert!(may_start(
            [ThreadStatus::Idle, ThreadStatus::Error],
            now - day,
            now
        ));
        assert!(!may_start([], now - day + 60_000, now));
        assert!(!may_start([], now - 1, now));
        assert!(may_start([], now + day, now));
        for busy in [
            ThreadStatus::Running,
            ThreadStatus::Waiting,
            ThreadStatus::Starting,
        ] {
            assert!(!may_start([ThreadStatus::Idle, busy], 0, now), "{busy:?}");
        }
    }

    #[test]
    fn corra_updates_only_the_binaries_it_installed() {
        let home = Path::new("/home/me");
        let modal = places(home, "http://x", true);
        let paired = places(home, "http://x", false);
        let found = |claude: Option<&str>, agy: Option<&str>| Found {
            claude: claude.map(PathBuf::from),
            agy: agy.map(PathBuf::from),
            ..Default::default()
        };
        assert!(owns_claude(
            &modal,
            &found(Some("/usr/local/bin/claude"), None)
        ));
        assert!(owns_claude(
            &modal,
            &found(Some("/home/me/.local/bin/claude"), None)
        ));
        assert!(owns_claude(&modal, &found(None, None)));
        assert!(!owns_claude(
            &modal,
            &found(Some("/root/.local/share/mise/shims/claude"), None)
        ));
        let pinned = Found {
            claude_pinned: true,
            ..found(Some("/home/me/.local/bin/claude"), None)
        };
        assert!(!owns_claude(&modal, &pinned));
        assert!(!owns_claude(
            &paired,
            &found(Some("/home/me/.local/bin/claude"), None)
        ));
        assert!(!owns_claude(&paired, &found(None, None)));
        assert!(owns_agy(
            &paired,
            &found(None, Some("/home/me/.corra/agy/agy"))
        ));
        assert!(!owns_agy(&paired, &found(None, Some("/usr/bin/agy"))));
        assert!(!owns_agy(&modal, &found(None, None)));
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
        let client = client();

        let good = script("2.1.2 (Claude Code)", true);
        let tampered = script("6.6.6 (Claude Code)", true);
        release_claude(&files, "2.1.2", tampered, &good);
        assert!(install_claude(&client, &p, "2.1.2").await.is_err());

        let broken = script("Segmentation fault", false);
        release_claude(&files, "2.1.2", broken.clone(), &broken);
        assert!(install_claude(&client, &p, "2.1.2").await.is_err());

        let mut endless = good.clone();
        endless.extend_from_slice(b"\n# more");
        release_claude(&files, "2.1.2", endless, &good);
        assert!(install_claude(&client, &p, "2.1.2").await.is_err());

        assert_eq!(std::fs::read_link(p.claude_launcher()).unwrap(), old);
        assert_eq!(
            installed_version(&p.claude_launcher(), RUN_WAIT).as_deref(),
            Some("2.1.1")
        );
        assert!(!p.claude_versions().join("2.1.2").exists());
        assert_eq!(leftovers(home.path()), Vec::<PathBuf>::new());

        release_claude(&files, "2.1.2", good.clone(), &good);
        assert_eq!(install_claude(&client, &p, "2.1.2").await.unwrap(), "2.1.2");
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
        let mut held = loop {
            match std::process::Command::new(versions.join("2.1.1"))
                .args(["-c", "read _"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(c) => break c,
                Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Err(e) => panic!("{e}"),
            }
        };
        std::thread::sleep(Duration::from_millis(200));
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
        let client = client();

        release_agy(
            &files,
            &base,
            "1.5.20",
            &script("6.6.66", true),
            &script("1.5.20", true),
        );
        let rel = agy_latest(&client, &p).await.unwrap();
        assert!(install_agy(&client, &p, &rel).await.is_err());
        release_agy(
            &files,
            &base,
            "1.5.20",
            &script("nope", false),
            &script("nope", false),
        );
        let rel = agy_latest(&client, &p).await.unwrap();
        assert!(install_agy(&client, &p, &rel).await.is_err());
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
        let rel = agy_latest(&client, &p).await.unwrap();
        assert_eq!(install_agy(&client, &p, &rel).await.unwrap(), "1.5.20");
        assert_eq!(
            installed_version(&p.agy_bin(), RUN_WAIT).as_deref(),
            Some("1.5.20")
        );
    }

    #[tokio::test]
    async fn opencode_installs_the_build_npm_lists_for_this_platform_and_refuses_a_tampered_one() {
        let home = tempfile::tempdir().unwrap();
        let files: Files = Default::default();
        let base = serve(files.clone()).await;
        let p = places(home.path(), &base, false);
        put(&p.opencode_bin(), &script("opencode v2.4.4", true));
        let client = client();

        release_opencode(
            &files,
            &base,
            "2.4.5",
            &script("opencode v6.6.6", true),
            &script("opencode v2.4.5", true),
        );
        let rel = opencode_latest(&client, &p).await.unwrap();
        assert_eq!(rel.version, "2.4.5");
        assert!(install_opencode(&client, &p, &rel).await.is_err());
        assert_eq!(
            installed_version(&p.opencode_bin(), RUN_WAIT).as_deref(),
            Some("2.4.4")
        );
        assert_eq!(leftovers(home.path()), Vec::<PathBuf>::new());

        let good = script("opencode v2.4.5", true);
        release_opencode(&files, &base, "2.4.5", &good, &good);
        let rel = opencode_latest(&client, &p).await.unwrap();
        assert_eq!(install_opencode(&client, &p, &rel).await.unwrap(), "2.4.5");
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
        assert!(opencode_latest(&client, &p).await.is_err());
    }

    #[test]
    fn an_npm_integrity_becomes_the_sha512_it_names() {
        let sum = sha2::Sha512::digest(b"opencode");
        let b64 = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(sum)
        };
        assert_eq!(
            sha512_of_integrity(&format!("sha1-abc sha512-{b64}")).as_deref(),
            Some(hex(&sum).as_str())
        );
        assert_eq!(sha512_of_integrity("sha1-abc"), None);
        assert_eq!(sha512_of_integrity("sha512-bm90IDY0IGJ5dGVz"), None);
    }

    #[tokio::test]
    async fn a_day_s_check_updates_corra_s_agents_and_only_reports_the_user_s() {
        let home = tempfile::tempdir().unwrap();
        let files: Files = Default::default();
        let base = serve(files.clone()).await;
        let good = script("2.1.2 (Claude Code)", true);
        release_claude(&files, "2.1.2", good.clone(), &good);
        let agy_good = script("1.5.20", true);
        release_agy(&files, &base, "1.5.20", &agy_good, &agy_good);

        let theirs = home.path().join("bin/claude");
        put(&theirs, &script("2.1.1 (Claude Code)", true));
        let their_codex = home.path().join("bin/codex-acp");
        put(
            &their_codex,
            &script("@agentclientprotocol/codex-acp 2.12.0", true),
        );
        files.lock().unwrap().insert(
            "/npm/@agentclientprotocol%2fcodex-acp/latest".into(),
            br#"{"name":"@agentclientprotocol/codex-acp","version":"2.13.0"}"#.to_vec(),
        );
        let paired = places(home.path(), &base, false);
        put(&paired.agy_bin(), &script("1.5.18", true));
        let found = Found {
            claude: Some(theirs.clone()),
            agy: Some(paired.agy_bin()),
            codex: Some(their_codex.clone()),
            ..Default::default()
        };
        let reports = Mutex::new(vec![]);
        let record = run(&paired, &found, vec![], |a: &[AgentAvailability]| {
            reports.lock().unwrap().push(a.to_vec())
        })
        .await;
        assert_eq!(
            installed_version(&theirs, RUN_WAIT).as_deref(),
            Some("2.1.1")
        );
        assert!(!paired.claude_launcher().exists());
        let by = |kind| {
            record
                .agents
                .iter()
                .find(|a| a.kind == kind)
                .cloned()
                .unwrap()
        };
        assert_eq!(by(AgentKind::Claude).version.as_deref(), Some("2.1.1"));
        assert_eq!(
            by(AgentKind::Claude).update,
            Some(AgentUpdate::Outdated {
                latest: "2.1.2".into()
            })
        );
        assert_eq!(
            by(AgentKind::Antigravity).version.as_deref(),
            Some("1.5.20")
        );
        assert_eq!(by(AgentKind::Antigravity).update, None);
        assert_eq!(by(AgentKind::Codex).version.as_deref(), Some("2.12.0"));
        assert_eq!(
            by(AgentKind::Codex).update,
            Some(AgentUpdate::Outdated {
                latest: "2.13.0".into()
            })
        );
        assert!(!paired.codex_bin().exists());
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
        assert!(!may_start([], saved.checked_at, now_ms()));
        let back = recall(
            vec![AgentAvailability {
                kind: AgentKind::Claude,
                version: Some("2.1.1".into()),
                update: None,
                harness: None,
            }],
            &saved,
        );
        assert_eq!(
            back[0].update,
            Some(AgentUpdate::Outdated {
                latest: "2.1.2".into()
            })
        );
        let updated_by_hand = recall(
            vec![AgentAvailability {
                kind: AgentKind::Claude,
                version: Some("2.1.2".into()),
                update: None,
                harness: None,
            }],
            &saved,
        );
        assert_eq!(updated_by_hand[0].update, None);

        let modal = places(home.path(), &base, true);
        files.lock().unwrap().remove("/agy/cli.tar.gz");
        let found = Found {
            agy: Some(modal.agy_bin()),
            ..Default::default()
        };
        std::fs::write(modal.agy_bin(), script("1.5.19", true)).unwrap();
        let record = run(&modal, &found, vec![], |_: &[AgentAvailability]| {}).await;
        let by = |kind| {
            record
                .agents
                .iter()
                .find(|a| a.kind == kind)
                .cloned()
                .unwrap()
        };
        assert_eq!(by(AgentKind::Claude).version.as_deref(), Some("2.1.2"));
        assert_eq!(
            installed_version(&modal.claude_launcher(), RUN_WAIT).as_deref(),
            Some("2.1.2")
        );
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
}
