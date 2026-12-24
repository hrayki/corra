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
    let total = text.chars().count();
    if total <= max {
        return text.to_string();
    }
    let mut s: String = text.chars().take(max).collect();
    s.push_str(&format!("… [cut at {max} of {total} characters]"));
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
    let mut v = json!({ "tool": name, "status": status });
    let what = what(input);
    if !what.is_empty() {
        v["what"] = json!(cut(&what, WHAT_CHARS));
    }
    Some(v)
}

pub(crate) fn what(input: &Value) -> String {
    let field = |k: &str| input[k].as_str().map(str::trim).filter(|v| !v.is_empty());
    if let Some(said) = field("description")
        .or_else(|| field("command"))
        .or_else(|| field("file_path"))
    {
        return said.to_string();
    }
    if let Some(pattern) = field("pattern") {
        return match field("path") {
            Some(path) => format!("{pattern} in {path}"),
            None => pattern.to_string(),
        };
    }
    field("url")
        .or_else(|| field("query"))
        .or_else(|| field("path"))
        .unwrap_or_default()
        .to_string()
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

struct Turn {
    back: i64,
    start: StoredEvent,
    before: i64,
    ended: Option<StoredEvent>,
    running: bool,
}

async fn locate(hub: &HubRef, t: &Thread, back: i64) -> Result<(i64, Option<Turn>)> {
    let compact = t.agent.harness().compaction.command;
    let (turns, found) = hub.db().turn_back(t.id, compact, back).await?;
    let Some((start, before)) = found else {
        return Ok((turns, None));
    };
    let Event::TurnStarted { turn, .. } = &start.event else {
        bail!("couldn't read that turn");
    };
    let ended = hub.db().turn_end(t.id, start.seq, turn).await?;
    let running = ended.is_none()
        && before == i64::MAX
        && matches!(
            t.status,
            ThreadStatus::Starting | ThreadStatus::Running | ThreadStatus::Waiting
        );
    Ok((
        turns,
        Some(Turn {
            back,
            start,
            before,
            ended,
            running,
        }),
    ))
}

async fn final_message(hub: &HubRef, t: &Thread, input: &Value) -> Result<Value> {
    let chosen = input["turn"].as_i64();
    let (turns, found) = locate(hub, t, chosen.unwrap_or(1).max(1)).await?;
    let mut found = found.ok_or_else(|| {
        anyhow!(
            "{} has {turns} turns, so it has no turn {}",
            t.title,
            chosen.unwrap_or(1)
        )
    })?;
    let mut note = String::new();
    if found.running && chosen.is_none() && turns > 1 {
        note = format!(
            "[Turn 2 of {turns}, the latest that finished. Turn 1 is still running; threads.read without final shows its steps so far.]\n\n"
        );
        found = locate(hub, t, 2)
            .await?
            .1
            .ok_or_else(|| anyhow!("couldn't read turn 2 of {}", t.title))?;
    }
    let back = found.back;
    if found.running {
        bail!(
            "turn {back} of {} is still running; read it without final for its steps so far",
            t.title
        );
    }
    let said = hub
        .db()
        .last_message_between(t.id, found.start.seq, found.before)
        .await?
        .ok_or_else(|| anyhow!("turn {back} of {} ended without a message", t.title))?;
    Ok(Value::String(note + &said))
}

pub async fn run(hub: &HubRef, caller: &Thread, from: &Project, input: &Value) -> Result<Value> {
    let key = super::text(input, "thread")?;
    let t = find_thread_scoped(hub, &key, from, Reach::Read(caller)).await?;
    hub.thread_ready(t.id).await?;
    if input["final"].as_bool().unwrap_or(false) {
        return final_message(hub, &t, input).await;
    }
    let back = input["turn"].as_i64().unwrap_or(1).max(1);
    let (turns, found) = locate(hub, &t, back).await?;
    let Some(Turn {
        start,
        before,
        ended,
        running,
        ..
    }) = found
    else {
        if turns == 0 && back == 1 {
            return Ok(header(hub, caller, &t, 0, 0).await);
        }
        bail!("{} has {turns} turns, so it has no turn {back}", t.title);
    };
    let Event::TurnStarted { input: ask, .. } = &start.event else {
        bail!("couldn't read that turn");
    };
    let said = if running {
        None
    } else {
        hub.db()
            .last_message_between(t.id, start.seq, before)
            .await?
    };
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
    super::drop_nulls(&mut v);
    if let Some(w) = &t.worktree {
        v["branch"] = json!(w.branch);
    }
    if let Some(work) = start::work_of(hub, caller, t).await {
        v["work"] = work;
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_says_what_a_search_or_web_tool_looked_for() {
        let said = |input: Value| what(&input);
        assert_eq!(
            said(json!({ "pattern": "TODO", "path": "src", "output_mode": "content" })),
            "TODO in src"
        );
        assert_eq!(said(json!({ "pattern": "**/*.rs" })), "**/*.rs");
        assert_eq!(
            said(json!({ "url": "https://example.com/a", "prompt": "summarize" })),
            "https://example.com/a"
        );
        assert_eq!(said(json!({ "query": "tokio select" })), "tokio select");
        assert_eq!(
            said(json!({ "command": "ls", "description": "List" })),
            "List"
        );
        assert_eq!(said(json!({ "description": " ", "command": "ls" })), "ls");
        assert_eq!(said(json!({})), "");
    }
}
