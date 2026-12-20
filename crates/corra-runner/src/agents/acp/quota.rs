use corra_proto::{AgentUsage, UsageWindow, now_ms, usage_account};
use serde_json::Value;

use super::{Acp, State};
use crate::agents::SessionCtx;

pub(super) const EXCEEDED: i64 = -32003;

pub(super) fn offered(init: &Value) -> bool {
    init["agentCapabilities"]["quota"].is_object()
}

pub(super) async fn ask(ctx: &SessionCtx, acp: &mut Acp, st: &State) {
    if !st.quota {
        return;
    }
    match acp.call("quota/status", serde_json::json!({})).await {
        Ok(Ok(snapshot)) => show(ctx, st, &snapshot),
        Ok(Err((_, m))) => tracing::debug!("{} gave no quota: {m}", acp.program),
        Err(e) => tracing::debug!("asking {} for its quota failed: {e:#}", acp.program),
    }
}

pub(super) fn show(ctx: &SessionCtx, st: &State, snapshot: &Value) {
    let windows = windows(snapshot);
    if windows.is_empty() {
        return;
    }
    ctx.out.usage(AgentUsage {
        source: Some("acp-quota".into()),
        account: account_of(ctx),
        agent: st.agent.kind(),
        updated_at: now_ms(),
        windows,
        error: None,
        refreshable: false,
        complete: true,
    });
}

fn account_of(ctx: &SessionCtx) -> Option<String> {
    let vars: Vec<String> = ctx
        .spec
        .agent
        .logins()
        .iter()
        .flat_map(|group| {
            group
                .iter()
                .filter(|key| !key.on_hub)
                .map(|key| key.var.to_string())
        })
        .collect();
    let parts: Vec<(String, String)> = ctx
        .spec
        .agent_env
        .iter()
        .filter(|(name, value)| vars.contains(name) && !value.trim().is_empty())
        .cloned()
        .collect();
    usage_account(&parts)
}

pub(super) fn resets_at(error: &Value) -> Option<i64> {
    (error["code"].as_i64() == Some(EXCEEDED))
        .then(|| error["data"]["resetsAt"].as_str().and_then(rfc3339_ms))
        .flatten()
}

fn rfc3339_ms(s: &str) -> Option<i64> {
    let t = time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()?;
    Some((t.unix_timestamp_nanos() / 1_000_000) as i64)
}

pub(super) fn windows(snapshot: &Value) -> Vec<UsageWindow> {
    let mut out = Vec::new();
    for pool in snapshot["pools"].as_array().into_iter().flatten() {
        let Some(pool_id) = pool["poolId"].as_str() else {
            continue;
        };
        let exhausted = pool["state"] == "exhausted";
        for meter in pool["meters"].as_array().into_iter().flatten() {
            let Some(meter_id) = meter["meterId"].as_str() else {
                continue;
            };
            let f = |k: &str| meter[k].as_f64().filter(|v| v.is_finite());
            let used_pct = f("usedPercent")
                .or_else(|| Some(f("used")? / f("limit").filter(|l| *l > 0.0)? * 100.0))
                .map(|p| p.clamp(0.0, 100.0));
            let resets_at = meter["resetsAt"].as_str().and_then(rfc3339_ms);
            let blocked = meter["status"] == "exceeded"
                || (exhausted && used_pct.is_some_and(|p| p >= 100.0));
            if used_pct.is_none() && resets_at.is_none() && !blocked {
                continue;
            }
            let label = match (meter["label"].as_str(), pool["label"].as_str()) {
                (Some(m), Some(p)) if !m.contains(p) => format!("{p} · {m}"),
                (Some(m), _) => m.to_string(),
                (None, Some(p)) => format!("{p} · {meter_id}"),
                (None, None) => format!("{pool_id} · {meter_id}"),
            };
            out.push(UsageWindow {
                source: None,
                key: format!("{pool_id}.{meter_id}"),
                label,
                used_pct,
                resets_at,
                blocked,
                detail: pool["description"].as_str().map(String::from),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_quota_snapshot_becomes_one_window_per_meter() {
        let snapshot = json!({ "pools": [
            { "poolId": "plan", "label": "Plan usage", "state": "exhausted", "meters": [
                { "meterId": "five_hour", "label": "5-hour limit", "usedPercent": 100, "window": "PT5H", "resetsAt": "2026-10-06T18:00:00Z", "status": "exceeded" },
                { "meterId": "seven_day", "label": "Weekly limit", "usedPercent": 64, "window": "P7D", "resetsAt": "2026-10-09T09:00:00Z", "status": "ok" } ] },
            { "poolId": "extra_usage", "label": "Extra usage", "state": "available", "meters": [
                { "meterId": "monthly_cap", "label": "Monthly spend limit", "used": 12.5, "limit": 50, "unit": "USD", "status": "ok" } ] },
            { "poolId": "credits", "description": "Disabled by your organization", "state": "unavailable", "meters": [
                { "meterId": "balance", "remaining": 3, "unit": "credits" } ] },
            { "label": "no id", "meters": [] }
        ] });
        let got: Vec<String> = windows(&snapshot)
            .into_iter()
            .map(|w| {
                format!(
                    "{} | {} | {:?} | {:?} | {}",
                    w.key, w.label, w.used_pct, w.resets_at, w.blocked
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                "plan.five_hour | Plan usage · 5-hour limit | Some(100.0) | Some(1791309600000) | true",
                "plan.seven_day | Plan usage · Weekly limit | Some(64.0) | Some(1791536400000) | false",
                "extra_usage.monthly_cap | Extra usage · Monthly spend limit | Some(25.0) | None | false",
            ]
        );
    }

    #[test]
    fn only_a_quota_exceeded_error_names_a_reset() {
        let exceeded = json!({ "code": -32003, "message": "Quota exceeded", "data": { "poolId": "plan", "meterId": "five_hour", "resetsAt": "2026-10-06T18:00:00Z" } });
        assert_eq!(resets_at(&exceeded), Some(1_791_309_600_000));
        let other = json!({ "code": -32603, "data": { "resetsAt": "2026-10-06T18:00:00Z" } });
        assert_eq!(resets_at(&other), None);
    }
}
