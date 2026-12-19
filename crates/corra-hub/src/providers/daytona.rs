use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use reqwest::Method;
use serde_json::{Value, json};

use super::http::{
    Api, env_map, every_page, optional_secret, secret, status_of, unless_busy, unless_gone,
    with_body,
};
use super::{
    BASE_DOCKERFILE, CreateRequest, Credential, Description, DiskRange, Kind, Limits, Provider,
    ProviderStatus, RUNNER_ONCE_SCRIPT, dns_name, hub_tag,
};
use crate::hub::Hub;

const API: &str = "https://api.daytona.com";
const NAME: &str = "Daytona";
const CPUS: &[u32] = &[1, 2, 4, 8, 16, 32];
const MEMORY_GB: &[u32] = &[2, 4, 8, 16, 32, 64];
const LIFETIME_SECS: u64 = 24 * 3600;

#[derive(Debug, Clone, Copy)]
pub struct Waits {
    pub poll: Duration,
    pub image: Duration,
    pub sandbox: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Waits {
            poll: Duration::from_secs(2),
            image: Duration::from_secs(20 * 60),
            sandbox: Duration::from_secs(3 * 60),
        }
    }
}

pub struct Daytona {
    api: String,
    http: Api,
    waits: Waits,
    building: tokio::sync::Mutex<()>,
}

impl Default for Daytona {
    fn default() -> Self {
        Self::new()
    }
}

impl Daytona {
    pub fn new() -> Self {
        Self::with_api(API, Waits::default())
    }

    pub fn with_api(api: &str, waits: Waits) -> Self {
        Daytona {
            api: api.trim_end_matches('/').to_string(),
            http: Api::new(NAME, waits.poll),
            waits,
            building: tokio::sync::Mutex::new(()),
        }
    }

    async fn base(&self, hub: &Hub) -> Result<String> {
        Ok(optional_secret(hub, "daytona.api_url")
            .await?
            .map(|u| u.trim_end_matches('/').to_string())
            .unwrap_or_else(|| self.api.clone()))
    }

    async fn call(
        &self,
        hub: &Hub,
        method: Method,
        url: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> Result<Value> {
        let key = secret(hub, "daytona.api_key").await?;
        self.http
            .call(hub.provider_http(), |c| {
                with_body(
                    c.request(method.clone(), url)
                        .bearer_auth(&key)
                        .query(query),
                    body.as_ref(),
                )
            })
            .await
    }

    async fn api(
        &self,
        hub: &Hub,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> Result<Value> {
        let url = format!("{}{path}", self.base(hub).await?);
        self.call(hub, method, &url, query, body).await
    }

    async fn wait_for(&self, hub: &Hub, id: &str, want: &str) -> Result<Value> {
        let deadline = tokio::time::Instant::now() + self.waits.sandbox;
        loop {
            let v = self
                .api(
                    hub,
                    Method::GET,
                    &format!("/sandboxes/{id}"),
                    &[
                        ("wait", want.into()),
                        ("timeout_ms", long_poll_ms(deadline)),
                    ],
                    None,
                )
                .await?;
            let status = v["status"].as_str().unwrap_or_default();
            if status == want {
                return Ok(v);
            }
            if matches!(status, "failed" | "lost" | "deleting" | "deleted") {
                bail!(
                    "the Daytona sandbox is {status}{}",
                    v["error"]
                        .as_str()
                        .map(|e| format!(": {e}"))
                        .unwrap_or_default()
                );
            }
            if tokio::time::Instant::now() >= deadline {
                bail!("the Daytona sandbox didn't become {want} in time; it's {status}");
            }
            tokio::time::sleep(self.waits.poll).await;
        }
    }

    async fn start_runner(
        &self,
        hub: &Hub,
        sandbox: &Value,
        env: &[(String, String)],
    ) -> Result<()> {
        let id = sandbox["id"]
            .as_str()
            .ok_or_else(|| anyhow!("Daytona sent a sandbox with no id"))?;
        let proxy = sandbox["toolbox_proxy_url"]
            .as_str()
            .filter(|u| !u.is_empty())
            .ok_or_else(|| anyhow!("Daytona sent a sandbox with no toolbox address"))?;
        self.call(
            hub,
            Method::POST,
            &toolbox_url(proxy, id, "/processes"),
            &[],
            Some(runner_process(env)),
        )
        .await?;
        Ok(())
    }

    async fn list(
        &self,
        hub: &Hub,
        path: &str,
        labels: Option<String>,
        tag: &str,
    ) -> Result<Vec<String>> {
        every_page(|cursor| {
            let labels = labels.clone();
            Box::pin(async move {
                let mut q = vec![("limit", "200".to_string())];
                q.extend(labels.map(|l| ("labels", l)));
                q.extend(cursor.map(|c| ("cursor", c)));
                let page = self.api(hub, Method::GET, path, &q, None).await?;
                let next = page["next_cursor"].as_str().map(String::from);
                Ok((labelled(&page, tag), next))
            })
        })
        .await
    }

    async fn boot(&self, hub: &Hub, id: &str, env: &[(String, String)]) -> Result<()> {
        let sandbox = self.wait_for(hub, id, "running").await?;
        self.start_runner(hub, &sandbox, env).await
    }
}

fn long_poll_ms(deadline: tokio::time::Instant) -> String {
    deadline
        .saturating_duration_since(tokio::time::Instant::now())
        .clamp(Duration::from_secs(1), Duration::from_secs(60))
        .as_millis()
        .to_string()
}

pub fn create_request(image: &str, req: &CreateRequest, hub_tag: &str) -> Value {
    let mut made = json!({
        "name": dns_name(&req.name, 128),
        "image": image,
        "labels": { "corra-hub": hub_tag, "corra-machine": req.machine.to_string() },
        "persistent": true,
        "cores_max": (req.size.cpu.max(1) as f64 / 2.0).max(0.5),
        "memory_max_mib": req.size.memory_gb.max(1) * 1024,
        "lifecycle_policy": {
            "timeout_seconds": LIFETIME_SECS,
            "on_timeout": "stop",
            "idle_expiry_seconds": -1,
        },
        "wait_seconds": 0,
    });
    if let Some(disk) = req.disk_gb {
        made["disk"] = json!(disk);
    }
    made
}

pub fn resize_disk(current: &Value, want: Option<u32>) -> Option<u32> {
    let want = want?;
    let have = current["disk"].as_u64()?;
    (have < u64::from(want)).then_some(want)
}

pub fn image_request(dockerfile: &str) -> Value {
    json!({
        "name": format!("corra-base-{}", &crate::hub::hash_token(dockerfile)[..12]),
        "dockerfile": dockerfile,
    })
}

pub fn runner_process(env: &[(String, String)]) -> Value {
    json!({
        "kind": "exec",
        "argv": ["bash", "-c", RUNNER_ONCE_SCRIPT],
        "env": env_map(env),
        "tag": "corra-runner",
    })
}

pub fn toolbox_url(proxy: &str, id: &str, path: &str) -> String {
    let proxy = proxy.trim_end_matches('/');
    if proxy.rsplit('/').next() == Some(id) {
        format!("{proxy}{path}")
    } else {
        format!("{proxy}/{id}{path}")
    }
}

fn status_from(s: &str) -> Option<ProviderStatus> {
    match s {
        "queued" | "pending" | "assigned" | "booting" | "running" => Some(ProviderStatus::Running),
        "pausing" | "paused" | "stopping" | "stopped" => Some(ProviderStatus::Stopped),
        "deleting" | "deleted" | "failed" | "lost" => Some(ProviderStatus::Gone),
        _ => None,
    }
}

pub fn labelled(page: &Value, hub_tag: &str) -> Vec<String> {
    page["sandboxes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["labels"]["corra-hub"] == hub_tag)
        .filter(|s| !matches!(s["status"].as_str(), Some("deleting" | "deleted")))
        .filter_map(|s| s["id"].as_str().map(String::from))
        .collect()
}

pub fn check_api_url(u: &str) -> std::result::Result<(), &'static str> {
    match url::Url::parse(u) {
        Ok(p) if matches!(p.scheme(), "http" | "https") && p.host().is_some() => Ok(()),
        _ => Err("give the address of a Daytona API, like https://api.daytona.com"),
    }
}

#[async_trait]
impl Provider for Daytona {
    fn name(&self) -> &'static str {
        "daytona"
    }

    fn describe(&self) -> Description {
        Description {
            label: "Daytona",
            about: "Cloud microVMs built from Corra's base image.",
            keys_url: Some("https://app.daytona.com/dashboard/keys"),
            credentials: &[
                Credential {
                    name: "daytona.api_key",
                    label: "API key",
                    hint: "A project key with write and delete on sandboxes and write on images.",
                    optional: false,
                    check: None,
                },
                Credential {
                    name: "daytona.api_url",
                    label: "API address",
                    hint: "Optional. Leave unset for https://api.daytona.com.",
                    optional: true,
                    check: Some(check_api_url),
                },
            ],
            kinds: vec![
                Kind {
                    name: "sandbox",
                    label: "Sandbox",
                    about: "A Linux microVM that boots with its CPU and memory limit.",
                    limits: Some(Limits {
                        cpus: CPUS,
                        memory_gb: MEMORY_GB,
                        sizes: &[],
                        disk_gb: Some(DiskRange {
                            min_gb: 1,
                            max_gb: 10,
                            default_gb: 3,
                        }),
                        disk_shapes: &[],
                    }),
                    sleeps: "It's stopped, keeping its disk.",
                    max_hours: Some(24),
                }
                .into(),
            ],
            listed: true,
        }
    }

    fn creates_machines(&self) -> bool {
        true
    }

    fn max_lifetime(&self) -> Option<Duration> {
        Some(Duration::from_secs(LIFETIME_SECS))
    }

    async fn base_image(&self, hub: &Hub) -> Result<String> {
        let recipe = format!(
            "{}:{}",
            self.base(hub).await?,
            crate::hub::hash_token(BASE_DOCKERFILE)
        );
        if let Some(id) = super::saved_base_image(hub.db(), "daytona", &recipe).await? {
            return Ok(id);
        }
        let _guard = self.building.lock().await;
        if let Some(id) = super::saved_base_image(hub.db(), "daytona", &recipe).await? {
            return Ok(id);
        }
        let op = self
            .api(
                hub,
                Method::POST,
                "/images",
                &[],
                Some(image_request(BASE_DOCKERFILE)),
            )
            .await?;
        let id = op["id"]
            .as_str()
            .ok_or_else(|| anyhow!("Daytona sent no image id"))?
            .to_string();
        let deadline = tokio::time::Instant::now() + self.waits.image;
        loop {
            let v = self
                .api(
                    hub,
                    Method::GET,
                    &format!("/images/{id}"),
                    &[
                        ("wait", "ready".into()),
                        ("timeout_ms", long_poll_ms(deadline)),
                    ],
                    None,
                )
                .await?;
            match v["status"].as_str().unwrap_or_default() {
                "ready" => break,
                "failed" => bail!(
                    "Daytona couldn't build Corra's base image: {}",
                    v["error"].as_str().unwrap_or("no reason given")
                ),
                _ => {}
            }
            if tokio::time::Instant::now() >= deadline {
                bail!("Daytona took too long to build Corra's base image");
            }
            tokio::time::sleep(self.waits.poll).await;
        }
        super::save_base_image(hub.db(), "daytona", &recipe, &id).await?;
        Ok(id)
    }

    async fn create(&self, hub: &Hub, req: CreateRequest) -> Result<String> {
        let image = self.base_image(hub).await?;
        let op = self
            .api(
                hub,
                Method::POST,
                "/sandboxes",
                &[],
                Some(create_request(&image, &req, &hub_tag(hub).await)),
            )
            .await?;
        let id = op["id"]
            .as_str()
            .ok_or_else(|| anyhow!("Daytona sent no sandbox id"))?
            .to_string();
        if let Err(e) = self.boot(hub, &id, &req.env).await {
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
        unless_busy(
            self.api(
                hub,
                Method::POST,
                &format!("/sandboxes/{provider_ref}/stop"),
                &[],
                None,
            )
            .await,
        )?;
        self.wait_for(hub, provider_ref, "stopped").await?;
        Ok(provider_ref.to_string())
    }

    async fn wake(&self, hub: &Hub, sleep_ref: &str, req: CreateRequest) -> Result<String> {
        if req.disk_gb.is_some() {
            let current = self
                .api(
                    hub,
                    Method::GET,
                    &format!("/sandboxes/{sleep_ref}"),
                    &[],
                    None,
                )
                .await?;
            if let Some(disk) = resize_disk(&current, req.disk_gb) {
                self.api(
                    hub,
                    Method::POST,
                    &format!("/sandboxes/{sleep_ref}/resize"),
                    &[],
                    Some(json!({ "disk": disk })),
                )
                .await?;
            }
        }
        self.api(
            hub,
            Method::POST,
            &format!("/sandboxes/{sleep_ref}/start"),
            &[],
            None,
        )
        .await?;
        self.boot(hub, sleep_ref, &req.env).await?;
        Ok(sleep_ref.to_string())
    }

    async fn forget(&self, hub: &Hub, sleep_ref: &str) -> Result<()> {
        self.destroy(hub, sleep_ref).await
    }

    async fn running(&self, hub: &Hub) -> Result<Vec<String>> {
        let tag = hub_tag(hub).await;
        let labels = json!({ "corra-hub": tag }).to_string();
        match self
            .list(hub, "/sandboxes/search", Some(labels), &tag)
            .await
        {
            Err(e) if status_of(&e) == Some(501) => self.list(hub, "/sandboxes", None, &tag).await,
            r => r,
        }
    }

    async fn destroy(&self, hub: &Hub, provider_ref: &str) -> Result<()> {
        unless_gone(
            self.api(
                hub,
                Method::DELETE,
                &format!("/sandboxes/{provider_ref}"),
                &[],
                None,
            )
            .await,
        )?;
        Ok(())
    }

    async fn status(&self, hub: &Hub, provider_ref: &str) -> Result<ProviderStatus> {
        let found = unless_gone(
            self.api(
                hub,
                Method::GET,
                &format!("/sandboxes/{provider_ref}"),
                &[],
                None,
            )
            .await,
        )?;
        let Some(v) = found else {
            return Ok(ProviderStatus::Gone);
        };
        let s = v["status"].as_str().unwrap_or_default();
        status_from(s)
            .ok_or_else(|| anyhow!("Daytona sent a sandbox status Corra doesn't know: {s:?}"))
    }
}
