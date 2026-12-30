use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::Value;

use crate::hub::Hub;

#[derive(Debug)]
pub struct ApiError {
    pub provider: &'static str,
    pub status: u16,
    pub code: Option<String>,
    pub message: String,
    pub plain: Option<String>,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(plain) = &self.plain {
            return f.write_str(plain);
        }
        if self.status == 401 {
            return write!(
                f,
                "{} refused its key. Put one that works in Settings › Accounts, then try again.",
                self.provider
            );
        }
        write!(f, "{} answered {}", self.provider, self.status)?;
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        Ok(())
    }
}

impl std::error::Error for ApiError {}

pub fn api_error(provider: &'static str, status: u16, body: &str) -> ApiError {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    fn text(x: &Value) -> Option<&str> {
        x.as_str().map(str::trim).filter(|s| !s.is_empty())
    }
    let message = text(&v["message"])
        .or_else(|| text(&v["error"]["message"]))
        .or_else(|| text(&v["error"]))
        .or_else(|| text(&v["detail"]))
        .or_else(|| text(&v["title"]))
        .map(String::from)
        .unwrap_or_else(|| body.trim().chars().take(300).collect());
    let code = text(&v["error_code"])
        .or_else(|| text(&v["error"]["code"]))
        .or_else(|| text(&v["code"]))
        .or_else(|| text(&v["error"]).filter(|_| text(&v["message"]).is_some()))
        .map(String::from);
    ApiError {
        provider,
        status,
        code,
        message,
        plain: None,
    }
}

pub fn status_of(e: &anyhow::Error) -> Option<u16> {
    e.downcast_ref::<ApiError>().map(|a| a.status)
}

pub fn code_of(e: &anyhow::Error) -> Option<&str> {
    e.downcast_ref::<ApiError>().and_then(|a| a.code.as_deref())
}

pub struct Reply {
    pub body: Value,
    pub headers: reqwest::header::HeaderMap,
}

pub struct Api {
    provider: &'static str,
    retry_every: Duration,
    client: Option<reqwest::Client>,
    repeats: bool,
}

const TRIES: u32 = 6;
pub const CONNECTS_WITHIN: Duration = Duration::from_secs(10);
const ANSWERS_WITHIN: Duration = Duration::from_secs(60);
const CHANGES_WITHIN: Duration = Duration::from_secs(5 * 60);
pub const SLEEPS_WITHIN: Duration = Duration::from_secs(10 * 60);

fn answers_within(method: &reqwest::Method) -> Duration {
    match method {
        &reqwest::Method::GET | &reqwest::Method::DELETE => ANSWERS_WITHIN,
        _ => CHANGES_WITHIN,
    }
}

pub fn spelled(d: Duration) -> String {
    match d.as_secs() {
        s if s >= 120 => format!("{} minutes", s / 60),
        s => format!("{s} seconds"),
    }
}

impl Api {
    pub fn new(provider: &'static str, retry_every: Duration) -> Api {
        Api {
            provider,
            retry_every,
            client: None,
            repeats: false,
        }
    }

    pub fn repeating(mut self) -> Api {
        self.repeats = true;
        self
    }

    fn passes(&self, status: Option<u16>) -> bool {
        match status {
            Some(502 | 503) => true,
            Some(429 | 504) => self.repeats,
            _ => false,
        }
    }

    fn missed(&self, e: &anyhow::Error) -> bool {
        self.repeats
            && e.downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_connect)
    }

    pub fn through(mut self, client: reqwest::Client) -> Api {
        self.client = Some(client);
        self
    }

    pub fn client<'a>(&'a self, shared: &'a reqwest::Client) -> &'a reqwest::Client {
        self.client.as_ref().unwrap_or(shared)
    }

    pub async fn send(
        &self,
        shared: &reqwest::Client,
        build: impl Fn(&reqwest::Client) -> reqwest::RequestBuilder,
    ) -> Result<Reply> {
        let mut tries = 1;
        loop {
            let (client, req) = build(self.client(shared)).build_split();
            let mut req = req?;
            let method = req.method().clone();
            let within = *req
                .timeout_mut()
                .get_or_insert_with(|| answers_within(&method));
            let again = (self.repeats || req.method().is_idempotent()) && tries < TRIES;
            match self.once(&client, req).await {
                Err(e) if again && (self.passes(status_of(&e)) || self.missed(&e)) => {
                    tries += 1;
                    tokio::time::sleep(self.retry_every).await;
                }
                r => return r.map_err(|e| self.plainly(e, within)),
            }
        }
    }

    fn plainly(&self, e: anyhow::Error, within: Duration) -> anyhow::Error {
        let Some(failed) = e.downcast_ref::<reqwest::Error>() else {
            return e;
        };
        if failed.is_timeout() && !failed.is_connect() {
            return anyhow!(
                "{} didn't answer within {}. Try again in a few minutes.",
                self.provider,
                spelled(within)
            );
        }
        anyhow!(
            "Corra can't reach {} right now ({}). Try again in a few minutes.",
            self.provider,
            e.root_cause()
        )
    }

    pub async fn call(
        &self,
        shared: &reqwest::Client,
        build: impl Fn(&reqwest::Client) -> reqwest::RequestBuilder,
    ) -> Result<Value> {
        Ok(self.send(shared, build).await?.body)
    }

    async fn once(&self, client: &reqwest::Client, req: reqwest::Request) -> Result<Reply> {
        let r = client.execute(req).await?;
        let status = r.status();
        let headers = r.headers().clone();
        let text = r.text().await?;
        if !status.is_success() {
            return Err(api_error(self.provider, status.as_u16(), &text).into());
        }
        let body = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        };
        Ok(Reply { body, headers })
    }
}

pub fn within(rb: reqwest::RequestBuilder, limit: Option<Duration>) -> reqwest::RequestBuilder {
    match limit {
        Some(limit) => rb.timeout(limit),
        None => rb,
    }
}

pub fn with_body(rb: reqwest::RequestBuilder, body: Option<&Value>) -> reqwest::RequestBuilder {
    match body {
        Some(b) => rb.json(b),
        None => rb,
    }
}

pub fn unless_gone(r: Result<Value>) -> Result<Option<Value>> {
    match r {
        Err(e) if status_of(&e) == Some(404) => Ok(None),
        r => r.map(Some),
    }
}

pub fn unless_busy(r: Result<Value>) -> Result<()> {
    match r {
        Err(e) if status_of(&e) == Some(409) => Ok(()),
        r => r.map(|_| ()),
    }
}

pub type Page = (Vec<String>, Option<String>);

pub async fn every_page<'a, F>(mut page: F) -> Result<Vec<String>>
where
    F: FnMut(Option<String>) -> futures_util::future::BoxFuture<'a, Result<Page>>,
{
    let mut out = vec![];
    let mut next = None;
    loop {
        let (ids, after) = page(next).await?;
        out.extend(ids);
        match after.filter(|t| !t.is_empty()) {
            Some(t) => next = Some(t),
            None => return Ok(out),
        }
    }
}

pub async fn secret(hub: &Hub, name: &str) -> Result<String> {
    optional_secret(hub, name)
        .await?
        .ok_or_else(|| match hub.providers().credential_label(name) {
            Some(label) => anyhow!("Corra has no {label}. Add it in Settings › Accounts."),
            None => anyhow!("Corra has no key for this. Add it in Settings › Accounts."),
        })
}

tokio::task_local! {
    static TRIED: (String, Option<String>);
}

pub async fn trying<T>(name: &str, value: Option<&str>, work: impl Future<Output = T>) -> T {
    TRIED
        .scope((name.to_string(), value.map(String::from)), work)
        .await
}

pub async fn optional_secret(hub: &Hub, name: &str) -> Result<Option<String>> {
    let tried = TRIED.try_with(|(tried, value)| (tried == name).then(|| value.clone()));
    if let Ok(Some(value)) = tried {
        return Ok(value);
    }
    Ok(hub
        .secrets()
        .get(name)
        .await?
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty()))
}

pub fn env_map(env: &[(String, String)]) -> serde_json::Map<String, Value> {
    env.iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_message_out_of_each_providers_error_shape() {
        let daytona = api_error(
            "Daytona",
            404,
            r#"{"code":"NOT_FOUND","message":"Sandbox not found","source":"api","trace_id":"t-1"}"#,
        );
        assert_eq!(daytona.message, "Sandbox not found");
        assert_eq!(daytona.code.as_deref(), Some("NOT_FOUND"));

        let e2b = api_error(
            "E2B",
            409,
            r#"{"code":409,"message":"guest agent unresponsive","error_code":"sandbox_snapshot_guest_agent_unresponsive"}"#,
        );
        assert_eq!(e2b.message, "guest agent unresponsive");
        assert_eq!(
            e2b.code.as_deref(),
            Some("sandbox_snapshot_guest_agent_unresponsive")
        );

        let sprites = api_error("Sprites", 404, r#"{"error":"sprite not found"}"#);
        assert_eq!(sprites.message, "sprite not found");
        assert_eq!(sprites.code, None);

        let nested = api_error(
            "Sprites",
            500,
            r#"{"error":{"code":"not_found","message":"no such thing","request_id":"r"}}"#,
        );
        assert_eq!(nested.message, "no such thing");
        assert_eq!(nested.code.as_deref(), Some("not_found"));

        let limited = api_error(
            "Sprites",
            429,
            r#"{"error":"sprite_creation_rate_limited","message":"slow down","retry_after_seconds":3}"#,
        );
        assert_eq!(limited.message, "slow down");
        assert_eq!(
            limited.code.as_deref(),
            Some("sprite_creation_rate_limited")
        );

        let problem = api_error(
            "Sprites",
            402,
            r#"{"type":"about:blank","title":"Payment Required","detail":"Add a card to create more sprites"}"#,
        );
        assert_eq!(problem.message, "Add a card to create more sprites");

        let plain = api_error("Sprites", 409, "service is not running\n");
        assert_eq!(plain.message, "service is not running");
    }
}
