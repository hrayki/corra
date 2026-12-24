use anyhow::{Result, anyhow, bail};
use corra_proto::app::SettingChange;
use corra_proto::runner::RunnerRequest;
use corra_proto::*;
use serde_json::{Value, json};

use crate::hub::{Approved, HubRef};

pub mod files;
pub mod machines;
pub mod read;
pub mod search;
pub mod start;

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
    let mut out = "Cores x GB of memory, like 4x8. A new size applies at the next wake, on daytona to the next machine.".to_string();
    for p in providers {
        if let Some(l) = p.kinds.iter().find_map(|k| k.limits.as_ref()) {
            let paid = if crate::pricing::bills_use(&p.name) {
                "a ceiling, billed by use"
            } else {
                "the exact size, billed whole while awake"
            };
            out.push_str(&format!(
                " On {}, {paid}: CPUs {}; GB {}.",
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
    let all_providers: Vec<&str> = providers.iter().map(|p| p.name.as_str()).collect();
    let kind = json!({ "type": "string", "description": kinds_line(&providers) });
    let size = json!({ "type": "string", "description": size_line(&providers) });
    let env_ref = json!({ "type": "string", "description": "A saved env var's label, or the variable when only one sets it." });
    let all = vec![
        tool(
            "projects.list",
            "List projects with where they run and all their settings.",
            json!({}),
            &[],
        ),
        tool(
            "projects.save",
            "Create a project, or change one. Each list or text given replaces the old one. An awake machine applies a change at once, a sleeping one when it wakes.",
            json!({
                "project": { "type": "string", "description": "The project's name." },
                "create": { "type": "boolean", "description": "True to create it." },
                "provider": { "type": "string", "enum": all_providers, "description": "Who makes its machines. Changing it deletes the old machine, with anything not pushed, once its threads are settled, or at once when none is open." },
                "kind": kind,
                "size": size,
                "disk_gb": { "type": "integer", "description": "Disk size in GB, where the provider lets you choose it. Bigger disks grow on the next wake; smaller ones apply to the next machine." },
                "repos": { "type": "array", "items": { "type": "string" }, "description": "GitHub repos as owner/name." },
                "rules": { "type": "string", "description": "What every agent in the project reads first." },
                "tools": { "type": "array", "items": { "type": "string" }, "description": "mise names, like node@22 or npm:prettier. A repo's own mise.toml is installed anyway." },
                "packages": { "type": "array", "items": { "type": "string" }, "description": "apt packages, like ffmpeg." },
                "script": { "type": "string", "description": "Bash for what tools and packages can't do, run in the project folder after them and again when it changes." },
                "env": { "type": "array", "items": env_ref },
                "allow_main": { "type": "boolean", "description": "Whether it pushes to the default branch and tags, and merges, without asking." },
                "icon": { "type": "string", "description": "Path to an image file on the caller's machine (PNG, JPEG, WebP, or GIF, up to 2 MB, resized to 128×128 PNG), or empty string to remove the icon." }
            }),
            &["project"],
        ),
        tool(
            "projects.setup",
            "Return a project's last setup log, or with run, run its setup again, waking its machine, and return that log.",
            json!({
                "project": { "type": "string", "description": "The project's name." },
                "run": { "type": "boolean" }
            }),
            &["project"],
        ),
        tool(
            "agents.get",
            "Show the settings every agent gets: shared rules, skills, git identity, and whether memory, AI attribution and telemetry are on. reach says how each agent takes each: session, files (its own files in home), missing, or account (its account decides).",
            json!({}),
            &[],
        ),
        tool(
            "agents.update",
            "Change the settings every agent gets, from the next session on.",
            json!({
                "rules": { "type": "string", "description": "What every agent reads in every project, before the project's rules." },
                "git_name": { "type": "string", "description": "On the agents' commits. Empty to leave it to the machine." },
                "git_email": { "type": "string", "description": "On the agents' commits. Empty to leave it to the machine." },
                "memory": { "type": "boolean", "description": "Agents keep memory across sessions." },
                "attribution": { "type": "boolean", "description": "Agents credit themselves in commits and pull requests." },
                "telemetry": { "type": "boolean", "description": "Agents send usage and error reports to their makers." }
            }),
            &[],
        ),
        tool(
            "agents.set_skill",
            "Add a skill for every agent, or replace the one with that name.",
            json!({
                "name": { "type": "string", "description": "Its folder name, like code-review." },
                "files": {
                    "type": "array",
                    "description": "Every file in its folder, SKILL.md at the top.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "Inside the folder, like scripts/check.sh." },
                            "text": { "type": "string" },
                            "executable": { "type": "boolean" }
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
            json!({ "name": { "type": "string" } }),
            &["name"],
        ),
        tool(
            "machines.list",
            "List machines: status as the app shows it, project, size, last seen, awake since, whether the runner is the hub's build or waits for an update, disconnects in the last hour and the last error.",
            json!({}),
            &[],
        ),
        tool(
            "machines.sleep",
            "Put a machine to sleep, like Sleep now on its project's page: its disk stays; its programs stop, or freeze until it wakes, depending on its provider. A message to its threads or machines.wake wakes it.",
            json!({ "machine": { "type": "string" } }),
            &["machine"],
        ),
        tool(
            "machines.wake",
            "Wake a machine, like Wake on its project's page, and wait for it to answer.",
            json!({ "machine": { "type": "string" } }),
            &["machine"],
        ),
        tool(
            "machines.destroy",
            "Destroy a machine Corra made, disk and all. Its threads carry on on a new machine at their next message.",
            json!({ "machine": { "type": "string" } }),
            &["machine"],
        ),
        tool(
            "env.list",
            "List the env vars saved in Settings, with the projects each is attached to. Values can't be read.",
            json!({}),
            &[],
        ),
        tool(
            "env.set",
            "Save a new env var, or change a saved one. Sessions that start after a change get it.",
            json!({
                "env": env_ref,
                "label": { "type": "string", "description": "Its name in Settings, like Railway — corra." },
                "var": { "type": "string", "description": "Like RAILWAY_TOKEN." },
                "value": { "type": "string", "description": "Required for a new one." }
            }),
            &["label", "var"],
        ),
        tool(
            "env.attach",
            "Attach a saved env var to a project, replacing any that sets the same variable, or detach it.",
            json!({
                "env": env_ref,
                "project": { "type": "string" },
                "attached": { "type": "boolean", "description": "False to detach it." }
            }),
            &["env", "project"],
        ),
        tool(
            "env.remove",
            "Remove a saved env var from the hub and every project.",
            json!({ "env": env_ref }),
            &["env"],
        ),
    ];
    all
}

const MANAGE_ACTIONS: &[&str] = &[
    "projects.list",
    "projects.save",
    "projects.setup",
    "agents.get",
    "agents.update",
    "agents.set_skill",
    "agents.remove_skill",
    "machines.list",
    "machines.sleep",
    "machines.wake",
    "machines.destroy",
    "env.list",
    "env.set",
    "env.attach",
    "env.remove",
];

pub fn is_manage(action: &str) -> bool {
    MANAGE_ACTIONS.contains(&action)
}

#[derive(Debug, Clone, Copy)]
pub enum Reach<'a> {
    Read(&'a Thread),
    Control(&'a Thread),
    ControlOrLent(&'a Thread),
}

pub(crate) async fn readable(hub: &HubRef, reader: &Thread, from: &Project) -> Result<Vec<Thread>> {
    let mut threads = hub.db().threads().await?;
    if !from.trusted {
        let closed = hub.closed_to(reader).await?;
        threads.retain(|t| !closed.contains(&t.id));
    }
    Ok(threads)
}

pub async fn find_thread_scoped(
    hub: &HubRef,
    key: &str,
    from: &Project,
    reach: Reach<'_>,
) -> Result<Thread> {
    Ok(find_checked(hub, key, from, reach).await?.0)
}

async fn find_checked(
    hub: &HubRef,
    key: &str,
    from: &Project,
    reach: Reach<'_>,
) -> Result<(Thread, Option<Approved>)> {
    let threads = hub.db().threads().await?;
    let t = crate::follow::pick(&threads, key)
        .cloned()
        .map_err(|e| anyhow!(e))?;
    let (caller, lent) = match reach {
        Reach::Read(reader) => {
            if !from.trusted && hub.closed_to(reader).await?.contains(&t.id) {
                bail!(
                    "{} was started on a computer the user lent for a while, so only the thread it was lent to can read it, and only until that ends",
                    t.title
                );
            }
            return Ok((t, None));
        }
        Reach::Control(caller) => (caller, false),
        Reach::ControlOrLent(caller) => (caller, true),
    };
    if from.trusted {
        return Ok((t, None));
    }
    let p = hub
        .db()
        .project(t.project)
        .await?
        .ok_or_else(|| anyhow!("no such project"))?;
    if p.trusted {
        bail!(
            "{} is a manager project's thread, which only manager threads can control",
            t.title
        );
    }
    let mut approved = hub.approve(t.machine, &p).await?;
    let own = own_machine(hub, caller).await?;
    for m in approved.machines.clone() {
        if Some(m) != own
            && let Some(why) = hub.guarded_machine(m).await?
        {
            if lent && let Some(request) = hub.lends_thread(caller.id, &t).await? {
                approved.access = Some(request);
                continue;
            }
            if lent && hub.lends_computer(caller.id, m).await?.is_some() {
                bail!(
                    "{} isn't a thread you started there, and only manager threads can control the others: {why}",
                    t.title
                );
            }
            bail!(
                "{} runs where only manager threads can control it from another machine: {why}",
                t.title
            );
        }
    }
    if approved.access.is_none() {
        still_lent(hub, caller).await?;
    }
    Ok((t, Some(approved)))
}

async fn own_machine(hub: &HubRef, caller: &Thread) -> Result<Option<MachineId>> {
    let lent = hub.started_under(caller.id).await?.is_some();
    Ok(caller.machine.filter(|_| !lent))
}

async fn still_lent(hub: &HubRef, caller: &Thread) -> Result<()> {
    if let Some(request) = hub.started_under(caller.id).await?
        && !hub.access_holds(&request).await?
    {
        bail!(
            "this thread was started with access to its computer that has ended, so it can't reach other threads"
        );
    }
    Ok(())
}

fn shared_agents(hub: &HubRef) -> Value {
    let a = hub.settings().agents;
    json!({
        "rules": a.rules,
        "skills": a.skills.iter().map(|s| json!({ "name": s.name, "description": s.description, "files": s.files, "bytes": s.bytes })).collect::<Vec<_>>(),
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

pub(crate) async fn find_project(hub: &HubRef, name: &str) -> Result<Project> {
    hub.db()
        .project_by_name(name.trim())
        .await?
        .ok_or_else(|| anyhow!("no project is named {name}"))
}

pub(crate) async fn find_machine(hub: &HubRef, name: &str) -> Result<Machine> {
    let name = name.trim();
    let all = hub.db().machines().await?;
    let named = |m: &&Machine| m.name.eq_ignore_ascii_case(name);
    all.iter()
        .find(|m| m.id.to_string() == name)
        .or_else(|| {
            all.iter()
                .filter(named)
                .find(|m| m.status == MachineStatus::Connected)
        })
        .or_else(|| {
            all.iter()
                .filter(named)
                .find(|m| m.status != MachineStatus::Destroyed)
        })
        .or_else(|| all.iter().find(named))
        .cloned()
        .ok_or_else(|| anyhow!("no machine is named {name}"))
}

pub(crate) fn when(ms: i64) -> String {
    jiff::Timestamp::from_second(ms.div_euclid(1000))
        .map(|t| t.to_string())
        .unwrap_or_default()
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

async fn follow_thread(
    hub: &HubRef,
    caller: &Thread,
    from: &Project,
    key: &str,
    follow: bool,
) -> Result<Value> {
    let t = find_thread_scoped(hub, key, from, Reach::Control(caller)).await?;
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

async fn settle_thread(
    hub: &HubRef,
    caller: &Thread,
    from: &Project,
    key: &str,
    settled: bool,
) -> Result<Value> {
    let t = find_thread_scoped(hub, key, from, Reach::Control(caller)).await?;
    if t.id == caller.id {
        bail!("that's this thread");
    }
    if t.hidden_at.is_some() {
        bail!("that thread is in the trash");
    }
    if settled {
        for nested in hub.open_nested(t.id).await? {
            if hub.busy(nested.id).await {
                bail!(
                    "\"{}\", nested under it, is still working; stop it first",
                    nested.title
                );
            }
        }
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

async fn send_thread(
    hub: &HubRef,
    caller: &Thread,
    from: &Project,
    key: &str,
    message: String,
    queue: bool,
) -> Result<Value> {
    let (t, approved) = find_checked(hub, key, from, Reach::ControlOrLent(caller)).await?;
    if t.id == caller.id {
        bail!("that's this thread");
    }
    let away = hub.offline_computer(t.id).await?;
    hub.send_checked(
        t.id,
        vec![InputPart::Text { text: message }],
        queue,
        approved,
    )
    .await?;
    Ok(match away {
        Some(m) => json!({ "sent_to": t.title, "waits_for": m.name }),
        None => json!({ "sent_to": t.title }),
    })
}

async fn stop_thread(hub: &HubRef, caller: &Thread, from: &Project, key: &str) -> Result<Value> {
    let t = find_thread_scoped(hub, key, from, Reach::ControlOrLent(caller)).await?;
    let busy = hub.busy(t.id).await;
    let quiet = busy && hub.follower(t.id).await == Some(caller.id);
    let marked = if t.status == ThreadStatus::Starting {
        None
    } else if busy {
        hub.stopped_by(t.id, caller.id).await
    } else {
        None
    };
    if quiet {
        hub.mark_quiet_stop(t.id, true);
    }
    let unsent = match hub.interrupt(t.id).await {
        Ok(unsent) => unsent,
        Err(e) => {
            hub.mark_quiet_stop(t.id, false);
            if marked.is_some() {
                hub.stop_failed(t.id).await;
            }
            return Err(e);
        }
    };
    if let Some(Some(news)) = marked {
        hub.say_to(t.id, caller.id, news).await;
    }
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

pub async fn run_thread_tool(
    hub: &HubRef,
    caller: &Thread,
    from: &Project,
    action: &str,
    input: &Value,
) -> Result<Value> {
    let key = || text(input, "thread");
    match action {
        "threads.list" => list_threads(hub, caller, from, input).await,
        "threads.read" => read::run(hub, caller, from, input).await,
        "threads.search" => search::run(hub, caller, from, input).await,
        "threads.start" => start::run(hub, caller, from, input).await,
        "threads.send" => {
            let queue = input["queue"].as_bool().unwrap_or(false);
            send_thread(hub, caller, from, &key()?, text(input, "message")?, queue).await
        }
        "threads.stop" => stop_thread(hub, caller, from, &key()?).await,
        "threads.follow" => {
            let follow = input["follow"].as_bool().unwrap_or(true);
            follow_thread(hub, caller, from, &key()?, follow).await
        }
        "threads.settle" => {
            let settled = input["settled"].as_bool().unwrap_or(true);
            settle_thread(hub, caller, from, &key()?, settled).await
        }
        _ => bail!("unknown tool {action}"),
    }
}

pub async fn run(hub: &HubRef, caller: &Thread, action: &str, input: Value) -> Result<Value> {
    match action {
        "projects.list" => list_projects(hub).await,
        "projects.save" if input["create"].as_bool().unwrap_or(false) => {
            create_project(hub, caller, &input).await
        }
        "projects.save" => {
            let p = find_project(hub, &text(&input, "project")?).await?;
            update_project(hub, caller, p, &input).await
        }
        "projects.setup" => project_setup(hub, &input).await,
        "agents.get" => Ok(shared_agents(hub)),
        "agents.update" => update_agents(hub, &input).await,
        "agents.set_skill" => set_skill(hub, &input).await,
        "agents.remove_skill" => remove_skill(hub, &input).await,
        "machines.list" => machines::list(hub).await,
        "machines.sleep" => machines::sleep(hub, &input).await,
        "machines.wake" => machines::wake(hub, &input).await,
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

async fn create_project(hub: &HubRef, caller: &Thread, input: &Value) -> Result<Value> {
    let name = text(input, "project")?;
    if hub.db().project_by_name(name.trim()).await?.is_some() {
        bail!("a project is named {name} already; leave out create to change it");
    }
    let provider = match input["provider"].as_str() {
        Some(p) => p.to_string(),
        None => hub.default_provider().await,
    };
    if !hub
        .providers()
        .get(&provider)
        .is_some_and(|m| m.creates_machines())
    {
        let makers: Vec<String> = hub
            .providers()
            .info(hub)
            .await
            .into_iter()
            .filter(|m| m.creates_machines)
            .map(|m| m.name)
            .collect();
        bail!(
            "{provider} doesn't make machines, so a new project can't run on it; use one of: {}",
            makers.join(", ")
        );
    }
    let icon = icon_update(hub, caller, input).await?;
    let p = hub
        .create_project(crate::hub::NewProject {
            name,
            provider: Some(provider),
            ..Default::default()
        })
        .await?;
    update_project_with_icon(hub, p, input, icon).await
}

async fn project_setup(hub: &HubRef, input: &Value) -> Result<Value> {
    let p = find_project(hub, &text(input, "project")?).await?;
    let log = if input["run"].as_bool().unwrap_or(false) {
        Some(hub.rerun_setup(p.id).await?)
    } else {
        hub.project_setups(p.id).await.into_iter().next()
    };
    Ok(match log {
        Some(l) => json!({ "ok": l.ok, "at": l.at, "log": l.log }),
        None => json!({ "log": null, "note": "its setup hasn't run yet" }),
    })
}

pub(crate) fn drop_nulls(v: &mut Value) {
    if let Some(fields) = v.as_object_mut() {
        fields.retain(|_, x| !x.is_null());
    }
}

const THREADS_PER_PAGE: usize = 30;

async fn list_threads(
    hub: &HubRef,
    caller: &Thread,
    from: &Project,
    input: &Value,
) -> Result<Value> {
    let projects = hub.db().projects().await?;
    let machines = hub.db().machines().await?;
    let want_project = match input["project"].as_str() {
        Some(n) => Some(find_project(hub, n).await?.id),
        None => None,
    };
    let want_status = input["status"].as_str();
    let settled = input["settled"].as_bool().unwrap_or(false);
    let mut shown: Vec<Thread> = readable(hub, caller, from)
        .await?
        .into_iter()
        .filter(|t| t.hidden_at.is_none())
        .filter(|t| t.settled_at.is_some() == settled)
        .filter(|t| want_project.is_none_or(|p| t.project == p))
        .filter(|t| want_status.is_none_or(|s| t.status.as_str() == s))
        .collect();
    shown.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
    let limit = input["limit"]
        .as_u64()
        .map_or(THREADS_PER_PAGE, |n| n.clamp(1, 200) as usize);
    let pages = shown.len().div_ceil(limit).max(1);
    let page = input["page"].as_u64().map_or(1, |p| p.max(1) as usize);
    if page > pages {
        bail!("there are {pages} pages of {limit}");
    }
    let mut list: Vec<Value> = Vec::with_capacity(limit);
    for t in shown.into_iter().skip((page - 1) * limit).take(limit) {
        let mut v = json!({
            "id": t.id,
            "title": t.title,
            "agent": t.agent,
            "project": projects.iter().find(|p| p.id == t.project).map(|p| p.name.clone()),
            "machine": t.machine.and_then(|m| machines.iter().find(|x| x.id == m)).map(|m| m.name.clone()),
            "status": t.status,
            "last_activity": when(t.updated_at),
            "model": t.settings.model,
            "effort": t.settings.effort,
            "permission_mode": t.settings.permission_mode,
        });
        drop_nulls(&mut v);
        let flags = [
            ("settled", t.settled_at.is_some()),
            ("this_thread", t.id == caller.id),
            ("following", hub.follower(t.id).await == Some(caller.id)),
            ("nested", t.nested),
        ];
        for (key, on) in flags {
            if on {
                v[key] = json!(true);
            }
        }
        if let Some(by) = t.started_by {
            v["started_by"] = json!(by);
        }
        if let Some(w) = &t.worktree {
            v["branch"] = json!(w.branch);
        }
        list.push(v);
    }
    Ok(json!({ "threads": list, "page": page, "pages": pages }))
}

pub(crate) async fn may_start(
    hub: &HubRef,
    caller: &Thread,
    from: &Project,
    target: &Project,
    lands_on: &[MachineId],
) -> Result<Option<String>> {
    if from.trusted {
        return Ok(None);
    }
    if target.trusted {
        bail!(
            "{} is a manager project, which only manager threads can start threads in",
            target.name
        );
    }
    let own = own_machine(hub, caller).await?;
    let mut access = None;
    for &m in lands_on {
        if Some(m) != own
            && let Some(why) = hub.guarded_machine(m).await?
        {
            if let Some(request) = hub.lends_computer(caller.id, m).await? {
                access = Some(request);
                continue;
            }
            bail!("{why}, so only manager threads can start threads there from another machine");
        }
    }
    if access.is_none() {
        still_lent(hub, caller).await?;
    }
    Ok(access)
}

async fn list_projects(hub: &HubRef) -> Result<Value> {
    let machines = hub.db().machines().await?;
    let settings = hub.settings();
    let temporary: Vec<&Machine> = machines
        .iter()
        .filter(|m| crate::providers::counts_toward_temporary_limit(m))
        .collect();
    let in_use_total = temporary.len();
    let mut list = Vec::new();
    for p in hub.projects().await? {
        let env = env_of(hub, &p).await;
        let in_use = temporary.iter().filter(|m| m.project == Some(p.id)).count();
        list.push(json!({
                "name": p.name,
                "icon": p.icon,
                "temporary_machines": {
                    "in_use": in_use,
                    "limit": settings.max_temporary_machines_per_project,
                    "in_use_total": in_use_total,
                    "limit_total": settings.max_temporary_machines_total,
                },
                "runs_on": if !hub.providers().get(&p.provider).is_some_and(|x| x.creates_machines()) {
                    p.default_machine.and_then(|m| machines.iter().find(|x| x.id == m)).map(|m| m.name.clone()).unwrap_or_else(|| p.provider.clone())
                } else {
                    p.provider.clone()
                },
                "kind": p.kind,
                "size": p.size,
                "disk_gb": p.disk_gb,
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

enum IconUpdate {
    Keep,
    Remove,
    Set(Vec<u8>),
}

async fn icon_update(hub: &HubRef, caller: &Thread, input: &Value) -> Result<IconUpdate> {
    let icon = match input.get("icon") {
        None | Some(Value::Null) => return Ok(IconUpdate::Keep),
        Some(Value::String(s)) => s.as_str(),
        Some(_) => bail!("icon must be a file path string or empty string to remove it"),
    };
    if icon.is_empty() {
        return Ok(IconUpdate::Remove);
    }
    let (full, machine) = hub.file_source(caller.id, icon).await?;
    let raw = hub
        .runner_request(
            machine,
            RunnerRequest::ReadFile {
                path: full,
                max_bytes: crate::hub::MAX_PROJECT_ICON_BYTES as u64,
            },
        )
        .await
        .map_err(|e| {
            let message = format!("{e:#}");
            let lower = message.to_ascii_lowercase();
            if lower.contains("no such file")
                || lower.contains("not found")
                || lower.contains("there's no")
            {
                anyhow!("{icon} was not found on this thread's machine: {message}")
            } else {
                anyhow!("couldn't read {icon} from this thread's machine: {message}")
            }
        })?;
    if raw["truncated"].as_bool().unwrap_or(false)
        || raw["size"].as_u64().unwrap_or(0) > crate::hub::MAX_PROJECT_ICON_BYTES as u64
    {
        bail!("a project icon is at most 2 MB");
    }
    let bytes = if let Some(b64) = raw["base64"].as_str() {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(b64.as_bytes())
            .map_err(|_| anyhow!("the project icon didn't arrive whole"))?
    } else if let Some(text) = raw["text"].as_str() {
        text.as_bytes().to_vec()
    } else {
        bail!("the project icon didn't arrive whole");
    };
    crate::hub::check_project_icon(&bytes)?;
    Ok(IconUpdate::Set(bytes))
}

async fn update_project(hub: &HubRef, caller: &Thread, p: Project, input: &Value) -> Result<Value> {
    let icon = icon_update(hub, caller, input).await?;
    update_project_with_icon(hub, p, input, icon).await
}

async fn update_project_with_icon(
    hub: &HubRef,
    p: Project,
    input: &Value,
    icon: IconUpdate,
) -> Result<Value> {
    let opt = |k: &str| input[k].as_str().map(String::from);
    let disk_gb = match input.get("disk_gb") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or_else(|| anyhow!("disk_gb must be a whole number of GB"))?,
        ),
    };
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
                disk_gb,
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
    let p = match icon {
        IconUpdate::Keep => p,
        IconUpdate::Remove => hub.remove_project_icon(p.id).await?,
        IconUpdate::Set(bytes) => hub.set_project_icon(p.id, bytes).await?,
    };
    let env = env_of(hub, &p).await;
    Ok(json!({
        "name": p.name,
        "icon": p.icon,
        "provider": p.provider,
        "kind": p.kind,
        "size": p.size,
        "disk_gb": p.disk_gb,
        "repos": p.repos.iter().map(|r| r.github.clone().unwrap_or_else(|| r.name.clone())).collect::<Vec<_>>(),
        "rules": p.rules,
        "tools": p.tools,
        "packages": p.packages,
        "script": p.script,
        "env": env,
        "allow_main": p.allow_main,
    }))
}
