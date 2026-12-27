use anyhow::{Result, bail};
use corra_proto::app::{SearchHit, Speaker};
use corra_proto::*;
use jiff::civil::Date;
use jiff::{Timestamp, ToSpan, tz::TimeZone};
use serde_json::Value;

use super::{find_project, readable, text};
use crate::hub::HubRef;
use crate::search::Ask;

const THREADS_PER_PAGE: usize = 10;
const PER_THREAD: usize = 2;
const LINE_CHARS: usize = 240;
const IN_ONE_THREAD: usize = 20;
const LINE_CHARS_IN_ONE: usize = 400;
const ID_CHARS: usize = 6;

fn day(input: &Value, key: &str, ends: bool) -> Result<Option<i64>> {
    let Some(given) = input[key].as_str().map(str::trim) else {
        return Ok(None);
    };
    if let Ok(at) = given.parse::<Timestamp>() {
        return Ok(Some(at.as_millisecond()));
    }
    let Ok(date) = given.parse::<Date>() else {
        bail!("{key} must be a date like 2026-12-06 or a time like 2026-12-06T15:30:00Z");
    };
    let from = if ends {
        date.checked_add(1.day())?
    } else {
        date
    };
    Ok(Some(
        TimeZone::UTC
            .to_timestamp(from.at(0, 0, 0, 0))?
            .as_millisecond(),
    ))
}

fn name_of(who: Speaker) -> &'static str {
    match who {
        Speaker::User => "user",
        Speaker::Agent => "agent",
        Speaker::Thread => "another thread",
    }
}

fn speaker(input: &Value) -> Result<Option<Speaker>> {
    Ok(match input["said_by"].as_str() {
        None => None,
        Some("user") => Some(Speaker::User),
        Some("agent") => Some(Speaker::Agent),
        Some("another thread") => Some(Speaker::Thread),
        Some(other) => bail!("said_by is user, agent or another thread, not {other}"),
    })
}

fn on(ts: i64) -> String {
    Timestamp::from_millisecond(ts)
        .map(|t| t.strftime("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

async fn line(hub: &HubRef, t: &Thread, hit: SearchHit) -> Result<String> {
    let compact = t.agent.harness().compaction.command;
    let turn = hub.db().turns_back_to(t.id, compact, hit.seq).await?;
    let text: String = hit.context.into_iter().map(|p| p.text).collect();
    let (on, who) = (on(hit.ts), name_of(hit.who));
    Ok(format!("  turn {turn}, {on}, {who}: {text}"))
}

fn heading(t: &Thread, project: Option<String>, caller: &Thread, readable: &[ThreadId]) -> String {
    let id = t.id.to_string();
    let suffix = &t.id.as_bytes()[16 - ID_CHARS / 2..];
    let ambiguous = readable
        .iter()
        .any(|other| *other != t.id && other.as_bytes().ends_with(suffix));
    let key = if ambiguous {
        &id
    } else {
        &id[id.len() - ID_CHARS..]
    };
    let mut about: Vec<String> = project.into_iter().collect();
    for (word, is) in [
        ("settled", t.settled_at.is_some()),
        ("in the trash", t.hidden_at.is_some()),
        ("this thread", t.id == caller.id),
    ] {
        if is {
            about.push(word.into());
        }
    }
    format!("{key} {} ({})", t.title, about.join(", "))
}

pub async fn run(hub: &HubRef, caller: &Thread, from: &Project, input: &Value) -> Result<Value> {
    let query = text(input, "query")?;
    if query.trim().is_empty() {
        bail!("query is required: a few words about what was said");
    }
    let projects = hub.db().projects().await?;
    let deleted = super::deleted_names(hub).await?;
    let mut among = readable(hub, caller, from).await?;
    let ids: Vec<_> = among.iter().map(|t| t.id).collect();
    if let Some(name) = input["project"].as_str() {
        let only = find_project(hub, name).await?.id;
        among.retain(|t| t.project == only);
    }
    let one = match input["thread"].as_str() {
        None => None,
        Some("me") => Some(caller.id),
        Some(key) => Some(
            super::find_thread_scoped(hub, key, from, super::Reach::Read(caller))
                .await?
                .id,
        ),
    };
    if let Some(one) = one {
        among.retain(|t| t.id == one);
    }
    let page = input["page"].as_u64().map_or(1, |p| p.max(1) as usize);
    let found = hub
        .search_among(
            among.clone(),
            Ask {
                query,
                since: day(input, "since", false)?,
                until: day(input, "until", true)?,
                said_by: speaker(input)?,
                page,
                per_page: THREADS_PER_PAGE,
                hits: one.map_or(PER_THREAD, |_| IN_ONE_THREAD),
                room: one.map_or(LINE_CHARS, |_| LINE_CHARS_IN_ONE),
                now: now_ms(),
            },
        )
        .await?;
    if page > found.pages.max(1) {
        bail!("there are {} pages", found.pages);
    }
    let mut lines = vec![];
    for of in found.threads {
        let Some(t) = among.iter().find(|t| t.id == of.thread) else {
            continue;
        };
        let project = projects.iter().find(|p| p.id == t.project);
        let project = project.map(|p| p.name.clone());
        let project = project.or_else(|| deleted.get(&t.project).cloned());
        lines.push(heading(t, project, caller, &ids));
        for hit in of.hits {
            lines.push(line(hub, t, hit).await?);
        }
    }
    if lines.is_empty() {
        lines.push("Nothing found. Try other words the message might have.".into());
    }
    if found.pages > 1 {
        lines.push(format!("Page {page} of {}.", found.pages));
    }
    if let Some(done) = found.indexed {
        lines.push(format!(
            "Older messages are still being indexed, {done}% done, so some matches may be missing."
        ));
    }
    Ok(Value::String(lines.join("\n")))
}
