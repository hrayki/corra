use std::cmp::Ordering;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::app::HubToApp;
use corra_proto::launcher::{Answer, Ask, SOCKET_ENV};
use corra_proto::{HubVersion, now_ms};
use corra_sign::release::valid_version;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::hub::{Hub, HubRef, Outbound};

pub const VERSION: &str = match option_env!("CORRA_VERSION") {
    Some(v) => v,
    None => "dev",
};

const RELEASES: &str = "https://github.com/hrayki/corra/releases";
const EVERY: Duration = Duration::from_secs(3600);
const FRESH_MS: i64 = 60_000;
const CHECK_WITHIN: Duration = Duration::from_secs(8);

static CHECKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Latest {
    version: Option<String>,
    at: Option<i64>,
    error: Option<String>,
}

static LATEST: Mutex<Latest> = Mutex::new(Latest {
    version: None,
    at: None,
    error: None,
});

static TOLD: Mutex<Option<HubToApp>> = Mutex::new(None);

fn launcher() -> Option<PathBuf> {
    std::env::var_os(SOCKET_ENV)
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

fn releases() -> String {
    std::env::var("CORRA_RELEASES")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| RELEASES.into())
}

fn built_at(version: &str) -> Option<(u32, u32, u32, u32)> {
    let mut parts = version.splitn(3, '-');
    let (date, time, hash) = (parts.next()?, parts.next()?, parts.next()?);
    let number = |s: &str, width: usize| {
        (s.len() == width && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    };
    let mut ymd = date.split('.');
    let built = (
        number(ymd.next()?, 4)?,
        number(ymd.next()?, 2)?,
        number(ymd.next()?, 2)?,
        number(time, 6)?,
    );
    let named =
        ymd.next().is_none() && hash.len() >= 7 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    named.then_some(built)
}

#[derive(Debug, PartialEq, Eq)]
struct Semver<'a> {
    core: [&'a str; 3],
    pre: Vec<&'a str>,
}

fn numeric_id(s: &str) -> Option<&str> {
    (!s.is_empty()
        && s.bytes().all(|b| b.is_ascii_digit())
        && (s.len() == 1 || !s.starts_with('0')))
    .then_some(s)
}

fn identifiers(s: &str) -> Option<Vec<&str>> {
    let ids: Vec<&str> = s.split('.').collect();
    let valid = ids.iter().all(|id| {
        !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && (!id.bytes().all(|b| b.is_ascii_digit()) || numeric_id(id).is_some())
    });
    valid.then_some(ids)
}

fn semver(version: &str) -> Option<Semver<'_>> {
    let rest = version.strip_prefix('v')?;
    let (rest, build) = match rest.split_once('+') {
        Some((rest, build)) => (rest, Some(build)),
        None => (rest, None),
    };
    if build.is_some_and(|b| identifiers(b).is_none()) {
        return None;
    }
    let (core, pre) = match rest.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (rest, None),
    };
    let pre = match pre {
        Some(pre) => identifiers(pre)?,
        None => Vec::new(),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let core = [
        numeric_id(parts[0])?,
        numeric_id(parts[1])?,
        numeric_id(parts[2])?,
    ];
    Some(Semver { core, pre })
}

fn numeric_cmp(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn pre_cmp(a: &[&str], b: &[&str]) -> Ordering {
    for (a, b) in a.iter().zip(b) {
        let an = a.bytes().all(|c| c.is_ascii_digit());
        let bn = b.bytes().all(|c| c.is_ascii_digit());
        let order = match (an, bn) {
            (true, true) => numeric_cmp(a, b),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => a.cmp(b),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    a.len().cmp(&b.len())
}

impl Semver<'_> {
    fn cmp(&self, other: &Semver<'_>) -> Ordering {
        for (a, b) in self.core.iter().zip(&other.core) {
            let order = numeric_cmp(a, b);
            if order != Ordering::Equal {
                return order;
            }
        }
        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => pre_cmp(&self.pre, &other.pre),
        }
    }
}

enum Version<'a> {
    Date((u32, u32, u32, u32)),
    Semver(Semver<'a>),
}

fn parse_version(version: &str) -> Option<Version<'_>> {
    if let Some(s) = semver(version) {
        return Some(Version::Semver(s));
    }
    built_at(version).map(Version::Date)
}

pub fn newer(latest: &str, current: &str) -> bool {
    if current == "dev" {
        return parse_version(latest).is_some();
    }
    let Some(latest) = parse_version(latest) else {
        return false;
    };
    let Some(current) = parse_version(current) else {
        return false;
    };
    match (latest, current) {
        (Version::Semver(latest), Version::Semver(current)) => {
            latest.cmp(&current) == Ordering::Greater
        }
        (Version::Semver(_), Version::Date(_)) => true,
        (Version::Date(_), Version::Semver(_)) => false,
        (Version::Date(latest), Version::Date(current)) => latest > current,
    }
}

pub fn spawn(hub: HubRef) {
    if launcher().is_none() {
        return;
    }
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        loop {
            check(hub.http(), &releases(), CHECK_WITHIN).await;
            tell(&hub).await;
            tokio::time::sleep(EVERY).await;
        }
    });
}

async fn newest(http: &reqwest::Client, releases: &str, within: Duration) -> Result<String> {
    let url = format!("{releases}/latest/download/VERSION");
    let late = |e: reqwest::Error| {
        if e.is_timeout() {
            anyhow!("{url} didn't answer within {} seconds", within.as_secs())
        } else {
            e.into()
        }
    };
    let r = http.get(&url).timeout(within).send().await.map_err(late)?;
    if !r.status().is_success() {
        bail!("{url} answered {}", r.status());
    }
    let v = r.text().await.map_err(late)?.trim().to_string();
    if !valid_version(&v) {
        bail!("the newest release names itself {v:?}, which isn't a version");
    }
    Ok(v)
}

async fn check(http: &reqwest::Client, releases: &str, within: Duration) {
    let r = newest(http, releases, within).await;
    let mut l = LATEST.lock().unwrap();
    l.at = Some(now_ms());
    match r {
        Ok(v) => {
            l.version = Some(v);
            l.error = None;
        }
        Err(e) => {
            tracing::warn!("couldn't check for a newer hub: {e:#}");
            l.error = Some(format!("{e:#}"));
        }
    }
}

pub fn told() -> Option<HubToApp> {
    launcher()?;
    let told = TOLD.lock().unwrap().clone();
    Some(told.unwrap_or(HubToApp::HubUpdate {
        version: None,
        changes: None,
    }))
}

fn offer(latest: Option<&str>, failed: Option<&str>) -> Option<String> {
    latest
        .filter(|v| newer(v, VERSION) && failed != Some(*v))
        .map(str::to_string)
}

async fn tell(hub: &Hub) {
    if launcher().is_none() {
        return;
    }
    let latest = LATEST.lock().unwrap().version.clone();
    let failed = match latest.as_deref().filter(|v| newer(v, VERSION)) {
        Some(_) => match ask(Ask::Status, Duration::from_secs(10)).await {
            Ok(Answer::Status { state, .. }) => state.failed.map(|f| f.version),
            _ => None,
        },
        None => None,
    };
    let version = offer(latest.as_deref(), failed.as_deref());
    let msg = HubToApp::HubUpdate {
        changes: version
            .as_deref()
            .and_then(|to| changes(&releases(), VERSION, to)),
        version,
    };
    *TOLD.lock().unwrap() = Some(msg.clone());
    hub.publish(Outbound::All(msg));
}

async fn ask(req: Ask, wait: Duration) -> Result<Answer> {
    let path = launcher().ok_or_else(|| anyhow!("this hub isn't run by Corra's launcher"))?;
    tokio::time::timeout(wait, talk(&path, &req))
        .await
        .map_err(|_| anyhow!("the launcher didn't answer"))?
}

async fn talk(path: &std::path::Path, req: &Ask) -> Result<Answer> {
    let req = serde_json::to_string(req)?;
    let mut s = tokio::net::UnixStream::connect(path).await?;
    s.write_all(format!("{req}\n").as_bytes()).await?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).await?;
    if line.is_empty() {
        bail!("the launcher stopped before it answered");
    }
    match serde_json::from_str(line.trim()) {
        Ok(Answer::Refused { error }) => bail!("{error}"),
        Ok(answer) => Ok(answer),
        Err(_) => bail!("the launcher's answer wasn't readable"),
    }
}

fn commit(version: &str) -> Option<&str> {
    let sha = version.rsplit('-').next()?;
    (sha.len() >= 7
        && sha.len() <= 40
        && sha.chars().all(|c| c.is_ascii_hexdigit())
        && sha != version)
        .then_some(sha)
}

fn version_ref(version: &str) -> Option<&str> {
    semver(version)
        .is_some()
        .then_some(version)
        .or_else(|| commit(version))
}

pub fn changes(releases: &str, from: &str, to: &str) -> Option<String> {
    let repo = releases.strip_suffix("/releases")?;
    if !repo.starts_with("https://github.com/") {
        return None;
    }
    Some(format!(
        "{repo}/compare/{}...{}",
        version_ref(from)?,
        version_ref(to)?
    ))
}

pub async fn status(hub: &HubRef, check_now: bool) -> HubVersion {
    let mut out = HubVersion {
        version: VERSION.to_string(),
        managed: launcher().is_some(),
        latest: None,
        update: None,
        changes: None,
        checked_at: None,
        check_error: None,
        previous: None,
        trial: false,
        previous_too_old: false,
        failed: None,
        launcher_error: None,
    };
    if !out.managed {
        return out;
    }
    if check_now {
        let _one = CHECKING.lock().await;
        check(hub.http(), &releases(), CHECK_WITHIN).await;
        tell(hub).await;
    } else if stale()
        && let Ok(one) = CHECKING.try_lock()
    {
        let hub = hub.clone();
        tokio::spawn(async move {
            let _one = one;
            if stale() {
                check(hub.http(), &releases(), CHECK_WITHIN).await;
                tell(&hub).await;
            }
        });
    }
    {
        let l = LATEST.lock().unwrap();
        out.latest = l.version.clone();
        out.checked_at = l.at;
        out.check_error = l.error.clone();
        out.update = l.version.clone().filter(|v| newer(v, VERSION));
        out.changes = out
            .update
            .as_deref()
            .and_then(|to| changes(&releases(), VERSION, to));
    }
    match ask(Ask::Status, Duration::from_secs(10)).await {
        Ok(Answer::Status { state, .. }) => {
            out.previous_too_old = state
                .previous
                .as_ref()
                .and_then(|p| state.schemas.get(p))
                .is_some_and(|s| *s < crate::db::SCHEMA_VERSION);
            out.previous = state.previous;
            out.trial = state.trial && state.current.as_deref() == Some(VERSION);
            out.failed = state.failed;
        }
        Ok(other) => {
            out.launcher_error = Some(format!("the launcher answered {other:?} to a status"))
        }
        Err(e) => out.launcher_error = Some(format!("{e:#}")),
    }
    out
}

fn stale() -> bool {
    LATEST
        .lock()
        .unwrap()
        .at
        .is_none_or(|at| now_ms() - at > FRESH_MS)
}

pub async fn switch(version: &str) -> Result<()> {
    let version = version.trim();
    if !valid_version(version) {
        bail!("{version:?} isn't a version");
    }
    if version == VERSION {
        bail!("the hub already runs {version}");
    }
    let path = launcher().ok_or_else(|| anyhow!("this hub isn't run by Corra's launcher"))?;
    switch_via(&path, version).await
}

async fn switch_via(launcher: &std::path::Path, version: &str) -> Result<()> {
    let asked = Ask::Switch {
        version: version.to_string(),
    };
    match talk(launcher, &asked).await {
        Ok(_) => {
            tracing::info!("switching the hub to {version}");
            Ok(())
        }
        Err(e) => {
            tracing::warn!("the hub isn't switching to {version}: {e:#}");
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_later_release_is_an_update() {
        assert!(newer(
            "2026.11.27-090000-bbbbbbb",
            "2026.11.26-143200-aaaaaaa"
        ));
        assert!(!newer(
            "2026.11.26-143200-aaaaaaa",
            "2026.11.26-143200-aaaaaaa"
        ));
        assert!(!newer(
            "2026.11.25-235900-ccccccc",
            "2026.11.26-000000-aaaaaaa"
        ));
        assert!(newer("2026.11.25-235900-ccccccc", "dev"));
        assert!(!newer("nightly", "2026.11.30-235959-aaaaaaa"));
        assert!(!newer(
            "2026.12.1-000000-fffffff",
            "2026.11.30-235959-aaaaaaa"
        ));
        assert!(!newer("2026.11.30-235959-aaaaaaa", "nightly"));
        assert!(!newer("nightly", "dev"));
    }

    #[test]
    fn semver_versions_are_newer_than_date_versions_and_order_by_precedence() {
        let date = "2026.12.18-120000-655892c";
        assert!(newer("v0.13.0", date));
        assert!(!newer(date, "v0.13.0"));
        assert!(newer("v0.13.0", "dev"));
        assert!(!newer("v0.13.0", "v0.13.0"));
        assert!(newer("v0.10.0", "v0.9.0"));
        assert!(!newer("v0.9.0", "v0.10.0"));
        assert!(!newer("v0.13.0-rc.1", "v0.13.0"));
        assert!(newer("v0.13.0", "v0.13.0-rc.1"));
        assert!(newer("v0.13.0-rc.2", "v0.13.0-rc.1"));
        assert!(!newer("v0.13.0+build.2", "v0.13.0+build.1"));
        assert!(!newer("v0.13.0+build.1", "v0.13.0"));
        let chain = [
            "v1.0.0-alpha",
            "v1.0.0-alpha.1",
            "v1.0.0-alpha.beta",
            "v1.0.0-beta",
            "v1.0.0-beta.2",
            "v1.0.0-beta.11",
            "v1.0.0-rc.1",
            "v1.0.0",
        ];
        for (i, older) in chain.iter().enumerate() {
            for later in &chain[i + 1..] {
                assert!(newer(later, older), "{later} > {older}");
                assert!(!newer(older, later), "{older} < {later}");
            }
        }
        for bad in [
            "v1.0",
            "v01.0.0",
            "v1.0.0-01",
            "v1.0.0-",
            "v1.0.0+",
            "v1.0.0-rc..1",
            "1.0.0",
        ] {
            assert!(!newer(bad, date), "{bad}");
        }
    }

    #[test]
    fn what_changed_links_to_the_two_commits_or_tags() {
        let gh = "https://github.com/hrayki/corra/releases";
        assert_eq!(
            changes(gh, "2026.11.26-143205-6793d3e", "2026.11.27-090000-abc1234").as_deref(),
            Some("https://github.com/hrayki/corra/compare/6793d3e...abc1234")
        );
        assert_eq!(
            changes(gh, "v0.12.0", "v0.13.0").as_deref(),
            Some("https://github.com/hrayki/corra/compare/v0.12.0...v0.13.0")
        );
        assert_eq!(
            changes(gh, "2026.11.27-090000-abc1234", "v0.13.0").as_deref(),
            Some("https://github.com/hrayki/corra/compare/abc1234...v0.13.0")
        );
        assert_eq!(changes(gh, "dev", "v0.13.0"), None);
        assert_eq!(changes(gh, "dev", "2026.11.27-090000-abc1234"), None);
        assert_eq!(
            changes("http://127.0.0.1:7862/releases", "a-6793d3e", "b-abc1234"),
            None
        );
    }

    #[tokio::test]
    async fn a_release_server_that_hangs_is_reported_not_taken_as_up_to_date() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((s, _)) = l.accept().await {
                held.push(s);
            }
        });
        let releases = format!("http://{addr}/releases");
        let http = reqwest::Client::new();
        tokio::time::timeout(
            Duration::from_secs(5),
            check(&http, &releases, Duration::from_millis(300)),
        )
        .await
        .expect("the check gave up on its own");
        let l = LATEST.lock().unwrap();
        assert!(l.at.is_some());
        assert_eq!(l.version, None);
        assert!(
            l.error.as_deref().unwrap().contains("didn't answer"),
            "{:?}",
            l.error
        );
    }

    type Launcher = (
        tempfile::TempDir,
        std::path::PathBuf,
        tokio::sync::oneshot::Receiver<String>,
        tokio::sync::oneshot::Sender<Answer>,
    );

    fn launcher() -> Launcher {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let (asked_tx, asked) = tokio::sync::oneshot::channel();
        let (answer, answered) = tokio::sync::oneshot::channel::<Answer>();
        tokio::spawn(async move {
            let (s, _) = listener.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut line = String::new();
            BufReader::new(r).read_line(&mut line).await.unwrap();
            asked_tx.send(line).unwrap();
            let a = answered.await.unwrap();
            w.write_all(format!("{}\n", serde_json::to_string(&a).unwrap()).as_bytes())
                .await
                .unwrap();
        });
        (dir, path, asked, answer)
    }

    #[derive(Clone, Default)]
    struct Logs(std::sync::Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Logs {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Logs {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_switch_waits_for_the_launcher_however_long_the_download_takes() {
        let (_dir, path, asked, answer) = launcher();
        let to = "2999.01.01-000000-abc1234";
        let switching = tokio::spawn(async move { switch_via(&path, to).await });
        assert!(asked.await.unwrap().contains(to));
        tokio::time::advance(Duration::from_secs(3 * 3600)).await;
        assert!(!switching.is_finished());
        answer.send(Answer::Done { ok: true }).unwrap();
        switching.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_refused_switch_is_logged_as_refused_not_as_switching() {
        let logs = Logs::default();
        let writer = logs.clone();
        let _logging = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish(),
        );
        let (_dir, path, _asked, answer) = launcher();
        answer
            .send(Answer::refused("the hub can't roll back to that version"))
            .unwrap();
        let refused = switch_via(&path, "2000.01.01-000000-abc1234").await;
        assert!(refused.unwrap_err().to_string().contains("can't roll back"));
        let logged = logs.text();
        assert!(!logged.contains("switching the hub"), "{logged}");
        assert!(logged.contains("can't roll back"), "{logged}");

        let (_dir, path, _asked, answer) = launcher();
        answer.send(Answer::Done { ok: true }).unwrap();
        switch_via(&path, "2999.01.01-000000-abc1234")
            .await
            .unwrap();
        assert!(
            logs.text()
                .contains("switching the hub to 2999.01.01-000000-abc1234")
        );
    }

    #[test]
    fn a_release_that_failed_to_start_is_not_offered_again() {
        let next = "2999.01.01-000000-abc1234";
        assert_eq!(offer(Some(next), None).as_deref(), Some(next));
        assert_eq!(offer(Some(next), Some(next)), None);
        assert_eq!(
            offer(Some(next), Some("2998.01.01-000000-0000000")).as_deref(),
            Some(next)
        );
        assert_eq!(offer(None, None), None);
    }
}
