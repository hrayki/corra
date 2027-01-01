use anyhow::{Context, Result, bail};
use corra_proto::{AgentKind, UsageWindow};
use futures_util::future::BoxFuture;
use serde_json::Value;

use super::{accounts, machines, plans};
use crate::hub::HubRef;
use crate::plan::{Plan, Service};
use crate::timestamps::parse_rfc3339_ms;

pub fn check(hub: &HubRef, during_turns: bool) -> BoxFuture<'_, ()> {
    Box::pin(async move {
        plans::check(hub, during_turns, Service::Grok, "grok-billing", load).await;
        let on_hub = match hub.plan(AgentKind::Grok) {
            Some(plan) => plan.usable().await,
            None => false,
        };
        if !on_hub {
            machines::check(hub, during_turns, AgentKind::Grok, "xai.api_key").await;
        }
    })
}

fn load(hub: HubRef, plan: Plan) -> BoxFuture<'static, Result<(String, Vec<UsageWindow>)>> {
    Box::pin(async move {
        let mut token = plan.credentials(false).await?.access_token;
        let (mut status, mut body) = fetch(&hub, &plan, &token).await?;
        if status == reqwest::StatusCode::UNAUTHORIZED {
            token = plan
                .credentials_stale(true, Some(&token))
                .await?
                .access_token;
            (status, body) = fetch(&hub, &plan, &token).await?;
        }
        if !status.is_success() {
            bail!("Grok answered {status}: {}", body["error"]);
        }
        let window = window_of(&body).context("Grok named no plan usage")?;
        let account = plan.account_part().await;
        let account = accounts::of_sign_in(AgentKind::Grok, account.as_deref())
            .context("the Grok sign-in names no account")?;
        Ok((account, vec![window]))
    })
}

async fn fetch(hub: &HubRef, plan: &Plan, token: &str) -> Result<(reqwest::StatusCode, Value)> {
    let url = format!("{}/billing?format=credits", plan.backend());
    let resp = hub
        .http()
        .get(&url)
        .bearer_auth(token)
        .header("accept", "application/json")
        .header("x-xai-token-auth", "xai-grok-cli")
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .with_context(|| format!("asking {url}"))?;
    let status = resp.status();
    let body = resp.bytes().await?;
    Ok((status, serde_json::from_slice(&body).unwrap_or_default()))
}

fn window_of(body: &Value) -> Option<UsageWindow> {
    let config = &body["config"];
    let used = config["creditUsagePercent"]
        .as_f64()
        .filter(|p| p.is_finite())?;
    let period = &config["currentPeriod"];
    let (key, label) = match period["type"].as_str() {
        Some("USAGE_PERIOD_TYPE_WEEKLY") => ("weekly", "Weekly"),
        Some("USAGE_PERIOD_TYPE_MONTHLY") => ("monthly", "Monthly"),
        _ => ("plan", "Plan"),
    };
    let beyond = body["on_demand_enabled"] == true
        || config["prepaidBalance"]["val"]
            .as_i64()
            .is_some_and(|cents| cents > 0);
    Some(UsageWindow {
        source: None,
        key: key.into(),
        label: label.into(),
        used_pct: Some(used.clamp(0.0, 100.0)),
        resets_at: period["end"].as_str().and_then(parse_rfc3339_ms),
        blocked: used >= 100.0 && !beyond,
        detail: body["subscription_tier"].as_str().map(String::from),
    })
}
