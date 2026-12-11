pub mod args;

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::runner::RunnerRequest;
use corra_proto::*;
use serde_json::{Value, json};

use crate::hub::{Cwd, Fresh, HubRef, NewThread};
use args::{Wake, Workspace};

fn short(id: ThreadId) -> String {
    let id = id.simple().to_string();
    id[id.len() - 8..].to_string()
}

async fn ask_runner(
    hub: &HubRef,
    machine: MachineId,
    body: RunnerRequest,
    secs: u64,
) -> Result<Value> {
    hub.runner_request_timeout(machine, body, Duration::from_secs(secs))
        .await
}

fn settings_for(caller: &Thread, one: &args::One, agent: AgentKind) -> AgentSettings {
    let base = crate::tools::child_settings(caller, agent);
    AgentSettings {
        model: one.model.clone().or(base.model),
        effort: one.effort.clone().or(base.effort),
        ..base
    }
}

pub async fn run(hub: &HubRef, caller: &Thread, from: &Project, input: &Value) -> Result<Value> {
    let req = args::start(input)?;
    let p = match &req.project {
        Some(name) => super::find_project(hub, name).await?,
        None => from.clone(),
    };
    let on = match &req.on {
        Some(name) => Some(super::find_machine(hub, name).await?.id),
        None if p.id == caller.project => caller.machine,
        None => None,
    };
    let lands_on = match (req.workspace, on) {
        (Workspace::Fresh, _) => None,
        (_, Some(m)) => Some(m),
        (_, None) => hub.project_machine(&p).await?,
    };
    super::may_start(hub, caller, from, &p, lands_on).await?;
    if req.under_me && caller.nested {
        bail!(
            "this thread is nested under another, so it can't nest threads under itself; start them without under_me"
        );
    }
    if req.workspace == Workspace::Worktree && (lands_on.is_none() || lands_on != caller.machine) {
        bail!(
            "a worktree is made from your folder on this machine, so its thread runs here too; leave on out, or pick the folder or fresh workspace"
        );
    }
    let shares_folder = lands_on == caller.machine && p.id == caller.project;
    let mut out = vec![];
    let mut ready = vec![];
    for one in &req.threads {
        match start_one(hub, caller, &p, &req, on, shares_folder, one).await {
            Ok((t, input)) => {
                out.push(json!({
                    "thread": t.id,
                    "title": t.title,
                    "agent": t.agent,
                    "project": p.name,
                    "folder": t.cwd,
                    "branch": t.worktree.as_ref().map(|w| &w.branch),
                    "fresh": req.workspace == Workspace::Fresh,
                }));
                ready.push((t, input));
            }
            Err(e) => out.push(json!({ "prompt": brief(&one.prompt), "error": format!("{e:#}") })),
        }
    }
    if ready.is_empty() {
        let why: Vec<&str> = out.iter().filter_map(|t| t["error"].as_str()).collect();
        bail!("{}", why.join("; "));
    }
    match req.wake {
        Wake::Each => {
            for (t, _) in &ready {
                hub.set_follower(t.id, Some(caller.id)).await;
            }
        }
        Wake::All => {
            hub.wait_on(caller.id, ready.iter().map(|(t, _)| t.id).collect())
                .await?
        }
        Wake::Never => {}
    }
    for (t, input) in ready {
        hub.start_thread(&t, input);
    }
    Ok(json!({
        "threads": out,
        "wake": req.wake.as_str(),
        "under_me": req.under_me,
        "workspace": req.workspace.as_str(),
    }))
}

fn brief(prompt: &str) -> String {
    let mut s: String = prompt.chars().take(60).collect();
    if prompt.chars().count() > 60 {
        s.push('…');
    }
    s
}

async fn start_one(
    hub: &HubRef,
    caller: &Thread,
    p: &Project,
    req: &args::Start,
    on: Option<MachineId>,
    shares_folder: bool,
    one: &args::One,
) -> Result<(Thread, Vec<InputPart>)> {
    let agent = one.agent.unwrap_or(caller.agent);
    let mut n = NewThread {
        settings: settings_for(caller, one, agent),
        started_by: Some(caller.id),
        nested: req.under_me,
        ..NewThread::new(p.id, agent)
    };
    match req.workspace {
        Workspace::Fresh => {
            n.fresh = Some(Fresh {
                max_hours: req.max_hours,
            })
        }
        Workspace::Folder => {
            n.machine = on;
            if shares_folder {
                n.cwd = Cwd::Picked(caller.cwd.clone());
            }
        }
        Workspace::Worktree => {
            let m = caller
                .machine
                .ok_or_else(|| anyhow!("this thread has no machine to make a worktree on"))?;
            let branch = format!("corra/{}", short(n.id));
            let made = ask_runner(
                hub,
                m,
                RunnerRequest::WorktreeAdd {
                    cwd: caller.cwd.clone(),
                    name: short(n.id),
                    branch: branch.clone(),
                },
                120,
            )
            .await?;
            let path = made["path"]
                .as_str()
                .ok_or_else(|| anyhow!("the runner made the worktree but didn't say where"))?
                .to_string();
            n.machine = Some(m);
            n.cwd = Cwd::Picked(path.clone());
            n.worktree = Some(Worktree { path, branch });
        }
    }
    let input = vec![InputPart::Text {
        text: one.prompt.clone(),
    }];
    let made = n.worktree.clone().zip(n.machine);
    match hub.add_thread(n, &input).await {
        Ok(t) => Ok((t, input)),
        Err(e) => {
            if let Some((w, m)) = made
                && let Err(gone) = hub.remove_worktree(m, &caller.cwd, &w, true).await
            {
                tracing::warn!(
                    "couldn't remove the worktree of a thread that didn't start: {gone:#}"
                );
            }
            Err(e)
        }
    }
}

pub async fn work_of(hub: &HubRef, caller: &Thread, t: &Thread) -> Option<Value> {
    if t.started_by != Some(caller.id) {
        return None;
    }
    let fresh = match t.machine {
        Some(m) => hub.is_ephemeral(m).await,
        None => false,
    };
    if t.worktree.is_none() && !fresh {
        return None;
    }
    Some(match t.machine {
        None => json!({ "unavailable": "it has no machine yet" }),
        Some(m) if !hub.runner_connected(m) => {
            json!({ "unavailable": "its machine isn't running" })
        }
        Some(m) => {
            match ask_runner(
                hub,
                m,
                RunnerRequest::WorkSummary { cwd: t.cwd.clone() },
                30,
            )
            .await
            {
                Ok(repos) => json!({ "repos": repos }),
                Err(e) => json!({ "unavailable": format!("{e:#}") }),
            }
        }
    })
}
