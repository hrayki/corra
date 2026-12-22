use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::reply::{AgentSessions, AgentSignIn, Imported};
use corra_proto::runner::{AgentEnv, RunnerRequest};
use corra_proto::*;
use serde::Deserialize;

use crate::hub::{Hub, HubRef};

const LISTED: usize = 300;
const LISTING_FOR: Duration = Duration::from_secs(90);
const BRINGING_IN_FOR: Duration = Duration::from_secs(180);
const SIGNING_IN_FOR: Duration = Duration::from_secs(90);
const FINISHING_SIGN_IN_FOR: Duration = Duration::from_secs(120);

fn same_folder(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

fn project_at(projects: &[Project], machine: MachineId, cwd: &str) -> Option<Project> {
    projects
        .iter()
        .find(|p| {
            p.default_machine == Some(machine)
                && p.path.as_deref().is_some_and(|x| same_folder(x, cwd))
        })
        .cloned()
}

async fn awake(hub: &HubRef, machine: MachineId, so: &str) -> Result<()> {
    if hub.runner_connected(machine) {
        return Ok(());
    }
    let name = hub
        .db()
        .machine(machine)
        .await?
        .map_or_else(|| "That machine".to_string(), |m| m.name);
    bail!("{name} isn't running, so Corra can't {so}; wake it or pick another machine")
}

pub async fn sign_in(hub: &HubRef, machine: MachineId, agent: AgentKind) -> Result<AgentSignIn> {
    awake(hub, machine, "sign in there").await?;
    let attempt = new_id().to_string();
    let env = hub.agent_env_for_machine(agent, machine).await?;
    let started = hub
        .runner_request_timeout(
            machine,
            RunnerRequest::AgentSignIn {
                id: attempt.clone(),
                agent,
                env,
            },
            SIGNING_IN_FOR,
        )
        .await?;
    let url = started["url"]
        .as_str()
        .ok_or_else(|| anyhow!("{} didn't give a sign-in link", agent.name()))?
        .to_string();
    Ok(AgentSignIn { attempt, url })
}

pub async fn finish_sign_in(
    hub: &HubRef,
    machine: MachineId,
    attempt: String,
    code: String,
) -> Result<()> {
    awake(hub, machine, "sign in there").await?;
    hub.runner_request_timeout(
        machine,
        RunnerRequest::AgentSignInCode { id: attempt, code },
        FINISHING_SIGN_IN_FOR,
    )
    .await?;
    Ok(())
}

pub async fn cancel_sign_in(hub: &HubRef, machine: MachineId, attempt: String) -> Result<()> {
    if hub.runner_connected(machine) {
        hub.runner_request(machine, RunnerRequest::AgentSignInStop { id: attempt })
            .await?;
    }
    Ok(())
}

pub async fn sessions(hub: &HubRef, machine: MachineId) -> Result<AgentSessions> {
    awake(hub, machine, "see its sessions").await?;
    let known: HashSet<(AgentKind, String)> = hub
        .db()
        .threads()
        .await?
        .into_iter()
        .filter_map(|t| Some((t.agent, t.session_id?)))
        .collect();
    let mut agents = vec![];
    for agent in AgentKind::ALL {
        agents.push(AgentEnv {
            agent,
            env: hub.agent_env_for_machine(agent, machine).await?,
        });
    }
    let mut found: AgentSessions = serde_json::from_value(
        hub.runner_request_timeout(
            machine,
            RunnerRequest::AgentSessions { agents },
            LISTING_FOR,
        )
        .await?,
    )?;
    found
        .sessions
        .retain(|s| valid_session_id(&s.id) && !known.contains(&(s.agent, s.id.clone())));
    found.sessions.truncate(LISTED);
    let projects = hub.db().projects().await?;
    for s in &mut found.sessions {
        s.project = project_at(&projects, machine, &s.cwd).map(|p| p.id);
    }
    Ok(found)
}

#[derive(Deserialize)]
struct Brought {
    cwd: String,
    title: String,
    updated_at: i64,
    history: Vec<(i64, Event)>,
}

pub struct Wanted {
    pub machine: MachineId,
    pub agent: AgentKind,
    pub session: String,
    pub project: Option<ProjectId>,
}

async fn chosen(hub: &HubRef, w: &Wanted) -> Result<Option<Project>> {
    let Some(id) = w.project else {
        return Ok(None);
    };
    let m = hub
        .db()
        .machine(w.machine)
        .await?
        .ok_or_else(|| anyhow!("no such machine"))?;
    hub.db()
        .project(id)
        .await?
        .filter(|p| p.default_machine == Some(m.id) || m.project == Some(p.id))
        .map(Some)
        .ok_or_else(|| anyhow!("that project doesn't run on this machine"))
}

async fn landing(hub: &HubRef, w: &Wanted, cwd: &str) -> Result<Project> {
    let projects = hub.db().projects().await?;
    if let Some(p) = project_at(&projects, w.machine, cwd) {
        return Ok(p);
    }
    let m = hub
        .db()
        .machine(w.machine)
        .await?
        .ok_or_else(|| anyhow!("no such machine"))?;
    if hub.paired(&m) {
        return hub.computer_project(m.id).await;
    }
    m.project
        .and_then(|id| projects.into_iter().find(|p| p.id == id))
        .ok_or_else(|| {
            anyhow!(
                "no project runs on {}; pick one to bring the session into",
                m.name
            )
        })
}

pub async fn session(hub: &HubRef, w: Wanted) -> Result<Imported> {
    if !valid_session_id(&w.session) {
        bail!("that isn't a valid session id");
    }
    awake(hub, w.machine, "see its sessions").await?;
    let chosen = chosen(hub, &w).await?;
    let v = hub
        .runner_request_timeout(
            w.machine,
            RunnerRequest::ImportSession {
                agent: w.agent,
                session: w.session.clone(),
                cwd: chosen.as_ref().map(Hub::project_cwd),
                env: hub.agent_env_for_machine(w.agent, w.machine).await?,
            },
            BRINGING_IN_FOR,
        )
        .await?;
    let b: Brought = serde_json::from_value(v)?;
    let p = match chosen {
        Some(p) => p,
        None => landing(hub, &w, &b.cwd).await?,
    };
    let now = now_ms();
    let mut events = stored(b.history, now);
    events.push(StoredEvent {
        seq: events.len() as i64 + 1,
        ts: now,
        event: Event::Notice {
            level: NoticeLevel::Info,
            text: format!(
                "Brought in from {}. The next message carries on the same session.",
                w.agent.name()
            ),
        },
    });
    let last = if b.updated_at > 0 { b.updated_at } else { now };
    let old = hub
        .auto_settle_days()
        .is_some_and(|days| now - last >= days * 86_400_000);
    let settings = hub
        .fit_settings(w.agent, &Hub::project_defaults(&p, w.agent), w.agent, None)
        .await?;
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: b.title,
        agent: w.agent,
        machine: Some(w.machine),
        session_id: Some(w.session),
        cwd: b.cwd,
        settings: settings.settings,
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: events.first().map(|e| e.ts).unwrap_or(now),
        updated_at: last,
        pinned_at: None,
        settled_at: old.then_some(now),
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    for e in &mut events {
        hub.confirm_images(&mut e.event).await?;
    }
    let t = hub.admit_thread(t, None).await?;
    hub.db().insert_imported_events(t.id, events).await?;
    if let Some(stored) = hub.db().thread(t.id).await? {
        hub.publish_thread(&stored);
    }
    Ok(Imported {
        thread: t.id,
        project: p.id,
    })
}

fn stored(history: Vec<(i64, Event)>, now: i64) -> Vec<StoredEvent> {
    history
        .into_iter()
        .enumerate()
        .map(|(i, (ts, event))| StoredEvent {
            seq: i as i64 + 1,
            ts: if ts > 0 { ts } else { now },
            event,
        })
        .collect()
}
