use corra_proto::app::{LimitCause, LimitReading};
use corra_proto::{AgentKind, ThreadId, UsageWindow};
use rusqlite::{Connection, params};

const MAX_READINGS: usize = 1000;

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
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, (SELECT id FROM threads WHERE id = ?9))",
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

const LATEST: &str = "WITH RECURSIVE w(window) AS (
         SELECT MIN(window) FROM limit_readings WHERE agent = ?1 AND window > ''
         UNION ALL
         SELECT (SELECT MIN(window) FROM limit_readings WHERE agent = ?1 AND window > w.window)
           FROM w WHERE w.window IS NOT NULL
     )
     SELECT l.window, l.label, l.used_pct, l.resets_at, l.blocked FROM w JOIN limit_readings l ON l.id = (
         SELECT id FROM limit_readings WHERE agent = ?1 AND window = w.window ORDER BY at DESC, id DESC LIMIT 1
     )";

fn latest(c: &Connection, agent: AgentKind) -> rusqlite::Result<Vec<UsageWindow>> {
    c.prepare_cached(LATEST)?
        .query_map([agent.as_str()], |r| {
            Ok(UsageWindow {
                key: r.get(0)?,
                label: r.get(1)?,
                used_pct: r.get(2)?,
                resets_at: r.get(3)?,
                blocked: r.get(4)?,
                detail: None,
                source: None,
            })
        })?
        .collect()
}

pub fn keep(
    c: &Connection,
    agent: AgentKind,
    why: Why,
    now_shown: &[UsageWindow],
    at: i64,
) -> rusqlite::Result<()> {
    let cause = cause_of(why);
    let before = latest(c, agent)?;
    for w in now_shown {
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
    for gone in before.into_iter().filter(|b| {
        (b.used_pct.is_some() || b.resets_at.is_some() || b.blocked)
            && now_shown.iter().all(|w| w.key != b.key)
    }) {
        let cleared = UsageWindow {
            used_pct: None,
            resets_at: None,
            blocked: false,
            ..gone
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
        source: None,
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

const COLUMNS: &str = "agent, window, at, label, used_pct, resets_at, blocked, cause, thread";

const AGENTS: &str = "(?2 IS NULL OR agent IN (SELECT value FROM json_each(?2)))";
const AGENTS_L: &str = "(?2 IS NULL OR l.agent IN (SELECT value FROM json_each(?2)))";

pub fn since(
    c: &Connection,
    since: Option<i64>,
    agents: Option<&[AgentKind]>,
) -> rusqlite::Result<(Vec<LimitReading>, bool)> {
    let agents = agents.map(|a| {
        serde_json::to_string(&a.iter().map(|a| a.as_str()).collect::<Vec<_>>()).unwrap_or_default()
    });
    let mut before: Vec<LimitReading> = match since {
        Some(since) => c
            .prepare(&format!(
                "SELECT {COLUMNS} FROM limit_readings WHERE id IN (
                     SELECT (SELECT l.id FROM limit_readings l
                              WHERE l.agent = g.agent AND l.window = g.window
                                AND l.at < ?1 AND l.cause != 'resume' AND {AGENTS_L}
                              ORDER BY l.at DESC, l.id DESC LIMIT 1)
                     FROM (SELECT DISTINCT agent, window FROM limit_readings WHERE {AGENTS}) g)
                 ORDER BY at, id"
            ))?
            .query_map(params![since, &agents], row)?
            .flatten()
            .flatten()
            .collect(),
        None => vec![],
    };
    let since = since.unwrap_or(i64::MIN);
    let (n, first, last): (i64, Option<i64>, Option<i64>) = c.query_row(
        &format!(
            "SELECT COUNT(*), MIN(at), MAX(at) FROM limit_readings WHERE at >= ?1 AND {AGENTS}"
        ),
        params![since, &agents],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let (Some(first), Some(last)) = (first, last) else {
        return Ok((before, false));
    };
    if n <= MAX_READINGS as i64 {
        let mut st = c.prepare(&format!(
            "SELECT {COLUMNS} FROM limit_readings WHERE at >= ?1 AND {AGENTS} ORDER BY at, id"
        ))?;
        before.extend(
            st.query_map(params![since, &agents], row)?
                .flatten()
                .flatten(),
        );
        return Ok((before, false));
    }
    let windows: i64 = c.query_row(
        &format!(
            "SELECT COUNT(*) FROM (SELECT 1 FROM limit_readings WHERE at >= ?1 AND {AGENTS} GROUP BY agent, window)"
        ),
        params![since, &agents],
        |r| r.get(0),
    )?;
    let buckets = (MAX_READINGS as i64 / windows.max(1)).max(1);
    let width = (last - first) / buckets + 1;
    let mut st = c.prepare(&format!(
        "SELECT {COLUMNS} FROM (
             SELECT {COLUMNS}, id FROM limit_readings
              WHERE at >= ?1 AND {AGENTS} AND (cause != 'reading' OR blocked = 1 OR used_pct IS NULL)
             UNION ALL
             SELECT agent, window, at, label, MAX(used_pct) AS used_pct, resets_at, blocked, cause, thread, id
               FROM limit_readings
              WHERE at >= ?1 AND {AGENTS} AND cause = 'reading' AND blocked = 0 AND used_pct IS NOT NULL
              GROUP BY agent, window, (at - ?3) / ?4
         ) ORDER BY at, id"
    ))?;
    before.extend(
        st.query_map(params![since, &agents, first, width], row)?
            .flatten()
            .flatten(),
    );
    Ok((before, true))
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Option<LimitReading>> {
    let agent: String = r.get(0)?;
    let cause: String = r.get(7)?;
    let thread: Option<String> = r.get(8)?;
    let (Some(agent), Some(cause)) = (AgentKind::parse(&agent), LimitCause::parse(&cause)) else {
        return Ok(None);
    };
    Ok(Some(LimitReading {
        agent,
        window: r.get(1)?,
        at: r.get(2)?,
        label: r.get(3)?,
        used_pct: r.get(4)?,
        resets_at: r.get(5)?,
        blocked: r.get(6)?,
        cause,
        thread: thread.and_then(|t| t.parse().ok()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(key: &str, used: f64, blocked: bool) -> UsageWindow {
        UsageWindow {
            key: key.into(),
            label: key.into(),
            used_pct: Some(used),
            resets_at: None,
            blocked,
            detail: None,
            source: None,
        }
    }

    #[test]
    fn a_long_history_is_thinned_to_its_peaks_and_keeps_every_hit() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE limit_readings (id INTEGER PRIMARY KEY, agent TEXT NOT NULL, window TEXT NOT NULL,
             at INTEGER NOT NULL, label TEXT NOT NULL, used_pct REAL, resets_at INTEGER, blocked INTEGER NOT NULL,
             cause TEXT NOT NULL DEFAULT 'reading', thread TEXT);
             CREATE TABLE threads (id TEXT PRIMARY KEY);",
        )
        .unwrap();
        let reading = (LimitCause::Reading, None);
        for i in 0..3000i64 {
            let spike = if i == 1777 { 99.0 } else { (i % 50) as f64 };
            put(
                &c,
                AgentKind::Claude,
                &reading,
                &window("five_hour", spike, false),
                i * 1000,
            )
            .unwrap();
            put(
                &c,
                AgentKind::Claude,
                &reading,
                &window("seven_day", 20.0, false),
                i * 1000,
            )
            .unwrap();
        }
        let thread = corra_proto::new_id();
        c.execute("INSERT INTO threads (id) VALUES (?1)", [thread.to_string()])
            .unwrap();
        let gone = UsageWindow {
            used_pct: None,
            ..window("seven_day", 0.0, false)
        };
        put(&c, AgentKind::Claude, &reading, &gone, 2_000_400).unwrap();
        let elsewhere = (LimitCause::Hit, Some(corra_proto::new_id().to_string()));
        put(
            &c,
            AgentKind::Claude,
            &elsewhere,
            &window("five_hour", 100.0, true),
            1_600_000,
        )
        .unwrap();
        let hit = (LimitCause::Hit, Some(thread.to_string()));
        put(
            &c,
            AgentKind::Claude,
            &hit,
            &window("five_hour", 100.0, true),
            1_500_500,
        )
        .unwrap();

        let (all, thinned) = since(&c, None, None).unwrap();
        assert!(thinned);
        assert!(all.len() <= MAX_READINGS + 3, "{}", all.len());
        assert!(all.windows(2).all(|p| p[0].at <= p[1].at));
        assert!(
            all.iter()
                .any(|r| r.cause == LimitCause::Hit && r.thread == Some(thread))
        );
        assert!(
            all.iter().any(|r| r.used_pct == Some(99.0)),
            "a peak survives"
        );
        assert!(
            all.iter()
                .any(|r| r.window == "seven_day" && r.at == 2_000_400 && r.used_pct.is_none()),
            "a window that stopped stays stopped"
        );
        assert!(
            all.iter().any(|r| r.at == 1_600_000 && r.thread.is_none()),
            "a hit for a thread that's gone is kept without it"
        );
        assert!(
            all.iter()
                .any(|r| r.window == "seven_day" && r.at > 2_900_000)
        );

        let (recent, thinned) = since(&c, Some(2_900_000), None).unwrap();
        assert!(!thinned);
        assert_eq!(recent.len(), 200 + 2);
    }

    #[test]
    fn the_reading_before_a_range_skips_resumes_and_takes_the_latest_at_that_time() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE limit_readings (id INTEGER PRIMARY KEY, agent TEXT NOT NULL, window TEXT NOT NULL,
             at INTEGER NOT NULL, label TEXT NOT NULL, used_pct REAL, resets_at INTEGER, blocked INTEGER NOT NULL,
             cause TEXT NOT NULL DEFAULT 'reading', thread TEXT);
             CREATE TABLE threads (id TEXT PRIMARY KEY);",
        )
        .unwrap();
        let reading = (LimitCause::Reading, None);
        put(
            &c,
            AgentKind::Claude,
            &reading,
            &window("five_hour", 10.0, false),
            100,
        )
        .unwrap();
        put(
            &c,
            AgentKind::Claude,
            &reading,
            &window("five_hour", 20.0, false),
            200,
        )
        .unwrap();
        put(
            &c,
            AgentKind::Claude,
            &reading,
            &window("five_hour", 30.0, false),
            200,
        )
        .unwrap();
        put(
            &c,
            AgentKind::Codex,
            &reading,
            &window("five_hour", 50.0, false),
            150,
        )
        .unwrap();
        resumed(&c, AgentKind::Claude, corra_proto::new_id(), 300).unwrap();
        put(
            &c,
            AgentKind::Claude,
            &reading,
            &window("five_hour", 40.0, false),
            400,
        )
        .unwrap();

        let (all, thinned) = since(&c, Some(400), None).unwrap();
        assert!(!thinned);
        assert_eq!(all.len(), 3, "{all:?}");
        assert_eq!(all[0].at, 150);
        assert_eq!(all[1].at, 200);
        assert_eq!(all[1].used_pct, Some(30.0));
        assert_eq!(all[2].at, 400);
        assert!(all.iter().all(|r| r.cause != LimitCause::Resume));

        let (claude, _) = since(&c, Some(400), Some(&[AgentKind::Claude])).unwrap();
        assert_eq!(claude.len(), 2, "{claude:?}");
        assert_eq!(claude[0].used_pct, Some(30.0));
    }

    #[test]
    fn the_reading_before_a_range_keeps_each_filtered_agent_and_window() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE limit_readings (id INTEGER PRIMARY KEY, agent TEXT NOT NULL, window TEXT NOT NULL,
             at INTEGER NOT NULL, label TEXT NOT NULL, used_pct REAL, resets_at INTEGER, blocked INTEGER NOT NULL,
             cause TEXT NOT NULL DEFAULT 'reading', thread TEXT);
             CREATE TABLE threads (id TEXT PRIMARY KEY);",
        )
        .unwrap();
        let reading = (LimitCause::Reading, None);
        put(
            &c,
            AgentKind::Claude,
            &reading,
            &window("five_hour", 20.0, false),
            1_000,
        )
        .unwrap();
        put(
            &c,
            AgentKind::Claude,
            &reading,
            &window("five_hour", 35.0, false),
            2_000,
        )
        .unwrap();
        put(
            &c,
            AgentKind::Claude,
            &reading,
            &window("seven_day", 40.0, false),
            2_500,
        )
        .unwrap();
        put(
            &c,
            AgentKind::Codex,
            &reading,
            &window("five_hour", 60.0, false),
            1_500,
        )
        .unwrap();
        c.execute(
            "INSERT INTO limit_readings (agent, window, at, label, used_pct, resets_at, blocked, cause, thread)
             VALUES ('claude', '', 3_000, '', NULL, NULL, 0, 'resume', NULL)",
            [],
        )
        .unwrap();
        let (claude, thinned) = since(&c, Some(4_000), Some(&[AgentKind::Claude])).unwrap();
        assert!(!thinned);
        let claude: Vec<(AgentKind, String, i64, Option<f64>)> = claude
            .into_iter()
            .map(|r| (r.agent, r.window, r.at, r.used_pct))
            .collect();
        assert_eq!(
            claude,
            [
                (AgentKind::Claude, "five_hour".into(), 2_000, Some(35.0)),
                (AgentKind::Claude, "seven_day".into(), 2_500, Some(40.0)),
            ]
        );
        let (all, _) = since(&c, Some(4_000), None).unwrap();
        assert!(
            all.iter()
                .any(|r| r.agent == AgentKind::Codex && r.at == 1_500)
        );
        assert!(all.iter().all(|r| r.cause != LimitCause::Resume));
    }
}
