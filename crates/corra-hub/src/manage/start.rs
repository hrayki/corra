pub mod args;

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::runner::RunnerRequest;
use corra_proto::settings;
use corra_proto::*;
use serde_json::{Value, json};

use crate::hub::rentals::Stage;
use crate::hub::{Approved, Cwd, Fresh, HubRef, Landing, NewThread};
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

async fn named(hub: &HubRef, name: &str) -> Result<MachineId> {
    let m = super::find_machine(hub, name).await?;
    if matches!(hub.landing(Some(m.id)).await?, Landing::Project) {
        bail!(
            "{} is gone, so nothing can run on it; pick a machine that's still there",
            m.name
        );
    }
    Ok(m.id)
}

async fn rented(hub: &HubRef, from: &Project, name: &str) -> Result<ServerId> {
    let (rental, server) = crate::renting::find(hub, from, name).await.map_err(|e| {
        anyhow!("{e:#}. A fresh thread gets its own machine, so leave on out for one in the cloud")
    })?;
    if rental.stage == Stage::Ordered || !server.connected {
        bail!("{} isn't ready yet; you're woken when it is", server.name);
    }
    Ok(server.id)
}

async fn settings_for(
    hub: &HubRef,
    caller: &Thread,
    one: &args::One,
    agent: AgentKind,
) -> Result<(AgentSettings, Vec<settings::Change>)> {
    let (base, carried) = if agent == caller.agent {
        let mut same = caller.settings.clone();
        let harness = HarnessInfo::of(agent);
        let mode = same.permission_mode.as_deref();
        if mode.and_then(|m| harness.mode(m)?.access) == Some(settings::Access::Full) {
            same.permission_mode = Some(harness.default_mode);
        }
        (same, vec![])
    } else {
        let f = hub
            .fit_settings(agent, &caller.settings, caller.agent, None)
            .await?;
        (f.settings, f.changes)
    };
    let carried = carried
        .into_iter()
        .filter(|c| match c {
            settings::Change::Model { .. } => one.model.is_none(),
            settings::Change::Effort { .. } => one.effort.is_none(),
            settings::Change::Mode { .. } => true,
        })
        .collect();
    Ok((
        AgentSettings {
            model: one.model.clone().or(base.model),
            effort: one.effort.clone().or(base.effort),
            ..base
        },
        carried,
    ))
}

struct Placed {
    project: Project,
    on: Option<MachineId>,
    server: Option<ServerId>,
    shares_folder: bool,
    approved: Option<Approved>,
    access: Option<String>,
}

async fn place(hub: &HubRef, caller: &Thread, from: &Project, req: &args::Start) -> Result<Placed> {
    let p = match &req.project {
        Some(name) => super::find_project(hub, name).await?,
        None => from.clone(),
    };
    let fresh = req.workspace == Workspace::Fresh;
    let server = match &req.on {
        Some(name) if fresh => Some(rented(hub, from, name).await?),
        _ => None,
    };
    let on = match &req.on {
        Some(_) if fresh => None,
        Some(name) => Some(named(hub, name).await?),
        None if p.id == caller.project => caller.machine,
        None => None,
    };
    let target = on.or(p.default_machine);
    let mut approved = match req.workspace {
        Workspace::Fresh => Approved {
            machines: vec![],
            new: true,
            at: now_ms(),
            access: None,
        },
        Workspace::Folder | Workspace::Worktree => hub.approve(target, &p).await?,
    };
    approved.access = super::may_start(hub, caller, from, &p, &approved.machines).await?;
    if req.under_me && caller.nested {
        bail!(
            "this thread is nested under another, so it can't nest threads under itself; start them without under_me"
        );
    }
    if req.workspace == Workspace::Worktree && (target.is_none() || target != caller.machine) {
        bail!(
            "a worktree is made from your folder on this machine, so its thread runs here too; leave on out, or pick the folder or fresh workspace"
        );
    }
    Ok(Placed {
        shares_folder: target == caller.machine && p.id == caller.project,
        project: p,
        on,
        server,
        access: approved.access.clone(),
        approved: (!from.trusted).then_some(approved),
    })
}

async fn arrange_wake(hub: &HubRef, caller: &Thread, wake: Wake, ready: &[Thread]) -> Result<()> {
    match wake {
        Wake::Each => {
            for t in ready {
                hub.set_follower(t.id, Some(caller.id)).await;
            }
        }
        Wake::All => {
            let waited = hub
                .wait_on(caller.id, ready.iter().map(|t| t.id).collect())
                .await;
            if let Err(e) = waited {
                for t in ready {
                    if let Err(gone) = hub.delete_with_nested(t).await {
                        tracing::warn!(thread = %t.id, "couldn't remove a thread that didn't start: {gone:#}");
                    }
                }
                return Err(e);
            }
        }
        Wake::Never => {}
    }
    Ok(())
}

struct StartBatch<'a> {
    project: &'a Project,
    req: &'a args::Start,
    on: Option<MachineId>,
    server: Option<ServerId>,
    shares_folder: bool,
    locked: bool,
    access: Option<&'a str>,
    started_in: String,
}

pub async fn run(hub: &HubRef, caller: &Thread, from: &Project, input: &Value) -> Result<Value> {
    let req = args::start(input)?;
    let placed = place(hub, caller, from, &req).await?;
    let p = &placed.project;
    let locked = req.workspace == Workspace::Fresh;
    let batch = StartBatch {
        project: p,
        req: &req,
        on: placed.on,
        server: placed.server,
        shares_folder: placed.shares_folder,
        locked,
        access: placed.access.as_deref(),
        started_in: hub
            .db()
            .latest_turn(caller.id)
            .await?
            .unwrap_or_else(|| new_id().to_string()),
    };
    let (out, ready) = if locked {
        hub.providers()
            .with_temporary_lock(|| async {
                if placed.server.is_none() {
                    hub.providers()
                        .ensure_temporary_room(hub, p, req.threads.len())
                        .await?;
                }
                start_many(hub, caller, &batch).await
            })
            .await?
    } else {
        start_many(hub, caller, &batch).await?
    };
    if ready.is_empty() {
        let why: Vec<&str> = out.iter().filter_map(|t| t["error"].as_str()).collect();
        bail!("{}", why.join("; "));
    }
    let threads: Vec<Thread> = ready.iter().map(|(t, _)| t.clone()).collect();
    arrange_wake(hub, caller, req.wake, &threads).await?;
    if let Some(request) = &placed.access
        && !hub.access_holds(request).await?
    {
        for t in &threads {
            hub.delete_with_nested(t).await?;
        }
        bail!("this thread's access to that computer has just ended");
    }
    for (t, input) in ready {
        hub.start_thread(&t, input, placed.approved.clone()).await?;
    }
    Ok(json!({
        "threads": out,
        "wake": req.wake.as_str(),
        "under_me": req.under_me,
        "workspace": req.workspace.as_str(),
    }))
}

async fn start_many(
    hub: &HubRef,
    caller: &Thread,
    batch: &StartBatch<'_>,
) -> Result<(Vec<Value>, Vec<(Thread, Vec<InputPart>)>)> {
    let mut out = vec![];
    let mut ready = vec![];
    for one in &batch.req.threads {
        match start_one(hub, caller, batch, one).await {
            Ok((t, input, adjusted)) => {
                let mut started = json!({
                    "thread": t.id,
                    "title": t.title,
                    "agent": t.agent,
                    "project": batch.project.name,
                    "folder": t.cwd,
                    "branch": t.worktree.as_ref().map(|w| &w.branch),
                    "fresh": batch.req.workspace == Workspace::Fresh,
                    "permission_mode": t.settings.permission_mode,
                });
                if !adjusted.is_empty() {
                    started["adjusted"] = json!(adjusted);
                }
                out.push(started);
                ready.push((t, input));
            }
            Err(e) => out.push(json!({ "prompt": brief(&one.prompt), "error": format!("{e:#}") })),
        }
    }
    Ok((out, ready))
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
    batch: &StartBatch<'_>,
    one: &args::One,
) -> Result<(Thread, Vec<InputPart>, Vec<String>)> {
    let agent = one.agent.unwrap_or(caller.agent);
    let (mut settings, mut carried) = settings_for(hub, caller, one, agent).await?;
    if batch.access.is_some() {
        let harness = HarnessInfo::of(agent);
        let Some(mode) = harness.asking_mode() else {
            bail!(
                "{} has no mode that asks first, so you can't start it on a computer the user only lent; pick another agent",
                harness.name
            );
        };
        settings.permission_mode = Some(mode.to_string());
        carried.retain(|c| !matches!(c, settings::Change::Mode { .. }));
    }
    let mut n = NewThread {
        settings,
        carried,
        started_by: Some(caller.id),
        started_in: Some(batch.started_in.clone()),
        nested: batch.req.under_me,
        ..NewThread::new(batch.project.id, agent)
    };
    match batch.req.workspace {
        Workspace::Fresh => {
            n.fresh = Some(Fresh {
                max_hours: batch.req.max_hours,
                server: batch.server,
            })
        }
        Workspace::Folder => {
            n.machine = batch.on;
            if batch.access.is_some() {
                n.cwd = Cwd::Picked(format!("{VISITS_DIR}/{}", n.id));
            } else if batch.shares_folder {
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
    let caller_project = hub.project_of(caller).await?;
    let input = super::sender::parts(caller, &caller_project, &one.prompt)?;
    let made = n.worktree.clone().zip(n.machine);
    let unlisted = match &one.model {
        Some(model) => hub.unlisted_model(agent, model).await,
        None => None,
    };
    match hub.add_thread_with(n, &input, batch.locked).await {
        Ok((t, mut adjusted)) => {
            if let Some(request) = batch.access
                && let Err(e) = hub.note_started_under(t.id, request).await
            {
                hub.delete_with_nested(&t).await?;
                return Err(e);
            }
            adjusted.extend(unlisted);
            Ok((t, input, adjusted))
        }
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
