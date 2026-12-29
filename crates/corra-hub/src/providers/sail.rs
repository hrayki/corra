use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use base64::Engine;
use corra_proto::{Machine, MachineId};
use reqwest::Method;
use serde_json::{Map, Value, json};

use super::http::{
    Api, ApiError, code_of, env_map, every_page, secret, status_of, unless_gone, with_body,
};
use super::{
    BASE_DOCKERFILE, CreateRequest, Credential, Description, DiskRange, Kind, Limits, MachineGone,
    Provider, ProviderStatus, hub_tag, tell_stage,
};
use crate::hub::Hub;
use crate::timestamps::{parse_rfc3339_ms, rfc3339};

const API: &str = "https://sailbox-api.sailresearch.com/v1";
const APPS: &str = "https://api.sailresearch.com/v1";
const BILLING: &str = "https://app.sailresearch.com/billing";
const NAME: &str = "Sail";
const KEY: &str = "sail.api_key";
const REGION: &str = "us-east";
const SDK: &str = "sail==0.26.0";
const CPUS: &[u32] = &[1, 2, 4, 8, 16, 32, 64];
const MEMORY_GB: &[u32] = &[4, 8, 16, 32, 64, 128, 256];
pub const DEFAULT_DISK_GB: u32 = 128;
const BUILD_IMAGE: &str = "set -e; python3 -m pip install -q --break-system-packages --root-user-action=ignore \"$SAIL_SDK\"; exec python3 -c 'import os, sail; sail.Image.from_dockerfile(contents=os.environ[\"DOCKERFILE\"]).with_systemd().build()'";
const START_RUNNER: &str = "set -e; umask 077; f=/etc/corra/runner.env; mkdir -p /etc/corra; printf 'CORRA_HUB=%s\\nCORRA_TOKEN=%s\\n' \"$CORRA_HUB\" \"$CORRA_TOKEN\" > $f.new; if cmp -s $f $f.new; then rm $f.new; systemctl start corra-runner; else mv $f.new $f; systemctl restart corra-runner; fi";

#[derive(Debug, Clone, Copy)]
pub struct Waits {
    pub poll: Duration,
    pub retry: Duration,
    pub settle: Duration,
    pub build: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Waits {
            poll: Duration::from_secs(1),
            retry: Duration::from_secs(2),
            settle: Duration::from_secs(10 * 60),
            build: Duration::from_secs(45 * 60),
        }
    }
}

pub struct Sail {
    api: String,
    apps: String,
    http: Api,
    waits: Waits,
    building: tokio::sync::Mutex<()>,
}

impl Default for Sail {
    fn default() -> Self {
        Self::new()
    }
}

impl Sail {
    pub fn new() -> Self {
        Self::with_urls(API, APPS, Waits::default())
    }

    pub fn with_urls(api: &str, apps: &str, waits: Waits) -> Self {
        Sail {
            api: api.trim_end_matches('/').to_string(),
            apps: apps.trim_end_matches('/').to_string(),
            http: Api::new(NAME, waits.retry).repeating(),
            waits,
            building: tokio::sync::Mutex::new(()),
        }
    }

    async fn call(
        &self,
        hub: &Hub,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        let key = secret(hub, KEY).await?;
        let url = format!("{}{path}", self.api);
        self.http
            .call(hub.provider_http(), |c| {
                with_body(
                    c.request(method.clone(), &url).bearer_auth(&key),
                    body.as_ref(),
                )
            })
            .await
            .map_err(plainly)
    }

    async fn sailbox(&self, hub: &Hub, id: &str) -> Result<Value> {
        self.call(hub, Method::GET, &format!("/sailboxes/{id}"), None)
            .await
    }

    async fn act(&self, hub: &Hub, id: &str, action: &str, body: Option<Value>) -> Result<Value> {
        let v = self
            .call(
                hub,
                Method::POST,
                &format!("/sailboxes/{id}/{action}"),
                body,
            )
            .await?;
        self.settled(hub, id, v).await
    }

    async fn settled(&self, hub: &Hub, id: &str, mut v: Value) -> Result<Value> {
        let deadline = tokio::time::Instant::now() + self.waits.settle;
        while let Some(doing) = text(&v, "status").filter(|s| passing(s)) {
            if tokio::time::Instant::now() >= deadline {
                bail!("the Sail machine is still {doing}; try again in a few minutes");
            }
            tokio::time::sleep(self.waits.poll).await;
            v = self.sailbox(hub, id).await?;
        }
        Ok(v)
    }

    async fn app(&self, hub: &Hub, make: bool) -> Result<Option<String>> {
        let key = secret(hub, KEY).await?;
        let url = format!("{}/apps/find", self.apps);
        let body = json!({
            "name": format!("corra-{}", hub_tag(hub).await?),
            "mint_if_missing": make,
        });
        let found = self
            .http
            .call(hub.provider_http(), |c| {
                c.post(&url).bearer_auth(&key).json(&body)
            })
            .await
            .map_err(plainly);
        let Some(v) = unless_gone(found)? else {
            return Ok(None);
        };
        text(&v, "id")
            .map(|id| Some(id.to_string()))
            .ok_or_else(|| anyhow!("Sail sent an app with no id"))
    }

    async fn run(
        &self,
        hub: &Hub,
        id: &str,
        script: &str,
        env: Map<String, Value>,
        limit: Duration,
    ) -> Result<()> {
        let key = secret(hub, KEY).await?;
        let url = format!("{}/sailboxes/{id}/exec", self.api);
        let body = json!({
            "command": ["bash", "-c", script],
            "env": env,
            "timeout": limit.as_secs(),
        });
        let out = self
            .http
            .call(hub.provider_http(), |c| {
                c.post(&url)
                    .bearer_auth(&key)
                    .timeout(limit + Duration::from_secs(60))
                    .json(&body)
            })
            .await
            .map_err(plainly)?;
        let events = out.as_str().map_or_else(|| out.to_string(), String::from);
        outcome(&events).map_err(|why| anyhow!(why))
    }

    async fn build(&self, hub: &Hub, app: &str) -> Result<()> {
        let made = self
            .call(
                hub,
                Method::POST,
                "/sailboxes",
                Some(json!({
                    "app_id": app,
                    "name": "corra-image-builder",
                    "external_id": "image-builder",
                    "region": REGION,
                    "image": { "base": "BASE_IMAGE_DEBIAN" },
                    "vcpu_count": 2,
                    "memory_limit_gib": 4,
                    "state_disk_limit_gib": 8,
                    "auto_sleep": { "automatic": false },
                    "max_lifetime_seconds": self.waits.build.as_secs() + 600,
                })),
            )
            .await?;
        let id = id_of(&made)?;
        let built = async {
            self.first_up(hub, &id, made).await?;
            let mut env = Map::new();
            env.insert("SAIL_API_KEY".into(), secret(hub, KEY).await?.into());
            env.insert("SAIL_SDK".into(), SDK.into());
            env.insert("DOCKERFILE".into(), dockerfile().into());
            self.run(hub, &id, BUILD_IMAGE, env, self.waits.build).await
        }
        .await;
        self.destroy_unstarted(hub, &id).await;
        built.map_err(|e| {
            anyhow!("Sail couldn't build the image Corra's machines start from: {e:#}")
        })
    }

    async fn make(&self, hub: &Hub, machine: MachineId, app: &str, body: &Value) -> Result<Value> {
        let post = || self.call(hub, Method::POST, "/sailboxes", Some(body.clone()));
        match post().await {
            Err(e) if not_built(&e) => {}
            r => return r,
        }
        tell_stage(
            hub,
            machine,
            "Building the image Sail's machines start from, which takes a minute or two the first time…",
        )
        .await;
        let _building = self.building.lock().await;
        match post().await {
            Err(e) if not_built(&e) => {}
            r => return r,
        }
        self.build(hub, app).await?;
        tell_stage(hub, machine, "Starting Sail machine…").await;
        post().await
    }

    async fn resume(&self, hub: &Hub, id: &str) -> Result<Value> {
        let v = self
            .call(hub, Method::POST, &format!("/sailboxes/{id}/resume"), None)
            .await?;
        if text(&v, "resume_state") == Some("terminal_unavailable") {
            return Err(cant_come_back(&v));
        }
        self.settled(hub, id, v).await
    }

    async fn first_up(&self, hub: &Hub, id: &str, made: Value) -> Result<()> {
        let v = self.settled(hub, id, made).await?;
        match text(&v, "status") {
            Some("failed" | "terminated") if !no_room(&v) => {
                bail!("Sail couldn't start this machine ({})", reason(&v))
            }
            _ => self.up(hub, id, v).await,
        }
    }

    async fn up(&self, hub: &Hub, id: &str, v: Value) -> Result<()> {
        let v = self.settled(hub, id, v).await?;
        let v = match status_from(&v)? {
            ProviderStatus::Stopped => self.resume(hub, id).await?,
            ProviderStatus::Running | ProviderStatus::Gone => v,
        };
        match status_from(&v)? {
            ProviderStatus::Running => Ok(()),
            ProviderStatus::Stopped | ProviderStatus::Gone => Err(why_not(&v)),
        }
    }

    async fn resize(&self, hub: &Hub, id: &str, req: &CreateRequest) -> Result<()> {
        let now = self.sailbox(hub, id).await?;
        let Some(limits) = new_limits(&now, req) else {
            return Ok(());
        };
        let v = self.act(hub, id, "set-limits", Some(limits)).await?;
        self.up(hub, id, v).await
    }

    async fn start_runner(&self, hub: &Hub, id: &str, env: &[(String, String)]) -> Result<()> {
        self.run(
            hub,
            id,
            START_RUNNER,
            env_map(env),
            Duration::from_secs(180),
        )
        .await
        .map_err(|e| anyhow!("the runner didn't start on the Sail machine: {e:#}"))
    }
}

fn text<'a>(v: &'a Value, field: &str) -> Option<&'a str> {
    v[field].as_str().filter(|s| !s.is_empty())
}

fn id_of(v: &Value) -> Result<String> {
    text(v, "sailbox_id")
        .map(String::from)
        .ok_or_else(|| anyhow!("Sail sent a machine with no id"))
}

fn passing(status: &str) -> bool {
    matches!(status, "creating" | "pausing" | "resuming" | "terminating")
}

fn not_built(e: &anyhow::Error) -> bool {
    status_of(e) == Some(409)
        && code_of(e) == Some("failed_precondition")
        && e.downcast_ref::<ApiError>()
            .is_some_and(|a| a.message.contains("has not been built"))
}

fn plainly(e: anyhow::Error) -> anyhow::Error {
    let mut e = match e.downcast::<ApiError>() {
        Ok(e) => e,
        Err(e) if e.is::<reqwest::Error>() => {
            return anyhow!(
                "Corra can't reach Sail right now ({}). Try again in a few minutes.",
                e.root_cause()
            );
        }
        Err(e) => return e,
    };
    let said = &e.message;
    e.plain = match e.status {
        401 | 403 => Some(format!(
            "Sail refused the API key ({said}). Put one that works in Settings › Accounts, then try again."
        )),
        402 => Some(format!(
            "your Sail account is out of credit, so its machines can't run. Add some at {BILLING}, then try again."
        )),
        429 | 502 | 503 | 504 => Some(format!(
            "Sail can't take this right now ({said}). Try again in a few minutes."
        )),
        _ => None,
    };
    e.into()
}

fn reason(v: &Value) -> &str {
    text(v, "error_message").unwrap_or("Sail gave no reason")
}

fn no_room(v: &Value) -> bool {
    text(v, "reason") == Some("capacity_unavailable")
}

fn cant_come_back(v: &Value) -> anyhow::Error {
    MachineGone(format!(
        "Sail can't bring this machine back ({})",
        reason(v)
    ))
    .into()
}

fn why_not(v: &Value) -> anyhow::Error {
    if no_room(v) {
        return anyhow!(
            "Sail has no room for a machine this size right now. Try again in a few minutes, or pick a smaller size in the project."
        );
    }
    match text(v, "status") {
        Some("failed" | "terminated") => cant_come_back(v),
        status => anyhow!(
            "the Sail machine is {}, not running ({})",
            status.unwrap_or("in no state Sail names"),
            reason(v)
        ),
    }
}

fn status_from(v: &Value) -> Result<ProviderStatus> {
    Ok(match text(v, "status").unwrap_or_default() {
        "creating" | "running" | "resuming" => ProviderStatus::Running,
        "pausing" | "paused" | "sleeping" => ProviderStatus::Stopped,
        "terminating" | "terminated" | "failed" => ProviderStatus::Gone,
        other => bail!("Sail sent a machine status Corra doesn't know: {other:?}"),
    })
}

fn new_limits(now: &Value, req: &CreateRequest) -> Option<Value> {
    let mut change = Map::new();
    if now["vcpu_count"].as_u64() != Some(u64::from(req.size.cpu)) {
        change.insert("vcpu_count".into(), req.size.cpu.into());
    }
    if now["memory_mib"].as_u64() != Some(u64::from(req.size.memory_gb) * 1024) {
        change.insert("memory_limit_gib".into(), req.size.memory_gb.into());
    }
    if let Some(disk) = req.disk_gb
        && now["state_disk_size_gib"]
            .as_u64()
            .is_some_and(|d| d < u64::from(disk))
    {
        change.insert("state_disk_limit_gib".into(), disk.into());
    }
    (!change.is_empty()).then_some(Value::Object(change))
}

fn outcome(events: &str) -> std::result::Result<(), String> {
    let mut said = String::new();
    for line in events.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match text(&v, "type") {
            Some("stdout" | "stderr") => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(text(&v, "data").unwrap_or_default())
                    .unwrap_or_default();
                said.push_str(&String::from_utf8_lossy(&bytes));
            }
            Some("error") => {
                return Err(text(&v, "message")
                    .or(text(&v, "error_code"))
                    .unwrap_or("Sail gave no reason")
                    .to_string());
            }
            Some("exit") if v["return_code"].as_i64() == Some(0) => return Ok(()),
            Some("exit") => {
                let last = said.lines().rev().find(|l| !l.trim().is_empty());
                return Err(match (text(&v, "status"), last) {
                    (_, Some(last)) => last.trim().to_string(),
                    (Some(status), None) => format!("the command {status}"),
                    (None, None) => "the command failed".into(),
                });
            }
            _ => {}
        }
    }
    Err("Sail stopped answering before it was done".into())
}

pub fn dockerfile() -> String {
    format!(
        "{}\nCOPY <<'EOF' /etc/systemd/system/corra-runner.service\n{}EOF\n\
         RUN cd /etc/systemd/system && mkdir -p multi-user.target.wants && ln -s ../corra-runner.service multi-user.target.wants/ && ln -sf /dev/null apt-daily.timer && ln -sf /dev/null apt-daily-upgrade.timer && printf '#!/bin/sh\\nexit 0\\n' > /usr/sbin/policy-rc.d && chmod +x /usr/sbin/policy-rc.d\n",
        BASE_DOCKERFILE.trim_end(),
        super::runner_unit()
    )
}

impl Sail {
    async fn listed(
        &self,
        hub: &Hub,
        wanted: impl Fn(&Value) -> bool + Send + Sync,
    ) -> Result<Vec<String>> {
        let wanted = &wanted;
        let Some(app) = self.app(hub, false).await? else {
            return Ok(vec![]);
        };
        let app = &app;
        every_page(|next| {
            Box::pin(async move {
                let offset: usize = next.and_then(|n| n.parse().ok()).unwrap_or(0);
                let page = self
                    .call(
                        hub,
                        Method::GET,
                        &format!(
                            "/sailboxes?app={app}&exclude_status=terminating,terminated&limit=100&offset={offset}"
                        ),
                        None,
                    )
                    .await?;
                let all: Vec<&Value> = page["data"].as_array().into_iter().flatten().collect();
                let ids = all
                    .iter()
                    .filter(|b| wanted(b))
                    .filter_map(|b| text(b, "sailbox_id").map(String::from))
                    .collect();
                let more = page["has_more"] == true && !all.is_empty();
                let next = more.then(|| (offset + all.len()).to_string());
                Ok((ids, next))
            })
        })
        .await
    }
}

#[async_trait]
impl Provider for Sail {
    fn name(&self) -> &'static str {
        "sail"
    }

    fn describe(&self) -> Description {
        Description {
            label: NAME,
            about: "Cloud machines billed on the CPU, memory and disk they use.",
            keys_url: Some("https://app.sailresearch.com"),
            credentials: &[Credential {
                name: KEY,
                label: "API key",
                hint: "From the Sail dashboard; it starts with sk_.",
                optional: false,
                check: None,
            }],
            kinds: vec![
                Kind {
                    name: "vm",
                    label: "VM",
                    about: "A full Linux machine: Docker, FUSE and systemd all work.",
                    limits: Some(Limits {
                        cpus: CPUS,
                        memory_gb: MEMORY_GB,
                        sizes: &[],
                        default_size: Some("8x16"),
                        disk_gb: Some(DiskRange {
                            min_gb: 8,
                            max_gb: 1024,
                            default_gb: DEFAULT_DISK_GB,
                        }),
                        disk_shapes: &[],
                    }),
                    sleeps: "It's paused with its memory and disk, and costs nothing.",
                    max_hours: None,
                }
                .into(),
            ],
            listed: true,
        }
    }

    fn creates_machines(&self) -> bool {
        true
    }

    fn billed(&self) -> String {
        format!(
            "Starts small and grows on demand up to this. Billed for what it uses while awake: ${} per CPU-hour, ${} per GB-hour of memory and ${} per GB-hour of disk. Asleep it costs nothing.",
            crate::pricing::SAIL_CPU.usd,
            crate::pricing::SAIL_MEMORY.usd,
            crate::pricing::SAIL_DISK.usd
        )
    }

    fn tells_its_bill(&self) -> bool {
        true
    }

    async fn bill(&self, hub: &Hub, from: i64, to: i64) -> Result<Vec<(i64, f64)>> {
        let Some(app) = self.app(hub, false).await? else {
            return Ok(vec![]);
        };
        let (from, to) = (rfc3339(from)?, rfc3339(to)?);
        let path =
            format!("/sailboxes/spend?app_id={app}&from={from}&to={to}&group_by=hour&limit=1000");
        let spent = self.call(hub, Method::GET, &path, None).await?;
        if spent["pricing_configured"] != true || spent["has_more"] == true {
            bail!("Sail sent an incomplete bill");
        }
        spent["groups"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|hour| {
                let at = text(hour, "start_at").and_then(parse_rfc3339_ms);
                let nanos = hour["cost_usd_nanos"].as_f64();
                at.zip(nanos)
                    .map(|(at, nanos)| (at / 1000, nanos / 1e9))
                    .ok_or_else(|| anyhow!("Sail sent an hour Corra can't read: {hour}"))
            })
            .collect()
    }

    async fn verify(&self, hub: &Hub, name: &str, value: &str) -> Result<()> {
        if name != KEY {
            return Ok(());
        }
        let url = format!("{}/whoami", self.api);
        let asked = self
            .http
            .call(hub.provider_http(), |c| c.get(&url).bearer_auth(value))
            .await;
        match asked {
            Ok(_) => Ok(()),
            Err(e) if matches!(status_of(&e), Some(401 | 403)) => {
                bail!(
                    "Sail didn't accept this key. Copy it again, or make a new one in its dashboard."
                )
            }
            Err(e) => bail!("Corra couldn't check this key with Sail, so it isn't saved: {e:#}"),
        }
    }

    async fn create(&self, hub: &Hub, req: CreateRequest) -> Result<String> {
        let app = self
            .app(hub, true)
            .await?
            .ok_or_else(|| anyhow!("Sail didn't make an app for this hub"))?;
        let body = json!({
            "app_id": app,
            "name": req.name,
            "external_id": req.machine.to_string(),
            "region": REGION,
            "image": { "dockerfile": { "dockerfile": dockerfile() }, "systemd": true },
            "vcpu_count": req.size.cpu,
            "memory_limit_gib": req.size.memory_gb,
            "state_disk_limit_gib": req.disk_gb.unwrap_or(DEFAULT_DISK_GB),
            "auto_sleep": { "automatic": false },
        });
        let made = self.make(hub, req.machine, &app, &body).await?;
        let id = id_of(&made)?;
        let started = async {
            self.first_up(hub, &id, made).await?;
            self.start_runner(hub, &id, &req.env).await
        }
        .await;
        if let Err(e) = started {
            self.destroy_unstarted(hub, &id).await;
            return Err(e);
        }
        Ok(id)
    }

    fn sleeps(&self) -> bool {
        true
    }

    fn sleep_keeps_machine(&self) -> bool {
        true
    }

    async fn sleep(&self, hub: &Hub, provider_ref: &str) -> Result<String> {
        let v = self.act(hub, provider_ref, "pause", None).await?;
        match status_from(&v)? {
            ProviderStatus::Stopped => Ok(provider_ref.to_string()),
            ProviderStatus::Running | ProviderStatus::Gone => Err(why_not(&v)),
        }
    }

    async fn wake(&self, hub: &Hub, sleep_ref: &str, req: CreateRequest) -> Result<String> {
        let v = self.resume(hub, sleep_ref).await?;
        self.up(hub, sleep_ref, v).await?;
        self.resize(hub, sleep_ref, &req).await?;
        self.start_runner(hub, sleep_ref, &req.env).await?;
        Ok(sleep_ref.to_string())
    }

    async fn forget(&self, hub: &Hub, sleep_ref: &str) -> Result<()> {
        self.destroy(hub, sleep_ref).await
    }

    async fn running(&self, hub: &Hub) -> Result<Vec<String>> {
        self.listed(hub, |_| true).await
    }

    async fn find(&self, hub: &Hub, m: &Machine) -> Result<Option<String>> {
        let id = m.id.to_string();
        let ours = |b: &Value| text(b, "external_id") == Some(&id);
        Ok(self.listed(hub, ours).await?.pop())
    }

    async fn destroy(&self, hub: &Hub, provider_ref: &str) -> Result<()> {
        unless_gone(self.act(hub, provider_ref, "terminate", None).await)?;
        Ok(())
    }

    async fn status(&self, hub: &Hub, provider_ref: &str) -> Result<ProviderStatus> {
        match unless_gone(self.sailbox(hub, provider_ref).await) {
            Ok(None) => Ok(ProviderStatus::Gone),
            Ok(Some(v)) => status_from(&v),
            Err(e) if status_of(&e) == Some(402) => Ok(ProviderStatus::Stopped),
            Err(e) => Err(e),
        }
    }
}
