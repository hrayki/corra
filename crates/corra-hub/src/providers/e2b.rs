use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use base64::Engine;
use reqwest::Method;
use serde_json::{Value, json};

use super::http::{
    ApiError, api_error, code_of, env_map, optional_secret, secret, send, status_of,
};
use super::{
    CreateRequest, Credential, Description, Kind, Provider, ProviderStatus, RUNNER_ONCE_SCRIPT,
    hub_tag, with_sandbox_env,
};
use crate::hub::Hub;

const API: &str = "https://api.e2b.app";
const DOMAIN: &str = "e2b.app";
const ENVD_PORT: &str = "49983";
const NAME: &str = "E2B";
const LIFETIME_SECS: u64 = 24 * 3600;
const DEFAULT_TEMPLATE: &str = "base";

pub struct E2b {
    api: String,
    envd: Option<String>,
}

impl Default for E2b {
    fn default() -> Self {
        Self::new()
    }
}

impl E2b {
    pub fn new() -> Self {
        E2b {
            api: API.into(),
            envd: None,
        }
    }

    pub fn with_api(api: &str, envd: &str) -> Self {
        E2b {
            api: api.trim_end_matches('/').to_string(),
            envd: Some(envd.trim_end_matches('/').to_string()),
        }
    }

    fn request(&self, hub: &Hub, method: Method, path: &str) -> Result<reqwest::RequestBuilder> {
        Ok(hub
            .http
            .request(method, format!("{}{path}", self.api))
            .header("X-API-Key", secret(hub, "e2b.api_key")?))
    }

    async fn call(
        &self,
        hub: &Hub,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        let mut rb = self.request(hub, method, path)?;
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        send(NAME, rb).await
    }

    async fn post_for_longest(
        &self,
        hub: &Hub,
        path: &str,
        body: impl Fn(u64) -> Value,
    ) -> Result<Value> {
        match self
            .call(hub, Method::POST, path, Some(body(LIFETIME_SECS)))
            .await
        {
            Err(e) => match plan_hours(&e) {
                Some(hours) => {
                    self.call(hub, Method::POST, path, Some(body(hours * 3600)))
                        .await
                }
                None => Err(e),
            },
            ok => ok,
        }
    }

    fn envd_url(&self, sandbox: &Value) -> String {
        match &self.envd {
            Some(u) => u.clone(),
            None => format!(
                "https://sandbox.{}",
                sandbox["domain"]
                    .as_str()
                    .filter(|d| !d.is_empty())
                    .unwrap_or(DOMAIN)
            ),
        }
    }

    async fn start_runner(&self, hub: &Hub, sandbox: &Value) -> Result<()> {
        let id = sandbox["sandboxID"]
            .as_str()
            .ok_or_else(|| anyhow!("E2B sent a sandbox with no id"))?;
        let mut rb = hub
            .http
            .post(format!("{}/process.Process/Start", self.envd_url(sandbox)))
            .header("Content-Type", "application/connect+json")
            .header("Connect-Protocol-Version", "1")
            .header("E2b-Sandbox-Id", id)
            .header("E2b-Sandbox-Port", ENVD_PORT)
            .header(
                "Authorization",
                format!(
                    "Basic {}",
                    base64::engine::general_purpose::STANDARD.encode("root:")
                ),
            )
            .body(connect_frame(&runner_process())?);
        if let Some(t) = sandbox["envdAccessToken"].as_str() {
            rb = rb.header("X-Access-Token", t);
        }
        let mut r = tokio::time::timeout(Duration::from_secs(60), rb.send()).await??;
        if !r.status().is_success() {
            let status = r.status().as_u16();
            let text = r.text().await.unwrap_or_default();
            return Err(api_error(NAME, status, &text).into());
        }
        let mut buf: Vec<u8> = vec![];
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            while let Some((flags, msg, used)) = read_frame(&buf)? {
                buf.drain(..used);
                match frame_outcome(flags, &msg) {
                    Frame::Started => return Ok(()),
                    Frame::Failed(e) => bail!("the runner didn't start on the E2B sandbox: {e}"),
                    Frame::Other => {}
                }
            }
            let next = tokio::time::timeout_at(deadline, r.chunk())
                .await
                .map_err(|_| anyhow!("E2B didn't say whether the runner started"))??;
            match next {
                Some(b) => buf.extend_from_slice(&b),
                None => bail!("E2B closed the stream before the runner started"),
            }
        }
    }

    async fn boot(&self, hub: &Hub, sandbox: &Value) -> Result<String> {
        let id = sandbox["sandboxID"]
            .as_str()
            .ok_or_else(|| anyhow!("E2B sent a sandbox with no id"))?
            .to_string();
        self.start_runner(hub, sandbox).await?;
        Ok(id)
    }
}

pub fn plan_hours(e: &anyhow::Error) -> Option<u64> {
    let a = e.downcast_ref::<ApiError>().filter(|a| a.status == 400)?;
    let rest = a.message.strip_prefix("Timeout cannot be greater than ")?;
    rest.strip_suffix(" hours")
        .or_else(|| rest.strip_suffix(" hour"))?
        .trim()
        .parse()
        .ok()
        .filter(|h| *h > 0 && *h * 3600 < LIFETIME_SECS)
}

pub fn create_request(template: &str, req: &CreateRequest, hub_tag: &str, timeout: u64) -> Value {
    json!({
        "templateID": template,
        "timeout": timeout,
        "autoPause": true,
        "metadata": { "corra-hub": hub_tag, "corra-machine": req.machine.to_string() },
        "envVars": env_map(&with_sandbox_env(&req.env)),
    })
}

pub fn runner_process() -> Value {
    json!({
        "process": { "cmd": "/bin/bash", "args": ["-c", RUNNER_ONCE_SCRIPT] },
        "tag": "corra-runner",
        "stdin": false,
    })
}

pub fn connect_frame(msg: &Value) -> Result<Vec<u8>> {
    let body = serde_json::to_vec(msg)?;
    let mut out = Vec::with_capacity(body.len() + 5);
    out.push(0);
    out.extend_from_slice(&u32::try_from(body.len())?.to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

pub fn read_frame(buf: &[u8]) -> Result<Option<(u8, Value, usize)>> {
    if buf.len() < 5 {
        return Ok(None);
    }
    let len = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
    if buf.len() < 5 + len {
        return Ok(None);
    }
    let msg = if len == 0 {
        Value::Null
    } else {
        serde_json::from_slice(&buf[5..5 + len])
            .map_err(|e| anyhow!("E2B sent a frame that isn't JSON: {e}"))?
    };
    Ok(Some((buf[0], msg, 5 + len)))
}

#[derive(Debug, PartialEq)]
pub enum Frame {
    Started,
    Failed(String),
    Other,
}

pub fn frame_outcome(flags: u8, msg: &Value) -> Frame {
    if flags & 0x02 != 0 {
        let e = &msg["error"];
        return Frame::Failed(match e["message"].as_str() {
            Some(m) => format!("{} ({})", m, e["code"].as_str().unwrap_or("unknown")),
            None => "the process ended before it started".into(),
        });
    }
    if msg["event"]["start"].is_object() {
        Frame::Started
    } else {
        Frame::Other
    }
}

pub fn status_from(state: &str) -> ProviderStatus {
    match state {
        "running" => ProviderStatus::Running,
        "paused" => ProviderStatus::Stopped,
        _ => ProviderStatus::Gone,
    }
}

pub fn ids(page: &Value) -> Vec<String> {
    page.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["sandboxID"].as_str().map(String::from))
        .collect()
}

pub fn check_api_key(k: &str) -> std::result::Result<(), &'static str> {
    if k.len() > 4 && k.starts_with("e2b_") && !k.chars().any(char::is_whitespace) {
        Ok(())
    } else {
        Err("an E2B API key starts with e2b_; a value without it is the key's ID")
    }
}

#[async_trait]
impl Provider for E2b {
    fn name(&self) -> &'static str {
        "e2b"
    }

    fn describe(&self) -> Description {
        Description {
            label: "E2B",
            about: "Firecracker microVMs that pause with their memory and disk.",
            keys_url: Some("https://console.e2b.dev/?tab=keys"),
            credentials: &[
                Credential {
                    name: "e2b.api_key",
                    label: "API key",
                    hint: "From the E2B console; it starts with e2b_.",
                    optional: false,
                    check: Some(check_api_key),
                },
                Credential {
                    name: "e2b.template",
                    label: "Template",
                    hint: "Optional. A template of yours to start from instead of base.",
                    optional: true,
                    check: None,
                },
            ],
            kinds: vec![
                Kind {
                    name: "sandbox",
                    label: "Sandbox",
                    about: "A Linux microVM sized by its template: base has 2 CPUs and 512 MB.",
                    sizes: &[],
                    limits: None,
                    sleeps: "It's paused, keeping its memory and disk.",
                    max_hours: Some(24),
                    kvm: false,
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

    async fn create(&self, hub: &Hub, req: CreateRequest) -> Result<String> {
        let template = optional_secret(hub, "e2b.template")?.unwrap_or(DEFAULT_TEMPLATE.into());
        let tag = hub_tag(hub);
        let sandbox = self
            .post_for_longest(hub, "/v2/sandboxes", |timeout| {
                create_request(&template, &req, &tag, timeout)
            })
            .await?;
        match self.boot(hub, &sandbox).await {
            Ok(id) => Ok(id),
            Err(e) => {
                if let Some(id) = sandbox["sandboxID"].as_str() {
                    let _ = self.destroy(hub, id).await;
                }
                Err(e)
            }
        }
    }

    fn sleeps(&self) -> bool {
        true
    }

    fn sleep_keeps_machine(&self) -> bool {
        true
    }

    async fn sleep(&self, hub: &Hub, provider_ref: &str) -> Result<String> {
        match self
            .call(
                hub,
                Method::POST,
                &format!("/sandboxes/{provider_ref}/pause"),
                Some(json!({})),
            )
            .await
        {
            Err(e) if status_of(&e) == Some(409) => {
                if self.status(hub, provider_ref).await? != ProviderStatus::Stopped {
                    return Err(e);
                }
            }
            Err(e) => return Err(e),
            Ok(_) => {}
        }
        Ok(provider_ref.to_string())
    }

    async fn wake(&self, hub: &Hub, sleep_ref: &str, _req: CreateRequest) -> Result<String> {
        let path = format!("/v2/sandboxes/{sleep_ref}/connect");
        let sandbox = match self
            .post_for_longest(hub, &path, |timeout| json!({ "timeout": timeout }))
            .await
        {
            Err(e)
                if status_of(&e) == Some(409)
                    && code_of(&e) == Some("sandbox_snapshot_guest_agent_unresponsive") =>
            {
                self.post_for_longest(
                    hub,
                    &path,
                    |timeout| json!({ "timeout": timeout, "memory": false }),
                )
                .await?
            }
            r => r?,
        };
        self.boot(hub, &sandbox).await
    }

    async fn forget(&self, hub: &Hub, sleep_ref: &str) -> Result<()> {
        self.destroy(hub, sleep_ref).await
    }

    async fn running(&self, hub: &Hub) -> Result<Vec<String>> {
        let metadata = format!("corra-hub={}", hub_tag(hub));
        let mut out = vec![];
        let mut next: Option<String> = None;
        loop {
            let mut q = vec![("metadata", metadata.clone()), ("limit", "100".into())];
            if let Some(t) = &next {
                q.push(("nextToken", t.clone()));
            }
            let r = self
                .request(hub, Method::GET, "/v2/sandboxes")?
                .query(&q)
                .send()
                .await?;
            let status = r.status();
            next = r
                .headers()
                .get("X-Next-Token")
                .and_then(|h| h.to_str().ok())
                .filter(|t| !t.is_empty())
                .map(String::from);
            let text = r.text().await?;
            if !status.is_success() {
                return Err(api_error(NAME, status.as_u16(), &text).into());
            }
            out.extend(ids(&serde_json::from_str(&text)?));
            if next.is_none() {
                return Ok(out);
            }
        }
    }

    async fn destroy(&self, hub: &Hub, provider_ref: &str) -> Result<()> {
        match self
            .call(
                hub,
                Method::DELETE,
                &format!("/sandboxes/{provider_ref}"),
                None,
            )
            .await
        {
            Err(e) if status_of(&e) == Some(404) => Ok(()),
            r => r.map(|_| ()),
        }
    }

    async fn status(&self, hub: &Hub, provider_ref: &str) -> Result<ProviderStatus> {
        match self
            .call(
                hub,
                Method::GET,
                &format!("/sandboxes/{provider_ref}"),
                None,
            )
            .await
        {
            Err(e) if status_of(&e) == Some(404) => Ok(ProviderStatus::Gone),
            Err(e) => Err(e),
            Ok(v) => Ok(status_from(v["state"].as_str().unwrap_or_default())),
        }
    }
}
