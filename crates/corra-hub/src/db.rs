use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::swarm::wake::{Member, Outcome, Step, Wake};
use crate::swarm::{Stepped, Worker};

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
}

const SCHEMA: &str = r#"
CREATE TABLE projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    repos TEXT NOT NULL DEFAULT '[]',
    default_machine TEXT,
    provider TEXT NOT NULL,
    size TEXT NOT NULL,
    settings TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL,
    path TEXT,
    setup TEXT,
    env TEXT NOT NULL DEFAULT '[]',
    tools TEXT NOT NULL DEFAULT '["browser","phone"]',
    allow_main INTEGER NOT NULL DEFAULT 0,
    trusted INTEGER NOT NULL DEFAULT 0,
    kind TEXT
);
CREATE TABLE machines (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    provider TEXT NOT NULL,
    status TEXT NOT NULL,
    project TEXT,
    size TEXT NOT NULL,
    info TEXT,
    token_hash TEXT NOT NULL UNIQUE,
    provider_ref TEXT,
    created_at INTEGER NOT NULL,
    last_seen INTEGER,
    install_id TEXT,
    sleep_ref TEXT,
    kind TEXT
);
CREATE TABLE threads (
    id TEXT PRIMARY KEY,
    project TEXT NOT NULL,
    title TEXT NOT NULL,
    agent TEXT NOT NULL,
    machine TEXT,
    session_id TEXT,
    cwd TEXT NOT NULL,
    settings TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL,
    last_seq INTEGER NOT NULL DEFAULT 0,
    runner_seq INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    pinned_at INTEGER,
    settled_at INTEGER,
    hidden_at INTEGER,
    started_by TEXT,
    follower TEXT,
    last_reply_seq INTEGER NOT NULL DEFAULT 0,
    seen_seq INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX threads_by_project ON threads(project, updated_at);
CREATE TABLE events (
    thread TEXT NOT NULL,
    seq INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    kind TEXT NOT NULL,
    data TEXT NOT NULL,
    PRIMARY KEY (thread, seq)
) WITHOUT ROWID;
CREATE INDEX events_by_kind ON events(thread, kind, seq);
CREATE TABLE kv (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE swarms (
    id TEXT PRIMARY KEY,
    coordinator TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    finished_at INTEGER
);
CREATE UNIQUE INDEX one_open_swarm ON swarms(coordinator) WHERE finished_at IS NULL;
CREATE TABLE swarm_workers (
    thread TEXT PRIMARY KEY,
    swarm TEXT NOT NULL,
    role TEXT NOT NULL,
    workspace TEXT NOT NULL,
    branch TEXT,
    worktree TEXT,
    batch TEXT NOT NULL,
    wake TEXT NOT NULL,
    outcome TEXT,
    error TEXT,
    summary TEXT,
    created_at INTEGER NOT NULL,
    UNIQUE (swarm, role)
);
CREATE INDEX swarm_workers_by_batch ON swarm_workers(batch);
CREATE TABLE thread_files (
    thread TEXT NOT NULL,
    path TEXT NOT NULL,
    part INTEGER NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY (thread, path, part)
) WITHOUT ROWID;
CREATE TABLE usage_turns (
    turn TEXT NOT NULL,
    ts INTEGER NOT NULL,
    model TEXT NOT NULL,
    thread TEXT NOT NULL,
    project TEXT NOT NULL,
    agent TEXT NOT NULL,
    input_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    cache_read_tokens INTEGER NOT NULL,
    cache_write_tokens INTEGER NOT NULL,
    cost_usd REAL,
    turns INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    compactions INTEGER NOT NULL,
    PRIMARY KEY (turn, ts, model)
) WITHOUT ROWID;
CREATE INDEX usage_turns_by_ts ON usage_turns(ts);
CREATE INDEX usage_turns_by_thread ON usage_turns(thread, ts);
"#;

const FIRST_VERSION: i64 = 18;
type Migration = fn(&Transaction) -> Result<()>;
const MIGRATIONS: &[Migration] = &[upgrade_tool_calls, upgrade_sessions];
pub const SCHEMA_VERSION: i64 = FIRST_VERSION + MIGRATIONS.len() as i64;
pub const NEWER_DATABASE: i32 = 65;

#[derive(Debug)]
pub struct NewerDatabase(pub i64);

impl std::fmt::Display for NewerDatabase {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "the database is at schema version {}, which a newer hub made; this one knows up to {SCHEMA_VERSION}, so it won't open it",
            self.0
        )
    }
}

impl std::error::Error for NewerDatabase {}

pub fn is_newer_database(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<NewerDatabase>())
}

pub fn schema_of(path: &Path) -> Result<Option<i64>> {
    if !path.exists() {
        return Ok(None);
    }
    let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    Ok(Some(conn.pragma_query_value(
        None,
        "user_version",
        |r| r.get(0),
    )?))
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let found: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if found > SCHEMA_VERSION {
        return Err(NewerDatabase(found).into());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut at = found;
    let empty: bool = tx.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'projects')",
        [],
        |r| r.get(0),
    )?;
    if at == 0 && empty {
        tx.execute_batch(SCHEMA)?;
        at = FIRST_VERSION;
    }
    if at < FIRST_VERSION {
        bail!(
            "the database is at schema version {at}, older than {FIRST_VERSION}, the oldest this hub opens"
        );
    }
    for (migration, to) in MIGRATIONS.iter().zip(FIRST_VERSION + 1..) {
        if at < to {
            migration(&tx)
                .with_context(|| format!("moving the database to schema version {to}"))?;
            at = to;
        }
    }
    if at != found {
        tx.pragma_update(None, "user_version", at)?;
    }
    tx.commit()?;
    Ok(())
}

fn upgrade_tool_calls(tx: &Transaction) -> Result<()> {
    let acp = |kind: &str| match kind {
        "execute" => Some("Bash"),
        "read" => Some("Read"),
        "edit" => Some("Edit"),
        "delete" => Some("Delete"),
        "move" => Some("Move"),
        "search" => Some("Grep"),
        "fetch" => Some("WebFetch"),
        "think" => Some("Think"),
        "switch_mode" => Some("SwitchMode"),
        _ => None,
    };
    let renamed = |name: &str, title: Option<&str>| {
        let to = match name.strip_prefix("acp:") {
            Some(kind) => acp(kind).map_or_else(
                || {
                    title
                        .filter(|t| !t.trim().is_empty())
                        .map_or_else(|| "Tool".to_string(), canonical_tool_name)
                },
                str::to_string,
            ),
            None => canonical_tool_name(name),
        };
        (to != name).then_some(to)
    };
    let mut batch = tx.prepare(
        "SELECT thread, seq, item_name, COALESCE(item_name, request_tool, ''), title, needs_subagent FROM (
           SELECT thread, seq,
             CASE WHEN json_type(data, '$.item.name') = 'text' THEN json_extract(data, '$.item.name') END AS item_name,
             CASE WHEN json_type(data, '$.request.tool') = 'text' THEN json_extract(data, '$.request.tool') END AS request_tool,
             CASE WHEN json_type(data, '$.item.name') = 'text'
               THEN CASE WHEN json_type(data, '$.item.input.title') = 'text' THEN json_extract(data, '$.item.input.title') END
               ELSE CASE WHEN json_type(data, '$.request.input.title') = 'text' THEN json_extract(data, '$.request.input.title') END
             END AS title,
             json_extract(data, '$.item.type') IS 'tool_call' AND COALESCE(json_type(data, '$.item.subagent'), 'null') = 'null' AS needs_subagent
           FROM events
           WHERE (thread > ?1 OR (thread = ?1 AND seq > ?2))
             AND ((kind IN ('item_started', 'item_completed') AND json_extract(data, '$.item.type') = 'tool_call')
               OR (kind = 'request' AND json_extract(data, '$.request.type') = 'tool_approval'))
           ORDER BY thread, seq
           LIMIT ?3
         )",
    )?;
    let mut input_of = tx.prepare(
        "SELECT CASE WHEN json_type(data, '$.item.name') = 'text' THEN json_extract(data, '$.item.input') ELSE json_extract(data, '$.request.input') END
         FROM events WHERE thread = ?1 AND seq = ?2",
    )?;
    let mut update = tx.prepare(
        "UPDATE events SET data = json_set(data, ?3, ?4) WHERE thread = ?1 AND seq = ?2",
    )?;
    let mut add_subagent = tx.prepare(
        "UPDATE events SET data = json_set(data, '$.item.subagent', json(?3)) WHERE thread = ?1 AND seq = ?2",
    )?;
    let mut after = (String::new(), 0_i64);
    loop {
        type Row = (String, i64, bool, String, Option<String>, bool);
        let rows: Vec<Row> = batch
            .query_map(params![after.0, after.1, 500], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, Option<String>>(2)?.is_some(),
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let Some(last) = rows.last() else {
            break;
        };
        after = (last.0.clone(), last.1);
        for (thread, seq, is_item, name, title, needs_subagent) in rows {
            let to = renamed(&name, title.as_deref());
            if let Some(to) = &to {
                let path = if is_item {
                    "$.item.name"
                } else {
                    "$.request.tool"
                };
                update.execute(params![thread, seq, path, to])?;
            }
            let name = to.as_deref().unwrap_or(&name);
            if !needs_subagent || !matches!(name, "Agent" | "Task") {
                continue;
            }
            let input: Option<String> = input_of.query_row(params![thread, seq], |r| r.get(0))?;
            let input: serde_json::Value = match input {
                Some(s) => serde_json::from_str(&s)
                    .with_context(|| format!("reading event {seq} of thread {thread}"))?,
                None => serde_json::Value::Null,
            };
            if let Some(sub) = Subagent::of_agent_call(name, &input) {
                add_subagent.execute(params![thread, seq, json(&sub)])?;
            }
        }
    }
    tx.execute("DELETE FROM kv WHERE key = 'usage'", [])?;
    Ok(())
}

fn upgrade_sessions(tx: &Transaction) -> Result<()> {
    let rows: Vec<(String, String)> = tx
        .prepare("SELECT key, value FROM kv WHERE key LIKE 'session:%'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (key, value) in rows {
        let mut v: serde_json::Value =
            serde_json::from_str(&value).with_context(|| format!("reading {key}"))?;
        if v.get("method").is_some() {
            continue;
        }
        let name = v["name"].as_str().unwrap_or_default().to_string();
        let (method, browser, os, form, name) = if name.starts_with("Mozilla/") {
            let d = crate::auth::parse_ua(&name);
            (
                "pair",
                d.browser.map(String::from),
                d.os.map(String::from),
                d.form,
                String::new(),
            )
        } else if v["kind"] == "browser" {
            let (browser, os) = match name.split_once(" on ") {
                Some((b, o)) => (
                    Some(b.to_string()).filter(|b| b != "a browser"),
                    match o {
                        "unknown system" => None,
                        "Mac OS" => Some("macOS".to_string()),
                        o => Some(o.to_string()),
                    },
                ),
                None => (None, None),
            };
            let form = os.as_deref().map(|o| match o {
                "iPhone" | "Android" => "phone",
                _ => "desktop",
            });
            ("key", browser, os, form, String::new())
        } else {
            ("cli", None, None, None, name)
        };
        v["method"] = method.into();
        v["browser"] = browser.into();
        v["os"] = os.into();
        v["form"] = form.into();
        v["name"] = name.into();
        tx.execute(
            "UPDATE kv SET value = ?2 WHERE key = ?1",
            params![key, v.to_string()],
        )?;
    }
    Ok(())
}

fn json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".into())
}

fn parse<T: serde::de::DeserializeOwned + Default>(s: Option<String>) -> T {
    s.and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn uuid(s: String) -> uuid::Uuid {
    s.parse().unwrap_or_default()
}

fn opt_uuid(s: Option<String>) -> Option<uuid::Uuid> {
    s.and_then(|s| s.parse().ok())
}

pub struct NewMachine {
    pub name: String,
    pub provider: String,
    pub project: Option<ProjectId>,
    pub size: String,
    pub token_hash: String,
    pub provider_ref: Option<String>,
    pub status: MachineStatus,
    pub kind: Option<String>,
}

pub struct MachineAuth {
    pub id: MachineId,
    pub status: MachineStatus,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let mut conn =
            Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&mut conn)?;
        Ok(Db {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn with<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let conn = self.conn.lock().unwrap();
        Ok(f(&conn)?)
    }

    pub fn size_bytes(&self) -> Result<i64> {
        self.with(|c| {
            c.query_row(
                "SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()",
                [],
                |r| r.get(0),
            )
        })
    }

    pub fn file_sizes(&self, thread: ThreadId) -> Result<Vec<(String, u64)>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT path, SUM(length(data)) FROM thread_files WHERE thread = ?1 GROUP BY path ORDER BY path",
            )?;
            st.query_map([thread.to_string()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
            })?
            .collect()
        })
    }

    pub fn file_read(&self, thread: ThreadId, path: &str) -> Result<Option<Vec<u8>>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT data FROM thread_files WHERE thread = ?1 AND path = ?2 ORDER BY part",
            )?;
            let parts: Vec<Vec<u8>> = st
                .query_map(params![thread.to_string(), path], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok((!parts.is_empty()).then(|| parts.concat()))
        })
    }

    pub fn file_replace(&self, thread: ThreadId, path: &str, data: &[u8]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM thread_files WHERE thread = ?1 AND path = ?2",
            params![thread.to_string(), path],
        )?;
        tx.execute(
            "INSERT INTO thread_files(thread, path, part, data) VALUES (?1, ?2, 0, ?3)",
            params![thread.to_string(), path, data],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn file_append(
        &self,
        thread: ThreadId,
        path: &str,
        offset: u64,
        data: &[u8],
    ) -> Result<std::result::Result<u64, u64>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (size, last): (i64, i64) = tx.query_row(
            "SELECT COALESCE(SUM(length(data)), 0), COALESCE(MAX(part), -1) FROM thread_files WHERE thread = ?1 AND path = ?2",
            params![thread.to_string(), path],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if size as u64 != offset {
            return Ok(Err(size as u64));
        }
        tx.execute(
            "INSERT INTO thread_files(thread, path, part, data) VALUES (?1, ?2, ?3, ?4)",
            params![thread.to_string(), path, last + 1, data],
        )?;
        tx.commit()?;
        Ok(Ok(offset + data.len() as u64))
    }

    pub fn kv_get(&self, key: &str) -> Result<Option<String>> {
        self.with(|c| {
            c.query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
                .optional()
        })
    }

    pub fn kv_set(&self, key: &str, value: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO kv(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map(|_| ())
        })
    }

    pub fn first_send(&self, id: &str, now: i64) -> Result<bool> {
        self.with(|c| {
            let added = c.execute(
                "INSERT OR IGNORE INTO kv(key, value) VALUES (?1, ?2)",
                params![format!("sent:{id}"), now.to_string()],
            )?;
            Ok(added == 1)
        })
    }

    pub fn forget_sends_before(&self, at: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "DELETE FROM kv WHERE key >= 'sent:' AND key < 'sent;' AND CAST(value AS INTEGER) < ?1",
                [at],
            )
            .map(|_| ())
        })
    }

    pub fn kv_keys(&self, prefix: &str) -> Result<Vec<String>> {
        self.with(|c| {
            let mut st =
                c.prepare("SELECT key FROM kv WHERE key >= ?1 AND key < ?2 ORDER BY key")?;
            let end = format!("{prefix}\u{10FFFF}");
            st.query_map(params![prefix, end], |r| r.get(0))?.collect()
        })
    }

    pub fn kv_delete(&self, key: &str) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM kv WHERE key = ?1", [key])
                .map(|_| ())
        })
    }

    pub fn kv_take(&self, key: &str) -> Result<Option<String>> {
        self.with(|c| {
            c.query_row(
                "DELETE FROM kv WHERE key = ?1 RETURNING value",
                [key],
                |r| r.get(0),
            )
            .optional()
        })
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT id, name, repos, default_machine, provider, size, settings, created_at, path, setup, env, allow_main, trusted, kind FROM projects ORDER BY name",
            )?;
            st.query_map([], row_project)?.collect()
        })
    }

    pub fn project(&self, id: ProjectId) -> Result<Option<Project>> {
        self.with(|c| {
            c.query_row(
                "SELECT id, name, repos, default_machine, provider, size, settings, created_at, path, setup, env, allow_main, trusted, kind FROM projects WHERE id = ?1",
                [id.to_string()],
                row_project,
            )
            .optional()
        })
    }

    pub fn insert_project(&self, p: &Project) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO projects(id, name, repos, default_machine, provider, size, settings, created_at, path, setup, env, allow_main, trusted, kind) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    p.id.to_string(),
                    p.name,
                    json(&p.repos),
                    p.default_machine.map(|m| m.to_string()),
                    p.provider,
                    p.size,
                    json(&p.settings),
                    p.created_at,
                    p.path,
                    p.setup,
                    json(&p.env),
                    p.allow_main,
                    p.trusted,
                    p.kind
                ],
            )
            .map(|_| ())
        })
    }

    pub fn update_project(&self, p: &Project) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE projects SET name = ?2, repos = ?3, default_machine = ?4, provider = ?5, size = ?6, settings = ?7, path = ?8, setup = ?9, env = ?10, allow_main = ?11, trusted = ?12, kind = ?13 WHERE id = ?1",
                params![
                    p.id.to_string(),
                    p.name,
                    json(&p.repos),
                    p.default_machine.map(|m| m.to_string()),
                    p.provider,
                    p.size,
                    json(&p.settings),
                    p.path,
                    p.setup,
                    json(&p.env),
                    p.allow_main,
                    p.trusted,
                    p.kind
                ],
            )
            .map(|_| ())
        })
    }

    pub fn project_by_name(&self, name: &str) -> Result<Option<Project>> {
        self.with(|c| {
            c.query_row(
                "SELECT id, name, repos, default_machine, provider, size, settings, created_at, path, setup, env, allow_main, trusted, kind FROM projects WHERE name = ?1",
                [name],
                row_project,
            )
            .optional()
        })
    }

    pub fn delete_project(&self, id: ProjectId) -> Result<()> {
        self.with(|c| {
            c.execute(
                "DELETE FROM kv WHERE key = ?1 OR (key >= ?2 AND key < ?3)",
                params![
                    format!("setup_failed:{id}"),
                    format!("project:{id}:"),
                    format!("project:{id}:\u{10FFFF}"),
                ],
            )?;
            c.execute("DELETE FROM projects WHERE id = ?1", [id.to_string()])
                .map(|_| ())
        })
    }

    pub fn machines(&self) -> Result<Vec<Machine>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT id, name, provider, status, project, size, info, created_at, last_seen, kind FROM machines WHERE status != 'destroyed' ORDER BY created_at",
            )?;
            st.query_map([], row_machine)?.collect()
        })
    }

    pub fn machine(&self, id: MachineId) -> Result<Option<Machine>> {
        self.with(|c| {
            c.query_row(
                "SELECT id, name, provider, status, project, size, info, created_at, last_seen, kind FROM machines WHERE id = ?1",
                [id.to_string()],
                row_machine,
            )
            .optional()
        })
    }

    pub fn machine_provider_ref(&self, id: MachineId) -> Result<Option<String>> {
        self.with(|c| {
            c.query_row(
                "SELECT provider_ref FROM machines WHERE id = ?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map(|o| o.flatten())
        })
    }

    pub fn insert_machine(&self, m: NewMachine) -> Result<Machine> {
        let id = new_id();
        let now = now_ms();
        self.with(|c| {
            c.execute(
                "INSERT INTO machines(id, name, provider, status, project, size, token_hash, provider_ref, created_at, kind) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    id.to_string(),
                    m.name,
                    m.provider,
                    m.status.as_str(),
                    m.project.map(|p| p.to_string()),
                    m.size,
                    m.token_hash,
                    m.provider_ref,
                    now,
                    m.kind
                ],
            )
            .map(|_| ())
        })?;
        Ok(self.machine(id)?.expect("just inserted"))
    }

    pub fn machine_by_token(&self, token_hash: &str) -> Result<Option<MachineAuth>> {
        self.with(|c| {
            c.query_row(
                "SELECT id, status FROM machines WHERE token_hash = ?1",
                [token_hash],
                |r| {
                    Ok(MachineAuth {
                        id: uuid(r.get(0)?),
                        status: MachineStatus::parse(&r.get::<_, String>(1)?),
                    })
                },
            )
            .optional()
        })
    }

    pub fn machine_auth(&self, id: MachineId) -> Result<Option<(MachineStatus, String)>> {
        self.with(|c| {
            c.query_row(
                "SELECT status, token_hash FROM machines WHERE id = ?1",
                [id.to_string()],
                |r| {
                    Ok((
                        MachineStatus::parse(&r.get::<_, String>(0)?),
                        r.get::<_, String>(1)?,
                    ))
                },
            )
            .optional()
        })
    }

    pub fn set_machine_status(&self, id: MachineId, status: MachineStatus) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE machines SET status = ?2, last_seen = ?3 WHERE id = ?1",
                params![id.to_string(), status.as_str(), now_ms()],
            )
            .map(|_| ())
        })
    }

    pub fn set_machine_connected(&self, id: MachineId) -> Result<bool> {
        self.with(|c| {
            c.execute(
                "UPDATE machines SET status = ?2, last_seen = ?3 WHERE id = ?1 AND status NOT IN (?4, ?5)",
                params![
                    id.to_string(),
                    MachineStatus::Connected.as_str(),
                    now_ms(),
                    MachineStatus::Destroyed.as_str(),
                    MachineStatus::Destroying.as_str()
                ],
            )
            .map(|n| n == 1)
        })
    }

    pub fn set_machine_info(&self, id: MachineId, info: &MachineInfo) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE machines SET info = ?2 WHERE id = ?1",
                params![id.to_string(), json(info)],
            )
            .map(|_| ())
        })
    }

    pub fn set_machine_kind_size(&self, id: MachineId, kind: &str, size: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE machines SET kind = ?2, size = ?3 WHERE id = ?1",
                params![id.to_string(), kind, size],
            )
            .map(|_| ())
        })
    }

    pub fn set_machine_name(&self, id: MachineId, name: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE machines SET name = ?2 WHERE id = ?1",
                params![id.to_string(), name],
            )
            .map(|_| ())
        })
    }

    pub fn set_machine_token(&self, id: MachineId, token_hash: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE machines SET token_hash = ?2 WHERE id = ?1",
                params![id.to_string(), token_hash],
            )
            .map(|_| ())
        })
    }

    pub fn machine_sleep_ref(&self, id: MachineId) -> Result<Option<String>> {
        self.with(|c| {
            c.query_row(
                "SELECT sleep_ref FROM machines WHERE id = ?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map(Option::flatten)
        })
    }

    pub fn set_machine_sleep_ref(&self, id: MachineId, r: Option<&str>) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE machines SET sleep_ref = ?2 WHERE id = ?1",
                params![id.to_string(), r],
            )
            .map(|_| ())
        })
    }

    pub fn set_machine_provider_ref(&self, id: MachineId, r: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE machines SET provider_ref = ?2 WHERE id = ?1",
                params![id.to_string(), r],
            )
            .map(|_| ())
        })
    }

    pub fn threads(&self) -> Result<Vec<Thread>> {
        self.with(|c| {
            let mut st = c.prepare(&format!("{THREAD_SELECT} ORDER BY updated_at DESC"))?;
            st.query_map([], row_thread)?.collect()
        })
    }

    pub fn thread(&self, id: ThreadId) -> Result<Option<Thread>> {
        self.with(|c| {
            c.query_row(
                &format!("{THREAD_SELECT} WHERE id = ?1"),
                [id.to_string()],
                row_thread,
            )
            .optional()
        })
    }

    pub fn threads_on_machine(&self, machine: MachineId) -> Result<Vec<Thread>> {
        self.with(|c| {
            let mut st = c.prepare(&format!("{THREAD_SELECT} WHERE machine = ?1"))?;
            st.query_map([machine.to_string()], row_thread)?.collect()
        })
    }

    pub fn threads_in_project(&self, project: ProjectId) -> Result<Vec<Thread>> {
        self.with(|c| {
            let mut st = c.prepare(&format!("{THREAD_SELECT} WHERE project = ?1"))?;
            st.query_map([project.to_string()], row_thread)?.collect()
        })
    }

    pub fn insert_thread(&self, t: &Thread) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO threads(id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, created_at, updated_at, started_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    t.id.to_string(),
                    t.project.to_string(),
                    t.title,
                    t.agent.as_str(),
                    t.machine.map(|m| m.to_string()),
                    t.session_id,
                    t.cwd,
                    json(&t.settings),
                    t.status.as_str(),
                    t.last_seq,
                    t.created_at,
                    t.updated_at,
                    t.started_by.map(|s| s.to_string()),
                ],
            )
            .map(|_| ())
        })
    }

    pub fn set_started_by(&self, thread: ThreadId, parent: ThreadId) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE threads SET started_by = ?2 WHERE id = ?1",
                params![thread.to_string(), parent.to_string()],
            )
            .map(|_| ())
        })
    }

    pub fn follower(&self, thread: ThreadId) -> Result<Option<ThreadId>> {
        self.with(|c| {
            c.query_row(
                "SELECT follower FROM threads WHERE id = ?1",
                [thread.to_string()],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .map(|o| opt_uuid(o.flatten()))
        })
    }

    pub fn set_follower(&self, thread: ThreadId, follower: Option<ThreadId>) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE threads SET follower = ?2 WHERE id = ?1",
                params![thread.to_string(), follower.map(|f| f.to_string())],
            )
            .map(|_| ())
        })
    }

    pub fn open_swarm(&self, coordinator: ThreadId) -> Result<Option<String>> {
        self.with(|c| {
            c.query_row(
                "SELECT id FROM swarms WHERE coordinator = ?1 AND finished_at IS NULL",
                [coordinator.to_string()],
                |r| r.get(0),
            )
            .optional()
        })
    }

    pub fn open_or_start_swarm(&self, coordinator: ThreadId, id: &str, now: i64) -> Result<String> {
        self.with(|c| {
            c.execute(
                "INSERT OR IGNORE INTO swarms(id, coordinator, created_at) VALUES (?1, ?2, ?3)",
                params![id, coordinator.to_string(), now],
            )?;
            c.query_row(
                "SELECT id FROM swarms WHERE coordinator = ?1 AND finished_at IS NULL",
                [coordinator.to_string()],
                |r| r.get(0),
            )
        })
    }

    pub fn finish_swarm(&self, id: &str, now: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE swarms SET finished_at = ?2 WHERE id = ?1 AND finished_at IS NULL",
                params![id, now],
            )
            .map(|_| ())
        })
    }

    pub fn insert_worker(&self, w: &Worker, now: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO swarm_workers(thread, swarm, role, workspace, branch, worktree, batch, wake, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    w.thread.to_string(),
                    w.info.swarm,
                    w.info.role,
                    w.info.workspace.as_str(),
                    w.info.branch,
                    w.info.worktree,
                    w.batch,
                    w.wake.as_str(),
                    now,
                ],
            )
            .map(|_| ())
        })
    }

    pub fn worker(&self, thread: ThreadId) -> Result<Option<Worker>> {
        self.with(|c| {
            c.query_row(
                &format!("{WORKER_SELECT} WHERE w.thread = ?1"),
                [thread.to_string()],
                row_worker,
            )
            .optional()
        })
    }

    pub fn workers(&self, swarm: &str) -> Result<Vec<Worker>> {
        self.with(|c| {
            let mut st = c.prepare(&format!(
                "{WORKER_SELECT} WHERE w.swarm = ?1 ORDER BY w.rowid"
            ))?;
            st.query_map([swarm], row_worker)?.collect()
        })
    }

    pub fn workers_of(&self, coordinator: ThreadId) -> Result<Vec<Worker>> {
        self.with(|c| {
            let mut st = c.prepare(&format!(
                "{WORKER_SELECT} WHERE s.coordinator = ?1 ORDER BY w.rowid"
            ))?;
            st.query_map([coordinator.to_string()], row_worker)?
                .collect()
        })
    }

    pub fn set_worker_place(
        &self,
        thread: ThreadId,
        branch: Option<&str>,
        worktree: Option<&str>,
    ) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE swarm_workers SET branch = ?2, worktree = ?3 WHERE thread = ?1",
                params![thread.to_string(), branch, worktree],
            )
            .map(|_| ())
        })
    }

    pub fn swarm_step(
        &self,
        thread: ThreadId,
        decide: impl FnOnce(&[Member]) -> Option<Step>,
        error: Option<&str>,
        summary: Option<&str>,
    ) -> Result<Option<Stepped>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found: Option<(String, String, Option<String>)> = tx
            .query_row(
                "SELECT w.batch, s.coordinator, w.outcome FROM swarm_workers w JOIN swarms s ON s.id = w.swarm WHERE w.thread = ?1 AND s.finished_at IS NULL",
                [thread.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((batch, coordinator, before)) = found else {
            return Ok(None);
        };
        let members: Vec<Member> = {
            let mut st = tx.prepare(
                "SELECT thread, wake, outcome FROM swarm_workers WHERE batch = ?1 ORDER BY rowid",
            )?;
            st.query_map([&batch], |r| {
                Ok(Member {
                    thread: uuid(r.get(0)?),
                    wake: Wake::parse(&r.get::<_, String>(1)?).unwrap_or(Wake::Each),
                    outcome: r
                        .get::<_, Option<String>>(2)?
                        .and_then(|s| Outcome::parse(&s)),
                })
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        let Some(step) = decide(&members) else {
            return Ok(None);
        };
        let id = thread.to_string();
        tx.execute(
            "UPDATE swarm_workers SET outcome = ?2 WHERE thread = ?1",
            params![id, step.outcome.map(|o| o.as_str())],
        )?;
        if before.is_none() && step.outcome.is_some() {
            tx.execute(
                "UPDATE swarm_workers SET error = ?2, summary = COALESCE(?3, summary) WHERE thread = ?1",
                params![id, error, summary],
            )?;
        }
        if step.own_batch {
            tx.execute(
                "UPDATE swarm_workers SET batch = ?2 WHERE thread = ?1",
                params![id, crate::swarm::short_id()],
            )?;
        }
        let workers = {
            let mut st = tx.prepare(&format!(
                "{WORKER_SELECT} WHERE w.batch = ?1 ORDER BY w.rowid"
            ))?;
            st.query_map([&batch], row_worker)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        tx.commit()?;
        Ok(Some(Stepped {
            step,
            coordinator: uuid(coordinator),
            batch: workers,
        }))
    }

    pub fn update_thread(&self, t: &Thread) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE threads SET title = ?2, machine = ?3, session_id = ?4, cwd = ?5, settings = ?6, status = ?7, updated_at = ?8, pinned_at = ?9, settled_at = ?10, hidden_at = ?11 WHERE id = ?1",
                params![
                    t.id.to_string(),
                    t.title,
                    t.machine.map(|m| m.to_string()),
                    t.session_id,
                    t.cwd,
                    json(&t.settings),
                    t.status.as_str(),
                    t.updated_at,
                    t.pinned_at,
                    t.settled_at,
                    t.hidden_at
                ],
            )
            .map(|_| ())
        })
    }

    pub fn runner_seq(&self, thread: ThreadId) -> Result<i64> {
        self.with(|c| {
            c.query_row(
                "SELECT runner_seq FROM threads WHERE id = ?1",
                [thread.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map(|o| o.unwrap_or(0))
        })
    }

    pub fn reset_runner_seq(&self, thread: ThreadId) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE threads SET runner_seq = 0 WHERE id = ?1",
                [thread.to_string()],
            )
            .map(|_| ())
        })
    }

    pub fn append_event(
        &self,
        thread: ThreadId,
        runner_seq: Option<i64>,
        ts: i64,
        event: &Event,
    ) -> Result<Option<StoredEvent>> {
        let mut conn = self.conn.lock().unwrap();
        let mut tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (last_seq, last_runner): (i64, i64) = match tx
            .query_row(
                "SELECT last_seq, runner_seq FROM threads WHERE id = ?1",
                [thread.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        {
            Some(v) => v,
            None => return Ok(None),
        };
        if let Some(rs) = runner_seq
            && rs <= last_runner
        {
            return Ok(None);
        }
        let seq = last_seq + 1;
        let kind = serde_json::to_value(event)?
            .get("kind")
            .and_then(|k| k.as_str())
            .unwrap_or("")
            .to_string();
        tx.execute(
            "INSERT INTO events(thread, seq, ts, kind, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![thread.to_string(), seq, ts, kind, json(event)],
        )?;
        tx.execute(
            "UPDATE threads SET last_seq = ?2, runner_seq = COALESCE(?3, runner_seq), updated_at = ?4 WHERE id = ?1",
            params![thread.to_string(), seq, runner_seq, now_ms()],
        )?;
        record_usage(&mut tx, thread, seq, ts, event);
        tx.commit()?;
        Ok(Some(StoredEvent {
            seq,
            ts,
            event: event.clone(),
        }))
    }

    pub fn upsert_imported_thread(&self, t: &Thread) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO threads(id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, created_at, updated_at, pinned_at, settled_at, hidden_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT(id) DO UPDATE SET project = excluded.project, title = excluded.title, machine = excluded.machine,
                   session_id = excluded.session_id, cwd = excluded.cwd, settings = excluded.settings, status = excluded.status,
                   updated_at = excluded.updated_at, pinned_at = excluded.pinned_at, settled_at = excluded.settled_at, hidden_at = excluded.hidden_at",
                params![
                    t.id.to_string(),
                    t.project.to_string(),
                    t.title,
                    t.agent.as_str(),
                    t.machine.map(|m| m.to_string()),
                    t.session_id,
                    t.cwd,
                    json(&t.settings),
                    t.status.as_str(),
                    t.created_at,
                    t.updated_at,
                    t.pinned_at,
                    t.settled_at,
                    t.hidden_at
                ],
            )
            .map(|_| ())
        })
    }

    pub fn insert_imported_events(
        &self,
        thread: ThreadId,
        events: &[StoredEvent],
    ) -> Result<Vec<StoredEvent>> {
        let mut conn = self.conn.lock().unwrap();
        let mut tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let last: i64 = tx
            .query_row(
                "SELECT last_seq FROM threads WHERE id = ?1",
                [thread.to_string()],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let mut fresh = vec![];
        let mut max = last;
        for e in events {
            if e.seq != max + 1 {
                continue;
            }
            let kind = serde_json::to_value(&e.event)?
                .get("kind")
                .and_then(|k| k.as_str())
                .unwrap_or("")
                .to_string();
            tx.execute(
                "INSERT OR IGNORE INTO events(thread, seq, ts, kind, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![thread.to_string(), e.seq, e.ts, kind, json(&e.event)],
            )?;
            record_usage(&mut tx, thread, e.seq, e.ts, &e.event);
            max = e.seq;
            fresh.push(e.clone());
        }
        if max > last {
            tx.execute(
                "UPDATE threads SET last_seq = ?2 WHERE id = ?1",
                params![thread.to_string(), max],
            )?;
        }
        tx.commit()?;
        Ok(fresh)
    }

    pub fn delete_events_after(&self, thread: ThreadId, seq: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "DELETE FROM events WHERE thread = ?1 AND seq > ?2",
                params![thread.to_string(), seq],
            )?;
            c.execute(
                "UPDATE threads SET last_seq = MIN(last_seq, ?2), last_reply_seq = MIN(last_reply_seq, ?2), seen_seq = MIN(seen_seq, ?2) WHERE id = ?1",
                params![thread.to_string(), seq],
            )
            .map(|_| ())
        })
    }

    pub fn note_reply(&self, thread: ThreadId, seq: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE threads SET last_reply_seq = MAX(last_reply_seq, ?2) WHERE id = ?1",
                params![thread.to_string(), seq],
            )
            .map(|_| ())
        })
    }

    pub fn mark_seen(&self, thread: ThreadId, seq: i64) -> Result<bool> {
        self.with(|c| {
            c.execute(
                "UPDATE threads SET seen_seq = MIN(?2, last_seq) WHERE id = ?1 AND seen_seq < MIN(?2, last_seq)",
                params![thread.to_string(), seq],
            )
            .map(|n| n > 0)
        })
    }

    pub fn mark_unread(&self, thread: ThreadId) -> Result<bool> {
        self.with(|c| {
            c.execute(
                "UPDATE threads SET seen_seq = last_reply_seq - 1 WHERE id = ?1 AND last_reply_seq > 0 AND seen_seq >= last_reply_seq",
                [thread.to_string()],
            )
            .map(|n| n > 0)
        })
    }

    pub fn copy_events(&self, from: ThreadId, to: ThreadId, up_to: i64) -> Result<i64> {
        self.with(|c| {
            c.execute(
                "INSERT INTO events(thread, seq, ts, kind, data) SELECT ?2, seq, ts, kind, data FROM events WHERE thread = ?1 AND seq <= ?3",
                params![from.to_string(), to.to_string(), up_to],
            )?;
            let n: i64 = c.query_row("SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread = ?1", [to.to_string()], |r| r.get(0))?;
            c.execute("UPDATE threads SET last_seq = ?2 WHERE id = ?1", params![to.to_string(), n])?;
            Ok(n)
        })
    }

    pub fn delete_thread(&self, thread: ThreadId) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM events WHERE thread = ?1", [thread.to_string()])?;
            c.execute(
                "DELETE FROM thread_files WHERE thread = ?1",
                [thread.to_string()],
            )?;
            c.execute(
                "DELETE FROM kv WHERE key >= ?1 AND key < ?2",
                [
                    format!("thread:{thread}:"),
                    format!("thread:{thread}:\u{10FFFF}"),
                ],
            )?;
            c.execute(
                "DELETE FROM swarm_workers WHERE thread = ?1 OR swarm IN (SELECT id FROM swarms WHERE coordinator = ?1)",
                [thread.to_string()],
            )?;
            c.execute(
                "DELETE FROM swarms WHERE coordinator = ?1",
                [thread.to_string()],
            )?;
            c.execute("DELETE FROM threads WHERE id = ?1", [thread.to_string()])
                .map(|_| ())
        })
    }

    pub fn events_tail(&self, thread: ThreadId, limit: i64) -> Result<Vec<StoredEvent>> {
        let last: i64 = self.with(|c| {
            c.query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread = ?1",
                [thread.to_string()],
                |r| r.get(0),
            )
        })?;
        self.events_after(thread, (last - limit).max(0), limit)
    }

    pub fn events_after(
        &self,
        thread: ThreadId,
        after: i64,
        limit: i64,
    ) -> Result<Vec<StoredEvent>> {
        self.stored_events(
            "SELECT seq, ts, data FROM events WHERE thread = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
            params![thread.to_string(), after, limit],
        )
    }

    pub fn turn_marks(&self, thread: ThreadId) -> Result<Vec<StoredEvent>> {
        self.stored_events(
            "SELECT seq, ts, data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind IN ('turn_started', 'turn_completed') ORDER BY seq",
            params![thread.to_string()],
        )
    }

    pub fn turn_starts_before(&self, thread: ThreadId, before: i64, n: i64) -> Result<Vec<i64>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT seq FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq < ?2 ORDER BY seq DESC LIMIT ?3",
            )?;
            st.query_map(params![thread.to_string(), before, n], |r| r.get(0))?
                .collect()
        })
    }

    pub fn turns_between(&self, thread: ThreadId, from: i64, before: i64) -> Result<i64> {
        self.with(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq >= ?2 AND seq < ?3",
                params![thread.to_string(), from, before],
                |r| r.get(0),
            )
        })
    }

    pub fn turn_start(&self, thread: ThreadId, turn: &str, at_most: i64) -> Result<Option<i64>> {
        self.with(|c| {
            c.query_row(
                "SELECT seq FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq <= ?2 AND json_extract(data, '$.turn') = ?3 ORDER BY seq DESC LIMIT 1",
                params![thread.to_string(), at_most, turn],
                |r| r.get(0),
            )
            .optional()
        })
    }

    pub fn event_at(&self, thread: ThreadId, seq: i64) -> Result<Option<StoredEvent>> {
        Ok(self
            .stored_events(
                "SELECT seq, ts, data FROM events WHERE thread = ?1 AND seq = ?2",
                params![thread.to_string(), seq],
            )?
            .pop())
    }

    pub fn messages_between(
        &self,
        thread: ThreadId,
        after: i64,
        upto: i64,
    ) -> Result<Vec<StoredEvent>> {
        self.stored_events(
            "SELECT seq, ts, data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind IN ('turn_started', 'item_completed') AND seq > ?2 AND seq <= ?3 AND (kind = 'turn_started' OR (json_extract(data, '$.item.type') IN ('user_message', 'agent_message') AND json_extract(data, '$.item.parent') IS NULL)) ORDER BY seq",
            params![thread.to_string(), after, upto],
        )
    }

    pub fn events_between(&self, thread: ThreadId, from: i64, to: i64) -> Result<Vec<StoredEvent>> {
        self.stored_events(
            "SELECT seq, ts, data FROM events WHERE thread = ?1 AND seq >= ?2 AND seq < ?3 ORDER BY seq",
            params![thread.to_string(), from, to],
        )
    }

    pub fn last_of_kind_before(
        &self,
        thread: ThreadId,
        kind: &str,
        before: i64,
    ) -> Result<Option<StoredEvent>> {
        Ok(self
            .stored_events(
                "SELECT seq, ts, data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = ?2 AND seq < ?3 ORDER BY seq DESC LIMIT 1",
                params![thread.to_string(), kind, before],
            )?
            .pop())
    }

    pub fn last_turns_started(&self, thread: ThreadId, n: i64) -> Result<Vec<StoredEvent>> {
        self.stored_events(
            "SELECT seq, ts, data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' ORDER BY seq DESC LIMIT ?2",
            params![thread.to_string(), n],
        )
    }

    pub fn open_requests(&self, thread: ThreadId) -> Result<Vec<StoredEvent>> {
        self.stored_events(
            "SELECT seq, ts, data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'request' AND json_extract(data, '$.id') NOT IN (SELECT json_extract(data, '$.id') FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'request_resolved' AND json_extract(data, '$.id') IS NOT NULL) ORDER BY seq",
            params![thread.to_string()],
        )
    }

    pub fn request_resolution(
        &self,
        thread: ThreadId,
        id: &str,
    ) -> Result<Option<RequestResponse>> {
        let found = self.stored_events(
            "SELECT seq, ts, data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'request_resolved' AND json_extract(data, '$.id') = ?2 ORDER BY seq LIMIT 1",
            params![thread.to_string(), id],
        )?;
        Ok(found.into_iter().find_map(|e| match e.event {
            Event::RequestResolved { response, .. } => Some(response),
            _ => None,
        }))
    }

    pub fn open_turn(&self, thread: ThreadId) -> Result<Option<String>> {
        let Some(Event::TurnStarted { turn, .. }) =
            self.last_turns_started(thread, 1)?.pop().map(|e| e.event)
        else {
            return Ok(None);
        };
        let ended = self.stored_events(
            "SELECT seq, ts, data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_completed' AND seq > (SELECT MAX(seq) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started') ORDER BY seq",
            params![thread.to_string()],
        )?;
        Ok((!ended
            .iter()
            .any(|e| matches!(&e.event, Event::TurnCompleted { turn: t, .. } if *t == turn)))
        .then_some(turn))
    }

    pub fn usage_report(
        &self,
        range: app::UsageRange,
        thread: Option<ThreadId>,
        now: i64,
    ) -> Result<app::UsageReport> {
        self.with(|c| crate::usage_stats::report(c, range, thread, now))
    }

    pub fn last_outcome(&self, thread: ThreadId) -> Result<Option<TurnOutcome>> {
        Ok(
            match self
                .last_of_kind_before(thread, "turn_completed", i64::MAX)?
                .map(|e| e.event)
            {
                Some(Event::TurnCompleted { outcome, .. }) => Some(outcome),
                _ => None,
            },
        )
    }

    fn stored_events(&self, sql: &str, p: impl rusqlite::Params) -> Result<Vec<StoredEvent>> {
        self.with(|c| {
            let mut st = c.prepare(sql)?;
            st.query_map(p, |r| {
                let data: String = r.get(2)?;
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, data))
            })?
            .map(|row| {
                row.map(|(seq, ts, data)| StoredEvent {
                    seq,
                    ts,
                    event: serde_json::from_str(&data).unwrap_or(Event::Notice {
                        level: NoticeLevel::Warning,
                        text: "unreadable event".into(),
                    }),
                })
            })
            .collect()
        })
    }
}

fn record_usage(
    tx: &mut rusqlite::Transaction,
    thread: ThreadId,
    seq: i64,
    ts: i64,
    event: &Event,
) {
    if !matches!(event, Event::TurnCompleted { usage: Some(_), .. }) {
        return;
    }
    let recorded = tx.savepoint().and_then(|sp| {
        crate::usage_stats::record(&sp, thread, seq, ts, event)?;
        sp.commit()
    });
    if let Err(e) = recorded {
        tracing::warn!(%thread, "couldn't add a turn to the usage stats: {e}");
    }
}

const THREAD_SELECT: &str = "SELECT id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, created_at, updated_at, pinned_at, settled_at, hidden_at, started_by, last_reply_seq, seen_seq, w_swarm, w_role, w_workspace, w_branch, w_worktree, w_finished FROM threads LEFT JOIN (SELECT w.thread AS w_thread, w.swarm AS w_swarm, w.role AS w_role, w.workspace AS w_workspace, w.branch AS w_branch, w.worktree AS w_worktree, s.finished_at IS NOT NULL AS w_finished FROM swarm_workers w JOIN swarms s ON s.id = w.swarm) ON w_thread = threads.id";

const WORKER_SELECT: &str = "SELECT w.thread, w.swarm, w.role, w.workspace, w.branch, w.worktree, s.finished_at IS NOT NULL, w.batch, w.wake, w.outcome, w.error, w.summary FROM swarm_workers w JOIN swarms s ON s.id = w.swarm";

fn swarm_worker_at(r: &rusqlite::Row, at: usize) -> rusqlite::Result<SwarmWorker> {
    Ok(SwarmWorker {
        swarm: r.get(at)?,
        role: r.get(at + 1)?,
        workspace: Workspace::parse(&r.get::<_, String>(at + 2)?).unwrap_or(Workspace::Inherit),
        branch: r.get(at + 3)?,
        worktree: r.get(at + 4)?,
        finished: r.get(at + 5)?,
    })
}

fn row_swarm_worker(r: &rusqlite::Row, at: usize) -> rusqlite::Result<Option<SwarmWorker>> {
    match r.get::<_, Option<String>>(at)? {
        Some(_) => swarm_worker_at(r, at).map(Some),
        None => Ok(None),
    }
}

fn row_worker(r: &rusqlite::Row) -> rusqlite::Result<Worker> {
    Ok(Worker {
        thread: uuid(r.get(0)?),
        info: swarm_worker_at(r, 1)?,
        batch: r.get(7)?,
        wake: Wake::parse(&r.get::<_, String>(8)?).unwrap_or(Wake::Each),
        outcome: r
            .get::<_, Option<String>>(9)?
            .and_then(|s| Outcome::parse(&s)),
        error: r.get(10)?,
        summary: r.get(11)?,
    })
}

fn row_project(r: &rusqlite::Row) -> rusqlite::Result<Project> {
    Ok(Project {
        id: uuid(r.get(0)?),
        name: r.get(1)?,
        repos: parse(r.get(2)?),
        default_machine: opt_uuid(r.get(3)?),
        provider: r.get(4)?,
        size: r.get(5)?,
        settings: parse(r.get(6)?),
        path: r.get(8)?,
        setup: r.get(9)?,
        env: parse(r.get(10)?),
        allow_main: r.get(11)?,
        trusted: r.get(12)?,
        personal: false,
        kind: r.get(13)?,
        created_at: r.get(7)?,
    })
}

fn row_machine(r: &rusqlite::Row) -> rusqlite::Result<Machine> {
    let info: Option<String> = r.get(6)?;
    Ok(Machine {
        id: uuid(r.get(0)?),
        name: r.get(1)?,
        provider: r.get(2)?,
        status: MachineStatus::parse(&r.get::<_, String>(3)?),
        project: opt_uuid(r.get(4)?),
        size: r.get(5)?,
        info: info.and_then(|s| serde_json::from_str(&s).ok()),
        created_at: r.get(7)?,
        last_seen: r.get(8)?,
        kind: r.get(9)?,
        update_pending: false,
        sleeping: false,
        ephemeral: false,
        expires_at: None,
        use_hub_claude: false,
        apply_kit: false,
    })
}

fn row_thread(r: &rusqlite::Row) -> rusqlite::Result<Thread> {
    Ok(Thread {
        id: uuid(r.get(0)?),
        project: uuid(r.get(1)?),
        title: r.get(2)?,
        agent: AgentKind::parse(&r.get::<_, String>(3)?).unwrap_or(AgentKind::Claude),
        machine: opt_uuid(r.get(4)?),
        session_id: r.get(5)?,
        cwd: r.get(6)?,
        settings: parse(r.get(7)?),
        status: ThreadStatus::parse(&r.get::<_, String>(8)?),
        last_seq: r.get(9)?,
        last_reply_seq: r.get(16)?,
        seen_seq: r.get(17)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        pinned_at: r.get(12)?,
        settled_at: r.get(13)?,
        hidden_at: r.get(14)?,
        started_by: opt_uuid(r.get(15)?),
        worker: row_swarm_worker(r, 18)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(db: &Db, range: app::UsageRange) -> app::UsageReport {
        db.usage_report(range, None, now_ms()).unwrap()
    }

    #[test]
    fn usage_adds_up_each_turn_by_model_thread_and_range() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("corra.db");
        let now = now_ms();
        let hour = 3_600_000;
        let (project, a, b, c) = (new_id(), new_id(), new_id(), new_id());
        let db = Db::open(&path).unwrap();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO projects(id, name, provider, size, created_at) VALUES (?1, 'corra', 'modal', '4x8', 1)",
                [project.to_string()],
            )
            .unwrap();
            for (id, agent, created) in [
                (a, "claude", 1000),
                (b, "claude", 2000),
                (c, "antigravity", 3000),
            ] {
                conn.execute(
                    "INSERT INTO threads(id, project, title, agent, cwd, status, created_at, updated_at) VALUES (?1, ?2, 't', ?3, '~/projects/corra', 'idle', ?4, ?4)",
                    params![id.to_string(), project.to_string(), agent, created],
                )
                .unwrap();
            }
            let session = r#"{"kind":"session","session_id":"s1","model":"claude-opus-5-5","cwd":"/root/projects/corra","tools":["Bash"],"slash_commands":["compact"],"models":[{"id":"default","name":"Default (recommended)","resolved_model":"claude-opus-5-5"},{"id":"haiku","name":"Haiku","resolved_model":"claude-haiku-5-5"}],"efforts":[],"modes":[]}"#;
            let u1_start = r#"{"kind":"turn_started","turn":"01a20d55-6406-737e-b6b0-3ad93db5e7a3","input":[{"type":"text","text":"Fix the failing test"}],"settings":{"permission_mode":"bypassPermissions"}}"#;
            let u1_end = r#"{"kind":"turn_completed","turn":"01a20d55-6406-737e-b6b0-3ad93db5e7a3","outcome":"completed","usage":{"input_tokens":10,"output_tokens":2000,"cache_read_tokens":50000,"cache_write_tokens":8000,"cost_usd":0.5,"duration_ms":60000}}"#;
            let rows: Vec<(ThreadId, i64, i64, &str, String)> = vec![
                (a, 1, now - 3 * hour, "session", session.into()),
                (a, 2, now - 2 * hour - 60_000, "turn_started", u1_start.into()),
                (a, 3, now - 2 * hour, "turn_completed", u1_end.into()),
                (a, 4, now - 72 * hour, "turn_started", r#"{"kind":"turn_started","turn":"t1795520390575-1","input":[{"type":"text","text":"/compact"}],"settings":{"model":"haiku"}}"#.into()),
                (a, 5, now - 72 * hour, "item_started", r#"{"kind":"item_started","turn":"t1795520390575-1","item":{"id":"compact-1","type":"compaction","trigger":"manual"}}"#.into()),
                (a, 6, now - 72 * hour, "item_completed", r#"{"kind":"item_completed","turn":"t1795520390575-1","item":{"id":"compact-1","type":"compaction","trigger":"manual","pre_tokens":19896,"post_tokens":3054,"duration_ms":4215}}"#.into()),
                (a, 7, now - 72 * hour, "turn_completed", r#"{"kind":"turn_completed","turn":"t1795520390575-1","outcome":"completed","usage":{"input_tokens":0,"output_tokens":0,"cache_read_tokens":0,"cache_write_tokens":0,"cost_usd":0.00121272,"duration_ms":4233}}"#.into()),
                (b, 1, now - 3 * hour, "session", session.into()),
                (b, 2, now - 2 * hour - 60_000, "turn_started", u1_start.into()),
                (b, 3, now - 2 * hour, "turn_completed", u1_end.into()),
                (b, 4, now - hour, "turn_started", r#"{"kind":"turn_started","turn":"01a20d5a-fa46-7024-87e4-dadff2834753","input":[{"type":"text","text":"Try another way"}],"settings":{}}"#.into()),
                (b, 5, now - hour, "turn_completed", r#"{"kind":"turn_completed","turn":"01a20d5a-fa46-7024-87e4-dadff2834753","outcome":"interrupted","usage":{"input_tokens":2,"output_tokens":6,"cache_read_tokens":15974,"cache_write_tokens":4759,"cost_usd":0.25,"duration_ms":1022}}"#.into()),
                (c, 1, now - 40 * 24 * hour, "turn_started", r#"{"kind":"turn_started","turn":"01a20d5b-0000-7000-8000-000000000001","input":[{"type":"text","text":"Plan the release"}],"settings":{"model":"gemini-4-neon"}}"#.into()),
                (c, 2, now - 40 * 24 * hour, "turn_completed", r#"{"kind":"turn_completed","turn":"01a20d5b-0000-7000-8000-000000000001","outcome":"completed","usage":{"input_tokens":1000000,"output_tokens":100000,"cache_read_tokens":0,"cache_write_tokens":0}}"#.into()),
                (c, 3, now - 39 * 24 * hour, "turn_started", r#"{"kind":"turn_started","turn":"t1795520390999-0","input":[],"settings":{},"cause":"Continued on its own."}"#.into()),
                (c, 4, now - 39 * 24 * hour, "turn_completed", r#"{"kind":"turn_completed","turn":"t1795520390999-0","outcome":"completed"}"#.into()),
            ];
            drop(conn);
            for (thread, seq, ts, _, data) in rows {
                let event: Event = serde_json::from_str(&data).unwrap();
                let stored = db.append_event(thread, None, ts, &event).unwrap().unwrap();
                assert_eq!(stored.seq, seq);
            }
        }

        let all = usage(&db, app::UsageRange::All);
        assert_eq!(all.totals.turns, 4);
        assert_eq!(all.totals.compactions, 1);
        assert_eq!(all.totals.duration_ms, 60000 + 4233 + 1022);
        assert_eq!(all.totals.output_tokens, 2000 + 6 + 100000);
        assert!(
            (all.totals.cost_usd - 5.25121272).abs() < 1e-9,
            "{}",
            all.totals.cost_usd
        );
        assert!((all.totals.estimated_usd - 4.5).abs() < 1e-9);
        let models: Vec<(&str, u64)> = all
            .models
            .iter()
            .map(|m| (m.key.as_str(), m.totals.turns))
            .collect();
        assert_eq!(
            models,
            [
                ("gemini-4-neon", 1),
                ("claude-opus-5-5", 2),
                ("claude-haiku-5-5", 1)
            ]
        );
        let threads: Vec<(ThreadId, u64)> = all
            .threads
            .iter()
            .map(|t| (t.thread, t.totals.turns))
            .collect();
        assert_eq!(threads, [(c, 1), (a, 2), (b, 1)]);
        let day = usage(&db, app::UsageRange::Day);
        assert_eq!(day.totals.turns, 2);
        assert!((day.totals.cost_usd - 0.75).abs() < 1e-9);

        db.append_event(
            b,
            None,
            now,
            &Event::TurnStarted {
                turn: "01a20d5c-1111-7000-8000-000000000002".into(),
                input: vec![],
                settings: AgentSettings::default(),
                cause: None,
            },
        )
        .unwrap();
        db.append_event(
            b,
            None,
            now,
            &Event::TurnCompleted {
                turn: "01a20d5c-1111-7000-8000-000000000002".into(),
                outcome: TurnOutcome::Completed,
                usage: Some(Usage {
                    input_tokens: 5,
                    output_tokens: 10,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    cost_usd: Some(0.0101),
                    duration_ms: Some(1000),
                    reasoning_tokens: None,
                    models: vec![
                        ModelUsage {
                            model: "claude-opus-5-5".into(),
                            input_tokens: 5,
                            output_tokens: 10,
                            cost_usd: Some(0.01),
                            ..Default::default()
                        },
                        ModelUsage {
                            model: "claude-haiku-5-5".into(),
                            input_tokens: 100,
                            output_tokens: 1,
                            cost_usd: Some(0.0001),
                            ..Default::default()
                        },
                    ],
                }),
                error: None,
                anchor: None,
                resets_at: None,
            },
        )
        .unwrap();
        let after = usage(&db, app::UsageRange::All);
        assert_eq!(after.totals.turns, 5);
        assert_eq!(after.totals.input_tokens, all.totals.input_tokens + 105);
        assert!(
            (after.totals.cost_usd - 5.26131272).abs() < 1e-9,
            "{}",
            after.totals.cost_usd
        );
        drop(db);
        let db = Db::open(&path).unwrap();
        assert_eq!(usage(&db, app::UsageRange::All).totals, after.totals);
    }

    #[test]
    fn a_database_a_newer_hub_changed_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("corra.db");
        assert_eq!(schema_of(&path).unwrap(), None);
        drop(Db::open(&path).unwrap());
        assert_eq!(schema_of(&path).unwrap(), Some(SCHEMA_VERSION));
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        let err = Db::open(&path).err().unwrap();
        assert!(is_newer_database(&err), "{err:#}");
        assert_eq!(schema_of(&path).unwrap(), Some(SCHEMA_VERSION + 1));
    }
}
