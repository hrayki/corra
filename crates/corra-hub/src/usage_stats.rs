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
                estimate(&prices, m),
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
                estimate(&prices, m),
            ],
        )?;
    }
    Ok(())
}

fn estimate(prices: &Prices, m: &ModelUsage) -> Option<f64> {
    if m.cost_usd.is_some() {
        return None;
    }
    let p = prices.of(&m.model)?;
    Some(p.cost(
        m.input_tokens,
        m.output_tokens,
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
    let summary = summarize(
        c,
        plan.scope_since,
        ask.thread,
        ask.filter,
        &plan.edges,
        &prices,
    )?;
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
    let agents = limits_filter(&ask, &report.agents);
    (report.limits, report.limits_thinned) =
        crate::limit_history::since(c, plan.scope_since, agents.as_deref())?;
    Ok(report)
}

pub(crate) fn report_cached(
    c: &Connection,
    ask: Ask,
    cache: &mut Cache,
) -> rusqlite::Result<UsageReport> {
    let plan = plan_report(c, &ask)?;
    let (Some(usage_revision), Some(limits_revision)) = (revision(c, 1)?, revision(c, 2)?) else {
        return report(c, ask);
    };
    let key = key_of(&ask, &plan);
    let summary = match cache.usage_get(usage_revision, &key) {
        Some(summary) => summary,
        None => {
            let prices = Prices::load(c)?;
            let summary = summarize(
                c,
                plan.scope_since,
                ask.thread,
                ask.filter,
                &plan.edges,
                &prices,
            )?;
            cache.usage_put(key, summary.clone());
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
    let limits = match cache.limits_get(limits_revision, &limits_key) {
        Some(limits) => limits,
        None => {
            let limits =
                crate::limit_history::since(c, limits_key.since, limits_key.agents.as_deref())?;
            cache.limits_put(limits_key, limits.clone());
            limits
        }
    };
    (report.limits, report.limits_thinned) = limits;
    Ok(report)
}

struct TurnRow {
    ts: i64,
    model: String,
    thread: String,
    project: String,
    agent: String,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    reasoning_tokens: i64,
    cost_usd: Option<f64>,
    estimate_usd: Option<f64>,
    title: bool,
    turns: i64,
    duration_ms: i64,
    compactions: i64,
}

fn load_turns(
    c: &Connection,
    since: Option<i64>,
    thread: Option<ThreadId>,
) -> rusqlite::Result<Vec<TurnRow>> {
    let mut sql = String::from(
        "SELECT u.ts, u.model, u.thread, u.project, u.agent, u.input_tokens, u.output_tokens,
                u.cache_read_tokens, u.cache_write_tokens, u.reasoning_tokens, u.cost_usd,
                u.estimate_usd, u.turn LIKE 'title:%', u.turns, u.duration_ms, u.compactions
         FROM usage_turns u",
    );
    let mut clauses = Vec::new();
    let mut args: Vec<Value> = Vec::new();
    if let Some(since) = since {
        clauses.push("u.ts >= ?");
        args.push(Value::Integer(since));
    }
    if let Some(thread) = thread {
        clauses.push("u.thread = ?");
        args.push(Value::Text(thread.to_string()));
    }
    if !clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&clauses.join(" AND "));
    }
    let mut st = c.prepare(&sql)?;
    let rows = st.query_map(params_from_iter(args), |r| {
        Ok(TurnRow {
            ts: r.get(0)?,
            model: r.get(1)?,
            thread: r.get(2)?,
            project: r.get(3)?,
            agent: r.get(4)?,
            input_tokens: r.get(5)?,
            output_tokens: r.get(6)?,
            cache_read_tokens: r.get(7)?,
            cache_write_tokens: r.get(8)?,
            reasoning_tokens: r.get(9)?,
            cost_usd: r.get(10)?,
            estimate_usd: r.get(11)?,
            title: r.get::<_, i64>(12)? != 0,
            turns: r.get(13)?,
            duration_ms: r.get(14)?,
            compactions: r.get(15)?,
        })
    })?;
    rows.collect()
}

#[derive(Default)]
struct Accum {
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    reasoning_tokens: i64,
    reported_usd: f64,
    estimated_usd: f64,
    calls_usd: f64,
    unpriced_tokens: i64,
    turns: i64,
    timed_turns: i64,
    duration_ms: i64,
    compactions: i64,
}

impl Accum {
    fn add(&mut self, r: &TurnRow) {
        self.input_tokens += r.input_tokens;
        self.output_tokens += r.output_tokens;
        self.cache_read_tokens += r.cache_read_tokens;
        self.cache_write_tokens += r.cache_write_tokens;
        self.reasoning_tokens += r.reasoning_tokens;
        self.reported_usd += r.cost_usd.unwrap_or(0.0);
        if r.cost_usd.is_none() {
            self.estimated_usd += r.estimate_usd.unwrap_or(0.0);
        }
        if r.title {
            self.calls_usd += r.cost_usd.or(r.estimate_usd).unwrap_or(0.0);
        }
        if r.cost_usd.is_none() && r.estimate_usd.is_none() {
            self.unpriced_tokens +=
                r.input_tokens + r.output_tokens + r.cache_read_tokens + r.cache_write_tokens;
        }
        self.turns += r.turns;
        if r.duration_ms > 0 {
            self.timed_turns += r.turns;
        }
        self.duration_ms += r.duration_ms;
        self.compactions += r.compactions;
    }

    fn totals(&self) -> UsageTotals {
        let n = |v: i64| v.max(0) as u64;
        UsageTotals {
            input_tokens: n(self.input_tokens),
            output_tokens: n(self.output_tokens),
            cache_read_tokens: n(self.cache_read_tokens),
            cache_write_tokens: n(self.cache_write_tokens),
            reasoning_tokens: n(self.reasoning_tokens),
            reported_usd: self.reported_usd,
            estimated_usd: self.estimated_usd,
            calls_usd: self.calls_usd,
            unpriced_tokens: n(self.unpriced_tokens),
            turns: n(self.turns),
            timed_turns: n(self.timed_turns),
            duration_ms: n(self.duration_ms),
            compactions: n(self.compactions),
        }
    }

    fn weight(&self) -> f64 {
        self.reported_usd + self.estimated_usd
    }

    fn tokens(&self) -> i64 {
        self.input_tokens + self.output_tokens + self.cache_read_tokens + self.cache_write_tokens
    }
}

fn heavier(a: &Accum, b: &Accum) -> Ordering {
    b.weight()
        .partial_cmp(&a.weight())
        .unwrap_or(Ordering::Equal)
        .then_with(|| b.tokens().cmp(&a.tokens()))
}

struct ThreadAcc {
    project: String,
    agent: String,
    totals: Accum,
}

struct Tally<'a> {
    filter_agent: Option<&'a str>,
    filter_model: Option<&'a str>,
    filter_project: Option<String>,
    edges: &'a [i64],
    totals: Accum,
    agents: HashMap<String, Accum>,
    models: HashMap<String, Accum>,
    projects: HashMap<String, Accum>,
    buckets: Vec<HashMap<String, Accum>>,
    threads: HashMap<String, ThreadAcc>,
}

impl<'a> Tally<'a> {
    fn new(filter: &'a UsageFilter, edges: &'a [i64]) -> Self {
        Tally {
            filter_agent: filter.agent.map(|a| a.as_str()),
            filter_model: filter.model.as_deref(),
            filter_project: filter.project.map(|p| p.to_string()),
            edges,
            totals: Accum::default(),
            agents: HashMap::new(),
            models: HashMap::new(),
            projects: HashMap::new(),
            buckets: (0..edges.len().saturating_sub(1))
                .map(|_| HashMap::new())
                .collect(),
            threads: HashMap::new(),
        }
    }

    fn add(&mut self, row: &TurnRow) {
        let agent = self.filter_agent.is_none_or(|a| row.agent == a);
        let model = self.filter_model.is_none_or(|m| row.model == m);
        let project = self
            .filter_project
            .as_deref()
            .is_none_or(|p| row.project == p);
        if model && project {
            add_group(&mut self.agents, &row.agent, row);
        }
        if agent && project {
            add_group(&mut self.models, &row.model, row);
        }
        if agent && model {
            add_group(&mut self.projects, &row.project, row);
        }
        if agent && model && project {
            self.add_matching(row);
        }
    }

    fn add_matching(&mut self, row: &TurnRow) {
        self.totals.add(row);
        if let Some(i) = bucket_index(self.edges, row.ts) {
            add_group(&mut self.buckets[i], &row.agent, row);
        }
        if let Some(thread) = self.threads.get_mut(&row.thread) {
            thread.totals.add(row);
            return;
        }
        let mut totals = Accum::default();
        totals.add(row);
        self.threads.insert(
            row.thread.clone(),
            ThreadAcc {
                project: row.project.clone(),
                agent: row.agent.clone(),
                totals,
            },
        );
    }

    fn summary(self, edges: &[i64], prices: &Prices) -> Summary {
        let (threads, more_threads) = build_threads(self.threads);
        Summary {
            totals: self.totals.totals(),
            agents: named_groups(self.agents, None),
            models: named_groups(self.models, Some(prices)),
            projects: named_groups(self.projects, None),
            buckets: build_buckets(edges, self.buckets),
            threads,
            more_threads,
        }
    }
}

fn add_group(map: &mut HashMap<String, Accum>, key: &str, row: &TurnRow) {
    if let Some(acc) = map.get_mut(key) {
        acc.add(row);
        return;
    }
    let mut acc = Accum::default();
    acc.add(row);
    map.insert(key.to_owned(), acc);
}

fn bucket_index(edges: &[i64], ts: i64) -> Option<usize> {
    let at = edges.partition_point(|edge| *edge <= ts);
    let index = at.checked_sub(1)?;
    (index + 1 < edges.len()).then_some(index)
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

fn summarize(
    c: &Connection,
    since: Option<i64>,
    thread: Option<ThreadId>,
    filter: &UsageFilter,
    edges: &[i64],
    prices: &Prices,
) -> rusqlite::Result<Summary> {
    let mut tally = Tally::new(filter, edges);
    for row in load_turns(c, since, thread)? {
        tally.add(&row);
    }
    Ok(tally.summary(edges, prices))
}

fn named_groups(groups: HashMap<String, Accum>, prices: Option<&Prices>) -> Vec<UsageGroup> {
    let mut sorted: Vec<(String, Accum)> = groups.into_iter().collect();
    sorted.sort_by(|a, b| heavier(&a.1, &b.1).then_with(|| a.0.cmp(&b.0)));
    sorted
        .into_iter()
        .map(|(key, acc)| UsageGroup {
            name: prices.and_then(|p| p.name(&key)),
            key,
            totals: acc.totals(),
        })
        .collect()
}

fn build_buckets(edges: &[i64], groups: Vec<HashMap<String, Accum>>) -> Vec<UsageBucket> {
    edges
        .windows(2)
        .zip(groups)
        .map(|(w, map)| {
            let mut agents: Vec<(String, Accum)> = map.into_iter().collect();
            agents.sort_by(|a, b| a.0.cmp(&b.0));
            UsageBucket {
                start: w[0],
                end: w[1],
                agents: agents
                    .into_iter()
                    .map(|(key, acc)| UsageGroup {
                        key,
                        name: None,
                        totals: acc.totals(),
                    })
                    .collect(),
            }
        })
        .collect()
}

fn build_threads(map: HashMap<String, ThreadAcc>) -> (Vec<ThreadUsage>, u64) {
    let count = map.len() as u64;
    let mut list: Vec<(String, ThreadAcc)> = map.into_iter().collect();
    list.sort_by(|a, b| heavier(&a.1.totals, &b.1.totals).then_with(|| a.0.cmp(&b.0)));
    let threads = list
        .into_iter()
        .take(TOP_THREADS)
        .filter_map(|(thread, acc)| {
            let thread = thread.parse::<ThreadId>().ok()?;
            let project = acc.project.parse::<ProjectId>().ok()?;
            let agent = AgentKind::parse(&acc.agent)?;
            Some(ThreadUsage {
                thread,
                project,
                agent,
                totals: acc.totals.totals(),
            })
        })
        .collect::<Vec<_>>();
    let more = count.saturating_sub(threads.len() as u64);
    (threads, more)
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
        };
        let entry = grouped.entry(key).or_insert_with(|| MachineSpend {
            machine,
            name: row.name.clone(),
            project: project_id,
            provider: row.provider.clone(),
            provider_label: label.into(),
            kind: row.kind.clone(),
            size: row.size.clone(),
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
