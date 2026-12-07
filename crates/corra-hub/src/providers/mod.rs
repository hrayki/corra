pub mod daytona;
pub mod e2b;
mod existing;
pub mod http;
mod modal;
pub mod sprites;

pub use modal::create_request as modal_create_request;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use corra_proto::*;

use crate::db::NewMachine;
use crate::hub::{EphemeralMachine, Hub, hash_token, new_token};

pub const BASE_DOCKERFILE: &str = include_str!("../../../../machines/base.Dockerfile");

pub struct CreateRequest {
    pub name: String,
    pub machine: MachineId,
    pub kind: String,
    pub size: Size,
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
}

pub struct Kind {
    pub name: &'static str,
    pub label: &'static str,
    pub about: &'static str,
    pub sizes: &'static [(u32, u32)],
    pub limits: Option<Limits>,
    pub sleeps: &'static str,
    pub max_hours: Option<u32>,
    pub kvm: bool,
}

impl From<Kind> for KindInfo {
    fn from(k: Kind) -> KindInfo {
        KindInfo {
            name: k.name.into(),
            label: k.label.into(),
            about: k.about.into(),
            sizes: k
                .sizes
                .iter()
                .map(|&(cpu, memory_gb)| SizeChoice { cpu, memory_gb })
                .collect(),
            limits: k.limits.map(|l| SizeLimits {
                cpus: l.cpus.to_vec(),
                memory_gb: l.memory_gb.to_vec(),
            }),
            sleeps: k.sleeps.into(),
            max_hours: k.max_hours,
            kvm: k.kvm,
        }
    }
}

pub fn fit(sizes: &[SizeChoice], want: &str) -> String {
    let w = Size::parse(want);
    let pick = sizes
        .iter()
        .find(|s| s.cpu >= w.cpu && s.memory_gb >= w.memory_gb)
        .or(sizes.last());
    match pick {
        Some(s) => format!("{}x{}", s.cpu, s.memory_gb),
        None => want.to_string(),
    }
}

pub fn fit_limits(limits: &SizeLimits, want: &str) -> String {
    let w = Size::parse(want);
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

pub fn check_limits(limits: &SizeLimits, size: &str) -> Result<()> {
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

pub fn hub_id(hub: &Hub) -> String {
    if let Ok(Some(id)) = hub.db.kv_get("hub_id") {
        return id;
    }
    let id = new_id().simple().to_string();
    let _ = hub.db.kv_set("hub_id", &id);
    id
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

#[async_trait]
pub trait Provider: Send + Sync {
    fn name(&self) -> &'static str;
    fn describe(&self) -> Description;
    fn creates_machines(&self) -> bool;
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
    async fn destroy(&self, _hub: &Hub, _provider_ref: &str) -> Result<()> {
        Ok(())
    }
    async fn status(&self, _hub: &Hub, _provider_ref: &str) -> Result<ProviderStatus> {
        Ok(ProviderStatus::Running)
    }
}

pub struct Providers {
    by_name: RwLock<HashMap<&'static str, Arc<dyn Provider>>>,
    starting: Arc<Mutex<HashSet<MachineId>>>,
    ephemeral_lock: Mutex<()>,
    ephemeral_starting: Mutex<HashMap<MachineId, Arc<tokio::sync::Notify>>>,
    status_every_ms: AtomicU64,
    pub hub_url: String,
}

struct Starting(Arc<Mutex<HashSet<MachineId>>>, MachineId);

impl Drop for Starting {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(&self.1);
    }
}

pub fn starting_key(m: MachineId) -> String {
    format!("starting_since:{m}")
}

const RUNNER_WAIT: Duration = Duration::from_secs(300);
const STATUS_EVERY: Duration = Duration::from_secs(5);
const STOPPED_GRACE: Duration = Duration::from_secs(60);

pub async fn await_runner(
    hub: &Hub,
    provider: &dyn Provider,
    machine: MachineId,
    r: &str,
) -> std::result::Result<(), &'static str> {
    let began = tokio::time::Instant::now();
    let mut checked = began;
    let every = hub.providers.status_every();
    let poll = Duration::from_millis(250).min(every);
    loop {
        let up = hub.runner_up.notified();
        tokio::pin!(up);
        up.as_mut().enable();
        if hub.runner_connected(machine) {
            return Ok(());
        }
        if began.elapsed() >= RUNNER_WAIT {
            return Err("the machine didn't connect within 5 minutes");
        }
        if checked.elapsed() >= every {
            checked = tokio::time::Instant::now();
            match provider.status(hub, r).await {
                Ok(ProviderStatus::Gone) => {
                    return Err("the machine stopped before its runner connected");
                }
                Ok(ProviderStatus::Stopped) if began.elapsed() >= STOPPED_GRACE => {
                    return Err("the machine stopped before its runner connected");
                }
                _ => {}
            }
        }
        let _ = tokio::time::timeout(poll, up).await;
    }
}

pub fn boot_command() -> Vec<String> {
    vec![
        "bash".into(),
        "-c".into(),
        "set -e; curl -fsSL --retry 5 --retry-all-errors -H \"Authorization: Bearer $CORRA_TOKEN\" \"$CORRA_HUB/dist/runner\" -o /usr/local/bin/corra-runner; chmod +x /usr/local/bin/corra-runner; exec /usr/local/bin/corra-runner".into(),
    ]
}

pub const RUNNER_ONCE_SCRIPT: &str = "set -e; b=\"$HOME/.local/bin\"; if pgrep -f \"^$b/corra-runner\" >/dev/null 2>&1; then exit 0; fi; mkdir -p \"$b\"; curl -fsSL --retry 5 --retry-all-errors -H \"Authorization: Bearer $CORRA_TOKEN\" \"$CORRA_HUB/dist/runner\" -o \"$b/corra-runner.new\"; chmod +x \"$b/corra-runner.new\"; mv -f \"$b/corra-runner.new\" \"$b/corra-runner\"; export PATH=\"$b:$PATH\"; exec \"$b/corra-runner\"";

pub const SANDBOX_ENV: &[(&str, &str)] = &[("IS_SANDBOX", "1"), ("DISABLE_AUTOUPDATER", "1")];

pub fn with_sandbox_env(env: &[(String, String)]) -> Vec<(String, String)> {
    SANDBOX_ENV
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .chain(env.iter().cloned())
        .collect()
}

pub fn runner_label(hub: &Hub) -> String {
    format!("corra-hub-{}", hub_tag(hub))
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

struct ProjectStageGuard(Arc<Hub>, ProjectId);

impl Drop for ProjectStageGuard {
    fn drop(&mut self) {
        self.0.set_project_stage(self.1, None);
    }
}

impl Providers {
    pub fn new(hub_url: String) -> Self {
        let mut by_name: HashMap<&'static str, Arc<dyn Provider>> = HashMap::new();
        let all: Vec<Arc<dyn Provider>> = vec![
            Arc::new(existing::Existing),
            Arc::new(modal::Modal::new()),
            Arc::new(sprites::Sprites::new()),
            Arc::new(daytona::Daytona::new()),
            Arc::new(e2b::E2b::new()),
        ];
        for p in all {
            by_name.insert(p.name(), p);
        }
        Providers {
            by_name: RwLock::new(by_name),
            starting: Arc::default(),
            ephemeral_lock: Mutex::new(()),
            ephemeral_starting: Mutex::new(HashMap::new()),
            status_every_ms: AtomicU64::new(STATUS_EVERY.as_millis() as u64),
            hub_url,
        }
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

    pub fn is_starting(&self, m: MachineId) -> bool {
        self.starting.lock().unwrap().contains(&m)
    }

    pub fn names(&self) -> Vec<&'static str> {
        let mut v: Vec<_> = self.by_name.read().unwrap().keys().copied().collect();
        v.sort();
        v
    }

    pub fn default_name(&self) -> &'static str {
        "existing"
    }

    pub fn check_credential(&self, name: &str, value: &str) -> Result<()> {
        for p in self.by_name.read().unwrap().values() {
            for c in p.describe().credentials {
                if c.name == name
                    && let Some(check) = c.check
                {
                    check(value.trim()).map_err(|e| anyhow!("{name}: {e}"))?;
                }
            }
        }
        Ok(())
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

    pub fn info(&self, hub: &Hub) -> Vec<ProviderInfo> {
        let has = |k: &str| hub.secrets.get(k).ok().flatten().is_some();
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
                    ProviderInfo {
                        name: p.name().into(),
                        label: d.label.into(),
                        about: d.about.into(),
                        creates_machines: p.creates_machines(),
                        connected: credentials.iter().all(|c| c.set || c.optional),
                        credentials,
                        kinds: d.kinds,
                        keys_url: d.keys_url.map(String::from),
                        sleep_keeps_machine: p.sleep_keeps_machine(),
                    }
                })
            })
            .collect()
    }

    fn ready(&self, hub: &Hub, p: &Project) -> Result<Option<MachineId>> {
        let up = |m: MachineId| hub.runner_connected(m) && !self.is_starting(m);
        if let Some(m) = p.default_machine
            && up(m)
        {
            return Ok(Some(m));
        }
        Ok(hub
            .db
            .machines()?
            .into_iter()
            .find(|m| m.project == Some(p.id) && !hub.is_ephemeral(m.id) && up(m.id))
            .map(|m| m.id))
    }

    pub async fn start_for_project(&self, hub: &Arc<Hub>, p: &Project) -> Result<MachineId> {
        let starting = {
            let mut s = hub.starting.lock().unwrap();
            if let Some(m) = self.ready(hub, p)? {
                return Ok(m);
            }
            match s.get(&p.id) {
                Some(n) => Some(n.clone()),
                None => {
                    let n = Arc::new(tokio::sync::Notify::new());
                    s.insert(p.id, n);
                    None
                }
            }
        };
        if let Some(n) = starting {
            let started = n.notified();
            tokio::pin!(started);
            started.as_mut().enable();
            let still = hub
                .starting
                .lock()
                .unwrap()
                .get(&p.id)
                .is_some_and(|x| Arc::ptr_eq(x, &n));
            if still {
                let _ = tokio::time::timeout(Duration::from_secs(900), started).await;
            }
            return self
                .ready(hub, p)?
                .ok_or_else(|| anyhow!("the project's machine didn't start"));
        }
        let result = self.wake_or_create(hub, p).await;
        if let Some(n) = hub.starting.lock().unwrap().remove(&p.id) {
            n.notify_waiters();
        }
        result
    }

    pub fn machine_env(&self, hub: &Hub, machine: MachineId) -> Result<Vec<(String, String)>> {
        let token = match hub.secrets.get(&format!("machine_token.{machine}"))? {
            Some(t) => t,
            None => {
                let t = new_token("cm");
                hub.db.set_machine_token(machine, &hash_token(&t))?;
                hub.secrets.set(&format!("machine_token.{machine}"), &t)?;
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
        let disk = self.disk_kind(&p.provider, p.kind.as_deref());
        let ours = |m: &Machine| {
            m.project == Some(p.id)
                && !hub.is_ephemeral(m.id)
                && m.provider == p.provider
                && self.disk_kind(&m.provider, m.kind.as_deref()) == disk
        };
        if let Some(m) = hub.db.machines()?.into_iter().find(|m| {
            ours(m) && matches!(m.status, MachineStatus::Offline | MachineStatus::Connected)
        }) && self.await_offline(hub, provider.as_ref(), p, m.id).await?
        {
            return Ok(m.id);
        }
        let asleep = hub
            .db
            .machines()?
            .into_iter()
            .find(|m| ours(m) && m.status == MachineStatus::Asleep);
        let (m, woke) = match asleep {
            Some(m) => (m, true),
            None => {
                let m = hub.db.insert_machine(NewMachine {
                    name: format!("corra-{}-{}", p.name, &new_id().simple().to_string()[26..]),
                    provider: p.provider.clone(),
                    project: Some(p.id),
                    size: p.size.clone(),
                    token_hash: hash_token(&new_token("cm")),
                    provider_ref: None,
                    status: MachineStatus::Creating,
                    kind: Some(kind.clone()),
                })?;
                (m, false)
            }
        };
        self.starting.lock().unwrap().insert(m.id);
        let _starting = Starting(self.starting.clone(), m.id);
        let _stage = ProjectStageGuard(hub.clone(), p.id);
        let label = provider.describe().label;
        hub.set_project_stage(
            p.id,
            Some(if woke {
                format!("Waking {label} machine…")
            } else {
                format!("Starting {label} machine…")
            }),
        );
        hub.db.kv_set(&starting_key(m.id), &now_ms().to_string())?;
        if woke {
            hub.db.set_machine_kind_size(m.id, &kind, &p.size)?;
        }
        hub.db.set_machine_status(m.id, MachineStatus::Creating)?;
        hub.publish_machine(m.id);
        let req = CreateRequest {
            name: m.name.clone(),
            machine: m.id,
            kind,
            size: Size::parse(&p.size),
            env: self.machine_env(hub, m.id)?,
        };
        let started = match (woke, hub.db.machine_sleep_ref(m.id)?) {
            (true, Some(sleep_ref)) => provider.wake(hub, &sleep_ref, req).await,
            _ => provider.create(hub, req).await,
        };
        let r = match started {
            Ok(r) => r,
            Err(e) => {
                hub.db.set_machine_status(
                    m.id,
                    if woke {
                        MachineStatus::Asleep
                    } else {
                        MachineStatus::Failed
                    },
                )?;
                hub.publish_machine(m.id);
                return Err(e);
            }
        };
        hub.db.set_machine_provider_ref(m.id, &r)?;
        hub.db
            .kv_set(&format!("awake_since:{}", m.id), &now_ms().to_string())?;
        hub.set_project_stage(p.id, Some("Waiting for runner…".into()));
        let kit = hub.clone();
        tokio::spawn(async move {
            let _ = crate::kit::current(&kit).await;
        });
        if let Err(failure) = await_runner(hub, provider.as_ref(), m.id, &r).await {
            hub.db.set_machine_status(m.id, MachineStatus::Failed)?;
            hub.publish_machine(m.id);
            let _ = provider.destroy(hub, &r).await;
            bail!(failure);
        }
        crate::kit::prepare(hub, p, m.id).await?;
        Ok(m.id)
    }

    pub fn reserve_ephemeral(
        &self,
        hub: &Hub,
        p: &Project,
        thread: ThreadId,
        max_hours: Option<u32>,
    ) -> Result<Machine> {
        let provider = self
            .get(&p.provider)
            .ok_or_else(|| anyhow!("unknown provider {}", p.provider))?;
        if !provider.creates_machines() {
            bail!("project {} doesn't run on cloud machines", p.name);
        }
        let hours = max_hours.unwrap_or(4);
        if !(1..=24).contains(&hours) {
            bail!("max_hours must be between 1 and 24");
        }
        let kind = self.kind_name(&p.provider, p.kind.as_deref());
        let (cap_project, cap_total) = Hub::ephemeral_caps();
        let _guard = self.ephemeral_lock.lock().unwrap();
        let active: Vec<Machine> = hub
            .db
            .machines()?
            .into_iter()
            .filter(|m| {
                hub.is_ephemeral(m.id)
                    && !matches!(
                        m.status,
                        MachineStatus::Destroyed
                            | MachineStatus::Destroying
                            | MachineStatus::Failed
                    )
            })
            .collect();
        let in_project = active.iter().filter(|m| m.project == Some(p.id)).count();
        if in_project >= cap_project {
            bail!(
                "project {} already has {in_project} temporary machines (limit {cap_project}); settle or delete one first",
                p.name
            );
        }
        if active.len() >= cap_total {
            bail!(
                "corra already has {} temporary machines running (limit {cap_total}); settle or delete one first",
                active.len()
            );
        }
        let m = hub.db.insert_machine(NewMachine {
            name: format!(
                "corra-{}-tmp-{}",
                p.name,
                &new_id().simple().to_string()[26..]
            ),
            provider: p.provider.clone(),
            project: Some(p.id),
            size: p.size.clone(),
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Creating,
            kind: Some(kind),
        })?;
        let now = now_ms();
        hub.set_ephemeral(
            m.id,
            &EphemeralMachine {
                thread,
                expires_at: now + i64::from(hours) * 3600 * 1000,
            },
        )?;
        hub.db.kv_set(&starting_key(m.id), &now.to_string())?;
        hub.publish_machine(m.id);
        Ok(m)
    }

    pub async fn ensure_ephemeral(
        &self,
        hub: &Arc<Hub>,
        p: &Project,
        machine: MachineId,
    ) -> Result<MachineId> {
        let waiting = {
            let mut s = self.ephemeral_starting.lock().unwrap();
            if hub.runner_connected(machine) && !self.is_starting(machine) {
                return Ok(machine);
            }
            match s.get(&machine) {
                Some(n) => Some(n.clone()),
                None => {
                    let n = Arc::new(tokio::sync::Notify::new());
                    s.insert(machine, n);
                    None
                }
            }
        };
        if let Some(n) = waiting {
            let done = n.notified();
            tokio::pin!(done);
            done.as_mut().enable();
            let still = self
                .ephemeral_starting
                .lock()
                .unwrap()
                .get(&machine)
                .is_some_and(|x| Arc::ptr_eq(x, &n));
            if still {
                let _ = tokio::time::timeout(Duration::from_secs(900), done).await;
            }
            if hub.runner_connected(machine) && !self.is_starting(machine) {
                return Ok(machine);
            }
            bail!("this thread's temporary machine didn't start");
        }
        let result = self.boot_or_wake_ephemeral(hub, p, machine).await;
        if let Some(n) = self.ephemeral_starting.lock().unwrap().remove(&machine) {
            n.notify_waiters();
        }
        result
    }

    async fn boot_or_wake_ephemeral(
        &self,
        hub: &Arc<Hub>,
        p: &Project,
        machine: MachineId,
    ) -> Result<MachineId> {
        let Some(eph) = hub.ephemeral_info(machine) else {
            bail!("this thread's temporary machine is no longer available");
        };
        if eph.expires_at <= now_ms() {
            bail!("this thread's temporary machine reached its time limit");
        }
        let m = hub
            .db
            .machine(machine)?
            .ok_or_else(|| anyhow!("this thread's temporary machine is no longer available"))?;
        let provider = self
            .get(&m.provider)
            .ok_or_else(|| anyhow!("unknown provider {}", m.provider))?;
        if hub.runner_connected(m.id) && !self.is_starting(m.id) {
            return Ok(m.id);
        }
        match m.status {
            MachineStatus::Connected => Ok(m.id),
            MachineStatus::Offline => {
                if self.await_offline(hub, provider.as_ref(), p, m.id).await? {
                    Ok(m.id)
                } else {
                    bail!("this thread's temporary machine stopped")
                }
            }
            MachineStatus::Creating | MachineStatus::Asleep => {
                let woke = m.status == MachineStatus::Asleep;
                let kind = self.kind_name(&m.provider, m.kind.as_deref());
                self.starting.lock().unwrap().insert(m.id);
                let _starting = Starting(self.starting.clone(), m.id);
                let _stage = ProjectStageGuard(hub.clone(), p.id);
                let label = provider.describe().label;
                hub.set_project_stage(
                    p.id,
                    Some(if woke {
                        format!("Waking temporary {label} machine…")
                    } else {
                        format!("Starting temporary {label} machine…")
                    }),
                );
                hub.db.kv_set(&starting_key(m.id), &now_ms().to_string())?;
                hub.db.set_machine_status(m.id, MachineStatus::Creating)?;
                hub.publish_machine(m.id);
                let req = CreateRequest {
                    name: m.name.clone(),
                    machine: m.id,
                    kind,
                    size: Size::parse(&m.size),
                    env: self.machine_env(hub, m.id)?,
                };
                let started = match (woke, hub.db.machine_sleep_ref(m.id)?) {
                    (true, Some(sleep_ref)) => provider.wake(hub, &sleep_ref, req).await,
                    _ => provider.create(hub, req).await,
                };
                let r = match started {
                    Ok(r) => r,
                    Err(e) => {
                        hub.db.set_machine_status(
                            m.id,
                            if woke {
                                MachineStatus::Asleep
                            } else {
                                MachineStatus::Failed
                            },
                        )?;
                        hub.publish_machine(m.id);
                        return Err(e);
                    }
                };
                hub.db.set_machine_provider_ref(m.id, &r)?;
                hub.db
                    .kv_set(&format!("awake_since:{}", m.id), &now_ms().to_string())?;
                hub.set_project_stage(p.id, Some("Waiting for runner…".into()));
                let kit = hub.clone();
                tokio::spawn(async move {
                    let _ = crate::kit::current(&kit).await;
                });
                if let Err(failure) = await_runner(hub, provider.as_ref(), m.id, &r).await {
                    hub.db.set_machine_status(m.id, MachineStatus::Failed)?;
                    hub.publish_machine(m.id);
                    let _ = provider.destroy(hub, &r).await;
                    bail!(failure);
                }
                crate::kit::prepare(hub, p, m.id).await?;
                Ok(m.id)
            }
            MachineStatus::Destroyed | MachineStatus::Destroying | MachineStatus::Failed => {
                bail!("this thread's temporary machine is no longer available")
            }
        }
    }

    async fn await_offline(
        &self,
        hub: &Arc<Hub>,
        provider: &dyn Provider,
        p: &Project,
        m: MachineId,
    ) -> Result<bool> {
        self.starting.lock().unwrap().insert(m);
        let _starting = Starting(self.starting.clone(), m);
        let _stage = ProjectStageGuard(hub.clone(), p.id);
        hub.set_project_stage(p.id, Some("Waiting for the machine to reconnect…".into()));
        let mut checked: Option<tokio::time::Instant> = None;
        let every = self.status_every();
        let poll = Duration::from_millis(250).min(every);
        loop {
            let up = hub.runner_up.notified();
            tokio::pin!(up);
            up.as_mut().enable();
            if hub.runner_connected(m) {
                return Ok(true);
            }
            let Some(cur) = hub.db.machine(m)? else {
                return Ok(false);
            };
            match cur.status {
                MachineStatus::Connected => {}
                MachineStatus::Offline => {
                    let quiet = now_ms() - cur.last_seen.unwrap_or(cur.created_at);
                    let overdue = quiet >= crate::lifecycle::LOST_AFTER_MS;
                    if overdue || checked.is_none_or(|c| c.elapsed() >= every) {
                        checked = Some(tokio::time::Instant::now());
                        let gone = crate::lifecycle::provider_gone(hub, provider, &cur).await?;
                        let still = hub
                            .db
                            .machine(m)?
                            .is_some_and(|x| x.status == MachineStatus::Offline);
                        if (gone || quiet >= crate::lifecycle::DEAD_AFTER_MS)
                            && still
                            && !hub.runner_connected(m)
                        {
                            tracing::warn!(machine = %cur.name, "a machine a message waited for was lost");
                            crate::lifecycle::lost(hub, &cur).await;
                            return Ok(false);
                        }
                    }
                }
                _ => return Ok(false),
            }
            let _ = tokio::time::timeout(poll, up).await;
        }
    }

    pub async fn destroy_machine(&self, hub: &Hub, id: MachineId) -> Result<()> {
        let m = hub
            .db
            .machine(id)?
            .ok_or_else(|| anyhow!("no such machine"))?;
        let Some(provider) = self.get(&m.provider) else {
            hub.clear_ephemeral(id);
            hub.db.set_machine_status(id, MachineStatus::Destroyed)?;
            hub.publish_machine(id);
            return Ok(());
        };
        if !provider.creates_machines() {
            bail!(
                "{} is an existing machine; corra doesn't destroy those",
                m.name
            );
        }
        hub.db.set_machine_status(id, MachineStatus::Destroying)?;
        hub.publish_machine(id);
        if let Some(r) = hub.db.machine_provider_ref(id)?
            && m.status != MachineStatus::Asleep
        {
            provider.destroy(hub, &r).await?;
        }
        if let Some(s) = hub.db.machine_sleep_ref(id)? {
            let _ = provider.forget(hub, &s).await;
            let _ = hub.db.set_machine_sleep_ref(id, None);
        }
        hub.clear_ephemeral(id);
        hub.db.set_machine_status(id, MachineStatus::Destroyed)?;
        hub.publish_machine(id);
        Ok(())
    }
}

pub fn hub_tag(hub: &Hub) -> String {
    let id = hub_id(hub);
    id[id.len().saturating_sub(8)..].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_names_become_names_clouds_accept() {
        assert_eq!(
            dns_name("corra-My_App.web-a1b2c3", 63),
            "corra-my-app-web-a1b2c3"
        );
        assert_eq!(dns_name("corra--x__-a1b2c3-", 63), "corra-x-a1b2c3");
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
