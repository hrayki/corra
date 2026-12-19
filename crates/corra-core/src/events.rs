use std::collections::HashSet;

use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::changes::{self, ChangeKind};
use crate::helpers::json;

const COMPACT_TURN: &str = "COALESCE(json_array_length(data, '$.input') = 1 AND (trim(json_extract(data, '$.input[0].text'), ' ' || char(9) || char(10) || char(13)) = ?2 OR substr(ltrim(json_extract(data, '$.input[0].text'), ' ' || char(9) || char(10) || char(13)), 1, length(?2) + 1) IN (?2 || ' ', ?2 || char(9), ?2 || char(10))), 0)";

pub struct Appended {
    pub seq: i64,
    pub agent: AgentKind,
}

pub struct ImportedEvent {
    pub stored: StoredEvent,
    pub inserted: bool,
}

pub fn append_event(
    tx: &Transaction,
    thread: ThreadId,
    runner_seq: Option<i64>,
    ts: i64,
    event: &Event,
) -> anyhow::Result<Option<Appended>> {
    let (last_seq, last_runner, agent): (i64, i64, String) = match tx
        .query_row(
            "SELECT last_seq, runner_seq, agent FROM threads WHERE id = ?1",
            [thread.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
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
        "INSERT INTO events(thread, seq, ts, kind, data, runner_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![thread.to_string(), seq, ts, kind, json(event), runner_seq],
    )?;
    let agent = AgentKind::parse(&agent).unwrap_or(AgentKind::Claude);
    tx.execute(
        "UPDATE threads SET last_seq = ?2, runner_seq = COALESCE(?3, runner_seq), updated_at = ?4 WHERE id = ?1",
        params![thread.to_string(), seq, runner_seq, now_ms()],
    )?;
    changes::note(tx, ChangeKind::Thread, thread)?;
    Ok(Some(Appended { seq, agent }))
}

pub fn insert_imported_events(
    tx: &Transaction,
    thread: ThreadId,
    events: Vec<StoredEvent>,
) -> anyhow::Result<Vec<ImportedEvent>> {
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
    let mut changed = false;
    for e in events {
        if e.seq != max + 1 {
            continue;
        }
        let kind = serde_json::to_value(&e.event)?
            .get("kind")
            .and_then(|k| k.as_str())
            .unwrap_or("")
            .to_string();
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO events(thread, seq, ts, kind, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![thread.to_string(), e.seq, e.ts, kind, json(&e.event)],
        )? == 1;
        changed = changed || inserted;
        max = e.seq;
        fresh.push(ImportedEvent {
            stored: e,
            inserted,
        });
    }
    if max > last {
        tx.execute(
            "UPDATE threads SET last_seq = ?2 WHERE id = ?1",
            params![thread.to_string(), max],
        )?;
        changed = true;
    }
    if changed {
        changes::note(tx, ChangeKind::Thread, thread)?;
    }
    Ok(fresh)
}

pub fn delete_events_after(tx: &Transaction, thread: ThreadId, seq: i64) -> rusqlite::Result<()> {
    let deleted = tx.execute(
        "DELETE FROM events WHERE thread = ?1 AND seq > ?2",
        params![thread.to_string(), seq],
    )?;
    let updated = tx.execute(
        "UPDATE threads SET last_seq = MIN(last_seq, ?2), last_reply_seq = MIN(last_reply_seq, ?2), seen_seq = MIN(seen_seq, ?2) WHERE id = ?1",
        params![thread.to_string(), seq],
    )?;
    if deleted > 0 || updated > 0 {
        changes::note(tx, ChangeKind::Thread, thread)?;
    }
    Ok(())
}

pub fn replace_events(
    tx: &Transaction,
    thread: ThreadId,
    events: &[(i64, String, Event)],
) -> rusqlite::Result<Vec<usize>> {
    let mut changed = vec![];
    for (i, (seq, was, event)) in events.iter().enumerate() {
        if tx.execute(
            "UPDATE events SET data = ?4 WHERE thread = ?1 AND seq = ?2 AND data = ?3",
            params![thread.to_string(), seq, was, json(event)],
        )? == 1
        {
            changed.push(i);
        }
    }
    if !changed.is_empty() {
        changes::note(tx, ChangeKind::Thread, thread)?;
    }
    Ok(changed)
}

pub fn copy_events(
    tx: &Transaction,
    from: ThreadId,
    to: ThreadId,
    up_to: i64,
) -> rusqlite::Result<i64> {
    let inserted = tx.execute(
        "INSERT INTO events(thread, seq, ts, kind, data) SELECT ?2, seq, ts, kind, data FROM events WHERE thread = ?1 AND seq <= ?3",
        params![from.to_string(), to.to_string(), up_to],
    )?;
    tx.execute(
        "INSERT INTO event_blobs(thread, seq, blob) SELECT ?2, seq, blob FROM event_blobs WHERE thread = ?1 AND seq <= ?3",
        params![from.to_string(), to.to_string(), up_to],
    )?;
    let n: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread = ?1",
        [to.to_string()],
        |r| r.get(0),
    )?;
    let updated = tx.execute(
        "UPDATE threads SET last_seq = ?2 WHERE id = ?1",
        params![to.to_string(), n],
    )?;
    if inserted > 0 || updated > 0 {
        changes::note(tx, ChangeKind::Thread, to)?;
    }
    Ok(n)
}

pub fn tail(c: &Connection, thread: ThreadId, limit: i64) -> rusqlite::Result<Vec<StoredEvent>> {
    let last: i64 = c.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread = ?1",
        [thread.to_string()],
        |r| r.get(0),
    )?;
    events_after(c, thread, (last - limit).max(0), limit)
}

pub fn events_after(
    c: &Connection,
    thread: ThreadId,
    after: i64,
    limit: i64,
) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events WHERE thread = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
        (thread.to_string(), after, limit),
    )
}

pub fn turn_marks(c: &Connection, thread: ThreadId) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind IN ('turn_started', 'turn_completed') ORDER BY seq",
        (thread.to_string(),),
    )
}

pub fn turn_starts_before(
    c: &Connection,
    thread: ThreadId,
    before: i64,
    n: i64,
) -> rusqlite::Result<Vec<i64>> {
    let mut st = c.prepare(
        "SELECT seq FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq < ?2 ORDER BY seq DESC LIMIT ?3",
    )?;
    st.query_map(params![thread.to_string(), before, n], |r| r.get(0))?
        .collect()
}

pub fn turns_between(
    c: &Connection,
    thread: ThreadId,
    from: i64,
    before: i64,
) -> rusqlite::Result<i64> {
    c.query_row(
        "SELECT COUNT(*) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq >= ?2 AND seq < ?3",
        params![thread.to_string(), from, before],
        |r| r.get(0),
    )
}

pub fn turn_start(
    c: &Connection,
    thread: ThreadId,
    turn: &str,
    at_most: i64,
) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT seq FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq <= ?2 AND json_extract(data, '$.turn') = ?3 ORDER BY seq DESC LIMIT 1",
        params![thread.to_string(), at_most, turn],
        |r| r.get(0),
    )
    .optional()
}

pub fn event_seq_for_runner_seq(
    c: &Connection,
    thread: ThreadId,
    runner_seq: i64,
) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT seq FROM events WHERE thread = ?1 AND runner_seq = ?2 ORDER BY seq LIMIT 1",
        params![thread.to_string(), runner_seq],
        |r| r.get(0),
    )
    .optional()
}

pub fn events_with_runner_seq(
    c: &Connection,
    thread: ThreadId,
    from: i64,
    limit: i64,
) -> rusqlite::Result<Vec<(StoredEvent, Option<i64>)>> {
    let mut st = c.prepare(
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1), runner_seq FROM events WHERE thread = ?1 AND seq >= ?2 ORDER BY seq LIMIT ?3",
    )?;
    st.query_map(params![thread.to_string(), from, limit], |r| {
        let agent = AgentKind::parse(&r.get::<_, String>(3)?);
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            agent,
            r.get::<_, Option<i64>>(4)?,
        ))
    })?
    .map(|row| {
        row.map(|(seq, ts, data, agent, runner_seq)| {
            (stored_event(seq, ts, data, agent), runner_seq)
        })
    })
    .collect()
}

pub fn event_at(
    c: &Connection,
    thread: ThreadId,
    seq: i64,
) -> rusqlite::Result<Option<StoredEvent>> {
    Ok(stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events WHERE thread = ?1 AND seq = ?2",
        (thread.to_string(), seq),
    )?
    .pop())
}

pub fn messages_between(
    c: &Connection,
    thread: ThreadId,
    after: i64,
    upto: i64,
) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind IN ('turn_started', 'item_completed') AND seq > ?2 AND seq <= ?3 AND (kind = 'turn_started' OR (json_extract(data, '$.item.type') IN ('user_message', 'agent_message') AND json_extract(data, '$.item.parent') IS NULL)) ORDER BY seq",
        (thread.to_string(), after, upto),
    )
}

pub fn events_between(
    c: &Connection,
    thread: ThreadId,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events WHERE thread = ?1 AND seq >= ?2 AND seq < ?3 ORDER BY seq",
        (thread.to_string(), from, to),
    )
}

pub fn last_of_kind_before(
    c: &Connection,
    thread: ThreadId,
    kind: &str,
    before: i64,
) -> rusqlite::Result<Option<StoredEvent>> {
    Ok(stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = ?2 AND seq < ?3 ORDER BY seq DESC LIMIT 1",
        (thread.to_string(), kind, before),
    )?
    .pop())
}

pub fn compact_turn(
    c: &Connection,
    thread: ThreadId,
    command: Option<String>,
    turn: &str,
) -> rusqlite::Result<bool> {
    c.query_row(
        &format!("SELECT {COMPACT_TURN} FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND json_extract(data, '$.turn') = ?3 ORDER BY seq DESC LIMIT 1"),
        params![thread.to_string(), command, turn],
        |r| r.get(0),
    )
    .optional()
    .map(|found| found.unwrap_or(false))
}

pub fn turn_back(
    c: &Connection,
    thread: ThreadId,
    skip: Option<String>,
    back: i64,
) -> rusqlite::Result<(i64, Option<(StoredEvent, i64)>)> {
    let id = thread.to_string();
    let count: i64 = c.query_row(
        &format!("SELECT COUNT(*) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND NOT {COMPACT_TURN}"),
        params![id, skip],
        |r| r.get(0),
    )?;
    let start = c
        .query_row(
            &format!("SELECT seq, ts, data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND NOT {COMPACT_TURN} ORDER BY seq DESC LIMIT 1 OFFSET ?3"),
            params![id, skip, back - 1],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((seq, ts, data)) = start else {
        return Ok((count, None));
    };
    let end: Option<i64> = c.query_row(
        "SELECT MIN(seq) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq > ?2",
        params![id, seq],
        |r| r.get(0),
    )?;
    let event = serde_json::from_str(&data).unwrap_or(Event::Notice {
        level: NoticeLevel::Warning,
        text: "unreadable event".into(),
    });
    Ok((
        count,
        Some((StoredEvent { seq, ts, event }, end.unwrap_or(i64::MAX))),
    ))
}

pub fn steps_between(
    c: &Connection,
    thread: ThreadId,
    after: i64,
    before: i64,
) -> rusqlite::Result<i64> {
    c.query_row(
        "SELECT COUNT(*) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'item_completed' AND seq > ?2 AND seq < ?3 AND json_extract(data, '$.item.parent') IS NULL AND json_extract(data, '$.item.type') IN ('agent_message', 'tool_call')",
        params![thread.to_string(), after, before],
        |r| r.get(0),
    )
}

pub fn step_page(
    c: &Connection,
    thread: ThreadId,
    after: i64,
    before: i64,
    skip: i64,
    take: i64,
) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, json_remove(data, '$.item.output', '$.item.subagent'), (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'item_completed' AND seq > ?2 AND seq < ?3 AND json_extract(data, '$.item.parent') IS NULL AND json_extract(data, '$.item.type') IN ('agent_message', 'tool_call') ORDER BY seq LIMIT ?5 OFFSET ?4",
        (thread.to_string(), after, before, skip, take),
    )
}

pub fn last_message_between(
    c: &Connection,
    thread: ThreadId,
    after: i64,
    before: i64,
) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT json_extract(data, '$.item.text') FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'item_completed' AND seq > ?2 AND seq < ?3 AND json_extract(data, '$.item.parent') IS NULL AND json_extract(data, '$.item.type') = 'agent_message' ORDER BY seq DESC LIMIT 1",
        params![thread.to_string(), after, before],
        |r| r.get(0),
    )
    .optional()
}

pub fn turn_end(
    c: &Connection,
    thread: ThreadId,
    after: i64,
    turn: &str,
) -> rusqlite::Result<Option<StoredEvent>> {
    Ok(stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_completed' AND seq > ?2 AND json_extract(data, '$.turn') = ?3 ORDER BY seq LIMIT 1",
        (thread.to_string(), after, turn),
    )?
    .pop())
}

pub fn last_turns_started(
    c: &Connection,
    thread: ThreadId,
    n: i64,
) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' ORDER BY seq DESC LIMIT ?2",
        (thread.to_string(), n),
    )
}

pub fn open_requests(c: &Connection, thread: ThreadId) -> rusqlite::Result<Vec<StoredEvent>> {
    stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'request' AND json_extract(data, '$.id') NOT IN (SELECT json_extract(data, '$.id') FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'request_resolved' AND json_extract(data, '$.id') IS NOT NULL) ORDER BY seq",
        (thread.to_string(),),
    )
}

pub fn request_resolution(
    c: &Connection,
    thread: ThreadId,
    id: &str,
) -> rusqlite::Result<Option<RequestResponse>> {
    let found = stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'request_resolved' AND json_extract(data, '$.id') = ?2 ORDER BY seq LIMIT 1",
        (thread.to_string(), id),
    )?;
    Ok(found.into_iter().find_map(|e| {
        if let Event::RequestResolved { response, .. } = e.event {
            Some(response)
        } else {
            None
        }
    }))
}

pub fn open_turn(c: &Connection, thread: ThreadId) -> rusqlite::Result<Option<String>> {
    let Some(Event::TurnStarted { turn, .. }) =
        last_turns_started(c, thread, 1)?.pop().map(|e| e.event)
    else {
        return Ok(None);
    };
    let ended = stored_events(
        c,
        "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_completed' AND seq > (SELECT MAX(seq) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started') ORDER BY seq",
        (thread.to_string(),),
    )?;
    Ok((!ended
        .iter()
        .any(|e| matches!(&e.event, Event::TurnCompleted { turn: t, .. } if *t == turn)))
    .then_some(turn))
}

pub fn last_outcome(c: &Connection, thread: ThreadId) -> rusqlite::Result<Option<TurnOutcome>> {
    Ok(
        if let Some(Event::TurnCompleted { outcome, .. }) =
            last_of_kind_before(c, thread, "turn_completed", i64::MAX)?.map(|e| e.event)
        {
            Some(outcome)
        } else {
            None
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Skeleton {
    Keep,
    Drop,
    Stub,
}

pub(crate) fn skeleton_of(
    completed_item: bool,
    ty: Option<&str>,
    name: Option<&str>,
    done: bool,
) -> Skeleton {
    match ty {
        Some("tool_call") if name == Some("corra.threads_start") => Skeleton::Keep,
        Some("tool_call") => {
            if completed_item {
                Skeleton::Stub
            } else if done {
                Skeleton::Drop
            } else {
                Skeleton::Keep
            }
        }
        Some("reasoning") | Some("todos") => {
            if completed_item {
                Skeleton::Stub
            } else if done {
                Skeleton::Drop
            } else {
                Skeleton::Keep
            }
        }
        Some("agent_info") | Some("task_result") => {
            if done {
                Skeleton::Drop
            } else {
                Skeleton::Keep
            }
        }
        _ => Skeleton::Keep,
    }
}

pub(crate) struct Stub<'a> {
    pub seq: i64,
    pub ts: i64,
    pub turn: &'a str,
    pub id: &'a str,
    pub parent: Option<&'a str>,
    pub ty: &'a str,
    pub name: Option<&'a str>,
    pub status: Option<&'a str>,
}

pub(crate) fn stub_event(s: Stub) -> StoredEvent {
    let body = match s.ty {
        "reasoning" => ItemBody::Reasoning {
            text: String::new(),
        },
        "todos" => ItemBody::Todos { todos: vec![] },
        _ => ItemBody::ToolCall {
            name: s.name.unwrap_or_default().to_string(),
            input: serde_json::Value::Null,
            output: Some(ToolOutput {
                text: String::new(),
                is_error: false,
                images: vec![],
                deferred: Some(true),
            }),
            status: match s.status {
                Some("running") => ToolStatus::Running,
                Some("failed") => ToolStatus::Failed,
                Some("denied") => ToolStatus::Denied,
                _ => ToolStatus::Completed,
            },
            subagent: None,
        },
    };
    StoredEvent {
        seq: s.seq,
        ts: s.ts,
        event: Event::ItemCompleted {
            turn: s.turn.to_string(),
            item: Item {
                id: s.id.to_string(),
                parent: s.parent.map(str::to_string),
                body,
            },
        },
    }
}

pub fn turn_of(e: &Event) -> Option<&str> {
    if let Event::TurnStarted { turn, .. }
    | Event::ItemStarted { turn, .. }
    | Event::ItemCompleted { turn, .. }
    | Event::Request { turn, .. }
    | Event::TurnCompleted { turn, .. }
    | Event::Checkpoint { turn, .. } = e
    {
        Some(turn)
    } else {
        None
    }
}

fn body_kind(body: &ItemBody) -> (&'static str, Option<&str>, Option<&str>) {
    match body {
        ItemBody::UserMessage { .. } => ("user_message", None, None),
        ItemBody::AgentMessage { .. } => ("agent_message", None, None),
        ItemBody::Reasoning { .. } => ("reasoning", None, None),
        ItemBody::ToolCall { name, status, .. } => {
            let status = match status {
                ToolStatus::Running => "running",
                ToolStatus::Completed => "completed",
                ToolStatus::Failed => "failed",
                ToolStatus::Denied => "denied",
            };
            ("tool_call", Some(name.as_str()), Some(status))
        }
        ItemBody::Todos { .. } => ("todos", None, None),
        ItemBody::TaskResult { .. } => ("task_result", None, None),
        ItemBody::AgentInfo { .. } => ("agent_info", None, None),
        ItemBody::Compaction { .. } => ("compaction", None, None),
        ItemBody::Download { .. } => ("download", None, None),
    }
}

pub fn events_for_turn(
    c: &Connection,
    thread: ThreadId,
    turn: &str,
) -> rusqlite::Result<Vec<StoredEvent>> {
    let Some(start) = turn_start(c, thread, turn, i64::MAX)? else {
        return Ok(vec![]);
    };
    let end: i64 = c.query_row(
        "SELECT COALESCE(MIN(seq), ?3) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq > ?2",
        params![thread.to_string(), start, i64::MAX],
        |r| r.get(0),
    )?;
    events_between(c, thread, start, end)
}

pub fn skeleton_between(
    c: &Connection,
    thread: ThreadId,
    from: i64,
    before: i64,
) -> rusqlite::Result<Vec<StoredEvent>> {
    let mut st = c.prepare(
        "SELECT seq, ts, kind, json_extract(data, '$.turn', '$.item.id', '$.item.parent', '$.item.type', '$.item.name', '$.item.status') FROM events WHERE thread = ?1 AND seq >= ?2 AND seq < ?3 ORDER BY seq",
    )?;
    let meta: Vec<(i64, i64, String, Vec<serde_json::Value>)> = st
        .query_map(params![thread.to_string(), from, before], |r| {
            let raw: String = r.get(3)?;
            let arr: Vec<serde_json::Value> = serde_json::from_str(&raw).unwrap_or_default();
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, arr))
        })?
        .collect::<Result<_, _>>()?;
    drop(st);
    fn text(arr: &[serde_json::Value], i: usize) -> Option<&str> {
        arr.get(i).and_then(|v| v.as_str())
    }
    let mut done: HashSet<String> = HashSet::new();
    for (_, _, kind, arr) in &meta {
        if kind == "item_completed"
            && let Some(id) = text(arr, 1)
        {
            done.insert(id.to_string());
        }
    }
    let mut keep: Vec<i64> = vec![];
    let mut stubs: Vec<StoredEvent> = vec![];
    for (seq, ts, kind, arr) in &meta {
        let ty = text(arr, 3);
        let id = text(arr, 1);
        let action = skeleton_of(
            kind == "item_completed",
            ty,
            text(arr, 4),
            id.is_some_and(|id| done.contains(id)),
        );
        match action {
            Skeleton::Keep => keep.push(*seq),
            Skeleton::Drop => {}
            Skeleton::Stub => stubs.push(stub_event(Stub {
                seq: *seq,
                ts: *ts,
                turn: text(arr, 0).unwrap_or_default(),
                id: id.unwrap_or_default(),
                parent: text(arr, 2),
                ty: ty.unwrap_or_default(),
                name: text(arr, 4),
                status: text(arr, 5),
            })),
        }
    }
    let mut out: Vec<StoredEvent> = vec![];
    for chunk in keep.chunks(400) {
        let marks = chunk.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events WHERE thread = ?1 AND seq IN ({marks}) ORDER BY seq"
        );
        let mut params: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(thread.to_string())];
        for seq in chunk {
            params.push(Box::new(*seq));
        }
        let refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
        let mut q = c.prepare(&sql)?;
        out.extend(
            q.query_map(refs.as_slice(), |r| {
                let agent = AgentKind::parse(&r.get::<_, String>(3)?);
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    agent,
                ))
            })?
            .map(|row| row.map(|(seq, ts, data, agent)| stored_event(seq, ts, data, agent)))
            .collect::<rusqlite::Result<Vec<_>>>()?,
        );
    }
    out.extend(stubs);
    out.sort_by_key(|e| e.seq);
    Ok(out)
}

pub trait EventSource {
    fn events_after(
        &self,
        thread: ThreadId,
        after: i64,
        limit: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>>;
    fn events_between(
        &self,
        thread: ThreadId,
        from: i64,
        to: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>>;
    fn event_at(&self, thread: ThreadId, seq: i64) -> rusqlite::Result<Option<StoredEvent>>;
    fn turn_starts_before(
        &self,
        thread: ThreadId,
        before: i64,
        n: i64,
    ) -> rusqlite::Result<Vec<i64>>;
    fn turns_between(&self, thread: ThreadId, from: i64, before: i64) -> rusqlite::Result<i64>;
    fn turn_start(
        &self,
        thread: ThreadId,
        turn: &str,
        at_most: i64,
    ) -> rusqlite::Result<Option<i64>>;
    fn last_of_kind_before(
        &self,
        thread: ThreadId,
        kind: &str,
        before: i64,
    ) -> rusqlite::Result<Option<StoredEvent>>;
    fn messages_between(
        &self,
        thread: ThreadId,
        after: i64,
        upto: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>>;
    fn thread_last_seq(&self, thread: ThreadId) -> rusqlite::Result<i64>;
    fn skeleton_between(
        &self,
        thread: ThreadId,
        from: i64,
        before: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>>;
    fn events_for_turn(&self, thread: ThreadId, turn: &str) -> rusqlite::Result<Vec<StoredEvent>>;
}

impl EventSource for Connection {
    fn events_after(
        &self,
        thread: ThreadId,
        after: i64,
        limit: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        events_after(self, thread, after, limit)
    }

    fn events_between(
        &self,
        thread: ThreadId,
        from: i64,
        to: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        events_between(self, thread, from, to)
    }

    fn event_at(&self, thread: ThreadId, seq: i64) -> rusqlite::Result<Option<StoredEvent>> {
        event_at(self, thread, seq)
    }

    fn turn_starts_before(
        &self,
        thread: ThreadId,
        before: i64,
        n: i64,
    ) -> rusqlite::Result<Vec<i64>> {
        turn_starts_before(self, thread, before, n)
    }

    fn turns_between(&self, thread: ThreadId, from: i64, before: i64) -> rusqlite::Result<i64> {
        turns_between(self, thread, from, before)
    }

    fn turn_start(
        &self,
        thread: ThreadId,
        turn: &str,
        at_most: i64,
    ) -> rusqlite::Result<Option<i64>> {
        turn_start(self, thread, turn, at_most)
    }

    fn last_of_kind_before(
        &self,
        thread: ThreadId,
        kind: &str,
        before: i64,
    ) -> rusqlite::Result<Option<StoredEvent>> {
        last_of_kind_before(self, thread, kind, before)
    }

    fn messages_between(
        &self,
        thread: ThreadId,
        after: i64,
        upto: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        messages_between(self, thread, after, upto)
    }

    fn thread_last_seq(&self, thread: ThreadId) -> rusqlite::Result<i64> {
        self.query_row(
            "SELECT COALESCE((SELECT last_seq FROM threads WHERE id = ?1), 0)",
            [thread.to_string()],
            |r| r.get(0),
        )
    }

    fn skeleton_between(
        &self,
        thread: ThreadId,
        from: i64,
        before: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        skeleton_between(self, thread, from, before)
    }

    fn events_for_turn(&self, thread: ThreadId, turn: &str) -> rusqlite::Result<Vec<StoredEvent>> {
        events_for_turn(self, thread, turn)
    }
}

#[derive(Debug, Clone)]
pub struct MemorySource {
    events: Vec<StoredEvent>,
    last_seq: i64,
}

impl MemorySource {
    pub fn new(mut events: Vec<StoredEvent>, last_seq: i64) -> Self {
        events.sort_by_key(|e| e.seq);
        MemorySource { events, last_seq }
    }
}

fn event_kind(event: &Event) -> String {
    serde_json::to_value(event)
        .ok()
        .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_string))
        .unwrap_or_default()
}

impl EventSource for MemorySource {
    fn events_after(
        &self,
        _thread: ThreadId,
        after: i64,
        limit: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        Ok(self
            .events
            .iter()
            .filter(|e| e.seq > after)
            .take(limit.max(0) as usize)
            .cloned()
            .collect())
    }

    fn events_between(
        &self,
        _thread: ThreadId,
        from: i64,
        to: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        Ok(self
            .events
            .iter()
            .filter(|e| e.seq >= from && e.seq < to)
            .cloned()
            .collect())
    }

    fn event_at(&self, _thread: ThreadId, seq: i64) -> rusqlite::Result<Option<StoredEvent>> {
        Ok(self.events.iter().find(|e| e.seq == seq).cloned())
    }

    fn turn_starts_before(
        &self,
        _thread: ThreadId,
        before: i64,
        n: i64,
    ) -> rusqlite::Result<Vec<i64>> {
        let mut out: Vec<i64> = self
            .events
            .iter()
            .filter(|e| e.seq < before && matches!(e.event, Event::TurnStarted { .. }))
            .map(|e| e.seq)
            .collect();
        out.reverse();
        out.truncate(n.max(0) as usize);
        Ok(out)
    }

    fn turns_between(&self, _thread: ThreadId, from: i64, before: i64) -> rusqlite::Result<i64> {
        Ok(self
            .events
            .iter()
            .filter(|e| {
                e.seq >= from && e.seq < before && matches!(e.event, Event::TurnStarted { .. })
            })
            .count() as i64)
    }

    fn turn_start(
        &self,
        _thread: ThreadId,
        turn: &str,
        at_most: i64,
    ) -> rusqlite::Result<Option<i64>> {
        Ok(self
            .events
            .iter()
            .filter(|e| {
                e.seq <= at_most
                    && matches!(&e.event, Event::TurnStarted { turn: t, .. } if t == turn)
            })
            .map(|e| e.seq)
            .max())
    }

    fn last_of_kind_before(
        &self,
        _thread: ThreadId,
        kind: &str,
        before: i64,
    ) -> rusqlite::Result<Option<StoredEvent>> {
        Ok(self
            .events
            .iter()
            .rev()
            .filter(|e| e.seq < before)
            .find(|e| event_kind(&e.event) == kind)
            .cloned())
    }

    fn messages_between(
        &self,
        _thread: ThreadId,
        after: i64,
        upto: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        Ok(self
            .events
            .iter()
            .filter(|e| {
                if e.seq <= after || e.seq > upto {
                    return false;
                }
                match &e.event {
                    Event::TurnStarted { .. } => true,
                    Event::ItemCompleted { item, .. } => {
                        item.parent.is_none()
                            && matches!(
                                item.body,
                                ItemBody::UserMessage { .. } | ItemBody::AgentMessage { .. }
                            )
                    }
                    Event::Session { .. }
                    | Event::ItemStarted { .. }
                    | Event::Request { .. }
                    | Event::RequestResolved { .. }
                    | Event::TurnCompleted { .. }
                    | Event::SettingsChanged { .. }
                    | Event::Checkpoint { .. }
                    | Event::Status { .. }
                    | Event::Compacted { .. }
                    | Event::Notice { .. }
                    | Event::Unread { .. } => false,
                }
            })
            .cloned()
            .collect())
    }

    fn thread_last_seq(&self, _thread: ThreadId) -> rusqlite::Result<i64> {
        Ok(self.last_seq)
    }

    fn skeleton_between(
        &self,
        _thread: ThreadId,
        from: i64,
        before: i64,
    ) -> rusqlite::Result<Vec<StoredEvent>> {
        let range: Vec<StoredEvent> = self
            .events
            .iter()
            .filter(|e| e.seq >= from && e.seq < before)
            .cloned()
            .collect();
        let mut done: HashSet<String> = HashSet::new();
        for e in &range {
            if let Event::ItemCompleted { item, .. } = &e.event {
                done.insert(item.id.clone());
            }
        }
        let mut out = vec![];
        for e in range {
            let (completed_item, turn, item) = match &e.event {
                Event::ItemStarted { turn, item } => (false, turn, item),
                Event::ItemCompleted { turn, item } => (true, turn, item),
                Event::Session { .. }
                | Event::TurnStarted { .. }
                | Event::Request { .. }
                | Event::RequestResolved { .. }
                | Event::TurnCompleted { .. }
                | Event::SettingsChanged { .. }
                | Event::Checkpoint { .. }
                | Event::Status { .. }
                | Event::Compacted { .. }
                | Event::Notice { .. }
                | Event::Unread { .. } => {
                    out.push(e);
                    continue;
                }
            };
            let (ty, name, status) = body_kind(&item.body);
            match skeleton_of(completed_item, Some(ty), name, done.contains(&item.id)) {
                Skeleton::Keep => out.push(e),
                Skeleton::Drop => {}
                Skeleton::Stub => out.push(stub_event(Stub {
                    seq: e.seq,
                    ts: e.ts,
                    turn,
                    id: &item.id,
                    parent: item.parent.as_deref(),
                    ty,
                    name,
                    status,
                })),
            }
        }
        Ok(out)
    }

    fn events_for_turn(&self, _thread: ThreadId, turn: &str) -> rusqlite::Result<Vec<StoredEvent>> {
        Ok(self
            .events
            .iter()
            .filter(|e| turn_of(&e.event) == Some(turn))
            .cloned()
            .collect())
    }
}

fn stored_events(
    c: &Connection,
    sql: &str,
    p: impl rusqlite::Params,
) -> rusqlite::Result<Vec<StoredEvent>> {
    let mut st = c.prepare(sql)?;
    st.query_map(p, |r| {
        let agent = AgentKind::parse(&r.get::<_, String>(3)?);
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            agent,
        ))
    })?
    .map(|row| row.map(|(seq, ts, data, agent)| stored_event(seq, ts, data, agent)))
    .collect()
}

fn stored_event(seq: i64, ts: i64, data: String, agent: Option<AgentKind>) -> StoredEvent {
    let mut event = serde_json::from_str(&data).unwrap_or(Event::Notice {
        level: NoticeLevel::Warning,
        text: "unreadable event".into(),
    });
    event.explain(agent.unwrap_or(AgentKind::Claude));
    StoredEvent { seq, ts, event }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(seq: i64, event: Event) -> StoredEvent {
        StoredEvent {
            seq,
            ts: seq,
            event,
        }
    }

    fn tool(id: &str, name: &str, status: ToolStatus) -> Item {
        Item {
            id: id.into(),
            parent: None,
            body: ItemBody::ToolCall {
                name: name.into(),
                input: serde_json::json!({ "command": "run" }),
                output: Some(ToolOutput {
                    text: "out".into(),
                    is_error: false,
                    images: vec![],
                    deferred: None,
                }),
                status,
                subagent: None,
            },
        }
    }

    #[test]
    fn memory_skeleton_stubs_completed_steps_and_keeps_the_running_one() {
        let events = vec![
            stored(
                1,
                Event::TurnStarted {
                    turn: "t1".into(),
                    input: vec![InputPart::Text { text: "go".into() }],
                    cause: None,
                    settings: AgentSettings::default(),
                },
            ),
            stored(
                2,
                Event::ItemStarted {
                    turn: "t1".into(),
                    item: tool("a", "Bash", ToolStatus::Running),
                },
            ),
            stored(
                3,
                Event::ItemCompleted {
                    turn: "t1".into(),
                    item: tool("a", "Bash", ToolStatus::Completed),
                },
            ),
            stored(
                4,
                Event::ItemStarted {
                    turn: "t1".into(),
                    item: tool("b", "Bash", ToolStatus::Running),
                },
            ),
            stored(
                5,
                Event::ItemCompleted {
                    turn: "t1".into(),
                    item: Item {
                        id: "m".into(),
                        parent: None,
                        body: ItemBody::AgentMessage {
                            text: "done".into(),
                        },
                    },
                },
            ),
        ];
        let source = MemorySource::new(events, 5);
        let skel = source
            .skeleton_between(ThreadId::nil(), 0, i64::MAX)
            .unwrap();
        let seqs: Vec<i64> = skel.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, [1, 3, 4, 5]);
        assert!(matches!(
            &skel[1].event,
            Event::ItemCompleted { item, .. } if matches!(&item.body, ItemBody::ToolCall { input, output: Some(out), .. } if input.is_null() && out.deferred == Some(true))
        ));
        assert!(matches!(
            &skel[2].event,
            Event::ItemStarted { item, .. } if item.id == "b"
        ));
        let turn = source.events_for_turn(ThreadId::nil(), "t1").unwrap();
        assert_eq!(turn.len(), 5);
        assert!(
            source
                .events_for_turn(ThreadId::nil(), "nope")
                .unwrap()
                .is_empty()
        );
    }
}
