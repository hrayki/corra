use anyhow::{Result, bail};
use corra_proto::app::{SearchHit, Speaker};
use corra_proto::*;
use jiff::civil::Date;
use jiff::{Timestamp, ToSpan, tz::TimeZone};
use serde_json::{Value, json};

use super::{find_project, readable, text, when};
use crate::hub::HubRef;
use crate::search::Ask;

const THREADS_PER_PAGE: usize = 10;
const MATCHES_PER_THREAD: usize = 3;
const TEXT_CHARS: usize = 700;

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

fn said_by(who: Speaker) -> &'static str {
    match who {
        Speaker::User => "user",
        Speaker::Agent => "agent",
        Speaker::Thread => "another thread",
    }
}

async fn shown(hub: &HubRef, t: &Thread, hit: SearchHit) -> Result<Value> {
    let compact = t.agent.harness().compaction.command;
    let turn = hub.db().turns_back_to(t.id, compact, hit.seq).await?;
    let text: String = hit.context.into_iter().map(|p| p.text).collect();
    Ok(json!({
        "said_by": said_by(hit.who),
        "at": when(hit.ts),
        "turn": turn,
        "text": text,
    }))
}

pub async fn run(hub: &HubRef, caller: &Thread, from: &Project, input: &Value) -> Result<Value> {
    let query = text(input, "query")?;
    if query.trim().is_empty() {
        bail!("query is required: a few words about what was said");
    }
    let projects = hub.db().projects().await?;
    let deleted = super::deleted_names(hub).await?;
    let mut among = readable(hub, caller, from).await?;
    if let Some(name) = input["project"].as_str() {
        let only = find_project(hub, name).await?.id;
        among.retain(|t| t.project == only);
    }
    let page = input["page"].as_u64().map_or(1, |p| p.max(1) as usize);
    let found = hub
        .search_among(
            among.clone(),
            Ask {
                query,
                since: day(input, "since", false)?,
                until: day(input, "until", true)?,
                page,
                per_page: THREADS_PER_PAGE,
                hits: MATCHES_PER_THREAD,
                room: TEXT_CHARS,
                now: now_ms(),
            },
        )
        .await?;
    if page > found.pages.max(1) {
        bail!("there are {} pages", found.pages);
    }
    let mut threads = vec![];
    for one in found.threads {
        let Some(t) = among.iter().find(|t| t.id == one.thread) else {
            continue;
        };
        let mut matches = vec![];
        for hit in one.hits {
            matches.push(shown(hub, t, hit).await?);
        }
        let mut v = json!({
            "id": t.id,
            "title": t.title,
            "project": projects.iter().find(|p| p.id == t.project).map(|p| p.name.clone()).or_else(|| deleted.get(&t.project).cloned()),
            "last_activity": when(t.updated_at),
            "matches": matches,
        });
        for (key, on) in [
            ("settled", t.settled_at.is_some()),
            ("in_trash", t.hidden_at.is_some()),
            ("this_thread", t.id == caller.id),
        ] {
            if on {
                v[key] = json!(true);
            }
        }
        threads.push(v);
    }
    let mut out = json!({ "threads": threads, "page": page, "pages": found.pages });
    if let Some(done) = found.indexed {
        out["note"] = json!(format!(
            "Older messages are still being indexed, {done}% done, so some matches may be missing."
        ));
    }
    Ok(out)
}
