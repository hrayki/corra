use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::app::HubToApp;
use corra_proto::runner::RunnerRequest;
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};

use super::notes::{Note, When};
use super::requests::RequestId;
use super::runner::{Followed, NoAnswer, follow_event};
use super::{Hub, Outbound};
use crate::access::{Told, told};
use crate::db::{append_in, machine_by_id, project_by_id, save_project};
use corra_core::clock::Clock;
use corra_core::{Readable, from_json, json, opt_uuid, uuid};

const MAX_WAITING: usize = 5;
const HOUR_MS: i64 = 3_600_000;
const SAME_HOURS_MS: i64 = HOUR_MS / 2;
const ALWAYS_FILE_MS: i64 = 24 * HOUR_MS;
const OLD_APP: &str = "This app is older than the hub and can't show this request. Update Corra Desktop, or reload the page in a browser.";

#[derive(Debug, Clone)]
pub struct Grant {
    pub request: String,
    pub thread: ThreadId,
    pub ask: AccessAsk,
    pub always: bool,
    pub until: i64,
    missed: bool,
    placed: Option<MachineId>,
}

pub struct Asked {
    pub ask: AccessAsk,
    pub hours_given: bool,
}

const GRANT: &str = "SELECT g.request, g.thread, g.ask, g.always, g.until, g.missed, g.placed FROM access_grants g JOIN threads t ON t.id = g.thread";
const LIVE: &str = "g.until > ?1 AND t.settled_at IS NULL AND t.hidden_at IS NULL";
const WAITING: &str =
    "SELECT a.id, a.thread, a.input FROM approvals a WHERE a.action = 'access.request'";
const FAMILY: &str = "WITH RECURSIVE
   up(id) AS (SELECT ?1 UNION SELECT t.started_by FROM threads t JOIN up ON t.id = up.id WHERE t.started_by IS NOT NULL),
   family(id) AS (SELECT id FROM up UNION SELECT t.id FROM threads t JOIN family f ON t.started_by = f.id),
   own(project) AS (SELECT project FROM threads WHERE id = ?1)";
const NEXT_NTH: &str = "(SELECT 1 + max((SELECT coalesce(max(nth), 0) FROM access_refusals), (SELECT coalesce(max(nth), 0) FROM access_wrote)))";
const LOST_BY_PROJECT: &str = "g.always = 1 AND EXISTS (
   SELECT 1 FROM json_each(g.ask, '$.things') x JOIN projects p ON p.id = t.project
    WHERE CASE json_extract(x.value, '$.kind')
          WHEN 'env' THEN json_extract(x.value, '$.key') NOT IN (SELECT value FROM json_each(p.env))
          WHEN 'repo' THEN NOT EXISTS (SELECT 1 FROM json_each(p.repos) r
                            WHERE lower(json_extract(r.value, '$.github')) = lower(json_extract(x.value, '$.repo')))
          END)";

const ALLOWED_IN: &str = "SELECT json_extract(q.data, '$.id') FROM events q INDEXED BY events_by_kind
 WHERE q.thread = ?1 AND q.kind = 'request' AND json_extract(q.data, '$.request.action') = ?2
   AND (SELECT json_extract(a.data, '$.response.type') = 'allow' AND NOT json_extract(a.data, '$.response.always')
          FROM events a INDEXED BY events_by_kind
         WHERE a.thread = ?1 AND a.kind = 'request_resolved' AND json_extract(a.data, '$.id') = json_extract(q.data, '$.id')
         ORDER BY a.seq DESC LIMIT 1)";

fn row_grant(r: &rusqlite::Row) -> rusqlite::Result<Grant> {
    Ok(Grant {
        request: r.get(0)?,
        thread: uuid(r.get(1)?),
        ask: from_json(2, r.get(2)?)?,
        always: r.get(3)?,
        until: r.get(4)?,
        missed: r.get(5)?,
        placed: opt_uuid(r.get(6)?),
    })
}

impl Grant {
    fn covers(&self, things: &[AccessThing]) -> bool {
        things.iter().all(|t| self.ask.things.contains(t))
    }

    pub fn file(&self) -> Option<String> {
        let id = self.request.strip_prefix(HUB_REQUEST)?;
        self.ask
            .things
            .iter()
            .any(|t| matches!(t, AccessThing::Env { .. }))
            .then(|| format!("{id}.env"))
    }
}

pub(super) fn asked_access(
    c: &Connection,
    thread: ThreadId,
    request: &str,
) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM events INDEXED BY events_by_kind
           WHERE thread = ?1 AND kind = 'request' AND json_extract(data, '$.id') = ?2
             AND json_extract(data, '$.request.action') = ?3)",
        [&thread.to_string(), request, ACCESS_REQUEST],
        |r| r.get(0),
    )
}

pub(super) fn is_access(event: &Event) -> bool {
    matches!(
        event,
        Event::Request { request: AgentRequest::HubAction { action, .. }, .. } if action == ACCESS_REQUEST
    )
}

#[derive(Debug, Clone)]
struct Waiting {
    request: String,
    thread: ThreadId,
    ask: AccessAsk,
}

fn row_waiting(r: &rusqlite::Row) -> rusqlite::Result<Waiting> {
    Ok(Waiting {
        request: r.get(0)?,
        thread: uuid(r.get(1)?),
        ask: from_json(2, r.get(2)?)?,
    })
}

fn room_for_one_more(waiting: &[Waiting]) -> Result<()> {
    if waiting.len() >= MAX_WAITING {
        bail!(
            "{MAX_WAITING} requests of this thread already wait for the user; carry on without this until they answer"
        );
    }
    Ok(())
}

struct Happened {
    clock: Clock,
    events: Vec<(ThreadId, StoredEvent, Followed)>,
    closed: Vec<String>,
    files: Vec<(MachineId, String)>,
    threads: BTreeSet<ThreadId>,
    ended: usize,
}

impl Happened {
    fn new(clock: Clock) -> Self {
        Happened {
            clock,
            events: vec![],
            closed: vec![],
            files: vec![],
            threads: BTreeSet::new(),
            ended: 0,
        }
    }

    fn resolve(
        &mut self,
        c: &mut Transaction,
        thread: ThreadId,
        id: &str,
        response: RequestResponse,
    ) -> Result<()> {
        c.execute("DELETE FROM approvals WHERE id = ?1", [id])?;
        let event = Event::RequestResolved {
            id: id.to_string(),
            response,
        };
        let now = now_ms();
        if let Some(stored) = append_in(c, thread, None, now, event)? {
            super::news::to_tell(c, thread, stored.seq, &stored.event)?;
            let followed = follow_event(c, thread, &stored, false, &self.clock.now(now))?;
            self.events.push((thread, stored, followed));
        }
        self.closed.push(id.to_string());
        self.threads.insert(thread);
        Ok(())
    }
}

fn end(
    c: &mut Transaction,
    h: &mut Happened,
    why: AccessEnd,
    which: &str,
    with: &[&dyn rusqlite::ToSql],
) -> Result<Vec<Grant>> {
    let ending = c
        .prepare(&format!("{GRANT} WHERE {which}"))?
        .query_map(with, row_grant)?
        .readable("the access that ends")?;
    for g in &ending {
        c.execute("DELETE FROM access_grants WHERE request = ?1", [&g.request])?;
        c.execute("UPDATE hub SET access_ends = access_ends + 1", [])?;
        h.ended += 1;
        h.threads.insert(g.thread);
        h.files.extend(g.placed.zip(g.file()));
        if g.always {
            continue;
        }
        let ended = RequestResponse::Cancelled { why: Some(why) };
        h.resolve(c, g.thread, &g.request, ended)?;
        if why != AccessEnd::Extended {
            Note::about_access(g.thread, told(&g.ask, Told::Ended(why))).keep(c, When::NextTurn)?;
            stop_hearing(c, g)?;
            close_repo_cards(c, h, g)?;
        }
    }
    Ok(ending)
}

fn stop_hearing(c: &Transaction, g: &Grant) -> Result<()> {
    let started: Vec<ThreadId> = c
        .prepare("SELECT thread FROM access_threads WHERE request = ?1")?
        .query_map([&g.request], |r| Ok(uuid(r.get(0)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for t in started {
        corra_core::threads::unfollow(c, t, g.thread)?;
        crate::batch::leave(c, t, g.thread)?;
    }
    Ok(())
}

fn live_in(c: &Connection, thread: ThreadId) -> rusqlite::Result<Vec<Grant>> {
    c.prepare(&format!(
        "{GRANT} WHERE {LIVE} AND g.thread = ?2 ORDER BY g.at"
    ))?
    .query_map(params![now_ms(), thread.to_string()], row_grant)?
    .readable("a thread's access")
}

pub(super) fn repo_lent(c: &Connection, thread: ThreadId, repo: &str) -> rusqlite::Result<bool> {
    let lends = |t: &AccessThing| matches!(t, AccessThing::Repo { repo: r, .. } if r.eq_ignore_ascii_case(repo));
    Ok(live_in(c, thread)?
        .iter()
        .any(|g| !g.always && g.ask.things.iter().any(lends)))
}

fn close_repo_cards(c: &mut Transaction, h: &mut Happened, g: &Grant) -> Result<()> {
    for thing in &g.ask.things {
        let AccessThing::Repo { repo, .. } = thing else {
            continue;
        };
        if repo_lent(c, g.thread, repo)? {
            continue;
        }
        let pushes = lent_push(g.thread, &format!("{}|", repo.to_lowercase()));
        c.execute(
            "DELETE FROM push_grants WHERE substr(key, 1, length(?1)) = ?1",
            [&pushes],
        )?;
        let cards: Vec<String> = c
            .prepare(
                "SELECT id FROM approvals WHERE thread = ?1 AND lower(json_extract(input, '$.lent')) = lower(?2)",
            )?
            .query_map([&g.thread.to_string(), repo], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in cards {
            h.resolve(c, g.thread, &id, RequestResponse::CANCELLED)?;
        }
    }
    Ok(())
}

pub(crate) fn lent_push(thread: ThreadId, key: &str) -> String {
    format!("{thread}|{key}")
}

fn close_waiting(
    c: &mut Transaction,
    h: &mut Happened,
    why: Option<AccessEnd>,
    threads: &str,
    with: &str,
) -> Result<()> {
    let waiting = c
        .prepare(&format!("{WAITING} AND a.thread IN ({threads})"))?
        .query_map([with], row_waiting)?
        .readable("the access threads wait for")?;
    for w in waiting {
        h.resolve(c, w.thread, &w.request, RequestResponse::Cancelled { why })?;
    }
    Ok(())
}

pub(super) fn note_user_wrote(c: &Connection, thread: ThreadId) -> rusqlite::Result<()> {
    let thread = thread.to_string();
    c.execute(
        &format!(
            "INSERT OR REPLACE INTO access_wrote (thread, nth) SELECT id, {NEXT_NTH} FROM threads WHERE id = ?1"
        ),
        [&thread],
    )?;
    c.execute("DELETE FROM access_refusals WHERE thread = ?1", [&thread])
        .map(drop)
}

fn refuse(
    c: &mut Transaction,
    h: &mut Happened,
    by: ThreadId,
    things: &[AccessThing],
) -> Result<()> {
    c.execute(
        &format!(
            "INSERT OR REPLACE INTO access_refusals (project, thread, thing, nth)
               SELECT t.project, t.id, x.value, {NEXT_NTH} FROM threads t, json_each(?2) x WHERE t.id = ?1"
        ),
        [
            by.to_string(),
            json(&things.iter().map(AccessThing::id).collect::<Vec<_>>()),
        ],
    )?;
    let waiting = c
        .prepare(&format!(
            "{FAMILY} {WAITING} AND (a.thread IN (SELECT id FROM family)
               OR a.thread IN (SELECT id FROM threads WHERE project IN (SELECT project FROM own)))"
        ))?
        .query_map([by.to_string()], row_waiting)?
        .readable("what a project and a thread's helpers ask for")?;
    for w in waiting {
        let no: Vec<AccessThing> = w
            .ask
            .things
            .iter()
            .filter(|t| things.iter().any(|n| n.id() == t.id()))
            .cloned()
            .collect();
        if no.is_empty() {
            continue;
        }
        let known = w.thread == by && no.len() == w.ask.things.len();
        let why = Some(AccessEnd::Refused);
        h.resolve(c, w.thread, &w.request, RequestResponse::Cancelled { why })?;
        if !known {
            Note::about_access(w.thread, told(&w.ask, Told::Closed(&no))).keep(c, When::Now)?;
        }
    }
    Ok(())
}

struct Decided {
    project: Option<Project>,
    refused_because: Option<String>,
}

fn changed_since(
    c: &Connection,
    t: &Thread,
    p: &Project,
    ask: &AccessAsk,
) -> Result<Option<String>> {
    if t.settled_at.is_some() || t.hidden_at.is_some() {
        return Ok(Some("The thread was settled".into()));
    }
    if p.trusted || p.name != ask.project {
        return Ok(Some("The thread's project changed since it asked".into()));
    }
    for thing in &ask.things {
        let same = match thing {
            AccessThing::Env { key, label, var } => c.query_row(
                "SELECT EXISTS (SELECT 1 FROM env_vars WHERE key = ?1 AND label = ?2 AND var = ?3)",
                [key, label, var],
                |r| r.get(0),
            )?,
            AccessThing::Repo { .. } => true,
            AccessThing::Computer { machine, name } => {
                machine_by_id(c, *machine)?.is_some_and(|m| {
                    m.name == *name
                        && !matches!(
                            m.status,
                            MachineStatus::Destroyed | MachineStatus::Destroying
                        )
                })
            }
        };
        if !same {
            return Ok(Some(format!(
                "{} was changed or removed since the thread asked for it",
                thing.named()
            )));
        }
    }
    Ok(None)
}

fn saved_env(c: &Connection) -> rusqlite::Result<Vec<EnvSecret>> {
    c.prepare("SELECT key, label, var FROM env_vars")?
        .query_map([], |r| {
            Ok(EnvSecret {
                key: r.get(0)?,
                label: r.get(1)?,
                var: r.get(2)?,
            })
        })?
        .collect()
}

fn join_project(c: &Transaction, mut p: Project, ask: &AccessAsk) -> Result<Project> {
    if !ask.always || !crate::access::can_be_always(&p, &ask.things, &saved_env(c)?) {
        bail!(
            "This can't be allowed for good. Allow it for a while, or change the project on its page."
        );
    }
    for thing in &ask.things {
        match thing {
            AccessThing::Env { key, .. } if !p.env.contains(key) => p.env.push(key.clone()),
            AccessThing::Repo { repo, .. } => {
                let has = |r: &Repo| {
                    r.github
                        .as_deref()
                        .is_some_and(|g| g.eq_ignore_ascii_case(repo))
                };
                if !p.repos.iter().any(has) {
                    p.repos.push(Repo {
                        name: repo.rsplit('/').next().unwrap_or(repo).to_string(),
                        github: Some(repo.clone()),
                    });
                }
            }
            AccessThing::Env { .. } | AccessThing::Computer { .. } => {}
        }
    }
    save_project(c, &p)?;
    Ok(p)
}

fn allow(
    c: &mut Transaction,
    h: &mut Happened,
    request: &str,
    t: &Thread,
    p: Project,
    ask: &AccessAsk,
    always: bool,
) -> Result<Option<Project>> {
    let now = now_ms();
    let has_env = ask
        .things
        .iter()
        .any(|t| matches!(t, AccessThing::Env { .. }));
    let project = always.then(|| join_project(c, p, ask)).transpose()?;
    let turn_open = corra_core::events::open_turn(c, t.id)?.is_some();
    if !always || (has_env && turn_open) {
        let lasts = if always {
            ALWAYS_FILE_MS
        } else {
            i64::from(ask.hours) * HOUR_MS
        };
        c.execute(
            "INSERT INTO access_grants (request, thread, ask, always, at, until) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![request, t.id.to_string(), json(ask), always, now, now + lasts],
        )?;
    }
    if !always {
        for g in live_in(c, t.id)?.iter().filter(|g| {
            !g.always && g.request != request && g.ask.things.iter().all(|t| ask.things.contains(t))
        }) {
            end(c, h, AccessEnd::Extended, "g.request = ?1", &[&g.request])?;
            c.execute(
                "UPDATE access_threads SET request = ?2 WHERE request = ?1",
                [&g.request, request],
            )?;
        }
    }
    let how = if always { Told::Always } else { Told::Allowed };
    Note {
        request: Some(request.to_string()),
        needs_grant: !always,
        ..Note::about_access(t.id, told(ask, how))
    }
    .keep(c, When::Now)?;
    Ok(project)
}

fn decide(
    c: &mut Transaction,
    h: &mut Happened,
    request: &str,
    thread: ThreadId,
    ask: &AccessAsk,
    response: RequestResponse,
) -> Result<Decided> {
    if c.execute("DELETE FROM approvals WHERE id = ?1", [request])? == 0 {
        bail!("That request is no longer waiting.");
    }
    let t = corra_core::threads::thread(c, thread)?.ok_or_else(|| anyhow!("no such thread"))?;
    let p = project_by_id(c, t.project)?.ok_or_else(|| anyhow!("no such project"))?;
    let mut out = Decided {
        project: None,
        refused_because: None,
    };
    if let Some(why) = changed_since(c, &t, &p, ask)? {
        h.resolve(c, thread, request, RequestResponse::CANCELLED)?;
        if t.settled_at.is_none() && t.hidden_at.is_none() {
            Note::about_access(thread, told(ask, Told::Changed(&why))).keep(c, When::Now)?;
        }
        out.refused_because = Some(why);
        return Ok(out);
    }
    h.resolve(c, thread, request, response.clone())?;
    if let RequestResponse::Allow { always } = response {
        out.project = allow(c, h, request, &t, p, ask, always)?;
    } else if let RequestResponse::Deny { .. } = response {
        Note::about_access(thread, told(ask, Told::Refused)).keep(c, When::Now)?;
        refuse(c, h, thread, &ask.things)?;
    } else {
        bail!("Allow the request or refuse it.");
    }
    Ok(out)
}

impl Hub {
    pub async fn live_access(&self, thread: ThreadId) -> Result<Vec<Grant>> {
        self.db.read(move |c| live_in(c, thread)).await
    }

    async fn lent(&self, thread: ThreadId) -> Result<Vec<(String, AccessThing)>> {
        Ok(self
            .live_access(thread)
            .await?
            .into_iter()
            .filter(|g| !g.always)
            .flat_map(|g| {
                let request = g.request;
                g.ask.things.into_iter().map(move |t| (request.clone(), t))
            })
            .collect())
    }

    pub async fn lent_repos(&self, thread: ThreadId) -> Result<Vec<(String, bool)>> {
        Ok(self
            .lent(thread)
            .await?
            .into_iter()
            .filter_map(|(_, t)| match t {
                AccessThing::Repo { repo, push } => Some((repo, push)),
                AccessThing::Env { .. } | AccessThing::Computer { .. } => None,
            })
            .collect())
    }

    pub async fn lends_computer(
        &self,
        thread: ThreadId,
        computer: MachineId,
    ) -> Result<Option<String>> {
        let lending = self.lent(thread).await?.into_iter().rfind(
            |(_, t)| matches!(t, AccessThing::Computer { machine, .. } if *machine == computer),
        );
        Ok(lending.map(|(request, _)| request))
    }

    pub async fn lends_thread(&self, asker: ThreadId, started: &Thread) -> Result<Option<String>> {
        let Some(request) = self.started_under(started.id).await? else {
            return Ok(None);
        };
        let lent = started.started_by == Some(asker)
            && self
                .live_grant(&request)
                .await?
                .is_some_and(|g| g.thread == asker);
        Ok(lent.then_some(request))
    }

    pub async fn closed_to(&self, reader: &Thread) -> Result<BTreeSet<ThreadId>> {
        let reader = reader.clone();
        self.db
            .read(move |c| {
                let lent: Vec<(ThreadId, Option<MachineId>, Option<ThreadId>, String)> = c
                    .prepare(
                        "SELECT t.id, t.machine, t.started_by, a.request FROM access_threads a JOIN threads t ON t.id = a.thread",
                    )?
                    .query_map([], |r| {
                        Ok((uuid(r.get(0)?), opt_uuid(r.get(1)?), opt_uuid(r.get(2)?), r.get(3)?))
                    })?
                    .readable("the threads started on lent computers")?;
                let visits = lent.iter().any(|(t, ..)| *t == reader.id);
                let live: Vec<String> = live_in(c, reader.id)?
                    .into_iter()
                    .map(|g| g.request)
                    .collect();
                Ok::<_, rusqlite::Error>(
                    lent.into_iter()
                        .filter(|(t, machine, by, request)| {
                            let lives_there = !visits && machine.is_some() && *machine == reader.machine;
                            let lent_now = *by == Some(reader.id) && live.contains(request);
                            *t != reader.id && !lives_there && !lent_now
                        })
                        .map(|(t, ..)| t)
                        .collect(),
                )
            })
            .await
    }

    pub async fn started_under(&self, thread: ThreadId) -> Result<Option<String>> {
        self.db
            .read(move |c| {
                c.query_row(
                    "SELECT request FROM access_threads WHERE thread = ?1",
                    [thread.to_string()],
                    |r| r.get(0),
                )
                .optional()
            })
            .await
    }

    pub async fn note_started_under(&self, thread: ThreadId, request: &str) -> Result<()> {
        let request = request.to_string();
        self.db
            .write(move |c| {
                c.execute(
                    "INSERT INTO access_threads (thread, request) VALUES (?1, ?2)",
                    [thread.to_string(), request],
                )
                .map(drop)
            })
            .await
    }

    async fn live_grant(&self, request: &str) -> Result<Option<Grant>> {
        let request = request.to_string();
        self.db
            .read(move |c| {
                c.query_row(
                    &format!("{GRANT} WHERE {LIVE} AND g.request = ?2"),
                    params![now_ms(), request],
                    row_grant,
                )
                .optional()
            })
            .await
    }

    pub async fn access_holds(&self, request: &str) -> Result<bool> {
        Ok(self.live_grant(request).await?.is_some())
    }

    pub(super) async fn access_files(&self, machine: MachineId) -> Result<Vec<String>> {
        let placed = self
            .db
            .read(move |c| {
                c.prepare(&format!("{GRANT} WHERE {LIVE} AND g.placed = ?2"))?
                    .query_map(params![now_ms(), machine.to_string()], row_grant)?
                    .readable("the access files of a machine")
            })
            .await?;
        Ok(placed.iter().filter_map(Grant::file).collect())
    }

    async fn access_on(&self, machine: MachineId) -> Result<Vec<Grant>> {
        self.db
            .read(move |c| {
                c.prepare(&format!("{GRANT} WHERE {LIVE} AND t.machine = ?2"))?
                    .query_map(params![now_ms(), machine.to_string()], row_grant)?
                    .readable("a machine's access")
            })
            .await
    }

    async fn waiting_access(&self, thread: ThreadId) -> Result<Vec<Waiting>> {
        self.db
            .read(move |c| {
                c.prepare(&format!("{WAITING} AND a.thread = ?1 ORDER BY a.id"))?
                    .query_map([thread.to_string()], row_waiting)?
                    .readable("the access a thread waits for")
            })
            .await
    }

    pub(super) async fn access_cards(&self, thread: ThreadId) -> Result<Vec<AccessCard>> {
        let waiting = self
            .waiting_access(thread)
            .await?
            .into_iter()
            .map(|w| AccessCard {
                request: w.request,
                ask: w.ask,
                until: None,
            });
        let live = self
            .live_access(thread)
            .await?
            .into_iter()
            .filter(|g| !g.always)
            .map(|g| AccessCard {
                request: g.request,
                ask: g.ask,
                until: Some(g.until),
            });
        Ok(live.chain(waiting).collect())
    }

    async fn publish_access(&self, thread: ThreadId) {
        self.publish_live_status(thread).await;
        match self.waiting_access(thread).await {
            Ok(waiting) => self.publish(Outbound::All(HubToApp::AsksAccess {
                thread,
                asks: !waiting.is_empty(),
            })),
            Err(e) => tracing::warn!(%thread, "couldn't read what the thread asks for: {e:#}"),
        }
    }

    pub async fn asking_access(&self) -> Vec<HubToApp> {
        let asking = self
            .db
            .read(|c| {
                c.prepare("SELECT DISTINCT thread FROM approvals WHERE action = ?1")?
                    .query_map([ACCESS_REQUEST], |r| Ok(uuid(r.get(0)?)))?
                    .readable("which threads ask for access")
            })
            .await
            .unwrap_or_else(|e| {
                tracing::warn!("couldn't read which threads ask for access: {e:#}");
                vec![]
            });
        asking
            .into_iter()
            .map(|thread| HubToApp::AsksAccess { thread, asks: true })
            .collect()
    }

    pub async fn user_wrote(&self, thread: ThreadId) -> Result<()> {
        self.db.write(move |c| note_user_wrote(c, thread)).await
    }

    async fn refused_before(
        &self,
        thread: ThreadId,
        things: &[AccessThing],
    ) -> Result<Vec<String>> {
        let refused: Vec<String> = self
            .db
            .read(move |c| {
                c.prepare(&format!(
                    "{FAMILY} SELECT thing FROM access_refusals
                      WHERE (thread IN (SELECT id FROM family) OR project IN (SELECT project FROM own))
                       AND nth > coalesce((SELECT nth FROM access_wrote WHERE thread = ?1), 0)"
                ))?
                .query_map([thread.to_string()], |r| r.get(0))?
                .readable("what the user refused")
            })
            .await?;
        Ok(things
            .iter()
            .filter(|t| refused.contains(&t.id()))
            .map(|t| t.named().to_string())
            .collect())
    }

    pub async fn may_ask_for(&self, thread: ThreadId, things: &[AccessThing]) -> Result<()> {
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if t.settled_at.is_some() || t.hidden_at.is_some() {
            bail!(
                "This thread is settled, so it can't ask for access. The user can reopen it by writing in it."
            );
        }
        let holds = |a: &AccessAsk| {
            things
                .iter()
                .all(|t| a.things.iter().any(|h| h.id() == t.id()))
        };
        if self
            .live_access(thread)
            .await?
            .iter()
            .any(|g| holds(&g.ask))
        {
            return Ok(());
        }
        let refused = self.refused_before(thread, things).await?;
        if !refused.is_empty() {
            bail!(
                "The user said no to {}. Don't ask again unless they write to you about it.",
                refused.join(" and ")
            );
        }
        let waiting = self.waiting_access(thread).await?;
        if waiting.iter().any(|w| holds(&w.ask)) {
            return Ok(());
        }
        room_for_one_more(&waiting)
    }

    pub async fn ask_access(
        self: &Arc<Self>,
        thread: ThreadId,
        turn: &str,
        asked: Asked,
    ) -> Result<Value> {
        let Asked { ask, hours_given } = asked;
        let one = self.requests.access.lock().await;
        self.may_ask_for(thread, &ask.things).await?;
        let lasts = i64::from(ask.hours) * HOUR_MS;
        let enough = now_ms() + lasts - (lasts / 4).min(SAME_HOURS_MS);
        let live =
            self.live_access(thread).await?.into_iter().find(|g| {
                !g.always && g.covers(&ask.things) && (!hours_given || enough <= g.until)
            });
        if let Some(g) = live {
            drop(one);
            return self.allowed_already(&g).await;
        }
        let refused = self.refused_before(thread, &ask.things).await?;
        if !refused.is_empty() {
            bail!(
                "You have {} for a while already, and the user said no to more. Don't ask again unless they write to you about it.",
                refused.join(" and ")
            );
        }
        let waiting = self.waiting_access(thread).await?;
        let covers = |w: &AccessAsk| ask.things.iter().all(|t| w.things.contains(t));
        let request = match waiting.iter().find(|w| covers(&w.ask)) {
            Some(w) => w.request.clone(),
            None => {
                room_for_one_more(&waiting)?;
                let turn = if turn.is_empty() {
                    self.db.open_turn(thread).await?.unwrap_or_default()
                } else {
                    turn.to_string()
                };
                let id = new_id();
                let shown = serde_json::to_value(&ask)?;
                self.open_approval(
                    id,
                    thread,
                    &turn,
                    ACCESS_REQUEST,
                    shown.clone(),
                    shown,
                    None,
                )
                .await?;
                self.publish_access(thread).await;
                RequestId::Hub(id).to_string()
            }
        };
        Ok(json!({
            "request": request,
            "status": "waiting",
            "next": "The user has a card to answer in the app, which can take hours. Carry on with everything that doesn't need this; a message tells you their answer.",
        }))
    }

    async fn allowed_already(&self, g: &Grant) -> Result<Value> {
        let placed = match (g.file(), self.machine_of(g.thread).await) {
            (None, _) => Ok(()),
            (Some(file), Some(machine)) => {
                let placed = self.place_file(g, machine, file).await;
                if placed.is_err() {
                    self.nudge_update(machine);
                }
                self.set_missed(&g.request, placed.is_err()).await?;
                placed
            }
            (Some(_), None) => Err(anyhow!("this thread has no machine")),
        };
        if !self.access_holds(&g.request).await? {
            bail!("This access has just ended.");
        }
        Ok(json!({
            "request": g.request,
            "status": "allowed",
            "time_left": crate::access::minutes((g.until - now_ms()) / 60_000),
            "how": crate::access::how_to_use(
                &g.ask,
                g.file().as_deref(),
                self.providers.hub_url.trim_end_matches('/'),
                placed.as_ref().map(drop),
            ),
        }))
    }

    pub(super) async fn answer_access(
        self: &Arc<Self>,
        thread: ThreadId,
        request: uuid::Uuid,
        response: RequestResponse,
        shown: Option<AccessAsk>,
    ) -> Result<()> {
        let wire = RequestId::Hub(request).to_string();
        let one = self.requests.access.lock().await;
        let Some(a) = self.approval(&wire).await.filter(|a| a.thread == thread) else {
            bail!("That request is no longer waiting.");
        };
        let ask: AccessAsk = serde_json::from_value(a.input)?;
        let shown = shown.ok_or_else(|| anyhow!(OLD_APP))?;
        if shown != ask {
            bail!(
                "This card doesn't show what the thread asked for. Reload the app and read it again."
            );
        }
        let clock = self.db.clock().clone();
        let (decided, happened) = self
            .db
            .write(move |tx| {
                let mut h = Happened::new(clock);
                let decided = decide(tx, &mut h, &wire, thread, &ask, response)?;
                Ok::<_, anyhow::Error>((decided, h))
            })
            .await?;
        drop(one);
        if let Some(p) = &decided.project {
            self.publish_project(p.id).await;
            self.reapply_setup(p.id, None).await;
        }
        self.carry_out(happened).await;
        match decided.refused_because {
            Some(why) => bail!("{why}, so Corra cancelled this request."),
            None => Ok(()),
        }
    }

    async fn carry_out(self: &Arc<Self>, h: Happened) -> Vec<tokio::task::JoinHandle<()>> {
        if h.ended > 0
            && let Err(e) = self.count_access_ends().await
        {
            tracing::warn!("couldn't count the access that ended: {e:#}");
        }
        let files = h
            .files
            .into_iter()
            .filter_map(|(machine, file)| self.end_file(machine, file))
            .collect();
        for id in h.closed.iter().filter_map(|id| RequestId::hub_id(id)) {
            if let Some(waiting) = self.requests.take(id) {
                waiting.cancel();
            }
        }
        for (thread, stored, followed) in h.events {
            if let Err(e) = Box::pin(self.appended(thread, stored, followed)).await {
                tracing::warn!(%thread, "couldn't follow up on access that changed: {e:#}");
            }
        }
        for thread in h.threads {
            self.publish_access(thread).await;
            let hub = self.clone();
            tokio::spawn(async move { hub.send_due_notes(thread).await });
            if let Err(e) = self.tell_running(thread).await {
                tracing::warn!(%thread, "couldn't tell the agent about its access: {e:#}");
            }
        }
        files
    }

    pub(super) async fn resolved(
        &self,
        thread: ThreadId,
        id: String,
        at: i64,
        response: RequestResponse,
    ) -> Result<()> {
        self.append(thread, None, at, Event::RequestResolved { id, response })
            .await
    }

    pub async fn computers(&self) -> Result<Vec<Machine>> {
        Ok(self
            .db
            .machines()
            .await?
            .into_iter()
            .filter(|m| {
                self.paired(m)
                    && !matches!(
                        m.status,
                        MachineStatus::Destroyed | MachineStatus::Destroying
                    )
            })
            .collect())
    }

    async fn place_file(&self, g: &Grant, machine: MachineId, file: String) -> Result<()> {
        let mut env = vec![];
        for thing in &g.ask.things {
            if let AccessThing::Env { key, var, .. } = thing
                && let Some(value) = self.secrets.get(&crate::keys::env_value(key)).await?
            {
                env.push((var.clone(), value));
            }
        }
        let Some(before) = self.place_on(&g.request, machine).await? else {
            return Ok(());
        };
        if let Some(before) = before.filter(|b| *b != machine) {
            self.end_file(before, file.clone());
        }
        let left_ms = u64::try_from(g.until - now_ms()).unwrap_or_default();
        let give = RunnerRequest::GiveAccess {
            file: file.clone(),
            env,
            left_ms,
        };
        let given = self
            .runner_request_timeout(machine, give, Duration::from_secs(15))
            .await;
        if !self.access_holds(&g.request).await? {
            self.end_file(machine, file);
            return Ok(());
        }
        given.map(drop)
    }

    async fn place_on(
        &self,
        request: &str,
        machine: MachineId,
    ) -> Result<Option<Option<MachineId>>> {
        let request = request.to_string();
        self.db
            .write(move |c| {
                let live = c
                    .query_row(
                        &format!("{GRANT} WHERE {LIVE} AND g.request = ?2"),
                        params![now_ms(), request],
                        row_grant,
                    )
                    .optional()?;
                if live.is_some() {
                    c.execute(
                        "UPDATE access_grants SET placed = ?2 WHERE request = ?1",
                        [request, machine.to_string()],
                    )?;
                }
                Ok::<_, rusqlite::Error>(live.map(|g| g.placed))
            })
            .await
    }

    fn end_file(&self, machine: MachineId, file: String) -> Option<tokio::task::JoinHandle<()>> {
        let hub = self.me()?;
        match self.ask_runner(machine, RunnerRequest::EndAccess { file }) {
            Ok((id, deleted)) => Some(tokio::spawn(async move {
                if tokio::time::timeout(crate::lifecycle::REMOVAL_WAIT, deleted)
                    .await
                    .is_err()
                {
                    hub.requests.drop_runner(id);
                }
            })),
            Err(e) => {
                tracing::debug!(%machine, "the machine deletes the file when it's back: {e:#}");
                None
            }
        }
    }

    async fn set_missed(&self, request: &str, missed: bool) -> Result<()> {
        let request = request.to_string();
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE access_grants SET missed = ?2 WHERE request = ?1",
                    params![request, missed],
                )
                .map(drop)
            })
            .await
    }

    async fn there_now(&self, g: &Grant, when: When) -> Result<()> {
        let note = Note {
            request: Some(g.request.clone()),
            needs_grant: true,
            ..Note::about_access(g.thread, told(&g.ask, Told::Allowed))
        };
        let request = g.request.clone();
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE access_grants SET missed = 0 WHERE request = ?1",
                    [&request],
                )?;
                c.execute(
                    "DELETE FROM hub_notes WHERE request = ?1 AND state = 'held'",
                    [&request],
                )?;
                let coming: bool = c.query_row(
                    "SELECT EXISTS (SELECT 1 FROM hub_notes WHERE request = ?1 AND state IN ('due', 'sent'))",
                    [&request],
                    |r| r.get(0),
                )?;
                if coming {
                    return Ok(());
                }
                note.keep(c, when)
            })
            .await
    }

    pub(super) async fn place_access(
        &self,
        thread: ThreadId,
        machine: MachineId,
        note: Option<&Note>,
    ) -> Result<Option<String>> {
        let mut text = None;
        for g in self.live_access(thread).await? {
            let Some(file) = g.file() else {
                if note.is_some_and(|n| n.request.as_deref() == Some(&g.request)) {
                    text = Some(self.words(&g, Ok(())));
                }
                continue;
            };
            let placed = self.place_file(&g, machine, file).await;
            let about_this = note.is_some_and(|n| n.request.as_deref() == Some(&g.request));
            if let Err(e) = &placed {
                tracing::warn!(%thread, "couldn't put what the user allowed on the machine: {e:#}");
                self.nudge_update(machine);
            }
            if about_this {
                text = Some(self.words(&g, placed.as_ref().map(drop)));
                self.set_missed(&g.request, placed.is_err()).await?;
                if let Err(e) = placed
                    && matches!(e.downcast_ref(), Some(NoAnswer::Gone))
                {
                    return Err(e);
                }
            } else if placed.is_ok() && g.missed {
                self.there_now(&g, When::NextTurn).await?;
            }
        }
        Ok(text)
    }

    fn words(&self, g: &Grant, placed: Result<(), &anyhow::Error>) -> String {
        let hub_url = self.providers.hub_url.trim_end_matches('/');
        crate::access::with_how(&g.ask, g.always, g.file().as_deref(), hub_url, placed)
    }

    pub(super) async fn place_missed(self: &Arc<Self>, machine: MachineId) -> Result<()> {
        for g in self.access_on(machine).await? {
            if let Some(file) = g.file().filter(|_| g.missed && !g.always) {
                self.place_file(&g, machine, file).await?;
                self.there_now(&g, When::Now).await?;
                self.send_due_notes(g.thread).await;
            }
        }
        Ok(())
    }

    pub async fn end_access(self: &Arc<Self>, thread: ThreadId, request: &str) -> Result<()> {
        let request = request.to_string();
        self.change_access(move |c, h| {
            let which = "g.request = ?1 AND g.thread = ?2 AND g.always = 0";
            let ended = end(
                c,
                h,
                AccessEnd::User,
                which,
                &[&request, &thread.to_string()],
            )?;
            let Some(g) = ended.first() else {
                bail!("That access has already ended.");
            };
            refuse(c, h, thread, &g.ask.things)
        })
        .await
        .map(drop)
    }

    async fn change_access(
        self: &Arc<Self>,
        change: impl FnOnce(&mut Transaction, &mut Happened) -> Result<()> + Send + 'static,
    ) -> Result<Vec<tokio::task::JoinHandle<()>>> {
        let happened = {
            let _one = self.requests.access.lock().await;
            let clock = self.db.clock().clone();
            self.db
                .write(move |c| {
                    let mut h = Happened::new(clock);
                    change(c, &mut h)?;
                    Ok::<_, anyhow::Error>(h)
                })
                .await?
        };
        Ok(self.carry_out(happened).await)
    }

    pub(super) async fn drop_access(self: &Arc<Self>, thread: ThreadId) -> Result<()> {
        self.change_access(move |c, h| {
            let thread = thread.to_string();
            close_waiting(c, h, None, "?1", &thread)?;
            end(c, h, AccessEnd::Thread, "g.thread = ?1", &[&thread]).map(drop)
        })
        .await
        .map(drop)
    }

    pub(super) async fn turn_ended_access(self: &Arc<Self>, thread: ThreadId) -> Result<()> {
        self.change_access(move |c, h| {
            let which = "g.always = 1 AND g.thread = ?1";
            end(c, h, AccessEnd::Thread, which, &[&thread.to_string()]).map(drop)
        })
        .await
        .map(drop)
    }

    pub(super) async fn change_env(
        self: &Arc<Self>,
        key: &str,
        why: AccessEnd,
        change: impl FnOnce(&Transaction) -> rusqlite::Result<()> + Send + 'static,
    ) -> Result<()> {
        let key = key.to_string();
        self.change_access(move |c, h| {
            let which = "EXISTS (SELECT 1 FROM json_each(g.ask, '$.things') WHERE json_extract(value, '$.key') = ?1)";
            end(c, h, why, which, &[&key])?;
            Ok(change(c)?)
        })
        .await
        .map(drop)
    }

    pub(super) async fn drop_lost_access(self: &Arc<Self>) -> Result<()> {
        self.change_access(|c, h| end(c, h, AccessEnd::Removed, LOST_BY_PROJECT, &[]).map(drop))
            .await
            .map(drop)
    }

    pub(crate) async fn computer_gone(self: &Arc<Self>, machine: MachineId) -> Result<()> {
        let deleting = self
            .change_access(move |c, h| {
                let machine = machine.to_string();
                let there = "SELECT id FROM threads WHERE machine = ?1";
                close_waiting(c, h, Some(AccessEnd::Removed), there, &machine)?;
                let which = "t.machine = ?1 OR g.placed = ?1 OR EXISTS (SELECT 1 FROM json_each(g.ask, '$.things') WHERE json_extract(value, '$.machine') = ?1)";
                end(c, h, AccessEnd::Removed, which, &[&machine]).map(drop)
            })
            .await?;
        for deleted in deleting {
            deleted.await?;
        }
        Ok(())
    }

    pub(super) async fn rewound_access(self: &Arc<Self>, thread: ThreadId) -> Result<()> {
        let open = self.open_request_ids(thread).await?;
        for w in self.waiting_access(thread).await? {
            if !open.contains(&w.request) {
                self.forget_approval(&w.request).await;
            }
        }
        self.change_access(move |c, h| {
            end(
                c,
                h,
                AccessEnd::Thread,
                "g.thread = ?1",
                &[&thread.to_string()],
            )
            .map(drop)
        })
        .await?;
        for id in self.open_request_ids(thread).await? {
            if RequestId::parse(&id).is_hubs() && self.approval(&id).await.is_none() {
                self.resolved(thread, id, now_ms(), RequestResponse::CANCELLED)
                    .await?;
            }
        }
        self.publish_access(thread).await;
        Ok(())
    }

    pub(super) async fn keep_visit_limits(&self, from: ThreadId, fork: ThreadId) -> Result<()> {
        self.db
            .write(move |c| {
                c.execute(
                    "INSERT INTO access_threads (thread, request) SELECT ?2, request FROM access_threads WHERE thread = ?1",
                    [from.to_string(), fork.to_string()],
                )
                .map(drop)
            })
            .await
    }

    pub(super) async fn leave_access_behind(&self, fork: ThreadId) -> Result<()> {
        let allowed: Vec<String> = self
            .db
            .read(move |c| {
                c.prepare(ALLOWED_IN)?
                    .query_map(params![fork.to_string(), ACCESS_REQUEST], |r| r.get(0))?
                    .collect()
            })
            .await?;
        for id in &allowed {
            if let Some(ask) = self.ask_of(fork, id).await? {
                let note = Note::about_access(fork, told(&ask, Told::Ended(AccessEnd::Fork)));
                self.db.write(move |c| note.keep(c, When::NextTurn)).await?;
            }
        }
        let open = self.open_request_ids(fork).await?;
        for id in allowed.into_iter().chain(open) {
            let why = Some(AccessEnd::Fork);
            self.resolved(fork, id, now_ms(), RequestResponse::Cancelled { why })
                .await?;
        }
        Ok(())
    }

    async fn ask_of(&self, thread: ThreadId, request: &str) -> Result<Option<AccessAsk>> {
        let request = request.to_string();
        self.db
            .read(move |c| {
                c.query_row(
                    "SELECT json_extract(data, '$.request.input') FROM events INDEXED BY events_by_kind
                      WHERE thread = ?1 AND kind = 'request' AND json_extract(data, '$.id') = ?2 LIMIT 1",
                    [thread.to_string(), request],
                    |r| from_json(0, r.get(0)?),
                )
                .optional()
            })
            .await
    }

    pub async fn end_due_access(self: &Arc<Self>, now: i64) -> Result<()> {
        self.change_access(move |c, h| {
            end(c, h, AccessEnd::Time, "g.until <= ?1", &[&now]).map(drop)
        })
        .await?;
        self.drop_lost_access().await?;
        let closed: BTreeSet<ThreadId> = self
            .db
            .read(|c| {
                c.prepare(
                    "SELECT t.id FROM threads t WHERE (t.settled_at IS NOT NULL OR t.hidden_at IS NOT NULL)
                       AND (t.id IN (SELECT thread FROM access_grants)
                         OR t.id IN (SELECT thread FROM approvals WHERE action = ?1))",
                )?
                .query_map([ACCESS_REQUEST], |r| Ok(uuid(r.get(0)?)))?
                .readable("the settled threads with access")
            })
            .await?
            .into_iter()
            .collect();
        for thread in closed {
            self.drop_access(thread).await?;
        }
        self.send_all_due_notes().await
    }

    pub async fn access_ends(&self) -> Result<i64> {
        self.db
            .read(|c| c.query_row("SELECT access_ends FROM hub", [], |r| r.get(0)))
            .await
    }

    pub async fn count_access_ends(&self) -> Result<()> {
        self.store.note_access_ends(self.access_ends().await?);
        Ok(())
    }

    pub async fn end_all_if_behind(self: &Arc<Self>, seen: i64) -> Result<bool> {
        if self.access_ends().await? >= seen {
            return Ok(false);
        }
        tracing::warn!(
            "this database is older than the one the hub wrote last, so all access that was allowed for a while ends"
        );
        self.change_access(|c, h| end(c, h, AccessEnd::Restored, "1", &[]).map(drop))
            .await?;
        self.db
            .write(move |c| {
                c.execute("UPDATE hub SET access_ends = max(access_ends, ?1)", [seen])
                    .map(drop)
            })
            .await?;
        Ok(true)
    }
}
