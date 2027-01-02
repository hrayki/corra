use anyhow::{Result, anyhow, bail};
use corra_proto::app::Speaker;
use corra_proto::*;
use serde_json::{Value, json};

use super::{Reach, find_thread, start};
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

fn sent(content: &[InputPart], from: Speaker) -> Value {
    let text = cut(&words(content), ASKED_CHARS);
    if let Some(own) = text.strip_prefix(corra_core::notes::NOTE) {
        return json!({ "corra": own });
    }
    let sender = content.iter().find_map(|p| {
        if let InputPart::Sender { thread, .. } = p {
            Some(thread)
        } else {
            None
        }
    });
    match (sender, from) {
        (Some(thread), _) => json!({ "another_agent": text, "thread": thread }),
        (None, Speaker::Thread) => json!({ "another_agent": text }),
        (None, Speaker::User | Speaker::Agent) => json!({ "user": text }),
    }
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

fn words(input: &[InputPart]) -> String {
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
    texts.join("\n")
}

fn asked(input: &[InputPart], whole: bool) -> String {
    let text = words(input);
    let total = text.trim().chars().count();
    if whole || total <= ASKED_CHARS {
        return text.trim().to_string();
    }
    let start: String = text.trim().chars().take(ASKED_CHARS).collect();
    format!("{start}… [cut at {ASKED_CHARS} of {total} characters; with page: 1 it comes whole]")
}

async fn speaker(hub: &HubRef, thread: ThreadId, e: &StoredEvent) -> Result<Speaker> {
    let message = e.event.message().map(String::from);
    let by_thread = hub
        .db()
        .read(move |c| {
            crate::search::index::sent_by_thread(c, &thread.to_string(), message.as_deref())
        })
        .await?;
    Ok(if by_thread {
        Speaker::Thread
    } else {
        Speaker::User
    })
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
            "{} has no turn {}, only {turns}",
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
    let t = find_thread(hub, &key, caller, from, Reach::Read).await?;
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
        bail!("{} has no turn {back}, only {turns}", t.title);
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
    let asked_page = input["page"].as_i64();
    v["asked"] = json!(asked(ask, asked_page.is_some()));
    if speaker(hub, t.id, &start).await? == Speaker::Thread {
        v["asked_by"] = json!("another agent");
    }
    let total = hub.db().steps_between(t.id, start.seq, before).await?;
    let pages = ((total + STEPS_PER_PAGE - 1) / STEPS_PER_PAGE).max(1);
    let page = asked_page.unwrap_or(1).max(1);
    if page > pages {
        bail!(
            "turn {back} of {} has no page {page} of steps, only {pages}",
            t.title
        );
    }
    let (skip, take) = page_bounds(total, page);
    let mut steps: Vec<Value> = vec![];
    for e in hub
        .db()
        .step_page(t.id, start.seq, before, skip, take)
        .await?
    {
        let Event::ItemCompleted { item, .. } = &e.event else {
            continue;
        };
        if let ItemBody::UserMessage { content } = &item.body {
            steps.push(sent(content, speaker(hub, t.id, &e).await?));
        } else {
            steps.extend(step(item));
        }
    }
    let completed = matches!(
        ended.as_ref().map(|e| &e.event),
        Some(Event::TurnCompleted {
            outcome: TurnOutcome::Completed,
            ..
        })
    );
    if !completed || asked_page.is_some() {
        v["steps"] = json!(steps);
        v["page"] = json!(page);
    }
    v["step_pages"] = json!(pages);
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
        "rules": t.rules,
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
