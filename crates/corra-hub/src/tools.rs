use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};

use crate::hub::{Approval, CallRef, Hub, HubRef, Waiter};

const ASK_UNLESS_MAIN_ALLOWED: &[&str] = &["github.pr.merge"];

const TOOL_ACTIONS: &[&str] = &[
    "threads.list",
    "threads.read",
    "threads.start",
    "threads.send",
    "threads.stop",
    "threads.follow",
    "threads.settle",
    "swarm.spawn",
    "swarm.status",
    "swarm.send",
    "swarm.read",
    "swarm.stop",
    "swarm.finish",
    "reminders.set",
    "reminders.list",
    "reminders.cancel",
    "secret.request",
    "files.download",
    "github.pr.list",
    "github.pr.view",
    "github.pr.create",
    "github.pr.update",
    "github.pr.comment",
    "github.pr.merge",
    "github.checks",
    "github.run.logs",
    "github.run.rerun",
    "github.issue.list",
    "github.issue.view",
    "github.issue.create",
    "github.issue.comment",
    "github.repo.create",
];

fn tool(action: &str, description: &str, props: Value, required: &[&str]) -> ToolDef {
    ToolDef {
        action: action.into(),
        description: description.into(),
        input_schema: json!({ "type": "object", "properties": props, "required": required }),
    }
}

const REPO: &str = "Repository as owner/name or just name. Optional when the project has one repo.";

fn all_defs() -> Vec<ToolDef> {
    let repo = json!({ "type": "string", "description": REPO });
    let number = json!({ "type": "integer", "description": "The pull request or issue number." });
    let thread = json!({ "type": "string", "description": "A thread's id from threads.list, or the last characters of it." });
    let worker = json!({ "type": "string", "description": "The worker's role, or its thread id." });
    vec![
        tool(
            "threads.list",
            "List this project's threads: id, title, agent, status, and model settings.",
            json!({
                "status": { "type": "string", "enum": ["idle", "starting", "running", "waiting", "error"] }
            }),
            &[],
        ),
        tool(
            "threads.read",
            "Read the end of a thread in this project: its settings, what was asked, what the agent answered, and which tools it ran.",
            json!({
                "thread": thread,
                "last": { "type": "integer", "description": "How many turns to read. Defaults to 3." }
            }),
            &["thread"],
        ),
        tool(
            "threads.start",
            "Start a new thread in this project with its own agent working on a prompt. Returns the new thread's id. You follow the new thread unless follow is false.",
            json!({
                "prompt": { "type": "string", "description": "The task for the new agent." },
                "agent": { "type": "string", "enum": crate::manage::agent_names(), "description": "Which agent runs the new thread. Defaults to this thread's agent." },
                "model": { "type": "string", "description": "Optional model id." },
                "effort": { "type": "string", "enum": ["low", "medium", "high", "xhigh", "max"], "description": "Optional effort." },
                "follow": { "type": "boolean", "description": "False to start it without following it." },
                "fresh": { "type": "boolean", "description": "True to run this thread on a fresh temporary cloud machine with this project's repos and setup. Deleted automatically when the thread is settled, trashed, or its time limit expires." },
                "max_hours": { "type": "integer", "description": "Time limit in hours for a fresh machine (1 to 24, default 4). Ignored unless fresh is true." }
            }),
            &["prompt"],
        ),
        tool(
            "threads.send",
            "Send a message to a thread in this project. If it's mid-turn, it reads the message at its next step; set queue to hold the message until that turn ends.",
            json!({
                "thread": thread,
                "message": { "type": "string" },
                "queue": { "type": "boolean", "description": "True to hold the message until the agent's turn ends." }
            }),
            &["thread", "message"],
        ),
        tool(
            "threads.stop",
            "Stop a thread's agent mid-turn in this project.",
            json!({ "thread": thread }),
            &["thread"],
        ),
        tool(
            "threads.follow",
            "Follow a thread in this project, or stop following it. While you follow a thread you get a message when it finishes a turn, stops with an error or waits on the user.",
            json!({
                "thread": thread,
                "follow": { "type": "boolean", "description": "False to stop following. Defaults to true." }
            }),
            &["thread"],
        ),
        tool(
            "threads.settle",
            "Settle a thread in this project, or reopen it. Settling moves it under Settled, stops following it, and deletes its fresh machine if it has one.",
            json!({
                "thread": thread,
                "settled": { "type": "boolean", "description": "False to reopen a settled thread. Defaults to true." }
            }),
            &["thread"],
        ),
        tool(
            "swarm.spawn",
            "Start worker threads in this project that work on parts of your task in parallel while you coordinate them. Each worker gets a role and a prompt and, by default, its own git worktree on the branch swarm/<swarm>/<role>, made from the last commit of each repo in your folder, so your uncommitted changes aren't in it. With wake batch, the default for several workers, you get one message when every worker in this call has ended, or earlier if one stops with an error; with each, a message from every worker as it ends. Returns the swarm id and each worker's thread.",
            json!({
                "workers": {
                    "type": "array",
                    "description": "The workers to start, 1 to 12.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "role": { "type": "string", "description": "A short name for the worker, unique in the swarm: lowercase letters, digits and '-', like api or review-1." },
                            "prompt": { "type": "string", "description": "The worker's task. It doesn't see this conversation, so say everything it needs, including whether to commit." },
                            "agent": { "type": "string", "enum": crate::manage::agent_names(), "description": "Which agent runs it. Defaults to this thread's agent." },
                            "model": { "type": "string", "description": "Optional model id." },
                            "effort": { "type": "string", "enum": ["low", "medium", "high", "xhigh", "max"], "description": "Optional effort." },
                            "workspace": { "type": "string", "enum": ["worktree", "inherit"], "description": "worktree, the default, for its own git worktree and branch; inherit to share your folder, for read-only work like reviews and research." },
                            "fresh": { "type": "boolean", "description": "True to run it on a fresh temporary cloud machine with this project's repos and setup instead. The machine is deleted when the swarm finishes or after 4 hours." }
                        },
                        "required": ["role", "prompt"]
                    }
                },
                "wake": { "type": "string", "enum": ["batch", "each"], "description": "batch to hear once when every worker in this call has ended, or early if one stops with an error; each to hear from every worker as it ends or waits for the user. Defaults to batch for several workers." }
            }),
            &["workers"],
        ),
        tool(
            "swarm.status",
            "Show this thread's swarm: each worker's thread, role, agent and model, branch and worktree, live status, and how its last turn ended, with the start of its last message or its error.",
            json!({}),
            &[],
        ),
        tool(
            "swarm.send",
            "Send a follow-up message to one of your swarm's workers. If it's mid-turn, it reads the message at its next step; set queue to hold the message until that turn ends. You hear from it when its turn ends.",
            json!({
                "worker": worker,
                "message": { "type": "string" },
                "queue": { "type": "boolean", "description": "True to hold the message until the worker's turn ends." }
            }),
            &["worker", "message"],
        ),
        tool(
            "swarm.read",
            "Read one of your swarm's workers: its recent turns, how its last turn ended, and its changes, meaning the commits on its branch and the files changed since it started.",
            json!({
                "worker": worker,
                "last": { "type": "integer", "description": "How many turns to read. Defaults to 2." }
            }),
            &["worker"],
        ),
        tool(
            "swarm.stop",
            "Stop one of your swarm's workers mid-turn, or all of them. Stopping a worker doesn't send you a message.",
            json!({
                "worker": { "type": "string", "description": "The worker's role or thread id. Leave it out to stop every worker." }
            }),
            &[],
        ),
        tool(
            "swarm.finish",
            "Close this thread's swarm: stop its workers, settle their threads, delete their fresh machines and remove their worktrees. Committed work stays on each worker's branch. A worktree with uncommitted changes is kept and the swarm stays open, unless force is true.",
            json!({
                "remove_worktrees": { "type": "boolean", "description": "False to leave the worktrees on disk. Defaults to true." },
                "delete_branches": { "type": "boolean", "description": "True to delete the workers' branches too, losing commits that weren't pushed or merged." },
                "force": { "type": "boolean", "description": "True to remove worktrees even when they have uncommitted changes, throwing those changes away." }
            }),
            &[],
        ),
        tool(
            "reminders.set",
            "Schedule a one-shot reminder that wakes this thread after a delay or at a given time, so the machine can sleep in between.",
            json!({
                "in_minutes": { "type": "number", "description": "Minutes from now to fire (mutually exclusive with at)." },
                "at": { "type": "string", "description": "RFC 3339 timestamp when the reminder should fire, like 2026-12-06T15:30:00Z (mutually exclusive with in_minutes)." },
                "message": { "type": "string", "description": "What to remind yourself when the thread wakes." }
            }),
            &["message"],
        ),
        tool(
            "reminders.list",
            "List pending reminders for this thread.",
            json!({}),
            &[],
        ),
        tool(
            "reminders.cancel",
            "Cancel a pending reminder by its id.",
            json!({
                "id": { "type": "string", "description": "The reminder id from reminders.set or reminders.list." }
            }),
            &["id"],
        ),
        tool(
            "secret.request",
            "Ask the user for a secret only they have, like an API key or a password, instead of asking in the chat. They type it into a card in this thread, and it's written to a file on this machine that only you can read; the value never appears in the conversation. Returns the file's path: use it from a command without printing it, like --token \"$(cat PATH)\". The file is deleted after a day.",
            json!({
                "name": { "type": "string", "description": "A short name for it, like STRIPE_TEST_KEY: letters, digits, '_', '-' and '.'." },
                "why": { "type": "string", "description": "One line the user sees on the card: what the secret is and what you'll do with it." }
            }),
            &["name", "why"],
        ),
        tool(
            "files.download",
            "Share a file or folder from this machine as a download button in the thread.",
            json!({
                "path": { "type": "string", "description": "Path to the file or folder on this machine." },
                "label": { "type": "string", "description": "Optional short label shown on the download card." }
            }),
            &["path"],
        ),
        tool(
            "github.pr.list",
            "List pull requests in one of the project's GitHub repos.",
            json!({ "repo": repo, "state": { "type": "string", "enum": ["open", "closed", "all"] } }),
            &[],
        ),
        tool(
            "github.pr.view",
            "Show a pull request: description, state, mergeability, checks, reviews and comments.",
            json!({ "repo": repo, "number": number }),
            &["number"],
        ),
        tool(
            "github.pr.create",
            "Open a pull request from a branch you pushed. Push the branch with git first.",
            json!({
                "repo": repo,
                "head": { "type": "string", "description": "The branch with your changes." },
                "base": { "type": "string", "description": "The branch to merge into. Defaults to the repo's default branch." },
                "title": { "type": "string" },
                "body": { "type": "string", "description": "Markdown description." },
                "draft": { "type": "boolean" }
            }),
            &["head", "title"],
        ),
        tool(
            "github.pr.update",
            "Change a pull request's title, description, base branch, or close it (state: closed).",
            json!({
                "repo": repo, "number": number,
                "title": { "type": "string" }, "body": { "type": "string" },
                "base": { "type": "string" }, "state": { "type": "string", "enum": ["open", "closed"] }
            }),
            &["number"],
        ),
        tool(
            "github.pr.comment",
            "Comment on a pull request.",
            json!({ "repo": repo, "number": number, "body": { "type": "string" } }),
            &["number", "body"],
        ),
        tool(
            "github.pr.merge",
            "Merge a pull request. This is the only way to change the default branch.",
            json!({
                "repo": repo, "number": number,
                "method": { "type": "string", "enum": ["squash", "merge", "rebase"], "description": "Defaults to squash." },
                "title": { "type": "string", "description": "Optional commit title." }
            }),
            &["number"],
        ),
        tool(
            "github.checks",
            "Show the CI check runs for a branch, tag or commit, with how many are failing or pending.",
            json!({ "repo": repo, "ref": { "type": "string" } }),
            &["ref"],
        ),
        tool(
            "github.run.logs",
            "Read the end of the logs of a GitHub Actions run's failed jobs. Get run_id from github.checks.",
            json!({
                "repo": repo,
                "run_id": { "type": "integer" },
                "all": { "type": "boolean", "description": "Include jobs that didn't fail." }
            }),
            &["run_id"],
        ),
        tool(
            "github.run.rerun",
            "Re-run a GitHub Actions workflow run. Get run_id from github.checks.",
            json!({
                "repo": repo,
                "run_id": { "type": "integer" },
                "failed_only": { "type": "boolean", "description": "False to re-run all jobs in the run. Defaults to true (failed jobs only)." }
            }),
            &["run_id"],
        ),
        tool(
            "github.issue.list",
            "List issues in one of the project's GitHub repos.",
            json!({ "repo": repo, "state": { "type": "string", "enum": ["open", "closed", "all"] } }),
            &[],
        ),
        tool(
            "github.issue.view",
            "Show an issue and its comments.",
            json!({ "repo": repo, "number": number }),
            &["number"],
        ),
        tool(
            "github.issue.create",
            "Open an issue.",
            json!({ "repo": repo, "title": { "type": "string" }, "body": { "type": "string" } }),
            &["title"],
        ),
        tool(
            "github.issue.comment",
            "Comment on an issue.",
            json!({ "repo": repo, "number": number, "body": { "type": "string" } }),
            &["number", "body"],
        ),
        tool(
            "github.repo.create",
            "Create a GitHub repo and add it to this project, so you can push to it right away. While the machine is awake, the empty repo is cloned into the project folder; the answer says where.",
            json!({
                "name": { "type": "string", "description": "The repo's name: letters, digits, '-', '_' and '.'." },
                "org": { "type": "string", "description": "An organization to create it in. Defaults to the account the hub's GitHub key belongs to." },
                "description": { "type": "string", "description": "One line shown on GitHub." },
                "private": { "type": "boolean", "description": "False for a public repo. Defaults to true." }
            }),
            &["name"],
        ),
    ]
}

pub async fn defs_for(hub: &HubRef, project: &Project) -> Vec<ToolDef> {
    let mut defs: Vec<ToolDef> = all_defs();
    if project.trusted {
        let manage = crate::manage::defs(hub).await;
        defs.retain(|d| !manage.iter().any(|m| m.action == d.action));
        defs.extend(manage);
    }
    defs
}

pub async fn defs_for_async(hub: &HubRef, project: &Project) -> Vec<ToolDef> {
    let mut defs = defs_for(hub, project).await;
    defs.extend(hub.exa_tools().await);
    defs
}

pub fn asks(action: &str) -> bool {
    ASK_UNLESS_MAIN_ALLOWED.contains(&action)
}

pub async fn call(
    hub: &HubRef,
    machine: MachineId,
    thread: ThreadId,
    turn: &str,
    action: &str,
    input: Value,
) -> Result<Value> {
    call_routed(hub, machine, None, thread, turn, action, input).await
}

pub async fn call_routed(
    hub: &HubRef,
    machine: MachineId,
    route: Option<&CallRef>,
    thread: ThreadId,
    turn: &str,
    action: &str,
    input: Value,
) -> Result<Value> {
    let t = hub
        .db()
        .thread(thread)
        .await?
        .ok_or_else(|| anyhow!("no such thread"))?;
    let p = hub
        .db()
        .project(t.project)
        .await?
        .ok_or_else(|| anyhow!("no such project"))?;
    if crate::manage::is_manage(action) && p.trusted {
        return crate::manage::run(hub, &t, action, input).await;
    }
    if let Some(exa_tool) = action.strip_prefix("exa.") {
        return hub.exa_call(exa_tool, input).await;
    }
    if !TOOL_ACTIONS.contains(&action) {
        bail!("unknown tool {action}");
    }
    if action == "secret.request" {
        return secret_request(hub, machine, route, thread, turn, &input).await;
    }
    if action == "files.download" {
        return share_download(hub, machine, &t, turn, &input).await;
    }
    let mut input = input;
    if let Some(obj) = input.as_object_mut() {
        obj.remove("sha");
    }
    if asks(action) && !p.allow_main && !p.trusted {
        let shown = crate::github::merge_request(hub, &p, &input).await?;
        for k in ["repo", "sha", "method"] {
            input[k] = shown[k].clone();
        }
        allowed(
            hub.ask_with(thread, turn, action, &shown, input.clone(), route)
                .await?,
        )?;
    }
    run(hub, &t, &p, action, input).await
}

fn allowed(answer: RequestResponse) -> Result<()> {
    match answer {
        RequestResponse::Allow { .. } => Ok(()),
        RequestResponse::Deny { message } => bail!(
            "{}",
            message.unwrap_or_else(|| "The user declined this.".into())
        ),
        _ => bail!("The request was cancelled."),
    }
}

pub async fn resume(hub: &HubRef, a: Approval, waiter: Waiter) -> Result<Value> {
    let dropped = || anyhow!("the request was dropped");
    match waiter {
        Waiter::Secret(rx) => {
            let machine = a.machine.ok_or_else(|| anyhow!("thread has no machine"))?;
            let name = a.input["name"].as_str().unwrap_or_default();
            store_secret(hub, machine, name, rx.await.map_err(|_| dropped())?).await
        }
        Waiter::Answer(rx) => {
            if !asks(&a.action) {
                bail!("unknown tool {}", a.action);
            }
            allowed(rx.await.map_err(|_| dropped())?)?;
            let t = hub
                .db()
                .thread(a.thread)
                .await?
                .ok_or_else(|| anyhow!("no such thread"))?;
            let p = hub
                .db()
                .project(t.project)
                .await?
                .ok_or_else(|| anyhow!("no such project"))?;
            run(hub, &t, &p, &a.action, a.input).await
        }
    }
}

pub fn secret_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

async fn secret_request(
    hub: &HubRef,
    machine: MachineId,
    route: Option<&CallRef>,
    thread: ThreadId,
    turn: &str,
    input: &Value,
) -> Result<Value> {
    let name = input["name"].as_str().unwrap_or_default().trim();
    let why = input["why"].as_str().unwrap_or_default().trim();
    if !secret_name(name) {
        bail!("name is required, and may use letters, digits, '_', '-' and '.'");
    }
    if why.is_empty() {
        bail!("why is required: say what the secret is and what you'll do with it");
    }
    let value = hub.ask_secret_with(thread, turn, name, why, route).await?;
    store_secret(hub, machine, name, value).await
}

fn resolve_path(cwd: &str, path: &str) -> String {
    if path.starts_with('/') || path.starts_with('~') {
        path.to_string()
    } else if path.is_empty() || path == "." {
        cwd.to_string()
    } else {
        format!("{}/{}", cwd.trim_end_matches('/'), path)
    }
}

async fn share_download(
    hub: &HubRef,
    machine: MachineId,
    t: &Thread,
    turn: &str,
    input: &Value,
) -> Result<Value> {
    let raw = input["path"].as_str().unwrap_or_default().trim();
    if raw.is_empty() {
        bail!("path is required");
    }
    let label = input["label"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let full = resolve_path(&t.cwd, raw);
    let info = hub
        .runner_request_timeout(
            machine,
            corra_proto::runner::RunnerRequest::StatFile { path: full },
            std::time::Duration::from_secs(15),
        )
        .await?;
    let path = info["path"]
        .as_str()
        .ok_or_else(|| anyhow!("runner didn't return a path"))?
        .to_string();
    let name = info["name"].as_str().unwrap_or("download").to_string();
    let dir = info["dir"].as_bool().unwrap_or(false);
    let size = info["size"].as_u64();
    let turn_id = if turn.is_empty() {
        hub.db().open_turn(t.id).await?.unwrap_or_default()
    } else {
        turn.to_string()
    };
    hub.append(
        t.id,
        None,
        now_ms(),
        Event::ItemCompleted {
            turn: turn_id,
            item: Item {
                id: format!("dl:{}", new_id()),
                parent: None,
                body: ItemBody::Download {
                    path: path.clone(),
                    name: name.clone(),
                    dir,
                    size,
                    label: label.clone(),
                },
            },
        },
    )
    .await?;
    Ok(json!({
        "shared": true,
        "path": path,
        "name": name,
        "dir": dir,
        "size": size,
    }))
}

async fn store_secret(
    hub: &HubRef,
    machine: MachineId,
    name: &str,
    value: Option<String>,
) -> Result<Value> {
    let Some(value) = value else {
        bail!("The user declined to give {name}.");
    };
    let v = hub
        .runner_request_timeout(
            machine,
            corra_proto::runner::RunnerRequest::Secret {
                name: name.to_string(),
                value,
            },
            std::time::Duration::from_secs(15),
        )
        .await?;
    Ok(json!({ "file": v["path"] }))
}

async fn run(hub: &HubRef, t: &Thread, p: &Project, action: &str, input: Value) -> Result<Value> {
    let req_str = |key: &str| -> Result<String> {
        input[key]
            .as_str()
            .map(String::from)
            .ok_or_else(|| anyhow!("{key} is required"))
    };
    match action {
        "threads.list" => {
            let want_status = input["status"].as_str();
            let shown: Vec<Thread> = hub
                .db()
                .threads()
                .await?
                .into_iter()
                .filter(|x| x.project == p.id && x.hidden_at.is_none())
                .filter(|x| want_status.is_none_or(|s| x.status.as_str() == s))
                .collect();
            let mut list: Vec<Value> = Vec::with_capacity(shown.len());
            for x in shown {
                let following = hub.follower(x.id).await == Some(t.id);
                list.push(json!({
                    "id": x.id,
                    "title": x.title,
                    "agent": x.agent,
                    "status": x.status,
                    "model": x.settings.model,
                    "effort": x.settings.effort,
                    "permission_mode": x.settings.permission_mode,
                    "updated_at": x.updated_at,
                    "this_thread": x.id == t.id,
                    "following": following,
                }));
            }
            Ok(json!(list))
        }
        "threads.read" => {
            let last = input["last"].as_u64().unwrap_or(3) as usize;
            crate::manage::read_thread(hub, &req_str("thread")?, last, Some(p.id)).await
        }
        "threads.start" => {
            let target_agent = crate::manage::agent_named(input["agent"].as_str(), t.agent)?;
            let prompt = req_str("prompt")?;
            let follow = input["follow"].as_bool().unwrap_or(true);
            let fresh = input["fresh"].as_bool().unwrap_or(false);
            let max_hours = input["max_hours"].as_u64().map(|n| n as u32);
            let mut settings = child_settings(t, target_agent);
            if let Some(m) = input["model"].as_str() {
                settings.model = Some(m.to_string());
            }
            if let Some(e) = input["effort"].as_str() {
                settings.effort = Some(e.to_string());
            }
            let n = hub
                .create_thread_with_options(
                    p.id,
                    target_agent,
                    if fresh { None } else { t.machine },
                    settings,
                    vec![InputPart::Text { text: prompt }],
                    fresh,
                    max_hours,
                )
                .await?;
            hub.mark_started_by(n.id, t.id).await;
            if follow {
                hub.set_follower(n.id, Some(t.id)).await;
            }
            Ok(json!({
                "thread": n.id,
                "title": n.title,
                "agent": target_agent,
                "following": follow,
                "fresh": fresh,
            }))
        }
        "threads.send" => {
            crate::manage::send_thread(
                hub,
                t,
                &req_str("thread")?,
                req_str("message")?,
                input["queue"].as_bool().unwrap_or(false),
                Some(p.id),
            )
            .await
        }
        "threads.stop" => crate::manage::stop_thread(hub, t, &req_str("thread")?, Some(p.id)).await,
        "threads.follow" => {
            crate::manage::follow_thread(
                hub,
                t,
                &req_str("thread")?,
                input["follow"].as_bool().unwrap_or(true),
                Some(p.id),
            )
            .await
        }
        "threads.settle" => {
            crate::manage::settle_thread(
                hub,
                t,
                &req_str("thread")?,
                input["settled"].as_bool().unwrap_or(true),
                Some(p.id),
            )
            .await
        }
        "reminders.set" => crate::reminders::set_from_input(hub, t.id, &input).await,
        "reminders.list" => Ok(serde_json::to_value(
            crate::reminders::list(hub, t.id).await?,
        )?),
        "reminders.cancel" => {
            let id = req_str("id")?;
            let cancelled = crate::reminders::cancel(hub, t.id, &id).await?;
            if !cancelled {
                bail!("no pending reminder {id}");
            }
            Ok(json!({ "cancelled": true, "id": id }))
        }
        "github.repo.create" => crate::github::create_repo(hub, p, &input).await,
        a if a.starts_with("swarm.") => crate::swarm::run(hub, t, p, a, &input).await,
        a if a.starts_with("github.") => crate::github::run(hub, p, a, &input).await,
        _ => bail!("unknown tool {action}"),
    }
}

pub fn child_settings(parent: &Thread, agent: AgentKind) -> AgentSettings {
    if agent == parent.agent {
        parent.settings.clone()
    } else {
        AgentSettings {
            model: None,
            effort: parent.settings.effort.clone(),
            permission_mode: parent.settings.permission_mode.clone(),
        }
    }
}

pub async fn info(hub: &Hub) -> Vec<ToolInfo> {
    let mut saved: std::collections::HashSet<String> = hub
        .secrets()
        .names()
        .await
        .unwrap_or_default()
        .into_iter()
        .collect();
    if crate::github_auth::current(hub).await.is_some() {
        saved.insert(crate::github_auth::PAT.to_string());
    } else {
        saved.remove(crate::github_auth::PAT);
    }
    let has = |k: &str| saved.contains(k);
    let tool = |name: &str, label: &str, about: &str, needs: &[&str], host: Option<&str>| {
        let missing: Vec<&str> = needs.iter().copied().filter(|k| !has(k)).collect();
        ToolInfo {
            name: name.into(),
            label: label.into(),
            about: about.into(),
            needs: needs.iter().map(|s| s.to_string()).collect(),
            host: host.map(String::from),
            ready: missing.is_empty(),
            missing: (!missing.is_empty()).then(|| format!("Needs a {label} key")),
        }
    };
    vec![
        tool(
            "github",
            "GitHub",
            "Clone, push, create repos, and work with pull requests, issues and checks. The hub holds the key.",
            &["github.token"],
            None,
        ),
        tool(
            "exa",
            "Exa",
            "Web search, page fetching and research via Exa MCP. The hub holds the key.",
            &[crate::exa::SECRET_NAME],
            None,
        ),
        tool(
            "threads",
            "Other threads",
            "List, read, start, message, stop, follow and settle threads in this project.",
            &[],
            None,
        ),
        tool(
            "swarm",
            "Swarms",
            "Start worker threads in their own git worktrees or on fresh machines, follow them, and hear back once a batch ends.",
            &[],
            None,
        ),
        tool(
            "reminders",
            "Reminders",
            "Schedule one-shot wakeups for a thread so cloud machines can sleep in between.",
            &[],
            None,
        ),
        tool(
            "manage",
            "Managing corra",
            "Create and change projects, read and message any thread, and manage machines and keys. Only full-access projects get it.",
            &[],
            None,
        ),
    ]
}
