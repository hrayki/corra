use anyhow::Result;
use rusqlite::{Connection, params};

use crate::hub::HubRef;
use crate::machine_usage::spans;
use crate::pricing;
use crate::providers::Provider;

const HOUR_MS: i64 = 3600 * 1000;
const DAY_MS: i64 = 24 * HOUR_MS;
const AT_ONCE_MS: i64 = 7 * DAY_MS;
const MAY_STILL_CHANGE_MS: i64 = 2 * DAY_MS;

fn hour_of(ms: i64) -> i64 {
    ms - ms.rem_euclid(HOUR_MS)
}

fn billed_until(c: &Connection, provider: &str) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT MAX(hour) FROM machine_bills WHERE provider = ?1",
        [provider],
        |r| r.get::<_, Option<i64>>(0),
    )
    .map(|hour| hour.map(|h| h + HOUR_MS))
}

fn next_window(
    c: &Connection,
    provider: &str,
    after: i64,
    now: i64,
) -> rusqlite::Result<Option<(i64, i64)>> {
    let first: Option<i64> = c.query_row(
        "SELECT MIN(MAX(start_at, ?2)) FROM machine_usage
          WHERE provider = ?1 AND state = 'awake'
            AND (end_at IS NULL OR (end_at > ?2 AND end_at > start_at))",
        params![provider, after],
        |r| r.get(0),
    )?;
    let Some(first) = first else {
        return Ok(None);
    };
    let from = hour_of(first);
    let cap = hour_of(now).min(from.saturating_add(AT_ONCE_MS));
    if from >= cap {
        return Ok(None);
    }
    let last: Option<i64> = c.query_row(
        "SELECT MAX(COALESCE(end_at, ?4)) FROM machine_usage
          WHERE provider = ?1 AND state = 'awake' AND start_at < ?3
            AND (end_at IS NULL OR (end_at > ?2 AND end_at > start_at))",
        params![provider, after, cap, now],
        |r| r.get(0),
    )?;
    let Some(last) = last else {
        return Ok(None);
    };
    let until = cap.min(hour_of(last.saturating_sub(1)) + HOUR_MS);
    Ok((from < until).then_some((from, until)))
}

fn keep(c: &Connection, provider: &str, hours: &[(i64, f64)]) -> rusqlite::Result<()> {
    let mut put = c.prepare(
        "INSERT INTO machine_bills (provider, hour, usd) VALUES (?1, ?2, ?3)
         ON CONFLICT(provider, hour) DO UPDATE SET usd = excluded.usd WHERE usd != excluded.usd",
    )?;
    let mut changed = 0;
    for (at, usd) in hours {
        changed += put.execute(params![provider, at * 1000, usd])?;
    }
    if changed > 0 {
        c.execute("UPDATE usage_revision SET revision = revision + 1", [])?;
    }
    Ok(())
}

pub async fn read_new(hub: &HubRef, now: i64) {
    for provider in hub.providers().that_tell_their_bill() {
        if let Err(e) = read_one(hub, provider.as_ref(), now).await {
            tracing::info!("couldn't read what {} billed: {e:#}", provider.name());
        }
    }
}

async fn read_one(hub: &HubRef, provider: &dyn Provider, now: i64) -> Result<()> {
    let name = provider.name();
    let mut after = hub
        .db()
        .read(move |c| {
            billed_until(c, name).map(|read| read.map_or(i64::MIN, |to| to - MAY_STILL_CHANGE_MS))
        })
        .await?;
    while let Some((from, until)) = hub
        .db()
        .read(move |c| next_window(c, name, after, now))
        .await?
    {
        let hours = provider.bill(hub, from / 1000, until / 1000).await?;
        hub.db().write(move |c| keep(c, name, &hours)).await?;
        after = until;
    }
    Ok(())
}

struct Hour {
    at: i64,
    usd: f64,
    most: f64,
}

pub struct ProviderBills {
    hours: Vec<Hour>,
    usual: Option<f64>,
}

pub struct Priced {
    pub usd: f64,
    pub at_most: bool,
}

impl ProviderBills {
    pub fn price(&self, start_at: i64, end_at: i64, full_cost: f64) -> Priced {
        let first = self.hours.partition_point(|h| h.at + HOUR_MS <= start_at);
        let (mut unbilled, mut weight) = (end_at - start_at, 0.0);
        for hour in self.hours[first..].iter().take_while(|h| h.at < end_at) {
            let ms = end_at.min(hour.at + HOUR_MS) - start_at.max(hour.at);
            unbilled -= ms;
            weight += ms as f64 * share(hour.usd, hour.most).unwrap_or(1.0);
        }
        weight += unbilled as f64 * self.usual.unwrap_or(1.0);
        Priced {
            usd: full_cost * weight / (end_at - start_at).max(1) as f64,
            at_most: unbilled > 0 && self.usual.is_none(),
        }
    }
}

fn share(usd: f64, most: f64) -> Option<f64> {
    if usd <= 0.0 {
        Some(0.0)
    } else {
        (most > 0.0).then(|| (usd / most).min(1.0))
    }
}

fn billed_hours(c: &Connection, provider: &str, from: i64, to: i64) -> rusqlite::Result<Vec<Hour>> {
    let mut hours: Vec<Hour> = c
        .prepare(
            "SELECT hour, usd FROM machine_bills
              WHERE provider = ?1 AND hour >= ?2 AND hour < ?3 ORDER BY hour",
        )?
        .query_map(params![provider, from, to], |r| {
            Ok(Hour {
                at: r.get(0)?,
                usd: r.get(1)?,
                most: 0.0,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let (Some(first), Some(last)) = (hours.first(), hours.last()) else {
        return Ok(hours);
    };
    let (first, end) = (first.at, last.at + HOUR_MS);
    for s in spans(c, Some(first), end, Some(provider))? {
        if s.state == "asleep" {
            continue;
        }
        let size = pricing::shape(provider, &s.size, s.info.as_ref());
        let from = hours.partition_point(|h| h.at + HOUR_MS <= s.start_at);
        for hour in hours[from..].iter_mut().take_while(|h| h.at < s.end_at) {
            let ms = s.end_at.min(hour.at + HOUR_MS) - s.start_at.max(hour.at);
            hour.most += pricing::machine_cost(
                provider,
                s.kind.as_deref(),
                &size,
                s.disk_gb,
                pricing::stored_gb(s.info.as_ref()),
                false,
                ms,
            )
            .unwrap_or(0.0);
        }
    }
    Ok(hours)
}

pub fn load(
    c: &Connection,
    provider: &str,
    since: Option<i64>,
    until: i64,
) -> rusqlite::Result<Option<ProviderBills>> {
    let Some(read) = billed_until(c, provider)? else {
        return Ok(None);
    };
    let week = billed_hours(c, provider, read - AT_ONCE_MS, read)?;
    let sum = |of: fn(&Hour) -> f64| week.iter().map(of).sum::<f64>();
    let from = since.map_or(i64::MIN, hour_of);
    Ok(Some(ProviderBills {
        hours: billed_hours(c, provider, from, until)?,
        usual: share(sum(|h| h.usd), sum(|h| h.most)),
    }))
}
