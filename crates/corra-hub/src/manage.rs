use anyhow::{Result, anyhow, bail};
use corra_proto::app::SettingChange;
use corra_proto::*;
use serde_json::{Value, json};

use crate::hub::HubRef;

pub fn agent_names() -> Vec<&'static str> {
    AgentKind::ALL.iter().map(AgentKind::as_str).collect()
}

pub fn agent_named(name: Option<&str>, default: AgentKind) -> Result<AgentKind> {
    match name {
        None => Ok(default),
        Some(n) => AgentKind::parse(n).ok_or_else(|| {
            anyhow!(
                "unknown agent {n}; choose one of {}",
                agent_names().join(", ")
            )
        }),
    }
}

fn tool(action: &str, description: &str, props: Value, required: &[&str]) -> ToolDef {
    ToolDef {
        action: action.into(),
        description: description.into(),
        input_schema: json!({ "type": "object", "properties": props, "required": required }),
    }
}

fn kinds_line(providers: &[ProviderInfo]) -> String {
    let each: Vec<String> = providers
        .iter()
        .filter(|p| !p.kinds.is_empty())
        .map(|p| {
            let kinds: Vec<String> = p.kinds.iter().map(|k| k.name.clone()).collect();
            format!("{} has {}", p.name, kinds.join(" and "))
        })
        .collect();
    format!(
        "The kind of machine its provider makes: {}. Defaults to the first.",
        each.join("; ")
    )
}

fn size_line(providers: &[ProviderInfo]) -> String {
    let list = |xs: &[u32]| {
        xs.iter()
            .map(|x| x.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut out = "Cores x GB of memory, like 4x8.".to_string();
    for p in providers {
        if let Some(l) = p.kinds.iter().find_map(|k| k.limits.as_ref()) {
            out.push_str(&format!(
                " On {}, a ceiling: CPUs {}; GB {}.",
                p.name,
                list(&l.cpus),
                list(&l.memory_gb)
            ));
        }
    }
    out
}

pub async fn defs(hub: &HubRef) -> Vec<ToolDef> {
    let providers = hub.providers().info(hub).await;
    let makers: Vec<&str> = providers
        .iter()
        .filter(|p| p.creates_machines)
        .map(|p| p.name.as_str())
        .collect();
    let all_providers: Vec<&str> = providers.iter().map(|p| p.name.as_str()).collect();
    let kind = json!({ "type": "string", "description": kinds_line(&providers) });
    let size = json!({ "type": "string", "description": size_line(&providers) });
    let thread = json!({ "type": "string", "description": "A thread's id from threads.list, or the last characters of it." });
    let env_ref = json!({ "type": "string", "description": "A saved env var, by its label, or by its variable name when only one sets it." });
    let project_settings = |mut props: Value| {
        let more = json!({
            "size": size,
            "repos": { "type": "array", "items": { "type": "string" }, "description": "GitHub repos as owner/name. Replaces the list." },
            "rules": { "type": "string", "description": "Rules every agent in the project reads first, in its system prompt. Replaces the text." },
            "tools": { "type": "array", "items": { "type": "string" }, "description": "Tools corra installs with mise, by mise name, like node@22, go@latest or npm:prettier. Replaces the list. A repo's own mise.toml is installed without being listed." },
            "packages": { "type": "array", "items": { "type": "string" }, "description": "System packages corra installs with apt, like ffmpeg. Replaces the list." },
            "script": { "type": "string", "description": "A bash script for what tools and packages can't do, run in the project folder after them, again whenever it changes. Empty for none." },
            "env": { "type": "array", "items": { "type": "string" }, "description": "The saved env vars from Settings it gets, each by its label, or by its variable name when only one saved env var sets it. Replaces the list." },
            "allow_main": { "type": "boolean", "description": "Whether its machines push to the default branch and tags, and merge, without asking." }
        });
        if let (Some(p), Value::Object(m)) = (props.as_object_mut(), more) {
            p.extend(m);
        }
        props
    };
    let all = vec![
        tool(
            "threads.list",
            "List corra threads on every machine: id, title, project, machine, status, and the model, effort and permission mode each runs with.",
            json!({
                "project": { "type": "string", "description": "Only this project's threads." },
                "status": { "type": "string", "enum": ["idle", "starting", "running", "waiting", "error"] }
            }),
            &[],
        ),
        tool(
            "threads.read",
            "Read the end of a thread: its model, effort and permission mode, what the user asked, what the agent answered and which tools it ran.",
            json!({ "thread": thread, "last": { "type": "integer", "description": "How many turns to read. Defaults to 3." } }),
            &["thread"],
        ),
        tool(
            "threads.start",
            "Start a new thread with its own agent working on a prompt. Returns the new thread's id. You follow the new thread, as threads.follow describes, unless follow is false.",
            json!({
                "project": { "type": "string", "description": "The project's name." },
                "prompt": { "type": "string", "description": "The task for the new agent." },
                "agent": { "type": "string", "enum": agent_names(), "description": "Which agent runs the new thread. Defaults to this thread's agent." },
                "on": { "type": "string", "description": "A machine's name. Leave out for the project's usual machine." },
                "model": { "type": "string", "description": "Optional model id." },
                "effort": { "type": "string", "enum": ["low", "medium", "high", "xhigh", "max"], "description": "Optional effort." },
                "follow": { "type": "boolean", "description": "False to start it without following it." },
                "fresh": { "type": "boolean", "description": "True to run this thread on a fresh temporary cloud machine with this project's repos and setup. Deleted automatically when the thread is settled, trashed, or its time limit expires." },
                "max_hours": { "type": "integer", "description": "Time limit in hours for a fresh machine (1 to 24, default 4). Ignored unless fresh is true." }
            }),
            &["project", "prompt"],
        ),
        tool(
            "threads.send",
            "Send a message to a thread's agent. If it's mid-turn, it reads the message at its next step; set queue to hold the message until that turn ends.",
            json!({ "thread": thread, "message": { "type": "string" }, "queue": { "type": "boolean", "description": "True to hold the message until the agent's turn ends." } }),
            &["thread", "message"],
        ),
        tool(
            "threads.stop",
            "Stop a thread's agent mid-turn.",
            json!({ "thread": thread }),
            &["thread"],
        ),
        tool(
            "threads.follow",
            "Follow a thread, or stop following it. While you follow a thread you get a message when it finishes a turn, stops with an error or waits on the user. A thread has one follower, so following it takes it over from any other.",
            json!({ "thread": thread, "follow": { "type": "boolean", "description": "False to stop following. Defaults to true." } }),
            &["thread"],
        ),
        tool(
            "threads.settle",
            "Settle a thread, or reopen it. Settling moves it under Settled, stops following it, and deletes its fresh machine if it has one.",
            json!({ "thread": thread, "settled": { "type": "boolean", "description": "False to reopen a settled thread. Defaults to true." } }),
            &["thread"],
        ),
        tool(
            "threads.move",
            "Move an idle thread to another machine, with its conversation and uncommitted work.",
            json!({ "thread": thread, "to": { "type": "string", "description": "A machine's name. Leave out for the project's own remote machine." } }),
            &["thread"],
        ),
        tool(
            "projects.list",
            "List corra projects: name, where they run, size, repos, rules, tools, packages, setup script, env vars and access.",
            json!({}),
            &[],
        ),
        tool(
            "projects.create",
            "Create a project that runs on remote machines.",
            project_settings(json!({
                "name": { "type": "string" },
                "provider": { "type": "string", "enum": makers, "description": "Who makes its machines." },
                "kind": kind
            })),
            &["name"],
        ),
        tool(
            "projects.update",
            "Change a project's provider, kind of machine, machine size, repos, rules, tools, packages, setup script, env vars or what it may push without asking. An awake machine applies the change at once; a sleeping one at its next wake.",
            project_settings(json!({
                "project": { "type": "string", "description": "The project's name." },
                "provider": { "type": "string", "enum": all_providers },
                "kind": kind
            })),
            &["project"],
        ),
        tool(
            "projects.setup",
            "Run a project's setup again on its machine, waking it if needed, and return the log. Without run, return the last setup's log.",
            json!({
                "project": { "type": "string", "description": "The project's name." },
                "run": { "type": "boolean", "description": "True to run the setup again now. Defaults to false." }
            }),
            &["project"],
        ),
        tool(
            "agents.get",
            "Show the settings every agent gets on corra's machines: shared rules, skills, git identity, and whether agent memory, AI attribution and telemetry are on. Each agent's reach says how it takes each one: session (set for each session), files (through its own files in the home folder), missing (it has no such thing) or account (its account decides, not corra).",
            json!({}),
            &[],
        ),
        tool(
            "agents.update",
            "Change the settings every agent gets on corra's machines. Rules, git identity, memory, attribution and telemetry reach each session that starts after the change.",
            json!({
                "rules": { "type": "string", "description": "Rules every agent reads in every project, before the project's own. Replaces the text." },
                "git_name": { "type": "string", "description": "The name on the agents' commits. Empty to leave it to the machine." },
                "git_email": { "type": "string", "description": "The email on the agents' commits. Empty to leave it to the machine." },
                "memory": { "type": "boolean", "description": "Whether agents keep memory across sessions." },
                "attribution": { "type": "boolean", "description": "Whether agents credit themselves in commits and pull requests." },
                "telemetry": { "type": "boolean", "description": "Whether agents send usage and error reports to their makers." }
            }),
            &[],
        ),
        tool(
            "agents.set_skill",
            "Add a skill every agent can use, or replace the one with that name. It reaches awake machines at once and the others at their next wake.",
            json!({
                "name": { "type": "string", "description": "The skill's folder name, like code-review." },
                "files": {
                    "type": "array",
                    "description": "Every file in the skill's folder, with SKILL.md at the top.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "The file's path inside the skill's folder, like SKILL.md or scripts/check.sh." },
                            "text": { "type": "string", "description": "The file's contents." },
                            "executable": { "type": "boolean", "description": "True for a script to run." }
                        },
                        "required": ["path", "text"]
                    }
                }
            }),
            &["name", "files"],
        ),
        tool(
            "agents.remove_skill",
            "Remove a skill from every agent.",
            json!({ "name": { "type": "string", "description": "The skill's name, from agents.get." } }),
            &["name"],
        ),
        tool(
            "machines.list",
            "List corra's machines: name, provider, status, project and size.",
            json!({}),
            &[],
        ),
        tool(
            "machines.destroy",
            "Destroy a machine corra created. Its threads continue on a new machine at their next message.",
            json!({ "machine": { "type": "string", "description": "The machine's name." } }),
            &["machine"],
        ),
        tool(
            "env.list",
            "List the env vars saved in Settings: each one's label, the variable it sets and the projects it's attached to. Values can't be read.",
            json!({}),
            &[],
        ),
        tool(
            "env.set",
            "Save a new env var, or change a saved one's label, variable or value. A changed value reaches each project's sessions that start after it.",
            json!({
                "env": env_ref,
                "label": { "type": "string", "description": "What the user sees it as in Settings, like Railway — corra." },
                "var": { "type": "string", "description": "The variable it sets, like RAILWAY_TOKEN." },
                "value": { "type": "string", "description": "Its value. Required for a new one; leave out to keep a saved one's." }
            }),
            &["label", "var"],
        ),
        tool(
            "env.attach",
            "Attach a saved env var to a project, or detach it. Attaching one replaces any attached env var that sets the same variable.",
            json!({
                "env": env_ref,
                "project": { "type": "string", "description": "The project's name." },
                "attached": { "type": "boolean", "description": "False to detach it. Defaults to true." }
            }),
            &["env", "project"],
        ),
        tool(
            "env.remove",
            "Remove a saved env var from the hub and from every project it's attached to.",
            json!({ "env": env_ref }),
            &["env"],
        ),
    ];
    all
}

const MANAGE_ACTIONS: &[&str] = &[
    "threads.list",
    "threads.read",
    "threads.start",
    "threads.send",
    "threads.stop",
    "threads.follow",
    "threads.settle",
    "threads.move",
    "projects.list",
    "projects.create",
    "projects.update",
    "projects.setup",
    "agents.get",
    "agents.update",
    "agents.set_skill",
    "agents.remove_skill",
    "machines.list",
    "machines.destroy",
    "env.list",
    "env.set",
    "env.attach",
    "env.remove",
];

pub fn is_manage(action: &str) -> bool {
    MANAGE_ACTIONS.contains(&action)
}

pub async fn find_thread_scoped(
    hub: &HubRef,
    key: &str,
    project: Option<ProjectId>,
) -> Result<Thread> {
    let threads: Vec<Thread> = hub
        .db()
        .threads()
        .await?
        .into_iter()
        .filter(|t| project.is_none_or(|p| t.project == p))
        .collect();
    crate::follow::pick(&threads, key)
        .cloned()
        .map_err(|e| anyhow!(e))
}

fn shared_agents(hub: &HubRef) -> Value {
    let a = hub.settings().agents;
    json!({
        "rules": a.rules,
        "skills": a.skills.iter().map(|s| json!({ "name": s.name, "files": s.files, "bytes": s.bytes })).collect::<Vec<_>>(),
        "git_name": a.git_name,
        "git_email": a.git_email,
        "memory": a.memory,
        "attribution": a.attribution,
        "telemetry": a.telemetry,
        "reach": HarnessInfo::all().into_iter().map(|h| json!({
            "agent": h.name,
            "skills": h.shared.skills,
            "memory": h.shared.memory,
            "attribution": h.shared.attribution,
            "telemetry": h.shared.telemetry,
        })).collect::<Vec<_>>(),
    })
}

async fn find_thread(hub: &HubRef, key: &str) -> Result<Thread> {
    find_thread_scoped(hub, key, None).await
}

async fn find_project(hub: &HubRef, name: &str) -> Result<Project> {
    hub.db()
        .project_by_name(name.trim())
        .await?
        .ok_or_else(|| anyhow!("no project is named {name}"))
}

async fn find_machine(hub: &HubRef, name: &str) -> Result<Machine> {
    let name = name.trim();
    let all = hub.db().machines().await?;
    all.iter()
        .find(|m| m.id.to_string() == name)
        .or_else(|| {
            all.iter()
                .find(|m| m.name.eq_ignore_ascii_case(name) && m.status == MachineStatus::Connected)
        })
        .or_else(|| all.iter().find(|m| m.name.eq_ignore_ascii_case(name)))
        .cloned()
        .ok_or_else(|| anyhow!("no machine is named {name}"))
}

fn text(input: &Value, key: &str) -> Result<String> {
    input[key]
        .as_str()
        .map(String::from)
        .ok_or_else(|| anyhow!("{key} is required"))
}

fn repos_from(v: &Value) -> Option<Vec<Repo>> {
    v.as_array().map(|a| {
        a.iter()
            .filter_map(|x| x.as_str())
            .map(|r| {
                let r = r.trim().trim_end_matches(".git");
                let name = r.rsplit('/').next().unwrap_or(r).to_string();
                Repo {
                    name,
                    github: r.contains('/').then(|| r.to_string()),
                }
            })
            .collect()
    })
}

fn digest(events: &[StoredEvent], last: usize) -> Value {
    let mut turns: Vec<Value> = vec![];
    for e in events {
        match &e.event {
            Event::TurnStarted { input, .. } => {
                let asked: Vec<&str> = input
                    .iter()
                    .filter_map(|p| {
                        if let InputPart::Text { text } = p {
                            Some(text.as_str())
                        } else {
                            None
                        }
                    })
                    .collect();
                turns.push(json!({ "asked": asked.join("\n"), "steps": [] }));
            }
            Event::ItemCompleted { item, .. } if item.parent.is_none() => {
                let Some(t) = turns.last_mut() else { continue };
                let steps = t["steps"].as_array_mut().unwrap();
                match &item.body {
                    ItemBody::AgentMessage { text } => steps.push(json!({ "agent": text })),
                    ItemBody::ToolCall {
                        name,
                        input,
                        status,
                        ..
                    } => {
                        let brief = input["description"]
                            .as_str()
                            .or(input["command"].as_str())
                            .or(input["file_path"].as_str())
                            .unwrap_or("");
                        steps.push(json!({ "tool": name, "what": brief.chars().take(200).collect::<String>(), "status": status }));
                    }
                    _ => {}
                }
            }
            Event::Request { request, .. } => {
                if let Some(t) = turns.last_mut() {
                    t["waiting_on_user"] = serde_json::to_value(request).unwrap_or(Value::Null);
                }
            }
            Event::RequestResolved { .. } => {
                if let Some(t) = turns.last_mut() {
                    t.as_object_mut().unwrap().remove("waiting_on_user");
                }
            }
            Event::TurnCompleted { outcome, error, .. } => {
                if let Some(t) = turns.last_mut() {
                    t["outcome"] = json!(outcome);
                    if let Some(e) = error {
                        t["error"] = json!(e);
                    }
                }
            }
            _ => {}
        }
    }
    let skip = turns.len().saturating_sub(last.max(1));
    json!(turns.into_iter().skip(skip).collect::<Vec<_>>())
}

pub async fn read_thread(
    hub: &HubRef,
    key: &str,
    last: usize,
    project: Option<ProjectId>,
) -> Result<Value> {
    let t = find_thread_scoped(hub, key, project).await?;
    let last = last.max(1);
    let from = hub
        .db()
        .last_turns_started(t.id, last as i64)
        .await?
        .last()
        .map_or(0, |e| e.seq - 1);
    let events = hub.db().events_after(t.id, from, 1_000_000).await?;
    Ok(json!({
        "id": t.id,
        "title": t.title,
        "agent": t.agent,
        "status": t.status,
        "model": t.settings.model,
        "effort": t.settings.effort,
        "permission_mode": t.settings.permission_mode,
        "turns": digest(&events, last),
    }))
}

pub async fn follow_thread(
    hub: &HubRef,
    caller: &Thread,
    key: &str,
    follow: bool,
    project: Option<ProjectId>,
) -> Result<Value> {
    let t = find_thread_scoped(hub, key, project).await?;
    if t.id == caller.id {
        bail!("that's this thread");
    }
    if follow {
        if !hub.db().follow(t.id, caller.id).await? {
            bail!("that thread follows this one, so the two would wake each other without end");
        }
        Ok(json!({ "following": t.title, "status": t.status }))
    } else {
        hub.unfollow(t.id, caller.id).await;
        Ok(json!({ "stopped_following": t.title }))
    }
}

pub async fn settle_thread(
    hub: &HubRef,
    caller: &Thread,
    key: &str,
    settled: bool,
    project: Option<ProjectId>,
) -> Result<Value> {
    let t = find_thread_scoped(hub, key, project).await?;
    if t.id == caller.id {
        bail!("that's this thread");
    }
    if t.hidden_at.is_some() {
        bail!("that thread is in the trash");
    }
    if settled {
        hub.unfollow(t.id, caller.id).await;
    }
    hub.change_thread(
        t.id,
        crate::hub::ThreadChange {
            settled: Some(settled),
            ..Default::default()
        },
    )
    .await?;
    Ok(json!({ "thread": t.id, "title": t.title, "settled": settled }))
}

pub async fn send_thread(
    hub: &HubRef,
    caller: &Thread,
    key: &str,
    message: String,
    queue: bool,
    project: Option<ProjectId>,
) -> Result<Value> {
    let t = find_thread_scoped(hub, key, project).await?;
    if t.id == caller.id {
        bail!("that's this thread");
    }
    hub.send(t.id, vec![InputPart::Text { text: message }], None, queue)
        .await?;
    Ok(json!({ "sent_to": t.title }))
}

pub async fn stop_thread(
    hub: &HubRef,
    caller: &Thread,
    key: &str,
    project: Option<ProjectId>,
) -> Result<Value> {
    let t = find_thread_scoped(hub, key, project).await?;
    let quiet = hub.follower(t.id).await == Some(caller.id)
        && matches!(t.status, ThreadStatus::Running | ThreadStatus::Waiting);
    if quiet {
        hub.mark_quiet_stop(t.id, true);
    }
    let unsent = match hub.interrupt(t.id).await {
        Ok(unsent) => unsent,
        Err(e) => {
            hub.mark_quiet_stop(t.id, false);
            return Err(e);
        }
    };
    let texts: Vec<String> = unsent
        .iter()
        .map(|q| crate::hub::input_text(&q.input))
        .collect();
    if texts.is_empty() {
        Ok(json!({ "stopped": t.title }))
    } else {
        Ok(json!({ "stopped": t.title, "unsent": texts }))
    }
}

pub async fn run(hub: &HubRef, caller: &Thread, action: &str, input: Value) -> Result<Value> {
    match action {
        "threads.list" => list_threads(hub, caller, &input).await,
        "threads.read" => {
            let last = input["last"].as_u64().unwrap_or(3) as usize;
            read_thread(hub, &text(&input, "thread")?, last, None).await
        }
        "threads.start" => start_thread(hub, caller, &input).await,
        "threads.follow" => {
            follow_thread(
                hub,
                caller,
                &text(&input, "thread")?,
                input["follow"].as_bool().unwrap_or(true),
                None,
            )
            .await
        }
        "threads.send" => {
            send_thread(
                hub,
                caller,
                &text(&input, "thread")?,
                text(&input, "message")?,
                input["queue"].as_bool().unwrap_or(false),
                None,
            )
            .await
        }
        "threads.stop" => stop_thread(hub, caller, &text(&input, "thread")?, None).await,
        "threads.settle" => {
            settle_thread(
                hub,
                caller,
                &text(&input, "thread")?,
                input["settled"].as_bool().unwrap_or(true),
                None,
            )
            .await
        }
        "threads.move" => move_thread(hub, &input).await,
        "projects.list" => list_projects(hub).await,
        "projects.create" => create_project(hub, &input).await,
        "projects.update" => {
            let p = find_project(hub, &text(&input, "project")?).await?;
            update_project(hub, p, &input).await
        }
        "projects.setup" => project_setup(hub, &input).await,
        "agents.get" => Ok(shared_agents(hub)),
        "agents.update" => update_agents(hub, &input).await,
        "agents.set_skill" => set_skill(hub, &input).await,
        "agents.remove_skill" => remove_skill(hub, &input).await,
        "machines.list" => list_machines(hub).await,
        "machines.destroy" => {
            let m = find_machine(hub, &text(&input, "machine")?).await?;
            crate::lifecycle::delete_machine(hub, m.id).await?;
            Ok(json!({ "destroyed": m.name }))
        }
        "env.list" => list_env(hub).await,
        "env.set" => set_env(hub, &input).await,
        "env.attach" => attach_env(hub, &input).await,
        "env.remove" => {
            let e = find_env(hub, &text(&input, "env")?).await?;
            hub.delete_env(&e.key).await?;
            Ok(json!({ "removed": e.label }))
        }
        _ => bail!("unknown tool {action}"),
    }
}

async fn create_project(hub: &HubRef, input: &Value) -> Result<Value> {
    let provider = match input["provider"].as_str() {
        Some(p) => p.to_string(),
        None => hub.default_provider().await,
    };
    let p = hub
        .create_project(crate::hub::NewProject {
            name: text(input, "name")?,
            provider: Some(provider),
            ..Default::default()
        })
        .await?;
    let v = update_project(hub, p, input).await?;
    Ok(v)
}

async fn project_setup(hub: &HubRef, input: &Value) -> Result<Value> {
    let p = find_project(hub, &text(input, "project")?).await?;
    let log = if input["run"].as_bool().unwrap_or(false) {
        Some(hub.rerun_setup(p.id).await?)
    } else {
        hub.project_setup_log(p.id).await
    };
    Ok(match log {
        Some(l) => json!({ "ok": l.ok, "at": l.at, "log": l.log }),
        None => json!({ "log": null, "note": "its setup hasn't run yet" }),
    })
}

async fn list_machines(hub: &HubRef) -> Result<Value> {
    let projects = hub.projects().await?;
    Ok(json!(hub
            .db()
            .machines()
            .await?
            .into_iter()
            .map(|m| json!({
                "name": m.name,
                "provider": m.provider,
                "status": m.status,
                "size": m.size,
                "project": m.project.and_then(|p| projects.iter().find(|x| x.id == p)).map(|p| p.name.clone()),
            }))
            .collect::<Vec<_>>()))
}

async fn list_threads(hub: &HubRef, caller: &Thread, input: &Value) -> Result<Value> {
    let projects = hub.db().projects().await?;
    let machines = hub.db().machines().await?;
    let want_project = match input["project"].as_str() {
        Some(n) => Some(find_project(hub, n).await?.id),
        None => None,
    };
    let want_status = input["status"].as_str();
    let shown: Vec<Thread> = hub
        .db()
        .threads()
        .await?
        .into_iter()
        .filter(|t| t.hidden_at.is_none())
        .filter(|t| want_project.is_none_or(|p| t.project == p))
        .filter(|t| want_status.is_none_or(|s| t.status.as_str() == s))
        .take(200)
        .collect();
    let mut list: Vec<Value> = Vec::with_capacity(shown.len());
    for t in shown {
        let following = hub.follower(t.id).await == Some(caller.id);
        list.push(json!({
                    "id": t.id,
                    "title": t.title,
                    "agent": t.agent,
                    "project": projects.iter().find(|p| p.id == t.project).map(|p| p.name.clone()),
                    "machine": t.machine.and_then(|m| machines.iter().find(|x| x.id == m)).map(|m| m.name.clone()),
                    "status": t.status,
                    "model": t.settings.model,
                    "effort": t.settings.effort,
                    "permission_mode": t.settings.permission_mode,
                    "this_thread": t.id == caller.id,
                    "following": following,
                }));
    }
    Ok(json!(list))
}

async fn start_thread(hub: &HubRef, caller: &Thread, input: &Value) -> Result<Value> {
    let target_agent = agent_named(input["agent"].as_str(), caller.agent)?;
    let p = find_project(hub, &text(input, "project")?).await?;
    let machine = match input["on"].as_str() {
        Some(n) => Some(find_machine(hub, n).await?.id),
        None => None,
    };
    let base = crate::tools::child_settings(caller, target_agent);
    let settings = AgentSettings {
        model: input["model"].as_str().map(String::from).or(base.model),
        effort: input["effort"].as_str().map(String::from).or(base.effort),
        ..base
    };
    let follow = input["follow"].as_bool().unwrap_or(true);
    let fresh = input["fresh"].as_bool().unwrap_or(false);
    let max_hours = input["max_hours"].as_u64().map(|n| n as u32);
    let t = hub
        .create_thread_full(
            p.id,
            target_agent,
            if fresh { None } else { machine },
            crate::hub::Cwd::Project,
            settings,
            vec![InputPart::Text {
                text: text(input, "prompt")?,
            }],
            fresh,
            max_hours,
        )
        .await?;
    hub.mark_started_by(t.id, caller.id).await;
    if follow {
        hub.set_follower(t.id, Some(caller.id)).await;
    }
    Ok(json!({
        "thread": t.id,
        "title": t.title,
        "agent": target_agent,
        "following": follow,
        "fresh": fresh,
    }))
}

async fn move_thread(hub: &HubRef, input: &Value) -> Result<Value> {
    let t = find_thread(hub, &text(input, "thread")?).await?;
    let machine = match input["to"].as_str() {
        Some(n) => Some(find_machine(hub, n).await?.id),
        None => None,
    };
    let moved = hub.move_thread(t.id, machine).await?;
    let name = match moved.machine {
        Some(m) => hub.db().machine(m).await.ok().flatten().map(|m| m.name),
        None => None,
    };
    Ok(
        json!({ "moved": moved.title, "to": name.unwrap_or_else(|| "the project's machine, made at its next message".into()) }),
    )
}

async fn list_projects(hub: &HubRef) -> Result<Value> {
    let machines = hub.db().machines().await?;
    let mut list = Vec::new();
    for p in hub.projects().await? {
        let env = env_of(hub, &p).await;
        list.push(json!({
                "name": p.name,
                "runs_on": if !hub.providers().get(&p.provider).is_some_and(|x| x.creates_machines()) {
                    p.default_machine.and_then(|m| machines.iter().find(|x| x.id == m)).map(|m| m.name.clone()).unwrap_or_else(|| p.provider.clone())
                } else {
                    p.provider.clone()
                },
                "kind": p.kind,
                "size": p.size,
                "folder": p.path,
                "repos": p.repos.iter().map(|r| r.github.clone().unwrap_or_else(|| r.name.clone())).collect::<Vec<_>>(),
                "rules": p.rules,
                "tools": p.tools,
                "packages": p.packages,
                "script": p.script,
                "env": env,
                "allow_main": p.allow_main,
                "manager": p.trusted,
            }));
    }
    Ok(json!(list))
}

async fn update_agents(hub: &HubRef, input: &Value) -> Result<Value> {
    let now = hub.settings().agents;
    let mut changes = vec![];
    if let Some(r) = input["rules"].as_str() {
        changes.push(SettingChange::AgentRules(r.into()));
    }
    if input["git_name"].is_string() || input["git_email"].is_string() {
        changes.push(SettingChange::GitIdentity {
            name: input["git_name"].as_str().unwrap_or(&now.git_name).into(),
            email: input["git_email"].as_str().unwrap_or(&now.git_email).into(),
        });
    }
    for (key, change) in [
        (
            "memory",
            SettingChange::AgentMemory as fn(bool) -> SettingChange,
        ),
        ("attribution", SettingChange::AiAttribution),
        ("telemetry", SettingChange::AgentTelemetry),
    ] {
        if let Some(on) = input[key].as_bool() {
            changes.push(change(on));
        }
    }
    for c in changes {
        hub.change_setting(c).await?;
    }
    Ok(shared_agents(hub))
}

async fn set_skill(hub: &HubRef, input: &Value) -> Result<Value> {
    use base64::Engine;
    let files = input["files"]
        .as_array()
        .ok_or_else(|| anyhow!("files is required"))?
        .iter()
        .map(|f| {
            Ok(corra_proto::app::SkillFile {
                path: text(f, "path")?,
                data: base64::engine::general_purpose::STANDARD.encode(text(f, "text")?),
                executable: f["executable"].as_bool().unwrap_or(false),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let name = text(input, "name")?;
    hub.set_skill(&name, files).await?;
    Ok(json!({ "saved": name.trim() }))
}

async fn remove_skill(hub: &HubRef, input: &Value) -> Result<Value> {
    let name = text(input, "name")?;
    if !hub
        .settings()
        .agents
        .skills
        .iter()
        .any(|s| s.name == name.trim())
    {
        bail!("no skill is named {name}");
    }
    hub.delete_skill(&name).await?;
    Ok(json!({ "removed": name.trim() }))
}

async fn find_env(hub: &HubRef, name: &str) -> Result<EnvSecret> {
    let key = hub
        .resolve_env(&[name.to_string()], true)
        .await?
        .pop()
        .ok_or_else(|| anyhow!("env is required"))?;
    hub.env_secrets()
        .await?
        .into_iter()
        .find(|e| e.key == key)
        .ok_or_else(|| anyhow!("no saved env var is labeled {name} or sets it"))
}

async fn list_env(hub: &HubRef) -> Result<Value> {
    let projects = hub.projects().await?;
    Ok(json!(
        hub.env_secrets()
            .await?
            .into_iter()
            .map(|e| {
                let used: Vec<&str> = projects
                    .iter()
                    .filter(|p| p.env.contains(&e.key))
                    .map(|p| p.name.as_str())
                    .collect();
                json!({ "label": e.label, "var": e.var, "projects": used })
            })
            .collect::<Vec<_>>()
    ))
}

async fn set_env(hub: &HubRef, input: &Value) -> Result<Value> {
    let key = match input["env"].as_str() {
        Some(name) => Some(find_env(hub, name).await?.key),
        None => None,
    };
    let e = hub
        .save_env(
            key.as_deref(),
            &text(input, "label")?,
            &text(input, "var")?,
            input["value"].as_str(),
        )
        .await?;
    Ok(json!({ "saved": e.label, "var": e.var }))
}

async fn attach_env(hub: &HubRef, input: &Value) -> Result<Value> {
    let e = find_env(hub, &text(input, "env")?).await?;
    let p = find_project(hub, &text(input, "project")?).await?;
    let attached = input["attached"].as_bool().unwrap_or(true);
    let saved = hub.env_secrets().await?;
    let var_of = |k: &str| saved.iter().find(|s| s.key == k).map(|s| s.var.clone());
    let mut env: Vec<String> = p
        .env
        .iter()
        .filter(|k| **k != e.key && (!attached || var_of(k).as_deref() != Some(&e.var)))
        .cloned()
        .collect();
    if attached {
        env.push(e.key.clone());
    }
    let p = hub
        .change_project(
            p.id,
            crate::hub::ProjectChange {
                env: Some(env),
                ..Default::default()
            },
        )
        .await?;
    Ok(json!({ "project": p.name, "env": env_of(hub, &p).await }))
}

async fn env_of(hub: &HubRef, p: &Project) -> Value {
    let saved = hub.env_secrets().await.unwrap_or_default();
    json!(
        p.env
            .iter()
            .map(|k| match saved.iter().find(|e| e.key == *k) {
                Some(e) => json!({ "label": e.label, "var": e.var }),
                None => json!({ "var": k, "missing": true }),
            })
            .collect::<Vec<_>>()
    )
}

async fn update_project(hub: &HubRef, p: Project, input: &Value) -> Result<Value> {
    let opt = |k: &str| input[k].as_str().map(String::from);
    let list = |k: &str| {
        input[k].as_array().map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect::<Vec<_>>()
        })
    };
    let p = hub
        .change_project(
            p.id,
            crate::hub::ProjectChange {
                repos: repos_from(&input["repos"]),
                provider: opt("provider"),
                kind: opt("kind"),
                size: opt("size"),
                rules: opt("rules"),
                tools: list("tools"),
                packages: list("packages"),
                script: opt("script"),
                env: list("env"),
                env_by_name: true,
                allow_main: input["allow_main"].as_bool(),
                ..Default::default()
            },
        )
        .await?;
    let env = env_of(hub, &p).await;
    Ok(json!({
        "name": p.name,
        "provider": p.provider,
        "kind": p.kind,
        "size": p.size,
        "repos": p.repos.iter().map(|r| r.github.clone().unwrap_or_else(|| r.name.clone())).collect::<Vec<_>>(),
        "rules": p.rules,
        "tools": p.tools,
        "packages": p.packages,
        "script": p.script,
        "env": env,
        "allow_main": p.allow_main,
    }))
}
