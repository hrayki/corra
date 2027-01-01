use std::collections::HashMap;
use std::sync::Mutex;

use corra_proto::app::HubToApp;
use corra_proto::{AgentKind, AgentUsage, Thread, UsageWindow, now_ms};
use rusqlite::{OptionalExtension, params};

pub mod accounts;
pub mod antigravity;
pub use crate::timestamps::parse_rfc3339_ms;
pub mod codex;
mod grok;
mod machines;
pub mod opencode;
mod plans;

use crate::db::Db;
use crate::hub::{Hub, HubRef, Outbound};

const KEPT_FOR_MS: i64 = 40 * 24 * 60 * 60 * 1000;
const SAME_WINDOW_TOLERANCE_MS: i64 = 5 * 60 * 1000;
pub(crate) const DURING_TURNS_MS: i64 = 5 * 60 * 1000;
pub(crate) const ON_OPEN_MS: i64 = 60 * 1000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Why {
    DuringTurns,
    Opened,
    LimitHit,
}

impl Why {
    fn gap(self) -> i64 {
        match self {
            Why::DuringTurns => DURING_TURNS_MS,
            Why::Opened => ON_OPEN_MS,
            Why::LimitHit => 0,
        }
    }

    async fn run(self, reading: impl Future<Output = ()> + Send + 'static) {
        let reading = tokio::spawn(reading);
        if self == Why::LimitHit {
            reading.await.ok();
        }
    }
}

type Poll = fn(&HubRef, Why) -> futures_util::future::BoxFuture<'_, ()>;

const POLLS: [(AgentKind, Poll); 4] = [
    (AgentKind::Antigravity, antigravity::check),
    (AgentKind::Codex, codex::check),
    (AgentKind::Grok, grok::check),
    (AgentKind::Opencode, opencode::check),
];

pub async fn poll(hub: &HubRef, agent: Option<AgentKind>, why: Why) {
    for (polled, check) in POLLS {
        if agent.is_none_or(|a| a == polled) {
            check(hub, why).await;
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

async fn stored(db: &Db, agent: AgentKind, account: Option<String>) -> Option<AgentUsage> {
    let raw: String = db
        .read(move |c| match account {
            Some(account) => c
                .query_row(
                    "SELECT reading FROM usage_readings WHERE agent = ?1 AND account = ?2",
                    [agent.as_str(), &account],
                    |r| r.get(0),
                )
                .optional(),
            None => c
                .query_row(
                    "SELECT reading FROM usage_readings WHERE agent = ?1 AND account >= 'machine:' AND account < 'machine;' ORDER BY at DESC LIMIT 1",
                    [agent.as_str()],
                    |r| r.get(0),
                )
                .optional(),
        })
        .await
        .ok()
        .flatten()?;
    serde_json::from_str(&raw).ok()
}

fn at_now(mut u: AgentUsage, now: i64) -> Option<AgentUsage> {
    prune_expired(&mut u.windows, now);
    u.refreshable = false;
    u.error = None;
    (!u.windows.is_empty()).then_some(u)
}

async fn change_stored(
    hub: &Hub,
    agent: AgentKind,
    account: String,
    change: impl FnOnce(&mut AgentUsage) -> bool + Send + 'static,
) -> Option<AgentUsage> {
    let shown = match hub.hub_account(agent).await {
        Some(current) => current == account,
        None => accounts::on_a_machine(&account),
    };
    let changed = hub
        .db()
        .write(move |c| {
            let now = now_ms();
            let mut u = c
                .query_row(
                    "SELECT reading FROM usage_readings WHERE agent = ?1 AND account = ?2",
                    [agent.as_str(), &account],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .and_then(|raw| serde_json::from_str::<AgentUsage>(&raw).ok())
                .unwrap_or_else(|| nothing_read(agent, now));
            u.error = None;
            u.refreshable = false;
            u.account = Some(account.clone());
            if !change(&mut u) {
                return anyhow::Ok(None);
            }
            c.execute(
                "INSERT INTO usage_readings (agent, account, at, reading) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(agent, account) DO UPDATE SET at = excluded.at, reading = excluded.reading",
                params![agent.as_str(), account, now, serde_json::to_string(&u)?],
            )?;
            c.execute(
                "DELETE FROM usage_readings WHERE at < ?1",
                [now - KEPT_FOR_MS],
            )?;
            Ok(Some(u))
        })
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("couldn't save the usage reading: {e:#}");
            None
        })?;
    if shown {
        hub.publish(Outbound::All(HubToApp::Usage {
            usage: changed.clone(),
        }));
    } else {
        hub.publish_accounts().await;
    }
    Some(changed)
}

fn nothing_read(agent: AgentKind, at: i64) -> AgentUsage {
    AgentUsage {
        source: None,
        account: None,
        agent,
        updated_at: at,
        windows: vec![],
        error: None,
        refreshable: false,
        complete: false,
    }
}

pub async fn load(hub: &Hub, agent: AgentKind, now: i64) -> Option<AgentUsage> {
    let account = hub.hub_account(agent).await;
    at_now(stored(hub.db(), agent, account).await?, now)
}

pub(crate) async fn load_account(
    hub: &Hub,
    agent: AgentKind,
    account: String,
) -> Option<AgentUsage> {
    at_now(stored(hub.db(), agent, Some(account)).await?, now_ms())
}

pub async fn load_for(hub: &Hub, t: &Thread, agent: AgentKind, now: i64) -> Option<AgentUsage> {
    let account = hub.thread_account(t, agent).await;
    at_now(stored(hub.db(), agent, Some(account)).await?, now)
}

pub async fn blocked(hub: &Hub, t: &Thread, now: i64) -> bool {
    load_for(hub, t, t.agent, now)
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

pub async fn login_changed(hub: &Hub, agent: AgentKind) {
    hub.reset_usage_check(agent);
    let now = now_ms();
    let usage = load(hub, agent, now)
        .await
        .unwrap_or_else(|| nothing_read(agent, 0));
    hub.publish(Outbound::All(HubToApp::Usage { usage }));
    hub.publish_logins().await;
}

pub async fn ingest_usage(hub: &Hub, account: String, incoming: AgentUsage) -> AgentUsage {
    let fallback = incoming.clone();
    change_stored(hub, incoming.agent, account, move |current| {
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
    .await
    .unwrap_or(fallback)
}

pub async fn record_limit_hit(hub: &Hub, t: &Thread, resets_at: Option<i64>, error: Option<&str>) {
    let detail = error
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 140));
    let account = hub.thread_account(t, t.agent).await;
    change_stored(hub, t.agent, account, move |current| {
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
        let label = current
            .windows
            .iter()
            .find(|w| w.key == key)
            .map_or_else(|| "Limit".to_string(), |w| w.label.clone());
        let incoming = vec![UsageWindow {
            source: None,
            label,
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
}

pub async fn limit_resets_at(hub: &HubRef, t: &Thread) -> Option<i64> {
    let (_, check) = POLLS.iter().find(|(polled, _)| *polled == t.agent)?;
    let asked = now_ms();
    check(hub, Why::LimitHit).await;
    let reading = load_for(hub, t, t.agent, now_ms()).await?;
    if reading.updated_at < asked {
        return None;
    }
    reading
        .windows
        .iter()
        .filter(|w| w.blocked)
        .filter_map(|w| w.resets_at)
        .max()
}

pub async fn note_turn_completed(hub: &Hub, t: &Thread) {
    let account = hub.thread_account(t, t.agent).await;
    change_stored(hub, t.agent, account, |current| {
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
}

pub async fn refresh_for(hub: &HubRef, agent: Option<AgentKind>) -> Vec<AgentUsage> {
    poll(hub, agent, Why::Opened).await;
    let now = now_ms();
    let mut out = Vec::new();
    match agent {
        Some(a) => out.push(
            load(hub, a, now)
                .await
                .unwrap_or_else(|| nothing_read(a, 0)),
        ),
        None => {
            for a in AgentKind::ALL {
                out.extend(load(hub, a, now).await);
            }
        }
    }
    out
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

fn normalize_epoch_ms(ts: i64) -> i64 {
    if ts < 1_000_000_000_000 {
        ts.saturating_mul(1000)
    } else {
        ts
    }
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
        assert_eq!(parse_rfc3339_ms("2026-01-01T00:00:0é"), None);
        assert_eq!(parse_rfc3339_ms("2026-01-01T00:00:00+0é0"), None);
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
