pub mod access;
mod accounts;
mod approvals;
mod blobs;
pub mod browse;
mod choices;
mod doing;
mod env;
pub mod machine_log;
mod moving;
mod news;
pub(crate) mod notes;
mod projects;
pub mod rentals;
mod requests;
mod runner;
mod search;
mod servers;
mod sessions;
mod switch;
pub mod threads;
mod updates;
mod waits;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use axum::http::HeaderMap;
use corra_core::ChangeKind;
use corra_core::clock::Hlc;
use corra_proto::app::HubToApp;
use corra_proto::runner::{CopiedEvent, CopyChange, CopyItem, HubMsg};
use corra_proto::*;
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, watch};

pub use approvals::Approval;
pub use blobs::{IMAGE_BLOB_BYTES, Refused};
pub use corra_core::ThreadChange;
pub use env::{EnvChange, env_named, no_env};
pub use projects::MAX_PROJECT_ICON_BYTES;
pub(crate) use projects::check_project_icon;
pub use requests::{CallRef, CallRoute, PushAnswer, RequestId, Waiter};
pub use runner::LocalThreadSync;
pub(crate) use runner::tell;
pub(crate) use runner::{KNOCK_ANSWERED_WITHIN, Knock};
pub(crate) use threads::Landing;
pub use threads::{Approved, Cwd, Delivery, Fresh, NewThread, Press};

use crate::db::{Db, MachineAuth};
use crate::providers::Providers;
use corra_core::Readable;

pub enum Outbound {
    All(HubToApp),
    Notice(HubToApp),
    Thread(ThreadId, HubToApp),
    PhonePanels(HubToApp),
    Session(String, HubToApp),
    SignedOut(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MachinePrefs {
    pub use_hub_logins: bool,
    pub apply_setup: bool,
}

#[derive(Clone)]
pub struct MachinePairingCode {
    pub name: Option<String>,
    pub created: Instant,
}

const STATUS_EVERY: Duration = Duration::from_millis(250);

#[derive(Default)]
struct StatusPace {
    last: Option<tokio::time::Instant>,
    waits: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Background {
    pub agents: u32,
    pub commands: u32,
    pub since: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EphemeralMachine {
    pub thread: ThreadId,
    pub expires_at: i64,
}

impl EphemeralMachine {
    pub fn live(&self) -> bool {
        self.expires_at > now_ms()
    }
}

const APP_IN_USE_MS: i64 = 10 * 60 * 1000;

#[derive(Default)]
struct PhonePanels {
    clients: HashSet<u64>,
    direct: usize,
}

type SetupLocks = Mutex<HashMap<(MachineId, ProjectId), Arc<tokio::sync::Mutex<()>>>>;

pub struct Hub {
    data: std::path::PathBuf,
    db: Db,
    store: crate::blobs::Store,
    session_locks: Mutex<HashMap<ThreadId, Arc<tokio::sync::Mutex<()>>>>,
    readying: Mutex<HashMap<ThreadId, Arc<tokio::sync::Mutex<()>>>>,
    setup_locks: SetupLocks,
    move_room: Arc<tokio::sync::Semaphore>,
    shrink_tries: crate::shrink::Tries,
    hurried: Arc<moving::Hurried>,
    sending: blobs::Sending,
    old_part: tokio::sync::Mutex<()>,
    host: corra_host::Host,
    transfers: corra_host::Transfers,
    app_used: std::sync::atomic::AtomicI64,
    unsaved: runner::Unsaved,
    runners: Mutex<HashMap<MachineId, runner::RunnerConn>>,
    doors: Mutex<HashMap<u64, mpsc::UnboundedSender<Knock>>>,
    connecting: tokio::sync::Mutex<()>,
    changes_lock: tokio::sync::Mutex<()>,
    changes_seen: Mutex<Option<i64>>,
    github_out: tokio::sync::Mutex<()>,
    github_due: std::sync::atomic::AtomicBool,
    apps: broadcast::Sender<Arc<Outbound>>,
    publishing: tokio::sync::Mutex<()>,
    providers: Providers,
    secrets: crate::secrets::Secrets,
    http: reqwest::Client,
    git_http: reqwest::Client,
    provider_http: reqwest::Client,
    live_status: Mutex<HashMap<ThreadId, serde_json::Map<String, Value>>>,
    status_paces: Mutex<HashMap<ThreadId, StatusPace>>,
    status_locks: Mutex<HashMap<ThreadId, Arc<tokio::sync::Mutex<()>>>>,
    working: Mutex<HashMap<ThreadId, Background>>,
    doing: doing::Doing,
    requests: requests::Requests,
    quiet_turns: Mutex<HashMap<ThreadId, Instant>>,
    context_seen: Mutex<HashMap<ThreadId, (u64, i64)>>,
    left_context: Mutex<HashMap<(ThreadId, AgentKind), Value>>,
    compacting: Mutex<HashSet<ThreadId>>,
    runner_up: tokio::sync::Notify,
    activity: Mutex<HashMap<MachineId, i64>>,
    compact_woke: Mutex<HashSet<MachineId>>,
    sleeping: Mutex<HashSet<MachineId>>,
    slept: tokio::sync::Notify,
    phone_generation: watch::Sender<u64>,
    asked_choices: Mutex<HashMap<String, Instant>>,
    phone_panels: Mutex<PhonePanels>,
    pub(crate) phone_error: Mutex<Option<String>>,
    watching: Mutex<HashMap<ThreadId, usize>>,
    updates: updates::Updates,
    outsiders: crate::import::Outsiders,
    quiet_stops: Mutex<HashMap<ThreadId, Instant>>,
    delivering: Mutex<HashMap<ThreadId, usize>>,
    draining_for_turn: Mutex<HashMap<ThreadId, bool>>,
    stopping: Mutex<HashMap<ThreadId, threads::Pressed>>,
    unhanded: Mutex<HashMap<String, ThreadId>>,
    handed: Mutex<HashMap<String, u64>>,
    moved_on: tokio::sync::Notify,
    sends: Mutex<HashMap<ThreadId, Arc<tokio::sync::Mutex<()>>>>,
    presence: Mutex<HashMap<u64, Instant>>,
    devices: Mutex<HashMap<u64, crate::notify::Device>>,
    github_api: Mutex<String>,
    pub github_auth: crate::github_auth::GithubAuth,
    chatgpt: Arc<crate::chatgpt::ChatgptAuth>,
    server_links: servers::ServerLinks,
    account_sign_ins: Mutex<HashMap<String, Arc<crate::chatgpt::ChatgptAuth>>>,
    exa: crate::exa::Exa,
    usage: crate::usage::UsageTracker,
    pr_cache: crate::github::PrCache,
    github_answers: crate::github::Answers,
    base_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    project_stages: Mutex<HashMap<ProjectId, String>>,
    project_icons: tokio::sync::Mutex<()>,
    machine_log: machine_log::MachineLogs,
    dictation: Mutex<Arc<crate::dictation::Dictation>>,
    downloads: crate::downloads::Downloads,
    uploads: crate::uploads::Uploads,
    machine_pairing: Mutex<HashMap<String, MachinePairingCode>>,
    shutdown: watch::Sender<bool>,
    removed: watch::Sender<u64>,
    me: Weak<Hub>,
    next_id: AtomicU64,
}

pub type HubRef = Arc<Hub>;

#[derive(Debug, Clone, PartialEq)]
pub struct AgentCredentials {
    pub token: String,
    pub account_id: Option<String>,
    pub plan_type: Option<String>,
}

#[derive(Default)]
pub struct NewProject {
    pub name: String,
    pub repos: Vec<String>,
    pub machine: Option<MachineId>,
    pub computer: bool,
    pub path: Option<String>,
    pub provider: Option<String>,
    pub kind: Option<String>,
    pub size: Option<String>,
    pub disk_gb: Option<u32>,
    pub rules: String,
    pub script: String,
    pub env: Vec<String>,
    pub permission_mode: Option<String>,
    pub allow_main: bool,
    pub trusted: bool,
}

#[derive(Default)]
pub struct ProjectChange {
    pub name: Option<String>,
    pub repos: Option<Vec<Repo>>,
    pub default_machine: Option<MachineId>,
    pub provider: Option<String>,
    pub kind: Option<String>,
    pub size: Option<String>,
    pub disk_gb: Option<u32>,
    pub settings: Option<AgentSettings>,
    pub rules: Option<String>,
    pub script: Option<String>,
    pub env: Option<EnvChange>,
    pub by_agent_on: Option<MachineId>,
    pub allow_main: Option<bool>,
    pub trusted: Option<bool>,
}

fn chatgpt_auth(apps: broadcast::Sender<Arc<Outbound>>) -> Arc<crate::chatgpt::ChatgptAuth> {
    Arc::new(crate::chatgpt::ChatgptAuth::new(move |auth| {
        if apps
            .send(Arc::new(Outbound::All(HubToApp::ChatgptAuth { auth })))
            .is_err()
        {
            tracing::trace!("no app is listening for the ChatGPT sign-in");
        }
    }))
}

impl Hub {
    pub fn new(
        db: Db,
        providers: Providers,
        secrets: crate::secrets::Secrets,
        data: std::path::PathBuf,
        store: crate::blobs::Store,
    ) -> HubRef {
        Hub::for_host(
            corra_host::Host::read(),
            db,
            providers,
            secrets,
            data,
            store,
        )
    }

    pub(crate) fn for_host(
        host: corra_host::Host,
        db: Db,
        providers: Providers,
        secrets: crate::secrets::Secrets,
        data: std::path::PathBuf,
        store: crate::blobs::Store,
    ) -> HubRef {
        let (apps, _) = broadcast::channel(4096);
        let (shutdown, _) = watch::channel(false);
        let (removed, _) = watch::channel(0);
        Arc::new_cyclic(|me| Hub {
            me: me.clone(),
            quiet_stops: Mutex::new(HashMap::new()),
            connecting: tokio::sync::Mutex::new(()),
            changes_lock: tokio::sync::Mutex::new(()),
            changes_seen: Mutex::new(None),
            github_out: tokio::sync::Mutex::new(()),
            github_due: std::sync::atomic::AtomicBool::new(false),
            delivering: Mutex::new(HashMap::new()),
            draining_for_turn: Mutex::default(),
            stopping: Mutex::new(HashMap::new()),
            unhanded: Mutex::new(HashMap::new()),
            handed: Mutex::default(),
            moved_on: tokio::sync::Notify::new(),
            sends: Mutex::default(),
            presence: Mutex::new(HashMap::new()),
            devices: Mutex::new(HashMap::new()),
            github_api: Mutex::new("https://api.github.com".into()),
            github_auth: crate::github_auth::GithubAuth::default(),
            chatgpt: chatgpt_auth(apps.clone()),
            server_links: servers::ServerLinks::default(),
            account_sign_ins: Mutex::default(),
            exa: crate::exa::Exa::default(),
            usage: crate::usage::UsageTracker::default(),
            pr_cache: crate::github::PrCache::default(),
            github_answers: crate::github::Answers::default(),
            base_locks: Mutex::default(),
            project_stages: Mutex::new(HashMap::new()),
            project_icons: tokio::sync::Mutex::new(()),
            machine_log: machine_log::MachineLogs::default(),
            dictation: Mutex::new(Arc::new(crate::dictation::Dictation::new(&data, host))),
            downloads: crate::downloads::Downloads::default(),
            uploads: crate::uploads::Uploads::default(),
            machine_pairing: Mutex::new(HashMap::new()),
            shutdown,
            removed,
            data,
            db,
            store,
            session_locks: Mutex::new(HashMap::new()),
            readying: Mutex::new(HashMap::new()),
            setup_locks: Mutex::new(HashMap::new()),
            move_room: Arc::new(tokio::sync::Semaphore::new((host.budget() >> 10) as usize)),
            shrink_tries: Default::default(),
            hurried: Arc::default(),
            sending: blobs::Sending::default(),
            old_part: tokio::sync::Mutex::new(()),
            host,
            transfers: corra_host::Transfers::for_host(host),
            app_used: std::sync::atomic::AtomicI64::new(0),
            unsaved: runner::Unsaved::default(),
            runners: Mutex::new(HashMap::new()),
            doors: Mutex::new(HashMap::new()),
            apps,
            publishing: tokio::sync::Mutex::new(()),
            providers,
            secrets,
            http: reqwest::Client::builder()
                .connect_timeout(crate::providers::http::CONNECTS_WITHIN)
                .timeout(Duration::from_secs(600))
                .build()
                .expect("http client"),
            git_http: reqwest::Client::builder()
                .connect_timeout(crate::providers::http::CONNECTS_WITHIN)
                .build()
                .expect("git http client"),
            provider_http: reqwest::Client::builder()
                .connect_timeout(crate::providers::http::CONNECTS_WITHIN)
                .timeout(Duration::from_secs(600))
                .redirect(reqwest::redirect::Policy::custom(|attempt| {
                    if attempt.previous().len() >= 10 {
                        return attempt.stop();
                    }
                    let Some(prev) = attempt.previous().last() else {
                        return attempt.follow();
                    };
                    let same = prev.scheme() == attempt.url().scheme()
                        && prev.host_str() == attempt.url().host_str()
                        && prev.port_or_known_default() == attempt.url().port_or_known_default();
                    if same {
                        attempt.follow()
                    } else {
                        attempt.stop()
                    }
                }))
                .build()
                .expect("provider http client"),
            live_status: Mutex::new(HashMap::new()),
            status_paces: Mutex::default(),
            status_locks: Mutex::default(),
            working: Mutex::new(HashMap::new()),
            doing: doing::Doing::default(),
            requests: requests::Requests::default(),
            quiet_turns: Mutex::new(HashMap::new()),
            context_seen: Mutex::new(HashMap::new()),
            left_context: Mutex::new(HashMap::new()),
            compacting: Mutex::new(HashSet::new()),
            runner_up: tokio::sync::Notify::new(),
            activity: Mutex::new(HashMap::new()),
            compact_woke: Mutex::new(HashSet::new()),
            sleeping: Mutex::new(HashSet::new()),
            slept: tokio::sync::Notify::new(),
            phone_generation: watch::channel(0).0,
            asked_choices: Mutex::default(),
            phone_panels: Mutex::new(PhonePanels::default()),
            phone_error: Mutex::new(None),
            watching: Mutex::new(HashMap::new()),
            updates: updates::Updates::default(),
            outsiders: Default::default(),
            next_id: AtomicU64::new(1),
        })
    }

    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    pub fn begin_shutdown(&self) {
        let _ = self.shutdown.send(true);
    }

    pub fn subscribe_removed(&self) -> watch::Receiver<u64> {
        self.removed.subscribe()
    }

    pub fn kick_removed(&self) {
        self.removed.send_modify(|n| *n += 1);
    }

    pub async fn is_removed(&self, machine: MachineId) -> bool {
        match self.db.machine(machine).await {
            Ok(Some(m)) => matches!(
                m.status,
                MachineStatus::Destroyed | MachineStatus::Destroying
            ),
            Ok(None) => true,
            Err(e) => {
                tracing::warn!(%machine, "couldn't check whether a machine was removed: {e:#}");
                false
            }
        }
    }

    pub async fn runner_closed(&self, machine: MachineId) -> bool {
        match self.db.machine(machine).await {
            Ok(Some(m)) => matches!(
                m.status,
                MachineStatus::Destroyed | MachineStatus::Destroying | MachineStatus::Asleep
            ),
            Ok(None) => true,
            Err(e) => {
                tracing::warn!(%machine, "couldn't check whether a machine is awake: {e:#}");
                false
            }
        }
    }

    pub async fn auth_machine_token(&self, token: &str) -> Result<Option<MachineAuth>> {
        if token.is_empty() {
            return Ok(None);
        }
        let Some(auth) = self.db.machine_by_token(&hash_token(token)).await? else {
            return Ok(None);
        };
        if matches!(
            auth.status,
            MachineStatus::Destroyed | MachineStatus::Destroying
        ) {
            return Ok(None);
        }
        Ok(Some(auth))
    }

    pub async fn auth_machine_bearer(&self, headers: &HeaderMap) -> Option<MachineId> {
        let token = headers
            .get("authorization")?
            .to_str()
            .ok()?
            .strip_prefix("Bearer ")?;
        self.auth_machine_token(token).await.ok()?.map(|a| a.id)
    }

    pub async fn git_token(&self, machine: MachineId) -> Option<String> {
        let (status, token_hash) = self.db.machine_auth(machine).await.ok()??;
        if matches!(status, MachineStatus::Destroyed | MachineStatus::Destroying) {
            return None;
        }
        let sig = self.secrets.derive_hex(
            "corra-git-token-v1",
            format!("{machine}:{token_hash}").as_bytes(),
        );
        Some(format!("cg_{machine}_{sig}"))
    }

    pub async fn verify_git_token(&self, token: &str) -> Result<Option<MachineAuth>> {
        let Some(rest) = token.strip_prefix("cg_") else {
            return Ok(None);
        };
        let Some((id_str, sig)) = rest.split_once('_') else {
            return Ok(None);
        };
        let Ok(id) = id_str.parse::<MachineId>() else {
            return Ok(None);
        };
        let Some((status, token_hash)) = self.db.machine_auth(id).await? else {
            return Ok(None);
        };
        if matches!(status, MachineStatus::Destroyed | MachineStatus::Destroying) {
            return Ok(None);
        }
        let expected = self.secrets.derive_hex(
            "corra-git-token-v1",
            format!("{id}:{token_hash}").as_bytes(),
        );
        if !const_eq(sig.as_bytes(), expected.as_bytes()) {
            return Ok(None);
        }
        Ok(Some(MachineAuth { id, status }))
    }

    pub fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn me(&self) -> Option<HubRef> {
        self.me.upgrade()
    }

    pub fn publish(&self, out: Outbound) {
        let _ = self.apps.send(Arc::new(out));
    }

    pub async fn publish_thread(&self, id: ThreadId) {
        let _newest_last = self.publishing.lock().await;
        match self.db.thread(id).await {
            Ok(Some(thread)) => self.publish(Outbound::All(HubToApp::Thread { thread })),
            Ok(None) => {}
            Err(e) => tracing::warn!(thread = %id, "couldn't tell apps about a thread: {e:#}"),
        }
        self.github_soon();
    }

    pub(crate) async fn publish_gone(&self, gone: HubToApp) {
        let _newest_last = self.publishing.lock().await;
        self.publish(Outbound::All(gone));
    }

    fn github_soon(&self) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let Some(hub) = self.me() else {
            return;
        };
        if self.github_due.swap(true, Ordering::SeqCst) {
            return;
        }
        runtime.spawn(async move {
            hub.github_due.store(false, Ordering::SeqCst);
            hub.github_recheck().await;
        });
    }

    pub fn machine_update_pending(m: &Machine, want: Option<&str>) -> bool {
        m.status == MachineStatus::Connected
            && want.is_some()
            && m.info.as_ref().and_then(|i| i.runner_build.as_deref()) != want
    }

    pub(crate) fn outsiders(&self) -> &crate::import::Outsiders {
        &self.outsiders
    }

    pub fn decorate_machine(&self, m: &mut Machine) {
        let want = crate::files::runner_build();
        m.update_pending = Self::machine_update_pending(m, want.as_deref());
        m.sleeping = self.going_to_sleep(m.id);
        self.updates.decorate(m);
        m.outside = self.outsiders.of(m.id);
        m.trouble = self.machine_log.trouble(m.id);
        let prefs = Self::prefs_of(m);
        m.use_hub_logins = prefs.use_hub_logins;
        m.apply_setup = prefs.apply_setup;
    }

    pub async fn ephemeral_info(&self, machine: MachineId) -> Option<EphemeralMachine> {
        match self.db.machine_fresh_for(machine).await {
            Ok(fresh) => fresh.map(|(thread, expires_at)| EphemeralMachine { thread, expires_at }),
            Err(e) => {
                tracing::warn!(%machine, "couldn't read whether a machine is temporary: {e:#}");
                None
            }
        }
    }

    pub async fn is_ephemeral(&self, machine: MachineId) -> bool {
        self.ephemeral_info(machine).await.is_some()
    }

    pub async fn set_ephemeral(&self, machine: MachineId, info: &EphemeralMachine) -> Result<()> {
        self.db
            .set_machine_fresh(machine, info.thread, info.expires_at)
            .await
    }

    fn prefs_of(m: &Machine) -> MachinePrefs {
        if m.provider != "existing" {
            return MachinePrefs {
                use_hub_logins: true,
                apply_setup: true,
            };
        }
        MachinePrefs {
            use_hub_logins: m.use_hub_logins,
            apply_setup: m.apply_setup,
        }
    }

    pub async fn machine_prefs(&self, id: MachineId) -> MachinePrefs {
        match self.db.machine(id).await {
            Ok(Some(m)) => Self::prefs_of(&m),
            Ok(None) => MachinePrefs::default(),
            Err(e) => {
                tracing::warn!(machine = %id, "couldn't read the machine's settings: {e:#}");
                MachinePrefs::default()
            }
        }
    }

    pub async fn set_machine_prefs(&self, id: MachineId, prefs: MachinePrefs) -> Result<()> {
        self.db
            .set_machine_prefs(id, Some(prefs.use_hub_logins), Some(prefs.apply_setup))
            .await
            .map(|_| ())
    }

    pub fn data(&self) -> &std::path::Path {
        &self.data
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    pub(crate) fn host(&self) -> corra_host::Host {
        self.host
    }

    pub fn providers(&self) -> &Providers {
        &self.providers
    }

    pub fn secrets(&self) -> &crate::secrets::Secrets {
        &self.secrets
    }

    pub(crate) fn git_http(&self) -> &reqwest::Client {
        &self.git_http
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub(crate) fn provider_http(&self) -> &reqwest::Client {
        &self.provider_http
    }

    pub(crate) fn github_answers(&self) -> &crate::github::Answers {
        &self.github_answers
    }

    pub(crate) fn dictation(&self) -> Arc<crate::dictation::Dictation> {
        self.dictation.lock().unwrap().clone()
    }

    pub fn use_dictation(&self, dictation: crate::dictation::Dictation) {
        *self.dictation.lock().unwrap() = Arc::new(dictation);
    }

    pub(crate) fn downloads(&self) -> &crate::downloads::Downloads {
        &self.downloads
    }

    pub(crate) fn uploads(&self) -> &crate::uploads::Uploads {
        &self.uploads
    }

    pub(crate) async fn bases_of(&self, repo: &str) -> tokio::sync::OwnedMutexGuard<()> {
        moving::lock_of(&self.base_locks, repo.to_lowercase()).await
    }

    pub fn github_api(&self) -> String {
        self.github_api.lock().unwrap().clone()
    }

    pub fn set_github_api(&self, url: impl Into<String>) {
        *self.github_api.lock().unwrap() = url.into();
    }

    pub(crate) fn claim_usage_check(&self, agent: AgentKind, now: i64, gap: i64) -> bool {
        self.usage.claim(agent, now, gap)
    }

    pub(crate) fn reset_usage_check(&self, agent: AgentKind) {
        self.usage.reset(agent);
    }

    pub(crate) fn cached_pr(
        &self,
        key: &(String, String),
    ) -> Option<Option<corra_proto::reply::BranchPr>> {
        self.pr_cache.fresh(key)
    }

    pub(crate) fn keep_pr(&self, key: (String, String), pr: Option<corra_proto::reply::BranchPr>) {
        self.pr_cache.keep(key, pr);
    }

    pub async fn change_machine(
        self: &Arc<Self>,
        machine: MachineId,
        name: Option<&str>,
        use_hub_logins: Option<bool>,
        apply_setup: Option<bool>,
    ) -> Result<()> {
        let m = self
            .db
            .machine(machine)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no such machine"))?;
        if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty()) {
            self.db.set_machine_name(machine, n).await?;
        }
        let paired = self
            .providers
            .get(&m.provider)
            .is_some_and(|p| !p.creates_machines());
        if (use_hub_logins.is_some() || apply_setup.is_some()) && paired {
            let shared_changed = self
                .db
                .set_machine_prefs(machine, use_hub_logins, apply_setup)
                .await?;
            if shared_changed {
                self.forget_prepared(machine);
                self.reapply_skills(Some(machine)).await;
            }
        }
        self.publish_machine(machine).await;
        Ok(())
    }

    pub fn pairing_command(&self, name: Option<String>) -> corra_proto::reply::PairingCode {
        let (code, expires_in) = self.create_machine_pairing_code(name);
        let hub_url = self.providers.hub_url.trim_end_matches('/').to_string();
        let command = format!("curl -fsSL {hub_url}/pair/{code} | sh");
        corra_proto::reply::PairingCode {
            code,
            expires_in,
            hub_url,
            command,
        }
    }

    pub fn create_machine_pairing_code(&self, name: Option<String>) -> (String, u64) {
        use rand::RngExt;
        const ALPHA: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let mut rng = rand::rng();
        let code: String = (0..8)
            .map(|_| ALPHA[rng.random_range(0..ALPHA.len())] as char)
            .collect();
        let name = name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().filter(|c| !c.is_control()).take(64).collect());
        let mut map = self.machine_pairing.lock().unwrap();
        map.retain(|_, v| v.created.elapsed() < Duration::from_secs(600));
        map.insert(
            code.clone(),
            MachinePairingCode {
                name,
                created: Instant::now(),
            },
        );
        (code, 600)
    }

    pub fn pairing_code_works(&self, code: &str) -> bool {
        let mut map = self.machine_pairing.lock().unwrap();
        map.retain(|_, v| v.created.elapsed() < Duration::from_secs(600));
        map.contains_key(code)
    }

    pub async fn consume_machine_pairing_code(
        &self,
        code: &str,
        name_override: Option<String>,
        computer_id: Option<String>,
        previous_token_hash: Option<String>,
    ) -> Result<Option<(Machine, String)>> {
        let normalized = code.trim().to_uppercase().replace(['-', ' '], "");
        let entry = {
            let mut map = self.machine_pairing.lock().unwrap();
            map.retain(|_, v| v.created.elapsed() < Duration::from_secs(600));
            map.remove(&normalized)
        };
        let Some(entry) = entry else {
            return Ok(None);
        };
        let pick_name = name_override
            .or(entry.name)
            .map(|s| {
                s.trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(64)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "computer".into());
        let token = new_token("cm");
        let (mut m, reused) = self
            .db
            .pair_machine(
                pick_name,
                hash_token(&token),
                valid_hash(computer_id),
                valid_hash(previous_token_hash),
            )
            .await?;
        if reused {
            self.close_tunnels(crate::tunnels::tunnels().forget_machine(m.id));
            self.detach_runner(m.id);
            self.kick_removed();
            if let Err(e) = self
                .secrets()
                .delete(&crate::keys::machine_token(m.id))
                .await
            {
                tracing::warn!(machine = %m.id, "couldn't delete the machine's old token: {e:#}");
            }
        }
        self.computer_project(m.id).await?;
        self.decorate_machine(&mut m);
        self.publish_machine(m.id).await;
        Ok(Some((m, token)))
    }

    pub fn going_to_sleep(&self, machine: MachineId) -> bool {
        self.sleeping.lock().unwrap().contains(&machine)
    }

    pub(crate) fn phone_generation(&self) -> u64 {
        *self.phone_generation.borrow()
    }

    pub(crate) fn bump_phone_generation(&self) {
        self.phone_generation.send_modify(|n| *n += 1);
    }

    pub(crate) fn subscribe_phone_generation(&self) -> watch::Receiver<u64> {
        self.phone_generation.subscribe()
    }

    pub async fn wait_for_sleep(&self, machine: MachineId) {
        let until = tokio::time::Instant::now() + std::time::Duration::from_secs(45 * 60);
        loop {
            let woken = self.slept.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            if !self.going_to_sleep(machine) {
                return;
            }
            if tokio::time::timeout_at(until, woken).await.is_err() {
                return;
            }
        }
    }

    pub(crate) fn connected_machines(&self) -> Vec<MachineId> {
        self.runners
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, c)| c.welcomed())
            .map(|(m, _)| *m)
            .collect()
    }

    pub(crate) async fn busy_machine(&self, machine: MachineId) -> bool {
        let recent = self
            .activity
            .lock()
            .unwrap()
            .get(&machine)
            .is_some_and(|at| now_ms() - at < 60_000);
        recent || self.agent_works_on(machine).await
    }

    pub(crate) async fn agent_works_on(&self, machine: MachineId) -> bool {
        let threads = match self.db.threads_on_machine(machine).await {
            Ok(threads) => threads,
            Err(e) => {
                tracing::warn!(%machine, "couldn't read the machine's threads, so it counts as busy: {e:#}");
                return true;
            }
        };
        let delivering = self.delivering.lock().unwrap();
        threads.iter().any(|t| {
            matches!(t.status, ThreadStatus::Running | ThreadStatus::Starting)
                || delivering.contains_key(&t.id)
        })
    }

    pub async fn publish_machine(&self, id: MachineId) {
        let _newest_last = self.publishing.lock().await;
        if let Ok(Some(mut m)) = self.db.machine(id).await {
            self.decorate_machine(&mut m);
            self.publish(Outbound::All(HubToApp::Machine { machine: m }));
        }
    }

    pub async fn projects(&self) -> Result<Vec<Project>> {
        self.db.projects().await
    }

    pub async fn publish_project(&self, id: ProjectId) {
        let _newest_last = self.publishing.lock().await;
        match self.db.project(id).await {
            Ok(Some(project)) => self.publish(Outbound::All(HubToApp::Project { project })),
            Ok(None) => {}
            Err(e) => tracing::warn!(project = %id, "couldn't tell apps about a project: {e:#}"),
        }
    }

    pub async fn picks(&self) -> Vec<AgentPick> {
        let picks = self
            .db
            .read(move |c| {
                c.prepare("SELECT agent, settings FROM agent_picks ORDER BY agent")?
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            corra_core::from_json::<AgentSettings>(1, r.get(1)?)?,
                        ))
                    })?
                    .readable("the agents' last picks")
            })
            .await;
        let picks = picks.unwrap_or_else(|e| {
            tracing::warn!("couldn't read the agents' last picks: {e:#}");
            vec![]
        });
        AgentKind::ALL
            .into_iter()
            .filter_map(|agent| {
                picks
                    .iter()
                    .find(|(a, _)| a == agent.as_str())
                    .map(|(_, settings)| AgentPick {
                        agent,
                        settings: settings.clone(),
                    })
            })
            .collect()
    }

    pub async fn pick(&self, agent: AgentKind) -> Option<AgentPick> {
        self.picks().await.into_iter().find(|p| p.agent == agent)
    }

    pub async fn set_pick(&self, agent: AgentKind, s: &AgentSettings) -> Result<Vec<AgentPick>> {
        let mut settings = self
            .pick(agent)
            .await
            .map(|p| p.settings)
            .unwrap_or_default();
        settings.merge(s);
        let settings = self.fit_pick(agent, &settings).await?;
        self.db.write(move |c| -> rusqlite::Result<_> {
            c.execute(
                "INSERT INTO agent_picks (agent, settings) VALUES (?1, ?2) ON CONFLICT(agent) DO UPDATE SET settings = excluded.settings",
                rusqlite::params![agent.as_str(), corra_core::json(&settings)],
            )
        }).await?;
        let _newest_last = self.publishing.lock().await;
        let picks = self.picks().await;
        self.publish(Outbound::All(HubToApp::Picks {
            picks: picks.clone(),
        }));
        Ok(picks)
    }

    pub fn settings(&self) -> corra_proto::app::HubSettings {
        self.db.settings()
    }

    pub async fn change_setting(
        self: &Arc<Self>,
        change: corra_proto::app::SettingChange,
    ) -> Result<corra_proto::app::HubSettings> {
        let before = self.settings();
        let settings = self.db.change_setting(change).await?;
        self.publish_settings(&settings);
        crate::phone::settings_changed(self, &before, &settings).await?;
        Ok(settings)
    }

    pub(crate) fn publish_settings(&self, settings: &corra_proto::app::HubSettings) {
        self.publish(Outbound::All(HubToApp::Settings {
            settings: settings.clone(),
        }));
        self.share_with_copies();
    }

    pub fn shared_session(&self) -> SharedSession {
        let a = self.db.settings().agents;
        SharedSession {
            rules: a.rules,
            git_name: a.git_name,
            git_email: a.git_email,
            memory: a.memory,
            attribution: a.attribution,
            telemetry: a.telemetry,
        }
    }

    pub async fn snapshot(&self) -> Result<HubToApp> {
        let load = self.db.read(move |c| -> rusqlite::Result<_> {
            let projects = crate::db::select_projects(c)?;
            let machines = crate::db::select_machines(c, "status != 'destroyed'")?;
            let removed = crate::db::select_machines(
                c,
                "status = 'destroyed' AND id IN (SELECT machine FROM threads)",
            )?;
            let threads = corra_core::threads::select_threads(c)?;
            let picks = c
                .prepare_cached("SELECT agent, settings FROM agent_picks ORDER BY agent")?
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        corra_core::from_json::<AgentSettings>(1, r.get(1)?)?,
                    ))
                })?
                .readable("the agents' last picks")?;
            let sent = c
                .prepare_cached("SELECT id, sent_at FROM threads WHERE sent_at IS NOT NULL")?
                .query_map([], |r| Ok((corra_core::uuid(r.get(0)?), r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            Ok((projects, machines, removed, threads, picks, sent))
        });
        let (data, providers) = tokio::join!(load, self.providers.info(self));
        let (projects, mut machines, removed, threads, raw_picks, sent) = data?;
        machines.extend(removed.into_iter().filter(|m| self.paired(m)));
        for m in &mut machines {
            self.decorate_machine(m);
        }
        let picks = AgentKind::ALL
            .into_iter()
            .filter_map(|agent| {
                raw_picks
                    .iter()
                    .find(|(a, _)| a == agent.as_str())
                    .map(|(_, settings)| AgentPick {
                        agent,
                        settings: settings.clone(),
                    })
            })
            .collect();
        Ok(HubToApp::Snapshot {
            projects,
            deleted_projects: self.db.deleted_projects().await?,
            machines,
            threads,
            build: crate::web::build(),
            settings: Some(self.settings()),
            local: None,
            providers,
            picks,
            harnesses: HarnessInfo::all(),
            logins: self.agents_with_login().await,
            accounts: self.accounts().await,
            servers: self.servers().await,
            choices: self.agent_choices().await,
            phone: Some(Box::new(crate::phone::status(self).await)),
            speech: Some(Box::new(self.speech())),
            sent: Some(sent),
        })
    }

    pub fn touch_machine(&self, machine: MachineId) {
        self.touch_machine_at(machine, now_ms());
    }

    pub(crate) async fn touch_welcomed_machine(&self, machine: MachineId) {
        if !self
            .db()
            .phone_machine()
            .await
            .ok()
            .flatten()
            .is_some_and(|phone| phone.id == machine)
        {
            self.touch_machine(machine);
        }
    }

    pub(crate) fn close_tunnels(&self, pairs: Vec<(String, MachineId, MachineId)>) {
        for (id, a, b) in pairs {
            let msg = HubMsg::TunnelClose { id };
            crate::tunnels::send(self, a, msg.clone());
            crate::tunnels::send(self, b, msg);
        }
    }

    pub(crate) async fn mark_asleep(&self, m: &Machine) {
        let why = match self.db.move_machine(m.id, MachineStatus::Asleep).await {
            Ok(true) => {
                self.machine_recovered(m.id);
                self.close_tunnels(crate::tunnels::tunnels().forget_machine(m.id));
                self.detach_runner(m.id);
                self.kick_removed();
                return;
            }
            Ok(false) => "it was removed meanwhile".to_string(),
            Err(e) => format!("{e:#}"),
        };
        tracing::warn!(machine = %m.name, "couldn't record that the machine is asleep: {why}");
    }

    pub(crate) fn runner_is_current(&self, machine: MachineId, conn_id: u64) -> bool {
        self.runners
            .lock()
            .unwrap()
            .get(&machine)
            .is_some_and(|c| c.conn_id == conn_id && c.open())
    }

    fn holds_runner(&self, machine: MachineId, conn_id: u64) -> bool {
        self.runners
            .lock()
            .unwrap()
            .get(&machine)
            .is_some_and(|c| c.conn_id == conn_id)
    }

    fn release_runner(&self, machine: MachineId, conn_id: u64) -> bool {
        let mut runners = self.runners.lock().unwrap();
        if runners.get(&machine).map(|c| c.conn_id) == Some(conn_id) {
            runners.remove(&machine);
            return true;
        }
        false
    }

    pub(super) fn setup_lock(
        &self,
        machine: MachineId,
        project: ProjectId,
    ) -> Arc<tokio::sync::Mutex<()>> {
        self.setup_locks
            .lock()
            .unwrap()
            .entry((machine, project))
            .or_default()
            .clone()
    }

    pub(crate) fn forget_setup_locks_for_machine(&self, machine: MachineId) {
        self.setup_locks
            .lock()
            .unwrap()
            .retain(|(m, _), lock| *m != machine || Arc::strong_count(lock) > 1);
    }

    pub(crate) fn forget_setup_locks_for_project(&self, project: ProjectId) {
        self.setup_locks
            .lock()
            .unwrap()
            .retain(|(_, p), lock| *p != project || Arc::strong_count(lock) > 1);
    }

    pub async fn runner_gone(&self, machine: MachineId, conn_id: u64, error: Option<String>) {
        let offline = {
            let _connecting = self.connecting.lock().await;
            if !self.holds_runner(machine, conn_id) {
                return;
            }
            self.machine_log.dropped(machine, error);
            self.close_tunnels(crate::tunnels::tunnels().forget_machine(machine));
            self.release_runner(machine, conn_id);
            self.requests.drop_machine(machine);
            match self.offline_if_gone_locked(machine).await {
                Ok(offline) => offline,
                Err(e) => {
                    tracing::warn!(%machine, "couldn't mark a machine offline: {e:#}");
                    false
                }
            }
        };
        if offline {
            self.publish_machine(machine).await;
        }
    }

    pub fn touch_machine_at(&self, machine: MachineId, at: i64) {
        self.activity.lock().unwrap().insert(machine, at);
    }

    pub(crate) fn last_activity(&self, machine: MachineId) -> Option<i64> {
        self.activity.lock().unwrap().get(&machine).copied()
    }

    pub(crate) fn forget_activity(&self, machine: MachineId) {
        self.activity.lock().unwrap().remove(&machine);
        self.compact_woke.lock().unwrap().remove(&machine);
    }

    pub(crate) fn woke_to_compact(&self, machine: MachineId) {
        self.compact_woke.lock().unwrap().insert(machine);
    }

    pub(crate) fn used_beyond_compacting(&self, machine: MachineId) {
        self.compact_woke.lock().unwrap().remove(&machine);
    }

    pub fn awake_only_to_compact(&self, machine: MachineId) -> bool {
        self.compact_woke.lock().unwrap().contains(&machine)
    }

    pub(crate) fn begin_sleep(&self, machine: MachineId) -> bool {
        self.sleeping.lock().unwrap().insert(machine)
    }

    pub(crate) async fn end_sleep(&self, machine: MachineId) {
        self.sleeping.lock().unwrap().remove(&machine);
        self.publish_machine(machine).await;
        self.slept.notify_waiters();
    }

    pub(crate) fn watched(&self, threads: &[&Thread]) -> bool {
        let w = self.watching.lock().unwrap();
        threads
            .iter()
            .any(|t| w.get(&t.id).copied().unwrap_or(0) > 0)
    }

    pub(crate) fn runner_up(&self) -> tokio::sync::futures::Notified<'_> {
        self.runner_up.notified()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Outbound>> {
        self.apps.subscribe()
    }

    pub(crate) fn client_connected(&self, conn: u64, device: crate::notify::Device) {
        self.devices.lock().unwrap().insert(conn, device);
    }

    pub(crate) fn client_gone(&self, conn: u64) {
        self.devices.lock().unwrap().remove(&conn);
        self.presence.lock().unwrap().remove(&conn);
    }

    pub(crate) fn desktop_os(&self) -> HashSet<String> {
        crate::notify::desktop_os(self.devices.lock().unwrap().values())
    }

    pub(crate) fn set_looking(&self, conn: u64, focused: bool) {
        let mut p = self.presence.lock().unwrap();
        if focused {
            p.insert(conn, Instant::now());
        } else {
            p.remove(&conn);
        }
    }

    pub(crate) fn someone_looking(&self, within: Duration) -> bool {
        let mut p = self.presence.lock().unwrap();
        p.retain(|_, at| at.elapsed() < within);
        !p.is_empty()
    }

    pub(crate) fn mark_quiet_turn(&self, thread: ThreadId) {
        self.quiet_turns
            .lock()
            .unwrap()
            .insert(thread, Instant::now());
    }

    pub(crate) fn quiet_turn(&self, thread: ThreadId, within: Duration, take: bool) -> bool {
        let mut q = self.quiet_turns.lock().unwrap();
        let at = if take {
            q.remove(&thread)
        } else {
            q.get(&thread).copied()
        };
        at.is_some_and(|at| at.elapsed() < within)
    }

    pub(crate) fn mark_quiet_stop(&self, thread: ThreadId, on: bool) {
        let mut q = self.quiet_stops.lock().unwrap();
        if on {
            q.insert(thread, Instant::now());
        } else {
            q.remove(&thread);
        }
    }

    pub(crate) fn phone_panel_open(&self, client: Option<u64>) {
        let mut panels = self.phone_panels.lock().unwrap();
        match client {
            Some(id) => {
                panels.clients.insert(id);
            }
            None => panels.direct += 1,
        }
    }

    pub(crate) fn phone_panel_close(&self, client: Option<u64>) -> bool {
        let mut panels = self.phone_panels.lock().unwrap();
        let removed = match client {
            Some(id) => panels.clients.remove(&id),
            None => {
                let had = panels.direct > 0;
                panels.direct = panels.direct.saturating_sub(1);
                had
            }
        };
        removed && panels.clients.is_empty() && panels.direct == 0
    }

    pub(crate) fn phone_panel_leave(&self, client: u64) -> bool {
        let mut panels = self.phone_panels.lock().unwrap();
        let removed = panels.clients.remove(&client);
        removed && panels.clients.is_empty() && panels.direct == 0
    }

    pub(crate) fn phone_panel_open_on(&self, client: u64) -> bool {
        self.phone_panels.lock().unwrap().clients.contains(&client)
    }

    pub(crate) fn phone_panel_watched(&self) -> bool {
        let panels = self.phone_panels.lock().unwrap();
        !panels.clients.is_empty() || panels.direct > 0
    }

    pub(crate) fn clear_phone_panels(&self) {
        *self.phone_panels.lock().unwrap() = PhonePanels::default();
    }

    pub fn watch(&self, thread: ThreadId, on: bool) {
        let mut w = self.watching.lock().unwrap();
        let n = w.entry(thread).or_insert(0);
        if on {
            *n += 1;
        } else {
            *n = n.saturating_sub(1);
            if *n == 0 {
                w.remove(&thread);
            }
        }
    }

    pub async fn set_live_status(&self, thread: ThreadId, status: Value) {
        self.keep_live_status(thread, status).await;
        self.publish_live_status(thread).await;
    }

    pub(super) async fn machine_status(&self, thread: ThreadId, status: Value) {
        self.keep_live_status(thread, status).await;
        let wait = {
            let mut paces = self.status_paces.lock().unwrap();
            let pace = paces.entry(thread).or_default();
            if pace.waits {
                return;
            }
            let now = tokio::time::Instant::now();
            let next = pace.last.map_or(now, |last| last + STATUS_EVERY);
            pace.last = Some(next.max(now));
            pace.waits = next > now;
            next.saturating_duration_since(now)
        };
        if wait.is_zero() {
            return self.publish_live_status(thread).await;
        }
        let Some(hub) = self.me() else {
            return;
        };
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            if let Some(pace) = hub.status_paces.lock().unwrap().get_mut(&thread) {
                pace.waits = false;
            }
            hub.publish_live_status(thread).await;
        });
    }

    async fn keep_live_status(&self, thread: ThreadId, status: Value) {
        let count = |k: &str| status[k].as_u64().map(|n| n as u32);
        if count("working").is_some() || count("commands").is_some() {
            self.set_background(thread, count("working"), count("commands"))
                .await;
        }
        if let Some(n) = status["context"]["used_tokens"].as_u64().filter(|n| *n > 0) {
            self.context_seen
                .lock()
                .unwrap()
                .insert(thread, (n, now_ms()));
        }
        {
            let mut all = self.live_status.lock().unwrap();
            let entry = all.entry(thread).or_default();
            if let Value::Object(o) = status {
                for (k, v) in o {
                    if k != "kind" && !v.is_null() {
                        entry.insert(k, v);
                    }
                }
            }
        }
    }

    fn take_context(&self, thread: ThreadId) -> Option<Value> {
        self.context_seen.lock().unwrap().remove(&thread);
        self.live_status
            .lock()
            .unwrap()
            .get_mut(&thread)
            .and_then(|s| s.remove("context"))
    }

    pub(super) async fn forget_context(&self, thread: ThreadId) {
        self.take_context(thread);
        self.publish_live_status(thread).await;
    }

    pub(super) async fn swap_context(&self, thread: ThreadId, from: AgentKind, to: AgentKind) {
        let left = self.take_context(thread);
        let back = {
            let mut all = self.left_context.lock().unwrap();
            if let Some(left) = left {
                all.insert((thread, from), left);
            }
            all.remove(&(thread, to))
        };
        if let Some(back) = back {
            self.keep_live_status(thread, serde_json::json!({ "context": back }))
                .await;
        }
        self.publish_live_status(thread).await;
    }

    pub(super) async fn publish_live_status(&self, thread: ThreadId) {
        let _in_order = moving::lock_of(&self.status_locks, thread).await;
        let status = self.live_status(thread).await.unwrap_or_default();
        self.publish(Outbound::Thread(
            thread,
            HubToApp::Status { thread, status },
        ));
    }

    pub async fn live_status(&self, thread: ThreadId) -> Option<Value> {
        let mut status = self
            .live_status
            .lock()
            .unwrap()
            .get(&thread)
            .cloned()
            .unwrap_or_default();
        status.entry("context").or_insert(Value::Null);
        let access = self.access_cards(thread).await.unwrap_or_else(|e| {
            tracing::warn!(%thread, "couldn't read the thread's access: {e:#}");
            vec![]
        });
        status.insert("access".into(), serde_json::json!(access));
        let since = self.epoch(thread).await.map_or(0, |e| e.since);
        status.insert("agent_since".into(), since.into());
        let continues = crate::schedule::planned_continue(self, thread).await;
        status.insert(
            "continue_at".into(),
            continues.map_or(0, crate::schedule::continue_time).into(),
        );
        let off = continues.is_some() && crate::schedule::resume_off(self, thread).await;
        status.insert("continue_off".into(), off.into());
        let reminders = crate::reminders::list(self, thread)
            .await
            .unwrap_or_default();
        status.insert("reminders".into(), serde_json::json!(reminders));
        Some(Value::Object(status))
    }

    async fn agents_with_login(&self) -> Vec<AgentKind> {
        let saved = self.secrets.names().await.unwrap_or_else(|e| {
            tracing::warn!("couldn't read which logins are saved: {e:#}");
            vec![]
        });
        let chatgpt = self.chatgpt().usable().await;
        AgentKind::ALL
            .into_iter()
            .filter(|a| {
                a.logins().iter().copied().flatten().any(|l| {
                    if l.on_hub {
                        chatgpt
                    } else {
                        saved.iter().any(|name| name == l.key)
                    }
                })
            })
            .collect()
    }

    pub(crate) async fn publish_logins(&self) {
        self.publish(Outbound::All(HubToApp::Logins {
            logins: self.agents_with_login().await,
        }));
    }

    pub(crate) async fn agent_env_with_keys(
        &self,
        agent: AgentKind,
        include_keys: bool,
    ) -> Result<Vec<(String, String)>> {
        self.agent_env_with(agent, include_keys, None).await
    }

    pub(crate) async fn agent_env_with(
        &self,
        agent: AgentKind,
        include_keys: bool,
        account: Option<&str>,
    ) -> Result<Vec<(String, String)>> {
        let mut env = vec![];
        if let Some(account) = account {
            env.push(self.account_login(agent, account).await?);
        } else if include_keys {
            for group in agent.logins() {
                for login in *group {
                    let value = if login.on_hub {
                        self.chatgpt().usable().await.then(|| "1".to_string())
                    } else {
                        self.secrets
                            .get(login.key)
                            .await?
                            .map(|s| s.split_whitespace().collect::<String>())
                            .filter(|s| !s.is_empty())
                    };
                    if let Some(v) = value {
                        env.push((login.var.to_string(), v));
                        break;
                    }
                }
            }
        }
        let can = agent.harness().compaction;
        let auto = match self.settings().auto_compact_window {
            corra_proto::app::AutoCompact::Off if can.auto_off => Some("off".to_string()),
            corra_proto::app::AutoCompact::Tokens(n) if can.auto_window => Some(n.to_string()),
            corra_proto::app::AutoCompact::Auto
            | corra_proto::app::AutoCompact::Off
            | corra_proto::app::AutoCompact::Tokens(_) => None,
        };
        if let Some(v) = auto {
            env.push((corra_proto::AUTO_COMPACT_VAR.to_string(), v));
        }
        Ok(env)
    }

    pub(crate) async fn agent_launch(
        &self,
        agent: AgentKind,
        machine: MachineId,
        account: Option<&str>,
    ) -> Result<corra_proto::runner::AgentLaunch> {
        Ok(corra_proto::runner::AgentLaunch {
            env: self.agent_env_on(agent, machine, account).await?,
            telemetry: self.shared_session().telemetry,
        })
    }

    pub async fn agent_env_for_machine(
        &self,
        agent: AgentKind,
        machine: MachineId,
    ) -> Result<Vec<(String, String)>> {
        self.agent_env_on(agent, machine, None).await
    }

    pub(crate) async fn agent_env_on(
        &self,
        agent: AgentKind,
        machine: MachineId,
        account: Option<&str>,
    ) -> Result<Vec<(String, String)>> {
        let include_keys = self.machine_prefs(machine).await.use_hub_logins;
        self.agent_env_with(agent, include_keys, account).await
    }

    pub async fn agent_token(
        &self,
        machine: MachineId,
        agent: AgentKind,
        force_refresh: bool,
        account: Option<&str>,
    ) -> Result<AgentCredentials> {
        if !agent
            .logins()
            .iter()
            .flat_map(|group| group.iter())
            .any(|l| l.on_hub)
        {
            anyhow::bail!("{} has no sign-in on the hub", agent.name());
        }
        let chatgpt = match account {
            Some(id) if self.account_on(machine, id).await? => self.account_chatgpt(id),
            Some(_) => anyhow::bail!("no thread on this machine uses that account"),
            None if self.machine_prefs(machine).await.use_hub_logins => self.chatgpt(),
            None => anyhow::bail!("this computer keeps its own agent logins"),
        };
        let credentials = chatgpt.credentials(force_refresh).await?;
        Ok(AgentCredentials {
            token: credentials.access_token,
            account_id: credentials.account_id,
            plan_type: credentials.plan_type,
        })
    }

    pub fn chatgpt(&self) -> crate::chatgpt::Chatgpt {
        crate::chatgpt::Chatgpt::new(
            self.chatgpt.clone(),
            crate::keys::CHATGPT_SIGN_IN.to_string(),
            self.secrets.clone(),
            self.http.clone(),
        )
    }

    pub fn set_chatgpt_on_login(&self, hook: impl Fn() + Send + Sync + 'static) {
        self.chatgpt.set_on_login(hook);
    }

    pub fn point_chatgpt_at(&self, issuer: &str, backend: &str) {
        self.chatgpt.point_at(issuer, backend);
    }

    pub fn app_used(&self) {
        self.app_used
            .store(now_ms(), std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn app_in_use(&self) -> bool {
        now_ms() - self.app_used.load(std::sync::atomic::Ordering::Relaxed) < APP_IN_USE_MS
    }

    pub async fn note_sent(&self, thread: ThreadId) {
        let at = now_ms();
        if let Err(e) = self
            .db
            .write(move |c| -> rusqlite::Result<()> {
                let n = c.execute(
                    "UPDATE threads SET sent_at = ?2 WHERE id = ?1",
                    rusqlite::params![thread.to_string(), at],
                )?;
                if n > 0 {
                    corra_core::changes::note(c, corra_core::changes::ChangeKind::Thread, thread)?;
                }
                Ok(())
            })
            .await
        {
            tracing::warn!(%thread, "couldn't record when a message was last sent: {e:#}");
        }
        self.publish(Outbound::All(HubToApp::Sent { thread, at }));
    }

    pub fn retention_days(&self) -> Option<i64> {
        self.settings().retention_days.map(i64::from)
    }

    pub fn auto_settle_days(&self) -> Option<i64> {
        self.settings().auto_settle_days.map(i64::from)
    }
}

fn in_scope(t: &Thread, machine: MachineId) -> bool {
    t.machine == Some(machine) || (t.settled_at.is_none() && t.hidden_at.is_none())
}

fn empty_fetch(thread: ThreadId, after: i64) -> HubMsg {
    HubMsg::Fetched {
        thread,
        start: after.saturating_add(1),
        events: vec![],
        last_seq: 0,
        more: false,
    }
}

impl Hub {
    pub(crate) fn runner_copy(&self, machine: MachineId) -> bool {
        self.runners
            .lock()
            .unwrap()
            .get(&machine)
            .is_some_and(|c| c.ready && c.copy)
    }

    fn has_copy_runners(&self) -> bool {
        self.runners
            .lock()
            .unwrap()
            .values()
            .any(|c| c.ready && c.copy)
    }

    fn notify_copies(&self, n: i64) {
        let runners = self.runners.lock().unwrap();
        for c in runners.values().filter(|c| c.ready && c.copy) {
            if let Err(e) = c.send(HubMsg::Changed { n }) {
                tracing::debug!("couldn't tell a copy about a change: {e:#}");
            }
        }
    }

    fn set_runner_copy(&self, machine: MachineId, conn_id: u64, copy: bool) {
        if let Some(c) = self
            .runners
            .lock()
            .unwrap()
            .get_mut(&machine)
            .filter(|c| c.conn_id == conn_id)
        {
            c.copy = copy;
        }
    }

    pub(crate) async fn copy_runner_connected(
        &self,
        machine: MachineId,
        conn_id: u64,
        tx: &mpsc::UnboundedSender<HubMsg>,
    ) {
        let _guard = self.changes_lock.lock().await;
        match self.db.latest_change().await {
            Ok(n) => {
                let grown = {
                    let mut seen = self.changes_seen.lock().unwrap();
                    let grown = seen.is_none_or(|prev| n > prev);
                    if grown {
                        *seen = Some(n);
                    }
                    grown
                };
                if grown {
                    self.notify_copies(n);
                }
                tell(tx, HubMsg::Changed { n });
            }
            Err(e) => {
                tracing::warn!(%machine, "couldn't read the change log for a copy runner: {e:#}");
            }
        }
        self.set_runner_copy(machine, conn_id, true);
        let shared = self.shared_session();
        tell(tx, HubMsg::Shared { shared });
    }

    fn share_with_copies(&self) {
        let shared = self.shared_session();
        let runners = self.runners.lock().unwrap();
        for c in runners.values().filter(|c| c.ready && c.copy) {
            let shared = shared.clone();
            if let Err(e) = c.send(HubMsg::Shared { shared }) {
                tracing::debug!("couldn't share the settings with a copy: {e:#}");
            }
        }
    }

    pub(crate) async fn poll_changes(&self) -> Result<()> {
        if !self.has_copy_runners() {
            return Ok(());
        }
        let _guard = self.changes_lock.lock().await;
        if !self.has_copy_runners() {
            return Ok(());
        }
        let n = self.db.latest_change().await?;
        let grown = {
            let mut seen = self.changes_seen.lock().unwrap();
            let grown = seen.is_none_or(|prev| n > prev);
            if grown {
                *seen = Some(n);
            }
            grown
        };
        if grown {
            self.notify_copies(n);
        }
        Ok(())
    }

    pub(crate) async fn copy_pull(
        &self,
        machine: MachineId,
        tx: &mpsc::UnboundedSender<HubMsg>,
        after: i64,
    ) {
        let (items, last, more) = if self.runner_copy(machine) {
            match self.pull(machine, after).await {
                Ok(page) => page,
                Err(e) => {
                    tracing::warn!(%machine, "couldn't read a copy page: {e:#}");
                    (vec![], after, false)
                }
            }
        } else {
            (vec![], after, false)
        };
        tell(tx, HubMsg::Pulled { items, last, more });
    }

    async fn pull(&self, machine: MachineId, after: i64) -> Result<(Vec<CopyItem>, i64, bool)> {
        let (mut items, last, more) = self
            .db
            .read(move |c| -> rusqlite::Result<_> {
                let rows = corra_core::changes::after(c, after, 500)?;
                let mut items = Vec::with_capacity(rows.len());
                let mut last = after;
                let mut count = 0;
                for (kind, raw_id, n) in rows {
                    count += 1;
                    last = n;
                    match kind {
                        ChangeKind::Thread => {
                            let id = corra_core::uuid(raw_id);
                            if let Some(t) = corra_core::threads::thread(c, id)? {
                                if in_scope(&t, machine) {
                                    let clocks = corra_core::threads::clocks(c, id)?;
                                    let resume_at = corra_core::threads::resume_at(c, id)?;
                                    let last_ts = corra_core::events::event_ts(c, id, t.last_seq)?;
                                    items.push(CopyItem::Thread {
                                        n,
                                        thread: t,
                                        clocks,
                                        resume_at,
                                        last_ts,
                                    });
                                } else {
                                    items.push(CopyItem::ThreadOut { n, thread: id });
                                }
                            } else {
                                let gone: bool = c.query_row(
                                    "SELECT EXISTS (SELECT 1 FROM thread_gone WHERE thread = ?1)",
                                    [id.to_string()],
                                    |r| r.get(0),
                                )?;
                                if gone {
                                    items.push(CopyItem::ThreadGone { n, thread: id });
                                }
                            }
                        }
                        ChangeKind::Project => {
                            let id = corra_core::uuid(raw_id);
                            match crate::db::project_by_id(c, id)? {
                                Some(project) => items.push(CopyItem::Project { n, project }),
                                None => items.push(CopyItem::ProjectGone { n, project: id }),
                            }
                        }
                        ChangeKind::Machine => {
                            let id = corra_core::uuid(raw_id);
                            match crate::db::machine_by_id(c, id)? {
                                Some(machine) => items.push(CopyItem::Machine { n, machine }),
                                None => items.push(CopyItem::MachineGone { n, machine: id }),
                            }
                        }
                    }
                }
                Ok((items, last, count == 500))
            })
            .await?;
        for item in &mut items {
            if let CopyItem::Machine { machine, .. } = item {
                self.decorate_machine(machine);
            }
        }
        Ok((items, last, more))
    }

    pub(crate) async fn copy_fetch(
        &self,
        machine: MachineId,
        tx: &mpsc::UnboundedSender<HubMsg>,
        thread: ThreadId,
        after: i64,
        after_ts: Option<i64>,
    ) {
        let msg = if self.runner_copy(machine) {
            match self.fetch(machine, thread, after, after_ts).await {
                Ok(msg) => msg,
                Err(e) => {
                    tracing::warn!(%machine, %thread, "couldn't fetch copied events: {e:#}");
                    empty_fetch(thread, after)
                }
            }
        } else {
            empty_fetch(thread, after)
        };
        tell(tx, msg);
    }

    async fn fetch(
        &self,
        machine: MachineId,
        thread: ThreadId,
        after: i64,
        after_ts: Option<i64>,
    ) -> Result<HubMsg> {
        self.db
            .read(move |c| -> rusqlite::Result<HubMsg> {
                let Some(t) = corra_core::threads::thread(c, thread)? else {
                    return Ok(empty_fetch(thread, after));
                };
                let last_seq = t.last_seq;
                if !in_scope(&t, machine) {
                    return Ok(HubMsg::Fetched {
                        thread,
                        start: after.saturating_add(1),
                        events: vec![],
                        last_seq,
                        more: false,
                    });
                }
                let rewound = after_ts.is_some()
                    && corra_core::events::event_ts(c, thread, after)? != after_ts;
                let after = if rewound { 0 } else { after };
                let start = if t.machine == Some(machine) {
                    after.saturating_add(1)
                } else {
                    let turns = corra_core::events::last_turns_started(c, thread, 3)?;
                    let cutoff = if turns.len() == 3 { turns[2].seq } else { 0 };
                    after.saturating_add(1).max(cutoff)
                };
                let mut rows = corra_core::events::events_with_runner_seq(c, thread, start, 501)?;
                let more = rows.len() > 500;
                rows.truncate(500);
                let events = rows
                    .into_iter()
                    .map(|(e, runner_seq)| CopiedEvent {
                        seq: e.seq,
                        ts: e.ts,
                        event: e.event,
                        runner_seq,
                    })
                    .collect();
                Ok(HubMsg::Fetched {
                    thread,
                    start,
                    events,
                    last_seq,
                    more,
                })
            })
            .await
    }

    pub(crate) async fn copy_change(
        self: &Arc<Self>,
        machine: MachineId,
        tx: &mpsc::UnboundedSender<HubMsg>,
        id: String,
        at: String,
        change: CopyChange,
    ) {
        if !self.runner_copy(machine) {
            let error = Some("this runner doesn't keep a copy".to_string());
            tell(tx, HubMsg::ChangeDone { id, error });
            return;
        }
        let thread = match &change {
            CopyChange::Update { thread, .. } | CopyChange::Delete { thread } => *thread,
        };
        let error = match self.apply_copy_change(machine, &at, change).await {
            Ok(()) => None,
            Err(e) => {
                if let Err(e) = self.resend_thread(thread).await {
                    tracing::warn!(%thread, "couldn't resend a thread after a refused change: {e:#}");
                }
                Some(format!("{e:#}"))
            }
        };
        tell(tx, HubMsg::ChangeDone { id, error });
    }

    async fn resend_thread(&self, thread: ThreadId) -> Result<()> {
        self.db
            .write(move |tx| -> rusqlite::Result<()> {
                if corra_core::threads::thread(tx, thread)?.is_some() {
                    corra_core::changes::note(tx, ChangeKind::Thread, thread)?;
                }
                Ok(())
            })
            .await
    }

    async fn apply_copy_change(
        self: &Arc<Self>,
        machine: MachineId,
        raw_at: &str,
        change: CopyChange,
    ) -> Result<()> {
        let parsed = raw_at
            .parse::<Hlc>()
            .map_err(|e| anyhow!("bad change time: {e}"))?;
        let thread = match &change {
            CopyChange::Update { thread, .. } | CopyChange::Delete { thread } => *thread,
        };
        let Some(t) = self.db.thread(thread).await? else {
            let gone: bool = self
                .db
                .read(move |c| {
                    c.query_row(
                        "SELECT EXISTS (SELECT 1 FROM thread_gone WHERE thread = ?1)",
                        [thread.to_string()],
                        |r| r.get(0),
                    )
                })
                .await?;
            if gone {
                return Ok(());
            }
            bail!("no such thread");
        };
        if t.machine != Some(machine) {
            bail!("thread belongs to another machine");
        }
        let at = self.db.admit(&parsed, now_ms(), 60_000);
        match change {
            CopyChange::Update {
                thread,
                title,
                pinned,
                settled,
                hidden,
                settings,
            } => {
                let c = corra_core::ThreadChange {
                    title,
                    pinned,
                    settled,
                    hidden,
                    settings,
                };
                self.change_thread_at(thread, c, Some(at)).await
            }
            CopyChange::Delete { thread } => self.delete_thread_at(thread, Some(at)).await,
        }
    }
}

pub fn input_text(input: &[InputPart]) -> String {
    input
        .iter()
        .filter_map(|p| match p {
            InputPart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn title_from(input: &[InputPart]) -> String {
    let text = input
        .iter()
        .find_map(|p| match p {
            InputPart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .unwrap_or("New thread");
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("New thread")
        .trim();
    let mut out: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        out.push('…');
    }
    out
}

fn valid_hash(value: Option<String>) -> Option<String> {
    let value = value?.trim().to_ascii_lowercase();
    if value.len() == 64
        && value.bytes().all(|b| b.is_ascii_hexdigit())
        && value.bytes().any(|b| b != b'0')
    {
        Some(value)
    } else {
        None
    }
}

pub fn hash_token(token: &str) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(token.as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn const_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

pub fn new_token(prefix: &str) -> String {
    use rand::RngExt;
    let mut bytes = [0u8; 32];
    rand::rng().fill(&mut bytes);
    use base64::Engine;
    format!(
        "{prefix}_{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) async fn hub_with(memory: u64, data: &std::path::Path) -> HubRef {
        let db = Db::open(
            &data.join("corra.db"),
            crate::db::Checkpoints::Sqlite,
            || {},
        )
        .unwrap();
        let secrets = crate::secrets::Secrets::open(db.clone(), data)
            .await
            .unwrap();
        Hub::for_host(
            corra_host::Host { cores: 1, memory },
            db,
            Providers::new("http://127.0.0.1".into()),
            secrets,
            data.to_path_buf(),
            crate::blobs::Store::new(data, None),
        )
    }

    fn completed(outcome: TurnOutcome) -> Event {
        Event::TurnCompleted {
            turn: "t".into(),
            outcome,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        }
    }

    fn resolved() -> Event {
        Event::RequestResolved {
            id: "r".into(),
            response: RequestResponse::CANCELLED,
        }
    }

    #[test]
    fn a_thread_moves_through_its_turns_by_its_events() {
        let next = |now, e: &Event, settled| {
            runner::status_after(now, e, settled).map(|n| (n.status, n.drain))
        };
        let started = Event::TurnStarted {
            turn: "t".into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        };
        assert_eq!(
            next(ThreadStatus::Starting, &started, None),
            Some((ThreadStatus::Running, false))
        );
        assert_eq!(
            next(ThreadStatus::Running, &completed(TurnOutcome::Failed), None),
            Some((ThreadStatus::Error, false))
        );
        assert_eq!(
            next(
                ThreadStatus::Running,
                &completed(TurnOutcome::Interrupted),
                None
            ),
            Some((ThreadStatus::Idle, false))
        );
        let idle = Some((ThreadStatus::Idle, Some(TurnOutcome::Completed)));
        assert_eq!(
            next(ThreadStatus::Waiting, &resolved(), idle),
            Some((ThreadStatus::Idle, true))
        );
        assert_eq!(
            next(ThreadStatus::Starting, &resolved(), idle),
            Some((ThreadStatus::Starting, false))
        );
        let failed = Some((ThreadStatus::Idle, Some(TurnOutcome::Failed)));
        assert_eq!(
            next(ThreadStatus::Waiting, &resolved(), failed),
            Some((ThreadStatus::Idle, false))
        );
        let waiting = Some((ThreadStatus::Waiting, None));
        assert_eq!(
            next(ThreadStatus::Waiting, &resolved(), waiting),
            Some((ThreadStatus::Waiting, false))
        );
        let notice = Event::Notice {
            level: NoticeLevel::Info,
            text: "hi".into(),
        };
        assert_eq!(next(ThreadStatus::Running, &notice, None), None);
    }
}
