use corra_proto::app::LimitReading;
use corra_proto::{AgentKind, UsageWindow};
use rusqlite::{Connection, params};

const MAX_READINGS: usize = 2000;

pub fn keep(
    c: &Connection,
    agent: AgentKind,
    before: &[UsageWindow],
    after: &[UsageWindow],
    at: i64,
) -> rusqlite::Result<()> {
    let mut put = c.prepare_cached(
        "INSERT INTO limit_readings (agent, window, at, label, used_pct, resets_at, blocked)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for w in after {
        let same = before.iter().any(|b| {
            b.key == w.key
                && b.used_pct == w.used_pct
                && b.resets_at == w.resets_at
                && b.blocked == w.blocked
        });
        if !same {
            put.execute(params![
                agent.as_str(),
                w.key,
                at,
                w.label,
                w.used_pct,
                w.resets_at,
                w.blocked
            ])?;
        }
    }
    for gone in before
        .iter()
        .filter(|b| after.iter().all(|w| w.key != b.key))
    {
        put.execute(params![
            agent.as_str(),
            gone.key,
            at,
            gone.label,
            None::<f64>,
            None::<i64>,
            false
        ])?;
    }
    Ok(())
}

pub fn since(c: &Connection, since: Option<i64>) -> rusqlite::Result<Vec<LimitReading>> {
    let mut st = c.prepare(
        "SELECT agent, window, at, label, used_pct, resets_at, blocked FROM limit_readings
         WHERE at >= ?1 ORDER BY at DESC, id DESC LIMIT ?2",
    )?;
    let mut out: Vec<LimitReading> = st
        .query_map(
            params![since.unwrap_or(i64::MIN), MAX_READINGS as i64],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    LimitReading {
                        agent: AgentKind::Claude,
                        window: r.get(1)?,
                        at: r.get(2)?,
                        label: r.get(3)?,
                        used_pct: r.get(4)?,
                        resets_at: r.get(5)?,
                        blocked: r.get(6)?,
                    },
                ))
            },
        )?
        .filter_map(|row| {
            let (agent, mut reading) = row.ok()?;
            reading.agent = AgentKind::parse(&agent)?;
            Some(reading)
        })
        .collect();
    out.reverse();
    Ok(out)
}
