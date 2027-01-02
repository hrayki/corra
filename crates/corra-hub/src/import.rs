use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::reply::{AgentSessions, AgentSignIn, Brought, FoundSession};
use corra_proto::runner::{AgentEnv, RunnerRequest};
use corra_proto::*;
use rusqlite::{Connection, params};

use crate::hub::{Hub, HubRef};

const LISTING_FOR: Duration = Duration::from_secs(90);
const BRINGING_IN_FOR: Duration = Duration::from_secs(300);
const SIGNING_IN_FOR: Duration = Duration::from_secs(90);
const FINISHING_SIGN_IN_FOR: Duration = Duration::from_secs(120);
const WAITING_FOR_A_DEVICE: Duration = Duration::from_secs(16 * 60);
const LOOK_AGAIN_MS: i64 = 86_400_000;

#[derive(Default)]
pub struct Outsiders {
    known: Mutex<HashMap<MachineId, Seen>>,
    busy: Mutex<HashMap<MachineId, Arc<tokio::sync::Mutex<()>>>>,
    arriving: Mutex<HashMap<ThreadId, MachineId>>,
}

#[derive(Debug, Clone, Default)]
struct Seen {
    at: i64,
    outside: Outside,
}

struct Arriving<'a>(&'a Outsiders, ThreadId);

impl Drop for Arriving<'_> {
    fn drop(&mut self) {
        self.0.arriving.lock().unwrap().remove(&self.1);
    }
}

impl Outsiders {
    pub fn of(&self, machine: MachineId) -> Option<Outside> {
        self.seen(machine).map(|s| s.outside)
    }

    pub fn arriving_from(&self, thread: ThreadId) -> Option<MachineId> {
        self.arriving.lock().unwrap().get(&thread).copied()
    }

    pub fn missed(&self, machine: MachineId, agent: AgentKind) -> bool {
        self.seen(machine)
            .is_some_and(|s| s.outside.missed.iter().any(|m| m.agent == agent))
    }

    fn seen(&self, machine: MachineId) -> Option<Seen> {
        self.known.lock().unwrap().get(&machine).cloned()
    }

    fn busy(&self, machine: MachineId) -> Arc<tokio::sync::Mutex<()>> {
        self.busy
            .lock()
            .unwrap()
            .entry(machine)
            .or_default()
            .clone()
    }

    fn arrives(&self, thread: ThreadId, from: MachineId) -> Arriving<'_> {
        self.arriving.lock().unwrap().insert(thread, from);
        Arriving(self, thread)
    }
}

pub async fn remember(hub: &HubRef) -> Result<()> {
    let known = hub.db().read(remembered).await?;
    hub.outsiders().known.lock().unwrap().extend(
        known
            .into_iter()
            .filter_map(|(id, seen)| Some((id.parse().ok()?, seen))),
    );
    Ok(())
}

fn remembered(c: &Connection) -> rusqlite::Result<Vec<(String, Seen)>> {
    c.prepare(
        "SELECT machine, looked_at, count, asks, done, total, failed, missed FROM outside_threads",
    )?
    .query_map([], |r| {
        let machine: String = r.get(0)?;
        let total: Option<u32> = r.get(5)?;
        let missed: String = r.get(7)?;
        Ok((
            machine,
            Seen {
                at: r.get(1)?,
                outside: Outside {
                    count: r.get(2)?,
                    asks: r.get(3)?,
                    looking: false,
                    bringing: total
                        .map(|total| {
                            Ok::<_, rusqlite::Error>(Bringing {
                                done: r.get(4)?,
                                total,
                            })
                        })
                        .transpose()?,
                    failed: r.get(6)?,
                    missed: serde_json::from_str(&missed).unwrap_or_default(),
                },
            },
        ))
    })?
    .collect()
}

async fn change(hub: &HubRef, machine: MachineId, f: impl FnOnce(&mut Seen)) -> Result<()> {
    let seen = {
        let mut known = hub.outsiders().known.lock().unwrap();
        let seen = known.entry(machine).or_default();
        f(seen);
        seen.clone()
    };
    hub.db()
        .write(move |c| {
            let o = &seen.outside;
            c.execute(
                "INSERT OR REPLACE INTO outside_threads (machine, looked_at, count, asks, done, total, failed, missed)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    machine.to_string(),
                    seen.at,
                    o.count,
                    o.asks,
                    o.bringing.map(|b| b.done),
                    o.bringing.map(|b| b.total),
                    o.failed,
                    serde_json::to_string(&o.missed)?,
                ],
            )?;
            anyhow::Ok(())
        })
        .await?;
    hub.publish_machine(machine).await;
    Ok(())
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
    bail!("{name} isn't connected, so Corra can't {so}")
}

pub async fn sign_in(hub: &HubRef, machine: MachineId, agent: AgentKind) -> Result<AgentSignIn> {
    awake(hub, machine, "sign in there").await?;
    let attempt = new_id().to_string();
    let launch = hub.agent_launch(agent, machine, None).await?;
    let started = hub
        .runner_request_timeout(
            machine,
            RunnerRequest::AgentSignIn {
                id: attempt.clone(),
                agent,
                launch,
            },
            SIGNING_IN_FOR,
        )
        .await?;
    let url = started["url"]
        .as_str()
        .ok_or_else(|| anyhow!("{} didn't give a sign-in link", agent.name()))?
        .to_string();
    Ok(AgentSignIn {
        attempt,
        url,
        code: started["code"].as_str().map(String::from),
        expires_at: started["expires_at"].as_i64(),
    })
}

pub async fn finish_sign_in(
    hub: &HubRef,
    machine: MachineId,
    attempt: String,
    code: String,
) -> Result<()> {
    awake(hub, machine, "sign in there").await?;
    let wait = if code.is_empty() {
        WAITING_FOR_A_DEVICE
    } else {
        FINISHING_SIGN_IN_FOR
    };
    hub.runner_request_timeout(
        machine,
        RunnerRequest::AgentSignInCode { id: attempt, code },
        wait,
    )
    .await?;
    look_soon(hub, machine);
    Ok(())
}

pub async fn cancel_sign_in(hub: &HubRef, machine: MachineId, attempt: String) -> Result<()> {
    if hub.runner_connected(machine) {
        hub.runner_request(machine, RunnerRequest::AgentSignInStop { id: attempt })
            .await?;
    }
    Ok(())
}

async fn computer(hub: &HubRef, machine: MachineId) -> Result<Machine> {
    hub.db()
        .machine(machine)
        .await?
        .filter(|m| hub.paired(m))
        .ok_or_else(|| anyhow!("that isn't a paired computer"))
}

async fn found(hub: &HubRef, machine: MachineId) -> Result<AgentSessions> {
    let mut agents = vec![];
    for agent in AgentKind::ALL {
        agents.push(AgentEnv {
            agent,
            launch: hub.agent_launch(agent, machine, None).await?,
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
    let known = hub.db().read(known_sessions).await?;
    found
        .sessions
        .retain(|s| valid_session_id(&s.id) && !known.contains(&(s.agent, s.id.clone())));
    Ok(found)
}

fn known_sessions(c: &Connection) -> rusqlite::Result<HashSet<(AgentKind, String)>> {
    Ok(c.prepare("SELECT agent, session FROM known_sessions")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|(agent, session)| Some((AgentKind::parse(&agent)?, session)))
        .collect())
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn asks(first_look: bool, known: &Outside, found: &AgentSessions) -> bool {
    if first_look {
        return !found.sessions.is_empty();
    }
    let was_missed = |agent| known.missed.iter().any(|m| m.agent == agent);
    known.bringing.is_none()
        && (known.asks && !found.sessions.is_empty()
            || found.sessions.iter().any(|s| was_missed(s.agent)))
}

pub async fn look(hub: &HubRef, machine: MachineId) -> Result<()> {
    computer(hub, machine).await?;
    awake(hub, machine, "look for threads there").await?;
    let busy = hub.outsiders().busy(machine);
    let Ok(_alone) = busy.try_lock() else {
        return Ok(());
    };
    look_now(hub, machine).await
}

async fn look_now(hub: &HubRef, machine: MachineId) -> Result<()> {
    let before = hub.outsiders().seen(machine);
    if before.is_some() {
        change(hub, machine, |s| s.outside.looking = true).await?;
    }
    let listed = found(hub, machine).await;
    let found = match listed {
        Ok(found) => found,
        Err(e) => {
            if before.is_some() {
                change(hub, machine, |s| s.outside.looking = false).await?;
            }
            return Err(e);
        }
    };
    change(hub, machine, |s| {
        s.at = now_ms();
        s.outside = Outside {
            count: count(found.sessions.len()),
            asks: asks(before.is_none(), &s.outside, &found),
            bringing: s.outside.bringing,
            failed: s
                .outside
                .failed
                .take()
                .filter(|_| !found.sessions.is_empty()),
            missed: found.missed,
            ..Default::default()
        };
    })
    .await
}

fn look_soon(hub: &HubRef, machine: MachineId) {
    let hub = hub.clone();
    tokio::spawn(async move {
        if let Err(e) = look(&hub, machine).await {
            tracing::info!(%machine, "couldn't look for threads from outside Corra: {e:#}");
        }
    });
}

pub fn agent_ready(hub: &HubRef, machine: MachineId, agent: AgentKind) {
    if hub.outsiders().missed(machine, agent) {
        look_soon(hub, machine);
    }
}

pub fn computer_connected(hub: &HubRef, machine: MachineId) {
    let hub = hub.clone();
    tokio::spawn(async move {
        let paired = computer(&hub, machine).await.is_ok();
        let asked = RunnerRequest::AgentSessions { agents: vec![] };
        if !paired || !hub.runner_knows(machine, &asked) {
            return;
        }
        let stale = |s: &Seen| !s.outside.missed.is_empty() && now_ms() - s.at > LOOK_AGAIN_MS;
        match hub.outsiders().seen(machine) {
            Some(s) if s.outside.bringing.is_some() => carry_on(&hub, machine),
            Some(s) if !stale(&s) => {}
            Some(_) | None => look_soon(&hub, machine),
        }
    });
}

pub async fn leave(hub: &HubRef, machine: MachineId) -> Result<()> {
    computer(hub, machine).await?;
    change(hub, machine, |s| s.outside.asks = false).await
}

pub async fn bring(hub: &HubRef, machine: MachineId) -> Result<()> {
    computer(hub, machine).await?;
    awake(hub, machine, "bring its threads in").await?;
    change(hub, machine, |s| {
        s.outside.asks = false;
        s.outside.failed = None;
        s.outside.bringing.get_or_insert(Bringing {
            done: 0,
            total: s.outside.count,
        });
    })
    .await?;
    carry_on(hub, machine);
    Ok(())
}

fn carry_on(hub: &HubRef, machine: MachineId) {
    let hub = hub.clone();
    tokio::spawn(async move {
        let busy = hub.outsiders().busy(machine);
        let _alone = busy.lock().await;
        let wanted = |s: Seen| s.outside.bringing.is_some();
        if !hub.outsiders().seen(machine).is_some_and(wanted) {
            return;
        }
        if let Err(e) = bring_all(&hub, machine).await {
            tracing::warn!(%machine, "stopped bringing threads in: {e:#}");
            if hub.runner_connected(machine) {
                let why = format!("{e:#}");
                let stopped = change(&hub, machine, |s| {
                    s.outside.bringing = None;
                    s.outside.failed = Some(why);
                })
                .await;
                if let Err(e) = stopped {
                    tracing::warn!(%machine, "couldn't note that: {e:#}");
                }
            }
        }
    });
}

async fn bring_all(hub: &HubRef, machine: MachineId) -> Result<()> {
    let found = found(hub, machine).await?;
    let left = count(found.sessions.len());
    change(hub, machine, |s| {
        let done = s.outside.bringing.map_or(0, |b| b.done);
        s.outside.missed = found.missed;
        s.outside.count = left;
        s.outside.bringing = Some(Bringing {
            done,
            total: done + left,
        });
    })
    .await?;
    let mut lanes: HashMap<AgentKind, Vec<FoundSession>> = HashMap::new();
    for s in found.sessions {
        lanes.entry(s.agent).or_default().push(s);
    }
    let lanes = lanes
        .into_values()
        .map(|list| bring_lane(hub, machine, list));
    let failed: Vec<String> = futures_util::future::try_join_all(lanes)
        .await?
        .into_iter()
        .flatten()
        .collect();
    change(hub, machine, |s| {
        s.at = now_ms();
        s.outside.count = count(failed.len());
        s.outside.bringing = None;
        s.outside.failed = failed.into_iter().next();
    })
    .await
}

async fn bring_lane(
    hub: &HubRef,
    machine: MachineId,
    list: Vec<FoundSession>,
) -> Result<Vec<String>> {
    let mut failed = vec![];
    for s in list {
        let (agent, id) = (s.agent, s.id.clone());
        if let Err(e) = bring_one(hub, machine, s).await {
            if !hub.runner_connected(machine) {
                bail!("the computer went away");
            }
            tracing::warn!(%machine, session = id, "couldn't bring in a {} thread: {e:#}", agent.name());
            failed.push(format!("{}: {e:#}", agent.name()));
        }
        change(hub, machine, |s| {
            if let Some(b) = &mut s.outside.bringing {
                b.done += 1;
            }
        })
        .await?;
    }
    Ok(failed)
}

fn same_folder(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

fn landing(projects: &[Project], machine: MachineId, s: &FoundSession) -> Option<Project> {
    let here = |p: &&Project| {
        p.default_machine == Some(machine)
            && p.path.as_deref().is_some_and(|x| same_folder(x, &s.cwd))
    };
    if let Some(p) = projects.iter().find(here) {
        return Some(p.clone());
    }
    let repo = s.repo.as_deref()?;
    let mut with = projects.iter().filter(|p| {
        p.repos.iter().any(|r| {
            r.github
                .as_deref()
                .is_some_and(|g| g.eq_ignore_ascii_case(repo))
        })
    });
    let only = with.next()?;
    with.next().is_none().then(|| only.clone())
}

async fn bring_one(hub: &HubRef, machine: MachineId, s: FoundSession) -> Result<()> {
    let mut projects = hub.db().projects().await?;
    projects.retain(|p| !p.trusted);
    let p = match landing(&projects, machine, &s) {
        Some(p) => p,
        None => hub.computer_project(machine).await?,
    };
    let stays = p.default_machine == Some(machine);
    let thread = new_id();
    let _arriving = hub.outsiders().arrives(thread, machine);
    let (agent, session, repo) = (s.agent, s.id.clone(), s.repo.clone());
    let answer = hub
        .runner_request_timeout(
            machine,
            RunnerRequest::BringSession {
                thread,
                session: s,
                elsewhere: !stays,
                launch: hub.agent_launch(agent, machine, None).await?,
            },
            BRINGING_IN_FOR,
        )
        .await?;
    let b: Brought = serde_json::from_value(answer)?;
    if b.files.is_empty() {
        return hub
            .db()
            .write(move |c| {
                c.execute(
                    "INSERT OR IGNORE INTO known_sessions (agent, session) VALUES (?1, ?2)",
                    params![agent.as_str(), session],
                )
            })
            .await
            .map(|_| ());
    }
    let now = now_ms();
    let last = if b.updated_at > 0 { b.updated_at } else { now };
    let old = hub
        .auto_settle_days()
        .is_some_and(|days| now - last >= days * 86_400_000);
    let settings = hub
        .fit_settings(agent, &Hub::project_defaults(&p, agent), agent, None)
        .await?;
    let mut events = stored(b.history, now);
    for e in &mut events {
        hub.confirm_images(&mut e.event).await?;
    }
    let t = Thread {
        id: thread,
        project: p.id,
        title: b.title,
        agent,
        machine: if stays {
            Some(machine)
        } else {
            p.default_machine
        },
        session_id: Some(session),
        cwd: if stays { b.cwd } else { Hub::project_cwd(&p) },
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
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
    };
    hub.keep_brought(t, events, b.files, repo).await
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
