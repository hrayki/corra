use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use reqwest::Method;
use serde_json::{Value, json};

use super::http::{
    Api, SLEEPS_WITHIN, env_map, every_page, secret, unless_gone, with_body, within,
};
use super::{
    CreateRequest, Credential, Description, Kind, Provider, ProviderStatus, RUNNER_ONCE_SCRIPT,
    dns_name, runner_label, with_sandbox_env,
};
use crate::hub::Hub;
use corra_proto::Machine;

const API: &str = "https://api.sprites.dev";
const VERSION: &str = "2026-12-01";
const SERVICE: &str = "corra-runner";
const NAME: &str = "Sprites";

pub struct Sprites {
    api: String,
    http: Api,
    look_every: Duration,
}

impl Default for Sprites {
    fn default() -> Self {
        Self::new()
    }
}

impl Sprites {
    pub fn new() -> Self {
        Self::with_api(API, Duration::from_secs(2))
    }

    pub fn with_api(api: &str, retry_every: Duration) -> Self {
        Sprites {
            api: api.trim_end_matches('/').to_string(),
            http: Api::new(NAME, retry_every),
            look_every: retry_every / 2,
        }
    }

    async fn call(
        &self,
        hub: &Hub,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> Result<Value> {
        self.call_within(hub, method, path, query, body, None).await
    }

    async fn call_within(
        &self,
        hub: &Hub,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        limit: Option<Duration>,
    ) -> Result<Value> {
        let token = secret(hub, "sprites.token").await?;
        let url = format!("{}{path}", self.api);
        self.http
            .call(hub.provider_http(), |c| {
                let rb = c
                    .request(method.clone(), &url)
                    .bearer_auth(&token)
                    .header("Sprites-Api-Version", VERSION)
                    .query(query);
                within(with_body(rb, body.as_ref()), limit)
            })
            .await
    }

    async fn run_service(&self, hub: &Hub, name: &str, env: &[(String, String)]) -> Result<()> {
        let path = format!("/v1/sprites/{name}/services/{SERVICE}");
        self.call(hub, Method::PUT, &path, &[], Some(service_request(env)))
            .await?;
        Ok(())
    }

    async fn stays_up(&self, hub: &Hub, name: &str) -> Result<()> {
        let path = format!("/v1/sprites/{name}/services/{SERVICE}");
        for _ in 0..3 {
            tokio::time::sleep(self.look_every).await;
            let service = self.call(hub, Method::GET, &path, &[], None).await?;
            let Some(code) = service["data"]["runtime"]["last_exit_status"]
                .as_i64()
                .filter(|c| *c != 0)
            else {
                continue;
            };
            let logs = self
                .call(hub, Method::GET, &format!("{path}/logs"), &[], None)
                .await?;
            let why = last_error_line(&logs).unwrap_or_default();
            bail!(
                "the runner didn't start on the sprite: {}",
                format!("it exited with code {code}. {why}").trim()
            );
        }
        Ok(())
    }

    async fn change_state(
        &self,
        hub: &Hub,
        name: &str,
        to: &str,
        done: &[&str],
        limit: Option<Duration>,
    ) -> Result<()> {
        let path = format!("/v1/sprites/{name}/{to}");
        let events = self
            .call_within(hub, Method::POST, &path, &[], None, limit)
            .await?;
        ended_with(&events, done).map_err(|why| anyhow!("Sprites didn't {to} the sprite: {why}"))
    }
}

pub fn create_request(name: &str, label: &str) -> Value {
    json!({
        "name": name,
        "labels": [label],
        "config": { "auto_idle": false, "max_cpus": 8, "max_ram_gb": 8 },
    })
}

pub fn service_request(env: &[(String, String)]) -> Value {
    json!({
        "process": {
            "argv": ["bash", "-c", RUNNER_ONCE_SCRIPT],
            "env": env_map(&with_sandbox_env(env)),
        },
        "restart": "always",
    })
}

fn events(answer: &Value) -> Vec<Value> {
    match answer {
        Value::String(lines) => lines
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect(),
        one => vec![one.clone()],
    }
}

pub fn ended_with(answer: &Value, done: &[&str]) -> std::result::Result<(), String> {
    let events = events(answer);
    if events
        .iter()
        .any(|e| e["type"].as_str().is_some_and(|t| done.contains(&t)))
    {
        return Ok(());
    }
    let said = events.iter().rev().find_map(|e| {
        ["error", "message", "reason"]
            .iter()
            .find_map(|k| e[*k].as_str().or_else(|| e[*k]["message"].as_str()))
    });
    Err(said
        .unwrap_or("its answer stopped before it was done")
        .to_string())
}

pub fn last_error_line(logs: &Value) -> Option<String> {
    let line = |stream: &str| {
        events(logs)
            .iter()
            .rev()
            .filter(|e| e["type"] == "log" && e["stream"] == stream)
            .find_map(|e| {
                e["data"]
                    .as_str()?
                    .lines()
                    .last()
                    .map(str::trim)
                    .map(String::from)
            })
            .filter(|l| !l.is_empty())
    };
    line("stderr").or_else(|| line("stdout"))
}

pub fn status_from(s: &str) -> ProviderStatus {
    match s {
        "running" | "starting" | "provisioning" | "waking" => ProviderStatus::Running,
        "deleting" | "deleted" | "destroyed" => ProviderStatus::Gone,
        _ => ProviderStatus::Stopped,
    }
}

pub fn labelled(page: &Value, label: &str) -> Vec<String> {
    page["sprites"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| {
            s["labels"]
                .as_array()
                .is_some_and(|l| l.iter().any(|x| x == label))
        })
        .filter_map(|s| s["name"].as_str().map(String::from))
        .collect()
}

pub fn check_token(t: &str) -> std::result::Result<(), &'static str> {
    let parts: Vec<&str> = t.split('/').collect();
    let pathlike = parts.len() == 4 && parts.iter().all(|p| !p.is_empty());
    if (t.starts_with("fm2_") || pathlike) && !t.chars().any(char::is_whitespace) {
        Ok(())
    } else {
        Err("a Sprites token starts with fm2_ or looks like org/org-id/token-id/token")
    }
}

#[async_trait]
impl Provider for Sprites {
    fn name(&self) -> &'static str {
        "sprites"
    }

    fn describe(&self) -> Description {
        Description {
            label: "Sprites",
            about: "Fly.io Linux VMs billed on what they use while awake. Asleep, only their disk is billed.",
            keys_url: Some("https://sprites.dev/account"),
            credentials: &[Credential {
                name: "sprites.token",
                label: "Token",
                hint: "An organization token from sprites.dev/account.",
                optional: false,
                check: Some(check_token),
            }],
            kinds: vec![
                Kind {
                    name: "sprite",
                    label: "Sprite",
                    about: "A Linux VM with 8 CPUs, 8 GB of memory and 100 GB of disk.",
                    limits: None,
                    sleeps: "It's suspended, keeping its memory and disk.",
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

    async fn create(&self, hub: &Hub, req: CreateRequest) -> Result<String> {
        let name = dns_name(&req.name, 63);
        let made = self
            .call(
                hub,
                Method::POST,
                "/v1/sprites",
                &[],
                Some(create_request(&name, &runner_label(hub).await?)),
            )
            .await?;
        let name = made["name"].as_str().unwrap_or(&name).to_string();
        if made["backend"] != "sprites_2" {
            self.destroy_unstarted(hub, &name).await;
            bail!(
                "this Fly.io organization still makes sprites on the old version, which Corra doesn't use; an admin can turn on Sprites 2 in the organization's settings on fly.io"
            );
        }
        let started = async {
            self.run_service(hub, &name, &req.env).await?;
            self.stays_up(hub, &name).await
        };
        if let Err(e) = started.await {
            self.destroy_unstarted(hub, &name).await;
            return Err(e);
        }
        Ok(name)
    }

    fn sleeps(&self) -> bool {
        true
    }

    fn sleep_keeps_machine(&self) -> bool {
        true
    }

    async fn sleep(&self, hub: &Hub, provider_ref: &str) -> Result<String> {
        self.change_state(
            hub,
            provider_ref,
            "suspend",
            &["sprite_stopped"],
            Some(SLEEPS_WITHIN),
        )
        .await?;
        Ok(provider_ref.to_string())
    }

    async fn wake(&self, hub: &Hub, sleep_ref: &str, req: CreateRequest) -> Result<String> {
        self.change_state(hub, sleep_ref, "start", &["sprite_resumed", "vm"], None)
            .await?;
        self.run_service(hub, sleep_ref, &req.env).await?;
        Ok(sleep_ref.to_string())
    }

    async fn forget(&self, hub: &Hub, sleep_ref: &str) -> Result<()> {
        self.destroy(hub, sleep_ref).await
    }

    async fn running(&self, hub: &Hub) -> Result<Vec<String>> {
        let label = runner_label(hub).await?;
        let label = &label;
        every_page(|next| {
            Box::pin(async move {
                let mut q = vec![
                    ("prefix", "corra-".to_string()),
                    ("max_results", "500".into()),
                ];
                q.extend(next.map(|t| ("continuation_token", t)));
                let page = self.call(hub, Method::GET, "/v1/sprites", &q, None).await?;
                let next = page["next_continuation_token"]
                    .as_str()
                    .filter(|_| page["has_more"] != false)
                    .map(String::from);
                Ok((labelled(&page, label), next))
            })
        })
        .await
    }

    async fn find(&self, hub: &Hub, m: &Machine) -> Result<Option<String>> {
        let name = dns_name(&m.name, 63);
        Ok(self.running(hub).await?.into_iter().find(|r| *r == name))
    }

    async fn destroy(&self, hub: &Hub, provider_ref: &str) -> Result<()> {
        unless_gone(
            self.call(
                hub,
                Method::DELETE,
                &format!("/v1/sprites/{provider_ref}"),
                &[],
                None,
            )
            .await,
        )?;
        Ok(())
    }

    async fn status(&self, hub: &Hub, provider_ref: &str) -> Result<ProviderStatus> {
        let found = unless_gone(
            self.call(
                hub,
                Method::GET,
                &format!("/v1/sprites/{provider_ref}"),
                &[],
                None,
            )
            .await,
        )?;
        Ok(match found {
            None => ProviderStatus::Gone,
            Some(v) => status_from(
                v["status"]
                    .as_str()
                    .ok_or_else(|| anyhow!("Sprites sent a sprite with no status"))?,
            ),
        })
    }
}
