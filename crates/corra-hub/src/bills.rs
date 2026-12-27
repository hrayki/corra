use anyhow::Result;
use rusqlite::{Connection, params};

use crate::hub::HubRef;
use crate::machine_usage::spans;
use crate::pricing;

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

pub async fn read_new(hub: &HubRef, now: i64) -> Result<()> {
    for provider in hub.providers().that_tell_their_bill() {
        let name = provider.name();
        let mut after = hub
            .db()
            .read(move |c| {
                billed_until(c, name)
                    .map(|read| read.map_or(i64::MIN, |to| to - MAY_STILL_CHANGE_MS))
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
    }
    Ok(())
}

pub struct ProviderBills {
    shares: Vec<(i64, f64)>,
}

pub struct Split {
    pub usd: f64,
    pub billed: bool,
    pub unbilled: bool,
}

impl ProviderBills {
    pub fn price(&self, start_at: i64, end_at: i64, full_cost: f64) -> Split {
        let total_ms = end_at - start_at;
        let mut billed_ms = 0i64;
        let mut billed_weight = 0.0f64;
        let mut i = self
            .shares
            .partition_point(|&(h, _)| h + HOUR_MS <= start_at);
        while i < self.shares.len() && self.shares[i].0 < end_at {
            let (hour, share) = self.shares[i];
            let ms = end_at.min(hour + HOUR_MS) - start_at.max(hour);
            if ms > 0 {
                billed_ms += ms;
                billed_weight += ms as f64 * share;
            }
            i += 1;
        }
        let unbilled_ms = total_ms - billed_ms;
        let usd = if total_ms > 0 {
            full_cost * ((billed_weight + unbilled_ms as f64) / total_ms as f64)
        } else {
            0.0
        };
        Split {
            usd,
            billed: billed_ms > 0,
            unbilled: unbilled_ms > 0,
        }
    }
}

pub fn load(
    c: &Connection,
    provider: &str,
    since: Option<i64>,
    until: i64,
) -> rusqlite::Result<Option<ProviderBills>> {
    let from = since.map_or(i64::MIN, hour_of);
    let billed: Vec<(i64, f64)> = c
        .prepare(
            "SELECT hour, usd FROM machine_bills
              WHERE provider = ?1 AND hour >= ?2 AND hour < ?3
              ORDER BY hour",
        )?
        .query_map(params![provider, from, until], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let Some((first_h, _)) = billed.first().copied() else {
        return Ok(None);
    };
    let last_h = billed.last().unwrap().0 + HOUR_MS;
    let mut hour_most = vec![0.0f64; billed.len()];
    for s in spans(c, Some(first_h), last_h, None, Some(provider))? {
        if s.state == "asleep" {
            continue;
        }
        let size = pricing::shape(provider, &s.size, s.info.as_ref());
        let mut i = billed.partition_point(|&(h, _)| h + HOUR_MS <= s.start_at);
        while i < billed.len() && billed[i].0 < s.end_at {
            let hour = billed[i].0;
            let ms = s.end_at.min(hour + HOUR_MS) - s.start_at.max(hour);
            if ms > 0
                && let Some(cost) =
                    pricing::machine_cost(provider, s.kind.as_deref(), &size, s.disk_gb, false, ms)
            {
                hour_most[i] += cost;
            }
            i += 1;
        }
    }
    let shares = billed
        .into_iter()
        .zip(hour_most)
        .map(|((hour, usd), most)| {
            let share = if usd <= 0.0 {
                0.0
            } else if most > 0.0 {
                (usd / most).min(1.0)
            } else {
                1.0
            };
            (hour, share)
        })
        .collect();
    Ok(Some(ProviderBills { shares }))
}
