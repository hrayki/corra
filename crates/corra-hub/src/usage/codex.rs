use std::cmp::Ordering::Equal;

use anyhow::{Context, Result, bail};
use corra_proto::{AgentKind, UsageWindow};
use futures_util::future::BoxFuture;
use serde_json::Value;

use super::{accounts, plans};
use crate::hub::HubRef;
use crate::plan::{Plan, PlanCredentials, Service};

pub fn check(hub: &HubRef, during_turns: bool) -> BoxFuture<'_, ()> {
    plans::check(hub, during_turns, Service::Chatgpt, "chatgpt-usage", load)
}

fn account_of(credentials: &PlanCredentials) -> Result<String> {
    accounts::of_sign_in(AgentKind::Codex, credentials.account_id.as_deref())
        .context("the ChatGPT sign-in names no account")
}

fn load(hub: HubRef, plan: Plan) -> BoxFuture<'static, Result<(String, Vec<UsageWindow>)>> {
    Box::pin(read(hub, plan))
}

async fn read(hub: HubRef, plan: Plan) -> Result<(String, Vec<UsageWindow>)> {
    let first = plan.credentials(false).await?;
    let backend = plan.backend();
    let (status, body) = fetch_once(hub.http(), &backend, &first).await?;
    if status == reqwest::StatusCode::UNAUTHORIZED {
        let refreshed = plan
            .credentials_stale(true, Some(&first.access_token))
            .await?;
        let (status, body) = fetch_once(hub.http(), &backend, &refreshed).await?;
        let windows = windows_of_response(status, &body, &backend)?;
        return Ok((account_of(&refreshed)?, windows));
    }
    let windows = windows_of_response(status, &body, &backend)?;
    Ok((account_of(&first)?, windows))
}

fn windows_of_response(
    status: reqwest::StatusCode,
    body: &Value,
    url: &str,
) -> Result<Vec<UsageWindow>> {
    if !status.is_success() {
        bail!(
            "{url} answered {status}: {}",
            body["error"]["message"]
                .as_str()
                .or_else(|| body["message"].as_str())
                .unwrap_or("no message")
        );
    }
    let windows = windows_of(body);
    if windows.is_empty() {
        bail!("{url} answered without usage windows");
    }
    Ok(windows)
}

pub async fn fetch_once(
    http: &reqwest::Client,
    backend: &str,
    credentials: &PlanCredentials,
) -> Result<(reqwest::StatusCode, Value)> {
    let url = format!("{}/wham/usage", backend.trim_end_matches('/'));
    let mut request = http
        .get(&url)
        .bearer_auth(&credentials.access_token)
        .header("accept", "application/json")
        .timeout(std::time::Duration::from_secs(20));
    if let Some(account) = &credentials.account_id {
        request = request.header("ChatGPT-Account-Id", account);
    }
    let resp = request
        .send()
        .await
        .with_context(|| format!("asking {url}"))?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    Ok((status, body))
}

pub fn windows_of(body: &Value) -> Vec<UsageWindow> {
    let mut out = Vec::new();
    let rate_limit = &body["rate_limit"];
    if let Some(w) = window_of(&rate_limit["primary_window"], "codex.primary", "5-hour") {
        out.push(w);
    }
    if let Some(w) = window_of(&rate_limit["secondary_window"], "codex.secondary", "Weekly") {
        out.push(w);
    }
    block_the_fullest(&mut out, rate_limit);
    if let Some(many) = body["additional_rate_limits"].as_array() {
        for extra in many {
            let name = extra["limit_name"]
                .as_str()
                .or_else(|| extra["metered_feature"].as_str())
                .unwrap_or("extra");
            let key = format!("codex.{}", slug(name));
            let limit = &extra["rate_limit"];
            let window = limit
                .get("primary_window")
                .filter(|w| !w.is_null())
                .unwrap_or(extra);
            let mut one: Vec<_> = window_of(window, &key, "5-hour")
                .map(|w| UsageWindow {
                    label: format!("{name} · {}", w.label),
                    ..w
                })
                .into_iter()
                .collect();
            block_the_fullest(&mut one, limit);
            out.append(&mut one);
        }
    }
    out
}

fn refused(limit: &Value) -> bool {
    limit["limit_reached"] == true || limit["allowed"] == false
}

fn block_the_fullest(windows: &mut [UsageWindow], limit: &Value) {
    if !refused(limit) || windows.iter().any(|w| w.blocked) {
        return;
    }
    let fullest = windows
        .iter_mut()
        .max_by(|a, b| a.used_pct.partial_cmp(&b.used_pct).unwrap_or(Equal));
    if let Some(w) = fullest {
        w.blocked = true;
    }
}

fn window_of(window: &Value, key: &str, fallback_label: &str) -> Option<UsageWindow> {
    if window.is_null() || window.as_object().is_none() {
        return None;
    }
    let used = window["used_percent"]
        .as_f64()
        .filter(|p| p.is_finite())
        .or_else(|| window["used_pct"].as_f64().filter(|p| p.is_finite()))?;
    let secs = window["limit_window_seconds"].as_i64();
    let resets_at = window["reset_at"].as_i64().map(|n| {
        if n > 1_000_000_000_000 {
            n
        } else {
            n.saturating_mul(1000)
        }
    });
    Some(UsageWindow {
        source: None,
        key: key.into(),
        label: UsageWindow::span_label(
            secs.and_then(|s| u64::try_from(s / 60).ok()),
            fallback_label,
        ),
        used_pct: Some(used.clamp(0.0, 100.0)),
        resets_at,
        blocked: refused(window) || used >= 100.0,
        detail: None,
    })
}

fn slug(name: &str) -> String {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let collapsed = slug
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if collapsed.is_empty() {
        "extra".into()
    } else {
        collapsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_refusal_blocks_the_full_window_and_additional_limits_are_keyed() {
        let body = json!({
            "rate_limit": {
                "allowed": false,
                "limit_reached": true,
                "primary_window": { "used_percent": 100, "limit_window_seconds": 18000, "reset_at": 1_800_000_000 },
                "secondary_window": { "used_percent": 3, "limit_window_seconds": 604800, "reset_at": 1_800_604_800 }
            },
            "additional_rate_limits": [{
                "limit_name": "GPT-5.4 mini",
                "metered_feature": "codex_mini",
                "rate_limit": {
                    "allowed": true,
                    "primary_window": { "used_percent": 55, "limit_window_seconds": 18000, "reset_at": 1_800_100_000 }
                }
            }]
        });
        let windows = windows_of(&body);
        assert_eq!(windows[0].key, "codex.primary");
        assert_eq!(windows[0].used_pct, Some(100.0));
        assert_eq!(windows[0].resets_at, Some(1_800_000_000_000));
        assert!(windows[0].blocked);
        assert_eq!(windows[1].key, "codex.secondary");
        assert_eq!(windows[1].used_pct, Some(3.0));
        assert!(!windows[1].blocked, "only the full window is hit");
        assert_eq!(windows[2].key, "codex.gpt-5-4-mini");
        assert_eq!(windows[2].used_pct, Some(55.0));
        assert!(!windows[2].blocked);
        assert!(windows_of(&json!({})).is_empty());
    }
}
