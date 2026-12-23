use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use reqwest::Method;
use serde_json::{Value, json};

use super::http::{Api, secret, unless_gone, with_body};
use super::{
    BASE_DOCKERFILE, CreateRequest, Credential, Description, Kind, Limits, Provider,
    ProviderStatus, ShapeDiskRange, boot_command, dns_name, hub_tag,
};
use crate::hub::Hub;
use corra_proto::Machine;

const API: &str = "https://api.agent37.com/v1";
const SANDBOX: &str = "https://sandbox.agent37.app/v1";
const NAME: &str = "Agent37";
const CONTAINER_CPUS: &[u32] = &[2, 4];
const CONTAINER_MEMORY_GB: &[u32] = &[4, 8, 16, 32];
const CONTAINER_SHAPES: &[&str] = &["2x4", "4x8", "4x16", "4x32"];
const VM_CPUS: &[u32] = &[2, 4, 8];
const VM_MEMORY_GB: &[u32] = &[4, 8, 16, 32, 64];
const VM_SHAPES: &[&str] = &["2x4", "2x8", "4x8", "4x16", "4x32", "8x32", "8x64"];
const PERFORMANCE_CPUS: &[u32] = &[2, 4, 8];
const PERFORMANCE_MEMORY_GB: &[u32] = &[4, 8, 16, 32, 64];
const PERFORMANCE_SHAPES: &[&str] = &["2x4", "4x8", "4x16", "4x32", "8x64"];
const VM_DISK_GB: u32 = 40;
const CONTAINER_DISK_SHAPES: &[ShapeDiskRange] = &[
    ShapeDiskRange {
        size: "2x4",
        min_gb: 2,
        max_gb: 12,
        default_gb: 12,
    },
    ShapeDiskRange {
        size: "4x8",
        min_gb: 2,
        max_gb: 20,
        default_gb: 20,
    },
    ShapeDiskRange {
        size: "4x16",
        min_gb: 2,
        max_gb: 40,
        default_gb: 40,
    },
    ShapeDiskRange {
        size: "4x32",
        min_gb: 2,
        max_gb: 80,
        default_gb: 40,
    },
];
const VM_DISK_SHAPES: &[ShapeDiskRange] = &[
    ShapeDiskRange {
        size: "2x4",
        min_gb: 2,
        max_gb: 60,
        default_gb: 40,
    },
    ShapeDiskRange {
        size: "2x8",
        min_gb: 2,
        max_gb: 100,
        default_gb: 40,
    },
    ShapeDiskRange {
        size: "4x8",
        min_gb: 2,
        max_gb: 100,
        default_gb: 40,
    },
    ShapeDiskRange {
        size: "4x16",
        min_gb: 2,
        max_gb: 100,
        default_gb: 40,
    },
    ShapeDiskRange {
        size: "4x32",
        min_gb: 2,
        max_gb: 100,
        default_gb: 40,
    },
    ShapeDiskRange {
        size: "8x32",
        min_gb: 2,
        max_gb: 100,
        default_gb: 40,
    },
    ShapeDiskRange {
        size: "8x64",
        min_gb: 2,
        max_gb: 100,
        default_gb: 40,
    },
];
const PERFORMANCE_DISK_SHAPES: &[ShapeDiskRange] = &[
    ShapeDiskRange {
        size: "2x4",
        min_gb: 2,
        max_gb: 60,
        default_gb: 40,
    },
    ShapeDiskRange {
        size: "4x8",
        min_gb: 2,
        max_gb: 100,
        default_gb: 40,
    },
    ShapeDiskRange {
        size: "4x16",
        min_gb: 2,
        max_gb: 100,
        default_gb: 40,
    },
    ShapeDiskRange {
        size: "4x32",
        min_gb: 2,
        max_gb: 100,
        default_gb: 40,
    },
    ShapeDiskRange {
        size: "8x64",
        min_gb: 2,
        max_gb: 100,
        default_gb: 40,
    },
];
const ANDROID_DISK_GB: u32 = 20;
pub const ANDROID_TEMPLATE: &str = "agent37-android";
const ANDROID_RUNNER_ONCE_SCRIPT: &str = "set -e; b=\"$HOME/.local/bin\"; mkdir -p \"$b\"; exec 9>\"$b/.corra-runner.lock\"; if command -v flock >/dev/null 2>&1; then flock -n 9 || { flock -w 60 9 || :; sleep 1; }; fi; if pgrep -f \"^$b/corra-runner\" >/dev/null 2>&1; then exit 0; fi; curl -fsSL --retry 5 --retry-all-errors -H \"Authorization: Bearer $CORRA_TOKEN\" \"$CORRA_HUB/dist/runner\" -o \"$b/corra-runner.new\"; chmod +x \"$b/corra-runner.new\"; mv -f \"$b/corra-runner.new\" \"$b/corra-runner\"; export PATH=\"$b:$PATH\"; nohup \"$b/corra-runner\" >/dev/null 2>&1 </dev/null 9>&- &";
const BASE_RUNNER_ONCE_SCRIPT: &str = "set -e; exec 9>\"/usr/local/bin/.corra-runner.lock\"; if command -v flock >/dev/null 2>&1; then flock -n 9 || { flock -w 60 9 || :; sleep 1; }; fi; if pgrep -f \"^/usr/local/bin/corra-runner\" >/dev/null 2>&1; then exit 0; fi; curl -fsSL --retry 5 --retry-all-errors -H \"Authorization: Bearer $CORRA_TOKEN\" \"$CORRA_HUB/dist/runner\" -o /usr/local/bin/corra-runner.new; chmod +x /usr/local/bin/corra-runner.new; mv -f /usr/local/bin/corra-runner.new /usr/local/bin/corra-runner; nohup /usr/local/bin/corra-runner >/dev/null 2>&1 </dev/null 9>&- &";

#[derive(Debug, Clone, Copy)]
pub struct Waits {
    pub poll: Duration,
    pub build: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Waits {
            poll: Duration::from_secs(5),
            build: Duration::from_secs(50 * 60),
        }
    }
}

struct Call<'a> {
    base: &'a str,
    sandbox: bool,
    method: Method,
    path: &'a str,
    body: Option<Value>,
    headers: Vec<(&'static str, String)>,
}

pub struct Agent37 {
    api: String,
    sandbox: String,
    http: Api,
    waits: Waits,
    building: tokio::sync::Mutex<()>,
}

impl Default for Agent37 {
    fn default() -> Self {
        Self::new()
    }
}

impl Agent37 {
    pub fn new() -> Self {
        Agent37::with_urls(API, SANDBOX, Waits::default())
    }

    pub fn with_api(api: &str, poll: Duration) -> Self {
        Agent37::with_urls(
            api,
            api,
            Waits {
                poll,
                ..Waits::default()
            },
        )
    }

    pub fn with_urls(api: &str, sandbox: &str, waits: Waits) -> Self {
        Agent37 {
            api: api.trim_end_matches('/').to_string(),
            sandbox: sandbox.trim_end_matches('/').to_string(),
            http: Api::new(NAME, waits.poll),
            waits,
            building: tokio::sync::Mutex::new(()),
        }
    }

    async fn call(&self, hub: &Hub, request: Call<'_>) -> Result<Value> {
        let url = format!("{}{}", request.base, request.path);
        let key: String = secret(hub, "agent37.key")
            .await?
            .split_whitespace()
            .collect();
        self.http
            .call(hub.provider_http(), |c| {
                let mut rb = c.request(request.method.clone(), &url);
                rb = if request.sandbox {
                    rb.header("X-Agent37-Key", &key)
                } else {
                    rb.bearer_auth(&key)
                };
                rb = with_body(rb, request.body.as_ref());
                for (name, value) in &request.headers {
                    rb = rb.header(*name, value);
                }
                rb
            })
            .await
    }

    async fn api(
        &self,
        hub: &Hub,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        self.call(
            hub,
            Call {
                base: &self.api,
                sandbox: false,
                method,
                path,
                body,
                headers: vec![],
            },
        )
        .await
    }

    async fn api_with_headers(
        &self,
        hub: &Hub,
        method: Method,
        path: &str,
        body: Option<Value>,
        headers: &[(&'static str, String)],
    ) -> Result<Value> {
        self.call(
            hub,
            Call {
                base: &self.api,
                sandbox: false,
                method,
                path,
                body,
                headers: headers.to_vec(),
            },
        )
        .await
    }

    async fn exec(&self, hub: &Hub, id: &str, body: Value) -> Result<Value> {
        self.call(
            hub,
            Call {
                base: &self.sandbox,
                sandbox: true,
                method: Method::POST,
                path: &format!("/instances/{id}/exec"),
                body: Some(body),
                headers: vec![],
            },
        )
        .await
    }

    async fn edit_env(&self, hub: &Hub, id: &str, env: &[(String, String)]) -> Result<()> {
        if env.is_empty() {
            return Ok(());
        }
        let env: serde_json::Map<String, Value> =
            env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        self.api(
            hub,
            Method::PATCH,
            &format!("/instances/{id}"),
            Some(json!({ "env": env })),
        )
        .await?;
        Ok(())
    }

    async fn remember_env(&self, hub: &Hub, id: &str, fingerprint: &str) {
        if let Err(e) = hub
            .db()
            .set_provider_env(self.name(), id, fingerprint)
            .await
        {
            tracing::warn!(instance = %id, "couldn't record the instance's environment: {e:#}");
        }
    }

    fn resize_plan(current: &Value, req: &CreateRequest) -> Option<(u32, u32, u32)> {
        let resources = &current["resources"];
        let cpu = resources["cpu"].as_u64().map(|v| v as u32);
        let memory = resources["memory"].as_u64().map(|v| v as u32);
        let current_disk = resources["disk"].as_u64().map(|v| v as u32);
        let want_memory = req.size.memory_gb;
        let want_disk = instance_disk_gb(&req.kind, want_memory, req.disk_gb);
        let disk = current_disk.map_or(want_disk, |d| d.max(want_disk));
        let needs = cpu != Some(req.size.cpu)
            || memory != Some(want_memory)
            || current_disk.is_some_and(|d| d < want_disk);
        needs.then_some((req.size.cpu, want_memory, disk))
    }

    async fn resize_if_needed(
        &self,
        hub: &Hub,
        id: &str,
        current: &Value,
        req: &CreateRequest,
    ) -> Result<Option<Value>> {
        let Some((cpu, memory, disk)) = Self::resize_plan(current, req) else {
            return Ok(None);
        };
        let ack = self
            .api(
                hub,
                Method::POST,
                &format!("/instances/{id}/resize"),
                Some(json!({
                    "cpu": cpu,
                    "memory": memory,
                    "disk": disk
                })),
            )
            .await?;
        Ok(Some(ack))
    }

    async fn wait_running(&self, hub: &Hub, id: &str, mut current: Value) -> Result<Value> {
        let deadline = tokio::time::Instant::now() + self.waits.build;
        loop {
            let status = current["status"].as_str().unwrap_or("running");
            match status {
                "running" => return Ok(current),
                "failed" | "deleted" | "deleting" => {
                    bail!("the Agent37 instance is {status}")
                }
                _ => {}
            }
            if tokio::time::Instant::now() >= deadline {
                bail!("the Agent37 instance didn't become running in time; it's {status}");
            }
            tokio::time::sleep(self.waits.poll).await;
            current = self
                .api(hub, Method::GET, &format!("/instances/{id}"), None)
                .await?;
        }
    }

    async fn start_runner(&self, hub: &Hub, id: &str, current: &Value, script: &str) -> Result<()> {
        self.wait_running(hub, id, current.clone()).await?;
        let answer = self
            .exec(hub, id, json!({ "command": script, "background": false }))
            .await?;
        let code = answer["exit_code"]
            .as_i64()
            .ok_or_else(|| anyhow!("Agent37 didn't report the runner's exit code"))?;
        if code != 0 {
            let why = answer["stderr"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| answer["stdout"].as_str().filter(|s| !s.trim().is_empty()))
                .map(str::trim)
                .unwrap_or("no error output");
            bail!("Agent37 couldn't start the runner (exit code {code}): {why}");
        }
        Ok(())
    }
}

pub fn disk_gb(kind: &str, memory_gb: u32) -> u32 {
    if kind != "container" {
        return VM_DISK_GB;
    }
    match memory_gb {
        0..=4 => 12,
        5..=8 => 20,
        _ => VM_DISK_GB,
    }
}

fn instance_disk_gb(kind: &str, memory_gb: u32, chosen: Option<u32>) -> u32 {
    if kind == "android" {
        ANDROID_DISK_GB
    } else {
        chosen.unwrap_or_else(|| disk_gb(kind, memory_gb))
    }
}

fn dockerfile() -> String {
    let cmd = serde_json::to_string(&boot_command()).unwrap_or_default();
    format!("{}\nCMD {cmd}\n", BASE_DOCKERFILE.trim_end())
}

fn context_tar() -> Result<Vec<u8>> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    let df = dockerfile();
    let mut h = tar::Header::new_gnu();
    h.set_size(df.len() as u64);
    h.set_mode(0o644);
    h.set_cksum();
    tar.append_data(&mut h, "Dockerfile", df.as_bytes())?;
    Ok(tar.into_inner()?.finish()?)
}

fn build_failure(v: &Value) -> String {
    v["error"]["message"]
        .as_str()
        .or_else(|| v["error"].as_str())
        .unwrap_or("unknown")
        .to_string()
}

fn memory_not_restored(v: &Value) -> bool {
    let reason = &v["status_reason"];
    reason["code"].as_str() == Some("memory_not_restored")
        || reason.as_str() == Some("memory_not_restored")
}

fn env_fingerprint(env: &[(String, String)]) -> String {
    let mut pairs: Vec<&(String, String)> = env.iter().collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut bytes = Vec::new();
    for (name, value) in pairs {
        bytes.extend_from_slice(&(name.len() as u64).to_be_bytes());
        bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(&(value.len() as u64).to_be_bytes());
        bytes.extend_from_slice(value.as_bytes());
    }
    crate::blobs::sha256_hex(&bytes)
}

fn status_from(v: &Value) -> Result<ProviderStatus> {
    let status = v["status"].as_str().unwrap_or_default();
    Ok(match status {
        "running" | "starting" | "restarting" | "updating" | "provisioning" | "waking" => {
            ProviderStatus::Running
        }
        "stopping" | "stopped" | "sleeping" | "failed" => ProviderStatus::Stopped,
        "deleted" | "deleting" => ProviderStatus::Gone,
        other => bail!("Agent37 sent an instance status Corra doesn't know: {other:?}"),
    })
}

fn instance_name(machine: &str, hub_tag: &str) -> String {
    let room = 59usize.saturating_sub(hub_tag.len());
    format!("{}-{hub_tag}", dns_name(machine, room))
}

impl Agent37 {
    async fn named(&self, hub: &Hub, wanted: impl Fn(&str) -> bool) -> Result<Vec<String>> {
        let v = self.api(hub, Method::GET, "/instances", None).await?;
        let list = if v.is_array() {
            v
        } else {
            v.get("data")
                .or_else(|| v.get("instances"))
                .cloned()
                .unwrap_or_default()
        };
        Ok(list
            .as_array()
            .into_iter()
            .flatten()
            .filter(|i| i["name"].as_str().is_some_and(&wanted))
            .filter(|i| !matches!(i["status"].as_str(), Some("deleted" | "deleting")))
            .filter_map(|i| i["id"].as_str().map(String::from))
            .collect())
    }
}

#[async_trait]
impl Provider for Agent37 {
    fn name(&self) -> &'static str {
        "agent37"
    }

    fn describe(&self) -> Description {
        Description {
            label: "Agent37",
            about: "Cloud machines billed on their size while awake.",
            keys_url: Some("https://www.agent37.com/dashboard/cloud/api-keys"),
            credentials: &[Credential {
                name: "agent37.key",
                label: "API key",
                hint: "Agent37, Dashboard, Cloud, API keys.",
                optional: false,
                check: None,
            }],
            kinds: vec![
                Kind {
                    name: "vm",
                    label: "VM",
                    about: "A machine with its own kernel, so it can run Docker, databases and the Android phone. Costs 2.5 times a container while awake.",
                    limits: Some(Limits {
                        cpus: VM_CPUS,
                        memory_gb: VM_MEMORY_GB,
                        sizes: VM_SHAPES,
                        default_size: None,
                        disk_gb: None,
                        disk_shapes: VM_DISK_SHAPES,
                    }),
                    sleeps: "It's stopped, and only its disk is billed.",
                    max_hours: None,
                }
                .into(),
                Kind {
                    name: "performance",
                    label: "Performance",
                    about: "A VM whose cores are held for it alone, for builds and other sustained CPU. Costs 4 times a container while awake.",
                    limits: Some(Limits {
                        cpus: PERFORMANCE_CPUS,
                        memory_gb: PERFORMANCE_MEMORY_GB,
                        sizes: PERFORMANCE_SHAPES,
                        default_size: None,
                        disk_gb: None,
                        disk_shapes: PERFORMANCE_DISK_SHAPES,
                    }),
                    sleeps: "It's stopped, and only its disk is billed.",
                    max_hours: None,
                }
                .into(),
                Kind {
                    name: "container",
                    label: "Container",
                    about: "Cheaper than a VM, but it can't run Docker's daemon or the Android phone.",
                    limits: Some(Limits {
                        cpus: CONTAINER_CPUS,
                        memory_gb: CONTAINER_MEMORY_GB,
                        sizes: CONTAINER_SHAPES,
                        default_size: None,
                        disk_gb: None,
                        disk_shapes: CONTAINER_DISK_SHAPES,
                    }),
                    sleeps: "It's stopped, and only its disk is billed.",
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
        "Made at this size and disk, and billed on them while awake; while stopped only its disk is billed. A bigger disk grows at its next wake; a smaller one applies to its next machine.".into()
    }

    async fn base_image(&self, hub: &Hub) -> Result<String> {
        let df = dockerfile();
        let recipe = crate::hub::hash_token(&df);
        if let Some(name) = super::saved_base_image(hub.db(), "agent37", &recipe).await? {
            return Ok(name);
        }
        let _guard = self.building.lock().await;
        if let Some(name) = super::saved_base_image(hub.db(), "agent37", &recipe).await? {
            return Ok(name);
        }
        let name = format!("corra-base-{}", &recipe[..10]);
        let ctx = context_tar()?;
        let b = self
            .api(
                hub,
                Method::POST,
                "/template-builds",
                Some(json!({
                    "name": name,
                    "size_bytes": ctx.len(),
                    "description": "corra machine base"
                })),
            )
            .await?;
        let id = b["id"]
            .as_str()
            .ok_or_else(|| anyhow!("no build id"))?
            .to_string();
        let url = b["upload_url"]
            .as_str()
            .ok_or_else(|| anyhow!("no upload url"))?;
        let r = hub.provider_http().put(url).body(ctx).send().await?;
        if !r.status().is_success() {
            bail!("uploading the build context failed: {}", r.status());
        }
        self.api(
            hub,
            Method::POST,
            &format!("/template-builds/{id}/start"),
            Some(json!({})),
        )
        .await?;
        let deadline = tokio::time::Instant::now() + self.waits.build;
        loop {
            let v = self
                .api(hub, Method::GET, &format!("/template-builds/{id}"), None)
                .await?;
            match v["status"].as_str().unwrap_or("") {
                "succeeded" => {
                    let published = v["template"]["name"]
                        .as_str()
                        .filter(|n| !n.is_empty())
                        .unwrap_or(&name)
                        .to_string();
                    super::save_base_image(hub.db(), "agent37", &recipe, &published).await?;
                    return Ok(published);
                }
                "failed" => bail!("the Agent37 image build failed: {}", build_failure(&v)),
                _ => {}
            }
            if tokio::time::Instant::now() > deadline {
                bail!("the Agent37 image build took too long");
            }
            tokio::time::sleep(self.waits.poll).await;
        }
    }

    async fn create(&self, hub: &Hub, req: CreateRequest) -> Result<String> {
        let machine = req.machine;
        let android = req.kind == "android";
        let template = if android {
            ANDROID_TEMPLATE.to_string()
        } else {
            self.base_image(hub).await?
        };
        let instance_type = match req.kind.as_str() {
            "container" => "default",
            "performance" => "performance",
            _ => "vm",
        };
        let disk = instance_disk_gb(&req.kind, req.size.memory_gb, req.disk_gb);
        let name = instance_name(&req.name, &hub_tag(hub).await);
        let fingerprint = env_fingerprint(&req.env);
        let env: serde_json::Map<String, Value> =
            req.env.into_iter().map(|(k, v)| (k, json!(v))).collect();
        let body = json!({
            "template": template,
            "type": instance_type,
            "resources": {
                "cpu": req.size.cpu,
                "memory": req.size.memory_gb,
                "disk": disk
            },
            "env": env,
            "name": name
        });
        let v = self
            .api_with_headers(
                hub,
                Method::POST,
                "/instances",
                Some(body),
                &[("Idempotency-Key", machine.to_string())],
            )
            .await?;
        let id = v["id"]
            .as_str()
            .ok_or_else(|| anyhow!("no instance id"))?
            .to_string();
        if v["status"]
            .as_str()
            .is_some_and(|s| !matches!(s, "" | "running"))
            && let Err(e) = self.wait_running(hub, &id, v.clone()).await
        {
            self.destroy_unstarted(hub, &id).await;
            return Err(e);
        }
        if android
            && let Err(e) = self
                .start_runner(hub, &id, &v, ANDROID_RUNNER_ONCE_SCRIPT)
                .await
        {
            if let Err(cleanup) = self.destroy(hub, &id).await {
                tracing::warn!(instance = %id, "couldn't delete an Android machine that didn't start: {cleanup:#}");
            }
            return Err(e);
        }
        self.remember_env(hub, &id, &fingerprint).await;
        Ok(id)
    }

    fn sleeps(&self) -> bool {
        true
    }

    fn sleep_keeps_machine(&self) -> bool {
        true
    }

    async fn sleep(&self, hub: &Hub, provider_ref: &str) -> Result<String> {
        self.api(
            hub,
            Method::POST,
            &format!("/instances/{provider_ref}/sleep"),
            None,
        )
        .await?;
        Ok(provider_ref.to_string())
    }

    async fn wake(&self, hub: &Hub, sleep_ref: &str, req: CreateRequest) -> Result<String> {
        let full = self
            .api(hub, Method::GET, &format!("/instances/{sleep_ref}"), None)
            .await?;
        let fingerprint = env_fingerprint(&req.env);
        let saved = match hub.db().provider_env(self.name(), sleep_ref).await {
            Ok(saved) => saved,
            Err(e) => {
                tracing::warn!(instance = %sleep_ref, "couldn't read the instance's recorded environment: {e:#}");
                None
            }
        };
        let env_changed = saved.as_deref() != Some(fingerprint.as_str());
        let size_differs = Self::resize_plan(&full, &req).is_some();
        let restart = env_changed || size_differs;
        if env_changed {
            self.edit_env(hub, sleep_ref, &req.env).await?;
        }
        let action = if restart { "restart" } else { "start" };
        let ack = self
            .api(
                hub,
                Method::POST,
                &format!("/instances/{sleep_ref}/{action}"),
                None,
            )
            .await?;
        let result: Result<()> = async {
            let fresh = restart || memory_not_restored(&ack);
            let current = self.wait_running(hub, sleep_ref, ack).await?;
            let current = self.wait_running(hub, sleep_ref, current).await?;
            let full = self
                .api(hub, Method::GET, &format!("/instances/{sleep_ref}"), None)
                .await?;
            let fresh = fresh || memory_not_restored(&full) || memory_not_restored(&current);
            let (current, resized) =
                match self.resize_if_needed(hub, sleep_ref, &full, &req).await? {
                    Some(ack) => (self.wait_running(hub, sleep_ref, ack).await?, true),
                    None => (full, false),
                };
            if req.kind == "android" || fresh || resized {
                let script = if req.kind == "android" {
                    ANDROID_RUNNER_ONCE_SCRIPT
                } else {
                    BASE_RUNNER_ONCE_SCRIPT
                };
                self.start_runner(hub, sleep_ref, &current, script).await?;
            }
            Ok(())
        }
        .await;
        match result {
            Ok(()) => {
                self.remember_env(hub, sleep_ref, &fingerprint).await;
                Ok(sleep_ref.to_string())
            }
            Err(e) => {
                if let Err(sleep_err) = self.sleep(hub, sleep_ref).await {
                    tracing::warn!(
                        instance = %sleep_ref,
                        "couldn't put a woken Agent37 instance back to sleep: {sleep_err:#}"
                    );
                }
                Err(e)
            }
        }
    }

    async fn forget(&self, hub: &Hub, sleep_ref: &str) -> Result<()> {
        self.destroy(hub, sleep_ref).await
    }

    async fn running(&self, hub: &Hub) -> Result<Vec<String>> {
        let suffix = format!("-{}", hub_tag(hub).await);
        self.named(hub, |n| n.starts_with("corra-") && n.ends_with(&suffix))
            .await
    }

    async fn find(&self, hub: &Hub, m: &Machine) -> Result<Option<String>> {
        let name = instance_name(&m.name, &hub_tag(hub).await);
        Ok(self.named(hub, |n| n == name).await?.pop())
    }

    async fn destroy(&self, hub: &Hub, provider_ref: &str) -> Result<()> {
        unless_gone(
            self.api(
                hub,
                Method::DELETE,
                &format!("/instances/{provider_ref}"),
                None,
            )
            .await,
        )?;
        if let Err(e) = hub.db().clear_provider_env(self.name(), provider_ref).await {
            tracing::warn!(instance = %provider_ref, "couldn't clear the instance's environment record: {e:#}");
        }
        Ok(())
    }

    async fn status(&self, hub: &Hub, provider_ref: &str) -> Result<ProviderStatus> {
        let found = unless_gone(
            self.api(
                hub,
                Method::GET,
                &format!("/instances/{provider_ref}"),
                None,
            )
            .await,
        )?;
        let Some(v) = found else {
            return Ok(ProviderStatus::Gone);
        };
        status_from(&v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::Size;

    fn limits_of(name: &str) -> corra_proto::SizeLimits {
        Agent37::new()
            .describe()
            .kinds
            .into_iter()
            .find(|k| k.name == name)
            .unwrap()
            .limits
            .unwrap()
    }

    fn disk_range_of(limits: &corra_proto::SizeLimits, shape: &str) -> (u32, u32, u32) {
        let range = crate::providers::disk_range(limits, shape).unwrap();
        (range.min_gb, range.max_gb, range.default_gb)
    }

    #[test]
    fn every_container_size_asks_for_a_disk_agent37_allows() {
        let container = limits_of("container");
        let container_max = |memory_gb: u32| match memory_gb {
            4 => 12,
            8 => 20,
            16 => 40,
            32 => 80,
            _ => 0,
        };
        for &shape in CONTAINER_SHAPES {
            assert!(crate::providers::check_limits(&container, shape).is_ok());
            let memory = Size::exact(shape).unwrap().memory_gb;
            let d = disk_gb("container", memory);
            assert!(
                (2..=container_max(memory)).contains(&d),
                "{shape} asks for {d} GB"
            );
            assert_eq!(
                disk_range_of(&container, shape),
                (2, container_max(memory), d),
                "{shape} disk range and default"
            );
            assert!(crate::providers::check_disk(&container, shape, 2).is_ok());
            assert!(crate::providers::check_disk(&container, shape, container_max(memory)).is_ok());
            assert!(
                crate::providers::check_disk(&container, shape, container_max(memory) + 1).is_err()
            );
            assert!(crate::providers::check_disk(&container, shape, 1).is_err());
        }
        for bad in ["2x8", "2x16", "4x4", "8x8", "8x16", "8x64", "lots"] {
            assert!(
                crate::providers::check_limits(&container, bad).is_err(),
                "container accepted {bad}"
            );
        }
        assert_eq!(crate::providers::fit_limits(&container, "2x6"), "4x8");
    }

    #[test]
    fn every_vm_size_asks_for_a_disk_agent37_allows() {
        let vm = limits_of("vm");
        for &shape in VM_SHAPES {
            assert!(crate::providers::check_limits(&vm, shape).is_ok());
            assert_eq!(
                disk_gb("vm", Size::exact(shape).unwrap().memory_gb),
                VM_DISK_GB
            );
            let max = if shape == "2x4" { 60 } else { 100 };
            assert_eq!(disk_range_of(&vm, shape), (2, max, 40), "{shape}");
            assert!(crate::providers::check_disk(&vm, shape, max).is_ok());
            assert!(crate::providers::check_disk(&vm, shape, max + 1).is_err());
        }
        for bad in [
            "2x16", "2x32", "2x64", "4x4", "4x64", "8x4", "8x8", "8x16", "lots",
        ] {
            assert!(
                crate::providers::check_limits(&vm, bad).is_err(),
                "vm accepted {bad}"
            );
        }
        assert_eq!(crate::providers::fit_limits(&vm, "8x8"), "8x32");
        for size in corra_proto::app::phone_sizes() {
            assert!(
                crate::providers::check_limits(&vm, &size).is_ok(),
                "a phone of {size} isn't a vm Agent37 makes"
            );
        }
    }

    #[test]
    fn every_performance_size_asks_for_a_disk_agent37_allows() {
        let performance = limits_of("performance");
        for &shape in PERFORMANCE_SHAPES {
            assert!(crate::providers::check_limits(&performance, shape).is_ok());
            let max = if shape == "2x4" { 60 } else { 100 };
            assert_eq!(disk_range_of(&performance, shape), (2, max, 40), "{shape}");
            assert!(crate::providers::check_disk(&performance, shape, 2).is_ok());
            assert!(crate::providers::check_disk(&performance, shape, max).is_ok());
            assert!(crate::providers::check_disk(&performance, shape, max + 1).is_err());
            assert!(crate::providers::check_disk(&performance, shape, 1).is_err());
        }
        for bad in ["2x8", "8x32", "2x16", "4x4", "8x16", "lots"] {
            assert!(
                crate::providers::check_limits(&performance, bad).is_err(),
                "performance accepted {bad}"
            );
        }
        assert_eq!(crate::providers::fit_limits(&performance, "8x32"), "8x64");
        assert_eq!(instance_disk_gb("performance", 16, None), 40);
        assert_eq!(instance_disk_gb("performance", 16, Some(80)), 80);
        assert_eq!(instance_disk_gb("vm", 16, Some(80)), 80);
        assert_eq!(instance_disk_gb("android", 16, Some(80)), ANDROID_DISK_GB);
    }

    #[test]
    fn every_instance_status_maps_or_is_refused() {
        for status in [
            "provisioning",
            "running",
            "starting",
            "restarting",
            "updating",
            "waking",
        ] {
            assert_eq!(
                status_from(&json!({ "status": status })).unwrap(),
                ProviderStatus::Running,
                "{status}"
            );
        }
        for status in ["stopping", "stopped", "sleeping", "failed"] {
            assert_eq!(
                status_from(&json!({ "status": status })).unwrap(),
                ProviderStatus::Stopped,
                "{status}"
            );
        }
        for status in ["deleting", "deleted"] {
            assert_eq!(
                status_from(&json!({ "status": status })).unwrap(),
                ProviderStatus::Gone,
                "{status}"
            );
        }
        assert!(status_from(&json!({ "status": "migrating" })).is_err());
    }
}
