use std::path::Path;

use anyhow::{Context, Result, bail};
use corra_proto::*;
use rusqlite::{Connection, Transaction, TransactionBehavior, params};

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

pub(crate) fn migrate(conn: &mut Connection) -> Result<()> {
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
            let d = crate::ua::parse_ua(&name);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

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
