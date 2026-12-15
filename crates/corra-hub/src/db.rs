use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context, Result};
use corra_proto::app::{AutoCompact, HubSettings, SettingChange, SharedAgentSettings, SkillInfo};
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

pub use crate::schema::{NewerDatabase, SCHEMA_VERSION, is_newer_database, schema_of};

pub struct StoredSkillFile {
    pub skill: String,
    pub path: String,
    pub executable: bool,
    pub sha256: String,
    pub size: u64,
}

pub struct NewSkillFile {
    pub path: String,
    pub executable: bool,
    pub data: Vec<u8>,
}

#[derive(Clone)]
pub struct Db {
    pool: Arc<Pool>,
    settings: Arc<RwLock<HubSettings>>,
}

fn read_settings(c: &Connection) -> Result<HubSettings> {
    let skills = skill_list(c)?;
    Ok(c.query_row(
        "SELECT retention_days, auto_settle_days, auto_resume, compact_idle, compact_over, auto_compact_window, notify_needs, notify_done, notify_failed, agent_rules, git_name, git_email, agent_memory, ai_attribution, agent_telemetry FROM settings WHERE id = 1",
        [],
        |r| {
            Ok(HubSettings {
                retention_days: r.get(0)?,
                auto_settle_days: r.get(1)?,
                auto_resume: r.get(2)?,
                compact_idle: r.get(3)?,
                compact_over: r.get::<_, i64>(4)? as u64,
                auto_compact_window: AutoCompact::from_limit(
                    r.get::<_, Option<i64>>(5)?.map(|n| n as u64),
                ),
                notify: corra_proto::app::NotifyKinds {
                    needs: r.get(6)?,
                    done: r.get(7)?,
                    failed: r.get(8)?,
                },
                agents: SharedAgentSettings {
                    rules: r.get(9)?,
                    skills,
                    git_name: r.get(10)?,
                    git_email: r.get(11)?,
                    memory: r.get(12)?,
                    attribution: r.get(13)?,
                    telemetry: r.get(14)?,
                },
            })
        },
    )?)
}

const COMPACT_TURN: &str = "COALESCE(json_array_length(data, '$.input') = 1 AND (trim(json_extract(data, '$.input[0].text'), ' ' || char(9) || char(10) || char(13)) = ?2 OR substr(ltrim(json_extract(data, '$.input[0].text'), ' ' || char(9) || char(10) || char(13)), 1, length(?2) + 1) IN (?2 || ' ', ?2 || char(9), ?2 || char(10))), 0)";

fn link_blobs(
    tx: &rusqlite::Transaction,
    thread: ThreadId,
    seq: i64,
    event: &Event,
) -> rusqlite::Result<()> {
    for image in event.images() {
        for (sha256, _) in image.blobs() {
            tx.execute(
                "INSERT OR IGNORE INTO event_blobs (thread, seq, blob) VALUES (?1, ?2, ?3)",
                params![thread.to_string(), seq, sha256],
            )?;
        }
    }
    Ok(())
}

fn hold_images(
    tx: &rusqlite::Transaction,
    thread: ThreadId,
    agent: AgentKind,
    event: &Event,
) -> rusqlite::Result<()> {
    let limits = HarnessInfo::of(agent).images.limits;
    let mut held = held_images_of(tx, thread)?;
    let was = held;
    event.hold_images(&mut held, &limits);
    if held == was {
        return Ok(());
    }
    save_held_images(tx, thread, held)
}

fn save_held_images(
    tx: &rusqlite::Transaction,
    thread: ThreadId,
    held: images::HeldImages,
) -> rusqlite::Result<()> {
    let (all, newest) = (held.all, held.newest);
    tx.execute(
        "INSERT INTO held_images (thread, count, bytes, tokens, newest_count, newest_bytes, newest_tokens)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (thread) DO UPDATE SET count = ?2, bytes = ?3, tokens = ?4,
         newest_count = ?5, newest_bytes = ?6, newest_tokens = ?7",
        params![
            thread.to_string(),
            all.count,
            all.bytes as i64,
            all.tokens as i64,
            newest.count,
            newest.bytes as i64,
            newest.tokens as i64
        ],
    )?;
    Ok(())
}

fn recount_held_images(tx: &rusqlite::Transaction, thread: ThreadId) -> rusqlite::Result<()> {
    let Some(agent) = tx
        .query_row(
            "SELECT agent FROM threads WHERE id = ?1",
            [thread.to_string()],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    let limits = HarnessInfo::of(AgentKind::parse(&agent).unwrap_or(AgentKind::Claude))
        .images
        .limits;
    let mut held = images::HeldImages::default();
    let mut stmt = tx.prepare(
        "SELECT data FROM events WHERE thread = ?1 AND kind = 'item_completed'
         AND (data LIKE '%\"stored_image\"%' OR data LIKE '%\"type\":\"compaction\"%'
              OR data LIKE '%\"type\":\"user_message\"%') ORDER BY seq",
    )?;
    let mut rows = stmt.query([thread.to_string()])?;
    while let Some(row) = rows.next()? {
        if let Ok(event) = serde_json::from_str::<Event>(&row.get::<_, String>(0)?) {
            event.hold_images(&mut held, &limits);
        }
    }
    drop(rows);
    drop(stmt);
    save_held_images(tx, thread, held)
}

fn held_images_of(c: &Connection, thread: ThreadId) -> rusqlite::Result<images::HeldImages> {
    let tally = |r: &rusqlite::Row, at: usize| -> rusqlite::Result<images::ImageTally> {
        Ok(images::ImageTally {
            count: r.get(at)?,
            bytes: r.get::<_, i64>(at + 1)? as u64,
            tokens: r.get::<_, i64>(at + 2)? as u64,
        })
    };
    Ok(c.query_row(
        "SELECT count, bytes, tokens, newest_count, newest_bytes, newest_tokens FROM held_images WHERE thread = ?1",
        [thread.to_string()],
        |r| {
            Ok(images::HeldImages {
                all: tally(r, 0)?,
                newest: tally(r, 3)?,
            })
        },
    )
    .optional()?
    .unwrap_or_default())
}

fn skill_list(c: &Connection) -> rusqlite::Result<Vec<SkillInfo>> {
    c.prepare(
        "SELECT skill, COUNT(*), SUM(length(data)) FROM skill_files GROUP BY skill ORDER BY skill",
    )?
    .query_map([], |r| {
        Ok(SkillInfo {
            name: r.get(0)?,
            files: r.get(1)?,
            bytes: r.get::<_, i64>(2)? as u64,
        })
    })?
    .collect()
}

pub(crate) fn json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".into())
}

fn parse<T: serde::de::DeserializeOwned + Default>(s: Option<String>) -> T {
    s.and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub(crate) fn from_json<T: serde::de::DeserializeOwned>(
    column: usize,
    s: String,
) -> rusqlite::Result<T> {
    serde_json::from_str(&s).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, Box::new(e))
    })
}

pub(crate) trait Readable<T> {
    fn readable(self, what: &str) -> rusqlite::Result<Vec<T>>;
}

impl<T, I: Iterator<Item = rusqlite::Result<T>>> Readable<T> for I {
    fn readable(self, what: &str) -> rusqlite::Result<Vec<T>> {
        let mut out = Vec::new();
        for row in self {
            match row {
                Ok(v) => out.push(v),
                Err(
                    e @ (rusqlite::Error::FromSqlConversionFailure(..)
                    | rusqlite::Error::InvalidColumnType(..)
                    | rusqlite::Error::IntegralValueOutOfRange(..)),
                ) => tracing::warn!("skipped a row of {what} that can't be read: {e}"),
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }
}

pub(crate) fn uuid(s: String) -> uuid::Uuid {
    s.parse().unwrap_or_default()
}

pub(crate) fn opt_uuid(s: Option<String>) -> Option<uuid::Uuid> {
    s.and_then(|s| s.parse().ok())
}

pub fn machine_states_before(to: MachineStatus) -> &'static [MachineStatus] {
    use MachineStatus::{Asleep, Connected, Creating, Destroyed, Destroying, Failed, Offline};
    match to {
        Creating => &[Creating, Asleep, Offline, Failed],
        Connected => &[Creating, Connected, Offline, Asleep, Failed],
        Offline => &[Connected],
        Asleep => &[Creating, Connected, Offline, Asleep, Failed],
        Failed => &[Creating],
        Destroying => &[Creating, Connected, Offline, Asleep, Failed, Destroying],
        Destroyed => &[
            Creating, Connected, Offline, Asleep, Failed, Destroying, Destroyed,
        ],
    }
}

fn write_thread(c: &Connection, t: &Thread) -> rusqlite::Result<()> {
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
}

fn changed_thread<T>(
    c: &Connection,
    id: ThreadId,
    change: impl FnOnce(&mut Thread) -> Option<T>,
) -> rusqlite::Result<Option<(Thread, T)>> {
    let Some(mut t) = c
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
    write_thread(c, &t)?;
    Ok(Some((t, out)))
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

#[derive(Debug, Clone, Copy, Default)]
pub struct MachineSince {
    pub starting: Option<i64>,
    pub awake: Option<i64>,
}

pub struct MachineAuth {
    pub id: MachineId,
    pub status: MachineStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checkpoints {
    Sqlite,
    Litestream,
}

const WAIT: std::time::Duration = std::time::Duration::from_secs(60);
const READERS: usize = 8;
const PROGRESS_STEPS: i32 = 1 << 16;
const SHRINK_FROM: i64 = 64 << 20;

struct Pool {
    path: std::path::PathBuf,
    checkpoints: Checkpoints,
    writer: Arc<tokio::sync::Mutex<Connection>>,
    reading: Arc<tokio::sync::Semaphore>,
    readers: Mutex<Vec<Connection>>,
}

fn connect(path: &Path, checkpoints: Checkpoints) -> Result<Connection> {
    let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    conn.busy_timeout(WAIT)?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    if checkpoints == Checkpoints::Litestream {
        conn.pragma_update(None, "wal_autocheckpoint", 0)?;
    }
    Ok(conn)
}

fn in_transaction<T, E: Into<anyhow::Error>>(
    conn: &mut Connection,
    f: impl FnOnce(&mut rusqlite::Transaction) -> std::result::Result<T, E>,
    committed: impl FnOnce(&T),
) -> Result<T> {
    let mut tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let out = f(&mut tx).map_err(Into::into)?;
    tx.commit()?;
    committed(&out);
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shrink {
    NotNeeded,
    TurnRunning,
    Done(std::time::Duration),
}

fn shrink(conn: &mut Connection, checkpoints: Checkpoints, connected: &str) -> Result<Shrink> {
    let (pages, free, page): (i64, i64, i64) = conn.query_row(
        "SELECT page_count, freelist_count, page_size FROM pragma_page_count(), pragma_freelist_count(), pragma_page_size()",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if free * page < SHRINK_FROM || free * 2 < pages {
        return Ok(Shrink::NotNeeded);
    }
    let running: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM threads WHERE status IN ('starting', 'running') AND machine IN (SELECT value FROM json_each(?1)))",
        [connected],
        |r| r.get(0),
    )?;
    if running {
        return Ok(Shrink::TurnRunning);
    }
    let began = std::time::Instant::now();
    conn.execute_batch("PRAGMA temp_store = FILE; VACUUM; PRAGMA temp_store = DEFAULT;")?;
    if checkpoints == Checkpoints::Sqlite {
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    }
    Ok(Shrink::Done(began.elapsed()))
}

impl Pool {
    fn new(path: &Path, checkpoints: Checkpoints, writer: Connection) -> Self {
        Pool {
            path: path.to_path_buf(),
            checkpoints,
            writer: Arc::new(tokio::sync::Mutex::new(writer)),
            reading: Arc::new(tokio::sync::Semaphore::new(READERS)),
            readers: Mutex::new(Vec::new()),
        }
    }

    fn read<T, E: Into<anyhow::Error>>(
        &self,
        f: impl FnOnce(&Connection) -> std::result::Result<T, E>,
    ) -> Result<T> {
        let idle = self.readers.lock().unwrap().pop();
        let conn = match idle {
            Some(c) => c,
            None => {
                let c = connect(&self.path, self.checkpoints)?;
                c.pragma_update(None, "query_only", true)?;
                c
            }
        };
        let out = f(&conn).map_err(Into::into);
        self.readers.lock().unwrap().push(conn);
        out
    }

    async fn on_writer<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let mut conn = self.writer.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || f(&mut conn)).await?
    }
}

fn bring_forward(
    conn: &mut Connection,
    progress: impl FnMut() -> bool + Send + 'static,
) -> Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    conn.progress_handler(PROGRESS_STEPS, Some(progress))?;
    crate::schema::migrate(conn)?;
    if let Err(e) = crate::model_prices::estimate_unpriced(conn) {
        tracing::warn!("couldn't estimate the cost of turns that have no price yet: {e:#}");
    }
    conn.progress_handler(0, None::<fn() -> bool>)?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

impl Db {
    pub fn open(
        path: &Path,
        checkpoints: Checkpoints,
        progress: impl FnMut() -> bool + Send + 'static,
    ) -> Result<Self> {
        let mut conn = connect(path, checkpoints)?;
        bring_forward(&mut conn, progress)?;
        let settings = read_settings(&conn)?;
        Ok(Db {
            pool: Arc::new(Pool::new(path, checkpoints, conn)),
            settings: Arc::new(RwLock::new(settings)),
        })
    }

    pub(crate) async fn read<T, E>(
        &self,
        f: impl FnOnce(&Connection) -> std::result::Result<T, E> + Send + 'static,
    ) -> Result<T>
    where
        T: Send + 'static,
        E: Into<anyhow::Error>,
    {
        let permit = self.pool.reading.clone().acquire_owned().await?;
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || {
            let out = pool.read(f);
            drop(permit);
            out
        })
        .await?
    }

    pub(crate) async fn write<T, E>(
        &self,
        f: impl FnOnce(&mut rusqlite::Transaction) -> std::result::Result<T, E> + Send + 'static,
    ) -> Result<T>
    where
        T: Send + 'static,
        E: Into<anyhow::Error>,
    {
        self.write_then(f, |_| {}).await
    }

    async fn write_then<T, E>(
        &self,
        f: impl FnOnce(&mut rusqlite::Transaction) -> std::result::Result<T, E> + Send + 'static,
        committed: impl FnOnce(&T) + Send + 'static,
    ) -> Result<T>
    where
        T: Send + 'static,
        E: Into<anyhow::Error>,
    {
        self.pool
            .on_writer(move |conn| in_transaction(conn, f, committed))
            .await
    }

    pub fn settings(&self) -> HubSettings {
        self.settings.read().unwrap().clone()
    }

    pub async fn change_setting(&self, change: SettingChange) -> Result<HubSettings> {
        let settings = self.settings.clone();
        let cache = self.settings.clone();
        self.write_then(move |tx| {
            let mut next = settings.read().unwrap().clone();
            next.change(change).map_err(anyhow::Error::msg)?;
            tx.execute(
                "UPDATE settings SET retention_days = ?1, auto_settle_days = ?2, auto_resume = ?3, compact_idle = ?4, compact_over = ?5, auto_compact_window = ?6, notify_needs = ?7, notify_done = ?8, notify_failed = ?9, agent_rules = ?10, git_name = ?11, git_email = ?12, agent_memory = ?13, ai_attribution = ?14, agent_telemetry = ?15 WHERE id = 1",
                params![
                    next.retention_days,
                    next.auto_settle_days,
                    next.auto_resume,
                    next.compact_idle,
                    next.compact_over as i64,
                    next.auto_compact_window.limit().map(|n| n as i64),
                    next.notify.needs,
                    next.notify.done,
                    next.notify.failed,
                    next.agents.rules,
                    next.agents.git_name,
                    next.agents.git_email,
                    next.agents.memory,
                    next.agents.attribution,
                    next.agents.telemetry
                ],
            )?;
            anyhow::Ok(next)
        }, move |next| *cache.write().unwrap() = next.clone())
        .await
    }

    pub async fn set_skill(
        &self,
        name: &str,
        files: Vec<NewSkillFile>,
        limit: u64,
    ) -> Result<HubSettings> {
        let name = name.to_string();
        let settings = self.settings.clone();
        let skills = self.write_then(move |tx| {
            tx.execute("DELETE FROM skill_files WHERE skill = ?1", [&name])?;
            for f in &files {
                tx.execute(
                    "INSERT INTO skill_files (skill, path, executable, sha256, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![name, f.path, f.executable, crate::blobs::sha256_hex(&f.data), f.data],
                )?;
            }
            let total: i64 = tx.query_row(
                "SELECT COALESCE(SUM(length(data)), 0) FROM skill_files",
                [],
                |r| r.get(0),
            )?;
            if total as u64 > limit {
                anyhow::bail!(
                    "the shared skills hold at most {} MB together, and this one would make {:.1} MB",
                    limit >> 20,
                    total as f64 / f64::from(1 << 20)
                );
            }
            Ok(skill_list(tx)?)
        }, move |skills| settings.write().unwrap().agents.skills = skills.clone())
        .await?;
        let mut next = self.settings();
        next.agents.skills = skills;
        Ok(next)
    }

    pub async fn delete_skill(&self, name: &str) -> Result<HubSettings> {
        self.set_skill(name, Vec::new(), u64::MAX).await
    }

    pub async fn skill_files(&self) -> Result<Vec<StoredSkillFile>> {
        self.read(move |c| {
            c.prepare("SELECT skill, path, executable, sha256, length(data) FROM skill_files ORDER BY skill, path")?
                .query_map([], |r| {
                    Ok(StoredSkillFile {
                        skill: r.get(0)?,
                        path: r.get(1)?,
                        executable: r.get(2)?,
                        sha256: r.get(3)?,
                        size: r.get::<_, i64>(4)? as u64,
                    })
                })?
                .collect()
        }).await
    }

    pub async fn skill_file_data(&self, sha256: &str) -> Result<Option<Vec<u8>>> {
        let sha256 = sha256.to_string();
        self.read(move |c| {
            c.query_row(
                "SELECT data FROM skill_files WHERE sha256 = ?1 LIMIT 1",
                [sha256],
                |r| r.get(0),
            )
            .optional()
        })
        .await
    }

    pub async fn size_bytes(&self) -> Result<i64> {
        self.read(move |c| {
            c.query_row(
                "SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()",
                [],
                |r| r.get(0),
            )
        })
        .await
    }

    pub async fn first_send(&self, id: &str, now: i64) -> Result<bool> {
        let id = id.to_string();
        self.write(move |c| -> rusqlite::Result<_> {
            let added = c.execute(
                "INSERT OR IGNORE INTO client_sends (id, at) VALUES (?1, ?2)",
                params![id, now],
            )?;
            Ok(added == 1)
        })
        .await
    }

    pub async fn forget_stale_records(&self, now: i64) -> Result<()> {
        const DAY: i64 = 86_400_000;
        self.write(move |c| -> rusqlite::Result<_> {
            c.execute("DELETE FROM client_sends WHERE at < ?1", [now - DAY])?;
            c.execute("DELETE FROM push_grants WHERE at < ?1", [now - DAY])?;
            c.execute("DELETE FROM default_branches WHERE at < ?1", [now - DAY])?;
            c.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now])?;
            Ok(())
        })
        .await
    }

    pub async fn projects(&self) -> Result<Vec<Project>> {
        self.read(select_projects).await
    }

    pub async fn project(&self, id: ProjectId) -> Result<Option<Project>> {
        self.read(move |c| {
            c.query_row(
                &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1"),
                [id.to_string()],
                row_project,
            )
            .optional()
        })
        .await
    }

    pub async fn insert_project(&self, p: &Project) -> Result<()> {
        let p = p.clone();
        self.write(move |c| {
            c.execute(
                &format!("INSERT INTO projects({PROJECT_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)"),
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
                    p.rules,
                    json(&p.env),
                    p.allow_main,
                    p.trusted,
                    p.kind,
                    json(&p.tools),
                    json(&p.packages),
                    p.script,
                    p.computer.map(|m| m.to_string())
                ],
            )
            .map(|_| ())
        }).await
    }

    pub async fn change_project<T: Send + 'static>(
        &self,
        id: ProjectId,
        change: impl FnOnce(&mut Project) -> Result<Option<T>> + Send + 'static,
    ) -> Result<Option<(Project, T)>> {
        self.write(move |c| {
            let Some(mut p) = c
                .query_row(
                    &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1"),
                    [id.to_string()],
                    row_project,
                )
                .optional()?
            else {
                return Ok(None);
            };
            let Some(out) = change(&mut p)? else {
                return Ok(None);
            };
            c.execute(
                "UPDATE projects SET name = ?2, repos = ?3, default_machine = ?4, provider = ?5, size = ?6, settings = ?7, path = ?8, rules = ?9, env = ?10, allow_main = ?11, trusted = ?12, kind = ?13, tools = ?14, packages = ?15, script = ?16 WHERE id = ?1",
                params![
                    p.id.to_string(),
                    p.name,
                    json(&p.repos),
                    p.default_machine.map(|m| m.to_string()),
                    p.provider,
                    p.size,
                    json(&p.settings),
                    p.path,
                    p.rules,
                    json(&p.env),
                    p.allow_main,
                    p.trusted,
                    p.kind,
                    json(&p.tools),
                    json(&p.packages),
                    p.script
                ],
            )?;
            anyhow::Ok(Some((p, out)))
        })
        .await
    }

    pub async fn project_by_name(&self, name: &str) -> Result<Option<Project>> {
        let name = name.to_string();
        self.read(move |c| {
            c.query_row(
                &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE name = ?1"),
                [name],
                row_project,
            )
            .optional()
        })
        .await
    }

    pub async fn project_of_computer(&self, machine: MachineId) -> Result<Option<Project>> {
        self.read(move |c| {
            c.query_row(
                &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE computer = ?1"),
                [machine.to_string()],
                row_project,
            )
            .optional()
        })
        .await
    }

    pub async fn delete_project(&self, id: ProjectId) -> Result<()> {
        self.write(move |c| {
            c.execute("DELETE FROM projects WHERE id = ?1", [id.to_string()])
                .map(|_| ())
        })
        .await
    }

    pub async fn machines(&self) -> Result<Vec<Machine>> {
        self.read(|c| select_machines(c, "status != 'destroyed'"))
            .await
    }

    pub async fn machine(&self, id: MachineId) -> Result<Option<Machine>> {
        let sql = format!("{MACHINE_SELECT} WHERE id = ?1");
        self.read(move |c| c.query_row(&sql, [id.to_string()], row_machine).optional())
            .await
    }

    pub async fn machine_provider_ref(&self, id: MachineId) -> Result<Option<String>> {
        self.read(move |c| {
            c.query_row(
                "SELECT provider_ref FROM machines WHERE id = ?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map(|o| o.flatten())
        })
        .await
    }

    pub async fn insert_machine(&self, m: NewMachine) -> Result<Machine> {
        let id = new_id();
        let now = now_ms();
        self.write(move |c| {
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
        }).await?;
        Ok(self.machine(id).await?.expect("just inserted"))
    }

    pub async fn machine_by_token(&self, token_hash: &str) -> Result<Option<MachineAuth>> {
        let token_hash = token_hash.to_string();
        self.read(move |c| {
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
        .await
    }

    pub async fn machine_auth(&self, id: MachineId) -> Result<Option<(MachineStatus, String)>> {
        self.read(move |c| {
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
        .await
    }

    pub async fn move_machine(&self, id: MachineId, to: MachineStatus) -> Result<bool> {
        let from = machine_states_before(to)
            .iter()
            .map(|s| format!("'{}'", s.as_str()))
            .collect::<Vec<_>>()
            .join(", ");
        let starting = if to == MachineStatus::Connected {
            ", starting_since = NULL"
        } else {
            ""
        };
        self.write(move |c| {
            c.execute(
                &format!(
                    "UPDATE machines SET status = ?2, last_seen = ?3{starting} WHERE id = ?1 AND status IN ({from})"
                ),
                params![id.to_string(), to.as_str(), now_ms()],
            )
            .map(|n| n == 1)
        }).await
    }

    pub async fn set_machine_info(&self, id: MachineId, info: &MachineInfo) -> Result<()> {
        let info = info.clone();
        self.write(move |c| {
            c.execute(
                "UPDATE machines SET info = ?2 WHERE id = ?1",
                params![id.to_string(), json(&info)],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn change_machine_info(
        &self,
        id: MachineId,
        change: impl FnOnce(&mut MachineInfo) + Send + 'static,
    ) -> Result<bool> {
        self.write(move |c| -> rusqlite::Result<_> {
            let Some(Some(raw)) = c
                .query_row(
                    "SELECT info FROM machines WHERE id = ?1",
                    [id.to_string()],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()?
            else {
                return Ok(false);
            };
            let Ok(mut info) = serde_json::from_str::<MachineInfo>(&raw) else {
                return Ok(false);
            };
            change(&mut info);
            c.execute(
                "UPDATE machines SET info = ?2 WHERE id = ?1",
                params![id.to_string(), json(&info)],
            )?;
            Ok(true)
        })
        .await
    }

    pub async fn set_machine_kind_size(&self, id: MachineId, kind: &str, size: &str) -> Result<()> {
        let kind = kind.to_string();
        let size = size.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE machines SET kind = ?2, size = ?3 WHERE id = ?1",
                params![id.to_string(), kind, size],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn set_machine_name(&self, id: MachineId, name: &str) -> Result<()> {
        let name = name.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE machines SET name = ?2 WHERE id = ?1",
                params![id.to_string(), name],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn set_machine_token(&self, id: MachineId, token_hash: &str) -> Result<()> {
        let token_hash = token_hash.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE machines SET token_hash = ?2 WHERE id = ?1",
                params![id.to_string(), token_hash],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn machine_sleep_ref(&self, id: MachineId) -> Result<Option<String>> {
        self.read(move |c| {
            c.query_row(
                "SELECT sleep_ref FROM machines WHERE id = ?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map(Option::flatten)
        })
        .await
    }

    pub async fn set_machine_sleep_ref(&self, id: MachineId, r: Option<&str>) -> Result<()> {
        let r = r.map(str::to_string);
        self.write(move |c| {
            c.execute(
                "UPDATE machines SET sleep_ref = ?2 WHERE id = ?1",
                params![id.to_string(), r],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn set_machine_provider_ref(&self, id: MachineId, r: &str) -> Result<()> {
        let r = r.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE machines SET provider_ref = ?2 WHERE id = ?1",
                params![id.to_string(), r],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn set_machine_starting(&self, id: MachineId, at: i64) -> Result<()> {
        self.write(move |c| {
            c.execute(
                "UPDATE machines SET starting_since = ?2 WHERE id = ?1",
                params![id.to_string(), at],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn set_machine_awake(&self, id: MachineId, at: Option<i64>) -> Result<()> {
        self.write(move |c| {
            c.execute(
                "UPDATE machines SET awake_since = ?2 WHERE id = ?1",
                params![id.to_string(), at],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn machine_since(&self, id: MachineId) -> Result<MachineSince> {
        self.read(move |c| {
            c.query_row(
                "SELECT starting_since, awake_since FROM machines WHERE id = ?1",
                [id.to_string()],
                |r| {
                    Ok(MachineSince {
                        starting: r.get(0)?,
                        awake: r.get(1)?,
                    })
                },
            )
            .optional()
            .map(Option::unwrap_or_default)
        })
        .await
    }

    pub async fn set_machine_fresh(
        &self,
        id: MachineId,
        thread: ThreadId,
        expires_at: i64,
    ) -> Result<()> {
        self.write(move |c| {
            c.execute(
                "UPDATE machines SET fresh_for = ?2, expires_at = ?3 WHERE id = ?1",
                params![id.to_string(), thread.to_string(), expires_at],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn machine_fresh_for(&self, id: MachineId) -> Result<Option<(ThreadId, i64)>> {
        self.read(move |c| {
            c.query_row(
                "SELECT fresh_for, expires_at FROM machines WHERE id = ?1 AND fresh_for IS NOT NULL",
                [id.to_string()],
                |r| Ok((uuid(r.get(0)?), r.get(1)?)),
            )
            .optional()
        }).await
    }

    pub async fn set_machine_prefs(
        &self,
        id: MachineId,
        use_hub_logins: Option<bool>,
        apply_setup: Option<bool>,
    ) -> Result<bool> {
        self.write(move |c| -> rusqlite::Result<_> {
            let Some(was) = c
                .query_row(
                    "SELECT apply_setup FROM machines WHERE id = ?1",
                    [id.to_string()],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?
            else {
                return Ok(false);
            };
            c.execute(
                "UPDATE machines SET use_hub_logins = COALESCE(?2, use_hub_logins), apply_setup = COALESCE(?3, apply_setup) WHERE id = ?1",
                params![id.to_string(), use_hub_logins, apply_setup],
            )?;
            Ok(apply_setup.is_some_and(|v| v != was))
        })
        .await
    }

    pub async fn retire_machine(&self, id: MachineId, token_hash: &str) -> Result<()> {
        let token_hash = token_hash.to_string();
        self.write(move |c| {
            c.execute(
                "UPDATE machines SET status = ?2, last_seen = ?3, token_hash = ?4, provider_ref = NULL, sleep_ref = NULL, awake_since = NULL, starting_since = NULL, fresh_for = NULL, expires_at = NULL WHERE id = ?1",
                params![
                    id.to_string(),
                    MachineStatus::Destroyed.as_str(),
                    now_ms(),
                    token_hash
                ],
            )
            .map(|_| ())
        }).await
    }

    pub async fn threads(&self) -> Result<Vec<Thread>> {
        self.read(select_threads).await
    }

    pub async fn thread(&self, id: ThreadId) -> Result<Option<Thread>> {
        self.read(move |c| {
            c.query_row(
                &format!("{THREAD_SELECT} WHERE id = ?1"),
                [id.to_string()],
                row_thread,
            )
            .optional()
        })
        .await
    }

    pub async fn threads_on_machine(&self, machine: MachineId) -> Result<Vec<Thread>> {
        self.read(move |c| {
            let mut st = c.prepare(&format!("{THREAD_SELECT} WHERE machine = ?1"))?;
            st.query_map([machine.to_string()], row_thread)?.collect()
        })
        .await
    }

    pub async fn threads_in_project(&self, project: ProjectId) -> Result<Vec<Thread>> {
        self.read(move |c| {
            let mut st = c.prepare(&format!("{THREAD_SELECT} WHERE project = ?1"))?;
            st.query_map([project.to_string()], row_thread)?.collect()
        })
        .await
    }

    pub async fn insert_thread(&self, t: &Thread) -> Result<()> {
        let t = t.clone();
        let agent = t.agent;
        let added = self.write(move |c| {
            c.execute(
                "INSERT INTO threads(id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, created_at, updated_at, started_by, nested, worktree, branch, settled_at) SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17 WHERE ?6 IS NULL OR NOT EXISTS (SELECT 1 FROM threads WHERE agent = ?4 AND session_id = ?6)",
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
                ],
            )
        }).await?;
        if added == 0 {
            anyhow::bail!(
                "another thread already carries on this {} session",
                agent.name()
            );
        }
        Ok(())
    }

    pub async fn set_started_by(&self, thread: ThreadId, parent: ThreadId) -> Result<()> {
        self.write(move |c| {
            c.execute(
                "UPDATE threads SET started_by = ?2 WHERE id = ?1",
                params![thread.to_string(), parent.to_string()],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn follower(&self, thread: ThreadId) -> Result<Option<ThreadId>> {
        self.read(move |c| {
            c.query_row(
                "SELECT follower FROM threads WHERE id = ?1",
                [thread.to_string()],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .map(|o| opt_uuid(o.flatten()))
        })
        .await
    }

    pub async fn set_follower(&self, thread: ThreadId, follower: Option<ThreadId>) -> Result<()> {
        self.write(move |c| {
            c.execute(
                "UPDATE threads SET follower = ?2 WHERE id = ?1",
                params![thread.to_string(), follower.map(|f| f.to_string())],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn unfollow(&self, thread: ThreadId, follower: ThreadId) -> Result<bool> {
        self.write(move |c| {
            c.execute(
                "UPDATE threads SET follower = NULL WHERE id = ?1 AND follower = ?2",
                params![thread.to_string(), follower.to_string()],
            )
            .map(|n| n > 0)
        })
        .await
    }

    pub async fn follow(&self, thread: ThreadId, follower: ThreadId) -> Result<bool> {
        self.write(move |c| -> rusqlite::Result<_> {
            let looped: bool = c.query_row(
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
            c.execute(
                "UPDATE threads SET follower = ?2 WHERE id = ?1",
                params![thread.to_string(), follower.to_string()],
            )?;
            Ok(true)
        })
        .await
    }

    pub async fn modify_thread(
        &self,
        id: ThreadId,
        change: impl FnOnce(&mut Thread) -> bool + Send + 'static,
    ) -> Result<Option<Thread>> {
        Ok(self
            .change_thread(id, move |t| change(t).then_some(()))
            .await?
            .map(|(t, ())| t))
    }

    pub async fn change_thread<T: Send + 'static>(
        &self,
        id: ThreadId,
        change: impl FnOnce(&mut Thread) -> Option<T> + Send + 'static,
    ) -> Result<Option<(Thread, T)>> {
        self.write(move |c| changed_thread(c, id, change)).await
    }

    pub async fn rehome_thread<T: Send + 'static>(
        &self,
        id: ThreadId,
        change: impl FnOnce(&mut Thread) -> Option<T> + Send + 'static,
    ) -> Result<Option<(Thread, T)>> {
        self.write(move |c| -> rusqlite::Result<_> {
            let changed = changed_thread(c, id, change)?;
            if changed.is_some() {
                c.execute(
                    "UPDATE threads SET runner_seq = 0 WHERE id = ?1",
                    [id.to_string()],
                )?;
            }
            Ok(changed)
        })
        .await
    }

    pub async fn runner_seq(&self, thread: ThreadId) -> Result<i64> {
        self.read(move |c| {
            c.query_row(
                "SELECT runner_seq FROM threads WHERE id = ?1",
                [thread.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map(|o| o.unwrap_or(0))
        })
        .await
    }

    pub async fn append_event(
        &self,
        thread: ThreadId,
        runner_seq: Option<i64>,
        ts: i64,
        event: &Event,
    ) -> Result<Option<StoredEvent>> {
        let mut event = event.clone();
        self.write(move |tx| {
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
        let kind = serde_json::to_value(&event)?
            .get("kind")
            .and_then(|k| k.as_str())
            .unwrap_or("")
            .to_string();
        tx.execute(
            "INSERT INTO events(thread, seq, ts, kind, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![thread.to_string(), seq, ts, kind, json(&event)],
        )?;
        link_blobs(tx, thread, seq, &event)?;
        let agent = AgentKind::parse(&agent).unwrap_or(AgentKind::Claude);
        hold_images(tx, thread, agent, &event)?;
        tx.execute(
            "UPDATE threads SET last_seq = ?2, runner_seq = COALESCE(?3, runner_seq), updated_at = ?4 WHERE id = ?1",
            params![thread.to_string(), seq, runner_seq, now_ms()],
        )?;
        record_usage(tx, thread, seq, ts, &event);
        event.explain(agent);
        anyhow::Ok(Some(StoredEvent { seq, ts, event }))
        })
        .await
    }

    pub async fn insert_imported_events(
        &self,
        thread: ThreadId,
        events: Vec<StoredEvent>,
    ) -> Result<Vec<StoredEvent>> {
        self.write(move |tx| {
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
            if tx.execute(
                "INSERT OR IGNORE INTO events(thread, seq, ts, kind, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![thread.to_string(), e.seq, e.ts, kind, json(&e.event)],
            )? == 1
            {
                link_blobs(tx, thread, e.seq, &e.event)?;
            }
            record_usage(tx, thread, e.seq, e.ts, &e.event);
            max = e.seq;
            fresh.push(e.clone());
        }
        if max > last {
            tx.execute(
                "UPDATE threads SET last_seq = ?2 WHERE id = ?1",
                params![thread.to_string(), max],
            )?;
        }
        anyhow::Ok(fresh)
        })
        .await
    }

    pub async fn delete_events_after(&self, thread: ThreadId, seq: i64) -> Result<()> {
        self.write(move |c| {
            c.execute(
                "DELETE FROM events WHERE thread = ?1 AND seq > ?2",
                params![thread.to_string(), seq],
            )?;
            c.execute(
                "UPDATE threads SET last_seq = MIN(last_seq, ?2), last_reply_seq = MIN(last_reply_seq, ?2), seen_seq = MIN(seen_seq, ?2) WHERE id = ?1",
                params![thread.to_string(), seq],
            )
            .map(|_| ())
        }).await
    }

    pub async fn note_reply(&self, thread: ThreadId, seq: i64) -> Result<()> {
        self.write(move |c| {
            c.execute(
                "UPDATE threads SET last_reply_seq = MAX(last_reply_seq, ?2) WHERE id = ?1",
                params![thread.to_string(), seq],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn mark_seen(&self, thread: ThreadId, seq: i64) -> Result<bool> {
        self.write(move |c| {
            c.execute(
                "UPDATE threads SET seen_seq = MIN(?2, last_seq) WHERE id = ?1 AND seen_seq < MIN(?2, last_seq)",
                params![thread.to_string(), seq],
            )
            .map(|n| n > 0)
        }).await
    }

    pub async fn mark_unread(&self, thread: ThreadId) -> Result<bool> {
        self.write(move |c| {
            c.execute(
                "UPDATE threads SET seen_seq = last_reply_seq - 1 WHERE id = ?1 AND last_reply_seq > 0 AND seen_seq >= last_reply_seq",
                [thread.to_string()],
            )
            .map(|n| n > 0)
        }).await
    }

    pub async fn held_images(&self, thread: ThreadId) -> Result<images::HeldImages> {
        self.read(move |c| held_images_of(c, thread)).await
    }

    pub async fn recount_held_images(&self, thread: ThreadId) -> Result<()> {
        self.write(move |tx| recount_held_images(tx, thread)).await
    }

    pub async fn recount_uncounted(&self) -> Result<()> {
        let uncounted: Vec<ThreadId> = self
            .read(|c| {
                c.prepare(
                    "SELECT id FROM threads WHERE id NOT IN (SELECT thread FROM held_images)
                     AND id NOT IN (SELECT thread FROM moving)",
                )?
                .query_map([], |r| Ok(uuid(r.get(0)?)))?
                .collect()
            })
            .await?;
        for thread in uncounted {
            self.recount_held_images(thread).await?;
        }
        Ok(())
    }

    pub async fn next_image_event(
        &self,
        thread: ThreadId,
        after: i64,
    ) -> Result<Option<(i64, String)>> {
        self.read(move |c| {
            c.query_row(
                "SELECT seq, data FROM events WHERE thread = ?1 AND seq > ?2 AND data LIKE '%\"type\":\"image\"%' ORDER BY seq LIMIT 1",
                params![thread.to_string(), after],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
        })
        .await
    }

    pub async fn shrink(&self, connected: Vec<MachineId>) -> Result<Shrink> {
        let checkpoints = self.pool.checkpoints;
        let connected = serde_json::to_string(&connected)?;
        self.pool
            .on_writer(move |conn| shrink(conn, checkpoints, &connected))
            .await
    }

    pub async fn replace_event(
        &self,
        thread: ThreadId,
        seq: i64,
        was: String,
        event: &Event,
    ) -> Result<bool> {
        let event = event.clone();
        self.write(move |tx| {
            let changed = tx.execute(
                "UPDATE events SET data = ?4 WHERE thread = ?1 AND seq = ?2 AND data = ?3",
                params![thread.to_string(), seq, was, json(&event)],
            )? == 1;
            if changed {
                link_blobs(tx, thread, seq, &event)?;
            }
            Ok::<_, rusqlite::Error>(changed)
        })
        .await
    }

    pub async fn copy_events(&self, from: ThreadId, to: ThreadId, up_to: i64) -> Result<i64> {
        self.write(move |c| -> rusqlite::Result<_> {
            c.execute(
                "INSERT INTO events(thread, seq, ts, kind, data) SELECT ?2, seq, ts, kind, data FROM events WHERE thread = ?1 AND seq <= ?3",
                params![from.to_string(), to.to_string(), up_to],
            )?;
            c.execute(
                "INSERT INTO event_blobs(thread, seq, blob) SELECT ?2, seq, blob FROM event_blobs WHERE thread = ?1 AND seq <= ?3",
                params![from.to_string(), to.to_string(), up_to],
            )?;
            recount_held_images(c, to)?;
            let n: i64 = c.query_row("SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread = ?1", [to.to_string()], |r| r.get(0))?;
            c.execute("UPDATE threads SET last_seq = ?2 WHERE id = ?1", params![to.to_string(), n])?;
            Ok(n)
        }).await
    }

    pub async fn delete_thread(&self, thread: ThreadId) -> Result<()> {
        self.write(move |c| {
            c.execute("DELETE FROM threads WHERE id = ?1", [thread.to_string()])
                .map(|_| ())
        })
        .await
    }

    pub async fn events_tail(&self, thread: ThreadId, limit: i64) -> Result<Vec<StoredEvent>> {
        let last: i64 = self
            .read(move |c| {
                c.query_row(
                    "SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread = ?1",
                    [thread.to_string()],
                    |r| r.get(0),
                )
            })
            .await?;
        self.events_after(thread, (last - limit).max(0), limit)
            .await
    }

    pub async fn events_after(
        &self,
        thread: ThreadId,
        after: i64,
        limit: i64,
    ) -> Result<Vec<StoredEvent>> {
        self.stored_events(
            "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events WHERE thread = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
            (thread.to_string(), after, limit),
        )
        .await
    }

    pub async fn turn_marks(&self, thread: ThreadId) -> Result<Vec<StoredEvent>> {
        self.stored_events(
            "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind IN ('turn_started', 'turn_completed') ORDER BY seq",
            (thread.to_string(),),
        ).await
    }

    pub async fn turn_starts_before(
        &self,
        thread: ThreadId,
        before: i64,
        n: i64,
    ) -> Result<Vec<i64>> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT seq FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq < ?2 ORDER BY seq DESC LIMIT ?3",
            )?;
            st.query_map(params![thread.to_string(), before, n], |r| r.get(0))?
                .collect()
        }).await
    }

    pub async fn turns_between(&self, thread: ThreadId, from: i64, before: i64) -> Result<i64> {
        self.read(move |c| {
            c.query_row(
                "SELECT COUNT(*) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq >= ?2 AND seq < ?3",
                params![thread.to_string(), from, before],
                |r| r.get(0),
            )
        }).await
    }

    pub async fn turn_start(
        &self,
        thread: ThreadId,
        turn: &str,
        at_most: i64,
    ) -> Result<Option<i64>> {
        let turn = turn.to_string();
        self.read(move |c| {
            c.query_row(
                "SELECT seq FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq <= ?2 AND json_extract(data, '$.turn') = ?3 ORDER BY seq DESC LIMIT 1",
                params![thread.to_string(), at_most, turn],
                |r| r.get(0),
            )
            .optional()
        }).await
    }

    pub async fn event_at(&self, thread: ThreadId, seq: i64) -> Result<Option<StoredEvent>> {
        Ok(self
            .stored_events(
                "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events WHERE thread = ?1 AND seq = ?2",
                (thread.to_string(), seq),
            )
            .await?
            .pop())
    }

    pub async fn messages_between(
        &self,
        thread: ThreadId,
        after: i64,
        upto: i64,
    ) -> Result<Vec<StoredEvent>> {
        self.stored_events(
            "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind IN ('turn_started', 'item_completed') AND seq > ?2 AND seq <= ?3 AND (kind = 'turn_started' OR (json_extract(data, '$.item.type') IN ('user_message', 'agent_message') AND json_extract(data, '$.item.parent') IS NULL)) ORDER BY seq",
            (thread.to_string(), after, upto),
        ).await
    }

    pub async fn events_between(
        &self,
        thread: ThreadId,
        from: i64,
        to: i64,
    ) -> Result<Vec<StoredEvent>> {
        self.stored_events(
            "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events WHERE thread = ?1 AND seq >= ?2 AND seq < ?3 ORDER BY seq",
            (thread.to_string(), from, to),
        ).await
    }

    pub async fn last_of_kind_before(
        &self,
        thread: ThreadId,
        kind: &str,
        before: i64,
    ) -> Result<Option<StoredEvent>> {
        Ok(self
            .stored_events(
                "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = ?2 AND seq < ?3 ORDER BY seq DESC LIMIT 1",
                (thread.to_string(), kind.to_string(), before),
            ).await?
            .pop())
    }

    pub async fn compact_turn(
        &self,
        thread: ThreadId,
        command: Option<String>,
        turn: &str,
    ) -> Result<bool> {
        let turn = turn.to_string();
        self.read(move |c| {
            c.query_row(
                &format!("SELECT {COMPACT_TURN} FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND json_extract(data, '$.turn') = ?3 ORDER BY seq DESC LIMIT 1"),
                params![thread.to_string(), command, turn],
                |r| r.get(0),
            )
            .optional()
            .map(|found| found.unwrap_or(false))
        })
        .await
    }

    pub async fn turn_back(
        &self,
        thread: ThreadId,
        skip: Option<String>,
        back: i64,
    ) -> Result<(i64, Option<(StoredEvent, i64)>)> {
        self.read(move |c| {
            let id = thread.to_string();
            let count: i64 = c.query_row(
                &format!("SELECT COUNT(*) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND NOT {COMPACT_TURN}"),
                params![id, skip],
                |r| r.get(0),
            )?;
            let start = c.query_row(
                &format!("SELECT seq, ts, data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND NOT {COMPACT_TURN} ORDER BY seq DESC LIMIT 1 OFFSET ?3"),
                params![id, skip, back - 1],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)),
            ).optional()?;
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
            Ok::<_, rusqlite::Error>((count, Some((StoredEvent { seq, ts, event }, end.unwrap_or(i64::MAX)))))
        })
        .await
    }

    pub async fn steps_between(&self, thread: ThreadId, after: i64, before: i64) -> Result<i64> {
        self.read(move |c| {
            c.query_row(
                "SELECT COUNT(*) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'item_completed' AND seq > ?2 AND seq < ?3 AND json_extract(data, '$.item.parent') IS NULL AND json_extract(data, '$.item.type') IN ('agent_message', 'tool_call')",
                params![thread.to_string(), after, before],
                |r| r.get(0),
            )
        }).await
    }

    pub async fn step_page(
        &self,
        thread: ThreadId,
        after: i64,
        before: i64,
        skip: i64,
        take: i64,
    ) -> Result<Vec<StoredEvent>> {
        self.stored_events(
            "SELECT seq, ts, json_remove(data, '$.item.output', '$.item.subagent'), (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'item_completed' AND seq > ?2 AND seq < ?3 AND json_extract(data, '$.item.parent') IS NULL AND json_extract(data, '$.item.type') IN ('agent_message', 'tool_call') ORDER BY seq LIMIT ?5 OFFSET ?4",
            (thread.to_string(), after, before, skip, take),
        ).await
    }

    pub async fn last_message_between(
        &self,
        thread: ThreadId,
        after: i64,
        before: i64,
    ) -> Result<Option<String>> {
        self.read(move |c| {
            c.query_row(
                "SELECT json_extract(data, '$.item.text') FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'item_completed' AND seq > ?2 AND seq < ?3 AND json_extract(data, '$.item.parent') IS NULL AND json_extract(data, '$.item.type') = 'agent_message' ORDER BY seq DESC LIMIT 1",
                params![thread.to_string(), after, before],
                |r| r.get(0),
            )
            .optional()
        }).await
    }

    pub async fn turn_end(
        &self,
        thread: ThreadId,
        after: i64,
        turn: &str,
    ) -> Result<Option<StoredEvent>> {
        Ok(self
            .stored_events(
                "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_completed' AND seq > ?2 AND json_extract(data, '$.turn') = ?3 ORDER BY seq LIMIT 1",
                (thread.to_string(), after, turn.to_string()),
            )
            .await?
            .pop())
    }

    pub async fn last_turns_started(&self, thread: ThreadId, n: i64) -> Result<Vec<StoredEvent>> {
        self.stored_events(
            "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' ORDER BY seq DESC LIMIT ?2",
            (thread.to_string(), n),
        ).await
    }

    pub async fn open_requests(&self, thread: ThreadId) -> Result<Vec<StoredEvent>> {
        self.stored_events(
            "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'request' AND json_extract(data, '$.id') NOT IN (SELECT json_extract(data, '$.id') FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'request_resolved' AND json_extract(data, '$.id') IS NOT NULL) ORDER BY seq",
            (thread.to_string(),),
        ).await
    }

    pub async fn request_resolution(
        &self,
        thread: ThreadId,
        id: &str,
    ) -> Result<Option<RequestResponse>> {
        let found = self.stored_events(
            "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'request_resolved' AND json_extract(data, '$.id') = ?2 ORDER BY seq LIMIT 1",
            (thread.to_string(), id.to_string()),
        ).await?;
        Ok(found.into_iter().find_map(|e| match e.event {
            Event::RequestResolved { response, .. } => Some(response),
            _ => None,
        }))
    }

    pub async fn open_turn(&self, thread: ThreadId) -> Result<Option<String>> {
        let Some(Event::TurnStarted { turn, .. }) = self
            .last_turns_started(thread, 1)
            .await?
            .pop()
            .map(|e| e.event)
        else {
            return Ok(None);
        };
        let ended = self.stored_events(
            "SELECT seq, ts, data, (SELECT agent FROM threads WHERE id = ?1) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_completed' AND seq > (SELECT MAX(seq) FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started') ORDER BY seq",
            (thread.to_string(),),
        ).await?;
        Ok((!ended
            .iter()
            .any(|e| matches!(&e.event, Event::TurnCompleted { turn: t, .. } if *t == turn)))
        .then_some(turn))
    }

    pub async fn note_resume(&self, agent: AgentKind, thread: ThreadId, at: i64) -> Result<()> {
        self.write(move |c| crate::limit_history::resumed(c, agent, thread, at))
            .await
    }

    pub async fn prices_due(&self, now: i64) -> Result<bool> {
        self.read(move |c| crate::model_prices::due(c, now)).await
    }

    pub async fn save_prices(
        &self,
        listed: Vec<crate::model_prices::Listed>,
        now: i64,
    ) -> Result<()> {
        self.write(move |c| crate::model_prices::save(c, &listed, now))
            .await
    }

    pub async fn usage_report(
        &self,
        range: app::UsageRange,
        filter: app::UsageFilter,
        thread: Option<ThreadId>,
        zone: Option<String>,
        now: i64,
    ) -> Result<app::UsageReport> {
        self.read(move |c| {
            crate::usage_stats::report(
                c,
                crate::usage_stats::Ask {
                    range,
                    filter: &filter,
                    thread,
                    zone: zone.as_deref(),
                    now,
                },
            )
        })
        .await
    }

    pub async fn last_outcome(&self, thread: ThreadId) -> Result<Option<TurnOutcome>> {
        Ok(
            match self
                .last_of_kind_before(thread, "turn_completed", i64::MAX)
                .await?
                .map(|e| e.event)
            {
                Some(Event::TurnCompleted { outcome, .. }) => Some(outcome),
                _ => None,
            },
        )
    }

    async fn stored_events(
        &self,
        sql: &'static str,
        p: impl rusqlite::Params + Send + 'static,
    ) -> Result<Vec<StoredEvent>> {
        self.read(move |c| {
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
            .map(|row| {
                row.map(|(seq, ts, data, agent)| {
                    let mut event = serde_json::from_str(&data).unwrap_or(Event::Notice {
                        level: NoticeLevel::Warning,
                        text: "unreadable event".into(),
                    });
                    event.explain(agent.unwrap_or(AgentKind::Claude));
                    StoredEvent { seq, ts, event }
                })
            })
            .collect()
        })
        .await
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

const PROJECT_COLUMNS: &str = "id, name, repos, default_machine, provider, size, settings, created_at, path, rules, env, allow_main, trusted, kind, tools, packages, script, computer";

const THREAD_SELECT: &str = "SELECT id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, created_at, updated_at, pinned_at, settled_at, hidden_at, started_by, last_reply_seq, seen_seq, nested, worktree, branch FROM threads";
const MACHINE_SELECT: &str = "SELECT id, name, provider, status, project, size, info, created_at, last_seen, kind, fresh_for IS NOT NULL, expires_at, use_hub_logins, apply_setup FROM machines";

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
        rules: r.get(9)?,
        tools: parse(r.get(14)?),
        packages: parse(r.get(15)?),
        script: r.get(16)?,
        computer: opt_uuid(r.get(17)?),
        env: parse(r.get(10)?),
        allow_main: r.get(11)?,
        trusted: r.get(12)?,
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
        ephemeral: r.get(10)?,
        expires_at: r.get(11)?,
        use_hub_logins: r.get(12)?,
        apply_setup: r.get(13)?,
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
        nested: r.get(18)?,
        worktree: match (r.get(19)?, r.get(20)?) {
            (Some(path), Some(branch)) => Some(Worktree { path, branch }),
            _ => None,
        },
    })
}

fn select_all<T>(
    c: &Connection,
    sql: &str,
    row: fn(&rusqlite::Row) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    c.prepare_cached(sql)?.query_map([], row)?.collect()
}

pub(crate) fn select_projects(c: &Connection) -> rusqlite::Result<Vec<Project>> {
    let sql = format!("SELECT {PROJECT_COLUMNS} FROM projects ORDER BY name");
    select_all(c, &sql, row_project)
}

pub(crate) fn select_machines(c: &Connection, filter: &str) -> rusqlite::Result<Vec<Machine>> {
    let sql = format!("{MACHINE_SELECT} WHERE {filter} ORDER BY created_at");
    select_all(c, &sql, row_machine)
}

pub(crate) fn select_threads(c: &Connection) -> rusqlite::Result<Vec<Thread>> {
    let sql = format!("{THREAD_SELECT} ORDER BY updated_at DESC");
    select_all(c, &sql, row_thread)
}

#[cfg(test)]
mod tests;
