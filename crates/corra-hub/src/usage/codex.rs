use std::cmp::Ordering::Equal;

use anyhow::{Context, Result, bail};
use corra_proto::{AgentKind, AgentUsage, ThreadStatus, UsageWindow, now_ms};
use futures_util::future::BoxFuture;
use serde_json::Value;

use super::{DURING_TURNS_MS, ON_OPEN_MS, accounts, ingest_usage};
use crate::chatgpt::ChatgptCredentials;
use crate::hub::HubRef;

pub fn check(hub: &HubRef, during_turns: bool) -> BoxFuture<'_, ()> {
    Box::pin(async move {
        let mut sign_ins = vec![];
        for chatgpt in hub.chatgpt_sign_ins().await {
            if chatgpt.usable().await {
                sign_ins.push(chatgpt);
            }
        }
        if sign_ins.is_empty() {
            return;
        }
        if during_turns && !working(hub).await {
            return;
        }
        let gap = if during_turns {
            DURING_TURNS_MS
        } else {
            ON_OPEN_MS
        };
        if !hub.claim_usage_check(AgentKind::Codex, now_ms(), gap) {
            return;
        }
        for chatgpt in sign_ins {
            let hub = hub.clone();
            tokio::spawn(async move {
                match load(&hub, &chatgpt).await {
                    Ok((account, windows)) => {
                        ingest_usage(
                            &hub,
                            account,
                            AgentUsage {
                                source: Some("chatgpt-usage".into()),
                                account: None,
                                agent: AgentKind::Codex,
                                updated_at: now_ms(),
                                windows,
                                error: None,
                                refreshable: true,
                                complete: true,
                            },
                        )
                        .await;
                    }
                    Err(e) => tracing::debug!("checking Codex usage failed: {e:#}"),
                }
            });
        }
    })
}

async fn working(hub: &HubRef) -> bool {
    hub.db().threads().await.is_ok_and(|threads| {
        threads.iter().any(|t| {
            t.agent == AgentKind::Codex
                && t.hidden_at.is_none()
                && matches!(t.status, ThreadStatus::Running | ThreadStatus::Waiting)
        })
    })
}

fn account_of(credentials: &ChatgptCredentials) -> Result<String> {
    accounts::of_sign_in(AgentKind::Codex, credentials.account_id.as_deref())
        .context("the ChatGPT sign-in names no account")
}

async fn load(
    hub: &HubRef,
    chatgpt: &crate::chatgpt::Chatgpt,
) -> Result<(String, Vec<UsageWindow>)> {
    let first = chatgpt.credentials(false).await?;
    let backend = chatgpt.backend();
    let (status, body) = fetch_once(hub.http(), &backend, &first).await?;
    if status == reqwest::StatusCode::UNAUTHORIZED {
        let refreshed = chatgpt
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
    credentials: &ChatgptCredentials,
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
        label: label_for_window(secs, fallback_label),
        used_pct: Some(used.clamp(0.0, 100.0)),
        resets_at,
        blocked: refused(window) || used >= 100.0,
        detail: None,
    })
}

pub fn label_for_window(limit_window_seconds: Option<i64>, fallback: &str) -> String {
    match limit_window_seconds {
        Some(secs) if secs <= 6 * 3600 => "5-hour".into(),
        Some(secs) if secs >= 6 * 86_400 => "Weekly".into(),
        _ => fallback.into(),
    }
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
    fn wham_windows_read_as_used_percent_resets_and_blocked_state() {
        let body = json!({
            "plan_type": "plus",
            "rate_limit": {
                "allowed": true,
                "limit_reached": false,
                "primary_window": { "used_percent": 12.5, "limit_window_seconds": 18000, "reset_at": 1_800_000_000 },
                "secondary_window": { "used_percent": 40, "limit_window_seconds": 604800, "reset_at": 1_800_604_800 }
            }
        });
        let windows = windows_of(&body);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].key, "codex.primary");
        assert_eq!(windows[0].label, "5-hour");
        assert_eq!(windows[0].used_pct, Some(12.5));
        assert_eq!(windows[0].resets_at, Some(1_800_000_000_000));
        assert!(!windows[0].blocked);
        assert_eq!(windows[1].key, "codex.secondary");
        assert_eq!(windows[1].label, "Weekly");
        assert_eq!(windows[1].used_pct, Some(40.0));
        assert!(!windows[1].blocked);
    }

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
        assert!(windows[0].blocked);
        assert!(!windows[1].blocked, "only the full window is hit");
        assert_eq!(windows[2].key, "codex.gpt-5-4-mini");
        assert_eq!(windows[2].used_pct, Some(55.0));
        assert!(!windows[2].blocked);
        assert_eq!(label_for_window(Some(18000), "Weekly"), "5-hour");
        assert_eq!(label_for_window(Some(604800), "5-hour"), "Weekly");
        assert_eq!(label_for_window(None, "Weekly"), "Weekly");
        assert!(windows_of(&json!({})).is_empty());
    }
}
