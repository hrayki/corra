use anyhow::Result;
use rusqlite::{Connection, params};

use crate::hub::HubRef;
use crate::machine_usage::span_totals;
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

fn most(c: &Connection, provider: &str, from: i64, to: i64) -> rusqlite::Result<f64> {
    let spans = span_totals(c, Some(from), to, None)?;
    Ok(spans
        .iter()
        .filter(|s| s.provider == provider && s.state != "asleep")
        .filter_map(|s| {
            let size = pricing::shape(provider, &s.size, s.info.as_ref());
            pricing::machine_cost(provider, s.kind.as_deref(), &size, s.disk_gb, false, s.ms)
        })
        .sum())
}

fn share_between(
    c: &Connection,
    provider: &str,
    from: i64,
    to: i64,
) -> rusqlite::Result<Option<f64>> {
    let billed: f64 = c.query_row(
        "SELECT COALESCE(SUM(usd), 0) FROM machine_bills WHERE provider = ?1 AND hour >= ?2 AND hour < ?3",
        params![provider, from, to],
        |r| r.get(0),
    )?;
    let most = most(c, provider, from, to)?;
    Ok((billed > 0.0 && most > 0.0).then(|| (billed / most).min(1.0)))
}

pub fn share(
    c: &Connection,
    provider: &str,
    since: Option<i64>,
    until: i64,
) -> rusqlite::Result<Option<f64>> {
    let Some(read) = billed_until(c, provider)? else {
        return Ok(None);
    };
    let first: i64 = c.query_row(
        "SELECT MIN(hour) FROM machine_bills WHERE provider = ?1",
        [provider],
        |r| r.get(0),
    )?;
    let from = since.map_or(first, hour_of).max(first);
    let to = hour_of(until).min(read);
    if from < to
        && let Some(share) = share_between(c, provider, from, to)?
    {
        return Ok(Some(share));
    }
    share_between(c, provider, read - AT_ONCE_MS, read)
}
