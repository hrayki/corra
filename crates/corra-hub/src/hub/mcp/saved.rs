use std::collections::{HashMap, HashSet};

use anyhow::Result;
use corra_core::{Readable, from_json, json, opt_uuid, uuid};
use corra_mcp::{Login, LoginStore, Protocol};
use corra_proto::mcp::McpServer;
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::db::Db;
use crate::keys::{self, McpPart};
use crate::secrets::{self, Secrets};

#[derive(Debug, Clone)]
pub(super) struct Saved {
    pub(super) id: McpServerId,
    pub(super) name: String,
    pub(super) url: String,
    pub(super) sign_in: McpSignInKind,
    pub(super) key: uuid::Uuid,
    pub(super) client_id: Option<String>,
    pub(super) signed_in_at: Option<i64>,
    pub(super) protocol: Option<Protocol>,
    pub(super) answered_at: Option<i64>,
    pub(super) state: McpState,
    pub(super) asked_at: Option<i64>,
    pub(super) sign_in_failed: Option<String>,
    pub(super) wants_more: Option<McpWantsMore>,
}

impl Saved {
    pub(super) fn needs_the_user(&self) -> bool {
        match self.state {
            McpState::SignIn { .. } | McpState::Token { .. } | McpState::Client { .. } => true,
            McpState::Fine | McpState::Away { .. } => false,
        }
    }
}

const COLUMNS: &str = "SELECT id, name, url, sign_in, key, client_id, signed_in_at, protocol, answered_at, trouble, asked_at, sign_in_failed, wants_more FROM mcp_servers";

fn kind_of(said: &str) -> McpSignInKind {
    match said {
        "token" => McpSignInKind::Token,
        "browser" => McpSignInKind::Browser,
        _ => McpSignInKind::None,
    }
}

fn word(kind: McpSignInKind) -> &'static str {
    match kind {
        McpSignInKind::None => "none",
        McpSignInKind::Token => "token",
        McpSignInKind::Browser => "browser",
    }
}

fn saved(r: &Row) -> rusqlite::Result<Saved> {
    let protocol: Option<String> = r.get(7)?;
    let trouble: Option<String> = r.get(9)?;
    let wants_more: Option<String> = r.get(12)?;
    Ok(Saved {
        id: uuid(r.get(0)?),
        name: r.get(1)?,
        url: r.get(2)?,
        sign_in: kind_of(&r.get::<_, String>(3)?),
        key: uuid(r.get(4)?),
        client_id: r.get(5)?,
        signed_in_at: r.get(6)?,
        protocol: protocol.map(|p| from_json(7, p)).transpose()?,
        answered_at: r.get(8)?,
        state: match trouble {
            Some(t) => from_json(9, t)?,
            None => McpState::Fine,
        },
        asked_at: r.get(10)?,
        sign_in_failed: r.get(11)?,
        wants_more: wants_more.map(|w| from_json(12, w)).transpose()?,
    })
}

pub(super) fn all(c: &Connection) -> rusqlite::Result<Vec<Saved>> {
    c.prepare(&format!("{COLUMNS} ORDER BY name"))?
        .query_map([], saved)?
        .readable("the MCP servers")
}

pub(super) fn one(c: &Connection, id: McpServerId) -> rusqlite::Result<Option<Saved>> {
    c.query_row(&format!("{COLUMNS} WHERE id = ?1"), [id.to_string()], saved)
        .optional()
}

pub(super) fn waiting_for_a_sign_in(c: &Connection, since: i64) -> rusqlite::Result<Vec<Saved>> {
    c.prepare(&format!("{COLUMNS} WHERE asked_at > ?1"))?
        .query_map([since], saved)?
        .collect()
}

pub(super) fn of_thread(
    c: &Connection,
    thread: ThreadId,
    project: ProjectId,
) -> rusqlite::Result<Vec<Saved>> {
    c.prepare(&format!(
        "{COLUMNS} WHERE id IN (SELECT server FROM mcp_given WHERE thread = ?1 OR project = ?2) ORDER BY name"
    ))?
    .query_map([thread.to_string(), project.to_string()], saved)?
    .collect()
}

pub(super) struct Given {
    pub(super) projects: Vec<ProjectId>,
    pub(super) threads: Vec<ThreadId>,
}

pub(super) fn given(c: &Connection) -> rusqlite::Result<HashMap<McpServerId, Given>> {
    let rows = c
        .prepare("SELECT server, project, thread FROM mcp_given ORDER BY project, thread")?
        .query_map([], |r| {
            Ok((uuid(r.get(0)?), opt_uuid(r.get(1)?), opt_uuid(r.get(2)?)))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out: HashMap<McpServerId, Given> = HashMap::new();
    for (server, project, thread) in rows {
        let given = out.entry(server).or_insert(Given {
            projects: vec![],
            threads: vec![],
        });
        given.projects.extend(project);
        given.threads.extend(thread);
    }
    Ok(out)
}

pub(super) fn give(
    c: &Connection,
    server: McpServerId,
    to: McpHolder,
    given: bool,
) -> rusqlite::Result<()> {
    let (column, id) = match to {
        McpHolder::Project(id) => ("project", id),
        McpHolder::Thread(id) => ("thread", id),
    };
    let sql = if given {
        format!("INSERT INTO mcp_given (server, {column}) VALUES (?1, ?2) ON CONFLICT DO NOTHING")
    } else {
        format!("DELETE FROM mcp_given WHERE server = ?1 AND {column} = ?2")
    };
    c.execute(&sql, [server.to_string(), id.to_string()])
        .map(drop)
}

pub(in crate::hub) fn give_all(
    c: &Connection,
    thread: ThreadId,
    servers: &[McpServerId],
) -> rusqlite::Result<()> {
    servers
        .iter()
        .try_for_each(|server| give(c, *server, McpHolder::Thread(thread), true))
}

pub(in crate::hub) fn own_servers(
    c: &Connection,
    thread: ThreadId,
) -> rusqlite::Result<Vec<McpServerId>> {
    c.prepare("SELECT server FROM mcp_given WHERE thread = ?1")?
        .query_map([thread.to_string()], |r| Ok(uuid(r.get(0)?)))?
        .collect()
}

pub(super) fn tools_off(c: &Connection, server: McpServerId) -> rusqlite::Result<HashSet<String>> {
    c.prepare("SELECT tool FROM mcp_tools_off WHERE server = ?1")?
        .query_map([server.to_string()], |r| r.get(0))?
        .collect()
}

pub(super) fn switch_tool(
    c: &Connection,
    server: McpServerId,
    tool: &str,
    on: bool,
) -> rusqlite::Result<()> {
    let sql = if on {
        "DELETE FROM mcp_tools_off WHERE server = ?1 AND tool = ?2"
    } else {
        "INSERT INTO mcp_tools_off (server, tool) VALUES (?1, ?2) ON CONFLICT DO NOTHING"
    };
    c.execute(sql, [server.to_string().as_str(), tool])
        .map(drop)
}

pub(super) fn insert(c: &Connection, s: &Saved) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO mcp_servers (id, name, url, sign_in, key, client_id, trouble) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            s.id.to_string(),
            s.name,
            s.url,
            word(s.sign_in),
            s.key.to_string(),
            s.client_id,
            trouble(&s.state),
        ],
    )
    .map(drop)
}

pub(super) fn change(c: &Connection, s: &Saved, old: uuid::Uuid) -> rusqlite::Result<bool> {
    let n = c.execute(
        "UPDATE mcp_servers SET name = ?2, url = ?3, sign_in = ?4, key = ?5, client_id = ?6, signed_in_at = ?7,
                protocol = ?8, trouble = ?9, asked_at = NULL, sign_in_failed = NULL, wants_more = NULL WHERE id = ?1 AND key = ?10",
        params![
            s.id.to_string(),
            s.name,
            s.url,
            word(s.sign_in),
            s.key.to_string(),
            s.client_id,
            s.signed_in_at,
            s.protocol.as_ref().map(json),
            trouble(&s.state),
            old.to_string(),
        ],
    )?;
    Ok(n > 0)
}

pub(super) fn rename(c: &Connection, id: McpServerId, name: &str) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE mcp_servers SET name = ?2 WHERE id = ?1",
        [id.to_string().as_str(), name],
    )
    .map(drop)
}

pub(super) fn set_client(c: &Connection, s: &Saved, secret: Option<&str>) -> rusqlite::Result<()> {
    let n = c.execute(
        "UPDATE mcp_servers SET client_id = ?2, trouble = ?3, asked_at = NULL, sign_in_failed = NULL WHERE key = ?1",
        params![s.key.to_string(), s.client_id, trouble(&s.state)],
    )?;
    if n == 0 {
        return Ok(());
    }
    secrets::forget(c, &keys::mcp(s.key, McpPart::Pending))?;
    let name = keys::mcp(s.key, McpPart::Client);
    match secret {
        Some(secret) => secrets::keep(c, &name, secret),
        None => secrets::forget(c, &name),
    }
}

pub(super) fn carry(
    c: &Connection,
    from: uuid::Uuid,
    to: uuid::Uuid,
    part: McpPart,
) -> rusqlite::Result<()> {
    secrets::rename(c, &keys::mcp(from, part), &keys::mcp(to, part))
}

pub(super) fn remove(c: &Connection, s: &Saved) -> rusqlite::Result<()> {
    forget_keys(c, s.key)?;
    c.execute("DELETE FROM mcp_servers WHERE id = ?1", [s.id.to_string()])
        .map(drop)
}

pub(super) fn forget_keys(c: &Connection, key: uuid::Uuid) -> rusqlite::Result<()> {
    McpPart::ALL
        .iter()
        .try_for_each(|part| secrets::forget(c, &keys::mcp(key, *part)))
}

fn trouble(state: &McpState) -> Option<String> {
    (*state != McpState::Fine).then(|| json(state))
}

pub(super) fn set_state(
    c: &Connection,
    key: uuid::Uuid,
    state: &McpState,
) -> rusqlite::Result<bool> {
    let n = c.execute(
        "UPDATE mcp_servers SET trouble = ?2 WHERE key = ?1
            AND (trouble ->> 'kind' IS NOT ?2 ->> 'kind' OR trouble ->> 'why' IS NOT ?2 ->> 'why')",
        params![key.to_string(), trouble(state)],
    )?;
    Ok(n > 0)
}

pub(super) fn answered(
    c: &Connection,
    key: uuid::Uuid,
    at: i64,
    protocol: &Protocol,
) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE mcp_servers SET answered_at = ?2, protocol = ?3 WHERE key = ?1",
        params![key.to_string(), at, json(protocol)],
    )
    .map(drop)
}

pub(super) fn signed_in(c: &Connection, key: uuid::Uuid, at: i64) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE mcp_servers SET signed_in_at = ?2, asked_at = NULL, sign_in_failed = NULL, wants_more = NULL, trouble = NULL WHERE key = ?1",
        params![key.to_string(), at],
    )
    .map(drop)
}

pub(super) fn asks_for_a_sign_in(
    c: &Connection,
    key: uuid::Uuid,
    at: i64,
    sealed: &str,
) -> rusqlite::Result<()> {
    let n = c.execute(
        "UPDATE mcp_servers SET asked_at = ?2, sign_in_failed = NULL WHERE key = ?1",
        params![key.to_string(), at],
    )?;
    if n > 0 {
        secrets::keep(c, &keys::mcp(key, McpPart::Pending), sealed)?;
    }
    Ok(())
}

pub(super) fn take_sign_in(
    c: &Connection,
    key: uuid::Uuid,
    asked_at: Option<i64>,
) -> rusqlite::Result<bool> {
    let taken = c.execute(
        "UPDATE mcp_servers SET asked_at = NULL WHERE key = ?1 AND asked_at = ?2",
        params![key.to_string(), asked_at],
    )?;
    if taken > 0 {
        secrets::forget(c, &keys::mcp(key, McpPart::Pending))?;
    }
    Ok(taken > 0)
}

pub(super) fn sign_in_failed(c: &Connection, key: uuid::Uuid, why: &str) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE mcp_servers SET sign_in_failed = ?2 WHERE key = ?1 AND asked_at IS NULL",
        [key.to_string().as_str(), why],
    )
    .map(drop)
}

pub(super) fn switch_to_browser(
    c: &Connection,
    from: uuid::Uuid,
    to: uuid::Uuid,
    at: i64,
    login: &str,
) -> rusqlite::Result<bool> {
    let n = c.execute(
        "UPDATE mcp_servers SET key = ?2, sign_in = 'browser', signed_in_at = ?3, asked_at = NULL,
                sign_in_failed = NULL, wants_more = NULL, trouble = NULL WHERE key = ?1",
        params![from.to_string(), to.to_string(), at],
    )?;
    if n == 0 {
        return Ok(false);
    }
    carry(c, from, to, McpPart::Client)?;
    carry(c, from, to, McpPart::Query)?;
    forget_keys(c, from)?;
    secrets::keep(c, &keys::mcp(to, McpPart::Login), login)?;
    Ok(true)
}

pub(super) fn run_out(c: &Connection, before: i64) -> rusqlite::Result<usize> {
    let old: Vec<(uuid::Uuid, Option<i64>)> = c
        .prepare("SELECT key, asked_at FROM mcp_servers WHERE asked_at <= ?1")?
        .query_map([before], |r| Ok((uuid(r.get(0)?), r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (key, asked_at) in &old {
        take_sign_in(c, *key, *asked_at)?;
    }
    Ok(old.len())
}

pub(super) fn wants_more(
    c: &Connection,
    key: uuid::Uuid,
    at: i64,
    scopes: &[String],
) -> rusqlite::Result<bool> {
    let known: Option<Option<String>> = c
        .query_row(
            "SELECT wants_more FROM mcp_servers WHERE key = ?1 AND sign_in = 'browser'",
            [key.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    let Some(known) = known else {
        return Ok(false);
    };
    let known: Option<McpWantsMore> = known.map(|w| from_json(0, w)).transpose()?;
    let mut wants = known.clone().unwrap_or(McpWantsMore {
        since: at,
        scopes: vec![],
    });
    for scope in scopes {
        if !wants.scopes.contains(scope) {
            wants.scopes.push(scope.clone());
        }
    }
    if known.as_ref() == Some(&wants) {
        return Ok(false);
    }
    c.execute(
        "UPDATE mcp_servers SET wants_more = ?2 WHERE key = ?1",
        [key.to_string(), json(&wants)],
    )?;
    Ok(true)
}

pub(super) fn wants_no_more(c: &Connection, key: uuid::Uuid) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE mcp_servers SET wants_more = NULL WHERE key = ?1",
        [key.to_string()],
    )
    .map(drop)
}

pub(super) fn lists(c: &Connection, key: uuid::Uuid) -> rusqlite::Result<Option<McpServer>> {
    let lists: Option<Option<String>> = c
        .query_row(
            "SELECT lists FROM mcp_servers WHERE key = ?1",
            [key.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    lists.flatten().map(|l| from_json(0, l)).transpose()
}

pub(super) fn set_lists(c: &Connection, key: uuid::Uuid, lists: &str) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE mcp_servers SET lists = ?2 WHERE key = ?1",
        [key.to_string().as_str(), lists],
    )
    .map(drop)
}

#[derive(Debug, Clone)]
pub(super) struct Task {
    pub(super) machine: MachineId,
    pub(super) call: u64,
    pub(super) thread: ThreadId,
    pub(super) turn: String,
    pub(super) server: McpServerId,
    pub(super) task: String,
}

fn task(r: &Row) -> rusqlite::Result<Task> {
    Ok(Task {
        machine: uuid(r.get(0)?),
        call: r.get::<_, i64>(1)? as u64,
        thread: uuid(r.get(2)?),
        turn: r.get(3)?,
        server: uuid(r.get(4)?),
        task: r.get(5)?,
    })
}

const TASK: &str = "SELECT machine, call, thread, turn, server, task FROM mcp_tasks";

pub(super) fn keep_task(c: &Connection, t: &Task) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO mcp_tasks (machine, call, thread, turn, server, task) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (machine, call) DO UPDATE SET thread = excluded.thread, turn = excluded.turn,
                server = excluded.server, task = excluded.task",
        params![
            t.machine.to_string(),
            t.call as i64,
            t.thread.to_string(),
            t.turn,
            t.server.to_string(),
            t.task,
        ],
    )
    .map(drop)
}

pub(super) fn tasks_of(c: &Connection, machine: MachineId) -> rusqlite::Result<Vec<Task>> {
    c.prepare(&format!("{TASK} WHERE machine = ?1"))?
        .query_map([machine.to_string()], task)?
        .collect()
}

pub(super) fn take_task(
    c: &Connection,
    machine: MachineId,
    call: u64,
) -> rusqlite::Result<Option<Task>> {
    c.query_row(
        "DELETE FROM mcp_tasks WHERE machine = ?1 AND call = ?2 RETURNING machine, call, thread, turn, server, task",
        params![machine.to_string(), call as i64],
        task,
    )
    .optional()
}

pub(super) struct Logins {
    pub(super) db: Db,
    pub(super) secrets: Secrets,
    pub(super) key: uuid::Uuid,
}

#[async_trait::async_trait]
impl LoginStore for Logins {
    async fn load(&self) -> Result<Option<Login>, String> {
        let name = keys::mcp(self.key, McpPart::Login);
        let kept = self.secrets.get(&name).await;
        let kept = kept.map_err(|e| format!("{e:#}"))?;
        kept.map(|k| serde_json::from_str(&k))
            .transpose()
            .map_err(|_| "what was kept isn't a sign-in".to_string())
    }

    async fn save(&self, login: &Login) -> Result<(), String> {
        let sealed = self.secrets.seal(&json(login));
        let sealed = sealed.map_err(|e| format!("{e:#}"))?;
        let key = self.key;
        self.db
            .write(move |c| -> rusqlite::Result<()> {
                let there: bool = c.query_row(
                    "SELECT EXISTS (SELECT 1 FROM mcp_servers WHERE key = ?1)",
                    [key.to_string()],
                    |r| r.get(0),
                )?;
                if there {
                    secrets::keep(c, &keys::mcp(key, McpPart::Login), &sealed)?;
                }
                Ok(())
            })
            .await
            .map_err(|e| format!("{e:#}"))
    }
}
