use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde_json::Value;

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
const MIGRATIONS: &[Migration] = &[
    upgrade_tool_calls,
    upgrade_sessions,
    thread_records,
    machine_and_project_records,
    hub_settings,
    hub_records,
    session_lists,
    computer_projects,
    project_setups,
    shared_agent_settings,
    blob_store,
    session_files,
    github_sign_in_only,
    key_registry,
    threads_under_threads,
    no_moves,
    tool_approvals,
    one_codex_and_opencode_key,
    reasoning_tokens,
    limit_history,
    model_prices,
    limit_causes,
    limit_threads,
    price_estimates,
    model_names,
    held_images,
    queue_waits_for_computers,
    tool_calls_by_thread,
    shrink_due,
    project_icons,
    field_clocks_and_changes,
    event_runner_seq,
    fill_changes,
    machine_and_exa_usage,
    phone_machines,
    sleep_cleanup_and_provider_env,
    paired_computer_id,
    machine_sleep_and_temp_limits,
    machine_disks,
    opencode_turn_costs,
    usage_report_indexes,
    fit_stored_modes,
    usage_by_account,
    lost_sessions,
    daytona_disks,
    drop_limit_history,
    agent_choices,
    agent_updates,
    message_search,
    chosen_sizes,
    merge_bases,
    access_grants,
    nothing_lost_on_the_way,
    bypass_everything_in_the_cloud,
    setups_per_machine,
    accounts_and_switches,
    servers,
    unsaid,
    threads_from_outside,
    one_setup_script,
    deleted_projects_keep_their_threads,
    machine_bills,
    dictation,
    queue_for_this_turn,
    turns_threads_started_in,
    servers_agents_rent,
    no_base_images_and_gpt_prices,
    dictated_words_left_alone,
    modes_stay_in_their_thread,
    github_without_asking,
    session_packs,
    packed_events,
    managers_are_threads,
    mcp_servers,
];
pub const SCHEMA_VERSION: i64 = FIRST_VERSION + MIGRATIONS.len() as i64;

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
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("opening {}", path.display()))?;
    Ok(Some(conn.pragma_query_value(
        None,
        "user_version",
        |r| r.get(0),
    )?))
}

pub(crate) fn migrate(conn: &mut Connection, stepped: &mut dyn FnMut()) -> Result<()> {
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
            let began = Instant::now();
            migration(&tx)
                .with_context(|| format!("moving the database to schema version {to}"))?;
            tracing::info!(
                "moved the database to schema version {to} in {:.2} s",
                began.elapsed().as_secs_f64()
            );
            at = to;
            stepped();
        }
    }
    if at == found {
        return Ok(tx.commit()?);
    }
    let began = Instant::now();
    broken_references(&tx)?;
    tx.pragma_update(None, "user_version", at)?;
    tx.commit()?;
    tracing::info!(
        "checked and saved the database at schema version {at} in {:.2} s",
        began.elapsed().as_secs_f64()
    );
    Ok(())
}

fn broken_references(tx: &Transaction) -> Result<()> {
    let broken: Vec<(String, String)> = tx
        .prepare("SELECT \"table\", parent FROM pragma_foreign_key_check GROUP BY 1, 2")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if let Some((table, parent)) = broken.first() {
        bail!("rows of {table} point at {parent} rows that don't exist");
    }
    Ok(())
}

fn table_sql(c: &Connection, name: &str) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = ?1",
        [name],
        |r| r.get(0),
    )
    .optional()?)
}

fn same_shape(a: &str, b: &str) -> bool {
    let tokens = |s: &str| {
        let spaced: String = s
            .chars()
            .flat_map(|c| match c {
                '(' | ')' | ',' => vec![' ', c, ' '],
                c => vec![c],
            })
            .collect();
        spaced
            .split_whitespace()
            .map(str::to_ascii_lowercase)
            .collect::<Vec<_>>()
    };
    tokens(a) == tokens(b)
}

fn rewrite_table(tx: &Transaction, name: &str, sql: &str) -> Result<()> {
    let first = Connection::open_in_memory()?;
    first.execute_batch(SCHEMA)?;
    let Some(expected) = table_sql(&first, name)? else {
        bail!("the starting schema has no table {name}");
    };
    let Some(found) = table_sql(tx, name)? else {
        bail!("no table {name} to rewrite");
    };
    if !same_shape(&found, &expected) {
        bail!(
            "table {name} isn't in the shape this migration rewrites, so it was left as it is: {found}"
        );
    }
    let version: i64 = tx.pragma_query_value(None, "schema_version", |r| r.get(0))?;
    tx.pragma_update(None, "writable_schema", true)?;
    tx.execute(
        "UPDATE sqlite_schema SET sql = ?2 WHERE type = 'table' AND name = ?1",
        params![name, sql],
    )?;
    tx.pragma_update(None, "schema_version", version + 1)?;
    tx.pragma_update(None, "writable_schema", false)?;
    Ok(())
}

fn upgrade_tool_calls(tx: &Transaction) -> Result<()> {
    let mut rows = tx.prepare(
        "SELECT e.thread, e.seq, e.data FROM (SELECT DISTINCT thread FROM events) t
         JOIN events e INDEXED BY events_by_kind ON e.thread = t.thread AND e.kind = 'request'",
    )?;
    let mut changes = vec![];
    let mut found = rows.query([])?;
    while let Some(r) = found.next()? {
        changes.extend(tool_call_change(
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            Asked::Approval,
        ));
    }
    change_tool_calls(tx, &changes, |data| format!("data = {data}"))?;
    tx.execute("DELETE FROM kv WHERE key = 'usage'", [])?;
    Ok(())
}

#[derive(Clone)]
pub struct ToolCallChange {
    thread: String,
    seq: i64,
    was: String,
    path: &'static str,
    name: Option<String>,
    subagent: Option<String>,
}

pub const TOOL_CALL_KINDS: [&str; 2] = ["item_started", "item_completed"];

pub struct ToolCallPage {
    pub changes: Vec<ToolCallChange>,
    pub next: Option<i64>,
}

pub fn tool_call_page(
    c: &Connection,
    thread: &str,
    kind: &str,
    after: i64,
    most_bytes: usize,
) -> Result<ToolCallPage> {
    let mut rows = c.prepare_cached(
        "SELECT seq, data FROM events INDEXED BY events_by_kind
         WHERE thread = ?1 AND kind = ?2 AND seq > ?3 ORDER BY seq",
    )?;
    let mut found = rows.query(params![thread, kind, after])?;
    let mut page = ToolCallPage {
        changes: vec![],
        next: None,
    };
    let mut bytes = 0;
    while let Some(r) = found.next()? {
        let seq: i64 = r.get(0)?;
        if let Some(change) = tool_call_change(thread.to_string(), seq, r.get(1)?, Asked::Item) {
            bytes += change.was.len();
            page.changes.push(change);
        }
        if bytes >= most_bytes {
            page.next = Some(seq);
            break;
        }
    }
    Ok(page)
}

pub fn apply_tool_call_changes(c: &Connection, changes: &[ToolCallChange]) -> Result<usize> {
    change_tool_calls(c, changes, |data| format!("packed = pack({data})"))
}

fn change_tool_calls(
    c: &Connection,
    changes: &[ToolCallChange],
    set: impl Fn(&str) -> String,
) -> Result<usize> {
    let change = |data: &str, was: u8| {
        c.prepare_cached(&format!(
            "UPDATE events SET {} WHERE thread = ?1 AND seq = ?2 AND data = ?{was}",
            set(data)
        ))
    };
    let mut rename = change("json_set(data, ?3, ?4)", 5)?;
    let mut add_subagent = change("json_set(data, '$.item.subagent', json(?3))", 4)?;
    let mut both = change("json_set(data, ?3, ?4, '$.item.subagent', json(?5))", 6)?;
    let mut changed = 0;
    for ch in changes {
        let (thread, seq, was) = (&ch.thread, ch.seq, &ch.was);
        changed += match (&ch.name, &ch.subagent) {
            (Some(name), Some(sub)) => {
                both.execute(params![thread, seq, ch.path, name, sub, was])?
            }
            (Some(name), None) => rename.execute(params![thread, seq, ch.path, name, was])?,
            (None, Some(sub)) => add_subagent.execute(params![thread, seq, sub, was])?,
            (None, None) => 0,
        };
    }
    Ok(changed)
}

#[derive(Clone, Copy)]
enum Asked {
    Item,
    Approval,
}

fn text<'a>(v: &'a Value, at: &str) -> Option<&'a str> {
    v.pointer(at).and_then(Value::as_str)
}

fn tool_call_change(thread: String, seq: i64, was: String, asked: Asked) -> Option<ToolCallChange> {
    let v: Value = match serde_json::from_str(&was) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(
                thread,
                seq,
                "an event isn't JSON, so its tool call keeps the name it has: {e}"
            );
            return None;
        }
    };
    let wanted = match asked {
        Asked::Item => text(&v, "/item/type") == Some("tool_call"),
        Asked::Approval => text(&v, "/request/type") == Some("tool_approval"),
    };
    if !wanted {
        return None;
    }
    let item_name = text(&v, "/item/name");
    let is_item = item_name.is_some();
    let name = item_name
        .or_else(|| text(&v, "/request/tool"))
        .unwrap_or("");
    let at = if is_item {
        "/item/input"
    } else {
        "/request/input"
    };
    let title = text(&v, &format!("{at}/title"));
    let to = renamed_v19(name, title);
    let named = to.as_deref().unwrap_or(name);
    let needs_subagent = text(&v, "/item/type") == Some("tool_call")
        && v.pointer("/item/subagent").is_none_or(Value::is_null)
        && matches!(named, "Agent" | "Task");
    let subagent = needs_subagent.then(|| {
        let input = v.pointer(at).cloned().unwrap_or(Value::Null);
        json(&SubagentV19::of(&input))
    });
    if to.is_none() && subagent.is_none() {
        return None;
    }
    Some(ToolCallChange {
        thread,
        seq,
        was,
        path: if is_item {
            "$.item.name"
        } else {
            "$.request.tool"
        },
        name: to,
        subagent,
    })
}

fn renamed_v19(name: &str, title: Option<&str>) -> Option<String> {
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
    let to = match name.strip_prefix("acp:") {
        Some(kind) => acp(kind).map_or_else(
            || {
                title
                    .filter(|t| !t.trim().is_empty())
                    .map_or_else(|| "Tool".to_string(), tool_name_v19)
            },
            str::to_string,
        ),
        None => tool_name_v19(name),
    };
    (to != name).then_some(to)
}

fn tool_name_v19(raw: &str) -> String {
    let name = raw.trim();
    let name = name
        .strip_prefix("Run ")
        .filter(|n| n.starts_with("mcp_"))
        .unwrap_or(name);
    if let Some(rest) = name.strip_prefix("mcp__")
        && let Some((server, tool)) = rest.split_once("__")
        && !server.is_empty()
        && !tool.is_empty()
    {
        return format!("{server}.{tool}");
    }
    if let Some(rest) = name.strip_prefix("mcp_")
        && let Some((server, tool)) = rest.split_once('_')
        && !server.is_empty()
        && !tool.is_empty()
    {
        return format!("{server}.{tool}");
    }
    name.to_string()
}

#[derive(serde::Serialize)]
struct SubagentV19 {
    description: String,
    prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    background: bool,
}

impl SubagentV19 {
    fn of(input: &Value) -> SubagentV19 {
        let s = |k: &str| {
            input[k]
                .as_str()
                .filter(|v| !v.is_empty())
                .map(String::from)
        };
        SubagentV19 {
            description: s("description").unwrap_or_else(|| "Agent".into()),
            prompt: s("prompt").unwrap_or_default(),
            kind: s("subagent_type"),
            model: s("model"),
            effort: s("effort"),
            background: input["run_in_background"] == true,
        }
    }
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
            let d = device_v20(&name);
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

struct DeviceV20 {
    browser: Option<&'static str>,
    os: Option<&'static str>,
    form: Option<&'static str>,
}

fn device_v20(ua: &str) -> DeviceV20 {
    let has = |s: &str| ua.contains(s);
    let full = has("Chrome/") || has("Firefox/") || has("Safari/") || has("Mobile");
    let (os, form) = if has("iPhone") || has("iPod") {
        (Some("iPhone"), Some("phone"))
    } else if has("iPad") {
        (Some("iPad"), Some("tablet"))
    } else if has("Android") {
        let tablet = full && !has("Mobile");
        (
            Some("Android"),
            Some(if tablet { "tablet" } else { "phone" }),
        )
    } else if has("CrOS") {
        (Some("ChromeOS"), Some("desktop"))
    } else if has("Windows") {
        (Some("Windows"), Some("desktop"))
    } else if has("Macintosh") || has("Mac OS X") {
        (Some("macOS"), Some("desktop"))
    } else if has("Linux") || has("X11") {
        (Some("Linux"), Some("desktop"))
    } else {
        (None, None)
    };
    let ios = matches!(os, Some("iPhone" | "iPad"));
    let browser = if has("Edg/") || has("EdgA/") || has("EdgiOS/") {
        Some("Edge")
    } else if has("OPR/") || has("OPiOS/") {
        Some("Opera")
    } else if has("SamsungBrowser/") {
        Some("Samsung Internet")
    } else if has("Firefox/") || has("FxiOS/") {
        Some("Firefox")
    } else if has("CriOS/") || has("Chrome/") || has("Chromium/") {
        Some("Chrome")
    } else if has("Safari/") || (ios && has("AppleWebKit/")) {
        Some("Safari")
    } else {
        None
    };
    DeviceV20 { browser, os, form }
}

fn json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".into())
}

const THREAD_RECORDS: &str = r#"
DELETE FROM threads WHERE project NOT IN (SELECT id FROM projects);
UPDATE threads SET started_by = NULL WHERE started_by NOT IN (SELECT id FROM threads);
UPDATE threads SET follower = NULL WHERE follower NOT IN (SELECT id FROM threads);
CREATE TABLE new_threads (
    id TEXT PRIMARY KEY,
    project TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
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
    started_by TEXT REFERENCES threads(id) ON DELETE SET NULL,
    follower TEXT REFERENCES threads(id) ON DELETE SET NULL,
    last_reply_seq INTEGER NOT NULL DEFAULT 0,
    seen_seq INTEGER NOT NULL DEFAULT 0,
    sent_at INTEGER,
    moved_from TEXT,
    resume_at TEXT,
    fork_session TEXT,
    fork_message TEXT,
    fork_thread TEXT REFERENCES threads(id) ON DELETE SET NULL,
    held_finish TEXT,
    limit_resets_at INTEGER,
    resume_off INTEGER NOT NULL DEFAULT 0,
    resumes INTEGER NOT NULL DEFAULT 0,
    cache_tokens INTEGER,
    cache_at INTEGER,
    cache_tried INTEGER NOT NULL DEFAULT 0
);
INSERT INTO new_threads (id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, runner_seq,
    created_at, updated_at, pinned_at, settled_at, hidden_at, started_by, follower, last_reply_seq, seen_seq)
  SELECT id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, runner_seq,
    created_at, updated_at, pinned_at, settled_at, hidden_at, started_by, follower, last_reply_seq, seen_seq
  FROM threads;
CREATE TEMP TABLE thread_kv AS
  SELECT substr(key, 8, 36) AS thread, substr(key, 45) AS name, value FROM kv
  WHERE key LIKE 'thread:%' AND substr(key, 44, 1) = ':';
CREATE INDEX temp.thread_kv_by_name ON thread_kv(thread, name);
UPDATE new_threads SET
  sent_at = (SELECT CAST(value AS INTEGER) FROM temp.thread_kv k WHERE k.thread = new_threads.id AND k.name = 'sent'),
  moved_from = (SELECT value FROM temp.thread_kv k WHERE k.thread = new_threads.id AND k.name = 'moved_from'),
  resume_at = (SELECT value FROM temp.thread_kv k WHERE k.thread = new_threads.id AND k.name = 'resume_at'),
  resumes = COALESCE((SELECT CAST(value AS INTEGER) FROM temp.thread_kv k WHERE k.thread = new_threads.id AND k.name = 'continues'), 0),
  fork_session = (SELECT json_extract(value, '$.session') FROM temp.thread_kv k WHERE k.thread = new_threads.id AND k.name = 'fork_of'),
  fork_message = (SELECT json_extract(value, '$.at_message') FROM temp.thread_kv k WHERE k.thread = new_threads.id AND k.name = 'fork_of'),
  fork_thread = (SELECT json_extract(value, '$.thread') FROM temp.thread_kv k WHERE k.thread = new_threads.id AND k.name = 'fork_of'),
  held_finish = (SELECT value FROM kv WHERE key = 'held_finish:' || new_threads.id),
  limit_resets_at = (SELECT CAST(value AS INTEGER) FROM kv WHERE key = 'continue:' || new_threads.id),
  resume_off = EXISTS (SELECT 1 FROM kv WHERE key = 'continue_off:' || new_threads.id),
  cache_tokens = (SELECT json_extract(value, '$.tokens') FROM kv WHERE key = 'cache:' || new_threads.id),
  cache_at = (SELECT json_extract(value, '$.at') FROM kv WHERE key = 'cache:' || new_threads.id),
  cache_tried = COALESCE((SELECT json_extract(value, '$.tried') FROM kv WHERE key = 'cache:' || new_threads.id), 0);
UPDATE new_threads SET fork_thread = NULL WHERE fork_thread NOT IN (SELECT id FROM new_threads);
UPDATE new_threads SET limit_resets_at = NULL, resume_off = 0 WHERE limit_resets_at IS NULL;
CREATE TABLE queue (
    seq INTEGER PRIMARY KEY,
    thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    input TEXT NOT NULL,
    at INTEGER NOT NULL,
    UNIQUE (thread, id)
);
INSERT INTO queue (thread, id, input, at)
  SELECT k.thread, json_extract(q.value, '$.id'), q.value -> '$.input', json_extract(q.value, '$.at')
  FROM temp.thread_kv k JOIN new_threads t ON t.id = k.thread, json_each(k.value) q
  WHERE k.name = 'queue'
  ORDER BY k.thread, q.key;
CREATE TABLE deliveries (
    id TEXT PRIMARY KEY,
    thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    input TEXT NOT NULL,
    settings TEXT,
    at INTEGER NOT NULL
);
CREATE INDEX deliveries_by_thread ON deliveries(thread);
INSERT INTO deliveries (id, thread, input, settings, at)
  SELECT substr(key, 10), json_extract(value, '$.thread'), value -> '$.input',
    CASE WHEN json_type(value, '$.settings') = 'object' THEN value -> '$.settings' END,
    json_extract(value, '$.at')
  FROM kv WHERE key LIKE 'delivery:%' AND json_extract(value, '$.thread') IN (SELECT id FROM new_threads);
CREATE TABLE reminders (
    id TEXT PRIMARY KEY,
    thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    at INTEGER NOT NULL,
    message TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX reminders_by_thread ON reminders(thread, at);
INSERT INTO reminders (id, thread, at, message, created_at)
  SELECT json_extract(value, '$.id'), json_extract(value, '$.thread'), json_extract(value, '$.at'),
    json_extract(value, '$.message'), json_extract(value, '$.created_at')
  FROM kv WHERE key LIKE 'reminder:%' AND json_extract(value, '$.thread') IN (SELECT id FROM new_threads);
CREATE TABLE approvals (
    id TEXT PRIMARY KEY,
    thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    machine TEXT,
    turn TEXT NOT NULL,
    action TEXT NOT NULL,
    input TEXT NOT NULL,
    call INTEGER
);
CREATE INDEX approvals_by_thread ON approvals(thread);
INSERT INTO approvals (id, thread, machine, turn, action, input, call)
  SELECT substr(key, 10), json_extract(value, '$.thread'), json_extract(value, '$.machine'), json_extract(value, '$.turn'),
    json_extract(value, '$.action'), COALESCE(value -> '$.input', 'null'), json_extract(value, '$.call')
  FROM kv WHERE key LIKE 'approval:%' AND json_extract(value, '$.thread') IN (SELECT id FROM new_threads);
DELETE FROM kv WHERE key LIKE 'thread:%' OR key LIKE 'held_finish:%' OR key LIKE 'continue:%' OR key LIKE 'continue_off:%'
  OR key LIKE 'cache:%' OR key LIKE 'delivery:%' OR key LIKE 'reminder:%' OR key LIKE 'approval:%';
DROP TABLE temp.thread_kv;
DROP TABLE threads;
ALTER TABLE new_threads RENAME TO threads;
CREATE INDEX threads_by_project ON threads(project, updated_at);
CREATE INDEX threads_by_machine ON threads(machine);
DELETE FROM swarm_workers WHERE thread NOT IN (SELECT id FROM threads) OR swarm NOT IN (SELECT id FROM swarms WHERE coordinator IN (SELECT id FROM threads));
DELETE FROM swarms WHERE coordinator NOT IN (SELECT id FROM threads);
CREATE TABLE new_swarms (
    id TEXT PRIMARY KEY,
    coordinator TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    finished_at INTEGER
);
INSERT INTO new_swarms SELECT id, coordinator, created_at, finished_at FROM swarms;
CREATE TABLE new_swarm_workers (
    thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    swarm TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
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
INSERT INTO new_swarm_workers
  SELECT thread, swarm, role, workspace, branch, worktree, batch, wake, outcome, error, summary, created_at
  FROM swarm_workers ORDER BY rowid;
DROP TABLE swarm_workers;
DROP TABLE swarms;
ALTER TABLE new_swarms RENAME TO swarms;
ALTER TABLE new_swarm_workers RENAME TO swarm_workers;
CREATE UNIQUE INDEX one_open_swarm ON swarms(coordinator) WHERE finished_at IS NULL;
CREATE INDEX swarms_by_coordinator ON swarms(coordinator);
CREATE INDEX swarm_workers_by_batch ON swarm_workers(batch);
DELETE FROM events WHERE thread IN (SELECT DISTINCT thread FROM events WHERE thread NOT IN (SELECT id FROM threads));
DELETE FROM thread_files WHERE thread IN (SELECT DISTINCT thread FROM thread_files WHERE thread NOT IN (SELECT id FROM threads));
"#;

const EVENTS_WITH_THREAD: &str = "CREATE TABLE events (
    thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    kind TEXT NOT NULL,
    data TEXT NOT NULL,
    PRIMARY KEY (thread, seq)
) WITHOUT ROWID";

const FILES_WITH_THREAD: &str = "CREATE TABLE thread_files (
    thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    part INTEGER NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY (thread, path, part)
) WITHOUT ROWID";

fn thread_records(tx: &Transaction) -> Result<()> {
    tx.execute_batch(THREAD_RECORDS)?;
    rewrite_table(tx, "events", EVENTS_WITH_THREAD)?;
    rewrite_table(tx, "thread_files", FILES_WITH_THREAD)?;
    Ok(())
}

const MACHINE_AND_PROJECT_RECORDS: &str = r#"
CREATE TABLE new_projects (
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
    allow_main INTEGER NOT NULL DEFAULT 0,
    trusted INTEGER NOT NULL DEFAULT 0,
    kind TEXT,
    personal_machine TEXT UNIQUE,
    setup_ok INTEGER,
    setup_at INTEGER,
    setup_ran TEXT,
    setup_log TEXT,
    setup_failed TEXT
);
INSERT INTO new_projects (id, name, repos, default_machine, provider, size, settings, created_at, path, setup, env,
    allow_main, trusted, kind)
  SELECT id, name, repos, default_machine, provider, size, settings, created_at, path, setup, env,
    allow_main, trusted, kind
  FROM projects;
UPDATE new_projects SET
  personal_machine = (SELECT value FROM kv WHERE key = 'personal_project_owner:' || new_projects.id),
  setup_ok = (SELECT json_extract(value, '$.ok') FROM kv WHERE key = 'project:' || new_projects.id || ':setup_log'),
  setup_at = (SELECT json_extract(value, '$.at') FROM kv WHERE key = 'project:' || new_projects.id || ':setup_log'),
  setup_ran = (SELECT json_extract(value, '$.setup') FROM kv WHERE key = 'project:' || new_projects.id || ':setup_log'),
  setup_log = (SELECT json_extract(value, '$.log') FROM kv WHERE key = 'project:' || new_projects.id || ':setup_log'),
  setup_failed = (SELECT value FROM kv WHERE key = 'setup_failed:' || new_projects.id);
UPDATE new_projects SET personal_machine = NULL WHERE personal_machine NOT IN (SELECT id FROM machines);
DROP TABLE projects;
ALTER TABLE new_projects RENAME TO projects;
CREATE TABLE new_machines (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    provider TEXT NOT NULL,
    status TEXT NOT NULL,
    project TEXT REFERENCES projects(id) ON DELETE SET NULL,
    size TEXT NOT NULL,
    info TEXT,
    token_hash TEXT NOT NULL UNIQUE,
    provider_ref TEXT,
    created_at INTEGER NOT NULL,
    last_seen INTEGER,
    install_id TEXT,
    sleep_ref TEXT,
    kind TEXT,
    awake_since INTEGER,
    starting_since INTEGER,
    fresh_for TEXT,
    expires_at INTEGER,
    use_hub_claude INTEGER NOT NULL DEFAULT 0,
    apply_kit INTEGER NOT NULL DEFAULT 0
);
INSERT INTO new_machines (id, name, provider, status, project, size, info, token_hash, provider_ref, created_at,
    last_seen, install_id, sleep_ref, kind)
  SELECT id, name, provider, status, CASE WHEN project IN (SELECT id FROM projects) THEN project END, size, info,
    token_hash, CASE WHEN status != 'destroyed' THEN provider_ref END, created_at, last_seen, install_id, sleep_ref, kind
  FROM machines;
UPDATE new_machines SET
  awake_since = CASE WHEN status NOT IN ('asleep', 'destroyed')
    THEN (SELECT CAST(value AS INTEGER) FROM kv WHERE key = 'awake_since:' || new_machines.id) END,
  starting_since = CASE WHEN status IN ('creating', 'failed')
    THEN (SELECT CAST(value AS INTEGER) FROM kv WHERE key = 'starting_since:' || new_machines.id) END,
  fresh_for = CASE WHEN status != 'destroyed'
    THEN (SELECT json_extract(value, '$.thread') FROM kv WHERE key = 'ephemeral_machine:' || new_machines.id) END,
  expires_at = CASE WHEN status != 'destroyed'
    THEN (SELECT json_extract(value, '$.expires_at') FROM kv WHERE key = 'ephemeral_machine:' || new_machines.id) END,
  use_hub_claude = COALESCE((SELECT json_extract(value, '$.use_hub_claude') FROM kv WHERE key = 'machine_prefs:' || new_machines.id), 0),
  apply_kit = COALESCE((SELECT json_extract(value, '$.apply_kit') FROM kv WHERE key = 'machine_prefs:' || new_machines.id), 0);
DROP TABLE machines;
ALTER TABLE new_machines RENAME TO machines;
CREATE INDEX machines_by_project ON machines(project);
DELETE FROM kv WHERE key LIKE 'awake_since:%' OR key LIKE 'starting_since:%' OR key LIKE 'ephemeral_machine:%'
  OR key LIKE 'machine_prefs:%' OR key LIKE 'personal_project:%' OR key LIKE 'personal_project_owner:%'
  OR key LIKE 'setup_failed:%' OR (key LIKE 'project:%' AND key LIKE '%:setup_log');
"#;

fn machine_and_project_records(tx: &Transaction) -> Result<()> {
    tx.execute_batch(MACHINE_AND_PROJECT_RECORDS)?;
    Ok(())
}

const HUB_TABLES: &str = r#"
CREATE TABLE settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    retention_days INTEGER,
    auto_settle_days INTEGER,
    auto_resume INTEGER NOT NULL,
    compact_idle INTEGER NOT NULL,
    compact_over INTEGER NOT NULL,
    auto_compact_window INTEGER,
    setup_repo TEXT,
    notify_needs INTEGER NOT NULL,
    notify_done INTEGER NOT NULL,
    notify_failed INTEGER NOT NULL
);
CREATE TABLE hub (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    hub_id TEXT NOT NULL,
    access_key TEXT,
    retention_last INTEGER
);
INSERT INTO hub (id, hub_id, access_key, retention_last) VALUES (1,
  COALESCE((SELECT value FROM kv WHERE key = 'hub_id'), lower(hex(randomblob(16)))),
  (SELECT value FROM kv WHERE key = 'access_key'),
  (SELECT CAST(value AS INTEGER) FROM kv WHERE key = 'retention_last'));
CREATE TABLE agent_picks (
    agent TEXT PRIMARY KEY,
    settings TEXT NOT NULL
);
INSERT INTO agent_picks (agent, settings)
  SELECT substr(key, 6), json_remove(value, '$.agent') FROM kv WHERE key LIKE 'pick:%' AND json_valid(value);
DELETE FROM kv WHERE key IN ('settings', 'hub_id', 'access_key', 'retention_last') OR key LIKE 'pick:%';
"#;

fn hub_settings(tx: &Transaction) -> Result<()> {
    let old: Option<String> = tx
        .query_row("SELECT value FROM kv WHERE key = 'settings'", [], |r| {
            r.get(0)
        })
        .optional()?;
    let old = old
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let s = settings_of(&old);
    let setup_repo = old["setup_repo"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    tx.execute_batch(HUB_TABLES)?;
    tx.execute(
        "INSERT INTO settings (id, retention_days, auto_settle_days, auto_resume, compact_idle, compact_over, auto_compact_window, setup_repo, notify_needs, notify_done, notify_failed) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            s.retention_days,
            s.auto_settle_days,
            s.auto_resume,
            s.compact_idle,
            s.compact_over as i64,
            s.auto_compact_window.column(),
            setup_repo,
            s.notify.needs,
            s.notify.done,
            s.notify.failed
        ],
    )?;
    Ok(())
}

const HUB_RECORDS: &str = r#"
CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    method TEXT NOT NULL,
    name TEXT NOT NULL,
    browser TEXT,
    os TEXT,
    form TEXT,
    created_at INTEGER NOT NULL,
    used_at INTEGER,
    expires_at INTEGER NOT NULL
);
CREATE TABLE push_subscriptions (
    session TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    endpoint TEXT NOT NULL,
    p256dh TEXT NOT NULL,
    auth TEXT NOT NULL,
    client TEXT NOT NULL,
    os TEXT,
    form TEXT,
    at INTEGER NOT NULL
);
CREATE TABLE secrets (
    name TEXT PRIMARY KEY,
    sealed TEXT NOT NULL
);
CREATE TABLE env_vars (
    key TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    var TEXT NOT NULL
);
CREATE TABLE usage_readings (
    agent TEXT PRIMARY KEY,
    reading TEXT NOT NULL
);
CREATE TABLE client_sends (
    id TEXT PRIMARY KEY,
    at INTEGER NOT NULL
);
CREATE TABLE push_grants (
    key TEXT PRIMARY KEY,
    at INTEGER NOT NULL
);
CREATE TABLE default_branches (
    repo TEXT PRIMARY KEY,
    branch TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE TABLE base_images (
    provider TEXT PRIMARY KEY,
    recipe TEXT NOT NULL,
    image TEXT NOT NULL
);
INSERT INTO sessions (id, kind, method, name, browser, os, form, created_at, used_at, expires_at)
  SELECT substr(key, 9), COALESCE(json_extract(value, '$.kind'), 'device'),
    COALESCE(json_extract(value, '$.method'), 'cli'), COALESCE(json_extract(value, '$.name'), ''),
    json_extract(value, '$.browser'), json_extract(value, '$.os'), json_extract(value, '$.form'),
    COALESCE(json_extract(value, '$.created'), 0), json_extract(value, '$.used'), json_extract(value, '$.expires')
  FROM kv WHERE key >= 'session:' AND key < 'session;' AND json_valid(value)
    AND json_type(value, '$.expires') = 'integer' AND json_extract(value, '$.expires') > unixepoch() * 1000;
INSERT INTO push_subscriptions (session, endpoint, p256dh, auth, client, os, form, at)
  SELECT substr(key, 6), json_extract(value, '$.endpoint'), json_extract(value, '$.p256dh'),
    json_extract(value, '$.auth'), COALESCE(json_extract(value, '$.device.client'), 'browser'),
    json_extract(value, '$.device.os'), json_extract(value, '$.device.form'), COALESCE(json_extract(value, '$.at'), 0)
  FROM kv WHERE key >= 'push:' AND key < 'push;' AND json_valid(value)
    AND json_extract(value, '$.endpoint') IS NOT NULL AND json_extract(value, '$.p256dh') IS NOT NULL
    AND json_extract(value, '$.auth') IS NOT NULL AND substr(key, 6) IN (SELECT id FROM sessions);
INSERT INTO secrets (name, sealed)
  SELECT substr(key, 8), value FROM kv WHERE key >= 'secret:' AND key < 'secret;';
DELETE FROM secrets WHERE name >= 'machine_token.' AND name < 'machine_token/'
  AND substr(name, 15) NOT IN (SELECT id FROM machines WHERE status != 'destroyed');
INSERT INTO env_vars (key, label, var)
  SELECT substr(s.name, 5), COALESCE(json_extract(m.value, '$.label'), substr(s.name, 5)),
    COALESCE(json_extract(m.value, '$.var'), substr(s.name, 5))
  FROM secrets s LEFT JOIN kv m ON m.key = 'env_meta:' || substr(s.name, 5) AND json_valid(m.value)
  WHERE s.name >= 'env.' AND s.name < 'env/';
INSERT INTO usage_readings (agent, reading)
  SELECT substr(key, 7), value FROM kv WHERE key >= 'usage:' AND key < 'usage;' AND json_valid(value);
INSERT INTO client_sends (id, at)
  SELECT substr(key, 6), CAST(value AS INTEGER) FROM kv
  WHERE key >= 'sent:' AND key < 'sent;' AND CAST(value AS INTEGER) > unixepoch() * 1000 - 86400000;
INSERT INTO push_grants (key, at)
  SELECT substr(key, 9), CAST(value AS INTEGER) FROM kv
  WHERE key >= 'push_ok:' AND key < 'push_ok;' AND CAST(value AS INTEGER) > unixepoch() * 1000 - 3600000;
INSERT INTO default_branches (repo, branch, at)
  SELECT substr(key, 16), json_extract(value, '$.branch'), json_extract(value, '$.at') FROM kv
  WHERE key >= 'default_branch:' AND key < 'default_branch;' AND json_valid(value)
    AND json_type(value, '$.branch') = 'text' AND json_type(value, '$.at') = 'integer';
INSERT INTO base_images (provider, recipe, image)
  SELECT 'modal', substr(key, 18), value FROM kv
  WHERE key >= 'modal.base_image:' AND key < 'modal.base_image;' ORDER BY rowid DESC LIMIT 1;
INSERT INTO base_images (provider, recipe, image)
  SELECT 'daytona', substr(key, 20), value FROM kv
  WHERE key >= 'daytona.base_image:' AND key < 'daytona.base_image;' ORDER BY rowid DESC LIMIT 1;
DROP TABLE kv;
"#;

fn hub_records(tx: &Transaction) -> Result<()> {
    tx.execute_batch(HUB_RECORDS)?;
    Ok(())
}

fn session_lists(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "UPDATE events INDEXED BY events_by_kind SET data = json_insert(data, '$.tools', json('[]'), '$.slash_commands', json('[]'), '$.models', json('[]'), '$.efforts', json('[]'), '$.modes', json('[]'))
         WHERE thread IN (SELECT id FROM threads) AND kind = 'session'
           AND (json_type(data, '$.tools') IS NULL OR json_type(data, '$.slash_commands') IS NULL
             OR json_type(data, '$.models') IS NULL OR json_type(data, '$.efforts') IS NULL
             OR json_type(data, '$.modes') IS NULL);",
    )?;
    Ok(())
}

const COMPUTER_PROJECTS: &str = r#"
CREATE TABLE new_projects (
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
    allow_main INTEGER NOT NULL DEFAULT 0,
    trusted INTEGER NOT NULL DEFAULT 0,
    kind TEXT,
    computer TEXT UNIQUE REFERENCES machines(id) ON DELETE SET NULL,
    setup_ok INTEGER,
    setup_at INTEGER,
    setup_ran TEXT,
    setup_log TEXT,
    setup_failed TEXT
);
INSERT INTO new_projects (id, name, repos, default_machine, provider, size, settings, created_at, path, setup, env,
    allow_main, trusted, kind, computer, setup_ok, setup_at, setup_ran, setup_log, setup_failed)
  SELECT id, name, repos, COALESCE(personal_machine, default_machine), provider, size, settings, created_at,
    CASE WHEN personal_machine IS NOT NULL THEN '~' ELSE path END, setup, env, allow_main, trusted, kind,
    personal_machine, setup_ok, setup_at, setup_ran, setup_log, setup_failed
  FROM projects;
DROP TABLE projects;
ALTER TABLE new_projects RENAME TO projects;
"#;

fn computer_projects(tx: &Transaction) -> Result<()> {
    tx.execute_batch(COMPUTER_PROJECTS)?;
    let alone: Vec<(String, String)> = tx
        .prepare(
            "SELECT id, name FROM machines WHERE provider = 'existing' AND status NOT IN ('destroying', 'destroyed')
               AND id NOT IN (SELECT computer FROM projects WHERE computer IS NOT NULL)
             ORDER BY created_at",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (machine, computer) in alone {
        let base = project_name_v26(&computer);
        let mut name = base.clone();
        let mut i = 2;
        while tx
            .query_row(
                "SELECT 1 FROM projects WHERE name = ?1",
                [&name],
                |_| Ok(()),
            )
            .optional()?
            .is_some()
        {
            name = format!("{base}-{i}");
            i += 1;
        }
        tx.execute(
            "INSERT INTO projects (id, name, default_machine, computer, provider, size, created_at, path)
             VALUES (?1, ?2, ?3, ?3, 'existing', '4x8', CAST(unixepoch('subsec') * 1000 AS INTEGER), '~')",
            params![uuid::Uuid::now_v7().to_string(), name, machine],
        )?;
    }
    Ok(())
}

fn project_name_v26(computer: &str) -> String {
    let name: String = computer
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if name.trim_matches('-').is_empty() {
        "computer".into()
    } else {
        name
    }
}

const PROJECT_SETUPS: &str = r#"
ALTER TABLE projects ADD COLUMN rules TEXT NOT NULL DEFAULT '';
ALTER TABLE projects ADD COLUMN tools TEXT NOT NULL DEFAULT '[]';
ALTER TABLE projects ADD COLUMN packages TEXT NOT NULL DEFAULT '[]';
ALTER TABLE projects ADD COLUMN script TEXT NOT NULL DEFAULT '';
ALTER TABLE projects DROP COLUMN setup;
ALTER TABLE projects DROP COLUMN setup_ran;
ALTER TABLE settings DROP COLUMN setup_repo;
"#;

fn project_setups(tx: &Transaction) -> Result<()> {
    tx.execute_batch(PROJECT_SETUPS)?;
    Ok(())
}

const SHARED_AGENT_SETTINGS: &str = r#"
ALTER TABLE settings ADD COLUMN agent_rules TEXT NOT NULL DEFAULT '';
ALTER TABLE settings ADD COLUMN git_name TEXT NOT NULL DEFAULT '';
ALTER TABLE settings ADD COLUMN git_email TEXT NOT NULL DEFAULT '';
ALTER TABLE settings ADD COLUMN agent_memory INTEGER NOT NULL DEFAULT 0;
ALTER TABLE settings ADD COLUMN ai_attribution INTEGER NOT NULL DEFAULT 0;
ALTER TABLE settings ADD COLUMN agent_telemetry INTEGER NOT NULL DEFAULT 0;
CREATE TABLE skill_files (
    skill TEXT NOT NULL,
    path TEXT NOT NULL,
    executable INTEGER NOT NULL DEFAULT 0,
    sha256 TEXT NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY (skill, path)
);
CREATE INDEX skill_files_by_sha256 ON skill_files(sha256);
ALTER TABLE machines RENAME COLUMN apply_kit TO apply_setup;
"#;

fn shared_agent_settings(tx: &Transaction) -> Result<()> {
    tx.execute_batch(SHARED_AGENT_SETTINGS)?;
    Ok(())
}

const BLOB_STORE: &str = r#"
CREATE TABLE blobs (
    sha256 TEXT PRIMARY KEY,
    size INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    orphaned_at INTEGER,
    deleting INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE INDEX blobs_by_orphaned ON blobs(orphaned_at) WHERE orphaned_at IS NOT NULL;
CREATE TABLE event_blobs (
    thread TEXT NOT NULL,
    seq INTEGER NOT NULL,
    blob TEXT NOT NULL REFERENCES blobs(sha256),
    PRIMARY KEY (thread, seq, blob),
    FOREIGN KEY (thread, seq) REFERENCES events(thread, seq) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX event_blobs_by_blob ON event_blobs(blob);
CREATE TRIGGER event_blob_alive BEFORE INSERT ON event_blobs
WHEN (SELECT deleting FROM blobs WHERE sha256 = NEW.blob) <> 0
BEGIN SELECT RAISE(ABORT, 'that blob is being deleted'); END;
CREATE TRIGGER event_blob_kept AFTER INSERT ON event_blobs
BEGIN UPDATE blobs SET orphaned_at = NULL WHERE sha256 = NEW.blob AND orphaned_at IS NOT NULL; END;
"#;

fn blob_store(tx: &Transaction) -> Result<()> {
    tx.execute_batch(BLOB_STORE)?;
    Ok(())
}

const SESSION_FILES: &str = r#"
CREATE TABLE session_files (
    thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    size INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (thread, path)
) WITHOUT ROWID;
CREATE TABLE session_chunks (
    thread TEXT NOT NULL,
    path TEXT NOT NULL,
    idx INTEGER NOT NULL,
    blob TEXT NOT NULL REFERENCES blobs(sha256),
    PRIMARY KEY (thread, path, idx),
    FOREIGN KEY (thread, path) REFERENCES session_files(thread, path) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX session_chunks_by_blob ON session_chunks(blob);
CREATE TRIGGER session_chunk_alive BEFORE INSERT ON session_chunks
WHEN (SELECT deleting FROM blobs WHERE sha256 = NEW.blob) <> 0
BEGIN SELECT RAISE(ABORT, 'that blob is being deleted'); END;
CREATE TRIGGER session_chunk_kept AFTER INSERT ON session_chunks
BEGIN UPDATE blobs SET orphaned_at = NULL WHERE sha256 = NEW.blob AND orphaned_at IS NOT NULL; END;
CREATE TABLE moving (
    thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE
) WITHOUT ROWID;
INSERT INTO moving SELECT id FROM threads;
"#;

fn session_files(tx: &Transaction) -> Result<()> {
    tx.execute_batch(SESSION_FILES)?;
    Ok(())
}

fn github_sign_in_only(tx: &Transaction) -> Result<()> {
    tx.execute(
        "DELETE FROM secrets WHERE name IN ('github.token', 'github.oauth')",
        [],
    )?;
    Ok(())
}

const KEY_REGISTRY: &str = r#"
DELETE FROM secrets
WHERE name NOT IN ('key-check', 'push.vapid', 'github.oauth', 'exa.api_key', 'claude.token', 'anthropic.api_key',
    'gemini.api_key', 'codex.access_token', 'openai.api_key', 'opencode.api_key', 'openrouter.api_key',
    'modal.token_id', 'modal.token_secret', 'sprites.token', 'daytona.api_key', 'daytona.api_url', 'e2b.api_key',
    'e2b.template', 'e2b.domain')
  AND NOT (name >= 'machine_token.' AND name < 'machine_token/')
  AND NOT (name >= 'env.' AND name < 'env/');
ALTER TABLE machines RENAME COLUMN use_hub_claude TO use_hub_logins;
"#;

fn key_registry(tx: &Transaction) -> Result<()> {
    tx.execute_batch(KEY_REGISTRY)?;
    Ok(())
}

const THREADS_UNDER_THREADS: &str = r#"
ALTER TABLE threads ADD COLUMN nested INTEGER NOT NULL DEFAULT 0;
ALTER TABLE threads ADD COLUMN worktree TEXT;
ALTER TABLE threads ADD COLUMN branch TEXT;
CREATE TABLE waits (
    thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    waiter TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    batch TEXT NOT NULL,
    outcome TEXT,
    error TEXT,
    summary TEXT
);
CREATE INDEX waits_by_batch ON waits(batch);
CREATE INDEX waits_by_waiter ON waits(waiter);
CREATE TEMP TABLE workers AS
  SELECT w.rowid AS n, w.thread, s.coordinator, s.finished_at IS NULL AS open, w.workspace, w.branch, w.worktree,
    w.batch, w.wake, w.outcome, w.error, w.summary
  FROM swarm_workers w JOIN swarms s ON s.id = w.swarm;
UPDATE threads SET
  nested = 1,
  started_by = (SELECT coordinator FROM temp.workers w WHERE w.thread = threads.id),
  worktree = (SELECT COALESCE(w.worktree, threads.cwd) FROM temp.workers w
    WHERE w.thread = threads.id AND w.workspace = 'worktree' AND w.branch IS NOT NULL),
  branch = (SELECT w.branch FROM temp.workers w
    WHERE w.thread = threads.id AND w.workspace = 'worktree' AND w.branch IS NOT NULL)
WHERE id IN (SELECT thread FROM temp.workers);
INSERT INTO waits (thread, waiter, batch, outcome, error, summary)
  SELECT thread, coordinator, batch, outcome, error, summary FROM temp.workers
  WHERE open AND wake = 'batch' ORDER BY n;
UPDATE threads SET follower = (SELECT coordinator FROM temp.workers w WHERE w.thread = threads.id)
WHERE follower IS NULL
  AND id IN (SELECT thread FROM temp.workers WHERE open AND wake = 'each')
  AND NOT EXISTS (SELECT 1 FROM temp.workers w JOIN threads c ON c.id = w.coordinator
    WHERE w.thread = threads.id AND c.follower = threads.id);
DROP TABLE temp.workers;
DROP TABLE swarm_workers;
DROP TABLE swarms;
"#;

fn threads_under_threads(tx: &Transaction) -> Result<()> {
    tx.execute_batch(THREADS_UNDER_THREADS)?;
    Ok(())
}

const NO_MOVES: &str = r#"
ALTER TABLE threads DROP COLUMN moved_from;
DELETE FROM session_chunks WHERE path >= 'work/' AND path < 'work0';
DELETE FROM session_files WHERE path >= 'work/' AND path < 'work0';
DELETE FROM thread_files WHERE path >= 'work/' AND path < 'work0';
"#;

fn no_moves(tx: &Transaction) -> Result<()> {
    tx.execute_batch(NO_MOVES)?;
    Ok(())
}

const TOOL_APPROVALS: &str = r#"
ALTER TABLE queue ADD COLUMN approved TEXT;
ALTER TABLE deliveries ADD COLUMN approved TEXT;
"#;

fn tool_approvals(tx: &Transaction) -> Result<()> {
    tx.execute_batch(TOOL_APPROVALS)?;
    Ok(())
}

fn one_codex_and_opencode_key(tx: &Transaction) -> Result<()> {
    tx.execute(
        "DELETE FROM secrets WHERE name IN ('codex.access_token', 'openrouter.api_key')",
        [],
    )?;
    Ok(())
}

fn reasoning_tokens(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE usage_turns ADD COLUMN reasoning_tokens INTEGER NOT NULL DEFAULT 0;
         CREATE TEMP TABLE turn_reasoning AS
           SELECT e.thread, json_extract(e.data, '$.turn') AS turn, e.seq,
             json_extract(e.data, '$.usage.reasoning_tokens') AS tokens
           FROM (SELECT DISTINCT thread FROM usage_turns WHERE turns = 1) u
           JOIN events e INDEXED BY events_by_kind ON e.thread = u.thread AND e.kind = 'turn_completed'
           WHERE json_type(e.data, '$.usage.reasoning_tokens') = 'integer';
         CREATE INDEX temp.turn_reasoning_by_turn ON turn_reasoning(thread, turn, seq);
         UPDATE usage_turns SET reasoning_tokens = COALESCE((
             SELECT r.tokens FROM temp.turn_reasoning r
             WHERE r.thread = usage_turns.thread AND r.turn = usage_turns.turn
             ORDER BY r.seq DESC LIMIT 1), 0)
         WHERE turns = 1;
         DROP TABLE temp.turn_reasoning;",
    )?;
    Ok(())
}

fn limit_history(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE limit_readings (
             id INTEGER PRIMARY KEY,
             agent TEXT NOT NULL,
             window TEXT NOT NULL,
             at INTEGER NOT NULL,
             label TEXT NOT NULL,
             used_pct REAL,
             resets_at INTEGER,
             blocked INTEGER NOT NULL
         );
         CREATE INDEX limit_readings_by_at ON limit_readings(at);
         INSERT INTO limit_readings (agent, window, at, label, used_pct, resets_at, blocked)
           SELECT r.agent, json_extract(w.value, '$.key'), json_extract(r.reading, '$.updated_at'),
             COALESCE(json_extract(w.value, '$.label'), json_extract(w.value, '$.key')),
             json_extract(w.value, '$.used_pct'), json_extract(w.value, '$.resets_at'),
             COALESCE(json_extract(w.value, '$.blocked'), 0)
           FROM usage_readings r, json_each(r.reading, '$.windows') w
           WHERE json_valid(r.reading) AND json_type(r.reading, '$.updated_at') = 'integer'
             AND json_type(w.value, '$.key') = 'text';",
    )?;
    Ok(())
}

fn model_prices(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE model_prices (
             provider TEXT NOT NULL,
             model TEXT NOT NULL,
             input REAL NOT NULL,
             output REAL NOT NULL,
             cache_read REAL NOT NULL,
             cache_write REAL NOT NULL,
             PRIMARY KEY (provider, model)
         ) WITHOUT ROWID;
         ALTER TABLE hub ADD COLUMN prices_at INTEGER;",
    )?;
    Ok(())
}

fn limit_causes(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE limit_readings ADD COLUMN cause TEXT NOT NULL DEFAULT 'reading';
         ALTER TABLE limit_readings ADD COLUMN thread TEXT;",
    )?;
    Ok(())
}

fn limit_threads(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE limit_readings_new (
             id INTEGER PRIMARY KEY,
             agent TEXT NOT NULL,
             window TEXT NOT NULL,
             at INTEGER NOT NULL,
             label TEXT NOT NULL,
             used_pct REAL,
             resets_at INTEGER,
             blocked INTEGER NOT NULL,
             cause TEXT NOT NULL DEFAULT 'reading',
             thread TEXT REFERENCES threads(id) ON DELETE CASCADE
         );
         INSERT INTO limit_readings_new
           SELECT id, agent, window, at, label, used_pct, resets_at, blocked, cause, thread
             FROM limit_readings
            WHERE thread IS NULL OR thread IN (SELECT id FROM threads);
         DROP TABLE limit_readings;
         ALTER TABLE limit_readings_new RENAME TO limit_readings;
         CREATE INDEX limit_readings_by_at ON limit_readings(at);
         CREATE INDEX limit_readings_by_thread ON limit_readings(thread);",
    )?;
    Ok(())
}

fn price_estimates(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE usage_turns ADD COLUMN estimate_usd REAL;
         INSERT OR REPLACE INTO model_prices (provider, model, input, output, cache_read, cache_write) VALUES
           ('corra-seed', 'claude-fable-5-2', 8.0, 40.0, 0.20, 10.0),
           ('corra-seed', 'claude-mythos-5-2', 8.0, 40.0, 0.20, 10.0),
           ('corra-seed', 'claude-fable-5-1', 10.0, 50.0, 0.25, 12.5),
           ('corra-seed', 'claude-mythos-5-1', 10.0, 50.0, 0.25, 12.5),
           ('corra-seed', 'claude-fable-5', 10.0, 50.0, 1.0, 12.5),
           ('corra-seed', 'claude-mythos-5', 10.0, 50.0, 1.0, 12.5),
           ('corra-seed', 'claude-opus-5-5', 4.0, 20.0, 0.20, 5.0),
           ('corra-seed', 'claude-opus-5', 5.0, 25.0, 0.50, 6.25),
           ('corra-seed', 'claude-opus-4-8', 5.0, 25.0, 0.50, 6.25),
           ('corra-seed', 'claude-opus-4-7', 5.0, 25.0, 0.50, 6.25),
           ('corra-seed', 'claude-opus-4-6', 5.0, 25.0, 0.50, 6.25),
           ('corra-seed', 'claude-opus-4-5', 5.0, 25.0, 0.50, 6.25),
           ('corra-seed', 'claude-sonnet-5-5', 2.0, 10.0, 0.10, 2.5),
           ('corra-seed', 'claude-sonnet-5', 2.0, 10.0, 0.20, 2.5),
           ('corra-seed', 'claude-sonnet-4-6', 3.0, 15.0, 0.30, 3.75),
           ('corra-seed', 'claude-sonnet-4-5', 3.0, 15.0, 0.30, 3.75),
           ('corra-seed', 'claude-haiku-5-5', 0.10, 0.50, 0.01, 0.125),
           ('corra-seed', 'claude-haiku-4-5', 1.0, 5.0, 0.10, 1.25),
           ('corra-seed', 'gemini-4-carbon', 4.0, 20.0, 0.20, 4.0),
           ('corra-seed', 'gemini-4-argon', 4.0, 20.0, 0.20, 4.0),
           ('corra-seed', 'gemini-4-neon', 3.0, 15.0, 0.15, 3.0),
           ('corra-seed', 'gemini-4-hydrogen', 1.5, 7.5, 0.075, 1.5),
           ('corra-seed', 'gemini-3.8-flash', 0.75, 3.75, 0.075, 0.75),
           ('corra-seed', 'gemini-3.6-flash', 0.75, 3.75, 0.075, 0.75),
           ('corra-seed', 'gemini-3.1-pro', 2.0, 12.0, 0.20, 2.0);",
    )?;
    Ok(())
}

fn model_names(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE model_prices ADD COLUMN name TEXT;
         UPDATE hub SET prices_at = NULL;",
    )?;
    Ok(())
}

fn held_images(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE held_images (
             thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
             count INTEGER NOT NULL,
             bytes INTEGER NOT NULL,
             tokens INTEGER NOT NULL,
             newest_count INTEGER NOT NULL DEFAULT 0,
             newest_bytes INTEGER NOT NULL DEFAULT 0,
             newest_tokens INTEGER NOT NULL DEFAULT 0
         ) WITHOUT ROWID;
         INSERT INTO moving (thread)
           SELECT id FROM threads WHERE id NOT IN (SELECT thread FROM moving);",
    )?;
    Ok(())
}

fn tool_calls_by_thread(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE tool_calls_to_upgrade (
             thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE
         ) WITHOUT ROWID;
         INSERT INTO tool_calls_to_upgrade SELECT id FROM threads;",
    )?;
    Ok(())
}

fn shrink_due(tx: &Transaction) -> Result<()> {
    tx.execute_batch("ALTER TABLE hub ADD COLUMN shrink_due_since INTEGER;")?;
    Ok(())
}

fn project_icons(tx: &Transaction) -> Result<()> {
    tx.execute_batch("ALTER TABLE projects ADD COLUMN icon TEXT;")?;
    Ok(())
}

fn field_clocks_and_changes(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE threads ADD COLUMN clocks TEXT NOT NULL DEFAULT '{}';
         CREATE TABLE thread_gone (
             thread TEXT PRIMARY KEY,
             hlc TEXT NOT NULL,
             at INTEGER NOT NULL
         );
         CREATE TABLE changes (
             kind TEXT NOT NULL,
             id TEXT NOT NULL,
             n INTEGER NOT NULL,
             PRIMARY KEY (kind, id)
         );
         CREATE INDEX changes_by_n ON changes(n);",
    )?;
    Ok(())
}

fn event_runner_seq(tx: &Transaction) -> Result<()> {
    tx.execute_batch("ALTER TABLE events ADD COLUMN runner_seq INTEGER;")?;
    Ok(())
}

fn fill_changes(tx: &Transaction) -> Result<()> {
    let base: i64 = tx.query_row("SELECT COALESCE(MAX(n), 0) FROM changes", [], |r| r.get(0))?;
    tx.execute(
        "INSERT OR IGNORE INTO changes(kind, id, n)
         SELECT kind, id, ?1 + ROW_NUMBER() OVER (ORDER BY ord, id)
         FROM (SELECT 'machine' AS kind, id, 0 AS ord FROM machines
               UNION ALL SELECT 'project', id, 1 FROM projects
               UNION ALL SELECT 'thread', id, 2 FROM threads)",
        [base],
    )?;
    Ok(())
}

fn machine_and_exa_usage(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE machine_usage (
             id INTEGER PRIMARY KEY,
             machine TEXT NOT NULL,
             project TEXT,
             provider TEXT NOT NULL,
             kind TEXT,
             size TEXT NOT NULL,
             state TEXT NOT NULL,
             start_at INTEGER NOT NULL,
             end_at INTEGER
         );
         CREATE INDEX machine_usage_by_machine ON machine_usage(machine, start_at);
         CREATE INDEX machine_usage_by_start ON machine_usage(start_at);
         CREATE TABLE exa_calls (
             id INTEGER PRIMARY KEY,
             ts INTEGER NOT NULL,
             tool TEXT NOT NULL,
             thread TEXT REFERENCES threads(id) ON DELETE SET NULL,
             project TEXT NOT NULL,
             usd REAL NOT NULL
         );
         CREATE INDEX exa_calls_by_ts ON exa_calls(ts);
         CREATE INDEX exa_calls_by_project ON exa_calls(project, ts);
         CREATE INDEX exa_calls_by_thread ON exa_calls(thread, ts);",
    )?;
    Ok(())
}

fn sleep_cleanup_and_provider_env(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE sleep_cleanup (
             provider TEXT NOT NULL,
             sleep_ref TEXT NOT NULL,
             since INTEGER NOT NULL,
             PRIMARY KEY (provider, sleep_ref)
         ) WITHOUT ROWID;
         CREATE TABLE provider_env (
             provider TEXT NOT NULL,
             provider_ref TEXT NOT NULL,
             fingerprint TEXT NOT NULL,
             PRIMARY KEY (provider, provider_ref)
         ) WITHOUT ROWID;",
    )?;
    Ok(())
}

fn machine_sleep_and_temp_limits(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE settings ADD COLUMN idle_minutes INTEGER NOT NULL DEFAULT 15;
         ALTER TABLE settings ADD COLUMN max_temporary_machines_per_project INTEGER NOT NULL DEFAULT 3;
         ALTER TABLE settings ADD COLUMN max_temporary_machines_total INTEGER NOT NULL DEFAULT 6;",
    )?;
    Ok(())
}

fn paired_computer_id(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE machines ADD COLUMN computer_id TEXT;
         CREATE UNIQUE INDEX machines_by_computer_id ON machines(computer_id)
           WHERE computer_id IS NOT NULL AND status NOT IN ('destroying', 'destroyed');",
    )?;
    Ok(())
}

fn machine_disks(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE projects ADD COLUMN disk_gb INTEGER;
         ALTER TABLE machines ADD COLUMN disk_gb INTEGER;
         ALTER TABLE machine_usage ADD COLUMN disk_gb INTEGER;",
    )?;
    Ok(())
}

fn opencode_turn_costs(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "UPDATE usage_turns
            SET cost_usd = NULL, estimate_usd = NULL
          WHERE agent = 'opencode'
            AND input_tokens + output_tokens + reasoning_tokens + cache_read_tokens + cache_write_tokens > 0
            AND (
              cost_usd <= 0
              OR (cost_usd IS NULL AND estimate_usd IS NOT NULL AND reasoning_tokens > 0)
              OR (cost_usd IS NOT NULL AND cost_usd < (input_tokens + output_tokens + reasoning_tokens + cache_read_tokens + cache_write_tokens) * 0.000000001)
              OR COALESCE(cost_usd, estimate_usd, 0) * 4 < COALESCE((
                SELECT MIN((usage_turns.input_tokens * mp.input
                            + (usage_turns.output_tokens + usage_turns.reasoning_tokens) * mp.output
                            + usage_turns.cache_read_tokens * mp.cache_read
                            + usage_turns.cache_write_tokens * mp.cache_write) / 1000000.0)
                  FROM model_prices mp
                 WHERE (instr(usage_turns.model, '/') > 0
                          AND mp.provider = substr(usage_turns.model, 1, instr(usage_turns.model, '/') - 1)
                          AND mp.model = substr(usage_turns.model, instr(usage_turns.model, '/') + 1))
                    OR (instr(usage_turns.model, '/') = 0 AND mp.model = usage_turns.model)), 0)
            );",
    )?;
    Ok(())
}

fn usage_report_indexes(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "DROP INDEX usage_turns_by_ts;
         CREATE INDEX usage_turns_by_ts ON usage_turns(ts, agent, model, project, thread, turn, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens, cost_usd, estimate_usd, turns, duration_ms, compactions);
         DROP INDEX limit_readings_by_at;
         CREATE INDEX limit_readings_by_at ON limit_readings(at, agent, window, cause, blocked, used_pct, resets_at, label, thread);
         CREATE INDEX limit_readings_by_agent_window ON limit_readings(agent, window, at, cause);
         DROP INDEX exa_calls_by_ts;
         CREATE INDEX exa_calls_by_ts ON exa_calls(ts, project, thread, tool, usd);
         CREATE INDEX machine_usage_by_end ON machine_usage(end_at, start_at);
         CREATE TABLE usage_revision (
             id INTEGER PRIMARY KEY CHECK (id IN (1, 2)),
             revision INTEGER NOT NULL
         );
         INSERT INTO usage_revision (id, revision) VALUES (1, 1), (2, 1);",
    )?;
    for (event, table, id) in [
        ("INSERT", "usage_turns", 1),
        ("UPDATE", "usage_turns", 1),
        ("DELETE", "usage_turns", 1),
        ("INSERT", "model_prices", 1),
        ("UPDATE", "model_prices", 1),
        ("DELETE", "model_prices", 1),
        ("INSERT", "limit_readings", 2),
        ("UPDATE", "limit_readings", 2),
        ("DELETE", "limit_readings", 2),
    ] {
        tx.execute_batch(&format!(
            "CREATE TRIGGER {table}_revision_{} AFTER {event} ON {table} BEGIN
                 UPDATE usage_revision SET revision = revision + 1 WHERE id = {id};
             END;",
            event.to_lowercase()
        ))?;
    }
    tx.execute_batch(
        "CREATE TRIGGER threads_revision_delete AFTER DELETE ON threads BEGIN
             UPDATE usage_revision SET revision = revision + 1 WHERE id = 2;
         END;
         CREATE TRIGGER projects_revision_delete AFTER DELETE ON projects BEGIN
             UPDATE usage_revision SET revision = revision + 1 WHERE id = 2;
         END;",
    )?;
    Ok(())
}

fn phone_machines(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE settings ADD COLUMN phone INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE settings ADD COLUMN phone_size TEXT NOT NULL DEFAULT '4x8';
         ALTER TABLE settings ADD COLUMN phone_holder TEXT REFERENCES threads(id) ON DELETE SET NULL;
         ALTER TABLE settings ADD COLUMN phone_user INTEGER NOT NULL DEFAULT 0;",
    )?;
    Ok(())
}

pub fn tool_calls_to_upgrade(c: &Connection) -> rusqlite::Result<Vec<String>> {
    c.prepare("SELECT thread FROM tool_calls_to_upgrade ORDER BY thread")?
        .query_map([], |r| r.get(0))?
        .collect()
}

pub fn tool_calls_waiting(c: &Connection, thread: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM tool_calls_to_upgrade WHERE thread = ?1)",
        [thread],
        |r| r.get(0),
    )
}

pub fn tool_calls_upgraded(c: &Connection, thread: &str) -> rusqlite::Result<()> {
    c.execute(
        "DELETE FROM tool_calls_to_upgrade WHERE thread = ?1",
        [thread],
    )?;
    Ok(())
}

fn queue_waits_for_computers(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE queue ADD COLUMN waits_for TEXT REFERENCES machines(id) ON DELETE SET NULL;",
    )?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowV23 {
    Auto,
    Off,
    Tokens(u64),
}

impl WindowV23 {
    fn column(self) -> Option<i64> {
        match self {
            WindowV23::Auto => None,
            WindowV23::Off => Some(0),
            WindowV23::Tokens(n) => Some(n as i64),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct SettingsV23 {
    retention_days: Option<u32>,
    auto_settle_days: Option<u32>,
    auto_resume: bool,
    compact_idle: bool,
    compact_over: u64,
    auto_compact_window: WindowV23,
    notify: NotifyV23,
}

#[derive(Debug, PartialEq, Eq)]
struct NotifyV23 {
    needs: bool,
    done: bool,
    failed: bool,
}

const DEFAULTS_V23: SettingsV23 = SettingsV23 {
    retention_days: Some(30),
    auto_settle_days: Some(3),
    auto_resume: true,
    compact_idle: true,
    compact_over: 200_000,
    auto_compact_window: WindowV23::Auto,
    notify: NotifyV23 {
        needs: true,
        done: true,
        failed: true,
    },
};

fn settings_of(old: &Value) -> SettingsV23 {
    let d = DEFAULTS_V23;
    let days = |key: &str, default: Option<u32>| {
        let v = &old[key];
        if v.is_null() {
            return default;
        }
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
            .filter(|d| *d > 0)
            .and_then(|d| u32::try_from(d).ok())
    };
    let on = |key: &str| old["notify"][key].as_bool().unwrap_or(true);
    SettingsV23 {
        retention_days: days("retention_days", d.retention_days),
        auto_settle_days: days("auto_settle_days", d.auto_settle_days),
        auto_resume: old["auto_resume"].as_bool().unwrap_or(d.auto_resume),
        compact_idle: match &old["compact_idle"] {
            Value::Bool(b) => *b,
            Value::String(s) => s != "never",
            Value::Null | Value::Number(_) | Value::Array(_) | Value::Object(_) => d.compact_idle,
        },
        compact_over: old["compact_over"]
            .as_u64()
            .or_else(|| {
                old["compact_over"]
                    .as_str()
                    .and_then(|s| s.trim().parse().ok())
            })
            .filter(|n| *n > 0)
            .unwrap_or(d.compact_over),
        auto_compact_window: old_auto_compact(&old["auto_compact_window"]),
        notify: NotifyV23 {
            needs: on("needs"),
            done: on("done"),
            failed: on("failed"),
        },
    }
}

fn old_auto_compact(v: &Value) -> WindowV23 {
    let tokens = |n: Option<u64>| {
        n.filter(|n| *n >= 100_000)
            .map_or(WindowV23::Auto, WindowV23::Tokens)
    };
    match v {
        Value::Bool(false) => WindowV23::Off,
        Value::Number(n) => tokens(n.as_u64()),
        Value::String(s) => {
            let s = s.trim().to_ascii_lowercase();
            if s == "off" || s == "never" {
                return WindowV23::Off;
            }
            let digits: String = s
                .chars()
                .filter(|c| !matches!(c, ',' | '_' | ' '))
                .collect();
            tokens(if let Some(n) = digits.strip_suffix('k') {
                n.parse::<u64>().ok().and_then(|n| n.checked_mul(1_000))
            } else if let Some(n) = digits.strip_suffix('m') {
                n.parse::<u64>().ok().and_then(|n| n.checked_mul(1_000_000))
            } else {
                digits.parse().ok()
            })
        }
        Value::Null | Value::Bool(true) | Value::Array(_) | Value::Object(_) => WindowV23::Auto,
    }
}

struct ModesV60 {
    agent: &'static str,
    modes: &'static [(&'static str, u8)],
    default: &'static str,
    custom: bool,
    unset_was_default: bool,
}

const MODES_V60: [ModesV60; 4] = [
    ModesV60 {
        agent: "claude",
        modes: &[
            ("default", 0),
            ("acceptEdits", 1),
            ("plan", 0),
            ("auto", 3),
            ("bypassPermissions", 5),
        ],
        default: "default",
        custom: false,
        unset_was_default: true,
    },
    ModesV60 {
        agent: "antigravity",
        modes: &[
            ("default", 0),
            ("acceptEdits", 1),
            ("plan", 0),
            ("bypassPermissions", 5),
        ],
        default: "default",
        custom: false,
        unset_was_default: true,
    },
    ModesV60 {
        agent: "codex",
        modes: &[
            ("agent", 3),
            ("read-only", 0),
            ("workspace-write", 2),
            ("plan", 0),
            ("bypassPermissions", 5),
        ],
        default: "agent",
        custom: false,
        unset_was_default: false,
    },
    ModesV60 {
        agent: "opencode",
        modes: &[("build", 4), ("plan", 4), ("bypassPermissions", 5)],
        default: "build",
        custom: true,
        unset_was_default: true,
    },
];

fn fitted_mode_v60(agent: &str, mode: Option<&str>) -> Option<String> {
    let own = MODES_V60.iter().find(|m| m.agent == agent)?;
    let Some(mode) = mode else {
        return (!own.unset_was_default).then(|| own.default.to_string());
    };
    let mode = if mode == "accept-edits" {
        "acceptEdits"
    } else {
        mode
    };
    if own.modes.iter().any(|(id, _)| *id == mode) {
        return Some(mode.to_string());
    }
    let elsewhere = MODES_V60
        .iter()
        .flat_map(|m| m.modes.iter())
        .filter(|(id, _)| *id == mode)
        .map(|(_, level)| *level)
        .min();
    let level = match elsewhere {
        Some(level) => level,
        None if own.custom => return Some(mode.to_string()),
        None => 0,
    };
    let fits: Vec<(&str, u8)> = own
        .modes
        .iter()
        .copied()
        .filter(|(_, l)| *l <= level)
        .collect();
    let pool = if fits.is_empty() {
        let least = own.modes.iter().map(|(_, l)| *l).min()?;
        own.modes
            .iter()
            .copied()
            .filter(|(_, l)| *l == least)
            .collect()
    } else {
        let best = fits.iter().map(|(_, l)| *l).max()?;
        fits.into_iter()
            .filter(|(_, l)| *l == best)
            .collect::<Vec<_>>()
    };
    pool.iter()
        .find(|(id, _)| *id == own.default)
        .or_else(|| pool.first())
        .map(|(id, _)| id.to_string())
}

fn refit_v60(raw: &str, agent: &str) -> Option<String> {
    let mut settings: Value = serde_json::from_str(raw).ok()?;
    let obj = settings.as_object_mut()?;
    let before = obj
        .get("permission_mode")
        .and_then(Value::as_str)
        .map(String::from);
    let after = fitted_mode_v60(agent, before.as_deref())?;
    if before.as_deref() == Some(after.as_str()) {
        return None;
    }
    obj.insert("permission_mode".into(), Value::String(after));
    Some(settings.to_string())
}

fn fit_stored_modes(tx: &Transaction) -> Result<()> {
    tx.execute_batch("ALTER TABLE deliveries DROP COLUMN settings")?;
    let threads: Vec<(String, String, String)> = tx
        .prepare("SELECT id, agent, settings FROM threads")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut n: i64 = tx.query_row("SELECT COALESCE(MAX(n), 0) FROM changes", [], |r| r.get(0))?;
    for (id, agent, raw) in threads {
        if let Some(settings) = refit_v60(&raw, &agent) {
            tx.execute(
                "UPDATE threads SET settings = ?2 WHERE id = ?1",
                params![id, settings],
            )?;
            n += 1;
            tx.execute(
                "INSERT INTO changes(kind, id, n) VALUES ('thread', ?1, ?2)
                 ON CONFLICT(kind, id) DO UPDATE SET n = excluded.n",
                params![id, n],
            )?;
        }
    }
    let picks: Vec<(String, String)> = tx
        .prepare("SELECT agent, settings FROM agent_picks")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (agent, raw) in picks {
        let has_mode = serde_json::from_str::<Value>(&raw)
            .ok()
            .is_some_and(|v| v["permission_mode"].is_string());
        if has_mode && let Some(settings) = refit_v60(&raw, &agent) {
            tx.execute(
                "UPDATE agent_picks SET settings = ?2 WHERE agent = ?1",
                params![agent, settings],
            )?;
        }
    }
    Ok(())
}

fn usage_by_account(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE usage_readings RENAME TO usage_readings_old;
         CREATE TABLE usage_readings (
             agent TEXT NOT NULL,
             account TEXT NOT NULL,
             at INTEGER NOT NULL,
             reading TEXT NOT NULL,
             PRIMARY KEY (agent, account)
         ) WITHOUT ROWID;
         INSERT INTO usage_readings (agent, account, at, reading)
           SELECT agent, COALESCE(json_extract(reading, '$.account'), 'machine:'),
             COALESCE(json_extract(reading, '$.updated_at'), 0), reading
             FROM usage_readings_old WHERE json_valid(reading);
         DROP TABLE usage_readings_old;

         CREATE TEMP TABLE beside_output AS
           SELECT u.turn, u.ts, u.model FROM usage_turns u
            WHERE u.reasoning_tokens > 0 AND (u.agent = 'opencode' OR u.agent = 'codex' AND u.ts >= (
              SELECT MIN(e.ts) FROM events e INDEXED BY events_by_kind
               WHERE e.thread = u.thread AND e.kind = 'session'
                 AND json_extract(e.data, '$.harness.protocol') = 'codex_app_server'));
         UPDATE usage_turns SET output_tokens = output_tokens + reasoning_tokens,
             estimate_usd = CASE WHEN agent = 'codex' THEN NULL ELSE estimate_usd END
          WHERE (turn, ts, model) IN (SELECT turn, ts, model FROM temp.beside_output);
         DROP TABLE temp.beside_output;",
    )?;
    let mut n: i64 = tx.query_row("SELECT COALESCE(MAX(n), 0) FROM changes", [], |r| r.get(0))?;
    let stale: Vec<String> = tx
        .prepare("SELECT id FROM threads WHERE agent = 'codex' AND cache_tokens IS NOT NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in stale {
        n += 1;
        tx.execute(
            "UPDATE threads SET cache_tokens = NULL, cache_at = NULL, cache_tried = 0 WHERE id = ?1",
            [&id],
        )?;
        tx.execute(
            "INSERT INTO changes(kind, id, n) VALUES ('thread', ?1, ?2)
             ON CONFLICT(kind, id) DO UPDATE SET n = excluded.n",
            params![id, n],
        )?;
    }
    Ok(())
}

fn lost_sessions(tx: &Transaction) -> Result<()> {
    tx.execute(
        "UPDATE events INDEXED BY events_by_kind SET data = json_set(data, '$.session_lost', json('true'))
          WHERE thread IN (SELECT id FROM threads) AND kind = 'turn_completed'
            AND instr(data, 'saved conversation was kept') > 0 AND json_valid(data)",
        [],
    )?;
    Ok(())
}

fn daytona_disks(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "UPDATE projects SET disk_gb = NULL WHERE provider = 'daytona';
         UPDATE machines SET disk_gb = NULL WHERE provider = 'daytona';",
    )?;
    Ok(())
}

fn drop_limit_history(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "DROP TRIGGER threads_revision_delete;
         DROP TRIGGER projects_revision_delete;
         DROP TABLE limit_readings;
         DELETE FROM usage_revision WHERE id = 2;",
    )?;
    Ok(())
}

fn agent_choices(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE agent_choices (
           agent TEXT NOT NULL,
           version TEXT NOT NULL,
           at INTEGER NOT NULL,
           model TEXT,
           models TEXT NOT NULL,
           modes TEXT NOT NULL,
           extra TEXT NOT NULL,
           PRIMARY KEY (agent, version)
         ) WITHOUT ROWID;",
    )?;
    let agents: Vec<String> = tx
        .prepare("SELECT DISTINCT agent FROM threads")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for agent in agents {
        tx.execute(
            "INSERT INTO agent_choices (agent, version, at, model, models, modes, extra)
             SELECT ?1, '', ts, json_extract(data, '$.model'), json_extract(data, '$.models'),
                    json_extract(data, '$.modes'), '[]'
               FROM events INDEXED BY events_by_kind
              WHERE kind = 'session' AND json_valid(data) AND json_array_length(data, '$.models') > 0
                AND thread IN (SELECT id FROM threads WHERE agent = ?1 ORDER BY updated_at DESC LIMIT 20)
              ORDER BY ts DESC LIMIT 1",
            [&agent],
        )?;
    }
    Ok(())
}

fn agent_updates(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE agent_updates_wanted (
           machine TEXT NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
           agent TEXT NOT NULL,
           PRIMARY KEY (machine, agent)
         ) WITHOUT ROWID;
         UPDATE agent_choices SET at = 0;",
    )?;
    Ok(())
}

fn message_search(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE search_threads (
           n INTEGER PRIMARY KEY,
           thread TEXT NOT NULL UNIQUE REFERENCES threads(id) ON DELETE CASCADE,
           indexed_to INTEGER
         );
         CREATE VIRTUAL TABLE search_words USING fts5(
           words, content = '', contentless_delete = 1, detail = none, tokenize = 'ascii'
         );
         CREATE VIRTUAL TABLE search_vocab USING fts5vocab(search_words, row);
         CREATE TRIGGER search_thread_gone AFTER DELETE ON search_threads BEGIN
           DELETE FROM search_words WHERE rowid >= old.n << 34 AND rowid < (old.n + 1) << 34;
           UPDATE hub SET search_to_tidy = 1 WHERE id = 1;
         END;
         ALTER TABLE hub ADD COLUMN search_to_tidy INTEGER NOT NULL DEFAULT 0;
         CREATE TABLE sent_by_threads (
           thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
           message TEXT NOT NULL,
           PRIMARY KEY (thread, message)
         ) WITHOUT ROWID;
         INSERT INTO sent_by_threads (thread, message)
           SELECT id, message FROM (
             SELECT t.id, (SELECT CASE WHEN json_valid(e.data) THEN json_extract(e.data, '$.turn') END
                             FROM events e INDEXED BY events_by_kind
                            WHERE e.thread = t.id AND e.kind = 'turn_started' ORDER BY e.seq LIMIT 1) AS message
               FROM threads t WHERE t.started_by IS NOT NULL)
            WHERE message IS NOT NULL;",
    )?;
    Ok(())
}

fn chosen_sizes(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE projects ADD COLUMN size_chosen INTEGER NOT NULL DEFAULT 0;
         UPDATE projects SET size_chosen = 1 WHERE size <> '4x8';
         INSERT INTO changes(kind, id, n)
           SELECT 'project', id, (SELECT COALESCE(MAX(n), 0) FROM changes) + ROW_NUMBER() OVER (ORDER BY id)
             FROM projects WHERE size_chosen = 1
           ON CONFLICT(kind, id) DO UPDATE SET n = excluded.n;",
    )?;
    Ok(())
}

fn merge_bases(tx: &Transaction) -> Result<()> {
    tx.execute(
        "DELETE FROM approvals WHERE action = 'github.pr.merge' AND json_extract(input, '$.base') IS NULL",
        [],
    )?;
    Ok(())
}

fn access_grants(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE access_grants (
           request TEXT PRIMARY KEY,
           thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
           ask TEXT NOT NULL,
           always INTEGER NOT NULL,
           at INTEGER NOT NULL,
           until INTEGER NOT NULL,
           missed INTEGER NOT NULL DEFAULT 0,
           placed TEXT
         ) WITHOUT ROWID;
         CREATE INDEX access_grants_by_thread ON access_grants(thread);
         CREATE TABLE access_refusals (
           project TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
           thread TEXT NOT NULL,
           thing TEXT NOT NULL,
           nth INTEGER NOT NULL,
           PRIMARY KEY (thread, thing)
         ) WITHOUT ROWID;
         CREATE TABLE access_wrote (
           thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
           nth INTEGER NOT NULL
         ) WITHOUT ROWID;
         CREATE TABLE access_threads (
           thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
           request TEXT NOT NULL
         ) WITHOUT ROWID;
         CREATE TABLE hub_notes (
           id TEXT PRIMARY KEY,
           thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
           text TEXT NOT NULL,
           at INTEGER NOT NULL,
           request TEXT,
           needs_grant INTEGER NOT NULL,
           reopens INTEGER NOT NULL,
           state TEXT NOT NULL CHECK (state IN ('due', 'sent', 'read', 'held'))
         ) WITHOUT ROWID;
         CREATE INDEX hub_notes_by_thread ON hub_notes(thread, state);
         ALTER TABLE hub ADD COLUMN access_ends INTEGER NOT NULL DEFAULT 0;",
    )?;
    Ok(())
}

fn servers_agents_rent(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE servers ADD COLUMN leaving_at INTEGER;
         ALTER TABLE servers ADD COLUMN leaving_why TEXT;
         ALTER TABLE servers ADD COLUMN ordered_as TEXT;
         ALTER TABLE servers ADD COLUMN code_hash TEXT;
         ALTER TABLE servers ADD COLUMN delivered INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE machines ADD COLUMN replaced_at INTEGER;
         UPDATE servers
            SET rented = json_set(rented, '$.hourly', json_extract(rented, '$.monthly') / 672.0)
          WHERE rented IS NOT NULL;
         CREATE TABLE agent_rentals (
             server TEXT PRIMARY KEY REFERENCES servers(id) ON DELETE CASCADE,
             project TEXT NOT NULL,
             thread TEXT REFERENCES threads(id) ON DELETE SET NULL,
             cpus INTEGER NOT NULL,
             memory_gb REAL NOT NULL,
             disk_gb INTEGER NOT NULL,
             ordered_at INTEGER NOT NULL,
             ends_at INTEGER NOT NULL,
             stage TEXT NOT NULL CHECK (stage IN ('ordered', 'ready', 'ending')),
             quiet_since INTEGER
         ) WITHOUT ROWID;
         CREATE INDEX agent_rentals_by_thread ON agent_rentals(thread);
         ALTER TABLE settings ADD COLUMN max_rented_servers INTEGER NOT NULL DEFAULT 2;
         ALTER TABLE settings ADD COLUMN max_rental_cost INTEGER NOT NULL DEFAULT 50;",
    )?;
    Ok(())
}

fn no_base_images_and_gpt_prices(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "DROP TABLE base_images;
         INSERT OR REPLACE INTO model_prices (provider, model, input, output, cache_read, cache_write) VALUES
           ('corra-seed', 'gpt-6.3-astra', 8.0, 40.0, 0.40, 10.0),
           ('corra-seed', 'gpt-6.2-astra', 8.0, 40.0, 0.40, 10.0),
           ('corra-seed', 'gpt-6.2-sol', 2.0, 10.0, 0.10, 2.5),
           ('corra-seed', 'gpt-6.1-sol', 2.0, 10.0, 0.10, 2.5),
           ('corra-seed', 'gpt-6.1-terra', 1.0, 5.0, 0.05, 1.25),
           ('corra-seed', 'gpt-6-astra', 10.0, 50.0, 1.0, 12.5),
           ('corra-seed', 'gpt-6-sol', 2.0, 10.0, 0.20, 2.5),
           ('corra-seed', 'gpt-6-luna', 0.10, 0.50, 0.01, 0.125),
           ('corra-seed', 'gpt-5.6-sol', 5.0, 30.0, 0.50, 6.25),
           ('corra-seed', 'gpt-5.6-terra', 2.0, 12.0, 0.20, 2.5),
           ('corra-seed', 'gpt-5.6-luna', 0.20, 1.20, 0.02, 0.25);",
    )?;
    Ok(())
}

fn servers(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE servers (
             id TEXT PRIMARY KEY,
             name TEXT NOT NULL,
             token_hash TEXT UNIQUE,
             joined INTEGER NOT NULL,
             created_at INTEGER NOT NULL,
             facts TEXT,
             rented TEXT,
             rental TEXT
         ) WITHOUT ROWID;",
    )?;
    Ok(())
}

fn unsaid(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE unsaid (
             thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
             agent TEXT,
             since INTEGER,
             said TEXT NOT NULL
         ) WITHOUT ROWID;
         ALTER TABLE setups DROP COLUMN untold;",
    )?;
    Ok(())
}

fn accounts_and_switches(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE agent_accounts (
             id TEXT PRIMARY KEY,
             agent TEXT NOT NULL,
             name TEXT NOT NULL,
             key TEXT NOT NULL,
             created_at INTEGER NOT NULL
         ) WITHOUT ROWID;
         CREATE TABLE parked_sessions (
             thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
             agent TEXT NOT NULL,
             session TEXT NOT NULL,
             seq INTEGER NOT NULL,
             settings TEXT NOT NULL,
             PRIMARY KEY (thread, agent)
         ) WITHOUT ROWID;
         CREATE TABLE agent_epochs (
             thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
             since INTEGER NOT NULL,
             handoff_from INTEGER
         ) WITHOUT ROWID;
         ALTER TABLE session_files ADD COLUMN agent TEXT;
         UPDATE session_files SET agent = (SELECT agent FROM threads WHERE id = session_files.thread);",
    )?;
    Ok(())
}

fn setups_per_machine(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE setups (
             project TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
             machine TEXT NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
             ok INTEGER NOT NULL,
             at INTEGER NOT NULL,
             log TEXT NOT NULL,
             untold TEXT,
             dismissed INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY (project, machine)
         ) WITHOUT ROWID;
         INSERT INTO setups(project, machine, ok, at, log, untold)
           SELECT p.id, m.id, COALESCE(p.setup_ok, 0), p.setup_at, COALESCE(p.setup_log, ''), p.setup_failed
             FROM projects p JOIN machines m ON m.id = COALESCE(
                p.default_machine,
                (SELECT id FROM machines WHERE project = p.id ORDER BY created_at DESC LIMIT 1))
            WHERE p.setup_at IS NOT NULL;
         ALTER TABLE projects DROP COLUMN setup_ok;
         ALTER TABLE projects DROP COLUMN setup_at;
         ALTER TABLE projects DROP COLUMN setup_log;
         ALTER TABLE projects DROP COLUMN setup_failed;",
    )?;
    Ok(())
}

fn bypass_everything_in_the_cloud(tx: &Transaction) -> Result<()> {
    let threads: Vec<String> = tx
        .prepare(
            "SELECT t.id FROM threads t JOIN projects p ON p.id = t.project
               LEFT JOIN machines m ON m.id = t.machine
              WHERE t.agent = 'claude' AND json_valid(t.settings)
                AND json_extract(t.settings, '$.permission_mode') = 'bypassPermissions'
                AND COALESCE(m.provider, p.provider) <> 'existing'",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut n: i64 = tx.query_row("SELECT COALESCE(MAX(n), 0) FROM changes", [], |r| r.get(0))?;
    for id in threads {
        n += 1;
        tx.execute(
            "UPDATE threads SET settings = json_set(settings, '$.permission_mode', 'bypassEverything')
              WHERE id = ?1",
            [&id],
        )?;
        tx.execute(
            "INSERT INTO changes(kind, id, n) VALUES ('thread', ?1, ?2)
             ON CONFLICT(kind, id) DO UPDATE SET n = excluded.n",
            params![id, n],
        )?;
    }
    Ok(())
}

fn nothing_lost_on_the_way(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE given_back (
           id TEXT PRIMARY KEY,
           stop TEXT NOT NULL,
           thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
           input TEXT NOT NULL,
           at INTEGER NOT NULL,
           nth INTEGER NOT NULL,
           kept_at INTEGER NOT NULL
         ) WITHOUT ROWID;
         CREATE INDEX given_back_by_stop ON given_back(stop, nth);
         CREATE INDEX given_back_by_thread ON given_back(thread, kept_at);
         CREATE TABLE untold (
           thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
           seq INTEGER NOT NULL,
           PRIMARY KEY (thread, seq)
         ) WITHOUT ROWID;
         ALTER TABLE deliveries ADD COLUMN machines_lost INTEGER NOT NULL DEFAULT 0;",
    )?;
    Ok(())
}

fn threads_from_outside(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE known_sessions (
           agent TEXT NOT NULL,
           session TEXT NOT NULL,
           PRIMARY KEY (agent, session)
         ) WITHOUT ROWID;
         INSERT OR IGNORE INTO known_sessions
           SELECT agent, session_id FROM threads WHERE session_id IS NOT NULL;
         INSERT OR IGNORE INTO known_sessions SELECT agent, session FROM parked_sessions WHERE session IS NOT NULL;
         INSERT OR IGNORE INTO known_sessions
           SELECT t.agent, json_extract(e.data, '$.session_id') FROM threads t
             CROSS JOIN events e INDEXED BY events_by_kind ON e.thread = t.id AND e.kind = 'session'
            WHERE json_extract(e.data, '$.session_id') IS NOT NULL;
         CREATE TRIGGER session_known_new AFTER INSERT ON threads WHEN NEW.session_id IS NOT NULL
         BEGIN INSERT OR IGNORE INTO known_sessions VALUES (NEW.agent, NEW.session_id); END;
         CREATE TRIGGER session_known_change AFTER UPDATE OF session_id ON threads WHEN NEW.session_id IS NOT NULL
         BEGIN INSERT OR IGNORE INTO known_sessions VALUES (NEW.agent, NEW.session_id); END;
         CREATE TABLE outside_threads (
           machine TEXT PRIMARY KEY REFERENCES machines(id) ON DELETE CASCADE,
           looked_at INTEGER NOT NULL,
           count INTEGER NOT NULL,
           asks INTEGER NOT NULL,
           done INTEGER,
           total INTEGER,
           failed TEXT,
           missed TEXT NOT NULL
         ) WITHOUT ROWID;
         CREATE TABLE brought_from (
           thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
           repo TEXT NOT NULL COLLATE NOCASE
         ) WITHOUT ROWID;
         CREATE INDEX brought_from_by_repo ON brought_from(repo);
         CREATE TABLE ci_waits (
           reminder TEXT PRIMARY KEY REFERENCES reminders(id) ON DELETE CASCADE,
           repo TEXT NOT NULL,
           sha TEXT NOT NULL,
           ref TEXT NOT NULL,
           next_at INTEGER NOT NULL,
           said TEXT
         ) WITHOUT ROWID;
         CREATE TABLE worktree_chores (
           machine TEXT NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
           path TEXT NOT NULL,
           branch TEXT NOT NULL,
           root TEXT NOT NULL,
           remove INTEGER NOT NULL,
           at INTEGER NOT NULL,
           PRIMARY KEY (machine, path)
         ) WITHOUT ROWID;
         INSERT OR IGNORE INTO worktree_chores (machine, path, branch, root, remove, at)
           SELECT t.machine, t.worktree, COALESCE(t.branch, ''), t.cwd, 0, 0
             FROM threads t JOIN machines m ON m.id = t.machine
            WHERE t.settled_at IS NOT NULL AND t.worktree IS NOT NULL;",
    )?;
    Ok(())
}

fn one_setup_script(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE projects ADD COLUMN script_by_agent INTEGER NOT NULL DEFAULT 0;",
    )?;
    let rows: Vec<(String, String, String, String, String)> = tx
        .prepare(
            "SELECT id, provider, tools, packages, script FROM projects WHERE tools != '[]' OR packages != '[]'",
        )?
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (id, provider, tools, packages, script) in rows {
        let list = |raw: &str| serde_json::from_str::<Vec<String>>(raw).unwrap_or_default();
        let mut lines = String::new();
        let packages = list(&packages);
        if !packages.is_empty() {
            let root = if provider == corra_proto::EXISTING_PROVIDER {
                lines.push_str("[ \"$(id -u)\" = 0 ] || sudo=\"sudo -n\"\n");
                "$sudo "
            } else {
                ""
            };
            lines.push_str(&format!(
                "{root}apt-get update -qq\n{root}apt-get install -y -qq --no-install-recommends {}\n",
                packages.join(" ")
            ));
        }
        let tools = list(&tools);
        if !tools.is_empty() {
            lines.push_str(&format!("mise use -g {}\n", tools.join(" ")));
        }
        tx.execute(
            "UPDATE projects SET script = ?2 WHERE id = ?1",
            params![id, lines + &script],
        )?;
        tx.execute(
            "INSERT INTO changes(kind, id, n) VALUES ('project', ?1, (SELECT COALESCE(MAX(n), 0) + 1 FROM changes))
             ON CONFLICT(kind, id) DO UPDATE SET n = excluded.n",
            [&id],
        )?;
    }
    tx.execute_batch(
        "ALTER TABLE projects DROP COLUMN tools;
         ALTER TABLE projects DROP COLUMN packages;",
    )?;
    Ok(())
}

fn deleted_projects_keep_their_threads(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE new_projects (
             id TEXT PRIMARY KEY,
             name TEXT NOT NULL,
             icon TEXT,
             repos TEXT NOT NULL DEFAULT '[]',
             default_machine TEXT,
             computer TEXT UNIQUE REFERENCES machines(id) ON DELETE SET NULL,
             provider TEXT NOT NULL,
             kind TEXT,
             size TEXT NOT NULL,
             size_chosen INTEGER NOT NULL DEFAULT 0,
             disk_gb INTEGER,
             settings TEXT NOT NULL DEFAULT '{}',
             path TEXT,
             rules TEXT NOT NULL DEFAULT '',
             script TEXT NOT NULL DEFAULT '',
             script_by_agent INTEGER NOT NULL DEFAULT 0,
             env TEXT NOT NULL DEFAULT '[]',
             allow_main INTEGER NOT NULL DEFAULT 0,
             trusted INTEGER NOT NULL DEFAULT 0,
             created_at INTEGER NOT NULL,
             deleted_at INTEGER
         );
         INSERT INTO new_projects (id, name, icon, repos, default_machine, computer, provider, kind, size, size_chosen,
             disk_gb, settings, path, rules, script, script_by_agent, env, allow_main, trusted, created_at)
           SELECT id, name, icon, repos, default_machine, computer, provider, kind, size, size_chosen,
             disk_gb, settings, path, rules, script, script_by_agent, env, allow_main, trusted, created_at
           FROM projects;
         DROP TABLE projects;
         ALTER TABLE new_projects RENAME TO projects;
         CREATE UNIQUE INDEX projects_by_name ON projects(name) WHERE deleted_at IS NULL;",
    )?;
    Ok(())
}

fn machine_bills(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE machine_bills (
             provider TEXT NOT NULL,
             hour INTEGER NOT NULL,
             usd REAL NOT NULL,
             PRIMARY KEY (provider, hour)
         ) WITHOUT ROWID;",
    )?;
    Ok(())
}

fn dictation(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE settings ADD COLUMN speech_model TEXT NOT NULL DEFAULT 'nano';
         ALTER TABLE settings ADD COLUMN speech_language TEXT;",
    )?;
    Ok(())
}

fn dictated_words_left_alone(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE dictation_left (
             heard TEXT NOT NULL,
             word TEXT NOT NULL,
             PRIMARY KEY (heard, word)
         ) WITHOUT ROWID;",
    )?;
    Ok(())
}

fn modes_stay_in_their_thread(tx: &Transaction) -> Result<()> {
    const USUAL_V86: &str = "json_set(settings, '$.permission_mode',
        CASE agent WHEN 'codex' THEN 'agent' WHEN 'opencode' THEN 'build' ELSE 'default' END)";
    const UNSET: &str =
        "json_valid(settings) AND json_extract(settings, '$.permission_mode') IS NULL";
    tx.execute_batch(&format!(
        "UPDATE agent_picks SET settings = json_remove(settings, '$.permission_mode')
           WHERE json_valid(settings);
         UPDATE parked_sessions SET settings = {USUAL_V86} WHERE {UNSET};"
    ))?;
    let threads: Vec<String> = tx
        .prepare(&format!(
            "UPDATE threads SET settings = {USUAL_V86} WHERE {UNSET} RETURNING id"
        ))?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut n: i64 = tx.query_row("SELECT COALESCE(MAX(n), 0) FROM changes", [], |r| r.get(0))?;
    for id in threads {
        n += 1;
        tx.execute(
            "INSERT INTO changes(kind, id, n) VALUES ('thread', ?1, ?2)
             ON CONFLICT(kind, id) DO UPDATE SET n = excluded.n",
            params![id, n],
        )?;
    }
    Ok(())
}

fn queue_for_this_turn(tx: &Transaction) -> Result<()> {
    tx.execute_batch("ALTER TABLE queue ADD COLUMN for_this_turn INTEGER NOT NULL DEFAULT 0;")?;
    Ok(())
}

const STARTED_TOGETHER_MS: i64 = 60_000;

fn turns_threads_started_in(tx: &Transaction) -> Result<()> {
    tx.execute_batch("ALTER TABLE threads ADD COLUMN started_in TEXT;")?;
    let started: Vec<(String, String, i64)> = tx
        .prepare(
            "SELECT started_by, id, created_at FROM threads WHERE started_by IS NOT NULL
              ORDER BY started_by, created_at, id",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut n: i64 = tx.query_row("SELECT COALESCE(MAX(n), 0) FROM changes", [], |r| r.get(0))?;
    for of_one in started.chunk_by(|a, b| a.0 == b.0) {
        let starts: Vec<i64> = tx
            .prepare_cached(
                "SELECT seq FROM events INDEXED BY events_by_kind
                  WHERE thread = ?1 AND kind = 'turn_started' ORDER BY seq",
            )?
            .query_map([&of_one[0].0], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut turns: HashMap<i64, (i64, Option<String>)> = HashMap::new();
        let mut alone: Option<(String, i64)> = None;
        for (starter, id, at) in of_one {
            let (mut low, mut high) = (0, starts.len());
            let mut turn = None;
            while low < high {
                let middle = usize::midpoint(low, high);
                let seq = starts[middle];
                if let Entry::Vacant(v) = turns.entry(seq) {
                    v.insert(tx.query_row(
                        "SELECT ts, CASE WHEN json_valid(data) THEN json_extract(data, '$.turn') END
                           FROM events WHERE thread = ?1 AND seq = ?2",
                        params![starter, seq],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )?);
                }
                let (ts, name) = &turns[&seq];
                if ts <= at {
                    turn.clone_from(name);
                    low = middle + 1;
                } else {
                    high = middle;
                }
            }
            let group = turn.unwrap_or_else(|| {
                let first = match alone.take() {
                    Some((first, last)) if at - last <= STARTED_TOGETHER_MS => first,
                    _ => id.clone(),
                };
                alone = Some((first.clone(), *at));
                first
            });
            n += 1;
            tx.execute(
                "UPDATE threads SET started_in = ?2 WHERE id = ?1",
                params![id, group],
            )?;
            tx.execute(
                "INSERT INTO changes(kind, id, n) VALUES ('thread', ?1, ?2)
                 ON CONFLICT(kind, id) DO UPDATE SET n = excluded.n",
                params![id, n],
            )?;
        }
    }
    Ok(())
}

fn github_without_asking(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE projects DROP COLUMN allow_main;
         DROP TABLE push_grants;
         DROP TABLE default_branches;
         DELETE FROM access_refusals WHERE thing LIKE 'repo:%';
         DELETE FROM approvals WHERE action NOT IN ('secret.request', 'access.request')
            OR action = 'access.request' AND EXISTS (SELECT 1 FROM json_each(input, '$.things') WHERE value ->> 'kind' = 'repo');
         UPDATE access_grants SET ask = json_set(ask, '$.things', json((
             SELECT json_group_array(json(value)) FROM json_each(ask, '$.things') WHERE value ->> 'kind' != 'repo')));
         DELETE FROM access_grants WHERE json_array_length(ask, '$.things') = 0;
         UPDATE events SET data = json_set(data, '$.request.input.things', json((
             SELECT json_group_array(json(CASE value ->> 'kind' WHEN 'repo'
                 THEN json_object('kind', 'env', 'key', 'repo:' || (value ->> 'repo'), 'label', value ->> 'repo', 'var', '')
                 ELSE value END)) FROM json_each(data, '$.request.input.things'))))
          WHERE (thread, seq) IN (
             SELECT e.thread, e.seq FROM threads t CROSS JOIN events e INDEXED BY events_by_kind
               ON e.thread = t.id AND e.kind = 'request'
              WHERE json_valid(e.data) AND e.data ->> '$.request.action' = 'access.request'
                AND EXISTS (SELECT 1 FROM json_each(e.data, '$.request.input.things') WHERE value ->> 'kind' = 'repo'));",
    )?;
    Ok(())
}

fn packed_events(tx: &Transaction) -> Result<()> {
    tx.execute_batch(&format!(
        "ALTER TABLE events RENAME COLUMN data TO packed;
         ALTER TABLE events ADD COLUMN {};
         CREATE TABLE events_to_pack (
             thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE
         ) WITHOUT ROWID;
         INSERT INTO events_to_pack SELECT id FROM threads;",
        corra_core::packed::DATA_COLUMN
    ))?;
    Ok(())
}

fn session_packs(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE session_chunks ADD COLUMN sha TEXT;
         ALTER TABLE session_chunks ADD COLUMN at INTEGER;
         CREATE INDEX session_chunks_by_sha ON session_chunks(sha) WHERE sha IS NOT NULL;",
    )?;
    Ok(())
}

fn access_ends(tx: &Transaction) -> Result<()> {
    let lost: Vec<(String, String)> = tx
        .prepare(
            "SELECT a.thread, (SELECT group_concat(COALESCE(x.value ->> 'label', x.value ->> 'name'), ' and ')
                                 FROM json_each(a.ask, '$.things') x)
               FROM (SELECT thread, ask FROM access_grants WHERE always = 0
                     UNION ALL SELECT thread, input FROM approvals WHERE action = 'access.request') a",
        )?
        .query_map([], |r| {
            let names: Option<String> = r.get(1)?;
            Ok((r.get(0)?, names.unwrap_or_default()))
        })?
        .collect::<rusqlite::Result<_>>()?;
    tx.execute_batch(
        "DELETE FROM deliveries WHERE id IN (SELECT id FROM hub_notes WHERE needs_grant = 1 OR request IS NOT NULL);
         DELETE FROM queue WHERE id IN (SELECT id FROM hub_notes WHERE needs_grant = 1 OR request IS NOT NULL);
         DELETE FROM hub_notes WHERE needs_grant = 1 OR request IS NOT NULL;
         ALTER TABLE hub_notes DROP COLUMN request;
         ALTER TABLE hub_notes DROP COLUMN needs_grant;
         DELETE FROM approvals WHERE action = 'access.request';
         DROP TABLE access_grants;
         DROP TABLE access_refusals;
         DROP TABLE access_wrote;
         DROP TABLE access_threads;
         ALTER TABLE hub DROP COLUMN access_ends;",
    )?;
    for (thread, names) in lost {
        tx.execute(
            "INSERT INTO hub_notes (id, thread, text, at, reopens, state) VALUES (?1, ?2, ?3, ?4, 0, 'held')",
            params![
                uuid::Uuid::now_v7().to_string(),
                thread,
                format!(
                    "[corra] You don't have access to {names}: Corra no longer lends env vars or computers to a thread. Ask the user for what you still need, or a manager if threads.list names one."
                ),
                jiff::Timestamp::now().as_millisecond()
            ],
        )?;
    }
    corra_core::cards::access_cards_become_notices(tx)?;
    tx.execute(
        "DELETE FROM untold WHERE EXISTS (SELECT 1 FROM events e
           WHERE e.thread = untold.thread AND e.seq = untold.seq AND e.kind = 'notice')",
        [],
    )?;
    Ok(())
}

fn managers_are_threads(tx: &Transaction) -> Result<()> {
    access_ends(tx)?;
    let were_managers: Vec<String> = tx
        .prepare("UPDATE projects SET trusted = 0 WHERE trusted = 1 RETURNING id")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in were_managers {
        tx.execute(
            "INSERT INTO changes(kind, id, n) VALUES ('project', ?1, (SELECT COALESCE(MAX(n), 0) + 1 FROM changes))
             ON CONFLICT(kind, id) DO UPDATE SET n = excluded.n",
            [&id],
        )?;
    }
    tx.execute_batch(
        "ALTER TABLE queue DROP COLUMN approved;
         ALTER TABLE deliveries DROP COLUMN approved;
         ALTER TABLE threads ADD COLUMN rules TEXT;
         CREATE TABLE exchanges (
             a TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
             b TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
             sent INTEGER NOT NULL,
             PRIMARY KEY (a, b)
         ) WITHOUT ROWID;
         CREATE INDEX exchanges_by_b ON exchanges(b);",
    )?;
    Ok(())
}

fn mcp_servers(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE mcp_servers (
             id TEXT PRIMARY KEY,
             name TEXT NOT NULL UNIQUE,
             url TEXT NOT NULL,
             sign_in TEXT NOT NULL CHECK (sign_in IN ('none', 'token', 'browser')),
             key TEXT NOT NULL UNIQUE,
             client_id TEXT,
             signed_in_at INTEGER,
             asked_at INTEGER,
             sign_in_failed TEXT,
             wants_more TEXT,
             protocol TEXT,
             lists TEXT,
             answered_at INTEGER,
             trouble TEXT
         );
         CREATE TABLE mcp_tools_off (
             server TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,
             tool TEXT NOT NULL,
             PRIMARY KEY (server, tool)
         ) WITHOUT ROWID;
         CREATE TABLE mcp_given (
             server TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,
             project TEXT REFERENCES projects(id) ON DELETE CASCADE,
             thread TEXT REFERENCES threads(id) ON DELETE CASCADE,
             CHECK ((project IS NULL) <> (thread IS NULL)),
             UNIQUE (project, server),
             UNIQUE (thread, server)
         );
         CREATE INDEX mcp_given_by_server ON mcp_given(server);
         CREATE TABLE mcp_tasks (
             machine TEXT NOT NULL,
             call INTEGER NOT NULL,
             thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
             turn TEXT NOT NULL,
             server TEXT NOT NULL REFERENCES mcp_servers(id) ON DELETE CASCADE,
             task TEXT NOT NULL,
             PRIMARY KEY (machine, call)
         ) WITHOUT ROWID;
         CREATE INDEX mcp_tasks_by_thread ON mcp_tasks(thread);
         CREATE INDEX mcp_tasks_by_server ON mcp_tasks(server);",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Checkpoints, Db};

    #[test]
    fn a_database_a_newer_hub_changed_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("corra.db");
        assert_eq!(schema_of(&path).unwrap(), None);
        drop(Db::open(&path, Checkpoints::Sqlite, || {}).unwrap());
        assert_eq!(schema_of(&path).unwrap(), Some(SCHEMA_VERSION));
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        let err = Db::open(&path, Checkpoints::Sqlite, || {}).err().unwrap();
        assert!(is_newer_database(&err), "{err:#}");
        assert_eq!(schema_of(&path).unwrap(), Some(SCHEMA_VERSION + 1));
    }

    #[test]
    fn settings_saved_in_any_old_shape_read_as_typed_values() {
        use serde_json::json;
        let windows = [
            (json!(null), WindowV23::Auto),
            (json!("auto"), WindowV23::Auto),
            (json!("off"), WindowV23::Off),
            (json!("Never"), WindowV23::Off),
            (json!(false), WindowV23::Off),
            (json!(400_000), WindowV23::Tokens(400_000)),
            (json!("1m"), WindowV23::Tokens(1_000_000)),
            (json!("350k"), WindowV23::Tokens(350_000)),
            (json!("250,000"), WindowV23::Tokens(250_000)),
            (json!(50_000), WindowV23::Auto),
            (json!("bogus"), WindowV23::Auto),
        ];
        for (v, want) in windows {
            assert_eq!(old_auto_compact(&v), want, "{v}");
        }
        let s = settings_of(&json!({
            "auto_compact_window": 600000,
            "auto_settle_days": "3",
            "compact_idle": "never",
            "compact_over": "150000",
            "retention_days": "",
            "notify": { "done": false }
        }));
        assert_eq!(
            s,
            SettingsV23 {
                retention_days: None,
                auto_settle_days: Some(3),
                auto_resume: true,
                compact_idle: false,
                compact_over: 150_000,
                auto_compact_window: WindowV23::Tokens(600_000),
                notify: NotifyV23 {
                    needs: true,
                    done: false,
                    failed: true,
                },
            }
        );
        assert_eq!(settings_of(&Value::Null), DEFAULTS_V23);
    }
}
