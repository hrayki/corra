use anyhow::{Result, bail};
use corra_proto::*;
use serde_json::{Value, json};

use super::{Reach, find_among, find_project};
use crate::hub::{HubRef, ThreadChange};

const MOST: usize = 200;
const NAMED: usize = 30;

struct Wanted {
    settled: Option<bool>,
    pinned: Option<bool>,
    title: Option<String>,
    rules: Option<String>,
    project: Option<Project>,
}

async fn wanted(hub: &HubRef, input: &Value, threads: usize, manager: bool) -> Result<Wanted> {
    let title = input["title"]
        .as_str()
        .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "));
    if title.as_ref().is_some_and(String::is_empty) {
        bail!("title can't be empty");
    }
    if title.is_some() && threads > 1 {
        bail!("give title with one thread at a time");
    }
    let rules = input["rules"].as_str().map(String::from);
    if rules.is_some() && threads > 1 {
        bail!("give rules with one manager at a time");
    }
    let project = match input["project"].as_str() {
        Some(name) => Some(find_project(hub, name).await?),
        None => None,
    };
    let wanted = Wanted {
        settled: input["settled"].as_bool(),
        pinned: input["pinned"].as_bool(),
        title,
        rules,
        project,
    };
    if wanted.settled.is_none()
        && wanted.pinned.is_none()
        && wanted.title.is_none()
        && wanted.rules.is_none()
        && wanted.project.is_none()
    {
        bail!(
            "say what to change: {}",
            if manager {
                "settled, project, title, pinned or rules"
            } else {
                "settled, title or pinned"
            }
        );
    }
    Ok(wanted)
}

async fn may_settle(hub: &HubRef, caller: &Thread, t: &Thread) -> Result<()> {
    if t.id == caller.id {
        bail!("that's this thread");
    }
    for nested in hub.open_nested(t.id).await? {
        if hub.busy(nested.id).await {
            bail!(
                "\"{}\", nested under it, is still working; stop it first",
                nested.title
            );
        }
    }
    Ok(())
}

async fn one(
    hub: &HubRef,
    caller: &Thread,
    from: &Project,
    threads: &[Thread],
    key: &str,
    w: &Wanted,
) -> Result<String> {
    let t = find_among(hub, threads, key, caller, from, Reach::Control).await?;
    if t.hidden_at.is_some() {
        bail!("{} is in the trash", t.title);
    }
    if w.settled == Some(true) {
        may_settle(hub, caller, &t).await?;
    }
    if let Some(to) = w.project.as_ref().filter(|p| p.id != t.project) {
        if !from.trusted {
            bail!("only a manager can move a thread to another project; ask one with threads.send");
        }
        hub.move_thread(t.id, to.id, false).await?;
    }
    if let Some(rules) = w.rules.clone() {
        hub.set_manager_rules(t.id, rules).await?;
    }
    if w.settled == Some(true) {
        hub.unfollow(t.id, caller.id).await;
    }
    if w.settled.is_some() || w.pinned.is_some() || w.title.is_some() {
        let change = ThreadChange {
            settled: w.settled,
            pinned: w.pinned,
            title: w.title.clone(),
            ..Default::default()
        };
        hub.change_thread(t.id, change).await?;
    }
    Ok(w.title.clone().unwrap_or(t.title))
}

pub async fn run(hub: &HubRef, caller: &Thread, from: &Project, input: &Value) -> Result<Value> {
    let keys: Vec<&str> = input["threads"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if keys.is_empty() || keys.len() > MOST {
        bail!("threads is a list of 1 to {MOST} thread ids");
    }
    let w = wanted(hub, input, keys.len(), from.trusted).await?;
    let threads = hub.db().threads().await?;
    let mut changed = vec![];
    let mut failed = vec![];
    for key in &keys {
        match one(hub, caller, from, &threads, key, &w).await {
            Ok(title) => changed.push(title),
            Err(e) => failed.push((key, format!("{e:#}"))),
        }
    }
    if let ([_], [(_, why)]) = (&keys[..], &failed[..]) {
        bail!("{why}");
    }
    let failed: Vec<Value> = failed
        .into_iter()
        .map(|(key, why)| json!({ "thread": key, "why": why }))
        .collect();
    let mut v = json!({ "changed": changed.len() });
    if changed.len() <= NAMED {
        v["titles"] = json!(changed);
    }
    if !failed.is_empty() {
        v["failed"] = json!(failed);
    }
    Ok(v)
}
