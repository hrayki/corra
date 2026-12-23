use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use reqwest::Method;
use serde_json::{Value, json};

use super::http::{Api, env_map, every_page, secret, unless_busy, unless_gone, with_body};
use super::{
    CreateRequest, Credential, Description, Kind, Provider, ProviderStatus, RUNNER_ONCE_SCRIPT,
    dns_name, runner_label, with_sandbox_env,
};
use crate::hub::Hub;
use corra_proto::Machine;

const API: &str = "https://api.sprites.dev";
const SERVICE: &str = "corra-runner";
const NAME: &str = "Sprites";

pub struct Sprites {
    api: String,
    http: Api,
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
        let token = secret(hub, "sprites.token").await?;
        let url = format!("{}{path}", self.api);
        self.http
            .call(hub.provider_http(), |c| {
                with_body(
                    c.request(method.clone(), &url)
                        .bearer_auth(&token)
                        .query(query),
                    body.as_ref(),
                )
            })
            .await
    }

    async fn run_service(&self, hub: &Hub, name: &str, env: &[(String, String)]) -> Result<()> {
        let path = format!("/v1/sprites/{name}/services/{SERVICE}");
        let out = self
            .call(
                hub,
                Method::PUT,
                &path,
                &[("duration", "3s".into())],
                Some(service_request(env)),
            )
            .await?;
        let events = match out {
            Value::String(s) => s,
            v => v.to_string(),
        };
        if let Some(failure) = service_failure(&events) {
            bail!("the runner didn't start on the sprite: {failure}");
        }
        unless_busy(
            self.call(
                hub,
                Method::POST,
                &format!("{path}/start"),
                &[("duration", "1s".into())],
                None,
            )
            .await,
        )
    }
}

pub fn create_request(name: &str, label: &str) -> Value {
    json!({ "name": name, "labels": [label] })
}

pub fn service_request(env: &[(String, String)]) -> Value {
    json!({
        "cmd": "bash",
        "args": ["-c", RUNNER_ONCE_SCRIPT],
        "env": env_map(&with_sandbox_env(env)),
    })
}

pub fn service_failure(events: &str) -> Option<String> {
    let mut stderr = vec![];
    for line in events.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let text = |k: &str| v[k].as_str().map(str::trim).filter(|s| !s.is_empty());
        match v["type"].as_str() {
            Some("stderr") => stderr.extend(text("data").map(String::from)),
            Some("error") => {
                return Some(
                    text("error")
                        .or(text("message"))
                        .or(text("data"))
                        .unwrap_or("unknown error")
                        .to_string(),
                );
            }
            Some("exit") => {
                let code = v["exit_code"].as_i64().or(v["code"].as_i64()).unwrap_or(-1);
                if code != 0 {
                    let why = stderr.last().cloned().unwrap_or_default();
                    return Some(format!("it exited with code {code}. {why}").trim().into());
                }
            }
            _ => {}
        }
    }
    None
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
            about: "Fly.io Linux VMs that keep their disk and are billed only while awake.",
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
                    about: "A Linux VM with 8 CPUs and 100 GB of disk; memory grows as it's needed.",
                    limits: None,
                    sleeps: "Its runner stops and the sprite pauses, keeping its disk.",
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
                Some(create_request(&name, &runner_label(hub).await)),
            )
            .await?;
        let name = made["name"].as_str().unwrap_or(&name).to_string();
        if let Err(e) = self.run_service(hub, &name, &req.env).await {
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
        unless_busy(
            self.call(
                hub,
                Method::POST,
                &format!("/v1/sprites/{provider_ref}/services/{SERVICE}/stop"),
                &[],
                None,
            )
            .await,
        )?;
        Ok(provider_ref.to_string())
    }

    async fn wake(&self, hub: &Hub, sleep_ref: &str, req: CreateRequest) -> Result<String> {
        self.run_service(hub, sleep_ref, &req.env).await?;
        Ok(sleep_ref.to_string())
    }

    async fn forget(&self, hub: &Hub, sleep_ref: &str) -> Result<()> {
        self.destroy(hub, sleep_ref).await
    }

    async fn running(&self, hub: &Hub) -> Result<Vec<String>> {
        let label = runner_label(hub).await;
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
