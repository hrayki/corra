use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};

use crate::github::Repos;
use crate::hub::{Approval, CallRef, HubRef, Waiter};

const ASK_UNLESS_MAIN_ALLOWED: &str = "github.pr.merge";

const TOOL_ACTIONS: &[&str] = &[
    "threads.list",
    "threads.read",
    "threads.search",
    "threads.start",
    "threads.send",
    "threads.stop",
    "threads.follow",
    "threads.change",
    "reminders.set",
    "reminders.list",
    "reminders.cancel",
    "secret.request",
    "files.download",
    "files.show",
    "files.list",
    "files.fetch",
    "usage.limits",
    "github.list",
    "github.view",
    "github.comment",
    "github.pr.create",
    "github.pr.update",
    "github.pr.merge",
    "github.checks",
    "github.run.logs",
    "github.run.rerun",
    "github.issue.create",
    "github.issue.update",
    "github.repo.create",
];

fn tool(action: &str, description: &str, props: Value, required: &[&str]) -> ToolDef {
    ToolDef {
        action: action.into(),
        description: description.into(),
        input_schema: json!({ "type": "object", "properties": props, "required": required }),
    }
}

const REPO: &str = "owner/name, or name. Optional when the project has one repo.";

fn all_defs(trusted: bool) -> Vec<ToolDef> {
    let repo = json!({ "type": "string", "description": REPO });
    let number = json!({ "type": "integer", "description": "The pull request or issue number." });
    let limit = json!({ "type": "integer", "description": "Defaults to 30, at most 100." });
    let thread = json!({ "type": "string", "description": "A thread's id, or its last 6 or more characters." });
    let mut agent_or_all = crate::manage::agent_names();
    agent_or_all.push("all");
    vec![
        tool(
            "threads.list",
            "List threads in every project, latest activity first. Sub-threads are counted in sub_threads of the thread that started them; started_by lists them. repo is where a thread brought in from a computer was working.",
            json!({
                "project": { "type": "string", "description": "Only this project's threads." },
                "started_by": { "type": "string", "description": "Only the threads this one started, sub-threads included: a thread's id, or me. Open and settled, unless settled says." },
                "status": { "type": "string", "enum": ["idle", "starting", "running", "waiting", "error"], "description": "The thread's own, or one of its sub-threads'." },
                "settled": { "type": "boolean", "description": "True for settled threads instead of open ones." },
                "limit": { "type": "integer", "description": "Threads a page, 1 to 200. Defaults to 30." },
                "page": { "type": "integer", "description": "Which page, from 1." }
            }),
            &[],
        ),
        tool(
            "threads.read",
            "Read one turn of a thread: what was asked, how it ended and its final message in full. With page, also the whole prompt and its steps: messages, the ones sent to it meanwhile, and tool calls without output. One that's running or failed shows its last steps. /compact turns don't count.",
            json!({
                "thread": thread,
                "turn": { "type": "integer", "description": "Which turn, counting back: 1, the default, is the latest." },
                "final": { "type": "boolean", "description": "True for only the turn's final message, in full. Without turn, the latest finished turn's." },
                "page": { "type": "integer", "description": "Which page of 40 steps, counting back: 1 is the last. A completed turn's steps come only with a page." }
            }),
            &["thread"],
        ),
        tool(
            "threads.search",
            "Search what was said in every thread, open, settled or in the trash: the user's messages and the agents' replies, not tool output. Word order, word endings and small typos don't matter. Lists the best threads with their two closest messages, one line each; open one with threads.read, giving the id and turn shown. To learn what the user wants or decided, ask for said_by user. After your conversation was compacted, search thread me for what it lost.",
            json!({
                "query": { "type": "string", "description": "A few words you'd expect in the messages." },
                "said_by": { "type": "string", "enum": ["user", "agent", "another thread"], "description": "Only what the user wrote, what agents replied, or what another thread's agent sent." },
                "thread": { "type": "string", "description": "Search one thread, for up to 20 matches: its id, or its last 6 or more characters, or me for this one." },
                "project": { "type": "string", "description": "Only this project's threads." },
                "since": { "type": "string", "description": "Only messages from this date or time on, like 2026-12-06 or 2026-12-06T15:30:00Z." },
                "until": { "type": "string", "description": "Only messages up to this date, that day included, or before this time." },
                "page": { "type": "integer", "description": "Which page of 10 threads, from 1." }
            }),
            &["query"],
        ),
        tool(
            "threads.start",
            &format!(
                "Start a thread, or several in parallel, each with an agent working on a prompt, {}. It shows in the user's sidebar, or nested under this thread with under_me. Returns their ids.",
                if trusted {
                    "in any project"
                } else {
                    "in any project but a manager one"
                }
            ),
            json!({
                "prompt": { "type": "string", "description": "The task. The new agent doesn't see this conversation, so say everything it needs, including whether to commit." },
                "threads": {
                    "type": "array",
                    "description": "Instead of prompt: 1 to 12 threads, each with its own prompt and optional agent, model and effort; the other fields apply to all.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "prompt": { "type": "string" },
                            "agent": { "type": "string" },
                            "model": { "type": "string" },
                            "effort": { "type": "string" }
                        },
                        "required": ["prompt"]
                    }
                },
                "project": { "type": "string", "description": "The project's name. Defaults to this thread's project." },
                "agent": { "type": "string", "enum": crate::manage::agent_names(), "description": "Which agent runs the new thread. Defaults to this thread's agent." },
                "on": { "type": "string", "description": "A machine's name. Defaults to this machine in this project, else the project's usual machine. With workspace fresh, a rented server's name." },
                "model": { "type": "string" },
                "effort": { "type": "string", "enum": corra_proto::settings::EFFORTS },
                "workspace": { "type": "string", "enum": ["folder", "worktree", "fresh"], "description": "folder (default): your folder on this machine in this project, else the project's folder. worktree: a git worktree of each repo in your folder on a new branch from the last commit, or from its upstream when your branch is only behind it, on this machine. fresh: a temporary cloud machine, deleted when the thread is settled or its time limit ends; with on, its own machine on that rented server." },
                "max_hours": { "type": "integer", "description": "A fresh machine's time limit, 1 to 24. Defaults to 4, or on a rented server to that server's end." },
                "under_me": { "type": "boolean", "description": "True to nest the new threads under this thread, collapsed." },
                "wake": { "type": "string", "enum": ["each", "all", "never"], "description": "each (default for one): hear from each whenever it ends a turn, fails or waits on the user. all (default for several): hear once when all have ended, or early on an error. never." }
            }),
            &[],
        ),
        tool(
            "threads.send",
            "Send a message to a thread. Mid-turn, its agent reads it at its next step.",
            json!({
                "thread": thread,
                "message": { "type": "string" },
                "queue": { "type": "boolean", "description": "True only for work that must not start before its current turn ends. Results, answers and corrections go without it." }
            }),
            &["thread", "message"],
        ),
        tool(
            "threads.stop",
            "Stop a thread's turn.",
            json!({ "thread": thread }),
            &["thread"],
        ),
        tool(
            "threads.follow",
            "Follow a thread, or stop: you get a message when it ends a turn, fails or waits on the user. A thread has one follower; following it takes it over, and the one before is told.",
            json!({
                "thread": thread,
                "follow": { "type": "boolean", "description": "False to stop, which also ends a wake asked for when starting it." }
            }),
            &["thread"],
        ),
        tool(
            "threads.change",
            "Settle, move, rename or pin threads, up to 200 in one call. Settling is for work that's done: it stops following the thread and deletes its fresh machine, or the build folders in its worktree. A moved thread takes its sub-threads along and continues where the new project runs, with the code that was pushed; one that's working can't move.",
            json!({
                "threads": { "type": "array", "items": { "type": "string" }, "description": "Their ids, or the last 6 or more characters of each." },
                "settled": { "type": "boolean", "description": "True to settle, false to reopen." },
                "project": { "type": "string", "description": "The name of the project to move them to." },
                "title": { "type": "string", "description": "A new name, with one thread only." },
                "pinned": { "type": "boolean" }
            }),
            &["threads"],
        ),
        tool(
            "reminders.set",
            "Wake this thread once, after a delay or at a time, so the machine can sleep meanwhile.",
            json!({
                "in_minutes": { "type": "number", "description": "Minutes from now; or give at." },
                "at": { "type": "string", "description": "An RFC 3339 time, like 2026-12-06T15:30:00Z." },
                "message": { "type": "string", "description": "What to tell yourself then, in at most 1,000 characters." }
            }),
            &["message"],
        ),
        tool(
            "reminders.list",
            "List this thread's pending reminders.",
            json!({}),
            &[],
        ),
        tool(
            "reminders.cancel",
            "Cancel a pending reminder.",
            json!({
                "id": { "type": "string" }
            }),
            &["id"],
        ),
        tool(
            "secret.request",
            "Ask the user for a secret, like an API key or password, instead of asking in the chat. They type it into a card; it lands in a file on this machine, deleted after a day, and never in the conversation. Returns the file's path: use it without printing it, like --token \"$(cat PATH)\". env.set can keep it.",
            json!({
                "name": { "type": "string", "description": "Like STRIPE_TEST_KEY: letters, digits, '_', '-' and '.'." },
                "why": { "type": "string", "description": "One line the user sees: what it is and what you'll do with it." }
            }),
            &["name", "why"],
        ),
        tool(
            "files.download",
            "Share a file or folder from this machine as a download button in the thread, for the user to keep. To let them see a picture or a page, use files.show.",
            json!({
                "path": { "type": "string", "description": "A file or folder on this machine." },
                "label": { "type": "string", "description": "A short label for the card." }
            }),
            &["path"],
        ),
        tool(
            "files.show",
            "Show a picture or an HTML page from this machine right in the chat, where the user sees it at once and can open it full screen. Use it when something is easier to see or try than to read: a screenshot, a design, a few versions side by side, a chart, a small tool. A page works: the user can click, type and hover in it. It is one HTML file of up to 8 MB with its styles, scripts and pictures inside (data: URLs), because it can't load anything, open links or reach Corra. It is about 740 px wide in the chat and 340 px on a phone, and as tall as its content up to 640 px; past that it scrolls. <html data-theme> says light or dark. Look at it yourself first. The hub keeps a copy, so after changing the file, show it again.",
            json!({
                "path": { "type": "string", "description": "A PNG, JPEG, GIF, WebP, AVIF, SVG or HTML file on this machine." },
                "title": { "type": "string", "description": "A few words under it, like Checkout, version 2." }
            }),
            &["path"],
        ),
        tool(
            "files.list",
            "List a folder on a thread's machine, which wakes if it sleeps: its first 500 entries and a count of the rest.",
            json!({
                "thread": thread,
                "path": { "type": "string", "description": "Absolute, or inside the thread's folder, the default." }
            }),
            &["thread"],
        ),
        tool(
            "files.fetch",
            "Copy a file, or a folder as a zip, from a thread's machine to this one. Returns its path here; an image also comes back for you to see.",
            json!({
                "thread": thread,
                "path": { "type": "string", "description": "Absolute, or inside the thread's folder." }
            }),
            &["thread", "path"],
        ),
        tool(
            "usage.limits",
            "Read the usage limits of this thread's agent, or every agent's: each window's use, reset time and whether it's hit. Check before heavy work.",
            json!({
                "agent": { "type": "string", "enum": agent_or_all, "description": "Defaults to this thread's agent." }
            }),
            &[],
        ),
        tool(
            "github.list",
            "List pull requests or issues in one of the project's GitHub repos.",
            json!({
                "repo": repo,
                "what": { "type": "string", "enum": ["pulls", "issues"], "description": "Defaults to pulls." },
                "state": { "type": "string", "enum": ["open", "closed", "all"], "description": "Defaults to open." },
                "limit": limit
            }),
            &[],
        ),
        tool(
            "github.view",
            "Show a pull request (description, state, mergeability, checks, reviews and comments) or an issue and its comments.",
            json!({ "repo": repo, "number": number }),
            &["number"],
        ),
        tool(
            "github.comment",
            "Comment on a pull request or an issue.",
            json!({
                "repo": repo, "number": number, "body": { "type": "string" },
                "reply_to": { "type": "integer", "description": "A review comment's id from github.view, to answer it in its place." }
            }),
            &["number", "body"],
        ),
        tool(
            "github.pr.create",
            "Open a pull request from a branch you pushed.",
            json!({
                "repo": repo,
                "head": { "type": "string", "description": "The branch with your changes." },
                "base": { "type": "string", "description": "Defaults to the default branch." },
                "title": { "type": "string" },
                "body": { "type": "string", "description": "Markdown." },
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
            "github.pr.merge",
            "Merge a pull request.",
            json!({
                "repo": repo, "number": number,
                "method": { "type": "string", "enum": ["squash", "merge", "rebase"], "description": "Defaults to squash." },
                "title": { "type": "string", "description": "The commit's title." }
            }),
            &["number"],
        ),
        tool(
            "github.checks",
            "Show the CI check runs of a branch, tag or commit, with how many fail or are pending.",
            json!({
                "repo": repo,
                "ref": { "type": "string" },
                "wake": { "type": "boolean", "description": "True to be woken with the result once every check is done. End your turn meanwhile instead of asking again or waiting in a command, so the machine can sleep." }
            }),
            &["ref"],
        ),
        tool(
            "github.run.logs",
            "Read the log tails of a GitHub Actions run's failed jobs. run_id comes from github.checks.",
            json!({
                "repo": repo,
                "run_id": { "type": "integer" },
                "all": { "type": "boolean", "description": "Include jobs that didn't fail." }
            }),
            &["run_id"],
        ),
        tool(
            "github.run.rerun",
            "Re-run a GitHub Actions run's failed jobs, or all of them.",
            json!({
                "repo": repo,
                "run_id": { "type": "integer" },
                "failed_only": { "type": "boolean", "description": "False to re-run every job." }
            }),
            &["run_id"],
        ),
        tool(
            "github.issue.create",
            "Open an issue.",
            json!({ "repo": repo, "title": { "type": "string" }, "body": { "type": "string" } }),
            &["title"],
        ),
        tool(
            "github.issue.update",
            "Close or reopen an issue, or change its title or text.",
            json!({
                "repo": repo, "number": number,
                "state": { "type": "string", "enum": ["open", "closed"] },
                "reason": { "type": "string", "enum": ["completed", "not_planned"], "description": "Why it's closed." },
                "title": { "type": "string" }, "body": { "type": "string" }
            }),
            &["number"],
        ),
        tool(
            "github.repo.create",
            "Create a GitHub repo and add it to this project, ready to push to. An awake machine clones it into the project folder; the answer says where.",
            json!({
                "name": { "type": "string", "description": "Letters, digits, '-', '_' and '.'." },
                "org": { "type": "string", "description": "Defaults to the hub's GitHub account." },
                "description": { "type": "string" },
                "private": { "type": "boolean", "description": "False for a public repo." }
            }),
            &["name"],
        ),
    ]
}

pub async fn defs_for(hub: &HubRef, project: &Project) -> Vec<ToolDef> {
    let mut defs: Vec<ToolDef> = all_defs(project.trusted);
    if project.trusted {
        defs.extend(crate::manage::defs(hub).await);
    } else {
        defs.push(crate::access::def());
        defs.extend(crate::own::defs());
    }
    defs.extend(crate::renting::defs(hub).await);
    defs.extend(crate::phone::defs(hub));
    defs
}

async fn def_of(hub: &HubRef, project: &Project, action: &str) -> Option<ToolDef> {
    let defs = if crate::phone::is_tool(action) {
        crate::phone::defs(hub)
    } else if crate::renting::is_tool(action) {
        crate::renting::defs(hub).await
    } else if TOOL_ACTIONS.contains(&action) {
        all_defs(project.trusted)
    } else if project.trusted {
        crate::manage::defs(hub).await
    } else {
        let mut own = crate::own::defs();
        own.push(crate::access::def());
        own
    };
    defs.into_iter().find(|d| d.action == action)
}

pub async fn defs_for_async(hub: &HubRef, project: &Project) -> Vec<ToolDef> {
    let mut defs = defs_for(hub, project).await;
    defs.extend(hub.exa_tools().await);
    defs
}

pub fn asks(action: &str) -> bool {
    action == ASK_UNLESS_MAIN_ALLOWED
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
    let p = hub.project_of(&t).await?;
    let input = match def_of(hub, &p, action).await {
        Some(d) => crate::tool_input::check(&d.mcp_name(), &d.input_schema, input)?,
        None => input,
    };
    if crate::phone::is_tool(action) {
        return crate::phone::run(hub, machine, thread, action, input).await;
    }
    if !(TOOL_ACTIONS.contains(&action)
        || action.starts_with("exa.")
        || crate::renting::is_tool(action)
        || p.trusted && crate::manage::is_manage(action)
        || !p.trusted && (action == ACCESS_REQUEST || crate::own::is_tool(action)))
    {
        let now: Vec<String> = defs_for_async(hub, &p)
            .await
            .iter()
            .map(ToolDef::mcp_name)
            .collect();
        bail!(
            "This thread has no tool {}. If it had when this turn began, Corra's tools changed since: its next turn gets the current ones, and reminders.set can start that turn. Its tools now: {}.",
            action.replace('.', "_"),
            now.join(", ")
        );
    }
    if crate::manage::is_manage(action) && p.trusted {
        return crate::manage::run(hub, &t, action, input).await;
    }
    if crate::own::is_tool(action) {
        return crate::own::run(hub, &t, machine, p, action, &input).await;
    }
    if crate::renting::is_tool(action) {
        return crate::renting::run(hub, &t, &p, action, &input).await;
    }
    if action.starts_with("threads.") {
        return crate::manage::run_thread_tool(hub, &t, &p, action, &input).await;
    }
    if matches!(action, "files.list" | "files.fetch") {
        return crate::manage::files::run(hub, &t, &p, machine, action, &input).await;
    }
    if action == "usage.limits" {
        return usage_limits(hub, &t, &input).await;
    }
    if let Some(exa_tool) = action.strip_prefix("exa.") {
        return hub.exa_call_for(thread, t.project, exa_tool, input).await;
    }
    if action == ACCESS_REQUEST {
        return crate::access::request(hub, &t, &p, turn, &input).await;
    }
    if action == "secret.request" {
        return secret_request(hub, machine, route, thread, turn, &input).await;
    }
    if action == "files.download" {
        return share_download(hub, machine, &t, turn, &input).await;
    }
    if action == "files.show" {
        return show(hub, machine, &t, turn, &input).await;
    }
    if asks(action) && !p.trusted {
        return merge(hub, &t, &p, turn, action, input, route).await;
    }
    run(hub, &t, &p, action, input).await
}

pub(crate) async fn repos_of<'a>(hub: &HubRef, t: &Thread, p: &'a Project) -> Result<Repos<'a>> {
    let lent = hub.lent_repos(t.id).await?;
    Ok(Repos::of(
        p,
        lent.into_iter().map(|(repo, _)| repo).collect(),
    ))
}

async fn merge(
    hub: &HubRef,
    t: &Thread,
    p: &Project,
    turn: &str,
    action: &str,
    input: Value,
    route: Option<&CallRef>,
) -> Result<Value> {
    let repos = repos_of(hub, t, p).await?;
    let lent = repos.pick(&input)?.1;
    if lent || !p.allow_main {
        let asked = crate::github::merge_request(hub, &repos, &input).await?;
        let shown = serde_json::to_value(&asked)?;
        let mut kept = shown.clone();
        if lent {
            kept["lent"] = shown["repo"].clone();
        }
        allowed(
            hub.ask_with(t.id, turn, action, &shown, kept, route)
                .await?,
        )?;
        return crate::github::merge_allowed(hub, &repos_of(hub, t, p).await?, &asked).await;
    }
    run(hub, t, p, action, input).await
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
            store_secret(
                hub,
                machine,
                a.thread,
                name,
                rx.await.map_err(|_| dropped())?,
            )
            .await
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
            let p = hub.project_of(&t).await?;
            let repos = repos_of(hub, &t, &p).await?;
            crate::github::merge_allowed(hub, &repos, &serde_json::from_value(a.input)?).await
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
    store_secret(hub, machine, thread, name, value).await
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
    let full = crate::hub::browse::resolve(&t.cwd, raw);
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

const PAGE_BYTES: u64 = 8 << 20;
const PICTURE_BYTES: u64 = 16 << 20;

async fn show(
    hub: &HubRef,
    machine: MachineId,
    t: &Thread,
    turn: &str,
    input: &Value,
) -> Result<Value> {
    use base64::Engine;
    let raw = input["path"].as_str().unwrap_or_default().trim();
    if raw.is_empty() {
        bail!("path is required");
    }
    let lower = raw.to_ascii_lowercase();
    let (media_type, most) = match crate::files::image_mime(raw) {
        Some(mime) => (mime, PICTURE_BYTES),
        None if lower.ends_with(".html") || lower.ends_with(".htm") => ("text/html", PAGE_BYTES),
        None => bail!("only a picture or an HTML page can be shown; use files.download for {raw}"),
    };
    let path = crate::hub::browse::resolve(&t.cwd, raw);
    let read = hub
        .runner_request_timeout(
            machine,
            corra_proto::runner::RunnerRequest::ReadFile {
                path: path.clone(),
                max_bytes: most,
            },
            std::time::Duration::from_secs(60),
        )
        .await?;
    if read["truncated"] == true {
        bail!("{raw} is over {} MB, the most Corra shows", most >> 20);
    }
    let bytes = match (read["base64"].as_str(), read["text"].as_str()) {
        (Some(b64), _) => base64::engine::general_purpose::STANDARD.decode(b64)?,
        (None, Some(text)) => text.as_bytes().to_vec(),
        (None, None) => bail!("couldn't read {raw}"),
    };
    if bytes.is_empty() {
        bail!("{raw} is empty");
    }
    if media_type == "text/html" && std::str::from_utf8(&bytes).is_err() {
        bail!("{raw} isn't UTF-8 text");
    }
    let turn_id = if turn.is_empty() {
        hub.db().open_turn(t.id).await?.unwrap_or_default()
    } else {
        turn.to_string()
    };
    let size = bytes.len() as u64;
    let sha256 = hub.put_blob(bytes).await?;
    let name = path.rsplit('/').next().unwrap_or(raw).to_string();
    let title = input["title"].as_str().map(str::trim);
    let item = Item {
        id: format!("shown:{}", new_id()),
        parent: None,
        body: ItemBody::Shown {
            file: Box::new(corra_proto::images::ImageRef {
                media_type: media_type.into(),
                sha256,
                size,
                name: Some(name),
                width: None,
                height: None,
                path: Some(path),
                thumb: None,
            }),
            title: title.filter(|s| !s.is_empty()).map(String::from),
        },
    };
    let done = Event::ItemCompleted {
        turn: turn_id,
        item,
    };
    hub.append(t.id, None, now_ms(), done).await?;
    Ok(json!({ "shown": true }))
}

async fn store_secret(
    hub: &HubRef,
    machine: MachineId,
    thread: ThreadId,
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
                thread,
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
        "reminders.set" => crate::reminders::set_from_input(hub, t.id, &input).await,
        "reminders.list" => Ok(json!(
            crate::reminders::list(hub, t.id)
                .await?
                .iter()
                .map(crate::reminders::Reminder::told)
                .collect::<Vec<_>>()
        )),
        "reminders.cancel" => {
            let id = req_str("id")?;
            let cancelled = crate::reminders::cancel(hub, t.id, &id).await?;
            if !cancelled {
                bail!("no pending reminder {id}");
            }
            Ok(json!({ "cancelled": true, "id": id }))
        }
        "github.checks" if input["wake"].as_bool().unwrap_or(false) => {
            let repos = repos_of(hub, t, p).await?;
            let gh = crate::github::Gh::new(hub, &repos, &input).await?;
            crate::ci::wake_when_done(hub, t.id, &gh, &req_str("ref")?).await
        }
        "github.repo.create" => crate::github::create_repo(hub, p, &input).await,
        a if a.starts_with("github.") => {
            crate::github::run(hub, &repos_of(hub, t, p).await?, a, &input).await
        }
        _ => bail!("unknown tool {action}"),
    }
}

async fn usage_limits(hub: &HubRef, t: &Thread, input: &Value) -> Result<Value> {
    let agents = match input["agent"].as_str() {
        Some("all") => AgentKind::ALL.to_vec(),
        name => vec![crate::manage::agent_named(name, t.agent)?],
    };
    let now = now_ms();
    let mut out = vec![];
    for agent in agents {
        let Some(u) = crate::usage::load_for(hub, t, agent, now).await else {
            out.push(json!({ "agent": agent, "windows": [], "note": "Corra has no reading of its limits" }));
            continue;
        };
        let windows: Vec<Value> = u
            .windows
            .iter()
            .map(|w| {
                let mut v = json!({ "window": w.label });
                if let Some(pct) = w.used_pct {
                    v["used_pct"] = json!((pct * 10.0).round() / 10.0);
                }
                if let Some(at) = w.resets_at {
                    v["resets"] = json!(crate::manage::when(at));
                }
                if w.blocked {
                    v["hit"] = json!(true);
                }
                if let Some(d) = &w.detail {
                    v["detail"] = json!(d);
                }
                v
            })
            .collect();
        out.push(json!({ "agent": agent, "read": crate::manage::when(u.updated_at), "windows": windows }));
    }
    Ok(json!(out))
}
