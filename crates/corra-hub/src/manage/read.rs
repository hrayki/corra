use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};

use super::{Reach, find_thread_scoped, start};
use crate::hub::HubRef;

pub const STEPS_PER_PAGE: i64 = 40;
const ASKED_CHARS: usize = 2000;
const SAID_CHARS: usize = 300;
const WHAT_CHARS: usize = 200;

fn cut(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut s: String = text.chars().take(max).collect();
    s.push('…');
    s
}

fn step(item: &Item) -> Option<Value> {
    if let ItemBody::AgentMessage { text } = &item.body {
        return Some(json!({ "agent": cut(text, SAID_CHARS) }));
    }
    let ItemBody::ToolCall {
        name,
        input,
        status,
        ..
    } = &item.body
    else {
        return None;
    };
    let what = input["description"]
        .as_str()
        .or(input["command"].as_str())
        .or(input["file_path"].as_str())
        .unwrap_or("");
    Some(json!({ "tool": name, "what": cut(what, WHAT_CHARS), "status": status }))
}

fn asked(input: &[InputPart]) -> String {
    let texts: Vec<&str> = input
        .iter()
        .filter_map(|p| {
            if let InputPart::Text { text } = p {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect();
    cut(&texts.join("\n"), ASKED_CHARS)
}

fn page_bounds(total: i64, page: i64) -> (i64, i64) {
    let end = (total - (page - 1) * STEPS_PER_PAGE).max(0);
    let start = (end - STEPS_PER_PAGE).max(0);
    (start, end - start)
}

pub async fn run(hub: &HubRef, caller: &Thread, from: &Project, input: &Value) -> Result<Value> {
    let key = super::text(input, "thread")?;
    let t = find_thread_scoped(hub, &key, from, Reach::Read).await?;
    let back = input["turn"].as_i64().unwrap_or(1).max(1);
    let compact = t.agent.harness().compaction.command;
    let (turns, found) = hub.db().turn_back(t.id, compact, back).await?;
    let Some((start, before)) = found else {
        if turns == 0 && back == 1 && !input["final"].as_bool().unwrap_or(false) {
            return Ok(header(hub, caller, &t, 0, 0).await);
        }
        bail!("{} has {turns} turns, so it has no turn {back}", t.title);
    };
    let Event::TurnStarted {
        turn, input: ask, ..
    } = &start.event
    else {
        bail!("couldn't read that turn");
    };
    let ended = hub.db().turn_end(t.id, start.seq, turn).await?;
    let running = ended.is_none()
        && before == i64::MAX
        && matches!(
            t.status,
            ThreadStatus::Starting | ThreadStatus::Running | ThreadStatus::Waiting
        );
    let said = if running {
        None
    } else {
        hub.db()
            .last_message_between(t.id, start.seq, before)
            .await?
    };
    if input["final"].as_bool().unwrap_or(false) {
        if running {
            bail!(
                "turn {back} of {} is still running; read it without final for its steps so far",
                t.title
            );
        }
        return said
            .map(Value::String)
            .ok_or_else(|| anyhow!("turn {back} of {} ended without a message", t.title));
    }
    let mut v = header(hub, caller, &t, turns, back).await;
    v["asked"] = json!(asked(ask));
    let total = hub.db().steps_between(t.id, start.seq, before).await?;
    let pages = ((total + STEPS_PER_PAGE - 1) / STEPS_PER_PAGE).max(1);
    let page = input["page"].as_i64().unwrap_or(1).max(1);
    if page > pages {
        bail!("turn {back} of {} has {pages} pages of steps", t.title);
    }
    let (skip, take) = page_bounds(total, page);
    let steps: Vec<Value> = hub
        .db()
        .step_page(t.id, start.seq, before, skip, take)
        .await?
        .iter()
        .filter_map(|e| {
            if let Event::ItemCompleted { item, .. } = &e.event {
                step(item)
            } else {
                None
            }
        })
        .collect();
    v["steps"] = json!(steps);
    v["page"] = json!(page);
    v["pages"] = json!(pages);
    if let Some(Event::TurnCompleted { outcome, error, .. }) = ended.map(|e| e.event) {
        v["outcome"] = json!(outcome);
        if let Some(e) = error {
            v["error"] = json!(e);
        }
    } else if !running {
        v["outcome"] = json!("unfinished");
    }
    if let Some(said) = said {
        v["final"] = json!(said);
    }
    let waiting = hub.db().open_requests(t.id).await?;
    if let Some(Event::Request { request, .. }) = waiting
        .into_iter()
        .rev()
        .find(|e| e.seq > start.seq && e.seq < before)
        .map(|e| e.event)
    {
        v["waiting_on_user"] = serde_json::to_value(request).unwrap_or(Value::Null);
    }
    Ok(v)
}

async fn header(hub: &HubRef, caller: &Thread, t: &Thread, turns: i64, turn: i64) -> Value {
    let mut v = json!({
        "id": t.id,
        "title": t.title,
        "agent": t.agent,
        "status": t.status,
        "model": t.settings.model,
        "effort": t.settings.effort,
        "permission_mode": t.settings.permission_mode,
        "folder": t.cwd,
        "turns": turns,
        "turn": turn,
    });
    if let Some(w) = &t.worktree {
        v["branch"] = json!(w.branch);
    }
    if let Some(work) = start::work_of(hub, caller, t).await {
        v["work"] = work;
    }
    v
}
