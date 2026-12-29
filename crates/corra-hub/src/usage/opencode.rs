use anyhow::{Context, Result, bail};
use corra_proto::{AgentKind, AgentUsage, ThreadStatus, UsageWindow, now_ms};
use futures_util::future::BoxFuture;
use serde_json::Value;

use super::{DURING_TURNS_MS, ON_OPEN_MS, accounts, ingest_usage, parse_rfc3339_ms};
use crate::hub::HubRef;

pub const GO_USAGE: &str = "https://opencode.ai/inference/go/v1/usage";
const KEY: &str = "opencode.api_key";
const VAR: &str = "OPENCODE_API_KEY";
const WINDOWS: [(&str, &str, &str); 3] = [
    ("rolling", "five_hour", "Go · 5-hour"),
    ("weekly", "seven_day", "Go · Weekly"),
    ("monthly", "monthly", "Go · Monthly"),
];

pub fn check(hub: &HubRef, during_turns: bool) -> BoxFuture<'_, ()> {
    Box::pin(async move {
        let Some(key) = hub
            .secrets()
            .get(KEY)
            .await
            .ok()
            .flatten()
            .filter(|k| !k.trim().is_empty())
        else {
            return;
        };
        if during_turns && !working(hub).await {
            return;
        }
        let gap = if during_turns {
            DURING_TURNS_MS
        } else {
            ON_OPEN_MS
        };
        if !hub.claim_usage_check(AgentKind::Opencode, now_ms(), gap) {
            return;
        }
        let hub = hub.clone();
        tokio::spawn(async move {
            match fetch(hub.http(), GO_USAGE, key.trim()).await {
                Ok(Some(windows)) => {
                    ingest_usage(
                        &hub,
                        accounts::of_login(VAR, key.trim()),
                        AgentUsage {
                            source: Some("opencode-go".into()),
                            account: None,
                            agent: AgentKind::Opencode,
                            updated_at: now_ms(),
                            windows,
                            error: None,
                            refreshable: false,
                            complete: true,
                        },
                    )
                    .await;
                }
                Ok(None) => tracing::debug!("the OpenCode key has no OpenCode Go plan"),
                Err(e) => tracing::debug!("checking OpenCode Go's usage failed: {e:#}"),
            }
        });
    })
}

async fn working(hub: &HubRef) -> bool {
    hub.db().threads().await.is_ok_and(|threads| {
        threads.iter().any(|t| {
            t.agent == AgentKind::Opencode
                && t.hidden_at.is_none()
                && matches!(t.status, ThreadStatus::Running | ThreadStatus::Waiting)
        })
    })
}

pub async fn fetch(
    http: &reqwest::Client,
    url: &str,
    key: &str,
) -> Result<Option<Vec<UsageWindow>>> {
    let resp = http
        .get(url)
        .bearer_auth(key)
        .header("accept", "application/json")
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .with_context(|| format!("asking {url}"))?;
    let status = resp.status();
    if status == reqwest::StatusCode::FORBIDDEN {
        return Ok(None);
    }
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        bail!(
            "{url} answered {status}: {}",
            body["error"]["message"].as_str().unwrap_or("no message")
        );
    }
    let windows = windows_of(&body);
    if windows.is_empty() {
        bail!("{url} answered without usage windows");
    }
    Ok(Some(windows))
}

pub fn windows_of(body: &Value) -> Vec<UsageWindow> {
    WINDOWS
        .iter()
        .filter_map(|(field, key, label)| {
            let w = &body["usage"][field];
            let used = w["percent"].as_f64().filter(|p| p.is_finite())?;
            let limited = w["status"].as_str().is_some_and(|s| s != "ok");
            Some(UsageWindow {
                source: None,
                key: (*key).into(),
                label: (*label).into(),
                used_pct: Some(used.clamp(0.0, 100.0)),
                resets_at: w["resetsAt"].as_str().and_then(parse_rfc3339_ms),
                blocked: limited || used >= 100.0,
                detail: None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn go_windows_read_as_used_percent_and_a_rate_limited_window_blocks() {
        let body = json!({ "usage": {
            "rolling": { "status": "ok", "percent": 0, "resetsAt": "2026-10-14T22:22:28.331Z" },
            "weekly": { "status": "rate-limited", "percent": 94, "resetsAt": "2026-10-19T00:00:00.000Z" },
            "monthly": { "status": "ok", "percent": 47 }
        } });
        let got: Vec<(String, Option<f64>, Option<i64>, bool)> = windows_of(&body)
            .into_iter()
            .map(|w| (w.key, w.used_pct, w.resets_at, w.blocked))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "five_hour".into(),
                    Some(0.0),
                    Some(1_792_016_548_331),
                    false
                ),
                (
                    "seven_day".into(),
                    Some(94.0),
                    Some(1_792_368_000_000),
                    true
                ),
                ("monthly".into(), Some(47.0), None, false),
            ]
        );
        assert!(windows_of(&json!({ "usage": {} })).is_empty());
    }
}
