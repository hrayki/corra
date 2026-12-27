use corra_proto::{EXISTING_PROVIDER, MachineId, MachineInfo, ProjectId, ThreadId};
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
    disk_gb: Option<u32>,
    project: Option<String>,
}

fn machine_row(c: &Connection, id: MachineId) -> rusqlite::Result<Option<MachineRow>> {
    c.query_row(
        "SELECT provider, kind, size, disk_gb, project FROM machines WHERE id = ?1",
        [id.to_string()],
        |r| {
            Ok(MachineRow {
                provider: r.get(0)?,
                kind: r.get(1)?,
                size: r.get(2)?,
                disk_gb: r.get(3)?,
                project: r.get(4)?,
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
        "INSERT INTO machine_usage (machine, project, provider, kind, size, disk_gb, state, start_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            machine.to_string(),
            row.project,
            row.provider,
            row.kind,
            row.size,
            row.disk_gb,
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

pub struct Span {
    pub machine: String,
    pub name: String,
    pub project: Option<String>,
    pub provider: String,
    pub kind: Option<String>,
    pub size: String,
    pub disk_gb: Option<u32>,
    pub state: String,
    pub info: Option<MachineInfo>,
    pub start_at: i64,
    pub end_at: i64,
}

pub fn spans(
    c: &Connection,
    since: Option<i64>,
    until: i64,
    project: Option<ProjectId>,
    provider: Option<&str>,
) -> rusqlite::Result<Vec<Span>> {
    let project = project.map(|p| p.to_string());
    let floor = since.unwrap_or(i64::MIN);
    let mut st = c.prepare(
        "SELECT u.machine, COALESCE(m.name, u.machine), u.project, u.provider, u.kind, u.size, u.disk_gb, u.state, m.info,
                MAX(u.start_at, ?1) AS from_at, MIN(u.end_at, ?2) AS to_at
         FROM machine_usage u INDEXED BY machine_usage_by_end LEFT JOIN machines m ON m.id = u.machine
         WHERE u.end_at > ?1 AND u.start_at < ?2
           AND (?3 IS NULL OR u.project = ?3)
           AND (?4 IS NULL OR u.provider = ?4)
           AND MIN(u.end_at, ?2) > MAX(u.start_at, ?1)
         UNION ALL
         SELECT u.machine, COALESCE(m.name, u.machine), u.project, u.provider, u.kind, u.size, u.disk_gb, u.state, m.info,
                MAX(u.start_at, ?1) AS from_at, ?2 AS to_at
         FROM machine_usage u INDEXED BY machine_usage_by_end LEFT JOIN machines m ON m.id = u.machine
         WHERE u.end_at IS NULL AND u.start_at < ?2
           AND (?3 IS NULL OR u.project = ?3)
           AND (?4 IS NULL OR u.provider = ?4)
           AND ?2 > MAX(u.start_at, ?1)",
    )?;
    st.query_map(params![floor, until, project, provider], |r| {
        Ok(Span {
            machine: r.get(0)?,
            name: r.get(1)?,
            project: r.get(2)?,
            provider: r.get(3)?,
            kind: r.get(4)?,
            size: r.get(5)?,
            disk_gb: r.get(6)?,
            state: r.get(7)?,
            info: r
                .get::<_, Option<String>>(8)?
                .and_then(|raw| serde_json::from_str(&raw).ok()),
            start_at: r.get(9)?,
            end_at: r.get(10)?,
        })
    })?
    .collect()
}

pub struct ExaRow {
    pub thread: Option<String>,
    pub project: String,
    pub calls: i64,
    pub searches: i64,
    pub fetches: i64,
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
        "SELECT thread, project, COUNT(*),
            SUM(CASE WHEN substr(tool, 1, 10) = 'web_search' THEN 1 ELSE 0 END),
            SUM(CASE WHEN tool = 'web_fetch_exa' THEN 1 ELSE 0 END),
            SUM(usd)
         FROM exa_calls
         WHERE ts >= ?1 AND ts <= ?2 AND (?3 IS NULL OR project = ?3)
         GROUP BY thread, project",
    )?;
    let floor = since.unwrap_or(i64::MIN);
    st.query_map(params![floor, until, project], |r| {
        Ok(ExaRow {
            thread: r.get(0)?,
            project: r.get(1)?,
            calls: r.get(2)?,
            searches: r.get(3)?,
            fetches: r.get(4)?,
            usd: r.get(5)?,
        })
    })?
    .collect()
}
