use anyhow::{Result, anyhow};
use serde_json::Value;

use crate::hub::Hub;

#[derive(Debug)]
pub struct ApiError {
    pub provider: &'static str,
    pub status: u16,
    pub code: Option<String>,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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
    }
}

pub fn status_of(e: &anyhow::Error) -> Option<u16> {
    e.downcast_ref::<ApiError>().map(|a| a.status)
}

pub fn code_of(e: &anyhow::Error) -> Option<&str> {
    e.downcast_ref::<ApiError>().and_then(|a| a.code.as_deref())
}

pub async fn send(provider: &'static str, rb: reqwest::RequestBuilder) -> Result<Value> {
    let r = rb.send().await?;
    let status = r.status();
    let text = r.text().await?;
    if !status.is_success() {
        return Err(api_error(provider, status.as_u16(), &text).into());
    }
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

pub fn secret(hub: &Hub, name: &str) -> Result<String> {
    optional_secret(hub, name)?.ok_or_else(|| anyhow!("add {name} in Settings → Keys"))
}

pub fn optional_secret(hub: &Hub, name: &str) -> Result<Option<String>> {
    Ok(hub
        .secrets
        .get(name)?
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
        assert_eq!(
            daytona.to_string(),
            "Daytona answered 404: Sandbox not found"
        );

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

    #[test]
    fn the_status_survives_being_wrapped() {
        let e: anyhow::Error = api_error("E2B", 404, "{}").into();
        let e = e.context("checking a sandbox");
        assert_eq!(status_of(&e), Some(404));
        assert_eq!(status_of(&anyhow!("not an api error")), None);
    }
}
