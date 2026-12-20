use std::collections::HashMap;
use std::sync::Mutex;

use corra_proto::app::HubToApp;
use corra_proto::{AgentKind, AgentUsage, ThreadId, UsageWindow, now_ms};
use rusqlite::OptionalExtension;
use serde_json::Value;

pub mod antigravity;
pub mod opencode;

use crate::db::Db;
use crate::hub::{Hub, HubRef, Outbound};
use crate::limit_history::Why;

const SAME_WINDOW_TOLERANCE_MS: i64 = 5 * 60 * 1000;
pub(crate) const DURING_TURNS_MS: i64 = 5 * 60 * 1000;
pub(crate) const ON_OPEN_MS: i64 = 60 * 1000;

type Poll = fn(&HubRef, bool) -> futures_util::future::BoxFuture<'_, ()>;

const POLLS: [(AgentKind, Poll); 2] = [
    (AgentKind::Antigravity, antigravity::check),
    (AgentKind::Opencode, opencode::check),
];

pub async fn poll(hub: &HubRef, agent: Option<AgentKind>, during_turns: bool) {
    for (polled, check) in POLLS {
        if agent.is_none_or(|a| a == polled) {
            check(hub, during_turns).await;
        }
    }
}

#[derive(Default)]
pub struct UsageTracker {
    checked: Mutex<HashMap<AgentKind, i64>>,
}

impl UsageTracker {
    pub fn reset(&self, agent: AgentKind) {
        self.checked.lock().unwrap().remove(&agent);
    }

    pub(crate) fn claim(&self, agent: AgentKind, now: i64, gap: i64) -> bool {
        let mut checked = self.checked.lock().unwrap();
        if checked.get(&agent).is_some_and(|at| now - at < gap) {
            return false;
        }
        checked.insert(agent, now);
        true
    }
}

fn other_account(stored: &Option<String>, current: &Option<String>) -> bool {
    match (stored, current) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    }
}

async fn load_stored(hub: &Hub, agent: AgentKind) -> Option<AgentUsage> {
    let raw: String = hub
        .db()
        .read(move |c| {
            c.query_row(
                "SELECT reading FROM usage_readings WHERE agent = ?1",
                [agent.as_str()],
                |r| r.get(0),
            )
            .optional()
        })
        .await
        .ok()
        .flatten()?;
    let mut u = serde_json::from_str::<AgentUsage>(&raw).ok()?;
    u.error = None;
    u.refreshable = false;
    Some(u)
}

async fn change_stored(
    db: &Db,
    agent: AgentKind,
    why: Why,
    change: impl FnOnce(&mut AgentUsage) -> bool + Send + 'static,
) -> Option<AgentUsage> {
    let changed = db
        .write(move |c| {
            let now = now_ms();
            let mut u = c
                .query_row(
                    "SELECT reading FROM usage_readings WHERE agent = ?1",
                    [agent.as_str()],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .and_then(|raw| serde_json::from_str::<AgentUsage>(&raw).ok())
                .unwrap_or(AgentUsage {
                    source: None,
                    account: None,
                    agent,
                    updated_at: now,
                    windows: vec![],
                    error: None,
                    refreshable: false,
                    complete: false,
                });
            u.error = None;
            u.refreshable = false;
            let before = u.windows.clone();
            if !change(&mut u) {
                return anyhow::Ok(None);
            }
            crate::limit_history::keep(c, agent, why, &before, &u.windows, now_ms())?;
            c.execute(
                "INSERT INTO usage_readings (agent, reading) VALUES (?1, ?2) ON CONFLICT(agent) DO UPDATE SET reading = excluded.reading",
                [agent.as_str(), &serde_json::to_string(&u)?],
            )?;
            Ok(Some(u))
        })
        .await;
    changed.unwrap_or_else(|e| {
        tracing::warn!("couldn't save the usage reading: {e:#}");
        None
    })
}

pub async fn load(hub: &Hub, agent: AgentKind, now: i64) -> Option<AgentUsage> {
    let mut u = load_stored(hub, agent).await?;
    let current = hub
        .secrets()
        .usage_fingerprint(hub.chatgpt().account_part().await, agent)
        .await;
    if other_account(&u.account, &current) {
        return None;
    }
    prune_expired(&mut u.windows, now);
    u.refreshable = false;
    u.error = None;
    if u.windows.is_empty() {
        return None;
    }
    Some(u)
}

pub async fn blocked(hub: &Hub, agent: AgentKind, now: i64) -> bool {
    load(hub, agent, now)
        .await
        .is_some_and(|u| u.windows.iter().any(|w| w.blocked))
}

pub async fn all_messages(hub: &Hub) -> Vec<HubToApp> {
    let now = now_ms();
    let mut out = Vec::new();
    for a in AgentKind::ALL {
        if let Some(usage) = load(hub, a, now).await {
            out.push(HubToApp::Usage { usage });
        }
    }
    out
}

pub async fn publish_current(hub: &Hub, agent: AgentKind) {
    let now = now_ms();
    let usage = load(hub, agent, now).await.unwrap_or(AgentUsage {
        source: None,
        account: None,
        agent,
        updated_at: 0,
        windows: vec![],
        error: None,
        refreshable: false,
        complete: false,
    });
    hub.publish(Outbound::All(HubToApp::Usage { usage }));
}

pub async fn clear(db: &Db, agent: AgentKind) {
    change_stored(db, agent, Why::Reading, |current| {
        if current.windows.is_empty() && current.account.is_none() {
            return false;
        }
        current.windows.clear();
        current.account = None;
        current.updated_at = now_ms();
        true
    })
    .await;
}

pub async fn ingest_usage(hub: &Hub, incoming: AgentUsage) -> AgentUsage {
    let agent = incoming.agent;
    let fallback = incoming.clone();
    let account = hub
        .secrets()
        .usage_fingerprint(hub.chatgpt().account_part().await, agent)
        .await
        .or(incoming.account.clone());
    let changed = change_stored(hub.db(), agent, Why::Reading, move |current| {
        if other_account(&current.account, &account) {
            current.windows.clear();
        }
        if account.is_some() {
            current.account = account.clone();
        }
        let now = now_ms();
        let source = incoming.source.as_deref().unwrap_or("reading");
        let reading = if incoming.complete {
            Reading::Complete(source)
        } else {
            Reading::Partial(source)
        };
        merge_windows(&mut current.windows, incoming.windows, reading, now);
        current.updated_at = if incoming.updated_at > 0 {
            incoming.updated_at
        } else {
            now
        };
        true
    })
    .await;
    if let Some(usage) = &changed {
        hub.publish(Outbound::All(HubToApp::Usage {
            usage: usage.clone(),
        }));
    }
    changed.unwrap_or(fallback)
}

pub async fn ingest_rate_limit(hub: &Hub, agent: AgentKind, raw: &Value) -> Option<AgentUsage> {
    let claude_shaped = [
        "rate_limit_info",
        "unifiedWindows",
        "rateLimitType",
        "utilization",
        "resetsAt",
        "status",
    ]
    .iter()
    .any(|k| raw.get(k).is_some());
    let incoming = if claude_shaped {
        parse_claude_rate_limit_event(raw)
    } else {
        parse_generic_rate_limit(raw)
    };
    if incoming.is_empty() {
        return None;
    }
    let account = hub
        .secrets()
        .usage_fingerprint(hub.chatgpt().account_part().await, agent)
        .await;
    let changed = change_stored(hub.db(), agent, Why::Reading, move |current| {
        if other_account(&current.account, &account) {
            current.windows.clear();
        }
        if account.is_some() {
            current.account = account.clone();
        }
        let now = now_ms();
        merge_windows(
            &mut current.windows,
            incoming,
            Reading::Partial("rate-limit"),
            now,
        );
        current.updated_at = now;
        true
    })
    .await;
    if let Some(usage) = &changed {
        hub.publish(Outbound::All(HubToApp::Usage {
            usage: usage.clone(),
        }));
    }
    changed
}

pub async fn record_limit_hit(
    hub: &Hub,
    agent: AgentKind,
    thread: ThreadId,
    resets_at: Option<i64>,
    error: Option<&str>,
) {
    let detail = error
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 140));
    let account = hub
        .secrets()
        .usage_fingerprint(hub.chatgpt().account_part().await, agent)
        .await;
    let changed = change_stored(hub.db(), agent, Why::Hit(thread), move |current| {
        if other_account(&current.account, &account) {
            return false;
        }
        if account.is_some() {
            current.account = account.clone();
        }
        let now = now_ms();
        let resets_at = resets_at.map(normalize_epoch_ms).filter(|r| *r > now);
        prune_expired(&mut current.windows, now);
        let key = if let Some(r) = resets_at
            && let Some(matched) = current.windows.iter().find(|w| {
                w.resets_at
                    .is_some_and(|wr| (wr - r).abs() <= SAME_WINDOW_TOLERANCE_MS)
            }) {
            matched.key.clone()
        } else if current.windows.iter().any(|w| w.key == "five_hour") {
            "five_hour".to_string()
        } else {
            "limit".to_string()
        };
        let incoming = vec![UsageWindow {
            source: None,
            label: window_label(&key),
            key,
            used_pct: Some(100.0),
            resets_at,
            blocked: true,
            detail,
        }];
        merge_windows(&mut current.windows, incoming, Reading::Partial("hit"), now);
        current.updated_at = now;
        true
    })
    .await;
    if let Some(usage) = &changed {
        hub.publish(Outbound::All(HubToApp::Usage {
            usage: usage.clone(),
        }));
    }
}

pub async fn note_turn_completed(hub: &Hub, agent: AgentKind) {
    let changed = change_stored(hub.db(), agent, Why::Reading, |current| {
        let stuck = |w: &UsageWindow| w.blocked && w.resets_at.is_none();
        if !current.windows.iter().any(stuck) {
            return false;
        }
        current
            .windows
            .retain(|w| !(stuck(w) && (w.key == "quota" || w.key == "limit")));
        for w in current.windows.iter_mut().filter(|w| stuck(w)) {
            w.blocked = false;
            w.detail = None;
        }
        current.updated_at = now_ms();
        true
    })
    .await;
    if let Some(usage) = &changed {
        hub.publish(Outbound::All(HubToApp::Usage {
            usage: usage.clone(),
        }));
    }
}

pub async fn refresh_for(
    hub: &HubRef,
    agent: Option<AgentKind>,
) -> anyhow::Result<Vec<AgentUsage>> {
    poll(hub, agent, false).await;
    let now = now_ms();
    match agent {
        Some(a) => Ok(vec![refresh(hub, a, true).await?]),
        None => {
            let mut out = Vec::new();
            for a in AgentKind::ALL {
                if let Some(u) = load(hub, a, now).await {
                    out.push(u);
                }
            }
            Ok(out)
        }
    }
}

pub async fn refresh(hub: &HubRef, agent: AgentKind, _manual: bool) -> anyhow::Result<AgentUsage> {
    let now = now_ms();
    Ok(load(hub, agent, now).await.unwrap_or(AgentUsage {
        source: None,
        account: None,
        agent,
        updated_at: 0,
        windows: vec![],
        error: None,
        refreshable: false,
        complete: false,
    }))
}

pub fn parse_claude_rate_limit_event(raw: &Value) -> Vec<UsageWindow> {
    let info = raw.get("rate_limit_info").unwrap_or(raw);
    let Some(obj) = info.as_object() else {
        return vec![];
    };
    let mut out = Vec::new();
    if let Some(many) = obj.get("unifiedWindows").and_then(Value::as_object)
        && !many.is_empty()
    {
        for (k, v) in many {
            if let Some(w) = parse_claude_event_window(k, v) {
                out.push(w);
            }
        }
    } else if obj.contains_key("status")
        || obj.contains_key("resetsAt")
        || obj.contains_key("resets_at")
        || obj.contains_key("utilization")
    {
        let key = obj
            .get("rateLimitType")
            .or_else(|| obj.get("rate_limit_type"))
            .and_then(Value::as_str)
            .unwrap_or("limit");
        if let Some(w) = parse_claude_event_window(key, info) {
            out.push(w);
        }
    }
    sort_windows(&mut out);
    out
}

fn parse_claude_event_window(key: &str, v: &Value) -> Option<UsageWindow> {
    let obj = v.as_object()?;
    let blocked = obj.get("status").and_then(Value::as_str) == Some("rejected");
    let mut used_pct = obj
        .get("utilization")
        .and_then(Value::as_f64)
        .filter(|u| u.is_finite())
        .map(|u| (if u <= 1.0 { u * 100.0 } else { u }).clamp(0.0, 100.0));
    if blocked && used_pct.is_none_or(|p| p == 0.0) {
        used_pct = Some(100.0);
    }
    let resets_at = obj
        .get("resetsAt")
        .or_else(|| obj.get("resets_at"))
        .and_then(parse_timestamp_value);
    if used_pct.is_none() && resets_at.is_none() && !blocked {
        return None;
    }
    Some(UsageWindow {
        source: None,
        key: key.to_string(),
        label: window_label(key),
        used_pct,
        resets_at,
        blocked,
        detail: None,
    })
}

fn parse_generic_rate_limit(raw: &Value) -> Vec<UsageWindow> {
    let Some(obj) = raw.as_object() else {
        return vec![];
    };
    let key = obj
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or("quota")
        .to_string();
    let label = obj
        .get("label")
        .and_then(Value::as_str)
        .map(String::from)
        .unwrap_or_else(|| window_label(&key));
    let used_pct = obj
        .get("used_pct")
        .and_then(Value::as_f64)
        .filter(|u| u.is_finite())
        .map(|u| u.clamp(0.0, 100.0));
    let resets_at = obj.get("resets_at").and_then(parse_timestamp_value);
    let blocked = obj.get("blocked").and_then(Value::as_bool).unwrap_or(false);
    let detail = obj
        .get("detail")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 140));
    if used_pct.is_none() && resets_at.is_none() && !blocked {
        return vec![];
    }
    vec![UsageWindow {
        source: None,
        key,
        label,
        used_pct,
        resets_at,
        blocked,
        detail,
    }]
}

fn per_model(key: &str) -> bool {
    key.starts_with("seven_day_") || key.starts_with("five_hour_")
}

pub fn prune_expired(windows: &mut Vec<UsageWindow>, now: i64) {
    windows.retain_mut(|w| {
        if let Some(r) = w.resets_at
            && r <= now
        {
            if w.key == "quota" || w.key == "limit" || per_model(&w.key) {
                return false;
            }
            w.used_pct = Some(0.0);
            w.blocked = false;
            w.resets_at = None;
            w.detail = None;
        }
        true
    });
}

#[derive(Clone, Copy)]
pub enum Reading<'a> {
    Partial(&'a str),
    Complete(&'a str),
}

impl Reading<'_> {
    fn source(self) -> String {
        match self {
            Reading::Partial(s) | Reading::Complete(s) => s.to_string(),
        }
    }
}

pub fn merge_windows(
    existing: &mut Vec<UsageWindow>,
    incoming: Vec<UsageWindow>,
    reading: Reading<'_>,
    now: i64,
) {
    prune_expired(existing, now);
    if incoming.is_empty() {
        sort_windows(existing);
        return;
    }
    let complete = matches!(reading, Reading::Complete(_));
    if let Reading::Complete(source) = reading {
        existing.retain(|w| {
            w.source.as_deref().is_some_and(|s| s != source)
                || incoming.iter().any(|i| i.key == w.key)
                || w.blocked
        });
    }
    let has_named_allowed = !complete
        && incoming
            .iter()
            .any(|w| w.key != "limit" && w.key != "quota" && !w.blocked);
    for mut w in incoming {
        if w.resets_at.is_some_and(|r| r <= now) {
            continue;
        }
        if w.blocked && w.used_pct.is_none_or(|p| p == 0.0) {
            w.used_pct = Some(100.0);
        }
        match existing.iter_mut().find(|e| e.key == w.key) {
            Some(cur) => update_window(cur, w, reading),
            None => {
                w.source = Some(reading.source());
                existing.push(w);
            }
        }
    }
    if has_named_allowed {
        existing.retain(|w| w.key != "limit");
    }
    prune_expired(existing, now);
    sort_windows(existing);
}

fn update_window(cur: &mut UsageWindow, w: UsageWindow, reading: Reading<'_>) {
    let same_period = match (cur.resets_at, w.resets_at) {
        (Some(a), Some(b)) => (a - b).abs() <= SAME_WINDOW_TOLERANCE_MS,
        _ => true,
    };
    let preserve_pct = !w.blocked
        && w.used_pct == Some(0.0)
        && same_period
        && cur.used_pct.is_some_and(|p| p > 0.0);
    let still_hit = matches!(reading, Reading::Complete(_))
        && cur.blocked
        && !w.blocked
        && same_period
        && w.used_pct.is_none_or(|p| p >= 100.0);
    cur.label = w.label;
    if !preserve_pct && w.used_pct.is_some() {
        cur.used_pct = w.used_pct;
    }
    if w.resets_at.is_some() {
        cur.resets_at = w.resets_at;
    }
    if still_hit {
        return;
    }
    cur.blocked = w.blocked;
    if w.detail.is_some() {
        cur.detail = w.detail;
    } else if !w.blocked {
        cur.detail = None;
    }
    if matches!(reading, Reading::Complete(_)) || cur.source.is_none() {
        cur.source = Some(reading.source());
    }
}

fn sort_windows(windows: &mut [UsageWindow]) {
    windows.sort_by(|a, b| window_order(&a.key).cmp(&window_order(&b.key)));
}

fn window_order(key: &str) -> (u8, &str) {
    let rank = match key {
        "five_hour" => 0,
        "seven_day" => 1,
        "seven_day_sonnet" => 2,
        "seven_day_opus" => 3,
        k if k.starts_with("seven_day_") => 4,
        "extra_usage" => 5,
        "gemini-5h" => 6,
        "gemini-weekly" => 7,
        "3p-5h" => 8,
        "3p-weekly" => 9,
        "quota" | "limit" => 10,
        _ => 11,
    };
    (rank, key)
}

fn title_case(s: &str) -> String {
    s.split(['_', '-'])
        .filter(|p| !p.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn window_label(key: &str) -> String {
    match key {
        "five_hour" => "5-hour".into(),
        "seven_day" => "Weekly".into(),
        "seven_day_sonnet" => "Weekly (Sonnet)".into(),
        "seven_day_opus" => "Weekly (Opus)".into(),
        "seven_day_overage_included" => "Weekly (Fable)".into(),
        "seven_day_oauth_apps" => "OAuth apps".into(),
        "extra_usage" => "Extra usage".into(),
        "gemini-5h" => "Gemini · 5-hour".into(),
        "gemini-weekly" => "Gemini · Weekly".into(),
        "3p-5h" => "Claude/GPT · 5-hour".into(),
        "3p-weekly" => "Claude/GPT · Weekly".into(),
        "quota" => "Quota".into(),
        "limit" => "Limit".into(),
        other => {
            if let Some(rest) = other.strip_prefix("seven_day_") {
                format!("Weekly ({})", title_case(rest))
            } else if let Some(rest) = other.strip_prefix("five_hour_") {
                format!("5-hour ({})", title_case(rest))
            } else {
                let t = title_case(other);
                if t.is_empty() { "Limit".into() } else { t }
            }
        }
    }
}

fn parse_timestamp_value(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        return Some(normalize_epoch_ms(n));
    }
    if let Some(f) = v.as_f64()
        && f.is_finite()
        && f > 0.0
    {
        return Some(normalize_epoch_ms(f as i64));
    }
    v.as_str().and_then(parse_rfc3339_ms)
}

fn normalize_epoch_ms(ts: i64) -> i64 {
    if ts < 1_000_000_000_000 {
        ts.saturating_mul(1000)
    } else {
        ts
    }
}

pub fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: i64 = s[11..13].parse().ok()?;
    let minute: i64 = s[14..16].parse().ok()?;
    let second: i64 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    let mut rest = &s[19..];
    let mut ms: i64 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        let frac = &after_dot[..digits];
        let mut scale = 100;
        for b in frac.bytes().take(3) {
            ms += i64::from(b - b'0') * scale;
            scale /= 10;
        }
        rest = &after_dot[digits..];
    }
    let offset_secs: i64 = if rest.eq_ignore_ascii_case("z") {
        0
    } else {
        let sign_byte = rest.as_bytes().first()?;
        let sign = match sign_byte {
            b'+' => 1_i64,
            b'-' => -1_i64,
            _ => return None,
        };
        let tz = &rest[1..];
        let (oh, om) = if tz.len() == 5 && tz.as_bytes()[2] == b':' {
            (tz[0..2].parse::<i64>().ok()?, tz[3..5].parse::<i64>().ok()?)
        } else if tz.len() == 4 {
            (tz[0..2].parse::<i64>().ok()?, tz[2..4].parse::<i64>().ok()?)
        } else {
            return None;
        };
        if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    };
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs;
    Some(secs * 1000 + ms)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rfc3339_timestamps_parse_to_epoch_ms() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("2026-04-11T07:00:00.528743+00:00"),
            Some(1_775_890_800_528)
        );
        assert_eq!(
            parse_rfc3339_ms("2026-04-11T09:00:00+02:00"),
            Some(1_775_890_800_000)
        );
        assert_eq!(
            parse_rfc3339_ms("2026-04-11T02:00:00-05:00"),
            Some(1_775_890_800_000)
        );
        assert_eq!(parse_rfc3339_ms("not-a-timestamp"), None);
    }

    #[test]
    fn passive_zero_utilization_preserves_existing_percentage_in_same_window() {
        let now = 1_775_880_000_000;
        let reset_5h = 1_775_890_800_000;
        let reset_7d = 1_776_400_000_000;
        let mut windows = vec![
            UsageWindow {
                source: None,
                key: "five_hour".into(),
                label: "5-hour".into(),
                used_pct: Some(42.0),
                resets_at: Some(reset_5h),
                blocked: false,
                detail: None,
            },
            UsageWindow {
                source: None,
                key: "seven_day".into(),
                label: "Weekly".into(),
                used_pct: Some(19.0),
                resets_at: Some(reset_7d),
                blocked: false,
                detail: None,
            },
        ];
        let event = json!({
            "rate_limit_info": {
                "rateLimitType": "five_hour",
                "resetsAt": reset_5h / 1000,
                "status": "allowed",
                "unifiedWindows": {
                    "five_hour": { "resetsAt": reset_5h / 1000, "status": "allowed", "utilization": 0 }
                }
            }
        });
        let incoming = parse_claude_rate_limit_event(&event);
        merge_windows(&mut windows, incoming, Reading::Partial("rate-limit"), now);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].key, "five_hour");
        assert_eq!(windows[0].used_pct, Some(42.0));
        assert_eq!(windows[1].key, "seven_day");
        assert_eq!(windows[1].used_pct, Some(19.0));
    }

    #[test]
    fn passive_rejected_event_marks_blocked_and_100_pct() {
        let now: i64 = 1_775_880_000_000;
        let reset_5h: i64 = 1_775_890_800_000;
        let mut windows = vec![];
        let event = json!({
            "rate_limit_info": {
                "rateLimitType": "five_hour",
                "resetsAt": reset_5h / 1000,
                "status": "rejected",
                "unifiedWindows": {
                    "five_hour": { "resetsAt": reset_5h / 1000, "status": "rejected", "utilization": 0 },
                    "seven_day": { "resetsAt": (reset_5h / 1000) + 345_600, "status": "allowed", "utilization": 0.25 }
                }
            }
        });
        let incoming = parse_claude_rate_limit_event(&event);
        merge_windows(&mut windows, incoming, Reading::Partial("rate-limit"), now);
        assert_eq!(windows[0].key, "five_hour");
        assert!(windows[0].blocked);
        assert_eq!(windows[0].used_pct, Some(100.0));
        assert_eq!(windows[1].key, "seven_day");
        assert!(!windows[1].blocked);
        assert_eq!(windows[1].used_pct, Some(25.0));
    }

    #[test]
    fn an_empty_reading_keeps_existing_non_expired_windows() {
        let now = 1_775_880_000_000;
        let reset = now + 3_600_000;
        let mut windows = vec![UsageWindow {
            source: Some("codex".into()),
            key: "primary".into(),
            label: "5-hour".into(),
            used_pct: Some(39.0),
            resets_at: Some(reset),
            blocked: false,
            detail: None,
        }];
        merge_windows(&mut windows, vec![], Reading::Complete("codex"), now);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].used_pct, Some(39.0));
        assert_eq!(windows[0].resets_at, Some(reset));
    }

    #[test]
    fn expired_windows_auto_clear_blocked_state_and_reset_usage() {
        let past = 1_775_880_000_000;
        let now = past + 60_000;
        let mut windows = vec![
            UsageWindow {
                source: None,
                key: "five_hour".into(),
                label: "5-hour".into(),
                used_pct: Some(100.0),
                resets_at: Some(past),
                blocked: true,
                detail: None,
            },
            UsageWindow {
                source: None,
                key: "quota".into(),
                label: "Quota".into(),
                used_pct: Some(100.0),
                resets_at: Some(past),
                blocked: true,
                detail: Some("Out of quota".into()),
            },
        ];
        prune_expired(&mut windows, now);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].key, "five_hour");
        assert_eq!(windows[0].used_pct, Some(0.0));
        assert!(!windows[0].blocked);
        assert_eq!(windows[0].resets_at, None);
    }
}
