use std::cmp::Ordering;
use std::collections::HashMap;

use corra_proto::app::{
    ExaSpend, LimitReading, MachineSpend, ThreadUsage, UsageBucket, UsageFilter, UsageGroup,
    UsageRange, UsageReport, UsageStep, UsageTotals,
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

pub(crate) fn record_usage(
    tx: &mut rusqlite::Transaction,
    thread: ThreadId,
    seq: i64,
    ts: i64,
    event: &Event,
) {
    if !matches!(event, Event::TurnCompleted { usage: Some(_), .. }) {
        return;
    }
    let recorded = tx.savepoint().and_then(|sp| {
        record(&sp, thread, seq, ts, event)?;
        sp.commit()
    });
    if let Err(e) = recorded {
        tracing::warn!(%thread, "couldn't add a turn to the usage stats: {e}");
    }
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

#[derive(Clone, PartialEq, Eq)]
struct Key {
    range: u8,
    agent: Option<AgentKind>,
    model: Option<String>,
    project: Option<ProjectId>,
    thread: Option<ThreadId>,
    zone: Option<String>,
    step: u8,
    since: Option<i64>,
    edges: Vec<i64>,
}

#[derive(Clone, PartialEq, Eq)]
struct LimitsKey {
    since: Option<i64>,
    agents: Option<Vec<AgentKind>>,
}

#[derive(Default)]
pub(crate) struct Cache {
    usage_revision: Option<i64>,
    usage: Vec<(Key, Summary)>,
    limits_revision: Option<i64>,
    limits: Vec<(LimitsKey, (Vec<LimitReading>, bool))>,
}

impl Cache {
    fn usage_get(&mut self, revision: i64, key: &Key) -> Option<Summary> {
        if self.usage_revision != Some(revision) {
            self.usage.clear();
            self.usage_revision = Some(revision);
        }
        self.usage
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, summary)| summary.clone())
    }

    fn usage_put(&mut self, key: Key, summary: Summary) {
        if self.usage.len() >= 16 {
            self.usage.remove(0);
        }
        self.usage.push((key, summary));
    }

    fn limits_get(&mut self, revision: i64, key: &LimitsKey) -> Option<(Vec<LimitReading>, bool)> {
        if self.limits_revision != Some(revision) {
            self.limits.clear();
            self.limits_revision = Some(revision);
        }
        self.limits
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, limits)| limits.clone())
    }

    fn limits_put(&mut self, key: LimitsKey, limits: (Vec<LimitReading>, bool)) {
        if self.limits.len() >= 8 {
            self.limits.remove(0);
        }
        self.limits.push((key, limits));
    }
}

#[derive(Clone)]
struct Summary {
    totals: UsageTotals,
    agents: Vec<UsageGroup>,
    models: Vec<UsageGroup>,
    projects: Vec<UsageGroup>,
    buckets: Vec<UsageBucket>,
    threads: Vec<ThreadUsage>,
    more_threads: u64,
}

struct Plan {
    step: UsageStep,
    edges: Vec<i64>,
    since: Option<i64>,
    scope_since: Option<i64>,
}

fn range_id(range: UsageRange) -> u8 {
    match range {
        UsageRange::Day => 0,
        UsageRange::Week => 1,
        UsageRange::Month => 2,
        UsageRange::All => 3,
    }
}

fn step_id(step: UsageStep) -> u8 {
    match step {
        UsageStep::Hour => 0,
        UsageStep::Day => 1,
        UsageStep::Week => 2,
        UsageStep::Month => 3,
    }
}

fn plan_report(c: &Connection, ask: &Ask) -> rusqlite::Result<Plan> {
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
    Ok(Plan {
        step,
        edges,
        since,
        scope_since: since.filter(|_| ask.range != UsageRange::All),
    })
}

fn key_of(ask: &Ask, plan: &Plan) -> Key {
    Key {
        range: range_id(ask.range),
        agent: ask.filter.agent,
        model: ask.filter.model.clone(),
        project: ask.filter.project,
        thread: ask.thread,
        zone: ask.zone.map(str::to_owned),
        step: step_id(plan.step),
        since: plan.since,
        edges: plan.edges.clone(),
    }
}

fn revision(c: &Connection, id: i64) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT revision FROM usage_revision WHERE id = ?1",
        [id],
        |r| r.get(0),
    )
    .optional()
}

fn limits_filter(ask: &Ask, groups: &[UsageGroup]) -> Option<Vec<AgentKind>> {
    let picked = match (&ask.filter.agent, &ask.filter.model, &ask.filter.project) {
        (Some(agent), _, _) => Some(vec![*agent]),
        (None, None, None) => None,
        _ => Some(
            groups
                .iter()
                .filter_map(|g| AgentKind::parse(&g.key))
                .collect(),
        ),
    };
    picked.map(|list| {
        AgentKind::ALL
            .into_iter()
            .filter(|agent| list.contains(agent))
            .collect()
    })
}

fn base_report(
    ask: &Ask,
    plan: &Plan,
    totals: UsageTotals,
    models: Vec<UsageGroup>,
) -> UsageReport {
    UsageReport {
        range: ask.range,
        filter: ask.filter.clone(),
        since: plan.since,
        until: ask.now,
        step: plan.step,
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
    }
}

pub fn report(c: &Connection, ask: Ask) -> rusqlite::Result<UsageReport> {
    let plan = plan_report(c, &ask)?;
    let prices = Prices::load(c)?;
    let summary = summarize(c, &ask, &plan, &prices)?;
    finish(c, &ask, &plan, summary)
}

pub(crate) fn report_cached(
    c: &Connection,
    ask: Ask,
    cache: &std::sync::Mutex<Cache>,
) -> rusqlite::Result<UsageReport> {
    let plan = plan_report(c, &ask)?;
    let (Some(usage_revision), Some(limits_revision)) = (revision(c, 1)?, revision(c, 2)?) else {
        return report(c, ask);
    };
    let key = key_of(&ask, &plan);
    let cached = cache.lock().unwrap().usage_get(usage_revision, &key);
    let summary = match cached {
        Some(summary) => summary,
        None => {
            let prices = Prices::load(c)?;
            let summary = summarize(c, &ask, &plan, &prices)?;
            cache.lock().unwrap().usage_put(key, summary.clone());
            summary
        }
    };
    let Summary {
        totals,
        agents,
        models,
        projects,
        buckets,
        threads,
        more_threads,
    } = summary;
    let mut report = base_report(&ask, &plan, totals, models);
    if ask.thread.is_some() {
        return Ok(report);
    }
    report.agents = agents;
    report.projects = projects;
    report.buckets = buckets;
    report.threads = threads;
    report.more_threads = more_threads;
    report.machines = machine_spend(c, plan.scope_since, ask.now, ask.filter.project)?;
    report.exa = exa_spend(c, plan.scope_since, ask.now, ask.filter.project)?;
    let limits_key = LimitsKey {
        since: plan.scope_since,
        agents: limits_filter(&ask, &report.agents),
    };
    let cached_limits = cache
        .lock()
        .unwrap()
        .limits_get(limits_revision, &limits_key);
    let limits = match cached_limits {
        Some(limits) => limits,
        None => {
            let limits =
                crate::limit_history::since(c, limits_key.since, limits_key.agents.as_deref())?;
            cache.lock().unwrap().limits_put(limits_key, limits.clone());
            limits
        }
    };
    (report.limits, report.limits_thinned) = limits;
    Ok(report)
}

fn finish(
    c: &Connection,
    ask: &Ask,
    plan: &Plan,
    summary: Summary,
) -> rusqlite::Result<UsageReport> {
    let Summary {
        totals,
        agents,
        models,
        projects,
        buckets,
        threads,
        more_threads,
    } = summary;
    let mut report = base_report(ask, plan, totals, models);
    if ask.thread.is_some() {
        return Ok(report);
    }
    report.agents = agents;
    report.projects = projects;
    report.buckets = buckets;
    report.threads = threads;
    report.more_threads = more_threads;
    report.machines = machine_spend(c, plan.scope_since, ask.now, ask.filter.project)?;
    report.exa = exa_spend(c, plan.scope_since, ask.now, ask.filter.project)?;
    let agents = limits_filter(ask, &report.agents);
    (report.limits, report.limits_thinned) =
        crate::limit_history::since(c, plan.scope_since, agents.as_deref())?;
    Ok(report)
}

fn summarize(c: &Connection, ask: &Ask, plan: &Plan, prices: &Prices) -> rusqlite::Result<Summary> {
    let scope = Scope {
        since: plan.scope_since,
        filter: ask.filter,
        thread: ask.thread,
    };
    let Grouped {
        totals,
        agents,
        models,
        projects,
        threads,
        thread_count,
    } = scope.grouped(c, plan.edges.first().copied())?;
    let buckets = if ask.thread.is_some() {
        vec![]
    } else {
        scope.buckets(c, &plan.edges)?
    };
    let more_threads = thread_count.saturating_sub(threads.len() as u64);
    let models = models
        .into_iter()
        .map(|g| UsageGroup {
            name: prices.name(&g.key),
            ..g
        })
        .collect();
    Ok(Summary {
        totals,
        agents,
        models,
        projects,
        buckets,
        threads,
        more_threads,
    })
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
    let rows = crate::machine_usage::span_totals(c, since, until, project)?;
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
        let asleep = row.state == "asleep";
        let Some(cost) = pricing::machine_cost(
            &row.provider,
            row.kind.as_deref(),
            &row.size,
            row.disk_gb,
            asleep,
            row.ms,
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
            entry.asleep_ms += row.ms as u64;
        } else {
            entry.awake_ms += row.ms as u64;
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
    let mut out: Vec<ExaSpend> = vec![];
    for row in rows {
        let Ok(project) = row.project.parse::<ProjectId>() else {
            continue;
        };
        out.push(ExaSpend {
            thread: row.thread.and_then(|t| t.parse::<ThreadId>().ok()),
            project,
            calls: row.calls.max(0) as u64,
            searches: row.searches.max(0) as u64,
            fetches: row.fetches.max(0) as u64,
            usd: row.usd,
        });
    }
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

fn add_into(into: &mut UsageTotals, from: &UsageTotals) {
    into.input_tokens = into.input_tokens.saturating_add(from.input_tokens);
    into.output_tokens = into.output_tokens.saturating_add(from.output_tokens);
    into.cache_read_tokens = into
        .cache_read_tokens
        .saturating_add(from.cache_read_tokens);
    into.cache_write_tokens = into
        .cache_write_tokens
        .saturating_add(from.cache_write_tokens);
    into.reasoning_tokens = into.reasoning_tokens.saturating_add(from.reasoning_tokens);
    into.reported_usd += from.reported_usd;
    into.estimated_usd += from.estimated_usd;
    into.calls_usd += from.calls_usd;
    into.unpriced_tokens = into.unpriced_tokens.saturating_add(from.unpriced_tokens);
    into.turns = into.turns.saturating_add(from.turns);
    into.timed_turns = into.timed_turns.saturating_add(from.timed_turns);
    into.duration_ms = into.duration_ms.saturating_add(from.duration_ms);
    into.compactions = into.compactions.saturating_add(from.compactions);
}

fn by_heaviest(a_key: &str, a: &UsageTotals, b_key: &str, b: &UsageTotals) -> Ordering {
    (b.reported_usd + b.estimated_usd)
        .partial_cmp(&(a.reported_usd + a.estimated_usd))
        .unwrap_or(Ordering::Equal)
        .then_with(|| {
            let tokens = |t: &UsageTotals| {
                t.input_tokens
                    .saturating_add(t.output_tokens)
                    .saturating_add(t.cache_read_tokens)
                    .saturating_add(t.cache_write_tokens)
            };
            tokens(b).cmp(&tokens(a))
        })
        .then_with(|| a_key.cmp(b_key))
}

fn sorted_groups(map: HashMap<String, UsageTotals>) -> Vec<UsageGroup> {
    let mut groups: Vec<UsageGroup> = map
        .into_iter()
        .map(|(key, totals)| UsageGroup {
            key,
            name: None,
            totals,
        })
        .collect();
    groups.sort_by(|a, b| by_heaviest(&a.key, &a.totals, &b.key, &b.totals));
    groups
}

struct Grouped {
    totals: UsageTotals,
    agents: Vec<UsageGroup>,
    models: Vec<UsageGroup>,
    projects: Vec<UsageGroup>,
    threads: Vec<ThreadUsage>,
    thread_count: u64,
}

struct ThreadAcc {
    project: String,
    agent: String,
    totals: UsageTotals,
}

struct Scope<'a> {
    since: Option<i64>,
    filter: &'a UsageFilter,
    thread: Option<ThreadId>,
}

impl Scope<'_> {
    fn sql_from(&self, since: Option<i64>) -> (String, Vec<Value>) {
        let mut sql = String::from("1");
        let mut args = vec![];
        let mut and = |test: &str, value: Option<Value>| {
            if let Some(value) = value {
                sql.push_str(&format!(" AND {test} ?"));
                args.push(value);
            }
        };
        let text = |v: String| Value::Text(v);
        and("u.ts >=", since.map(Value::Integer));
        and("u.thread =", self.thread.map(|t| text(t.to_string())));
        and(
            "u.agent =",
            self.filter.agent.map(|a| text(a.as_str().into())),
        );
        and("u.model =", self.filter.model.clone().map(text));
        and(
            "u.project =",
            self.filter.project.map(|p| text(p.to_string())),
        );
        (sql, args)
    }

    fn grouped(&self, c: &Connection, edges_first: Option<i64>) -> rusqlite::Result<Grouped> {
        let floor = self.since.or(edges_first).unwrap_or(i64::MIN);
        let mut sql = format!(
            "SELECT u.agent, u.model, u.project, u.thread, {SUMS} FROM usage_turns u WHERE u.ts >= ?"
        );
        let mut args = vec![Value::Integer(floor)];
        if let Some(thread) = self.thread {
            sql.push_str(" AND u.thread = ?");
            args.push(Value::Text(thread.to_string()));
        }
        sql.push_str(
            " GROUP BY u.agent, u.model, u.project, u.thread ORDER BY u.agent, u.model, u.project, u.thread",
        );
        let mut st = c.prepare(&sql)?;
        let rows: Vec<(String, String, String, String, UsageTotals)> = st
            .query_map(params_from_iter(args), |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, totals_at(r, 4)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let agent = self.filter.agent.map(|a| a.as_str().to_string());
        let model = self.filter.model.clone();
        let project = self.filter.project.map(|p| p.to_string());
        let mut totals = UsageTotals::default();
        let mut agents: HashMap<String, UsageTotals> = HashMap::new();
        let mut models: HashMap<String, UsageTotals> = HashMap::new();
        let mut projects: HashMap<String, UsageTotals> = HashMap::new();
        let mut threads: HashMap<String, ThreadAcc> = HashMap::new();
        for (row_agent, row_model, row_project, row_thread, row_totals) in &rows {
            let agent_ok = agent.as_deref().is_none_or(|a| a == row_agent);
            let model_ok = model.as_deref().is_none_or(|m| m == row_model);
            let project_ok = project.as_deref().is_none_or(|p| p == row_project);
            if agent_ok && project_ok {
                add_into(models.entry(row_model.clone()).or_default(), row_totals);
            }
            if model_ok && project_ok {
                add_into(agents.entry(row_agent.clone()).or_default(), row_totals);
            }
            if agent_ok && model_ok {
                add_into(projects.entry(row_project.clone()).or_default(), row_totals);
            }
            if agent_ok && model_ok && project_ok {
                add_into(&mut totals, row_totals);
                let acc = threads
                    .entry(row_thread.clone())
                    .or_insert_with(|| ThreadAcc {
                        project: row_project.clone(),
                        agent: row_agent.clone(),
                        totals: UsageTotals::default(),
                    });
                add_into(&mut acc.totals, row_totals);
            }
        }
        let thread_count = threads.len() as u64;
        let mut kept: Vec<(String, ThreadUsage)> = vec![];
        for (key, acc) in threads {
            let (Ok(thread), Ok(parsed_project), Some(parsed_agent)) = (
                key.parse(),
                acc.project.parse(),
                AgentKind::parse(&acc.agent),
            ) else {
                continue;
            };
            kept.push((
                key,
                ThreadUsage {
                    thread,
                    project: parsed_project,
                    agent: parsed_agent,
                    totals: acc.totals,
                },
            ));
        }
        kept.sort_by(|a, b| by_heaviest(&a.0, &a.1.totals, &b.0, &b.1.totals));
        kept.truncate(TOP_THREADS);
        Ok(Grouped {
            totals,
            agents: sorted_groups(agents),
            models: sorted_groups(models),
            projects: sorted_groups(projects),
            threads: kept.into_iter().map(|(_, t)| t).collect(),
            thread_count,
        })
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
        let (scope, mut args) = self.sql_from(None);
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
