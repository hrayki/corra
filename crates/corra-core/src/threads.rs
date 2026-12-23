use std::collections::BTreeMap;
use std::fmt;

use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;

use crate::changes::{self, ChangeKind};
use crate::clock::Hlc;
use crate::helpers::{json, opt_uuid, parse, uuid};

const THREAD_SELECT: &str = "SELECT id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, created_at, updated_at, pinned_at, settled_at, hidden_at, started_by, last_reply_seq, seen_seq, nested, worktree, branch FROM threads";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThreadChange {
    pub title: Option<String>,
    pub pinned: Option<bool>,
    pub settled: Option<bool>,
    pub hidden: Option<bool>,
    pub settings: Option<AgentSettings>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadGone(pub ThreadId);

impl fmt::Display for ThreadGone {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "thread {} was deleted", self.0)
    }
}

impl std::error::Error for ThreadGone {}

pub fn is_thread_gone(e: &rusqlite::Error) -> bool {
    if let rusqlite::Error::ToSqlConversionFailure(inner) = e {
        inner.downcast_ref::<ThreadGone>().is_some()
    } else {
        false
    }
}

#[derive(Debug, Clone)]
pub enum Applied {
    Changed { thread: Thread, fields: Vec<String> },
    Unchanged(Thread),
    Gone,
    Missing,
}

impl Applied {
    pub fn thread(&self) -> Option<&Thread> {
        match self {
            Applied::Changed { thread, .. } => Some(thread),
            Applied::Unchanged(thread) => Some(thread),
            Applied::Gone | Applied::Missing => None,
        }
    }

    pub fn fields(&self) -> &[String] {
        match self {
            Applied::Changed { fields, .. } => fields,
            Applied::Unchanged(_) | Applied::Gone | Applied::Missing => &[],
        }
    }

    pub fn is_changed(&self) -> bool {
        matches!(self, Applied::Changed { .. })
    }

    pub fn is_gone(&self) -> bool {
        matches!(self, Applied::Gone)
    }

    pub fn is_missing(&self) -> bool {
        matches!(self, Applied::Missing)
    }

    pub fn into_thread(self) -> Option<Thread> {
        match self {
            Applied::Changed { thread, .. } | Applied::Unchanged(thread) => Some(thread),
            Applied::Gone | Applied::Missing => None,
        }
    }
}

pub fn select_threads(c: &Connection) -> rusqlite::Result<Vec<Thread>> {
    let sql = format!("{THREAD_SELECT} ORDER BY updated_at DESC");
    c.prepare(&sql)?.query_map([], row_thread)?.collect()
}

pub fn thread(c: &Connection, id: ThreadId) -> rusqlite::Result<Option<Thread>> {
    c.query_row(
        &format!("{THREAD_SELECT} WHERE id = ?1"),
        [id.to_string()],
        row_thread,
    )
    .optional()
}

pub fn threads_on_machine(c: &Connection, machine: MachineId) -> rusqlite::Result<Vec<Thread>> {
    let mut st = c.prepare(&format!("{THREAD_SELECT} WHERE machine = ?1"))?;
    st.query_map([machine.to_string()], row_thread)?.collect()
}

pub fn threads_in_project(c: &Connection, project: ProjectId) -> rusqlite::Result<Vec<Thread>> {
    let mut st = c.prepare(&format!("{THREAD_SELECT} WHERE project = ?1"))?;
    st.query_map([project.to_string()], row_thread)?.collect()
}

pub fn insert_thread(tx: &Transaction, t: &Thread) -> rusqlite::Result<usize> {
    let id = t.id.to_string();
    let gone: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM thread_gone WHERE thread = ?1)",
        [&id],
        |r| r.get(0),
    )?;
    if gone {
        return Err(rusqlite::Error::ToSqlConversionFailure(Box::new(
            ThreadGone(t.id),
        )));
    }
    let clocks: BTreeMap<String, String> = [
        "title",
        "pinned",
        "settled",
        "hidden",
        "settings.model",
        "settings.effort",
        "settings.permission_mode",
    ]
    .into_iter()
    .map(|field| {
        (
            field.to_string(),
            Hlc {
                wall: t.updated_at,
                count: 0,
                node: "0".into(),
            }
            .to_string(),
        )
    })
    .collect();
    let added = tx.execute(
        "INSERT INTO threads(id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, created_at, updated_at, started_by, nested, worktree, branch, settled_at, pinned_at, hidden_at, clocks) SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20 WHERE ?6 IS NULL OR NOT EXISTS (SELECT 1 FROM threads WHERE agent = ?4 AND session_id = ?6)",
        params![
            id,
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
            t.nested,
            t.worktree.as_ref().map(|w| w.path.clone()),
            t.worktree.as_ref().map(|w| w.branch.clone()),
            t.settled_at,
            t.pinned_at,
            t.hidden_at,
            json(&clocks),
        ],
    )?;
    if added > 0 {
        changes::note(tx, ChangeKind::Thread, &id)?;
    }
    Ok(added)
}

pub fn modify_thread(
    tx: &Transaction,
    id: ThreadId,
    change: impl FnOnce(&mut Thread) -> bool,
) -> rusqlite::Result<Option<Thread>> {
    Ok(change_thread(tx, id, move |t| change(t).then_some(()))?.map(|(t, ())| t))
}

pub fn change_thread<T>(
    tx: &Transaction,
    id: ThreadId,
    change: impl FnOnce(&mut Thread) -> Option<T>,
) -> rusqlite::Result<Option<(Thread, T)>> {
    changed_thread(tx, id, change)
}

pub fn rehome_thread<T>(
    tx: &Transaction,
    id: ThreadId,
    change: impl FnOnce(&mut Thread) -> Option<T>,
) -> rusqlite::Result<Option<(Thread, T)>> {
    let changed = changed_thread(tx, id, change)?;
    if changed.is_some() {
        let n = tx.execute(
            "UPDATE threads SET runner_seq = 0 WHERE id = ?1",
            [id.to_string()],
        )?;
        if n > 0 {
            changes::note(tx, ChangeKind::Thread, id)?;
        }
    }
    Ok(changed)
}

pub fn runner_seq(c: &Connection, thread: ThreadId) -> rusqlite::Result<i64> {
    c.query_row(
        "SELECT runner_seq FROM threads WHERE id = ?1",
        [thread.to_string()],
        |r| r.get(0),
    )
    .optional()
    .map(|o| o.unwrap_or(0))
}

pub fn clocks(c: &Connection, thread: ThreadId) -> rusqlite::Result<BTreeMap<String, String>> {
    Ok(c.query_row(
        "SELECT clocks FROM threads WHERE id = ?1",
        [thread.to_string()],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(|raw| parse_clocks(&raw))
    .unwrap_or_default())
}

pub fn resume_at(c: &Connection, thread: ThreadId) -> rusqlite::Result<Option<String>> {
    Ok(c.query_row(
        "SELECT resume_at FROM threads WHERE id = ?1",
        [thread.to_string()],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()?
    .flatten())
}

pub fn delete_thread(
    tx: &Transaction,
    thread: ThreadId,
    at: &Hlc,
    now_ms: i64,
) -> rusqlite::Result<Vec<ThreadId>> {
    let id = thread.to_string();
    tx.execute(
        "INSERT INTO thread_gone(thread, hlc, at) VALUES (?1, ?2, ?3)
         ON CONFLICT(thread) DO UPDATE SET hlc = excluded.hlc, at = excluded.at
         WHERE excluded.hlc > thread_gone.hlc",
        params![&id, at.to_string(), now_ms],
    )?;
    let started = tx
        .prepare("SELECT id FROM threads WHERE started_by = ?1")?
        .query_map([&id], |r| Ok(crate::uuid(r.get(0)?)))?
        .collect::<rusqlite::Result<Vec<ThreadId>>>()?;
    tx.execute("DELETE FROM threads WHERE id = ?1", [&id])?;
    changes::note(tx, ChangeKind::Thread, &id)?;
    for t in &started {
        changes::note(tx, ChangeKind::Thread, t)?;
    }
    Ok(started)
}

pub fn note_reply(tx: &Transaction, thread: ThreadId, seq: i64) -> rusqlite::Result<()> {
    let n = tx.execute(
        "UPDATE threads SET last_reply_seq = MAX(last_reply_seq, ?2) WHERE id = ?1",
        params![thread.to_string(), seq],
    )?;
    if n > 0 {
        changes::note(tx, ChangeKind::Thread, thread)?;
    }
    Ok(())
}

pub fn mark_seen(tx: &Transaction, thread: ThreadId, seq: i64) -> rusqlite::Result<bool> {
    let n = tx.execute(
        "UPDATE threads SET seen_seq = MIN(?2, last_seq) WHERE id = ?1 AND seen_seq < MIN(?2, last_seq)",
        params![thread.to_string(), seq],
    )?;
    if n > 0 {
        changes::note(tx, ChangeKind::Thread, thread)?;
    }
    Ok(n > 0)
}

pub fn mark_unread(tx: &Transaction, thread: ThreadId) -> rusqlite::Result<bool> {
    let n = tx.execute(
        "UPDATE threads SET seen_seq = last_reply_seq - 1 WHERE id = ?1 AND last_reply_seq > 0 AND seen_seq >= last_reply_seq",
        [thread.to_string()],
    )?;
    if n > 0 {
        changes::note(tx, ChangeKind::Thread, thread)?;
    }
    Ok(n > 0)
}

pub fn set_started_by(
    tx: &Transaction,
    thread: ThreadId,
    parent: ThreadId,
) -> rusqlite::Result<()> {
    let n = tx.execute(
        "UPDATE threads SET started_by = ?2 WHERE id = ?1",
        params![thread.to_string(), parent.to_string()],
    )?;
    if n > 0 {
        changes::note(tx, ChangeKind::Thread, thread)?;
    }
    Ok(())
}

pub fn follower(c: &Connection, thread: ThreadId) -> rusqlite::Result<Option<ThreadId>> {
    c.query_row(
        "SELECT follower FROM threads WHERE id = ?1",
        [thread.to_string()],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()
    .map(|o| opt_uuid(o.flatten()))
}

pub fn set_follower(
    tx: &Transaction,
    thread: ThreadId,
    follower: Option<ThreadId>,
) -> rusqlite::Result<()> {
    let n = tx.execute(
        "UPDATE threads SET follower = ?2 WHERE id = ?1",
        params![thread.to_string(), follower.map(|f| f.to_string())],
    )?;
    if n > 0 {
        changes::note(tx, ChangeKind::Thread, thread)?;
    }
    Ok(())
}

pub fn unfollow(tx: &Transaction, thread: ThreadId, follower: ThreadId) -> rusqlite::Result<bool> {
    let n = tx.execute(
        "UPDATE threads SET follower = NULL WHERE id = ?1 AND follower = ?2",
        params![thread.to_string(), follower.to_string()],
    )?;
    if n > 0 {
        changes::note(tx, ChangeKind::Thread, thread)?;
    }
    Ok(n > 0)
}

pub fn follow(tx: &Transaction, thread: ThreadId, follower: ThreadId) -> rusqlite::Result<bool> {
    let looped: bool = tx.query_row(
        "WITH RECURSIVE up(id, n) AS (
           SELECT ?2, 0
           UNION ALL
           SELECT t.follower, up.n + 1 FROM threads t JOIN up ON t.id = up.id
           WHERE t.follower IS NOT NULL AND up.n < 64
           UNION ALL
           SELECT w.waiter, up.n + 1 FROM waits w JOIN up ON w.thread = up.id
           WHERE up.n < 64
         )
         SELECT EXISTS (SELECT 1 FROM up WHERE id = ?1)",
        params![thread.to_string(), follower.to_string()],
        |r| r.get(0),
    )?;
    if looped {
        return Ok(false);
    }
    let n = tx.execute(
        "UPDATE threads SET follower = ?2 WHERE id = ?1",
        params![thread.to_string(), follower.to_string()],
    )?;
    if n > 0 {
        changes::note(tx, ChangeKind::Thread, thread)?;
    }
    Ok(true)
}

fn parse_clocks(raw: &str) -> BTreeMap<String, String> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn is_newer(at: &Hlc, clocks: &BTreeMap<String, String>, field: &str, stored_ms: i64) -> bool {
    match clocks.get(field).and_then(|s| s.parse::<Hlc>().ok()) {
        Some(stored) => at > &stored,
        None => {
            at > &Hlc {
                wall: stored_ms,
                count: 0,
                node: "0".into(),
            }
        }
    }
}

fn record_clock(
    clocks: &mut BTreeMap<String, String>,
    field: &str,
    at: &Hlc,
    changed: &mut Vec<String>,
) {
    clocks.insert(field.to_string(), at.to_string());
    changed.push(field.to_string());
}

fn apply_settings_change(
    t: &mut Thread,
    settings: &AgentSettings,
    at: &Hlc,
    clocks: &mut BTreeMap<String, String>,
    changed: &mut Vec<String>,
) {
    let Ok(Value::Object(values)) = serde_json::to_value(settings) else {
        return;
    };
    let mut current = match serde_json::to_value(&t.settings) {
        Ok(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    let mut dirty = false;
    for (key, value) in values {
        let field = format!("settings.{key}");
        if !is_newer(at, clocks, &field, t.updated_at) {
            continue;
        }
        current.insert(key, value);
        clocks.insert(field.clone(), at.to_string());
        changed.push(field);
        dirty = true;
    }
    if dirty && let Ok(parsed) = serde_json::from_value(Value::Object(current)) {
        t.settings = parsed;
    }
}

fn apply_fields(
    t: &mut Thread,
    change: &ThreadChange,
    at: &Hlc,
    now_ms: i64,
    clocks: &mut BTreeMap<String, String>,
    changed: &mut Vec<String>,
) {
    if let Some(title) = &change.title
        && is_newer(at, clocks, "title", t.updated_at)
    {
        t.title = title.clone();
        record_clock(clocks, "title", at, changed);
    }
    if let Some(pinned) = change.pinned
        && is_newer(at, clocks, "pinned", t.updated_at)
    {
        t.pinned_at = pinned.then_some(now_ms);
        record_clock(clocks, "pinned", at, changed);
    }
    if let Some(settled) = change.settled
        && is_newer(at, clocks, "settled", t.updated_at)
    {
        t.settled_at = settled.then_some(now_ms);
        record_clock(clocks, "settled", at, changed);
    }
    if let Some(hidden) = change.hidden
        && is_newer(at, clocks, "hidden", t.updated_at)
    {
        t.hidden_at = hidden.then_some(now_ms);
        record_clock(clocks, "hidden", at, changed);
    }
    if let Some(settings) = &change.settings {
        apply_settings_change(t, settings, at, clocks, changed);
    }
}

pub fn apply_change(
    tx: &Transaction,
    thread: ThreadId,
    change: &ThreadChange,
    at: &Hlc,
    now_ms: i64,
) -> rusqlite::Result<Applied> {
    let id = thread.to_string();
    let gone: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM thread_gone WHERE thread = ?1)",
        [&id],
        |r| r.get(0),
    )?;
    if gone {
        return Ok(Applied::Gone);
    }
    let Some(mut t) = tx
        .query_row(&format!("{THREAD_SELECT} WHERE id = ?1"), [&id], row_thread)
        .optional()?
    else {
        return Ok(Applied::Missing);
    };
    let raw: String = tx.query_row("SELECT clocks FROM threads WHERE id = ?1", [&id], |r| {
        r.get(0)
    })?;
    let mut clocks = parse_clocks(&raw);
    let mut changed = vec![];
    apply_fields(&mut t, change, at, now_ms, &mut clocks, &mut changed);
    if changed.is_empty() {
        return Ok(Applied::Unchanged(t));
    }
    tx.execute(
        "UPDATE threads SET title = ?2, settings = ?3, pinned_at = ?4, settled_at = ?5, hidden_at = ?6, clocks = ?7 WHERE id = ?1",
        params![
            &id,
            t.title.as_str(),
            json(&t.settings),
            t.pinned_at,
            t.settled_at,
            t.hidden_at,
            json(&clocks),
        ],
    )?;
    changes::note(tx, ChangeKind::Thread, &id)?;
    Ok(Applied::Changed {
        thread: t,
        fields: changed,
    })
}

fn write_thread(tx: &Transaction, t: &Thread) -> rusqlite::Result<()> {
    let n = tx.execute(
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
    )?;
    if n > 0 {
        changes::note(tx, ChangeKind::Thread, t.id)?;
    }
    Ok(())
}

fn clocked_fields(before: &Thread, after: &Thread) -> Vec<String> {
    let mut changed: BTreeMap<String, ()> = BTreeMap::new();
    if before.title != after.title {
        changed.insert("title".into(), ());
    }
    if before.pinned_at != after.pinned_at {
        changed.insert("pinned".into(), ());
    }
    if before.settled_at != after.settled_at {
        changed.insert("settled".into(), ());
    }
    if before.hidden_at != after.hidden_at {
        changed.insert("hidden".into(), ());
    }
    if let (Ok(Value::Object(a)), Ok(Value::Object(b))) = (
        serde_json::to_value(&before.settings),
        serde_json::to_value(&after.settings),
    ) {
        for key in a.keys().chain(b.keys()) {
            if a.get(key) != b.get(key) {
                changed.insert(format!("settings.{key}"), ());
            }
        }
    }
    changed.into_keys().collect()
}

pub fn change_thread_with_clock<T>(
    tx: &Transaction,
    id: ThreadId,
    change: impl FnOnce(&mut Thread) -> Option<T>,
    at: &Hlc,
) -> rusqlite::Result<Option<(Thread, T)>> {
    let Some(mut t) = tx
        .query_row(
            &format!("{THREAD_SELECT} WHERE id = ?1"),
            [id.to_string()],
            row_thread,
        )
        .optional()?
    else {
        return Ok(None);
    };
    let before = t.clone();
    let Some(out) = change(&mut t) else {
        return Ok(None);
    };
    let fields = clocked_fields(&before, &t);
    write_thread(tx, &t)?;
    if !fields.is_empty() {
        let mut clocks = clocks(tx, id)?;
        for field in fields {
            clocks.insert(field, at.to_string());
        }
        tx.execute(
            "UPDATE threads SET clocks = ?2 WHERE id = ?1",
            params![id.to_string(), json(&clocks)],
        )?;
    }
    Ok(Some((t, out)))
}

pub fn modify_thread_with_clock(
    tx: &Transaction,
    id: ThreadId,
    change: impl FnOnce(&mut Thread) -> bool,
    at: &Hlc,
) -> rusqlite::Result<Option<Thread>> {
    Ok(change_thread_with_clock(tx, id, move |t| change(t).then_some(()), at)?.map(|(t, ())| t))
}

fn changed_thread<T>(
    tx: &Transaction,
    id: ThreadId,
    change: impl FnOnce(&mut Thread) -> Option<T>,
) -> rusqlite::Result<Option<(Thread, T)>> {
    let Some(mut t) = tx
        .query_row(
            &format!("{THREAD_SELECT} WHERE id = ?1"),
            [id.to_string()],
            row_thread,
        )
        .optional()?
    else {
        return Ok(None);
    };
    let Some(out) = change(&mut t) else {
        return Ok(None);
    };
    write_thread(tx, &t)?;
    Ok(Some((t, out)))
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
        nested: r.get(18)?,
        worktree: match (r.get(19)?, r.get(20)?) {
            (Some(path), Some(branch)) => Some(Worktree { path, branch }),
            _ => None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: &str = "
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
            last_reply_seq INTEGER NOT NULL DEFAULT 0,
            seen_seq INTEGER NOT NULL DEFAULT 0,
            nested INTEGER NOT NULL DEFAULT 0,
            worktree TEXT,
            branch TEXT,
            clocks TEXT NOT NULL DEFAULT '{}'
        );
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
        CREATE INDEX changes_by_n ON changes(n);
    ";

    fn sample(project: ProjectId) -> Thread {
        Thread {
            id: new_id(),
            project,
            title: "old".into(),
            agent: AgentKind::Claude,
            machine: None,
            session_id: None,
            cwd: "~".into(),
            settings: AgentSettings::default(),
            status: ThreadStatus::Idle,
            last_seq: 0,
            last_reply_seq: 0,
            seen_seq: 0,
            created_at: 1,
            updated_at: 1,
            pinned_at: None,
            settled_at: None,
            hidden_at: None,
            started_by: None,
            nested: false,
            worktree: None,
        }
    }

    fn at(wall: i64) -> Hlc {
        Hlc {
            wall,
            count: 0,
            node: "node".into(),
        }
    }

    fn setup() -> (Connection, Thread) {
        let mut c = Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        let t = sample(new_id());
        let tx = c.transaction().unwrap();
        insert_thread(&tx, &t).unwrap();
        tx.commit().unwrap();
        (c, t)
    }

    #[test]
    fn an_older_change_loses_per_field_while_its_other_fields_apply() {
        let (mut c, t) = setup();
        let tx = c.transaction().unwrap();
        let newer = ThreadChange {
            title: Some("new".into()),
            pinned: Some(true),
            ..Default::default()
        };
        let first = apply_change(&tx, t.id, &newer, &at(100), 500).unwrap();
        assert!(first.is_changed());
        assert_eq!(first.thread().unwrap().title, "new");
        assert_eq!(first.thread().unwrap().pinned_at, Some(500));
        let older = ThreadChange {
            title: Some("stale".into()),
            settled: Some(true),
            ..Default::default()
        };
        let second = apply_change(&tx, t.id, &older, &at(50), 600).unwrap();
        assert_eq!(second.fields(), ["settled"]);
        let updated = second.thread().unwrap();
        assert_eq!(updated.title, "new");
        assert_eq!(updated.settled_at, Some(600));
        let newest = ThreadChange {
            title: Some("newest".into()),
            ..Default::default()
        };
        let third = apply_change(&tx, t.id, &newest, &at(101), 700).unwrap();
        assert_eq!(third.thread().unwrap().title, "newest");
        tx.commit().unwrap();
    }

    #[test]
    fn settings_keys_are_timed_separately_and_a_repeat_changes_nothing() {
        let (mut c, t) = setup();
        let tx = c.transaction().unwrap();
        let model = ThreadChange {
            settings: Some(AgentSettings {
                model: Some("opus".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let applied = apply_change(&tx, t.id, &model, &at(200), 1).unwrap();
        assert_eq!(applied.fields(), ["settings.model"]);
        assert_eq!(
            applied.thread().unwrap().settings.model.as_deref(),
            Some("opus")
        );
        let effort = ThreadChange {
            settings: Some(AgentSettings {
                effort: Some("high".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let applied = apply_change(&tx, t.id, &effort, &at(150), 2).unwrap();
        assert_eq!(applied.fields(), ["settings.effort"]);
        let settings = applied.thread().unwrap().settings.clone();
        assert_eq!(settings.model.as_deref(), Some("opus"));
        assert_eq!(settings.effort.as_deref(), Some("high"));
        let n: i64 = tx
            .query_row(
                "SELECT n FROM changes WHERE kind = 'thread' AND id = ?1",
                [t.id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        let again = apply_change(&tx, t.id, &model, &at(200), 3).unwrap();
        assert!(!again.is_changed());
        assert_eq!(again.thread().unwrap().settings, settings);
        let after: i64 = tx
            .query_row(
                "SELECT n FROM changes WHERE kind = 'thread' AND id = ?1",
                [t.id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(after, n);
        tx.commit().unwrap();
    }

    #[test]
    fn a_deleted_thread_refuses_changes_and_cannot_be_inserted_again() {
        let (mut c, t) = setup();
        let tx = c.transaction().unwrap();
        delete_thread(&tx, t.id, &at(300), 900).unwrap();
        let gone = apply_change(
            &tx,
            t.id,
            &ThreadChange {
                title: Some("back".into()),
                ..Default::default()
            },
            &at(400),
            901,
        )
        .unwrap();
        assert!(matches!(gone, Applied::Gone));
        let refused = insert_thread(&tx, &t).unwrap_err();
        assert!(is_thread_gone(&refused));
        assert!(thread(&tx, t.id).unwrap().is_none());
        let marker: String = tx
            .query_row(
                "SELECT hlc FROM thread_gone WHERE thread = ?1",
                [t.id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(marker, at(300).to_string());
        tx.commit().unwrap();
    }

    #[test]
    fn a_change_to_a_missing_thread_reports_it_missing() {
        let (mut c, _) = setup();
        let tx = c.transaction().unwrap();
        let applied = apply_change(
            &tx,
            new_id(),
            &ThreadChange {
                title: Some("x".into()),
                ..Default::default()
            },
            &at(1),
            1,
        )
        .unwrap();
        assert!(matches!(applied, Applied::Missing));
        tx.commit().unwrap();
    }
}
