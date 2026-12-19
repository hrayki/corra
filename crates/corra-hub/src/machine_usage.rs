use corra_proto::{EXISTING_PROVIDER, MachineId, ProjectId, ThreadId};
use rusqlite::{Connection, OptionalExtension, params};

struct OpenSpan {
    id: i64,
    state: String,
    start_at: i64,
}

struct MachineRow {
    provider: String,
    kind: Option<String>,
    size: String,
    project: Option<String>,
}

fn machine_row(c: &Connection, id: MachineId) -> rusqlite::Result<Option<MachineRow>> {
    c.query_row(
        "SELECT provider, kind, size, project FROM machines WHERE id = ?1",
        [id.to_string()],
        |r| {
            Ok(MachineRow {
                provider: r.get(0)?,
                kind: r.get(1)?,
                size: r.get(2)?,
                project: r.get(3)?,
            })
        },
    )
    .optional()
}

fn open_span(c: &Connection, id: MachineId) -> rusqlite::Result<Option<OpenSpan>> {
    c.query_row(
        "SELECT id, state, start_at FROM machine_usage WHERE machine = ?1 AND end_at IS NULL ORDER BY id DESC LIMIT 1",
        [id.to_string()],
        |r| {
            Ok(OpenSpan {
                id: r.get(0)?,
                state: r.get(1)?,
                start_at: r.get(2)?,
            })
        },
    )
    .optional()
}

fn close_span(c: &Connection, id: i64, at: i64) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE machine_usage SET end_at = MAX(?2, start_at) WHERE id = ?1 AND end_at IS NULL",
        params![id, at],
    )?;
    Ok(())
}

fn insert_span(
    c: &Connection,
    machine: MachineId,
    row: &MachineRow,
    state: &str,
    start_at: i64,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO machine_usage (machine, project, provider, kind, size, state, start_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            machine.to_string(),
            row.project,
            row.provider,
            row.kind,
            row.size,
            state,
            start_at
        ],
    )?;
    Ok(())
}

pub(crate) fn begin_awake(c: &Connection, machine: MachineId, at: i64) -> rusqlite::Result<()> {
    let Some(row) = machine_row(c, machine)? else {
        return Ok(());
    };
    if row.provider == EXISTING_PROVIDER {
        return Ok(());
    }
    if let Some(open) = open_span(c, machine)? {
        if open.state == "awake" {
            return Ok(());
        }
        close_span(c, open.id, at)?;
    }
    insert_span(c, machine, &row, "awake", at)
}

pub(crate) fn end_awake(c: &Connection, machine: MachineId, at: i64) -> rusqlite::Result<()> {
    if let Some(open) = open_span(c, machine)?
        && open.state == "awake"
    {
        close_span(c, open.id, at)?;
    }
    Ok(())
}

pub(crate) fn begin_asleep(c: &Connection, machine: MachineId, at: i64) -> rusqlite::Result<()> {
    let Some(row) = machine_row(c, machine)? else {
        return Ok(());
    };
    if row.provider == EXISTING_PROVIDER {
        return Ok(());
    }
    if let Some(open) = open_span(c, machine)? {
        if open.state == "asleep" {
            return Ok(());
        }
        close_span(c, open.id, at)?;
    }
    insert_span(c, machine, &row, "asleep", at)
}

pub(crate) fn split_for_size_change(
    c: &Connection,
    machine: MachineId,
    at: i64,
) -> rusqlite::Result<()> {
    let Some(open) = open_span(c, machine)? else {
        return Ok(());
    };
    let Some(row) = machine_row(c, machine)? else {
        return Ok(());
    };
    if row.provider == EXISTING_PROVIDER {
        return Ok(());
    }
    let at = at.max(open.start_at);
    close_span(c, open.id, at)?;
    insert_span(c, machine, &row, &open.state, at)
}

pub(crate) fn close_all(c: &Connection, machine: MachineId, at: i64) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE machine_usage SET end_at = MAX(?2, start_at) WHERE machine = ?1 AND end_at IS NULL",
        params![machine.to_string(), at],
    )?;
    Ok(())
}

pub(crate) fn insert_exa_call(
    c: &Connection,
    thread: ThreadId,
    project: ProjectId,
    at: i64,
    tool: &str,
    usd: f64,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO exa_calls (ts, tool, thread, project, usd) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![at, tool, thread.to_string(), project.to_string(), usd],
    )?;
    Ok(())
}

pub struct SpanRow {
    pub machine: String,
    pub name: String,
    pub project: Option<String>,
    pub provider: String,
    pub kind: Option<String>,
    pub size: String,
    pub state: String,
    pub start_at: i64,
    pub end_at: Option<i64>,
}

pub struct SpanTotal {
    pub machine: String,
    pub name: String,
    pub project: Option<String>,
    pub provider: String,
    pub kind: Option<String>,
    pub size: String,
    pub state: String,
    pub ms: i64,
}

pub fn span_totals(
    c: &Connection,
    since: Option<i64>,
    until: i64,
    project: Option<ProjectId>,
) -> rusqlite::Result<Vec<SpanTotal>> {
    let project = project.map(|p| p.to_string());
    let floor = since.unwrap_or(i64::MIN);
    let mut st = c.prepare(
        "SELECT u.machine, COALESCE(m.name, u.machine), u.project, u.provider, u.kind, u.size, u.state,
                SUM(MAX(0, MIN(COALESCE(u.end_at, ?2), ?2) - MAX(u.start_at, ?1))) AS ms
         FROM machine_usage u LEFT JOIN machines m ON m.id = u.machine
         WHERE (u.end_at IS NULL OR u.end_at > ?1) AND u.start_at < ?2 AND (?3 IS NULL OR u.project = ?3)
         GROUP BY u.machine, COALESCE(m.name, u.machine), u.project, u.provider, u.kind, u.size, u.state
         HAVING ms > 0",
    )?;
    st.query_map(params![floor, until, project], |r| {
        Ok(SpanTotal {
            machine: r.get(0)?,
            name: r.get(1)?,
            project: r.get(2)?,
            provider: r.get(3)?,
            kind: r.get(4)?,
            size: r.get(5)?,
            state: r.get(6)?,
            ms: r.get(7)?,
        })
    })?
    .collect()
}

pub fn spans(
    c: &Connection,
    since: Option<i64>,
    until: i64,
    project: Option<ProjectId>,
) -> rusqlite::Result<Vec<SpanRow>> {
    let project = project.map(|p| p.to_string());
    let floor = since.unwrap_or(i64::MIN);
    let mut st = c.prepare(
        "SELECT u.machine, COALESCE(m.name, u.machine), u.project, u.provider, u.kind, u.size, u.state, u.start_at, u.end_at
         FROM machine_usage u LEFT JOIN machines m ON m.id = u.machine
         WHERE (u.end_at IS NULL OR u.end_at > ?1) AND u.start_at < ?2 AND (?3 IS NULL OR u.project = ?3)",
    )?;
    st.query_map(params![floor, until, project], |r| {
        Ok(SpanRow {
            machine: r.get(0)?,
            name: r.get(1)?,
            project: r.get(2)?,
            provider: r.get(3)?,
            kind: r.get(4)?,
            size: r.get(5)?,
            state: r.get(6)?,
            start_at: r.get(7)?,
            end_at: r.get(8)?,
        })
    })?
    .collect()
}

pub struct ExaRow {
    pub ts: i64,
    pub tool: String,
    pub thread: Option<String>,
    pub project: String,
    pub usd: f64,
}

pub fn exa_calls(
    c: &Connection,
    since: Option<i64>,
    until: i64,
    project: Option<ProjectId>,
) -> rusqlite::Result<Vec<ExaRow>> {
    let project = project.map(|p| p.to_string());
    let mut st = c.prepare(
        "SELECT ts, tool, thread, project, usd FROM exa_calls
         WHERE ts >= ?1 AND ts <= ?2 AND (?3 IS NULL OR project = ?3)",
    )?;
    let floor = since.unwrap_or(i64::MIN);
    st.query_map(params![floor, until, project], |r| {
        Ok(ExaRow {
            ts: r.get(0)?,
            tool: r.get(1)?,
            thread: r.get(2)?,
            project: r.get(3)?,
            usd: r.get(4)?,
        })
    })?
    .collect()
}
