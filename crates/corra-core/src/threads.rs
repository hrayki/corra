use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::helpers::{json, opt_uuid, parse, uuid};

const THREAD_SELECT: &str = "SELECT id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, created_at, updated_at, pinned_at, settled_at, hidden_at, started_by, last_reply_seq, seen_seq, nested, worktree, branch FROM threads";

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
    tx.execute(
        "INSERT INTO threads(id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, created_at, updated_at, started_by, nested, worktree, branch, settled_at, pinned_at, hidden_at) SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19 WHERE ?6 IS NULL OR NOT EXISTS (SELECT 1 FROM threads WHERE agent = ?4 AND session_id = ?6)",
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
            t.nested,
            t.worktree.as_ref().map(|w| w.path.clone()),
            t.worktree.as_ref().map(|w| w.branch.clone()),
            t.settled_at,
            t.pinned_at,
            t.hidden_at,
        ],
    )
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
        tx.execute(
            "UPDATE threads SET runner_seq = 0 WHERE id = ?1",
            [id.to_string()],
        )?;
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

pub fn delete_thread(tx: &Transaction, thread: ThreadId) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM threads WHERE id = ?1", [thread.to_string()])
        .map(|_| ())
}

pub fn note_reply(tx: &Transaction, thread: ThreadId, seq: i64) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE threads SET last_reply_seq = MAX(last_reply_seq, ?2) WHERE id = ?1",
        params![thread.to_string(), seq],
    )
    .map(|_| ())
}

pub fn mark_seen(tx: &Transaction, thread: ThreadId, seq: i64) -> rusqlite::Result<bool> {
    tx.execute(
        "UPDATE threads SET seen_seq = MIN(?2, last_seq) WHERE id = ?1 AND seen_seq < MIN(?2, last_seq)",
        params![thread.to_string(), seq],
    )
    .map(|n| n > 0)
}

pub fn mark_unread(tx: &Transaction, thread: ThreadId) -> rusqlite::Result<bool> {
    tx.execute(
        "UPDATE threads SET seen_seq = last_reply_seq - 1 WHERE id = ?1 AND last_reply_seq > 0 AND seen_seq >= last_reply_seq",
        [thread.to_string()],
    )
    .map(|n| n > 0)
}

pub fn set_started_by(
    tx: &Transaction,
    thread: ThreadId,
    parent: ThreadId,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE threads SET started_by = ?2 WHERE id = ?1",
        params![thread.to_string(), parent.to_string()],
    )
    .map(|_| ())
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
    tx.execute(
        "UPDATE threads SET follower = ?2 WHERE id = ?1",
        params![thread.to_string(), follower.map(|f| f.to_string())],
    )
    .map(|_| ())
}

pub fn unfollow(tx: &Transaction, thread: ThreadId, follower: ThreadId) -> rusqlite::Result<bool> {
    tx.execute(
        "UPDATE threads SET follower = NULL WHERE id = ?1 AND follower = ?2",
        params![thread.to_string(), follower.to_string()],
    )
    .map(|n| n > 0)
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
    tx.execute(
        "UPDATE threads SET follower = ?2 WHERE id = ?1",
        params![thread.to_string(), follower.to_string()],
    )?;
    Ok(true)
}

fn write_thread(tx: &Transaction, t: &Thread) -> rusqlite::Result<()> {
    tx.execute(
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
