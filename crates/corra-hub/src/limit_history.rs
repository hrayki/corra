use corra_proto::app::{LimitCause, LimitReading};
use corra_proto::{AgentKind, ThreadId, UsageWindow};
use rusqlite::{Connection, params};

const MAX_READINGS: usize = 2000;

#[derive(Debug, Clone, Copy)]
pub enum Why {
    Reading,
    Hit(ThreadId),
}

fn cause_of(why: Why) -> (LimitCause, Option<String>) {
    match why {
        Why::Reading => (LimitCause::Reading, None),
        Why::Hit(thread) => (LimitCause::Hit, Some(thread.to_string())),
    }
}

fn put(
    c: &Connection,
    agent: AgentKind,
    (cause, thread): &(LimitCause, Option<String>),
    w: &UsageWindow,
    at: i64,
) -> rusqlite::Result<()> {
    c.prepare_cached(
        "INSERT INTO limit_readings (agent, window, at, label, used_pct, resets_at, blocked, cause, thread)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?
    .execute(params![
        agent.as_str(),
        w.key,
        at,
        w.label,
        w.used_pct,
        w.resets_at,
        w.blocked,
        cause.as_str(),
        thread
    ])?;
    Ok(())
}

pub fn keep(
    c: &Connection,
    agent: AgentKind,
    why: Why,
    before: &[UsageWindow],
    after: &[UsageWindow],
    at: i64,
) -> rusqlite::Result<()> {
    let cause = cause_of(why);
    for w in after {
        let same = before.iter().any(|b| {
            b.key == w.key
                && b.used_pct == w.used_pct
                && b.resets_at == w.resets_at
                && b.blocked == w.blocked
        });
        if !same || matches!(why, Why::Hit(_)) && w.blocked {
            put(c, agent, &cause, w, at)?;
        }
    }
    for gone in before
        .iter()
        .filter(|b| after.iter().all(|w| w.key != b.key))
    {
        let cleared = UsageWindow {
            used_pct: None,
            resets_at: None,
            blocked: false,
            detail: None,
            ..gone.clone()
        };
        put(c, agent, &cause, &cleared, at)?;
    }
    Ok(())
}

pub fn resumed(
    c: &Connection,
    agent: AgentKind,
    thread: ThreadId,
    at: i64,
) -> rusqlite::Result<()> {
    let resumed = UsageWindow {
        key: String::new(),
        label: String::new(),
        used_pct: None,
        resets_at: None,
        blocked: false,
        detail: None,
    };
    put(
        c,
        agent,
        &(LimitCause::Resume, Some(thread.to_string())),
        &resumed,
        at,
    )
}

pub fn since(c: &Connection, since: Option<i64>) -> rusqlite::Result<Vec<LimitReading>> {
    let mut st = c.prepare(
        "SELECT agent, window, at, label, used_pct, resets_at, blocked, cause, thread FROM limit_readings
         WHERE at >= ?1 ORDER BY at DESC, id DESC LIMIT ?2",
    )?;
    let mut out: Vec<LimitReading> = st
        .query_map(
            params![since.unwrap_or(i64::MIN), MAX_READINGS as i64],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    LimitReading {
                        agent: AgentKind::Claude,
                        window: r.get(1)?,
                        at: r.get(2)?,
                        label: r.get(3)?,
                        used_pct: r.get(4)?,
                        resets_at: r.get(5)?,
                        blocked: r.get(6)?,
                        cause: LimitCause::Reading,
                        thread: None,
                    },
                ))
            },
        )?
        .filter_map(|row| {
            let (agent, cause, thread, mut reading) = row.ok()?;
            reading.agent = AgentKind::parse(&agent)?;
            reading.cause = LimitCause::parse(&cause)?;
            reading.thread = thread.and_then(|t| t.parse().ok());
            Some(reading)
        })
        .collect();
    out.reverse();
    Ok(out)
}
