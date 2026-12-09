use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::hub::{Hub, HubRef};

const PREFIX: &str = "reminder:";
const MAX_PER_THREAD: usize = 20;
const MIN_DELAY_MS: i64 = 10 * 1000;
const MAX_DELAY_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const MAX_MESSAGE_CHARS: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reminder {
    pub id: String,
    pub thread: ThreadId,
    pub at: i64,
    pub message: String,
    pub created_at: i64,
}

fn key(thread: ThreadId, id: &str) -> String {
    format!("{PREFIX}{thread}:{id}")
}

pub fn list(hub: &Hub, thread: ThreadId) -> Result<Vec<Reminder>> {
    let prefix = format!("{PREFIX}{thread}:");
    let mut out = Vec::new();
    for k in hub.db.kv_keys(&prefix)? {
        if let Some(raw) = hub.db.kv_get(&k)?
            && let Ok(r) = serde_json::from_str::<Reminder>(&raw)
        {
            out.push(r);
        }
    }
    out.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
    Ok(out)
}

pub fn all(hub: &Hub) -> Result<Vec<Reminder>> {
    let mut out = Vec::new();
    for k in hub.db.kv_keys(PREFIX)? {
        if let Some(raw) = hub.db.kv_get(&k)?
            && let Ok(r) = serde_json::from_str::<Reminder>(&raw)
        {
            out.push(r);
        }
    }
    out.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
    Ok(out)
}

pub fn publish(hub: &Hub, thread: ThreadId) {
    let items = list(hub, thread).unwrap_or_default();
    hub.set_live_status(thread, json!({ "reminders": items }));
}

pub fn schedule(hub: &Hub, thread: ThreadId, at: i64, message: &str, now: i64) -> Result<Reminder> {
    let message = message.trim();
    if message.is_empty() {
        bail!("message is required");
    }
    if message.chars().count() > MAX_MESSAGE_CHARS {
        bail!("message must be at most {MAX_MESSAGE_CHARS} characters");
    }
    if at < now + MIN_DELAY_MS {
        bail!("reminder must be at least 10 seconds in the future");
    }
    if at > now + MAX_DELAY_MS {
        bail!("reminder cannot be more than 30 days in the future");
    }
    if list(hub, thread)?.len() >= MAX_PER_THREAD {
        bail!("at most {MAX_PER_THREAD} pending reminders per thread");
    }
    let reminder = Reminder {
        id: new_id().to_string(),
        thread,
        at,
        message: message.to_string(),
        created_at: now,
    };
    hub.db.kv_set(
        &key(thread, &reminder.id),
        &serde_json::to_string(&reminder)?,
    )?;
    publish(hub, thread);
    Ok(reminder)
}

pub fn set_from_input(hub: &Hub, thread: ThreadId, input: &Value) -> Result<Value> {
    let message = input["message"]
        .as_str()
        .ok_or_else(|| anyhow!("message is required"))?;
    let in_minutes = input.get("in_minutes").and_then(Value::as_f64);
    let at_str = input
        .get("at")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let now = now_ms();
    let target = match (in_minutes, at_str) {
        (Some(_), Some(_)) => bail!("set either in_minutes or at, not both"),
        (None, None) => bail!("set either in_minutes or at"),
        (Some(mins), None) => {
            if !mins.is_finite() || mins <= 0.0 {
                bail!("in_minutes must be a positive number");
            }
            let delta = (mins * 60_000.0).round();
            if delta > MAX_DELAY_MS as f64 {
                bail!("reminder cannot be more than 30 days in the future");
            }
            now.saturating_add(delta as i64)
        }
        (None, Some(ts)) => crate::usage::parse_rfc3339_ms(ts).ok_or_else(|| {
            anyhow!("at must be an RFC 3339 timestamp, like 2026-12-06T15:30:00Z")
        })?,
    };
    let r = schedule(hub, thread, target, message, now)?;
    Ok(json!({
        "id": r.id,
        "at": r.at,
        "in_seconds": ((r.at - now) / 1000).max(0),
        "message": r.message,
    }))
}

pub fn cancel(hub: &Hub, thread: ThreadId, id: &str) -> Result<bool> {
    let id = id.trim();
    if id.is_empty() {
        bail!("id is required");
    }
    let k = key(thread, id);
    let existed = hub.db.kv_get(&k)?.is_some();
    if existed {
        hub.db.kv_delete(&k)?;
        publish(hub, thread);
    }
    Ok(existed)
}

pub fn clear_thread(hub: &Hub, thread: ThreadId) {
    let prefix = format!("{PREFIX}{thread}:");
    let Ok(keys) = hub.db.kv_keys(&prefix) else {
        return;
    };
    if keys.is_empty() {
        return;
    }
    for k in keys {
        let _ = hub.db.kv_delete(&k);
    }
    publish(hub, thread);
}

fn take(hub: &Hub, r: &Reminder) -> Option<Thread> {
    let removed = hub
        .db
        .thread(r.thread)
        .and_then(|t| hub.db.kv_delete(&key(r.thread, &r.id)).map(|_| t));
    match removed {
        Ok(t) => {
            publish(hub, r.thread);
            t.filter(|t| t.hidden_at.is_none())
        }
        Err(e) => {
            tracing::warn!(thread = %r.thread, reminder = %r.id, "couldn't take a due reminder off the list, so it waits for the next check: {e:#}");
            None
        }
    }
}

pub async fn fire_due(hub: &HubRef, now: i64) -> Result<usize> {
    let due: Vec<Reminder> = all(hub)?.into_iter().filter(|r| r.at <= now).collect();
    let mut fired = 0;
    for r in due {
        let Some(t) = take(hub, &r) else {
            continue;
        };
        let text = format!("[corra] Reminder: {}", r.message);
        let queue = hub.busy(r.thread) || t.status == ThreadStatus::Waiting;
        tracing::info!(thread = %r.thread, reminder = %r.id, queue, "firing scheduled reminder");
        match hub
            .send(r.thread, vec![InputPart::Text { text }], None, queue)
            .await
        {
            Ok(_) => fired += 1,
            Err(e) => {
                tracing::warn!(thread = %r.thread, reminder = %r.id, "couldn't deliver reminder: {e:#}");
            }
        }
    }
    Ok(fired)
}
