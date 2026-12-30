pub mod agent37;
pub mod daytona;
pub mod e2b;
mod existing;
pub mod http;
mod modal;
pub mod sail;
pub mod server;
pub mod sprites;

pub use modal::create_request as modal_create_request;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use corra_proto::*;

use rusqlite::OptionalExtension;

use crate::db::{Db, NewMachine};
use crate::hub::{EphemeralMachine, Fresh, Hub, hash_token, new_token};

pub const BASE_DOCKERFILE: &str = include_str!("../../../../machines/base.Dockerfile");

pub struct CreateRequest {
    pub name: String,
    pub machine: MachineId,
    pub kind: String,
    pub size: Size,
    pub disk_gb: Option<u32>,
    pub env: Vec<(String, String)>,
}

pub struct Credential {
    pub name: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub optional: bool,
    pub check: Option<CredentialCheck>,
}

pub type CredentialCheck = fn(&str) -> std::result::Result<(), &'static str>;

pub struct Description {
    pub label: &'static str,
    pub about: &'static str,
    pub keys_url: Option<&'static str>,
    pub credentials: &'static [Credential],
    pub kinds: Vec<KindInfo>,
    pub listed: bool,
}

pub struct Limits {
    pub cpus: &'static [u32],
    pub memory_gb: &'static [u32],
    pub sizes: &'static [&'static str],
    pub default_size: Option<&'static str>,
    pub disk_gb: Option<DiskRange>,
    pub disk_shapes: &'static [ShapeDiskRange],
}

pub struct DiskRange {
    pub min_gb: u32,
    pub max_gb: u32,
    pub default_gb: u32,
}

pub struct ShapeDiskRange {
    pub size: &'static str,
    pub min_gb: u32,
    pub max_gb: u32,
    pub default_gb: u32,
}

pub struct Kind {
    pub name: &'static str,
    pub label: &'static str,
    pub about: &'static str,
    pub limits: Option<Limits>,
    pub sleeps: &'static str,
    pub max_hours: Option<u32>,
}

impl From<Kind> for KindInfo {
    fn from(k: Kind) -> KindInfo {
        KindInfo {
            name: k.name.into(),
            label: k.label.into(),
            about: k.about.into(),
            limits: k.limits.map(|l| SizeLimits {
                cpus: l.cpus.to_vec(),
                memory_gb: l.memory_gb.to_vec(),
                sizes: (!l.sizes.is_empty())
                    .then(|| l.sizes.iter().map(|s| (*s).to_string()).collect()),
                default_size: l.default_size.map(String::from),
                disk_gb: l.disk_gb.map(|d| DiskLimits {
                    min_gb: d.min_gb,
                    max_gb: d.max_gb,
                    default_gb: d.default_gb,
                }),
                disk_shapes: (!l.disk_shapes.is_empty()).then(|| {
                    l.disk_shapes
                        .iter()
                        .map(|d| DiskShape {
                            size: d.size.to_string(),
                            min_gb: d.min_gb,
                            max_gb: d.max_gb,
                            default_gb: d.default_gb,
                        })
                        .collect()
                }),
            }),
            sleeps: k.sleeps.into(),
            max_hours: k.max_hours,
        }
    }
}

pub fn fit_limits(limits: &SizeLimits, want: &str) -> String {
    let w = Size::parse(want);
    if let Some(sizes) = limits.sizes.as_deref().filter(|sizes| !sizes.is_empty()) {
        let mut shapes: Vec<(Size, &str)> = sizes
            .iter()
            .filter_map(|s| Size::exact(s).map(|size| (size, s.as_str())))
            .collect();
        shapes.sort_by_key(|(size, _)| (size.cpu, size.memory_gb));
        if let Some((_, shape)) = shapes
            .iter()
            .find(|(size, _)| size.cpu >= w.cpu && size.memory_gb >= w.memory_gb)
        {
            return (*shape).to_string();
        }
        if let Some((_, shape)) = shapes.last() {
            return (*shape).to_string();
        }
    }
    let pick = |xs: &[u32], want: u32| {
        xs.iter()
            .copied()
            .find(|&x| x >= want)
            .or(xs.last().copied())
            .unwrap_or(want)
    };
    format!(
        "{}x{}",
        pick(&limits.cpus, w.cpu),
        pick(&limits.memory_gb, w.memory_gb)
    )
}

const USUAL_SIZE: &str = "4x8";

pub fn usual_size(limits: Option<&SizeLimits>) -> String {
    match limits {
        Some(l) => fit_limits(l, l.default_size.as_deref().unwrap_or(USUAL_SIZE)),
        None => USUAL_SIZE.into(),
    }
}

pub fn check_limits(limits: &SizeLimits, size: &str) -> Result<()> {
    if let Some(sizes) = limits.sizes.as_deref().filter(|sizes| !sizes.is_empty()) {
        let parsed = Size::exact(size);
        if parsed.is_some() && sizes.iter().any(|allowed| Size::exact(allowed) == parsed) {
            return Ok(());
        }
        bail!(
            "{size} isn't a size this kind offers: give one of {}",
            sizes.join(", ")
        );
    }
    let list = |xs: &[u32]| {
        xs.iter()
            .map(|x| x.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match Size::exact(size) {
        Some(s) if limits.cpus.contains(&s.cpu) && limits.memory_gb.contains(&s.memory_gb) => {
            Ok(())
        }
        _ => bail!(
            "{size} isn't a size this kind offers: give CPUs x GB, with CPUs one of {} and GB one of {}",
            list(&limits.cpus),
            list(&limits.memory_gb)
        ),
    }
}

pub fn disk_range(limits: &SizeLimits, size: &str) -> Option<DiskLimits> {
    let fitted = fit_limits(limits, size);
    limits
        .disk_shapes
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .find(|d| Size::exact(&d.size) == Size::exact(&fitted))
        .map(|d| DiskLimits {
            min_gb: d.min_gb,
            max_gb: d.max_gb,
            default_gb: d.default_gb,
        })
        .or_else(|| limits.disk_gb.clone())
}

fn changes_note(provider: &dyn Provider, kinds: &[KindInfo]) -> String {
    let size = match kinds.iter().any(|k| k.limits.is_some()) {
        true if provider.resizes_on_wake() => "A change to its size applies at its next wake.",
        true => "A change to its size applies once its machine is deleted and made again.",
        false => "",
    };
    let kind = match kinds.len() > 1 {
        true if provider.kinds_share_disk() => "A change to its kind applies at its next wake.",
        true => "Changing this starts a new machine, without this one's files.",
        false => "",
    };
    [size, kind]
        .into_iter()
        .filter(|note| !note.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn check_disk(limits: &SizeLimits, size: &str, disk_gb: u32) -> Result<()> {
    let Some(range) = disk_range(limits, size) else {
        bail!("this kind has no disk size to choose");
    };
    if disk_gb < range.min_gb || disk_gb > range.max_gb {
        bail!(
            "{disk_gb} GB isn't a disk this size offers: give {} to {} GB",
            range.min_gb,
            range.max_gb
        );
    }
    Ok(())
}

pub fn effective_wake_disk(current: Option<u32>, desired: Option<u32>) -> Option<u32> {
    match (current, desired) {
        (Some(cur), Some(want)) => Some(cur.max(want)),
        (Some(cur), None) => Some(cur),
        (None, want) => want,
    }
}

pub async fn hub_id(hub: &Hub) -> Result<String> {
    hub.db()
        .read(|c| c.query_row("SELECT hub_id FROM hub", [], |r| r.get(0)))
        .await
}

async fn saved_base_image(db: &Db, provider: &str, recipe: &str) -> Result<Option<String>> {
    let (provider, recipe) = (provider.to_string(), recipe.to_string());
    db.read(move |c| {
        c.query_row(
            "SELECT image FROM base_images WHERE provider = ?1 AND recipe = ?2",
            [provider, recipe],
            |r| r.get(0),
        )
        .optional()
    })
    .await
}

async fn save_base_image(db: &Db, provider: &str, recipe: &str, image: &str) -> Result<()> {
    let (provider, recipe, image) = (provider.to_string(), recipe.to_string(), image.to_string());
    db.write(move |c| {
        c.execute(
            "INSERT INTO base_images (provider, recipe, image) VALUES (?1, ?2, ?3) ON CONFLICT(provider) DO UPDATE SET recipe = excluded.recipe, image = excluded.image",
            [provider, recipe, image],
        )
        .map(|_| ())
    }).await
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Size {
    pub cpu: u32,
    pub memory_gb: u32,
}

impl Size {
    pub fn parse(s: &str) -> Size {
        Size::exact(s).unwrap_or(Size {
            cpu: 4,
            memory_gb: 8,
        })
    }

    pub fn exact(s: &str) -> Option<Size> {
        let (c, m) = s.split_once('x')?;
        match (
            c.trim().parse(),
            m.trim()
                .trim_end_matches("gb")
                .trim_end_matches("GB")
                .parse(),
        ) {
            (Ok(cpu), Ok(memory_gb)) if cpu > 0 && memory_gb > 0 => Some(Size { cpu, memory_gb }),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderStatus {
    Running,
    Stopped,
    Gone,
}

#[derive(Debug)]
pub struct MachineGone(pub String);

impl std::fmt::Display for MachineGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MachineGone {}

enum Parked {
    Asleep,
    Gone,
    Unsure,
}

#[async_trait]
pub trait Provider: Send + Sync {
    fn name(&self) -> &'static str;
    fn describe(&self) -> Description;
    fn creates_machines(&self) -> bool;
    fn ready(&self) -> bool {
        true
    }
    fn billed(&self) -> String {
        String::new()
    }
    fn tells_its_bill(&self) -> bool {
        false
    }
    async fn bill(&self, _hub: &Hub, _from: i64, _to: i64) -> Result<Vec<(i64, f64)>> {
        bail!("{} doesn't tell what it billed", self.name())
    }
    async fn verify(&self, _hub: &Hub, _name: &str, _value: &str) -> Result<()> {
        Ok(())
    }
    fn max_lifetime(&self) -> Option<Duration> {
        None
    }
    async fn base_image(&self, _hub: &Hub) -> Result<String> {
        bail!("{} has no images", self.name())
    }
    async fn create(&self, _hub: &Hub, _req: CreateRequest) -> Result<String> {
        bail!("{} can't create machines", self.name())
    }
    fn sleeps(&self) -> bool {
        false
    }
    fn sleep_keeps_machine(&self) -> bool {
        false
    }
    fn resizes_on_wake(&self) -> bool {
        true
    }
    fn kinds_share_disk(&self) -> bool {
        false
    }
    async fn sleep(&self, _hub: &Hub, _provider_ref: &str) -> Result<String> {
        bail!("{} can't put machines to sleep", self.name())
    }
    async fn wake(&self, _hub: &Hub, _sleep_ref: &str, _req: CreateRequest) -> Result<String> {
        bail!("{} can't wake machines", self.name())
    }
    async fn forget(&self, _hub: &Hub, _sleep_ref: &str) -> Result<()> {
        Ok(())
    }
    async fn running(&self, _hub: &Hub) -> Result<Vec<String>> {
        Ok(vec![])
    }
    async fn find(&self, _hub: &Hub, _m: &Machine) -> Result<Option<String>> {
        Ok(None)
    }
    async fn destroy(&self, _hub: &Hub, _provider_ref: &str) -> Result<()> {
        Ok(())
    }
    async fn destroy_unstarted(&self, hub: &Hub, made: &str) {
        if let Err(e) = self.destroy(hub, made).await {
            tracing::warn!(
                provider = self.name(),
                machine = made,
                "couldn't delete a machine that didn't start: {e:#}"
            );
        }
    }
    async fn status(&self, _hub: &Hub, _provider_ref: &str) -> Result<ProviderStatus> {
        Ok(ProviderStatus::Running)
    }
}

type StartMap<K> = Arc<tokio::sync::Mutex<HashMap<K, Arc<tokio::sync::Notify>>>>;

struct OneAtATime<K>(StartMap<K>);

impl<K> Default for OneAtATime<K> {
    fn default() -> Self {
        OneAtATime(Arc::default())
    }
}

enum Turn<K: std::hash::Hash + Eq + Copy + Send + 'static> {
    Ready(MachineId),
    Lead(Leading<K>),
    Follow(Arc<tokio::sync::Notify>),
}

struct Leading<K: std::hash::Hash + Eq + Copy + Send + 'static>(StartMap<K>, K);

fn stop_leading<K: std::hash::Hash + Eq>(
    going: &mut HashMap<K, Arc<tokio::sync::Notify>>,
    key: &K,
) {
    if let Some(n) = going.remove(key) {
        n.notify_waiters();
    }
}

impl<K: std::hash::Hash + Eq + Copy + Send + 'static> Drop for Leading<K> {
    fn drop(&mut self) {
        let key = self.1;
        match self.0.try_lock() {
            Ok(mut going) => stop_leading(&mut going, &key),
            Err(_) => {
                let starting = self.0.clone();
                tokio::spawn(async move { stop_leading(&mut *starting.lock().await, &key) });
            }
        }
    }
}

impl<K: std::hash::Hash + Eq + Copy + Send + 'static> OneAtATime<K> {
    async fn turn(
        &self,
        key: K,
        ready: impl std::future::Future<Output = Result<Option<MachineId>>>,
    ) -> Result<Turn<K>> {
        let mut going = self.0.lock().await;
        if let Some(m) = ready.await? {
            return Ok(Turn::Ready(m));
        }
        Ok(match going.get(&key) {
            Some(n) => Turn::Follow(n.clone()),
            None => {
                going.insert(key, Arc::new(tokio::sync::Notify::new()));
                Turn::Lead(Leading(self.0.clone(), key))
            }
        })
    }

    async fn follow(&self, key: K, n: Arc<tokio::sync::Notify>) {
        let done = n.notified();
        tokio::pin!(done);
        done.as_mut().enable();
        let still = self
            .0
            .lock()
            .await
            .get(&key)
            .is_some_and(|x| Arc::ptr_eq(x, &n));
        if still
            && tokio::time::timeout(Duration::from_secs(900), done)
                .await
                .is_err()
        {
            tracing::warn!("gave up waiting for a machine another request was starting");
        }
    }
}

struct Place {
    provider: String,
    kind: String,
    size: String,
    disk_gb: Option<u32>,
    expires_at: i64,
}

pub fn counts_toward_temporary_limit(m: &Machine) -> bool {
    m.ephemeral
        && m.provider != SERVER_PROVIDER
        && !matches!(
            m.status,
            MachineStatus::Destroyed | MachineStatus::Destroying | MachineStatus::Failed
        )
}

fn temporary_cap_error(
    p: &Project,
    adding: usize,
    in_project: usize,
    cap_project: usize,
    total: usize,
    cap_total: usize,
) -> anyhow::Error {
    let what = if adding == 1 {
        "a temporary machine".to_string()
    } else {
        format!("{adding} temporary machines")
    };
    anyhow!(
        "can't start {what}: project {} has {in_project} in use (limit {cap_project}), and the hub has {total} in total (limit {cap_total}); settle or delete one first",
        p.name
    )
}

pub struct Providers {
    by_name: RwLock<HashMap<&'static str, Arc<dyn Provider>>>,
    servers: Arc<server::Servers>,
    starting: Arc<Mutex<HashSet<MachineId>>>,
    retiring: Arc<Mutex<HashSet<MachineId>>>,
    owed_setup: Mutex<HashSet<MachineId>>,
    fetching_runner: Mutex<HashMap<MachineId, tokio::time::Instant>>,
    ephemeral_lock: tokio::sync::Mutex<()>,
    minting: tokio::sync::Mutex<()>,
    project_starts: OneAtATime<ProjectId>,
    temporary_starts: OneAtATime<MachineId>,
    status_every_ms: AtomicU64,
    since: i64,
    pub hub_url: String,
}

struct Starting(Arc<Mutex<HashSet<MachineId>>>, MachineId);

pub struct Retiring(Arc<Mutex<HashSet<MachineId>>>, MachineId);

impl Drop for Retiring {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(&self.1);
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(&self.1);
    }
}

const RUNNER_WAIT: Duration = Duration::from_secs(300);
const STATUS_EVERY: Duration = Duration::from_secs(5);
const STOPPED_GRACE: Duration = Duration::from_secs(60);
const ASKING_FOR: Duration = Duration::from_secs(60);

pub async fn await_runner(
    hub: &Hub,
    provider: &dyn Provider,
    machine: MachineId,
    r: &str,
) -> std::result::Result<(), &'static str> {
    let began = tokio::time::Instant::now();
    let mut checked = began;
    let every = hub.providers().status_every();
    let poll = Duration::from_millis(250).min(every);
    loop {
        let up = hub.runner_up();
        tokio::pin!(up);
        up.as_mut().enable();
        if hub.runner_connected(machine) {
            return Ok(());
        }
        let fetched = hub.providers().fetched_runner_at(machine);
        let waits_from = fetched.map_or(began, |at| at.max(began));
        let left = RUNNER_WAIT.saturating_sub(waits_from.elapsed());
        if left.is_zero() {
            return Err("the machine didn't connect within 5 minutes");
        }
        if checked.elapsed() >= every {
            checked = tokio::time::Instant::now();
            let status = tokio::select! {
                () = up.as_mut() => continue,
                status = tokio::time::timeout(left, provider.status(hub, r)) => status,
            };
            match status {
                Ok(Ok(ProviderStatus::Gone)) => {
                    return Err("the machine stopped before its runner connected");
                }
                Ok(Ok(ProviderStatus::Stopped)) if began.elapsed() >= STOPPED_GRACE => {
                    return Err("the machine stopped before its runner connected");
                }
                _ => {}
            }
        }
        let _ = tokio::time::timeout(poll, up).await;
    }
}

macro_rules! fetch_runner {
    ($bin:literal) => {
        concat!(
            "h=; if [ -x \"", $bin, "\" ]; then h=$(sha256sum \"", $bin, "\" 2>/dev/null | cut -c1-64); fi; rm -f \"", $bin, ".new\"; ",
            "curl -fsSL --retry 5 --retry-all-errors -H \"Authorization: Bearer $CORRA_TOKEN\" \"$CORRA_HUB/dist/runner?have=$h\" -o \"", $bin, ".new\"; ",
            "if [ -s \"", $bin, ".new\" ]; then chmod +x \"", $bin, ".new\"; mv -f \"", $bin, ".new\" \"", $bin, "\"; fi; "
        )
    };
}
pub(crate) use fetch_runner;

pub fn boot_command() -> Vec<String> {
    let script = concat!(
        "set -e; ",
        fetch_runner!("/usr/local/bin/corra-runner"),
        "exec /usr/local/bin/corra-runner"
    );
    vec!["bash".into(), "-c".into(), script.into()]
}

pub fn runner_unit() -> String {
    let env: Vec<&str> = BASE_DOCKERFILE
        .lines()
        .filter_map(|l| l.strip_prefix("ENV "))
        .collect();
    let boot = boot_command().pop().unwrap_or_default();
    format!(
        "[Unit]\nDescription=Corra runner\nAfter=network-online.target\nConditionPathExists=/etc/corra/runner.env\nStartLimitIntervalSec=0\n\n\
         [Service]\nUser=root\nWorkingDirectory=/root\nEnvironment={}\nEnvironmentFile=/etc/corra/runner.env\nExecStart=:/bin/bash -c '{boot}'\n\
         Restart=always\nRestartSec=2\nKillMode=process\nOOMPolicy=continue\nTasksMax=infinity\nLimitNOFILE=1048576\n\n\
         [Install]\nWantedBy=multi-user.target\n",
        env.join(" ")
    )
}

pub const RUNNER_ONCE_SCRIPT: &str = concat!(
    "set -e; b=\"$HOME/.local/bin\"; mkdir -p \"$b\"; exec 9>\"$b/.corra-runner.lock\"; if command -v flock >/dev/null 2>&1; then flock -n 9 || { flock -w 60 9 || :; sleep 1; }; fi; if pgrep -f \"^$b/corra-runner\" >/dev/null 2>&1; then exit 0; fi; ",
    fetch_runner!("$b/corra-runner"),
    "export PATH=\"$b:$PATH\"; exec \"$b/corra-runner\" 9>&-"
);

pub const SANDBOX_ENV: &[(&str, &str)] = &[("IS_SANDBOX", "1"), ("DISABLE_AUTOUPDATER", "1")];

pub fn with_sandbox_env(env: &[(String, String)]) -> Vec<(String, String)> {
    SANDBOX_ENV
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .chain(env.iter().cloned())
        .collect()
}

pub async fn tell_stage(hub: &Hub, machine: MachineId, stage: &str) {
    match hub.db().machine(machine).await {
        Ok(Some(Machine {
            project: Some(p), ..
        })) => hub.set_project_stage(p, Some(stage.into())).await,
        Ok(_) => {}
        Err(e) => tracing::warn!("couldn't show what a starting machine is doing: {e:#}"),
    }
}

pub async fn runner_label(hub: &Hub) -> Result<String> {
    Ok(format!("corra-hub-{}", hub_tag(hub).await?))
}

pub fn dns_name(name: &str, max: usize) -> String {
    let mut out = String::new();
    for c in name.chars() {
        let c = c.to_ascii_lowercase();
        let c = if c.is_ascii_alphanumeric() { c } else { '-' };
        if c == '-' && (out.is_empty() || out.ends_with('-')) {
            continue;
        }
        out.push(c);
    }
    let out = out.trim_end_matches('-');
    if out.len() <= max {
        return out.to_string();
    }
    let tail = &out[out.len() - 6..];
    format!("{}-{tail}", out[..max - 7].trim_end_matches('-'))
}

fn start_step(woke: bool) -> MachineStep {
    match woke {
        true => MachineStep::Wake,
        false => MachineStep::Start,
    }
}

struct ProjectStageGuard(Arc<Hub>, ProjectId);

impl Drop for ProjectStageGuard {
    fn drop(&mut self) {
        self.0.note_project_stage(self.1, None);
        let (hub, project) = (self.0.clone(), self.1);
        tokio::spawn(async move { hub.publish_project_status(project).await });
    }
}

impl Providers {
    pub fn new(hub_url: String) -> Self {
        let mut by_name: HashMap<&'static str, Arc<dyn Provider>> = HashMap::new();
        let servers = Arc::new(server::Servers::default());
        let all: Vec<Arc<dyn Provider>> = vec![
            servers.clone(),
            Arc::new(existing::Existing),
            Arc::new(modal::Modal::new()),
            Arc::new(agent37::Agent37::new()),
            Arc::new(sprites::Sprites::new()),
            Arc::new(daytona::Daytona::new()),
            Arc::new(e2b::E2b::new()),
            Arc::new(sail::Sail::new()),
        ];
        for p in all {
            by_name.insert(p.name(), p);
        }
        Providers {
            by_name: RwLock::new(by_name),
            servers,
            starting: Arc::default(),
            retiring: Arc::default(),
            owed_setup: Mutex::default(),
            fetching_runner: Mutex::default(),
            ephemeral_lock: tokio::sync::Mutex::new(()),
            minting: tokio::sync::Mutex::new(()),
            project_starts: OneAtATime::default(),
            temporary_starts: OneAtATime::default(),
            status_every_ms: AtomicU64::new(STATUS_EVERY.as_millis() as u64),
            since: now_ms(),
            hub_url,
        }
    }

    pub(crate) fn offer_servers(&self, servers: &[Server]) {
        self.servers.offer(servers);
    }

    pub fn set_status_every(&self, d: Duration) {
        self.status_every_ms
            .store(d.as_millis().max(1) as u64, Ordering::Relaxed);
    }

    pub(crate) fn status_every(&self) -> Duration {
        Duration::from_millis(self.status_every_ms.load(Ordering::Relaxed))
    }

    pub fn add(&self, p: Arc<dyn Provider>) {
        self.by_name.write().unwrap().insert(p.name(), p);
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Provider>> {
        self.by_name.read().unwrap().get(name).cloned()
    }

    pub fn that_tell_their_bill(&self) -> Vec<Arc<dyn Provider>> {
        let all = self.by_name.read().unwrap();
        all.values()
            .filter(|p| p.tells_its_bill())
            .cloned()
            .collect()
    }

    pub fn is_starting(&self, m: MachineId) -> bool {
        self.starting.lock().unwrap().contains(&m)
    }

    pub(crate) fn forget_machine(&self, m: MachineId) {
        self.setup_ran(m);
        self.fetching_runner.lock().unwrap().remove(&m);
    }

    pub fn fetches_runner(&self, m: MachineId) {
        let now = tokio::time::Instant::now();
        self.fetching_runner.lock().unwrap().insert(m, now);
    }

    fn fetched_runner_at(&self, m: MachineId) -> Option<tokio::time::Instant> {
        self.fetching_runner.lock().unwrap().get(&m).copied()
    }

    pub(crate) fn owes_setup(&self, m: MachineId) -> bool {
        self.owed_setup.lock().unwrap().contains(&m)
    }

    pub(crate) fn owe_setup(&self, m: MachineId) {
        self.owed_setup.lock().unwrap().insert(m);
    }

    pub(crate) fn setup_ran(&self, m: MachineId) {
        self.owed_setup.lock().unwrap().remove(&m);
    }

    pub fn names(&self) -> Vec<&'static str> {
        let mut v: Vec<_> = self.by_name.read().unwrap().keys().copied().collect();
        v.sort();
        v
    }

    pub fn default_name(&self) -> &'static str {
        "existing"
    }

    pub fn key_names(&self) -> Vec<&'static str> {
        self.by_name
            .read()
            .unwrap()
            .values()
            .flat_map(|p| p.describe().credentials.iter().map(|c| c.name))
            .collect()
    }

    pub fn credential_label(&self, name: &str) -> Option<String> {
        self.by_name.read().unwrap().values().find_map(|p| {
            let d = p.describe();
            let c = d.credentials.iter().find(|c| c.name == name)?;
            Some(match c.label.contains(d.label) {
                true => c.label.to_string(),
                false => format!("{} {}", d.label, c.label),
            })
        })
    }

    pub fn check_credential(&self, name: &str, value: &str) -> Result<()> {
        for p in self.by_name.read().unwrap().values() {
            for c in p.describe().credentials {
                if c.name == name
                    && let Some(check) = c.check
                {
                    check(value.trim()).map_err(|e| anyhow!("That doesn't look right: {e}"))?;
                }
            }
        }
        Ok(())
    }

    pub async fn verify_credential(&self, hub: &Hub, name: &str, value: &str) -> Result<()> {
        self.check_credential(name, value)?;
        let all: Vec<_> = self.by_name.read().unwrap().values().cloned().collect();
        for p in all {
            p.verify(hub, name, value.trim()).await?;
        }
        Ok(())
    }

    pub async fn check_account(&self, hub: &Hub, name: &str, value: Option<&str>) -> Result<()> {
        let all: Vec<_> = self.by_name.read().unwrap().values().cloned().collect();
        let Some(p) = all.into_iter().find(|p| {
            let keys = p.describe().credentials;
            p.creates_machines()
                && keys.iter().any(|c| c.name == name)
                && keys.iter().any(|c| !c.optional)
        }) else {
            return Ok(());
        };
        let value = value.map(str::trim).filter(|v| !v.is_empty());
        if http::optional_secret(hub, name).await?.as_deref() == value {
            return Ok(());
        }
        for c in p.describe().credentials.iter().filter(|c| !c.optional) {
            if http::optional_secret(hub, c.name).await?.is_none() {
                return Ok(());
            }
        }
        let gone = async |r: &str| {
            let asked = tokio::time::timeout(ASKING_FOR, p.status(hub, r)).await;
            matches!(asked, Ok(Ok(ProviderStatus::Gone)))
        };
        let mut made = vec![];
        for m in hub.db().machines().await? {
            if m.provider != p.name() || m.status == MachineStatus::Destroying {
                continue;
            }
            let runs = hub.db().machine_provider_ref(m.id).await?;
            let sleeps = hub.db().machine_sleep_ref(m.id).await?;
            made.extend(runs.or(sleeps).map(|r| (m.name, r)));
        }
        let left_behind = made.iter().map(async |(machine, r)| {
            let lost = http::trying(name, value, gone(r)).await && !gone(r).await;
            lost.then_some(machine.as_str())
        });
        let left_behind: Vec<&str> = futures_util::future::join_all(left_behind)
            .await
            .into_iter()
            .flatten()
            .collect();
        if left_behind.is_empty() {
            return Ok(());
        }
        let label = p.describe().label;
        let halves = p.describe().credentials.iter().filter(|c| !c.optional);
        let half = match halves.count() {
            1 => String::new(),
            _ => " If you already replaced the other part of the key, put the old one back before that.".to_string(),
        };
        bail!(
            "That's another {label} account: it doesn't have {}, which Corra made with the key it had. Delete {} in Corra first, or remove the {label} key and then add this one, which leaves {} behind.{half}",
            left_behind.join(", "),
            if left_behind.len() == 1 { "it" } else { "them" },
            if left_behind.len() == 1 { "it" } else { "them" },
        )
    }

    pub fn kind(&self, provider: &str, kind: Option<&str>) -> Option<KindInfo> {
        let kinds = self.get(provider)?.describe().kinds;
        match kind {
            Some(k) => kinds.into_iter().find(|x| x.name == k),
            None => kinds.into_iter().next(),
        }
    }

    pub fn kind_name(&self, provider: &str, kind: Option<&str>) -> String {
        self.kind(provider, kind)
            .map(|k| k.name)
            .or(kind.map(String::from))
            .unwrap_or_default()
    }

    pub fn disk_kind(&self, provider: &str, kind: Option<&str>) -> String {
        if self.get(provider).is_some_and(|p| p.kinds_share_disk()) {
            String::new()
        } else {
            self.kind_name(provider, kind)
        }
    }

    pub async fn info(&self, hub: &Hub) -> Vec<ProviderInfo> {
        let saved: std::collections::HashSet<String> = hub
            .secrets()
            .names()
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();
        let has = |k: &str| saved.contains(k);
        let mut all: Vec<_> = self.by_name.read().unwrap().values().cloned().collect();
        all.sort_by_key(|p| p.name());
        all.into_iter()
            .filter_map(|p| {
                let d = p.describe();
                d.listed.then(|| {
                    let credentials: Vec<CredentialInfo> = d
                        .credentials
                        .iter()
                        .map(|c| CredentialInfo {
                            name: c.name.into(),
                            label: c.label.into(),
                            hint: c.hint.into(),
                            set: has(c.name),
                            optional: c.optional,
                        })
                        .collect();
                    let changes = changes_note(p.as_ref(), &d.kinds);
                    ProviderInfo {
                        name: p.name().into(),
                        label: d.label.into(),
                        about: d.about.into(),
                        creates_machines: p.creates_machines(),
                        connected: p.ready() && credentials.iter().all(|c| c.set || c.optional),
                        credentials,
                        kinds: d.kinds,
                        keys_url: d.keys_url.map(String::from),
                        billed: p.billed(),
                        changes,
                        kinds_share_disk: p.kinds_share_disk(),
                    }
                })
            })
            .collect()
    }

    pub fn ours(&self, p: &Project, m: &Machine) -> bool {
        m.project == Some(p.id)
            && !m.ephemeral
            && m.provider == p.provider
            && self.disk_kind(&m.provider, m.kind.as_deref())
                == self.disk_kind(&p.provider, p.kind.as_deref())
    }

    async fn ready(&self, hub: &Hub, p: &Project) -> Result<Option<MachineId>> {
        let machines = hub.db().machines().await?;
        let up = |m: &Machine| {
            m.status == MachineStatus::Connected
                && hub.runner_connected(m.id)
                && !self.is_starting(m.id)
                && !hub.going_to_sleep(m.id)
        };
        if let Some(id) = p.default_machine
            && let Some(m) = machines.iter().find(|m| m.id == id)
            && up(m)
        {
            return Ok(Some(id));
        }
        Ok(machines
            .iter()
            .find(|m| self.ours(p, m) && up(m))
            .map(|m| m.id))
    }

    pub async fn start_for_project(&self, hub: &Arc<Hub>, p: &Project) -> Result<MachineId> {
        match self.project_starts.turn(p.id, self.ready(hub, p)).await? {
            Turn::Ready(m) => Ok(m),
            Turn::Follow(n) => {
                self.project_starts.follow(p.id, n).await;
                self.ready(hub, p)
                    .await?
                    .ok_or_else(|| anyhow!("the project's machine didn't start"))
            }
            Turn::Lead(_leading) => self.wake_or_create(hub, p).await,
        }
    }

    pub async fn machine_env(
        &self,
        hub: &Hub,
        machine: MachineId,
    ) -> Result<Vec<(String, String)>> {
        let _minting = self.minting.lock().await;
        let token = match hub
            .secrets()
            .get(&crate::keys::machine_token(machine))
            .await?
        {
            Some(t) => t,
            None => {
                let t = new_token("cm");
                hub.db().set_machine_token(machine, &hash_token(&t)).await?;
                hub.secrets()
                    .set(&crate::keys::machine_token(machine), &t)
                    .await?;
                t
            }
        };
        Ok(vec![
            ("CORRA_HUB".into(), self.hub_url.clone()),
            ("CORRA_TOKEN".into(), token),
        ])
    }

    async fn wake_or_create(&self, hub: &Arc<Hub>, p: &Project) -> Result<MachineId> {
        let provider = self
            .get(&p.provider)
            .ok_or_else(|| anyhow!("unknown provider {}", p.provider))?;
        if !provider.creates_machines() {
            bail!(
                "project {} has no running machine; start its runner",
                p.name
            );
        }
        let kind = self.kind_name(&p.provider, p.kind.as_deref());
        let ours = |m: &Machine| self.ours(p, m);
        loop {
            let sleeping: Vec<MachineId> = hub
                .db()
                .machines()
                .await?
                .into_iter()
                .filter(|m| ours(m) && hub.going_to_sleep(m.id))
                .map(|m| m.id)
                .collect();
            if sleeping.is_empty() {
                break;
            }
            for id in sleeping {
                hub.wait_for_sleep(id).await;
            }
        }
        if let Some(m) = hub
            .db()
            .machines()
            .await?
            .into_iter()
            .filter(|m| {
                ours(m) && matches!(m.status, MachineStatus::Offline | MachineStatus::Connected)
            })
            .max_by_key(|m| m.created_at)
            && self
                .await_offline(hub, provider.as_ref(), Some(p), m.id)
                .await?
        {
            return Ok(m.id);
        }
        let mut kept = vec![];
        for m in hub.db().machines().await?.into_iter().filter(ours) {
            let waits = matches!(
                m.status,
                MachineStatus::Asleep | MachineStatus::Creating | MachineStatus::Failed
            );
            if waits && !hub.machine_gone(&m).await? {
                kept.push(m);
            }
        }
        let (m, woke) = match kept.into_iter().max_by_key(|m| m.created_at) {
            Some(m) => {
                let woke = m.status == MachineStatus::Asleep
                    || hub.db().machine_sleep_ref(m.id).await?.is_some();
                (m, woke)
            }
            None => {
                let m = hub
                    .db()
                    .insert_machine(NewMachine {
                        name: format!("corra-{}-{}", p.name, &new_id().simple().to_string()[26..]),
                        provider: p.provider.clone(),
                        project: Some(p.id),
                        size: p.size.clone(),
                        disk_gb: p.disk_gb,
                        token_hash: hash_token(&new_token("cm")),
                        provider_ref: None,
                        status: MachineStatus::Creating,
                        kind: Some(kind.clone()),
                    })
                    .await?;
                (m, false)
            }
        };
        let m = if woke && provider.resizes_on_wake() {
            let disk_gb = self.wake_disk(&m, p.disk_gb);
            hub.db()
                .set_machine_kind_size(m.id, &kind, &p.size, disk_gb)
                .await?;
            Machine {
                kind: Some(kind),
                size: p.size.clone(),
                disk_gb,
                ..m
            }
        } else {
            m
        };
        self.start(hub, Some(p), &m, woke, "").await
    }

    async fn announce_start(
        hub: &Arc<Hub>,
        p: Option<&Project>,
        woke: bool,
        what: &str,
        provider: &dyn Provider,
    ) {
        let label = match provider.name() {
            SERVER_PROVIDER => "your server's",
            _ => provider.describe().label,
        };
        if let Some(p) = p {
            hub.set_project_stage(
                p.id,
                Some(if woke {
                    format!("Waking {what}{label} machine…")
                } else {
                    format!("Starting {what}{label} machine…")
                }),
            )
            .await;
        }
    }

    async fn park_failed_wake(
        hub: &Arc<Hub>,
        provider: &Arc<dyn Provider>,
        m: &Machine,
        runtime: Option<&str>,
        sleep_ref: &str,
    ) -> Parked {
        let target = runtime.unwrap_or(sleep_ref);
        let parked = if provider.sleep_keeps_machine() {
            Self::park_persistent_wake(hub, provider.as_ref(), m, target).await
        } else {
            Self::park_disposable_wake(hub, provider.as_ref(), m, runtime, sleep_ref).await
        };
        if matches!(parked, Parked::Asleep) {
            if let Err(e) = hub.db().set_machine_awake(m.id, None).await {
                tracing::warn!(machine = %m.name, "couldn't clear when the machine woke: {e:#}");
            }
            hub.mark_asleep(m).await;
        }
        parked
    }

    async fn settle_failed_start(hub: &Arc<Hub>, m: &Machine, parked: Option<Parked>) {
        let unsure = matches!(parked, Some(Parked::Unsure));
        match parked {
            Some(Parked::Asleep) => return,
            Some(Parked::Gone) => {
                if let Err(e) = hub.db().forget_machine_refs(m.id).await {
                    tracing::warn!(machine = %m.name, "couldn't record that a machine is gone: {e:#}");
                }
            }
            Some(Parked::Unsure) => {
                tracing::warn!(machine = %m.name, "a machine that didn't wake may still be awake, so the sweep will put it to sleep");
            }
            None => {}
        }
        if let Err(e) = hub.db().move_machine(m.id, MachineStatus::Failed).await {
            tracing::warn!(machine = %m.name, "couldn't mark a failed machine: {e:#}");
        }
        if unsure && let Err(e) = hub.db().set_machine_awake(m.id, Some(now_ms())).await {
            tracing::warn!(machine = %m.name, "couldn't record that a machine may be awake: {e:#}");
        }
    }

    async fn park_persistent_wake(
        hub: &Hub,
        provider: &dyn Provider,
        m: &Machine,
        target: &str,
    ) -> Parked {
        match provider.status(hub, target).await {
            Ok(ProviderStatus::Gone) => return Parked::Gone,
            Ok(ProviderStatus::Stopped) => return Parked::Asleep,
            Ok(ProviderStatus::Running) | Err(_) => {}
        }
        let new = match provider.sleep(hub, target).await {
            Ok(new) => new,
            Err(e) => {
                tracing::warn!(machine = %m.name, "couldn't put a machine that didn't wake back to sleep: {e:#}");
                return Parked::Unsure;
            }
        };
        if let Err(e) = hub.db().set_machine_sleep_ref(m.id, Some(&new)).await {
            tracing::warn!(machine = %m.name, "couldn't record the machine's sleep: {e:#}");
            return Parked::Unsure;
        }
        Parked::Asleep
    }

    async fn park_disposable_wake(
        hub: &Hub,
        provider: &dyn Provider,
        m: &Machine,
        runtime: Option<&str>,
        sleep_ref: &str,
    ) -> Parked {
        if let Some(r) = runtime.filter(|r| *r != sleep_ref) {
            if let Err(e) = provider.destroy(hub, r).await {
                tracing::warn!(machine = %m.name, "couldn't delete a failed wake's instance: {e:#}");
                return Parked::Unsure;
            }
            if let Err(e) = hub.db().clear_machine_provider_ref(m.id).await {
                tracing::warn!(machine = %m.name, "couldn't clear the machine's provider id: {e:#}");
                return Parked::Unsure;
            }
            return Parked::Asleep;
        }
        match provider.status(hub, sleep_ref).await {
            Ok(ProviderStatus::Gone) => Parked::Gone,
            Ok(ProviderStatus::Running | ProviderStatus::Stopped) | Err(_) => Parked::Asleep,
        }
    }

    async fn launch(
        &self,
        hub: &Arc<Hub>,
        provider: &Arc<dyn Provider>,
        m: &Machine,
        woke: bool,
    ) -> Result<String> {
        let req = CreateRequest {
            name: m.name.clone(),
            machine: m.id,
            kind: self.kind_name(&m.provider, m.kind.as_deref()),
            size: Size::parse(&m.size),
            disk_gb: m.disk_gb,
            env: self.machine_env(hub, m.id).await?,
        };
        let sleep_ref = hub.db().machine_sleep_ref(m.id).await?;
        let started = match (woke, sleep_ref.as_deref()) {
            (true, Some(sleep_ref)) => provider.wake(hub, sleep_ref, req).await,
            _ => provider.create(hub, req).await,
        };
        match started {
            Ok(r) => Ok(r),
            Err(e) => {
                hub.machine_failed(m.id, start_step(woke), format!("{e:#}"));
                if !woke || !provider.sleep_keeps_machine() {
                    Self::delete_half_made(hub, provider.as_ref(), m).await;
                }
                let parked = match sleep_ref.as_deref().filter(|_| woke) {
                    None => None,
                    Some(_) if e.is::<MachineGone>() => Some(Parked::Gone),
                    Some(s) => Some(Self::park_failed_wake(hub, provider, m, None, s).await),
                };
                Self::settle_failed_start(hub, m, parked).await;
                hub.publish_machine(m.id).await;
                Err(e)
            }
        }
    }

    async fn wait_for_runner(
        hub: &Arc<Hub>,
        provider: &Arc<dyn Provider>,
        p: Option<&Project>,
        m: &Machine,
        r: &str,
        woke: bool,
    ) -> Result<()> {
        if let Some(p) = p {
            hub.set_project_stage(p.id, Some("Connecting to the machine…".into()))
                .await;
        }
        if let Err(failure) = await_runner(hub, provider.as_ref(), m.id, r).await {
            hub.machine_failed(m.id, start_step(woke), failure.to_string());
            let sleep_ref = hub.db().machine_sleep_ref(m.id).await?;
            let parked = match sleep_ref.filter(|_| woke) {
                None => None,
                Some(s) => Some(Self::park_failed_wake(hub, provider, m, Some(r), &s).await),
            };
            Self::settle_failed_start(hub, m, parked).await;
            if !woke {
                provider.destroy_unstarted(hub, r).await;
            }
            hub.publish_machine(m.id).await;
            bail!(failure);
        }
        Ok(())
    }

    async fn start(
        &self,
        hub: &Arc<Hub>,
        p: Option<&Project>,
        m: &Machine,
        woke: bool,
        what: &str,
    ) -> Result<MachineId> {
        let provider = self
            .get(&m.provider)
            .ok_or_else(|| anyhow!("unknown provider {}", m.provider))?;
        self.starting.lock().unwrap().insert(m.id);
        let _starting = Starting(self.starting.clone(), m.id);
        let _stage = p.map(|p| ProjectStageGuard(hub.clone(), p.id));
        Self::announce_start(hub, p, woke, what, provider.as_ref()).await;
        if p.is_some() {
            self.owe_setup(m.id);
        }
        self.clear_cut_short(hub, provider.as_ref(), m, woke)
            .await?;
        hub.db().set_machine_starting(m.id, now_ms()).await?;
        if !hub.db().move_machine(m.id, MachineStatus::Creating).await? {
            bail!("the machine was removed before it started");
        }
        hub.publish_machine(m.id).await;
        let r = if !woke && let Some(existing) = hub.db().machine_provider_ref(m.id).await? {
            existing
        } else {
            self.launch(hub, &provider, m, woke).await?
        };
        if !hub.db().activate_machine(m.id, &r, now_ms()).await? {
            provider.destroy_unstarted(hub, &r).await;
            bail!("the machine was removed before it started");
        }
        Self::wait_for_runner(hub, &provider, p, m, &r, woke).await?;
        Ok(m.id)
    }

    async fn delete_half_made(hub: &Hub, provider: &dyn Provider, m: &Machine) {
        if let Err(e) = Self::refuse_token(hub, m.id).await {
            tracing::warn!(machine = %m.name, "couldn't take back the token of a failed start: {e:#}");
        }
        match provider.find(hub, m).await {
            Ok(Some(made)) => provider.destroy_unstarted(hub, &made).await,
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(machine = %m.name, "couldn't check whether a failed start left a machine: {e:#}");
            }
        }
    }

    async fn refuse_token(hub: &Hub, machine: MachineId) -> Result<()> {
        hub.db()
            .set_machine_token(machine, &hash_token(&new_token("removed")))
            .await?;
        hub.secrets()
            .delete(&crate::keys::machine_token(machine))
            .await
            .map(drop)
    }

    async fn clear_cut_short(
        &self,
        hub: &Hub,
        provider: &dyn Provider,
        m: &Machine,
        woke: bool,
    ) -> Result<()> {
        let since = hub.db().machine_since(m.id).await?;
        let another_hubs =
            since.awake.is_none() && since.starting.is_some_and(|at| at < self.since);
        if !another_hubs || (woke && provider.sleep_keeps_machine()) {
            return Ok(());
        }
        if let Some(left) = provider.find(hub, m).await? {
            tracing::warn!(machine = %m.name, left, "deleting what a start the hub didn't live to see left");
            provider.destroy(hub, &left).await?;
        }
        Ok(())
    }

    pub async fn learn_ref(&self, hub: &Arc<Hub>, m: &Machine) -> Result<()> {
        let Some(provider) = self.get(&m.provider).filter(|p| p.creates_machines()) else {
            return Ok(());
        };
        let since = hub.db().machine_since(m.id).await?;
        if self.is_starting(m.id) || since.awake.is_some() || !hub.runner_connected(m.id) {
            return Ok(());
        }
        if let Some(r) = provider.find(hub, m).await? {
            tracing::info!(machine = %m.name, r, "learned which machine this is from its provider");
            hub.db().activate_machine(m.id, &r, now_ms()).await?;
        }
        Ok(())
    }

    pub async fn start_machine(&self, hub: &Arc<Hub>, m: &Machine) -> Result<MachineId> {
        self.boot_or_wake(hub, None, m.id, "").await
    }

    pub fn begin_retiring(&self, machine: MachineId) -> Option<Retiring> {
        self.retiring
            .lock()
            .unwrap()
            .insert(machine)
            .then(|| Retiring(self.retiring.clone(), machine))
    }

    pub async fn reserved_for(&self, hub: &Hub, thread: ThreadId) -> Result<Option<Thread>> {
        let _reserving = self.ephemeral_lock.lock().await;
        hub.db().thread(thread).await
    }

    pub(crate) async fn with_temporary_lock<F, Fut, T>(&self, f: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let _held = self.ephemeral_lock.lock().await;
        f().await
    }

    pub(crate) async fn ensure_temporary_room(
        &self,
        hub: &Hub,
        p: &Project,
        adding: usize,
    ) -> Result<()> {
        let settings = hub.settings();
        let active: Vec<Machine> = hub
            .db()
            .machines()
            .await?
            .into_iter()
            .filter(counts_toward_temporary_limit)
            .collect();
        let in_project = active.iter().filter(|m| m.project == Some(p.id)).count();
        let total = active.len();
        let cap_project = settings.max_temporary_machines_per_project as usize;
        let cap_total = settings.max_temporary_machines_total as usize;
        if in_project + adding > cap_project || total + adding > cap_total {
            return Err(temporary_cap_error(
                p,
                adding,
                in_project,
                cap_project,
                total,
                cap_total,
            ));
        }
        Ok(())
    }

    async fn temporary_place(&self, hub: &Hub, p: &Project, fresh: Fresh) -> Result<Place> {
        let hours = match fresh.max_hours {
            Some(h) if !(1..=24).contains(&h) => bail!("max_hours must be between 1 and 24"),
            h => h,
        };
        let within = |hours: u32| now_ms() + i64::from(hours) * 3600 * 1000;
        if let Some(server) = fresh.server {
            let ends = hub
                .rental_ends(server)
                .await?
                .ok_or_else(|| anyhow!("that server was given back"))?;
            return Ok(Place {
                provider: SERVER_PROVIDER.into(),
                kind: server.to_string(),
                size: usual_size(None),
                disk_gb: None,
                expires_at: hours.map_or(ends, |h| within(h).min(ends)),
            });
        }
        let provider = self
            .get(&p.provider)
            .ok_or_else(|| anyhow!("unknown provider {}", p.provider))?;
        if !provider.creates_machines() {
            bail!("project {} doesn't run on cloud machines", p.name);
        }
        self.ensure_temporary_room(hub, p, 1).await?;
        Ok(Place {
            provider: p.provider.clone(),
            kind: self.kind_name(&p.provider, p.kind.as_deref()),
            size: p.size.clone(),
            disk_gb: p.disk_gb,
            expires_at: within(hours.unwrap_or(4)),
        })
    }

    pub(crate) async fn reserve_ephemeral_held(
        &self,
        hub: &Hub,
        p: &Project,
        thread: ThreadId,
        fresh: Fresh,
    ) -> Result<Machine> {
        let place = self.temporary_place(hub, p, fresh).await?;
        let m = hub
            .db()
            .insert_machine(NewMachine {
                name: format!(
                    "corra-{}-tmp-{}",
                    p.name,
                    &new_id().simple().to_string()[26..]
                ),
                provider: place.provider,
                project: Some(p.id),
                size: place.size,
                disk_gb: place.disk_gb,
                token_hash: hash_token(&new_token("cm")),
                provider_ref: None,
                status: MachineStatus::Creating,
                kind: Some(place.kind),
            })
            .await?;
        let temporary = EphemeralMachine {
            thread,
            expires_at: place.expires_at,
        };
        hub.set_ephemeral(m.id, &temporary).await?;
        hub.db().set_machine_starting(m.id, now_ms()).await?;
        hub.publish_machine(m.id).await;
        Ok(m)
    }

    pub async fn reserve_ephemeral(
        &self,
        hub: &Hub,
        p: &Project,
        thread: ThreadId,
        fresh: Fresh,
    ) -> Result<(Machine, tokio::sync::MutexGuard<'_, ()>)> {
        let guard = self.ephemeral_lock.lock().await;
        let m = self.reserve_ephemeral_held(hub, p, thread, fresh).await?;
        Ok((m, guard))
    }

    pub async fn ensure_ephemeral(
        &self,
        hub: &Arc<Hub>,
        p: &Project,
        machine: MachineId,
    ) -> Result<MachineId> {
        let up =
            || Ok((hub.runner_connected(machine) && !self.is_starting(machine)).then_some(machine));
        match self.temporary_starts.turn(machine, async { up() }).await? {
            Turn::Ready(m) => Ok(m),
            Turn::Follow(n) => {
                self.temporary_starts.follow(machine, n).await;
                up()?.ok_or_else(|| anyhow!("this thread's temporary machine didn't start"))
            }
            Turn::Lead(_leading) => {
                let Some(eph) = hub.ephemeral_info(machine).await else {
                    bail!("this thread's temporary machine is no longer available");
                };
                if !eph.live() {
                    bail!("this thread's temporary machine reached its time limit");
                }
                self.boot_or_wake(hub, Some(p), machine, "temporary ").await
            }
        }
    }

    pub async fn wake_own(&self, hub: &Arc<Hub>, p: &Project, m: &Machine) -> Result<MachineId> {
        let key = m
            .project
            .ok_or_else(|| anyhow!("{} belongs to no project, so Corra can't wake it", m.name))?;
        let up = || (hub.runner_connected(m.id) && !self.is_starting(m.id)).then_some(m.id);
        for _ in 0..3 {
            match self.project_starts.turn(key, async { Ok(up()) }).await? {
                Turn::Ready(id) => return Ok(id),
                Turn::Follow(n) => self.project_starts.follow(key, n).await,
                Turn::Lead(_leading) => {
                    return self.boot_or_wake(hub, Some(p), m.id, "").await;
                }
            }
        }
        up().ok_or_else(|| anyhow!("{} didn't wake", m.name))
    }

    fn wake_disk(&self, m: &Machine, desired: Option<u32>) -> Option<u32> {
        let usual = || {
            let limits = self.kind(&m.provider, m.kind.as_deref())?.limits?;
            Some(disk_range(&limits, &m.size)?.default_gb)
        };
        let has = m.disk_gb.or_else(|| desired.and_then(|_| usual()));
        effective_wake_disk(has, desired)
    }

    async fn at_its_projects_size(&self, hub: &Hub, m: Machine) -> Result<Machine> {
        let resizes = self.get(&m.provider).is_some_and(|p| p.resizes_on_wake());
        let Some(project) = m.project.filter(|_| resizes) else {
            return Ok(m);
        };
        let Some(owner) = hub.db().project(project).await? else {
            return Ok(m);
        };
        if m.status == MachineStatus::Creating || !self.ours(&owner, &m) {
            return Ok(m);
        }
        let kind = self.kind_name(&owner.provider, owner.kind.as_deref());
        let disk_gb = self.wake_disk(&m, owner.disk_gb);
        hub.db()
            .set_machine_kind_size(m.id, &kind, &owner.size, disk_gb)
            .await?;
        Ok(Machine {
            kind: Some(kind),
            size: owner.size,
            disk_gb,
            ..m
        })
    }

    async fn boot_or_wake(
        &self,
        hub: &Arc<Hub>,
        p: Option<&Project>,
        machine: MachineId,
        what: &str,
    ) -> Result<MachineId> {
        let gone = || anyhow!("this thread's {what}machine is no longer available");
        for _ in 0..2 {
            let m = hub.db().machine(machine).await?.ok_or_else(gone)?;
            let provider = self
                .get(&m.provider)
                .ok_or_else(|| anyhow!("unknown provider {}", m.provider))?;
            if hub.runner_connected(m.id) && !self.is_starting(m.id) {
                return Ok(m.id);
            }
            if hub.machine_gone(&m).await? {
                return Err(gone());
            }
            match m.status {
                MachineStatus::Connected | MachineStatus::Offline => {
                    if self.await_offline(hub, provider.as_ref(), p, m.id).await? {
                        return Ok(m.id);
                    }
                }
                MachineStatus::Creating | MachineStatus::Asleep | MachineStatus::Failed => {
                    let woke = m.status == MachineStatus::Asleep
                        || hub.db().machine_sleep_ref(m.id).await?.is_some();
                    let m = self.at_its_projects_size(hub, m).await?;
                    return self.start(hub, p, &m, woke, what).await;
                }
                MachineStatus::Destroyed | MachineStatus::Destroying => return Err(gone()),
            }
        }
        bail!("this thread's {what}machine stopped")
    }

    async fn await_offline(
        &self,
        hub: &Arc<Hub>,
        provider: &dyn Provider,
        p: Option<&Project>,
        m: MachineId,
    ) -> Result<bool> {
        self.starting.lock().unwrap().insert(m);
        let _starting = Starting(self.starting.clone(), m);
        let _stage = p.map(|p| ProjectStageGuard(hub.clone(), p.id));
        if let Some(p) = p {
            hub.set_project_stage(p.id, Some("Waiting for the machine to reconnect…".into()))
                .await;
        }
        let mut checked: Option<tokio::time::Instant> = None;
        let every = self.status_every();
        let poll = Duration::from_millis(250).min(every);
        loop {
            let up = hub.runner_up();
            tokio::pin!(up);
            up.as_mut().enable();
            if hub.runner_connected(m) {
                return Ok(true);
            }
            let Some(cur) = hub.db().machine(m).await? else {
                return Ok(false);
            };
            match cur.status {
                MachineStatus::Connected => {}
                MachineStatus::Offline => {
                    let quiet = now_ms() - cur.last_seen.unwrap_or(cur.created_at);
                    if checked.is_none_or(|c| c.elapsed() >= every) {
                        checked = Some(tokio::time::Instant::now());
                        let asked = crate::lifecycle::provider_gone(hub, provider, &cur);
                        let gone = tokio::select! {
                            () = up.as_mut() => continue,
                            gone = tokio::time::timeout(ASKING_FOR, asked) => gone.unwrap_or(Ok(false))?,
                        };
                        let still = hub
                            .db()
                            .machine(m)
                            .await?
                            .is_some_and(|x| x.status == MachineStatus::Offline);
                        if (gone || quiet >= crate::lifecycle::DEAD_AFTER_MS)
                            && still
                            && !hub.runner_connected(m)
                        {
                            tracing::warn!(machine = %cur.name, "a machine a message waited for was lost");
                            if crate::lifecycle::lost(hub, &cur).await {
                                return Ok(false);
                            }
                        }
                    }
                }
                _ => return Ok(false),
            }
            let _ = tokio::time::timeout(poll, up).await;
        }
    }
}

pub async fn hub_tag(hub: &Hub) -> Result<String> {
    let id = hub_id(hub).await?;
    Ok(id[id.len().saturating_sub(8)..].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_project_name_keeps_the_machines_own_ending() {
        let long = format!("corra-{}-a1b2c3", "p".repeat(80));
        let short = dns_name(&long, 63);
        assert_eq!(short.len(), 63);
        assert!(short.ends_with("-a1b2c3"), "{short}");
        let edge = format!("corra-{}-x-a1b2c3", "p".repeat(49));
        let short = dns_name(&edge, 63);
        assert!(
            !short.contains("--") && short.ends_with("-a1b2c3"),
            "{short}"
        );
    }
}
