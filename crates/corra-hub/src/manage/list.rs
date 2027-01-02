use std::collections::{HashMap, HashSet};

use anyhow::{Result, bail};
use corra_proto::*;
use serde_json::{Value, json};

use super::{Reach, deleted_names, drop_nulls, find_project, find_thread, readable, when};
use crate::hub::{Hub, HubRef};

const THREADS_PER_PAGE: usize = 30;

type Kids<'a> = HashMap<ThreadId, Vec<&'a Thread>>;

fn under<'a>(all: &'a [Thread]) -> (Kids<'a>, HashSet<ThreadId>) {
    let ids: HashSet<ThreadId> = all.iter().map(|t| t.id).collect();
    let mut kids: Kids<'a> = HashMap::new();
    let mut nested = HashSet::new();
    for t in all.iter().filter(|t| t.nested) {
        if let Some(parent) = t.started_by.filter(|p| *p != t.id && ids.contains(p)) {
            kids.entry(parent).or_default().push(t);
            nested.insert(t.id);
        }
    }
    (kids, nested)
}

fn tally(kids: &[&Thread]) -> Value {
    let mut v = json!({ "total": kids.len() });
    let count = |f: &dyn Fn(&Thread) -> bool| kids.iter().filter(|t| f(t)).count();
    for (key, n) in [
        (
            "working",
            count(&|t| matches!(t.status, ThreadStatus::Running | ThreadStatus::Starting)),
        ),
        ("waiting", count(&|t| t.status == ThreadStatus::Waiting)),
        (
            "failed",
            count(&|t| t.status == ThreadStatus::Error && t.settled_at.is_none()),
        ),
        ("settled", count(&|t| t.settled_at.is_some())),
    ] {
        if n > 0 {
            v[key] = json!(n);
        }
    }
    v
}

async fn repos(hub: &Hub) -> Result<HashMap<String, String>> {
    hub.db()
        .read(|c| {
            c.prepare("SELECT thread, repo FROM brought_from")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()
        })
        .await
}

pub async fn run(hub: &HubRef, caller: &Thread, from: &Project, input: &Value) -> Result<Value> {
    let projects = hub.db().projects().await?;
    let deleted = deleted_names(hub).await?;
    let machines = hub.db().machines().await?;
    let only = match input["project"].as_str() {
        Some(n) => Some(find_project(hub, n).await?.id),
        None => None,
    };
    let starter = match input["started_by"].as_str() {
        Some("me") => Some(caller.id),
        Some(key) => Some(find_thread(hub, key, caller, from, Reach::Read).await?.id),
        None => None,
    };
    let mut all = readable(hub, from).await?;
    all.retain(|t| t.hidden_at.is_none());
    let (kids, nested) = under(&all);
    let none = vec![];
    let kids_of = |t: &Thread| kids.get(&t.id).unwrap_or(&none);
    let settled = |t: &Thread| {
        t.settled_at.is_some()
            && (starter.is_some() || kids_of(t).iter().all(|k| k.settled_at.is_some()))
    };
    let want = input["settled"]
        .as_bool()
        .or_else(|| starter.is_none().then_some(false));
    let status = input["status"].as_str();
    let mut shown: Vec<&Thread> = all
        .iter()
        .filter(|t| match starter {
            Some(by) => t.started_by == Some(by) && t.id != by,
            None => !nested.contains(&t.id),
        })
        .filter(|t| want.is_none_or(|w| settled(t) == w))
        .filter(|t| only.is_none_or(|p| t.project == p))
        .filter(|t| {
            status.is_none_or(|s| {
                t.status.as_str() == s || kids_of(t).iter().any(|k| k.status.as_str() == s)
            })
        })
        .collect();
    shown.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
    let total = shown.len();
    let limit = input["limit"]
        .as_u64()
        .map_or(THREADS_PER_PAGE, |n| n.clamp(1, 200) as usize);
    let pages = total.div_ceil(limit).max(1);
    let page = input["page"].as_u64().map_or(1, |p| p.max(1) as usize);
    if page > pages {
        bail!("there are {pages} pages of {limit}");
    }
    let repos = repos(hub).await?;
    let mut list: Vec<Value> = Vec::with_capacity(limit);
    for t in shown.into_iter().skip((page - 1) * limit).take(limit) {
        let project = projects.iter().find(|p| p.id == t.project);
        let folder = project.is_none_or(|p| Hub::project_cwd(p) != t.cwd);
        let mut v = json!({
            "id": t.id,
            "title": t.title,
            "agent": t.agent,
            "project": project.map(|p| p.name.clone()).or_else(|| deleted.get(&t.project).cloned()),
            "machine": t.machine.and_then(|m| machines.iter().find(|x| x.id == m)).map(|m| m.name.clone()),
            "folder": folder.then_some(&t.cwd),
            "repo": repos.get(&t.id.to_string()),
            "branch": t.worktree.as_ref().map(|w| &w.branch),
            "status": t.status,
            "last_activity": when(t.updated_at),
            "model": t.settings.model,
            "effort": t.settings.effort,
            "permission_mode": t.settings.permission_mode,
            "started_by": t.started_by.filter(|by| Some(*by) != starter),
        });
        drop_nulls(&mut v);
        let flags = [
            ("settled", t.settled_at.is_some()),
            ("pinned", t.pinned_at.is_some()),
            ("this_thread", t.id == caller.id),
            ("following", hub.follower(t.id).await == Some(caller.id)),
            ("sub_thread", nested.contains(&t.id)),
            ("manager", project.is_some_and(|p| p.trusted)),
        ];
        for (key, on) in flags {
            if on {
                v[key] = json!(true);
            }
        }
        if !kids_of(t).is_empty() {
            v["sub_threads"] = tally(kids_of(t));
        }
        list.push(v);
    }
    let mut out = json!({ "threads": list, "total": total, "page": page, "pages": pages });
    if !from.trusted {
        out["managers"] = named_managers(hub).await?;
    }
    Ok(out)
}

async fn named_managers(hub: &HubRef) -> Result<Value> {
    let homes = hub.homes().await?;
    let mut managers = hub.db().threads().await?;
    managers
        .retain(|t| homes.contains(&t.project) && t.settled_at.is_none() && t.hidden_at.is_none());
    managers.sort_by_key(|t| t.id);
    let named = managers
        .iter()
        .map(|t| json!({ "id": t.id, "title": t.title }));
    Ok(named.collect())
}
