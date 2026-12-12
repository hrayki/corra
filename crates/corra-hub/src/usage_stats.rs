use std::collections::HashMap;

use corra_proto::app::{ThreadUsage, UsageGroup, UsageRange, UsageReport, UsageTotals};
use corra_proto::{AgentKind, Choice, Event, ModelUsage, ThreadId, Usage};
use rusqlite::{Connection, OptionalExtension, params};

use crate::model_prices::Prices;

const MAX_THREADS: usize = 500;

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

pub fn report(
    c: &Connection,
    range: UsageRange,
    thread: Option<ThreadId>,
    now: i64,
) -> rusqlite::Result<UsageReport> {
    let since = range.span_ms().map(|span| now - span);
    let only_thread = thread.is_some();
    let only = if thread.is_some() {
        "thread = ?2 AND"
    } else {
        "?2 IS NULL AND"
    };
    let mut st = c.prepare(&format!(
        "SELECT thread, project, agent, model,
                CASE WHEN cost_usd IS NOT NULL THEN 0 WHEN estimate_usd IS NOT NULL THEN 1 ELSE 2 END AS priced,
                SUM(input_tokens), SUM(output_tokens), SUM(cache_read_tokens), SUM(cache_write_tokens),
                SUM(COALESCE(cost_usd, estimate_usd, 0)), SUM(turns), SUM(duration_ms), SUM(compactions), SUM(reasoning_tokens)
         FROM usage_turns
         WHERE {only} ts >= ?1
         GROUP BY thread, project, agent, model, priced"
    ))?;
    let rows = st.query_map(
        params![since.unwrap_or(i64::MIN), thread.map(|t| t.to_string())],
        |r| {
            Ok(Row {
                thread: r.get(0)?,
                project: r.get(1)?,
                agent: r.get(2)?,
                model: r.get(3)?,
                priced: r.get(4)?,
                input_tokens: r.get::<_, i64>(5)? as u64,
                output_tokens: r.get::<_, i64>(6)? as u64,
                cache_read_tokens: r.get::<_, i64>(7)? as u64,
                cache_write_tokens: r.get::<_, i64>(8)? as u64,
                cost_usd: r.get(9)?,
                turns: r.get::<_, i64>(10)? as u64,
                duration_ms: r.get::<_, i64>(11)? as u64,
                compactions: r.get::<_, i64>(12)? as u64,
                reasoning_tokens: r.get::<_, i64>(13)? as u64,
            })
        },
    )?;
    let mut totals = UsageTotals::default();
    let mut agents: HashMap<String, UsageTotals> = HashMap::new();
    let mut models: HashMap<String, UsageTotals> = HashMap::new();
    let mut projects: HashMap<String, UsageTotals> = HashMap::new();
    let mut threads: HashMap<String, (String, String, UsageTotals)> = HashMap::new();
    for row in rows {
        let row = row?;
        let part = row.totals();
        add(&mut totals, &part);
        add(agents.entry(row.agent.clone()).or_default(), &part);
        add(models.entry(row.model.clone()).or_default(), &part);
        add(projects.entry(row.project.clone()).or_default(), &part);
        let t = threads
            .entry(row.thread)
            .or_insert_with(|| (row.project, row.agent, UsageTotals::default()));
        add(&mut t.2, &part);
    }
    finish(&mut totals);
    let mut threads: Vec<ThreadUsage> = threads
        .into_iter()
        .filter_map(|(id, (project, agent, mut totals))| {
            finish(&mut totals);
            Some(ThreadUsage {
                thread: id.parse().ok()?,
                project: project.parse().ok()?,
                agent: AgentKind::parse(&agent)?,
                totals,
            })
        })
        .collect();
    threads.sort_by(|a, b| heavier(&a.totals, &b.totals).then(a.thread.cmp(&b.thread)));
    let more_threads = threads.len().saturating_sub(MAX_THREADS) as u64;
    threads.truncate(MAX_THREADS);
    let (limits, limits_thinned) = if only_thread {
        (vec![], false)
    } else {
        crate::limit_history::since(c, since)?
    };
    Ok(UsageReport {
        range,
        since,
        totals,
        agents: groups(agents),
        models: groups(models),
        projects: groups(projects),
        threads,
        more_threads,
        limits,
        limits_thinned,
    })
}

struct Row {
    thread: String,
    project: String,
    agent: String,
    model: String,
    priced: u8,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    cost_usd: f64,
    turns: u64,
    duration_ms: u64,
    compactions: u64,
    reasoning_tokens: u64,
}

impl Row {
    fn totals(&self) -> UsageTotals {
        let mut t = UsageTotals {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            reasoning_tokens: self.reasoning_tokens,
            turns: self.turns,
            duration_ms: self.duration_ms,
            compactions: self.compactions,
            ..Default::default()
        };
        match self.priced {
            0 => t.cost_usd = self.cost_usd,
            1 => {
                t.estimated_usd = self.cost_usd;
                t.cost_usd = self.cost_usd;
            }
            _ => {
                t.unpriced_tokens = self.input_tokens
                    + self.output_tokens
                    + self.cache_read_tokens
                    + self.cache_write_tokens;
            }
        }
        t
    }
}

fn add(to: &mut UsageTotals, part: &UsageTotals) {
    to.input_tokens += part.input_tokens;
    to.output_tokens += part.output_tokens;
    to.cache_read_tokens += part.cache_read_tokens;
    to.cache_write_tokens += part.cache_write_tokens;
    to.reasoning_tokens += part.reasoning_tokens;
    to.cost_usd += part.cost_usd;
    to.estimated_usd += part.estimated_usd;
    to.unpriced_tokens += part.unpriced_tokens;
    to.turns += part.turns;
    to.duration_ms += part.duration_ms;
    to.compactions += part.compactions;
}

fn finish(t: &mut UsageTotals) {
    let prompt = t.input_tokens + t.cache_read_tokens + t.cache_write_tokens;
    t.cache_hit = if prompt == 0 {
        0.0
    } else {
        t.cache_read_tokens as f64 / prompt as f64
    };
}

fn heavier(a: &UsageTotals, b: &UsageTotals) -> std::cmp::Ordering {
    let tokens = |t: &UsageTotals| {
        t.input_tokens + t.output_tokens + t.cache_read_tokens + t.cache_write_tokens
    };
    b.cost_usd
        .total_cmp(&a.cost_usd)
        .then(tokens(b).cmp(&tokens(a)))
}

fn groups(map: HashMap<String, UsageTotals>) -> Vec<UsageGroup> {
    let mut out: Vec<UsageGroup> = map
        .into_iter()
        .map(|(key, mut totals)| {
            finish(&mut totals);
            UsageGroup { key, totals }
        })
        .collect();
    out.sort_by(|a, b| heavier(&a.totals, &b.totals).then(a.key.cmp(&b.key)));
    out
}
