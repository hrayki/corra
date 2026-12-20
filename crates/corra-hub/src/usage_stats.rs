use std::cmp::Ordering;
use std::collections::HashMap;

use corra_proto::app::{
    ExaSpend, MachineSpend, ThreadUsage, UsageBucket, UsageFilter, UsageGroup, UsageRange,
    UsageReport, UsageStep, UsageTotals,
};
use corra_proto::{AgentKind, Choice, Event, MachineId, ModelUsage, ProjectId, ThreadId, Usage};
use jiff::tz::TimeZone;
use jiff::{RoundMode, Timestamp, ToSpan, Unit, ZonedDateTime, ZonedDateTimeRound};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use crate::model_prices::Prices;
use crate::pricing;

const TOP_THREADS: usize = 50;
const MAX_BUCKETS: usize = 400;

pub fn record(
    c: &Connection,
    thread: ThreadId,
    seq: i64,
    ts: i64,
    event: &Event,
) -> rusqlite::Result<()> {
    let Event::TurnCompleted {
        turn,
        usage: Some(usage),
        ..
    } = event
    else {
        return Ok(());
    };
    let id = thread.to_string();
    let Some((project, agent)) = c
        .query_row(
            "SELECT project, agent FROM threads WHERE id = ?1",
            [&id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(());
    };
    let started: Option<(i64, String)> = c
        .query_row(
            "SELECT seq, data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq < ?2 AND json_extract(data, '$.turn') = ?3 ORDER BY seq DESC LIMIT 1",
            params![id, seq, turn],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let from = started.as_ref().map_or(0, |(s, _)| *s);
    let compactions: i64 = c.query_row(
        "SELECT COUNT(DISTINCT json_extract(data, '$.item.id')) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'item_completed' AND seq > ?2 AND seq < ?3 AND json_extract(data, '$.turn') = ?4 AND json_extract(data, '$.item.type') = 'compaction' AND json_extract(data, '$.item.error') IS NULL",
        params![id, from, seq, turn],
        |r| r.get(0),
    )?;
    let parts = if usage.models.is_empty() {
        let asked = started.and_then(|(_, data)| match serde_json::from_str(&data) {
            Ok(Event::TurnStarted { settings, .. }) => settings.model,
            _ => None,
        });
        let session = c
            .query_row(
                "SELECT data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'session' AND seq < ?2 ORDER BY seq DESC LIMIT 1",
                params![id, seq],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|data| serde_json::from_str::<Event>(&data).ok());
        let (model, choices) = match session {
            Some(Event::Session { model, models, .. }) => (model, models),
            _ => (None, vec![]),
        };
        vec![whole_turn(
            usage,
            attributed_model(asked.as_deref(), model.as_deref(), &choices),
        )]
    } else {
        usage.models.clone()
    };
    let main = parts
        .iter()
        .enumerate()
        .max_by_key(|(_, m)| {
            m.input_tokens + m.output_tokens + m.cache_read_tokens + m.cache_write_tokens
        })
        .map_or(0, |(i, _)| i);
    let prices = Prices::load(c)?;
    for (i, m) in parts.iter().enumerate() {
        let is_main = i == main;
        c.execute(
            "INSERT OR IGNORE INTO usage_turns(turn, ts, model, thread, project, agent, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd, turns, duration_ms, compactions, reasoning_tokens, estimate_usd)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                turn,
                ts,
                m.model,
                id,
                project,
                agent,
                m.input_tokens as i64,
                m.output_tokens as i64,
                m.cache_read_tokens as i64,
                m.cache_write_tokens as i64,
                m.cost_usd,
                is_main as i64,
                if is_main { usage.duration_ms.unwrap_or(0) as i64 } else { 0 },
                if is_main { compactions } else { 0 },
                m.reasoning_tokens.unwrap_or(0) as i64,
                estimate(&prices, &agent, m),
            ],
        )?;
    }
    Ok(())
}

pub fn record_aside(
    c: &Connection,
    thread: ThreadId,
    ts: i64,
    agent: AgentKind,
    models: &[ModelUsage],
) -> rusqlite::Result<()> {
    let id = thread.to_string();
    let Some(project) = c
        .query_row("SELECT project FROM threads WHERE id = ?1", [&id], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
    else {
        return Ok(());
    };
    let prices = Prices::load(c)?;
    for m in models {
        c.execute(
            "INSERT OR IGNORE INTO usage_turns(turn, ts, model, thread, project, agent, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd, turns, duration_ms, compactions, reasoning_tokens, estimate_usd)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0, 0, 0, ?12, ?13)",
            params![
                format!("title:{id}"),
                ts,
                m.model,
                id,
                project,
                agent.as_str(),
                m.input_tokens as i64,
                m.output_tokens as i64,
                m.cache_read_tokens as i64,
                m.cache_write_tokens as i64,
                m.cost_usd,
                m.reasoning_tokens.unwrap_or(0) as i64,
                estimate(&prices, agent.as_str(), m),
            ],
        )?;
    }
    Ok(())
}

fn estimate(prices: &Prices, agent: &str, m: &ModelUsage) -> Option<f64> {
    if m.cost_usd.is_some() {
        return None;
    }
    let p = prices.of(&m.model)?;
    let output = if AgentKind::parse(agent).is_some_and(|k| k.reasoning_outside_output()) {
        m.output_tokens
            .saturating_add(m.reasoning_tokens.unwrap_or(0))
    } else {
        m.output_tokens
    };
    Some(p.cost(
        m.input_tokens,
        output,
        m.cache_read_tokens,
        m.cache_write_tokens,
    ))
}

fn whole_turn(usage: &Usage, model: String) -> ModelUsage {
    ModelUsage {
        model,
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_tokens: usage.cache_write_tokens,
        cost_usd: usage.cost_usd,
        reasoning_tokens: usage.reasoning_tokens,
    }
}

fn attributed_model(asked: Option<&str>, session: Option<&str>, choices: &[Choice]) -> String {
    let Some(id) = asked.or(session) else {
        return "unknown".into();
    };
    choices
        .iter()
        .find(|c| c.id == id)
        .and_then(|c| c.resolved_model.clone())
        .unwrap_or_else(|| id.to_string())
}

pub struct Ask<'a> {
    pub range: UsageRange,
    pub filter: &'a UsageFilter,
    pub thread: Option<ThreadId>,
    pub zone: Option<&'a str>,
    pub now: i64,
}

pub fn report(c: &Connection, ask: Ask) -> rusqlite::Result<UsageReport> {
    let zone = ask
        .zone
        .and_then(|z| TimeZone::get(z).ok())
        .unwrap_or(TimeZone::UTC);
    let first = if ask.range == UsageRange::All {
        c.query_row(
            "SELECT MIN(m) FROM (
                 SELECT MIN(ts) AS m FROM usage_turns
                 UNION ALL SELECT MIN(at) FROM limit_readings
                 UNION ALL SELECT MIN(start_at) FROM machine_usage
                 UNION ALL SELECT MIN(ts) FROM exa_calls
             )",
            [],
            |r| r.get::<_, Option<i64>>(0),
        )?
    } else {
        None
    };
    let (step, edges) = plan(ask.range, &zone, ask.now, first);
    let since = edges.first().copied();
    let scope = Scope {
        since: since.filter(|_| ask.range != UsageRange::All),
        filter: ask.filter,
        thread: ask.thread,
    };
    let totals = scope.totals(c)?;
    let prices = Prices::load(c)?;
    let models = scope
        .groups(c, Dim::Model)?
        .into_iter()
        .map(|g| UsageGroup {
            name: prices.name(&g.key),
            ..g
        })
        .collect();
    let mut report = UsageReport {
        range: ask.range,
        filter: ask.filter.clone(),
        since,
        until: ask.now,
        step,
        buckets: vec![],
        totals,
        agents: vec![],
        models,
        projects: vec![],
        threads: vec![],
        more_threads: 0,
        limits: vec![],
        limits_thinned: false,
        machines: vec![],
        exa: vec![],
    };
    if ask.thread.is_some() {
        return Ok(report);
    }
    report.machines = machine_spend(c, scope.since, ask.now, ask.filter.project)?;
    report.exa = exa_spend(c, scope.since, ask.now, ask.filter.project)?;
    report.agents = scope.groups(c, Dim::Agent)?;
    report.projects = scope.groups(c, Dim::Project)?;
    report.buckets = scope.buckets(c, &edges)?;
    let (threads, count) = scope.threads(c)?;
    report.more_threads = count.saturating_sub(threads.len() as u64);
    report.threads = threads;
    let agents: Option<Vec<AgentKind>> =
        match (&ask.filter.agent, &ask.filter.model, &ask.filter.project) {
            (Some(agent), _, _) => Some(vec![*agent]),
            (None, None, None) => None,
            _ => Some(
                report
                    .agents
                    .iter()
                    .filter_map(|g| AgentKind::parse(&g.key))
                    .collect(),
            ),
        };
    (report.limits, report.limits_thinned) =
        crate::limit_history::since(c, scope.since, agents.as_deref())?;
    Ok(report)
}

fn machine_spend(
    c: &Connection,
    since: Option<i64>,
    until: i64,
    project: Option<ProjectId>,
) -> rusqlite::Result<Vec<MachineSpend>> {
    #[derive(Hash, PartialEq, Eq)]
    struct Key {
        machine: String,
        project: String,
        provider: String,
        kind: String,
        size: String,
        disk_gb: Option<u32>,
    }
    let rows = crate::machine_usage::spans(c, since, until, project)?;
    let mut grouped: HashMap<Key, MachineSpend> = HashMap::new();
    for row in rows {
        let Some(label) = pricing::label(&row.provider) else {
            continue;
        };
        let Ok(machine) = row.machine.parse::<MachineId>() else {
            continue;
        };
        let project_id = match &row.project {
            Some(raw) => match raw.parse::<ProjectId>() {
                Ok(id) => Some(id),
                Err(_) => continue,
            },
            None => None,
        };
        let start = row.start_at.max(since.unwrap_or(row.start_at));
        let end = row.end_at.unwrap_or(until).min(until);
        if end <= start {
            continue;
        }
        let asleep = row.state == "asleep";
        let ms = end - start;
        let Some(cost) = pricing::machine_cost(
            &row.provider,
            row.kind.as_deref(),
            &row.size,
            row.disk_gb,
            asleep,
            ms,
        ) else {
            continue;
        };
        let key = Key {
            machine: row.machine.clone(),
            project: row.project.clone().unwrap_or_default(),
            provider: row.provider.clone(),
            kind: row.kind.clone().unwrap_or_default(),
            size: row.size.clone(),
            disk_gb: row.disk_gb,
        };
        let entry = grouped.entry(key).or_insert_with(|| MachineSpend {
            machine,
            name: row.name.clone(),
            project: project_id,
            provider: row.provider.clone(),
            provider_label: label.into(),
            kind: row.kind.clone(),
            size: row.size.clone(),
            disk_gb: row.disk_gb,
            awake_ms: 0,
            asleep_ms: 0,
            usd: 0.0,
        });
        if asleep {
            entry.asleep_ms += ms as u64;
        } else {
            entry.awake_ms += ms as u64;
        }
        entry.usd += cost;
    }
    let mut out: Vec<MachineSpend> = grouped.into_values().collect();
    out.sort_by(|a, b| {
        b.usd
            .partial_cmp(&a.usd)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.size.cmp(&b.size))
    });
    Ok(out)
}

fn exa_spend(
    c: &Connection,
    since: Option<i64>,
    until: i64,
    project: Option<ProjectId>,
) -> rusqlite::Result<Vec<ExaSpend>> {
    let rows = crate::machine_usage::exa_calls(c, since, until, project)?;
    let mut grouped: HashMap<(Option<ThreadId>, ProjectId), ExaSpend> = HashMap::new();
    for row in rows {
        let Ok(project) = row.project.parse::<ProjectId>() else {
            continue;
        };
        let thread = row.thread.and_then(|t| t.parse::<ThreadId>().ok());
        let key = (thread, project);
        let search = row.tool.starts_with("web_search");
        let fetch = row.tool == "web_fetch_exa";
        let entry = grouped.entry(key).or_insert_with(|| ExaSpend {
            thread,
            project,
            calls: 0,
            searches: 0,
            fetches: 0,
            usd: 0.0,
        });
        entry.calls += 1;
        if search {
            entry.searches += 1;
        }
        if fetch {
            entry.fetches += 1;
        }
        entry.usd += row.usd;
    }
    let mut out: Vec<ExaSpend> = grouped.into_values().collect();
    out.sort_by(|a, b| {
        b.usd
            .partial_cmp(&a.usd)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.project.cmp(&b.project))
            .then_with(|| a.thread.cmp(&b.thread))
    });
    Ok(out)
}

fn plan(range: UsageRange, zone: &TimeZone, now: i64, first: Option<i64>) -> (UsageStep, Vec<i64>) {
    let Some(now_at) = local(now, zone) else {
        return (UsageStep::Day, vec![]);
    };
    let start = |step: UsageStep| -> Option<(UsageStep, ZonedDateTime)> {
        let begin = match range {
            UsageRange::Day => start_of(&now_at, UsageStep::Hour)?
                .checked_sub(23.hours())
                .ok()?,
            UsageRange::Week => now_at.checked_sub(6.days()).ok()?,
            UsageRange::Month => now_at.checked_sub(29.days()).ok()?,
            UsageRange::All => local(first?, zone)?,
        };
        Some((step, start_of(&begin, step)?))
    };
    let picked = match range {
        UsageRange::Day => start(UsageStep::Hour),
        UsageRange::Week | UsageRange::Month => start(UsageStep::Day),
        UsageRange::All => first.and_then(|first| {
            let today = now_at.start_of_day().ok()?;
            let days = (today.timestamp().as_millisecond() - first) / (24 * 3600 * 1000);
            start(if days < 92 {
                UsageStep::Day
            } else if days < 3 * 365 {
                UsageStep::Week
            } else {
                UsageStep::Month
            })
        }),
    };
    let Some((step, mut at)) = picked else {
        return (UsageStep::Day, vec![]);
    };
    let mut edges = vec![ms(&at)];
    while edges.len() <= MAX_BUCKETS {
        let Some(next) = (1..=2)
            .filter_map(|n: i64| {
                at.checked_add(match step {
                    UsageStep::Hour => n.hours(),
                    UsageStep::Day => n.days(),
                    UsageStep::Week => n.weeks(),
                    UsageStep::Month => n.months(),
                })
                .ok()
                .and_then(|n| start_of(&n, step))
            })
            .find(|n| *n > at)
        else {
            break;
        };
        edges.push(ms(&next));
        if ms(&next) > now {
            break;
        }
        at = next;
    }
    (step, edges)
}

fn local(at: i64, zone: &TimeZone) -> Option<ZonedDateTime> {
    Some(
        Timestamp::from_millisecond(at)
            .ok()?
            .to_zoned_datetime(zone.clone()),
    )
}

fn ms(at: &ZonedDateTime) -> i64 {
    at.timestamp().as_millisecond()
}

fn start_of(at: &ZonedDateTime, step: UsageStep) -> Option<ZonedDateTime> {
    match step {
        UsageStep::Hour => at
            .round(
                ZonedDateTimeRound::new()
                    .smallest(Unit::Hour)
                    .mode(RoundMode::Trunc),
            )
            .ok(),
        UsageStep::Day => at.start_of_day().ok(),
        UsageStep::Week => at
            .checked_sub(i64::from(at.weekday().to_monday_zero_offset()).days())
            .ok()?
            .start_of_day()
            .ok(),
        UsageStep::Month => at.first_of_month().ok()?.start_of_day().ok(),
    }
}

const SUMS: &str = "COALESCE(SUM(u.input_tokens), 0), COALESCE(SUM(u.output_tokens), 0),
    COALESCE(SUM(u.cache_read_tokens), 0), COALESCE(SUM(u.cache_write_tokens), 0),
    COALESCE(SUM(u.reasoning_tokens), 0), TOTAL(u.cost_usd),
    TOTAL(CASE WHEN u.cost_usd IS NULL THEN u.estimate_usd END),
    TOTAL(CASE WHEN u.turn LIKE 'title:%' THEN COALESCE(u.cost_usd, u.estimate_usd) END),
    COALESCE(SUM(CASE WHEN u.cost_usd IS NULL AND u.estimate_usd IS NULL
        THEN u.input_tokens + u.output_tokens + u.cache_read_tokens + u.cache_write_tokens END), 0),
    COALESCE(SUM(u.turns), 0), COALESCE(SUM(CASE WHEN u.duration_ms > 0 THEN u.turns END), 0),
    COALESCE(SUM(u.duration_ms), 0), COALESCE(SUM(u.compactions), 0)";

const HEAVIEST: &str =
    "TOTAL(u.cost_usd) + TOTAL(CASE WHEN u.cost_usd IS NULL THEN u.estimate_usd END) DESC,
    SUM(u.input_tokens + u.output_tokens + u.cache_read_tokens + u.cache_write_tokens) DESC";

fn totals_at(r: &rusqlite::Row, at: usize) -> rusqlite::Result<UsageTotals> {
    let n = |i: usize| -> rusqlite::Result<u64> { Ok(r.get::<_, i64>(at + i)?.max(0) as u64) };
    Ok(UsageTotals {
        input_tokens: n(0)?,
        output_tokens: n(1)?,
        cache_read_tokens: n(2)?,
        cache_write_tokens: n(3)?,
        reasoning_tokens: n(4)?,
        reported_usd: r.get(at + 5)?,
        estimated_usd: r.get(at + 6)?,
        calls_usd: r.get(at + 7)?,
        unpriced_tokens: n(8)?,
        turns: n(9)?,
        timed_turns: n(10)?,
        duration_ms: n(11)?,
        compactions: n(12)?,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Dim {
    Agent,
    Model,
    Project,
}

impl Dim {
    fn column(self) -> &'static str {
        match self {
            Dim::Agent => "u.agent",
            Dim::Model => "u.model",
            Dim::Project => "u.project",
        }
    }
}

struct Scope<'a> {
    since: Option<i64>,
    filter: &'a UsageFilter,
    thread: Option<ThreadId>,
}

impl Scope<'_> {
    fn sql(&self, except: Option<Dim>) -> (String, Vec<Value>) {
        self.sql_from(self.since, except)
    }

    fn sql_from(&self, since: Option<i64>, except: Option<Dim>) -> (String, Vec<Value>) {
        let mut sql = String::from("1");
        let mut args = vec![];
        let mut and = |dim: Option<Dim>, test: &str, value: Option<Value>| {
            if let Some(value) = value
                && (dim.is_none() || dim != except)
            {
                sql.push_str(&format!(" AND {test} ?"));
                args.push(value);
            }
        };
        let text = |v: String| Value::Text(v);
        and(None, "u.ts >=", since.map(Value::Integer));
        and(None, "u.thread =", self.thread.map(|t| text(t.to_string())));
        and(
            Some(Dim::Agent),
            "u.agent =",
            self.filter.agent.map(|a| text(a.as_str().into())),
        );
        and(
            Some(Dim::Model),
            "u.model =",
            self.filter.model.clone().map(text),
        );
        and(
            Some(Dim::Project),
            "u.project =",
            self.filter.project.map(|p| text(p.to_string())),
        );
        (sql, args)
    }

    fn totals(&self, c: &Connection) -> rusqlite::Result<UsageTotals> {
        let (scope, args) = self.sql(None);
        c.query_row(
            &format!("SELECT {SUMS} FROM usage_turns u WHERE {scope}"),
            params_from_iter(args),
            |r| totals_at(r, 0),
        )
    }

    fn groups(&self, c: &Connection, dim: Dim) -> rusqlite::Result<Vec<UsageGroup>> {
        let (scope, args) = self.sql(Some(dim));
        let column = dim.column();
        let mut st = c.prepare(&format!(
            "SELECT {column}, {SUMS} FROM usage_turns u WHERE {scope}
             GROUP BY {column} ORDER BY {HEAVIEST}, {column}"
        ))?;
        st.query_map(params_from_iter(args), |r| {
            Ok(UsageGroup {
                key: r.get(0)?,
                name: None,
                totals: totals_at(r, 1)?,
            })
        })?
        .collect()
    }

    fn buckets(&self, c: &Connection, edges: &[i64]) -> rusqlite::Result<Vec<UsageBucket>> {
        let mut buckets: Vec<UsageBucket> = edges
            .windows(2)
            .map(|w| UsageBucket {
                start: w[0],
                end: w[1],
                agents: vec![],
            })
            .collect();
        if buckets.is_empty() {
            return Ok(buckets);
        }
        let (scope, mut args) = self.sql_from(None, None);
        let spans: Vec<[i64; 2]> = buckets.iter().map(|b| [b.start, b.end]).collect();
        args.insert(
            0,
            Value::Text(serde_json::to_string(&spans).unwrap_or_default()),
        );
        let mut st = c.prepare(&format!(
            "WITH b(i, lo, hi) AS (
                 SELECT CAST(key AS INTEGER), json_extract(value, '$[0]'), json_extract(value, '$[1]') FROM json_each(?)
             )
             SELECT b.i, u.agent, {SUMS} FROM b JOIN usage_turns u ON u.ts >= b.lo AND u.ts < b.hi
             WHERE {scope} GROUP BY b.i, u.agent ORDER BY b.i, u.agent"
        ))?;
        let rows = st.query_map(params_from_iter(args), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                UsageGroup {
                    key: r.get(1)?,
                    name: None,
                    totals: totals_at(r, 2)?,
                },
            ))
        })?;
        for row in rows {
            let (i, group) = row?;
            if let Some(b) = usize::try_from(i).ok().and_then(|i| buckets.get_mut(i)) {
                b.agents.push(group);
            }
        }
        Ok(buckets)
    }

    fn threads(&self, c: &Connection) -> rusqlite::Result<(Vec<ThreadUsage>, u64)> {
        let (scope, args) = self.sql(None);
        let mut st = c.prepare(&format!(
            "SELECT u.thread, u.project, u.agent, COUNT(*) OVER (), {SUMS} FROM usage_turns u WHERE {scope}
             GROUP BY +u.thread ORDER BY {HEAVIEST}, u.thread LIMIT {TOP_THREADS}"
        ))?;
        let mut count = 0;
        let mut threads = vec![];
        let mut rows = st.query(params_from_iter(args))?;
        while let Some(r) = rows.next()? {
            count = r.get::<_, i64>(3)?.max(0) as u64;
            let (Ok(thread), Ok(project), Some(agent)) = (
                r.get::<_, String>(0)?.parse(),
                r.get::<_, String>(1)?.parse(),
                AgentKind::parse(&r.get::<_, String>(2)?),
            ) else {
                continue;
            };
            threads.push(ThreadUsage {
                thread,
                project,
                agent,
                totals: totals_at(r, 4)?,
            });
        }
        Ok((threads, count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> i64 {
        s.parse::<ZonedDateTime>()
            .unwrap()
            .timestamp()
            .as_millisecond()
    }

    #[test]
    fn days_follow_the_local_calendar_across_a_clock_change() {
        let berlin = TimeZone::get("Europe/Berlin").unwrap();
        let now = at("2026-10-27T12:00:00+01:00[Europe/Berlin]");
        let (step, edges) = plan(UsageRange::Week, &berlin, now, None);
        assert_eq!(step, UsageStep::Day);
        assert_eq!(edges.len(), 8);
        assert_eq!(edges[0], at("2026-10-21T00:00:00+02:00[Europe/Berlin]"));
        assert_eq!(edges[7], at("2026-10-28T00:00:00+01:00[Europe/Berlin]"));
        let hours: Vec<i64> = edges
            .windows(2)
            .map(|w| (w[1] - w[0]) / 3_600_000)
            .collect();
        assert_eq!(hours, [24, 24, 24, 24, 25, 24, 24]);

        let (step, edges) = plan(UsageRange::Month, &berlin, now, None);
        assert_eq!(step, UsageStep::Day);
        assert_eq!(edges.len(), 31);
        assert_eq!(edges[0], at("2026-09-28T00:00:00+02:00[Europe/Berlin]"));
    }

    #[test]
    fn hours_and_weeks_start_where_the_clock_says() {
        let st_johns = TimeZone::get("America/St_Johns").unwrap();
        let now = at("2026-12-14T09:45:00-03:30[America/St_Johns]");
        let (step, edges) = plan(UsageRange::Day, &st_johns, now, None);
        assert_eq!(step, UsageStep::Hour);
        assert_eq!(edges.len(), 25);
        assert_eq!(edges[0], at("2026-12-13T10:00:00-03:30[America/St_Johns]"));
        assert_eq!(edges[24], at("2026-12-14T10:00:00-03:30[America/St_Johns]"));

        let first = at("2026-05-20T15:00:00-02:30[America/St_Johns]");
        let (step, edges) = plan(UsageRange::All, &st_johns, now, Some(first));
        assert_eq!(step, UsageStep::Week);
        assert_eq!(edges[0], at("2026-05-18T00:00:00-02:30[America/St_Johns]"));
        assert_eq!(
            *edges.last().unwrap(),
            at("2026-12-21T00:00:00-03:30[America/St_Johns]")
        );

        let (_, none) = plan(UsageRange::All, &st_johns, now, None);
        assert!(none.is_empty());
    }

    #[test]
    fn hours_move_on_when_the_clock_goes_back_half_an_hour() {
        let lord_howe = TimeZone::get("Australia/Lord_Howe").unwrap();
        let now = at("2026-04-05T12:10:00+10:30[Australia/Lord_Howe]");
        let (_, edges) = plan(UsageRange::Day, &lord_howe, now, None);
        assert!(edges.windows(2).all(|w| w[0] < w[1]), "{edges:?}");
        assert!(edges.len() <= 26, "{}", edges.len());
        assert!(*edges.last().unwrap() > now);
        assert_eq!(
            edges[0],
            at("2026-04-04T13:00:00+11:00[Australia/Lord_Howe]")
        );
    }
}
