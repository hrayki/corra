use corra_proto::{AgentUsage, UsageWindow, now_ms};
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
        account: None,
        agent: st.agent.kind(),
        updated_at: now_ms(),
        windows,
        error: None,
        refreshable: false,
        complete: true,
    });
}

pub(super) fn resets_at(error: &Value) -> Option<i64> {
    if error["code"].as_i64() != Some(EXCEEDED) {
        return None;
    }
    let data = &error["data"];
    let at = data["resetsAt"].as_str().and_then(rfc3339_ms);
    at.or_else(|| Some(now_ms() + data["retryAfterMs"].as_i64()?))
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
        let windows = windows(&snapshot);
        assert_eq!(
            windows
                .iter()
                .map(|w| (w.key.as_str(), w.used_pct, w.resets_at, w.blocked))
                .collect::<Vec<_>>(),
            [
                ("plan.five_hour", Some(100.0), Some(1_791_309_600_000), true),
                ("plan.seven_day", Some(64.0), Some(1_791_536_400_000), false),
                ("extra_usage.monthly_cap", Some(25.0), None, false),
            ]
        );
    }
}
