use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::app::HubToApp;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};

use super::notes::{Note, When};
use super::requests::RequestId;
use super::{Hub, Outbound};
use crate::access::{Told, told};
use crate::db::{machine_by_id, project_by_id, save_project};
use corra_core::{Readable, from_json, json, uuid};

const MAX_WAITING: usize = 5;
const HOUR_MS: i64 = 3_600_000;
const ALWAYS_FILE_MS: i64 = 24 * HOUR_MS;
const OLD_APP: &str = "This app is older than the hub and can't show this request. Reload it.";

#[derive(Debug, Clone)]
pub struct Grant {
    pub request: String,
    pub thread: ThreadId,
    pub ask: AccessAsk,
    pub always: bool,
    pub until: i64,
    pub ended: Option<AccessEnd>,
    missed: bool,
}

pub struct Asked {
    pub ask: AccessAsk,
    pub hours_given: bool,
}

const GRANT: &str = "SELECT g.request, g.thread, g.ask, g.always, g.until, g.ended, g.missed FROM access_grants g JOIN threads t ON t.id = g.thread";
const LIVE: &str =
    "g.ended IS NULL AND g.until > ?1 AND t.settled_at IS NULL AND t.hidden_at IS NULL";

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
        ended: r
            .get::<_, Option<String>>(5)?
            .map(|e| from_json(5, e))
            .transpose()?,
        missed: r.get(6)?,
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

pub(super) fn is_access(event: &Event) -> bool {
    matches!(
        event,
        Event::Request { request: AgentRequest::HubAction { action, .. }, .. } if action == ACCESS_REQUEST
    )
}

fn end(
    c: &Connection,
    why: AccessEnd,
    which: &str,
    with: &[&dyn rusqlite::ToSql],
) -> rusqlite::Result<usize> {
    let ending = c
        .prepare(&format!("{GRANT} WHERE g.ended IS NULL AND ({which})"))?
        .query_map(with, row_grant)?
        .readable("the access that ends")?;
    for g in &ending {
        c.execute(
            "UPDATE access_grants SET ended = ?2 WHERE request = ?1",
            params![g.request, json(&why)],
        )?;
        c.execute("UPDATE hub SET access_ends = access_ends + 1", [])?;
        if !g.always && why != AccessEnd::Extended {
            Note::about_access(g.thread, told(&g.ask, Told::Ended(why))).keep(c, When::NextTurn)?;
        }
    }
    Ok(ending.len())
}

struct Decided {
    answer: RequestResponse,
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
    c: &Transaction,
    request: &str,
    t: &Thread,
    p: Project,
    ask: &AccessAsk,
    always: bool,
    now: i64,
) -> Result<Option<Project>> {
    let has_env = ask
        .things
        .iter()
        .any(|t| matches!(t, AccessThing::Env { .. }));
    let project = always.then(|| join_project(c, p, ask)).transpose()?;
    if !always {
        let mut replaced = c.prepare(&format!("{GRANT} WHERE {LIVE} AND g.thread = ?2"))?;
        let replaced = replaced
            .query_map(params![now, t.id.to_string()], row_grant)?
            .readable("a thread's access")?;
        for g in replaced
            .iter()
            .filter(|g| !g.always && g.ask.things.iter().all(|t| ask.things.contains(t)))
        {
            end(c, AccessEnd::Extended, "g.request = ?1", &[&g.request])?;
        }
    }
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
    c: &Transaction,
    request: &str,
    thread: ThreadId,
    ask: &AccessAsk,
    response: RequestResponse,
    now: i64,
) -> Result<Decided> {
    let t = corra_core::threads::thread(c, thread)?.ok_or_else(|| anyhow!("no such thread"))?;
    let p = project_by_id(c, t.project)?.ok_or_else(|| anyhow!("no such project"))?;
    let changed = changed_since(c, &t, &p, ask)?;
    let settled = t.settled_at.is_some() || t.hidden_at.is_some();
    let mut out = Decided {
        answer: response,
        project: None,
        refused_because: None,
    };
    if let Some(why) = changed {
        if !settled {
            Note::about_access(thread, told(ask, Told::Changed(&why))).keep(c, When::Now)?;
        }
        out.answer = RequestResponse::Cancelled;
        out.refused_because = Some(why);
    } else if let RequestResponse::Allow { always } = out.answer {
        out.project = allow(c, request, &t, p, ask, always, now)?;
    } else if let RequestResponse::Deny { .. } = out.answer {
        for thing in &ask.things {
            c.execute(
                "INSERT OR IGNORE INTO access_refusals (thread, thing) VALUES (?1, ?2)",
                [thread.to_string(), thing.id()],
            )?;
        }
        Note::about_access(thread, told(ask, Told::Refused)).keep(c, When::Now)?;
    } else {
        bail!("Allow the request or refuse it.");
    }
    let answered = c.execute(
        "UPDATE approvals SET answer = ?2 WHERE id = ?1 AND answer IS NULL",
        [request, &json(&out.answer)],
    )?;
    if answered == 0 {
        bail!("That request is no longer waiting.");
    }
    Ok(out)
}

impl Hub {
    pub(super) async fn asked_access(&self, thread: ThreadId, request: &str) -> Result<bool> {
        let request = request.to_string();
        self.db
            .read(move |c| {
                c.query_row(
                    "SELECT EXISTS (SELECT 1 FROM events INDEXED BY events_by_kind
                       WHERE thread = ?1 AND kind = 'request' AND json_extract(data, '$.id') = ?2
                         AND json_extract(data, '$.request.action') = ?3)",
                    [&thread.to_string(), &request, ACCESS_REQUEST],
                    |r| r.get(0),
                )
            })
            .await
    }

    pub async fn live_access(&self, thread: ThreadId) -> Result<Vec<Grant>> {
        self.db
            .read(move |c| {
                c.prepare(&format!(
                    "{GRANT} WHERE {LIVE} AND g.thread = ?2 ORDER BY g.at"
                ))?
                .query_map(params![now_ms(), thread.to_string()], row_grant)?
                .readable("a thread's access")
            })
            .await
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
        let lent = self.lent(thread).await?.into_iter().find(
            |(_, t)| matches!(t, AccessThing::Computer { machine, .. } if *machine == computer),
        );
        Ok(lent.map(|(request, _)| request))
    }

    pub(super) async fn allowed_at(&self, request: &str) -> Result<Option<i64>> {
        let request = request.to_string();
        self.db
            .read(move |c| {
                c.query_row(
                    "SELECT at FROM access_grants WHERE request = ?1",
                    [request],
                    |r| r.get(0),
                )
                .optional()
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
        Ok(self
            .access_on(machine)
            .await?
            .iter()
            .filter_map(Grant::file)
            .collect())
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

    async fn waiting_access(&self, thread: ThreadId) -> Result<Vec<(String, AccessAsk)>> {
        self.db
            .read(move |c| {
                c.prepare(
                    "SELECT id, input FROM approvals WHERE thread = ?1 AND action = ?2 AND answer IS NULL ORDER BY id",
                )?
                .query_map(params![thread.to_string(), ACCESS_REQUEST], |r| {
                    Ok((r.get(0)?, from_json(1, r.get(1)?)?))
                })?
                .readable("the access a thread waits for")
            })
            .await
    }

    pub(super) async fn access_cards(&self, thread: ThreadId) -> Result<Vec<AccessCard>> {
        let waiting = self
            .waiting_access(thread)
            .await?
            .into_iter()
            .map(|(request, ask)| AccessCard {
                request,
                ask,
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
                c.prepare(
                    "SELECT DISTINCT thread FROM approvals WHERE action = ?1 AND answer IS NULL",
                )?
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

    async fn refused_before(
        &self,
        thread: ThreadId,
        things: &[AccessThing],
    ) -> Result<Vec<String>> {
        let refused = self
            .db
            .read(move |c| {
                c.prepare("SELECT thing FROM access_refusals WHERE thread = ?1")?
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

    pub async fn user_wrote(&self, thread: ThreadId) -> Result<()> {
        self.db
            .write(move |c| {
                c.execute(
                    "DELETE FROM access_refusals WHERE thread = ?1",
                    [thread.to_string()],
                )
                .map(drop)
            })
            .await
    }

    pub async fn ask_access(&self, thread: ThreadId, turn: &str, asked: Asked) -> Result<Value> {
        let Asked { ask, hours_given } = asked;
        let _one = self.requests.access.lock().await;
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
        let refused = self.refused_before(thread, &ask.things).await?;
        if !refused.is_empty() {
            bail!(
                "The user said no to {}. Don't ask again unless they write to you about it.",
                refused.join(" and ")
            );
        }
        let now = now_ms();
        let lasts = i64::from(ask.hours) * HOUR_MS;
        if let Some(g) = self.live_access(thread).await?.into_iter().find(|g| {
            !g.always && g.covers(&ask.things) && (!hours_given || now + lasts <= g.until)
        }) {
            return Ok(json!({
                "request": g.request,
                "status": "allowed",
                "time_left": crate::access::minutes((g.until - now) / 60_000),
                "how": self.how_to_use(&g),
            }));
        }
        let waiting = self.waiting_access(thread).await?;
        let covers = |w: &AccessAsk| ask.things.iter().all(|t| w.things.contains(t));
        let request = match waiting.iter().find(|(_, w)| covers(w)) {
            Some((request, _)) => request.clone(),
            None if waiting.len() >= MAX_WAITING => bail!(
                "{MAX_WAITING} requests of this thread already wait for the user; carry on without this until they answer"
            ),
            None => {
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

    fn how_to_use(&self, g: &Grant) -> Vec<String> {
        crate::access::how_to_use(
            &g.ask,
            g.file().as_deref(),
            self.providers.hub_url.trim_end_matches('/'),
        )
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
        let now = now_ms();
        let key = wire.clone();
        let decided = self
            .db
            .write(move |tx| decide(tx, &key, thread, &ask, response, now))
            .await?;
        self.resolved(thread, wire.clone(), now, decided.answer)
            .await?;
        self.forget_approval(&wire).await;
        drop(one);
        if let Some(p) = &decided.project {
            self.publish_project(p);
            self.reapply_setup(p.id).await;
        }
        self.close_ended().await;
        self.publish_access(thread).await;
        self.send_due_notes(thread).await;
        match decided.refused_because {
            Some(why) => bail!("{why}, so Corra cancelled this request."),
            None => Ok(()),
        }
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
        let Some(g) = self.live_grant(&g.request).await? else {
            return Ok(());
        };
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

    fn end_file(&self, machine: MachineId, file: String) {
        if let Err(e) = self.send_runner(machine, HubMsg::EndAccess { file }) {
            tracing::debug!(%machine, "the machine deletes the file when it's back: {e:#}");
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
                    [request],
                )?;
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
        let key = request.to_string();
        let ended = self
            .end_where(
                AccessEnd::User,
                "g.request = ?1 AND g.thread = ?2 AND g.always = 0",
                vec![key, thread.to_string()],
            )
            .await?;
        if ended == 0 {
            bail!("That access has already ended.");
        }
        Ok(())
    }

    async fn end_where(
        self: &Arc<Self>,
        why: AccessEnd,
        which: &'static str,
        with: Vec<String>,
    ) -> Result<usize> {
        let ended = self
            .db
            .write(move |c| {
                let with: Vec<&dyn rusqlite::ToSql> =
                    with.iter().map(|w| w as &dyn rusqlite::ToSql).collect();
                end(c, why, which, &with)
            })
            .await?;
        if ended > 0 {
            crate::storage::note_access_ends(self.access_ends().await?);
            self.close_ended().await;
        }
        Ok(ended)
    }

    pub(super) async fn drop_access(self: &Arc<Self>, thread: ThreadId) -> Result<()> {
        {
            let _one = self.requests.access.lock().await;
            for (request, _) in self.waiting_access(thread).await? {
                if let Some(id) = RequestId::hub_id(&request) {
                    self.cancel_hub_request(thread, id).await?;
                }
            }
        }
        self.end_where(AccessEnd::Thread, "g.thread = ?1", vec![thread.to_string()])
            .await?;
        self.publish_access(thread).await;
        Ok(())
    }

    pub(super) async fn turn_ended_access(self: &Arc<Self>, thread: ThreadId) -> Result<()> {
        self.end_where(
            AccessEnd::Thread,
            "g.always = 1 AND g.thread = ?1",
            vec![thread.to_string()],
        )
        .await
        .map(drop)
    }

    pub(super) async fn env_gone(self: &Arc<Self>, key: &str, why: AccessEnd) -> Result<()> {
        let which = "EXISTS (SELECT 1 FROM json_each(g.ask, '$.things') WHERE json_extract(value, '$.key') = ?1)";
        self.end_where(why, which, vec![key.to_string()])
            .await
            .map(drop)
    }

    pub(crate) async fn computer_gone(self: &Arc<Self>, machine: MachineId) -> Result<()> {
        let which = "EXISTS (SELECT 1 FROM json_each(g.ask, '$.things') WHERE json_extract(value, '$.machine') = ?1)";
        self.end_where(AccessEnd::Removed, which, vec![machine.to_string()])
            .await
            .map(drop)
    }

    pub(super) async fn rewound_access(self: &Arc<Self>, thread: ThreadId) -> Result<()> {
        let open = self.open_request_ids(thread).await?;
        for (request, _) in self.waiting_access(thread).await? {
            if !open.contains(&request) {
                self.forget_approval(&request).await;
            }
        }
        self.end_where(AccessEnd::Thread, "g.thread = ?1", vec![thread.to_string()])
            .await?;
        for id in self.open_request_ids(thread).await? {
            if RequestId::parse(&id).is_hubs() && self.approval(&id).await.is_none() {
                self.resolved(thread, id, now_ms(), RequestResponse::Cancelled)
                    .await?;
            }
        }
        self.publish_access(thread).await;
        Ok(())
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
            let why = AccessEnd::Fork;
            self.resolved(fork, id, now_ms(), RequestResponse::Ended { why })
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
        self.end_where(
            AccessEnd::Time,
            "g.until <= CAST(?1 AS INTEGER)",
            vec![now.to_string()],
        )
        .await?;
        let closed: BTreeSet<ThreadId> = self
            .db
            .read(|c| {
                c.prepare(
                    "SELECT t.id FROM threads t WHERE (t.settled_at IS NOT NULL OR t.hidden_at IS NOT NULL)
                       AND (t.id IN (SELECT thread FROM access_grants)
                         OR t.id IN (SELECT thread FROM approvals WHERE action = ?1 AND answer IS NULL))",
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
        self.close_ended().await;
        self.send_all_due_notes().await
    }

    pub async fn access_ends(&self) -> Result<i64> {
        self.db
            .read(|c| c.query_row("SELECT access_ends FROM hub", [], |r| r.get(0)))
            .await
    }

    pub async fn end_all_if_behind(self: &Arc<Self>, seen: i64) -> Result<bool> {
        if self.access_ends().await? >= seen {
            return Ok(false);
        }
        tracing::warn!(
            "this database is older than the one the hub wrote last, so all access that was allowed for a while ends"
        );
        self.end_where(AccessEnd::Restored, "1", vec![]).await?;
        self.db
            .write(move |c| {
                c.execute("UPDATE hub SET access_ends = max(access_ends, ?1)", [seen])
                    .map(drop)
            })
            .await?;
        Ok(true)
    }

    async fn close_ended(self: &Arc<Self>) {
        let ended = {
            let _one = self.requests.access.lock().await;
            let ended = self
                .db
                .read(|c| {
                    c.prepare(&format!("{GRANT} WHERE g.ended IS NOT NULL ORDER BY g.at"))?
                        .query_map([], row_grant)?
                        .readable("the access that ended")
                })
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!("couldn't read which access ended: {e:#}");
                    vec![]
                });
            for g in &ended {
                if let Err(e) = self.close(g).await {
                    tracing::warn!(thread = %g.thread, "couldn't close access that ended: {e:#}");
                }
            }
            ended
        };
        let threads: BTreeSet<ThreadId> = ended.iter().map(|g| g.thread).collect();
        for thread in threads {
            self.publish_access(thread).await;
            if let Err(e) = self.tell_running(thread).await {
                tracing::warn!(%thread, "couldn't tell the agent its access ended: {e:#}");
            }
        }
    }

    async fn close(&self, g: &Grant) -> Result<()> {
        if let (Some(file), Some(m)) = (g.file(), self.machine_of(g.thread).await) {
            self.end_file(m, file);
        }
        if !g.always {
            let why = g.ended.unwrap_or(AccessEnd::Time);
            self.resolved(
                g.thread,
                g.request.clone(),
                now_ms(),
                RequestResponse::Ended { why },
            )
            .await?;
        }
        let request = g.request.clone();
        self.db
            .write(move |c| {
                c.execute("DELETE FROM access_grants WHERE request = ?1", [request])
                    .map(drop)
            })
            .await
    }
}
