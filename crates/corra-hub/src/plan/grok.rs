use reqwest::StatusCode;
use serde_json::Value;

use super::service::{Ask, Body, Started, text};
use super::{EXPIRED_CODE, PollStep, error_code, interval_of, reason};

pub const ISSUER: &str = "https://auth.x.ai";
pub const BACKEND: &str = "https://cli-chat-proxy.grok.com/v1";
pub const CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const SCOPES: &str = "openid profile email offline_access grok-cli:access api:access conversations:read conversations:write workspaces:read workspaces:write";
const DEVICE: &str = "urn:ietf:params:oauth:grant-type:device_code";

pub fn start(issuer: &str) -> Ask {
    Ask {
        url: format!("{issuer}/oauth2/device/code"),
        body: Body::Form(vec![
            ("client_id", CLIENT_ID.into()),
            ("scope", SCOPES.into()),
            ("referrer", "grok-build".into()),
        ]),
    }
}

pub fn started(issuer: &str, answer: &Value) -> Option<Started> {
    let secure = |url: &String| {
        url.starts_with("https://") || (!issuer.starts_with("https://") && url.starts_with("http"))
    };
    Some(Started {
        device: text(answer, "device_code")?,
        user_code: text(answer, "user_code")?,
        url: text(answer, "verification_uri").filter(secure)?,
        interval: interval_of(&answer["interval"]),
    })
}

pub fn poll(issuer: &str, device: &str) -> Ask {
    Ask {
        url: format!("{issuer}/oauth2/token"),
        body: Body::Form(vec![
            ("grant_type", DEVICE.into()),
            ("device_code", device.into()),
            ("client_id", CLIENT_ID.into()),
        ]),
    }
}

pub(crate) fn polled(status: StatusCode, answer: &Value) -> PollStep {
    if status.is_success() {
        return PollStep::Tokens(answer.clone());
    }
    match error_code(answer).as_deref() {
        Some("authorization_pending") => PollStep::Pending,
        Some("slow_down") => PollStep::Slower,
        Some("expired_token") => PollStep::Failed(EXPIRED_CODE.into()),
        Some("access_denied") => PollStep::Failed("Sign-in was cancelled on Grok.".into()),
        _ if status.is_server_error() => PollStep::Pending,
        _ => PollStep::Failed(format!(
            "Grok didn't finish the sign-in: {}",
            reason(answer, status)
        )),
    }
}
