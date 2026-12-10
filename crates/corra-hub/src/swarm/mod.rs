pub mod args;
pub mod wake;

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};

use crate::hub::{Cwd, Hub, HubRef};
use wake::{Change, Outcome, Wake, WakeUp};

pub const WORKTREES: &str = "~/.corra/worktrees";
const SUMMARY_CHARS: usize = 2000;
const BRIEF_CHARS: usize = 600;

#[derive(Debug, Clone, PartialEq)]
pub struct Worker {
    pub thread: ThreadId,
    pub info: SwarmWorker,
    pub batch: String,
    pub wake: Wake,
    pub outcome: Option<Outcome>,
    pub error: Option<String>,
    pub summary: Option<String>,
}

pub struct Stepped {
    pub step: wake::Step,
    pub coordinator: ThreadId,
    pub batch: Vec<Worker>,
}

pub fn short_id() -> String {
    let id = new_id().simple().to_string();
    id[id.len() - 8..].to_string()
}

fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut s: String = text.chars().take(max).collect();
    s.push('…');
    s
}

fn brief(text: &str) -> String {
    clip(
        &text.split_whitespace().collect::<Vec<_>>().join(" "),
        BRIEF_CHARS,
    )
}

fn ended(outcome: Option<Outcome>, error: Option<&str>) -> String {
    match (outcome, error) {
        (Some(Outcome::Done), _) => "finished its turn".into(),
        (Some(Outcome::Stopped), _) => "was stopped mid-turn".into(),
        (Some(Outcome::Failed), Some(e)) => format!("stopped with an error: {e}"),
        (Some(Outcome::Failed), None) => "stopped with an error".into(),
        (None, _) => "is still working".into(),
    }
}

fn name(w: &Worker) -> String {
    format!("Swarm worker \"{}\" ({})", w.info.role, w.thread)
}

pub fn message(wake: WakeUp, worker: ThreadId, batch: &[Worker]) -> Option<String> {
    let w = batch.iter().find(|w| w.thread == worker)?;
    let text = match wake {
        WakeUp::Finished => {
            let mut text = format!(
                "[corra] {} {}.",
                name(w),
                ended(w.outcome, w.error.as_deref())
            );
            if let Some(last) = w.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                text.push_str("\n\nIts last message:\n\n");
                text.push_str(&clip(last, SUMMARY_CHARS));
            }
            text
        }
        WakeUp::Waiting => format!(
            "[corra] {} is waiting for the user to answer it in the app.",
            name(w)
        ),
        WakeUp::FailedEarly => format!(
            "[corra] {} {}. The rest of its batch is still working; you'll hear once when it ends.",
            name(w),
            ended(w.outcome, w.error.as_deref())
        ),
        WakeUp::BatchDone => {
            let mut text = format!(
                "[corra] All {} workers in the batch have ended:\n",
                batch.len()
            );
            for b in batch {
                text.push_str(&format!(
                    "\n- \"{}\" ({}) {}.",
                    b.info.role,
                    b.thread,
                    ended(b.outcome, b.error.as_deref())
                ));
                if let Some(s) = b.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                    text.push_str(&format!(" Its last message: {}", brief(s)));
                }
            }
            text.push_str("\n\nUse swarm.read for a worker's whole reply and its changes.");
            text
        }
    };
    Some(text)
}

fn change_of(event: &Event) -> Option<Change> {
    match event {
        Event::TurnStarted { .. } => Some(Change::Started),
        Event::Request { .. } => Some(Change::Waiting),
        Event::TurnCompleted { outcome, .. } => Some(Change::Finished(match outcome {
            TurnOutcome::Completed => Outcome::Done,
            TurnOutcome::Interrupted => Outcome::Stopped,
            TurnOutcome::Failed => Outcome::Failed,
        })),
        _ => None,
    }
}

fn hubs_own_turn(hub: &Hub, thread: ThreadId, event: &Event) -> bool {
    match event {
        Event::TurnStarted { input, .. } => {
            matches!(&input[..], [InputPart::Text { text }] if text == crate::schedule::COMPACT)
                && crate::schedule::is_quiet_turn(hub, thread)
        }
        Event::TurnCompleted { .. } => crate::schedule::is_quiet_turn(hub, thread),
        _ => false,
    }
}

pub async fn on_event(hub: &Hub, thread: ThreadId, event: &Event) {
    let Some(change) = change_of(event) else {
        return;
    };
    if hubs_own_turn(hub, thread, event) {
        return;
    }
    let (error, summary) = match event {
        Event::TurnCompleted { turn, error, .. } => (
            error.clone(),
            hub.db()
                .events_tail(thread, 200)
                .await
                .ok()
                .and_then(|tail| crate::follow::last_message(&tail, turn)),
        ),
        _ => (None, None),
    };
    apply(
        hub,
        thread,
        change,
        error.as_deref(),
        summary.as_deref(),
        true,
    )
    .await;
}

pub async fn on_failure(hub: &Hub, thread: ThreadId, what: &str) {
    apply(hub, thread, Change::Started, None, None, false).await;
    apply(
        hub,
        thread,
        Change::Finished(Outcome::Failed),
        Some(what),
        None,
        true,
    )
    .await;
}

async fn apply(
    hub: &Hub,
    thread: ThreadId,
    change: Change,
    error: Option<&str>,
    summary: Option<&str>,
    tell: bool,
) {
    let stepped = hub
        .db()
        .swarm_step(
            thread,
            move |batch| wake::step(batch, thread, change),
            error,
            summary,
        )
        .await;
    let s = match stepped {
        Ok(Some(s)) => s,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!(%thread, "couldn't update the swarm: {e:#}");
            return;
        }
    };
    if tell
        && let Some(w) = s.step.wake
        && let Some(text) = message(w, thread, &s.batch)
    {
        hub.say_to(thread, s.coordinator, text).await;
    }
}

async fn ask_runner(
    hub: &HubRef,
    machine: MachineId,
    body: RunnerRequest,
    secs: u64,
) -> Result<Value> {
    match hub
        .runner_request_timeout(machine, body, Duration::from_secs(secs))
        .await
    {
        Err(e) if e.to_string().contains("did not answer in time") => bail!(
            "the machine's runner didn't answer; if it's older than swarms it updates when the machine next wakes from sleep"
        ),
        r => r,
    }
}

pub async fn run(
    hub: &HubRef,
    coordinator: &Thread,
    project: &Project,
    action: &str,
    input: &Value,
) -> Result<Value> {
    match action {
        "swarm.spawn" => spawn(hub, coordinator, project, args::spawn(input)?).await,
        "swarm.status" => status(hub, coordinator).await,
        "swarm.send" => {
            let w = find(hub, coordinator, &args::required(input, "worker")?).await?;
            let message = args::required(input, "message")?;
            hub.send(
                w.thread,
                vec![InputPart::Text { text: message }],
                None,
                input["queue"].as_bool().unwrap_or(false),
            )
            .await?;
            Ok(json!({ "sent_to": w.info.role, "thread": w.thread }))
        }
        "swarm.read" => {
            let w = find(hub, coordinator, &args::required(input, "worker")?).await?;
            let last = input["last"].as_u64().unwrap_or(2).clamp(1, 20) as usize;
            read(hub, project, &w, last).await
        }
        "swarm.stop" => {
            let swarm = open(hub, coordinator).await?;
            let targets = match args::optional(input, "worker")? {
                Some(key) => vec![find(hub, coordinator, &key).await?],
                None => hub.db().workers(&swarm).await?,
            };
            let mut stopped = vec![];
            for w in targets {
                if stop(hub, &w).await? {
                    stopped.push(w.info.role);
                }
            }
            Ok(json!({ "stopped": stopped }))
        }
        "swarm.finish" => finish(hub, coordinator, args::finish(input)?).await,
        _ => bail!("unknown tool {action}"),
    }
}

async fn open(hub: &HubRef, coordinator: &Thread) -> Result<String> {
    hub.db()
        .open_swarm(coordinator.id)
        .await?
        .ok_or_else(|| anyhow!("this thread has no open swarm; start one with swarm.spawn"))
}

async fn find(hub: &HubRef, coordinator: &Thread, key: &str) -> Result<Worker> {
    let workers = hub.db().workers(&open(hub, coordinator).await?).await?;
    let key = key.trim();
    if let Some(w) = workers.iter().find(|w| w.info.role == key) {
        return Ok(w.clone());
    }
    let mut threads: Vec<Thread> = Vec::with_capacity(workers.len());
    for w in &workers {
        if let Ok(Some(t)) = hub.db().thread(w.thread).await {
            threads.push(t);
        }
    }
    let t = crate::follow::pick(&threads, key).map_err(|e| {
        let roles: Vec<&str> = workers.iter().map(|w| w.info.role.as_str()).collect();
        anyhow!("{e}; this swarm's workers are {}", roles.join(", "))
    })?;
    let id = t.id;
    workers
        .into_iter()
        .find(|w| w.thread == id)
        .ok_or_else(|| anyhow!("no worker has that thread"))
}

fn running(t: &Thread) -> bool {
    matches!(
        t.status,
        ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
    )
}

async fn stop(hub: &HubRef, w: &Worker) -> Result<bool> {
    let Some(t) = hub.db().thread(w.thread).await? else {
        return Ok(false);
    };
    if !running(&t) {
        return Ok(false);
    }
    let id = w.thread;
    hub.db()
        .swarm_step(
            id,
            move |batch| wake::step(batch, id, Change::Finished(Outcome::Stopped)),
            None,
            None,
        )
        .await?;
    if t.machine.is_some_and(|m| hub.runner_connected(m)) {
        hub.interrupt(id).await?;
    }
    Ok(true)
}

async fn worker_json(hub: &HubRef, w: &Worker) -> Value {
    let t = hub.db().thread(w.thread).await.ok().flatten();
    json!({
        "thread": w.thread,
        "role": w.info.role,
        "agent": t.as_ref().map(|t| t.agent),
        "model": t.as_ref().and_then(|t| t.settings.model.clone()),
        "effort": t.as_ref().and_then(|t| t.settings.effort.clone()),
        "workspace": w.info.workspace,
        "branch": w.info.branch,
        "worktree": w.info.worktree,
        "status": t.as_ref().map(|t| t.status),
        "outcome": w.outcome.map(|o| o.as_str()),
        "error": w.error,
        "summary": w.summary.as_deref().map(brief),
    })
}

async fn status(hub: &HubRef, coordinator: &Thread) -> Result<Value> {
    let swarm = open(hub, coordinator).await?;
    let mut workers: Vec<Value> = Vec::new();
    for w in hub.db().workers(&swarm).await? {
        workers.push(worker_json(hub, &w).await);
    }
    Ok(json!({ "swarm": swarm, "workers": workers }))
}

fn worker_settings(
    coordinator: &Thread,
    agent: AgentKind,
    model: Option<String>,
    effort: Option<String>,
) -> AgentSettings {
    let mut s = crate::tools::child_settings(coordinator, agent);
    if model.is_some() {
        s.model = model;
    }
    if effort.is_some() {
        s.effort = effort;
    }
    s
}

async fn spawn(
    hub: &HubRef,
    coordinator: &Thread,
    project: &Project,
    req: args::Spawn,
) -> Result<Value> {
    if hub.db().worker(coordinator.id).await?.is_some() {
        bail!("a swarm worker can't start a swarm of its own; tell your coordinator what you need");
    }
    let swarm = hub
        .db()
        .open_or_start_swarm(coordinator.id, &short_id(), now_ms())
        .await?;
    let taken = hub.db().workers(&swarm).await?;
    if let Some(w) = req
        .workers
        .iter()
        .find(|w| taken.iter().any(|t| t.info.role == w.role))
    {
        bail!(
            "this swarm already has a worker called {}; pick another role",
            w.role
        );
    }
    let batch = short_id();
    let mut out = vec![];
    let mut ready = vec![];
    for spec in req.workers {
        let role = spec.role.clone();
        match spawn_one(hub, coordinator, project, &swarm, &batch, req.wake, spec).await {
            Ok((w, t, input)) => {
                out.push(worker_json(hub, &w).await);
                ready.push((t, input));
            }
            Err(e) => out.push(json!({ "role": role, "error": format!("{e:#}") })),
        }
    }
    for (t, input) in ready {
        hub.start_thread(&t, input);
    }
    Ok(json!({ "swarm": swarm, "wake": req.wake.as_str(), "workers": out }))
}

async fn spawn_one(
    hub: &HubRef,
    coordinator: &Thread,
    project: &Project,
    swarm: &str,
    batch: &str,
    wake: Wake,
    spec: args::WorkerSpec,
) -> Result<(Worker, Thread, Vec<InputPart>)> {
    let agent = spec.agent.unwrap_or(coordinator.agent);
    let (machine, cwd, branch, worktree) = match spec.workspace {
        Workspace::Worktree => {
            let m = coordinator
                .machine
                .ok_or_else(|| anyhow!("this thread has no machine to make a worktree on"))?;
            let dest = format!("{WORKTREES}/{swarm}/{}", spec.role);
            let branch = format!("swarm/{swarm}/{}", spec.role);
            ask_runner(
                hub,
                m,
                RunnerRequest::WorktreeAdd {
                    cwd: coordinator.cwd.clone(),
                    dest: dest.clone(),
                    branch: branch.clone(),
                },
                120,
            )
            .await?;
            (Some(m), Cwd::Picked(dest.clone()), Some(branch), Some(dest))
        }
        Workspace::Inherit => (
            coordinator.machine,
            Cwd::Picked(coordinator.cwd.clone()),
            None,
            None,
        ),
        Workspace::Fresh => (None, Cwd::Project, None, None),
    };
    let input = vec![InputPart::Text {
        text: spec.prompt.clone(),
    }];
    let added = hub
        .add_thread(
            project.id,
            agent,
            machine,
            cwd,
            worker_settings(coordinator, agent, spec.model, spec.effort),
            &input,
            spec.workspace == Workspace::Fresh,
            None,
        )
        .await;
    let t = match added {
        Ok(t) => t,
        Err(e) => {
            if let (Some(m), Some(dest), Some(branch)) = (machine, &worktree, &branch) {
                let _ = ask_runner(
                    hub,
                    m,
                    RunnerRequest::WorktreeRemove {
                        cwd: coordinator.cwd.clone(),
                        dest: dest.clone(),
                        branch: branch.clone(),
                        delete_branch: true,
                        force: true,
                    },
                    60,
                )
                .await;
            }
            return Err(e);
        }
    };
    let w = Worker {
        thread: t.id,
        info: SwarmWorker {
            swarm: swarm.to_string(),
            role: spec.role,
            workspace: spec.workspace,
            branch,
            worktree,
            finished: false,
        },
        batch: batch.to_string(),
        wake,
        outcome: None,
        error: None,
        summary: None,
    };
    hub.db().insert_worker(&w, now_ms()).await?;
    hub.mark_started_by(t.id, coordinator.id).await;
    Ok((w, t, input))
}

async fn read(hub: &HubRef, project: &Project, w: &Worker, last: usize) -> Result<Value> {
    let mut v =
        crate::manage::read_thread(hub, &w.thread.to_string(), last, Some(project.id)).await?;
    v["role"] = json!(w.info.role);
    v["workspace"] = json!(w.info.workspace);
    v["branch"] = json!(w.info.branch);
    v["worktree"] = json!(w.info.worktree);
    v["outcome"] = json!(w.outcome.map(|o| o.as_str()));
    v["error"] = json!(w.error);
    let t = hub.db().thread(w.thread).await?;
    let place = match (w.info.workspace, &w.info.worktree) {
        (Workspace::Inherit, _) => Err("it shares your working tree".to_string()),
        (Workspace::Worktree, None) => Err(format!(
            "its worktree was removed; its commits are on {}",
            w.info.branch.as_deref().unwrap_or("its branch")
        )),
        (Workspace::Worktree, Some(dir)) => Ok(dir.clone()),
        (Workspace::Fresh, _) => t
            .as_ref()
            .map(|t| t.cwd.clone())
            .ok_or_else(|| "its thread is gone".to_string()),
    };
    let machine = t.as_ref().and_then(|t| t.machine);
    let work = match (place, machine) {
        (Err(why), _) => json!({ "unavailable": why }),
        (Ok(_), None) => json!({ "unavailable": "it has no machine yet" }),
        (Ok(_), Some(m)) if !hub.runner_connected(m) => {
            json!({ "unavailable": "its machine isn't running" })
        }
        (Ok(cwd), Some(m)) => {
            match ask_runner(hub, m, RunnerRequest::WorkSummary { cwd }, 30).await {
                Ok(repos) => json!({ "repos": repos }),
                Err(e) => json!({ "unavailable": format!("{e:#}") }),
            }
        }
    };
    v["work"] = work;
    Ok(v)
}

pub async fn delete_workers(hub: &HubRef, coordinator: &Thread) -> Result<()> {
    let mut workers: Vec<(Worker, Thread)> = Vec::new();
    for w in hub.db().workers_of(coordinator.id).await? {
        if let Ok(Some(t)) = hub.db().thread(w.thread).await {
            workers.push((w, t));
        }
    }
    let removals = workers.iter().map(|(w, t)| async move {
        hub.stop_live(t);
        let (Some(dest), Some(branch)) = (&w.info.worktree, &w.info.branch) else {
            return;
        };
        let Some(machine) = t
            .machine
            .or(coordinator.machine)
            .filter(|m| hub.runner_connected(*m))
        else {
            return;
        };
        let removed = ask_runner(
            hub,
            machine,
            RunnerRequest::WorktreeRemove {
                cwd: coordinator.cwd.clone(),
                dest: dest.clone(),
                branch: branch.clone(),
                delete_branch: false,
                force: false,
            },
            30,
        )
        .await;
        if let Err(e) = removed {
            tracing::info!(worker = %t.id, "kept a deleted worker's worktree: {e:#}");
        }
    });
    futures_util::future::join_all(removals).await;
    for (_, t) in &workers {
        hub.discard_thread(t).await?;
    }
    Ok(())
}

async fn finish(hub: &HubRef, coordinator: &Thread, f: args::Finish) -> Result<Value> {
    let swarm = open(hub, coordinator).await?;
    let workers = hub.db().workers(&swarm).await?;
    let mut stopped = vec![];
    for w in &workers {
        if stop(hub, w).await? {
            stopped.push(w.info.role.clone());
        }
    }
    let mut removed = vec![];
    let mut kept = vec![];
    if f.remove_worktrees {
        for w in &workers {
            let (Some(dest), Some(branch)) = (&w.info.worktree, &w.info.branch) else {
                continue;
            };
            let machine = hub
                .db()
                .thread(w.thread)
                .await?
                .and_then(|t| t.machine)
                .or(coordinator.machine)
                .ok_or_else(|| anyhow!("{} has no machine", w.info.role))?;
            let _ = hub.send_runner_pub(machine, HubMsg::Stop { thread: w.thread });
            let r = ask_runner(
                hub,
                machine,
                RunnerRequest::WorktreeRemove {
                    cwd: coordinator.cwd.clone(),
                    dest: dest.clone(),
                    branch: branch.clone(),
                    delete_branch: f.delete_branches,
                    force: f.force,
                },
                60,
            )
            .await;
            match r {
                Ok(r) if r["kept"].as_array().is_none_or(|k| k.is_empty()) => {
                    let branch = (!f.delete_branches).then_some(branch.as_str());
                    hub.db().set_worker_place(w.thread, branch, None).await?;
                    if let Some(t) = hub.db().thread(w.thread).await? {
                        hub.publish_thread(&t);
                    }
                    removed.push(json!({ "role": w.info.role, "branch": branch }));
                }
                Ok(r) => {
                    kept.push(json!({ "role": w.info.role, "worktree": dest, "why": r["kept"] }))
                }
                Err(e) => kept.push(
                    json!({ "role": w.info.role, "worktree": dest, "why": format!("{e:#}") }),
                ),
            }
        }
    }
    if !kept.is_empty() {
        return Ok(json!({
            "finished": false,
            "stopped": stopped,
            "removed": removed,
            "kept": kept,
            "next": "Commit or discard the work in the kept worktrees, or call swarm.finish again with force to throw it away.",
        }));
    }
    hub.db().finish_swarm(&swarm, now_ms()).await?;
    for w in &workers {
        hub.change_thread(
            w.thread,
            crate::hub::ThreadChange {
                settled: Some(true),
                ..Default::default()
            },
        )
        .await?;
    }
    Ok(json!({
        "finished": true,
        "swarm": swarm,
        "stopped": stopped,
        "removed": removed,
    }))
}
