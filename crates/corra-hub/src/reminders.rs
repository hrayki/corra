use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use rusqlite::params;
use serde::Serialize;
use serde_json::{Value, json};

use crate::db::{Readable, uuid};
use crate::hub::{Hub, HubRef};

const MAX_PER_THREAD: usize = 20;
const MIN_DELAY_MS: i64 = 10 * 1000;
const MAX_DELAY_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const MAX_MESSAGE_CHARS: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reminder {
    pub id: String,
    pub thread: ThreadId,
    pub at: i64,
    pub message: String,
    pub created_at: i64,
}

const COLUMNS: &str = "SELECT id, thread, at, message, created_at FROM reminders";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Reminder> {
    Ok(Reminder {
        id: r.get(0)?,
        thread: uuid(r.get(1)?),
        at: r.get(2)?,
        message: r.get(3)?,
        created_at: r.get(4)?,
    })
}

pub fn list(hub: &Hub, thread: ThreadId) -> Result<Vec<Reminder>> {
    hub.db().with(|c| {
        c.prepare(&format!("{COLUMNS} WHERE thread = ?1 ORDER BY at, id"))?
            .query_map([thread.to_string()], row)?
            .readable("the reminders")
    })
}

pub fn all(hub: &Hub) -> Result<Vec<Reminder>> {
    hub.db().with(|c| {
        c.prepare(&format!("{COLUMNS} ORDER BY at, id"))?
            .query_map([], row)?
            .readable("the reminders")
    })
}

fn due(hub: &Hub, now: i64) -> Result<Vec<Reminder>> {
    hub.db().with(|c| {
        c.prepare(&format!("{COLUMNS} WHERE at <= ?1 ORDER BY at, id"))?
            .query_map([now], row)?
            .readable("the reminders")
    })
}

fn remove(hub: &Hub, id: &str) -> Result<bool> {
    hub.db()
        .with(|c| c.execute("DELETE FROM reminders WHERE id = ?1", [id]))
        .map(|n| n > 0)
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
    hub.db().with(|c| {
        c.execute(
            "INSERT INTO reminders (id, thread, at, message, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                reminder.id,
                thread.to_string(),
                reminder.at,
                reminder.message,
                reminder.created_at
            ],
        )
    })?;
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
    let existed = hub.db().with(|c| {
        c.execute(
            "DELETE FROM reminders WHERE thread = ?1 AND id = ?2",
            params![thread.to_string(), id],
        )
    })? > 0;
    if existed {
        publish(hub, thread);
    }
    Ok(existed)
}

pub fn clear_thread(hub: &Hub, thread: ThreadId) {
    match hub.db().with(|c| {
        c.execute(
            "DELETE FROM reminders WHERE thread = ?1",
            [thread.to_string()],
        )
    }) {
        Ok(0) => {}
        Ok(_) => publish(hub, thread),
        Err(e) => tracing::warn!(%thread, "couldn't clear the thread's reminders: {e:#}"),
    }
}

fn take(hub: &Hub, r: &Reminder) -> Option<Thread> {
    let removed = hub
        .db()
        .thread(r.thread)
        .and_then(|t| Ok(remove(hub, &r.id)?.then_some(t).flatten()));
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
    let due = due(hub, now)?;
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
