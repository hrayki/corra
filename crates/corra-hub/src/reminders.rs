use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::hub::{Hub, HubRef};
use corra_core::{Readable, uuid};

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
    pub ci: bool,
    #[serde(skip)]
    pub said: Option<String>,
}

const COLUMNS: &str = "SELECT id, thread, at, message, created_at, w.reminder IS NOT NULL, w.said
   FROM reminders LEFT JOIN ci_waits w ON w.reminder = id";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Reminder> {
    Ok(Reminder {
        id: r.get(0)?,
        thread: uuid(r.get(1)?),
        at: r.get(2)?,
        message: r.get(3)?,
        created_at: r.get(4)?,
        ci: r.get(5)?,
        said: r.get(6)?,
    })
}

pub async fn list(hub: &Hub, thread: ThreadId) -> Result<Vec<Reminder>> {
    hub.db()
        .read(move |c| {
            c.prepare(&format!("{COLUMNS} WHERE thread = ?1 ORDER BY at, id"))?
                .query_map([thread.to_string()], row)?
                .readable("the reminders")
        })
        .await
}

pub async fn all(hub: &Hub) -> Result<Vec<Reminder>> {
    hub.db()
        .read(move |c| {
            c.prepare(&format!("{COLUMNS} ORDER BY at, id"))?
                .query_map([], row)?
                .readable("the reminders")
        })
        .await
}

async fn due(hub: &Hub, now: i64) -> Result<Vec<Reminder>> {
    hub.db()
        .read(move |c| {
            c.prepare(&format!("{COLUMNS} WHERE at <= ?1 ORDER BY at, id"))?
                .query_map([now], row)?
                .readable("the reminders")
        })
        .await
}

pub(crate) fn take(c: &rusqlite::Connection, id: &str) -> rusqlite::Result<bool> {
    c.execute("DELETE FROM reminders WHERE id = ?1", [id])
        .map(|n| n > 0)
}

async fn drop_reminder(hub: &Hub, r: &Reminder) -> Result<()> {
    let id = r.id.clone();
    hub.db().write(move |c| take(c, &id)).await?;
    publish(hub, r.thread).await;
    Ok(())
}

pub async fn publish(hub: &Hub, thread: ThreadId) {
    let items = list(hub, thread).await.unwrap_or_default();
    hub.set_live_status(thread, json!({ "reminders": items }))
        .await;
}

impl Reminder {
    pub fn new(thread: ThreadId, at: i64, message: &str, now: i64) -> Result<Reminder> {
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
        Ok(Reminder {
            id: new_id().to_string(),
            thread,
            at,
            message: message.to_string(),
            created_at: now,
            ci: false,
            said: None,
        })
    }

    pub fn told(&self) -> Value {
        json!({ "id": self.id, "at": crate::manage::when(self.at), "message": self.message })
    }

    pub fn keep(&self, c: &Connection) -> Result<()> {
        let pending: i64 = c.query_row(
            "SELECT COUNT(*) FROM reminders WHERE thread = ?1",
            [self.thread.to_string()],
            |r| r.get(0),
        )?;
        if pending >= MAX_PER_THREAD as i64 {
            bail!("at most {MAX_PER_THREAD} pending reminders per thread");
        }
        c.execute(
            "INSERT INTO reminders (id, thread, at, message, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                self.id,
                self.thread.to_string(),
                self.at,
                self.message,
                self.created_at
            ],
        )?;
        Ok(())
    }
}

pub async fn schedule(
    hub: &Hub,
    thread: ThreadId,
    at: i64,
    message: &str,
    now: i64,
) -> Result<Reminder> {
    let reminder = Reminder::new(thread, at, message, now)?;
    let row = reminder.clone();
    hub.db().write(move |c| row.keep(c)).await?;
    publish(hub, thread).await;
    Ok(reminder)
}

pub async fn set_from_input(hub: &Hub, thread: ThreadId, input: &Value) -> Result<Value> {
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
    let r = schedule(hub, thread, target, message, now).await?;
    Ok(r.told())
}

pub async fn cancel(hub: &Hub, thread: ThreadId, id: &str) -> Result<bool> {
    let id = id.trim().to_string();
    if id.is_empty() {
        bail!("id is required");
    }
    let existed = hub
        .db()
        .write(move |c| {
            c.execute(
                "DELETE FROM reminders WHERE thread = ?1 AND id = ?2",
                params![thread.to_string(), id],
            )
        })
        .await?
        > 0;
    if existed {
        publish(hub, thread).await;
    }
    Ok(existed)
}

pub async fn clear_thread(hub: &Hub, thread: ThreadId) {
    match hub
        .db()
        .write(move |c| {
            c.execute(
                "DELETE FROM reminders WHERE thread = ?1",
                [thread.to_string()],
            )
        })
        .await
    {
        Ok(0) => {}
        Ok(_) => publish(hub, thread).await,
        Err(e) => tracing::warn!(%thread, "couldn't clear the thread's reminders: {e:#}"),
    }
}

pub async fn fire_due(hub: &HubRef, now: i64) -> Result<usize> {
    let mut fired = 0;
    for r in due(hub, now).await? {
        match fire(hub, &r).await {
            Ok(sent) => fired += usize::from(sent),
            Err(e) => {
                tracing::warn!(thread = %r.thread, reminder = %r.id, "couldn't deliver a due reminder, so it waits for the next check: {e:#}");
            }
        }
    }
    Ok(fired)
}

async fn fire(hub: &HubRef, r: &Reminder) -> Result<bool> {
    let Some(t) = hub.db().thread(r.thread).await? else {
        return Ok(false);
    };
    if t.hidden_at.is_some() {
        if crate::hub::threads::in_trash_for_good(&t, now_ms()) {
            drop_reminder(hub, r).await?;
        }
        return Ok(false);
    }
    if let Some(m) = hub.removed_computer(r.thread).await? {
        tracing::warn!(thread = %r.thread, reminder = %r.id, "dropped a due reminder, since {} was removed", m.name);
        drop_reminder(hub, r).await?;
        return Ok(false);
    }
    if r.ci && t.settled_at.is_some() {
        drop_reminder(hub, r).await?;
        return Ok(false);
    }
    let text = match (&r.said, r.ci) {
        (Some(said), _) => format!("[corra] {said}"),
        (None, true) => format!("[corra] {}: it still isn't done after 3 hours.", r.message),
        (None, false) => format!("[corra] Reminder: {}", r.message),
    };
    tracing::info!(thread = %r.thread, reminder = %r.id, "firing scheduled reminder");
    hub.send_reminder(r.thread, text, r.id.clone()).await?;
    publish(hub, r.thread).await;
    Ok(true)
}
