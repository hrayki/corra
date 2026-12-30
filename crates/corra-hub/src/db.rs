use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context, Result};
use corra_core::changes::{self, ChangeKind};
use corra_core::clock::{Clock, Hlc};
use corra_core::{json, opt_uuid, parse, uuid};
use corra_host::Host;
use corra_proto::app::{
    AutoCompact, HubSettings, SettingChange, SharedAgentSettings, SkillInfo, SpeechModel,
};
use corra_proto::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};

use crate::held_images::{count_held_images, held_images_of, hold_images, recount_held_images};
pub use crate::schema::{NewerDatabase, SCHEMA_VERSION, is_newer_database, schema_of};
use crate::search::index;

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

pub struct StoredSkillContent {
    pub path: String,
    pub executable: bool,
    pub data: Vec<u8>,
}

#[derive(Clone)]
pub struct Db {
    pool: Arc<Pool>,
    settings: Arc<RwLock<HubSettings>>,
    clock: Clock,
    usage_cache: Arc<Mutex<crate::usage_stats::Cache>>,
    behind: Arc<tokio::sync::Notify>,
}

fn read_settings(c: &Connection) -> Result<HubSettings> {
    let skills = skill_list(c)?;
    Ok(c.query_row(
        "SELECT retention_days, auto_settle_days, auto_resume, compact_idle, compact_over, auto_compact_window, notify_needs, notify_done, notify_failed, agent_rules, git_name, git_email, agent_memory, ai_attribution, agent_telemetry, phone, phone_size, idle_minutes, max_temporary_machines_per_project, max_temporary_machines_total, speech_model, speech_language, max_rented_servers, max_rental_cost FROM settings WHERE id = 1",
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
                phone: r.get(15)?,
                phone_size: r.get(16)?,
                idle_minutes: r.get(17)?,
                max_temporary_machines_per_project: r.get(18)?,
                max_temporary_machines_total: r.get(19)?,
                speech_model: SpeechModel::named(&r.get::<_, String>(20)?).unwrap_or_default(),
                speech_language: r.get(21)?,
                max_rented_servers: r.get(22)?,
                max_rental_cost: r.get(23)?,
            })
        },
    )?)
}

fn link_blobs(
    tx: &rusqlite::Transaction,
    thread: ThreadId,
    seq: i64,
    event: &Event,
) -> rusqlite::Result<()> {
    for (sha256, _) in event.blobs() {
        tx.execute(
            "INSERT OR IGNORE INTO event_blobs (thread, seq, blob) VALUES (?1, ?2, ?3)",
            params![thread.to_string(), seq, sha256],
        )?;
    }
    Ok(())
}

fn skill_list(c: &Connection) -> rusqlite::Result<Vec<SkillInfo>> {
    c.prepare(
        "SELECT s.skill, COUNT(*), SUM(length(s.data)), (SELECT f.data FROM skill_files f WHERE f.skill = s.skill AND f.path = 'SKILL.md' LIMIT 1) FROM skill_files s GROUP BY s.skill ORDER BY s.skill",
    )?
    .query_map([], |r| {
        let skill: Option<Vec<u8>> = r.get(3)?;
        Ok(SkillInfo {
            name: r.get(0)?,
            description: skill.as_deref().and_then(skill_description),
            files: r.get(1)?,
            bytes: r.get::<_, i64>(2)? as u64,
        })
    })?
    .collect()
}

fn skill_description(data: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(data).ok()?;
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        let Some(rest) = line.strip_prefix("description:") else {
            continue;
        };
        let value = rest.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value)
            .trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhoneHolder {
    Thread(ThreadId),
    User,
}

fn phone_thread_live(c: &Connection, thread: ThreadId) -> rusqlite::Result<bool> {
    let Some(t) = corra_core::threads::thread(c, thread)? else {
        return Ok(false);
    };
    Ok(t.hidden_at.is_none()
        && (matches!(
            t.status,
            ThreadStatus::Running | ThreadStatus::Starting | ThreadStatus::Waiting
        ) || corra_core::events::open_turn(c, thread)?.is_some()))
}

pub struct NewMachine {
    pub name: String,
    pub provider: String,
    pub project: Option<ProjectId>,
    pub size: String,
    pub disk_gb: Option<u32>,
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
const WAL_LIMIT: i64 = 16 << 20;

struct Pool {
    path: std::path::PathBuf,
    checkpoints: Checkpoints,
    host: Host,
    writer: Arc<tokio::sync::Mutex<Connection>>,
    reading: Arc<tokio::sync::Semaphore>,
    readers: Mutex<Vec<Connection>>,
}

fn connect(
    path: &Path,
    flags: OpenFlags,
    checkpoints: Checkpoints,
    host: Host,
) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, flags)
        .with_context(|| format!("opening {}", path.display()))?;
    conn.busy_timeout(WAIT)?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "cache_size", -((host.page_cache() >> 10) as i64))?;
    conn.pragma_update(None, "journal_size_limit", WAL_LIMIT)?;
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

impl Pool {
    fn new(path: &Path, checkpoints: Checkpoints, host: Host, writer: Connection) -> Self {
        Pool {
            path: path.to_path_buf(),
            checkpoints,
            host,
            writer: Arc::new(tokio::sync::Mutex::new(writer)),
            reading: Arc::new(tokio::sync::Semaphore::new(host.readers())),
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
                let existing = OpenFlags::default() - OpenFlags::SQLITE_OPEN_CREATE;
                let c = connect(&self.path, existing, self.checkpoints, self.host)?;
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

fn bring_forward(conn: &mut Connection, mut stepped: impl FnMut()) -> Result<()> {
    conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    crate::schema::migrate(conn, &mut stepped)?;
    if let Err(e) = crate::model_prices::estimate_unpriced(conn) {
        tracing::warn!("couldn't estimate the cost of turns that have no price yet: {e:#}");
    }
    if let Err(e) = crate::model_prices::reprice_opencode(conn) {
        tracing::warn!("couldn't reprice OpenCode turns kept at a wrong cost: {e:#}");
    }
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

impl Db {
    pub fn open(path: &Path, checkpoints: Checkpoints, stepped: impl FnMut()) -> Result<Self> {
        let host = Host::read();
        if let Err(e) = corra_host::private::database(path) {
            tracing::warn!(
                "couldn't keep {} from other users of this computer: {e}",
                path.display()
            );
        }
        let mut conn = connect(path, OpenFlags::default(), checkpoints, host)?;
        bring_forward(&mut conn, stepped)?;
        let settings = read_settings(&conn)?;
        Ok(Db {
            pool: Arc::new(Pool::new(path, checkpoints, host, conn)),
            settings: Arc::new(RwLock::new(settings)),
            clock: Clock::new("hub"),
            usage_cache: Arc::new(Mutex::new(crate::usage_stats::Cache::default())),
            behind: Arc::default(),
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
                "UPDATE settings SET retention_days = ?1, auto_settle_days = ?2, auto_resume = ?3, compact_idle = ?4, compact_over = ?5, auto_compact_window = ?6, notify_needs = ?7, notify_done = ?8, notify_failed = ?9, agent_rules = ?10, git_name = ?11, git_email = ?12, agent_memory = ?13, ai_attribution = ?14, agent_telemetry = ?15, phone = ?16, phone_size = ?17, idle_minutes = ?18, max_temporary_machines_per_project = ?19, max_temporary_machines_total = ?20, speech_model = ?21, speech_language = ?22, max_rented_servers = ?23, max_rental_cost = ?24 WHERE id = 1",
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
                    next.agents.telemetry,
                    next.phone,
                    next.phone_size,
                    next.idle_minutes,
                    next.max_temporary_machines_per_project,
                    next.max_temporary_machines_total,
                    next.speech_model.as_str(),
                    next.speech_language,
                    next.max_rented_servers,
                    next.max_rental_cost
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

    pub async fn skill_file_contents(&self, skill: &str) -> Result<Vec<StoredSkillContent>> {
        let skill = skill.to_string();
        self.read(move |c| {
            c.prepare(
                "SELECT path, executable, data FROM skill_files WHERE skill = ?1 ORDER BY path",
            )?
            .query_map([skill], |r| {
                Ok(StoredSkillContent {
                    path: r.get(0)?,
                    executable: r.get(1)?,
                    data: r.get(2)?,
                })
            })?
            .collect()
        })
        .await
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
        self.read(move |c| project_by_id(c, id)).await
    }

    pub async fn insert_project(&self, p: &Project) -> Result<()> {
        let p = p.clone();
        let id = p.id;
        self.write(move |c| -> rusqlite::Result<()> {
            c.execute(
                &format!("INSERT INTO projects({PROJECT_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)"),
                params![
                    p.id.to_string(),
                    p.name,
                    p.icon,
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
                    p.script,
                    p.computer.map(|m| m.to_string()),
                    p.disk_gb,
                    p.size_chosen,
                    !p.script_by.is_user()
                ],
            )?;
            changes::note(c, ChangeKind::Project, id)?;
            Ok(())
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
                    &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1 AND deleted_at IS NULL"),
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
            save_project(c, &p)?;
            anyhow::Ok(Some((p, out)))
        })
        .await
    }

    pub async fn project_by_name(&self, name: &str) -> Result<Option<Project>> {
        let name = name.to_string();
        self.read(move |c| {
            c.query_row(
                &format!(
                    "SELECT {PROJECT_COLUMNS} FROM projects WHERE name = ?1 AND deleted_at IS NULL"
                ),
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
                &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE computer = ?1 AND deleted_at IS NULL"),
                [machine.to_string()],
                row_project,
            )
            .optional()
        })
        .await
    }

    pub async fn delete_project(&self, id: ProjectId) -> Result<Option<DeletedProject>> {
        let now = now_ms();
        self.write(move |c| -> rusqlite::Result<_> {
            let id = id.to_string();
            c.execute(
                "UPDATE projects SET deleted_at = ?2, repos = '[]', default_machine = NULL, settings = '{}',
                        path = NULL, rules = '', env = '[]', script = '', script_by_agent = 0, allow_main = 0,
                        trusted = 0, computer = NULL
                  WHERE id = ?1",
                params![id, now],
            )?;
            c.execute("DELETE FROM setups WHERE project = ?1", [&id])?;
            c.execute("DELETE FROM access_refusals WHERE project = ?1", [&id])?;
            forget_empty_projects(c)?;
            changes::note(c, ChangeKind::Project, &id)?;
            c.query_row(
                "SELECT id, name, icon FROM projects WHERE id = ?1",
                [&id],
                row_deleted_project,
            )
            .optional()
        })
        .await
    }

    pub async fn deleted_projects(&self) -> Result<Vec<DeletedProject>> {
        self.read(|c| -> rusqlite::Result<_> {
            c.prepare(
                "SELECT id, name, icon FROM projects WHERE deleted_at IS NOT NULL ORDER BY name",
            )?
            .query_map([], row_deleted_project)?
            .collect()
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
        self.write(move |c| -> rusqlite::Result<bool> {
            let at = now_ms();
            let n = c.execute(
                &format!(
                    "UPDATE machines SET status = ?2, last_seen = ?3{starting} WHERE id = ?1 AND status IN ({from})"
                ),
                params![id.to_string(), to.as_str(), at],
            )?;
            if n == 1 {
                match to {
                    MachineStatus::Asleep => crate::machine_usage::begin_asleep(c, id, at)?,
                    MachineStatus::Failed => crate::machine_usage::end_awake(c, id, at)?,
                    MachineStatus::Creating
                    | MachineStatus::Connected
                    | MachineStatus::Offline
                    | MachineStatus::Destroying
                    | MachineStatus::Destroyed => {}
                }
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(n == 1)
        }).await
    }

    pub async fn set_machine_info(&self, id: MachineId, info: &MachineInfo) -> Result<()> {
        let info = info.clone();
        self.write(move |c| -> rusqlite::Result<()> {
            let n = c.execute(
                "UPDATE machines SET info = ?2 WHERE id = ?1",
                params![id.to_string(), json(&info)],
            )?;
            if n > 0 {
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(())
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
            changes::note(c, ChangeKind::Machine, id)?;
            Ok(true)
        })
        .await
    }

    pub async fn phone_machine(&self) -> Result<Option<Machine>> {
        self.read(|c| {
            c.query_row(
                &format!(
                    "{MACHINE_SELECT} WHERE provider = 'agent37' AND kind = 'android' AND project IS NULL AND status NOT IN ('destroyed', 'destroying') ORDER BY created_at DESC LIMIT 1"
                ),
                [],
                row_machine,
            )
            .optional()
        })
        .await
    }

    pub async fn phone_holder(&self) -> Result<(Option<ThreadId>, bool)> {
        self.read(|c| {
            c.query_row(
                "SELECT phone_holder, phone_user FROM settings WHERE id = 1",
                [],
                |r| {
                    let holder = r.get::<_, Option<String>>(0)?.and_then(|s| s.parse().ok());
                    Ok((holder, r.get::<_, bool>(1)?))
                },
            )
            .optional()
            .map(|v| v.unwrap_or((None, false)))
        })
        .await
    }

    pub async fn claim_phone(
        &self,
        thread: ThreadId,
    ) -> Result<std::result::Result<(), PhoneHolder>> {
        self.write(
            move |c| -> rusqlite::Result<std::result::Result<(), PhoneHolder>> {
                let (holder, user): (Option<String>, bool) = c.query_row(
                    "SELECT phone_holder, phone_user FROM settings WHERE id = 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                if user {
                    return Ok(Err(PhoneHolder::User));
                }
                if let Some(h) = holder.and_then(|s| s.parse::<ThreadId>().ok())
                    && h != thread
                    && phone_thread_live(c, h)?
                {
                    return Ok(Err(PhoneHolder::Thread(h)));
                }
                c.execute(
                    "UPDATE settings SET phone_holder = ?1, phone_user = 0 WHERE id = 1",
                    [thread.to_string()],
                )?;
                Ok(Ok(()))
            },
        )
        .await
    }

    pub async fn release_stale_phone(&self, thread: ThreadId) -> Result<bool> {
        self.write(move |c| -> rusqlite::Result<bool> {
            let holder: Option<String> =
                c.query_row("SELECT phone_holder FROM settings WHERE id = 1", [], |r| {
                    r.get(0)
                })?;
            if holder.and_then(|s| s.parse::<ThreadId>().ok()) != Some(thread)
                || phone_thread_live(c, thread)?
            {
                return Ok(false);
            }
            let n = c.execute(
                "UPDATE settings SET phone_holder = NULL WHERE id = 1 AND phone_holder = ?1",
                [thread.to_string()],
            )?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn take_over_phone(&self) -> Result<()> {
        self.write(move |c| -> rusqlite::Result<()> {
            c.execute(
                "UPDATE settings SET phone_holder = NULL, phone_user = 1 WHERE id = 1",
                [],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn release_phone(&self, thread: ThreadId) -> Result<bool> {
        self.write(move |c| -> rusqlite::Result<bool> {
            let n = c.execute(
                "UPDATE settings SET phone_holder = NULL WHERE id = 1 AND phone_holder = ?1",
                [thread.to_string()],
            )?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn clear_phone_holder(&self) -> Result<()> {
        self.write(move |c| -> rusqlite::Result<()> {
            c.execute(
                "UPDATE settings SET phone_holder = NULL, phone_user = 0 WHERE id = 1",
                [],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn set_machine_kind_size(
        &self,
        id: MachineId,
        kind: &str,
        size: &str,
        disk_gb: Option<u32>,
    ) -> Result<()> {
        self.set_machine_kind_size_at(id, kind, size, disk_gb, now_ms())
            .await
    }

    pub async fn set_machine_kind_size_at(
        &self,
        id: MachineId,
        kind: &str,
        size: &str,
        disk_gb: Option<u32>,
        at: i64,
    ) -> Result<()> {
        let kind = kind.to_string();
        let size = size.to_string();
        self.write(move |c| -> rusqlite::Result<()> {
            let old: Option<(Option<String>, String, Option<u32>)> = c
                .query_row(
                    "SELECT kind, size, disk_gb FROM machines WHERE id = ?1",
                    [id.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let n = c.execute(
                "UPDATE machines SET kind = ?2, size = ?3, disk_gb = ?4 WHERE id = ?1",
                params![id.to_string(), kind, size, disk_gb],
            )?;
            if n > 0 {
                if old.as_ref().is_some_and(|(was_kind, was_size, was_disk)| {
                    was_kind.as_deref() != Some(kind.as_str())
                        || was_size != &size
                        || *was_disk != disk_gb
                }) {
                    crate::machine_usage::split_for_size_change(c, id, at)?;
                }
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(())
        })
        .await
    }

    pub async fn set_machine_name(&self, id: MachineId, name: &str) -> Result<()> {
        let name = name.to_string();
        self.write(move |c| -> rusqlite::Result<()> {
            let n = c.execute(
                "UPDATE machines SET name = ?2 WHERE id = ?1",
                params![id.to_string(), name],
            )?;
            if n > 0 {
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(())
        })
        .await
    }

    async fn machine_text_col(&self, id: MachineId, col: &'static str) -> Result<Option<String>> {
        self.read(move |c| {
            c.query_row(
                &format!("SELECT {col} FROM machines WHERE id = ?1"),
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map(Option::flatten)
        })
        .await
    }

    async fn set_machine_text_col(
        &self,
        id: MachineId,
        col: &'static str,
        val: Option<String>,
    ) -> Result<()> {
        self.write(move |c| -> rusqlite::Result<()> {
            let n = c.execute(
                &format!("UPDATE machines SET {col} = ?2 WHERE id = ?1"),
                params![id.to_string(), val],
            )?;
            if n > 0 {
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(())
        })
        .await
    }

    pub async fn machines(&self) -> Result<Vec<Machine>> {
        self.read(|c| select_machines(c, "status != 'destroyed'"))
            .await
    }

    pub async fn machine(&self, id: MachineId) -> Result<Option<Machine>> {
        self.read(move |c| machine_by_id(c, id)).await
    }

    pub async fn machine_provider_ref(&self, id: MachineId) -> Result<Option<String>> {
        self.machine_text_col(id, "provider_ref").await
    }

    pub async fn insert_machine(&self, m: NewMachine) -> Result<Machine> {
        let id = new_id();
        let now = now_ms();
        let asleep = m.status == MachineStatus::Asleep;
        self.write(move |c| -> rusqlite::Result<()> {
            c.execute(
                "INSERT INTO machines(id, name, provider, status, project, size, token_hash, provider_ref, created_at, kind, disk_gb) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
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
                    m.kind,
                    m.disk_gb
                ],
            )?;
            changes::note(c, ChangeKind::Machine, id)?;
            if asleep {
                crate::machine_usage::begin_asleep(c, id, now)?;
            }
            Ok(())
        })
        .await?;
        Ok(self.machine(id).await?.expect("just inserted"))
    }

    pub async fn pair_machine(
        &self,
        name: String,
        token_hash: String,
        computer_id: Option<String>,
        previous_token_hash: Option<String>,
    ) -> Result<(Machine, bool)> {
        self.write(move |c| {
            let reused_by = |c: &rusqlite::Transaction,
                             found: Option<String>|
             -> rusqlite::Result<Option<Machine>> {
                let Some(found) = found else { return Ok(None) };
                let id = uuid(found);
                let n = c.execute(
                    "UPDATE machines SET token_hash = ?2, status = 'offline', computer_id = COALESCE(?3, computer_id), awake_since = NULL, starting_since = NULL, fresh_for = NULL, expires_at = NULL WHERE id = ?1 AND provider = ?4 AND status NOT IN ('destroying', 'destroyed')",
                    params![id.to_string(), token_hash, computer_id, EXISTING_PROVIDER],
                )?;
                if n != 1 {
                    return Ok(None);
                }
                changes::note(c, ChangeKind::Machine, id)?;
                machine_by_id(c, id)
            };
            for (column, value) in [
                ("computer_id", computer_id.as_deref()),
                ("token_hash", previous_token_hash.as_deref()),
            ] {
                let Some(value) = value else { continue };
                let found: Option<String> = c
                    .query_row(
                        &format!(
                            "SELECT id FROM machines WHERE provider = ?2 AND {column} = ?1 \
                             AND status NOT IN ('destroying', 'destroyed') \
                             ORDER BY created_at LIMIT 1"
                        ),
                        params![value, EXISTING_PROVIDER],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(m) = reused_by(c, found)? {
                    return anyhow::Ok((m, true));
                }
            }
            let id = new_id();
            let now = now_ms();
            c.execute(
                "INSERT INTO machines(id, name, provider, status, project, size, token_hash, provider_ref, created_at, kind, computer_id) VALUES (?1, ?2, ?6, 'offline', NULL, '', ?3, NULL, ?4, NULL, ?5)",
                params![id.to_string(), name, token_hash, now, computer_id, EXISTING_PROVIDER],
            )?;
            changes::note(c, ChangeKind::Machine, id)?;
            let m = machine_by_id(c, id)?.ok_or_else(|| anyhow::anyhow!("no such machine"))?;
            anyhow::Ok((m, false))
        })
        .await
    }

    pub async fn set_machine_computer_id(
        &self,
        id: MachineId,
        computer_id: Option<&str>,
    ) -> Result<()> {
        self.set_machine_text_col(id, "computer_id", computer_id.map(str::to_string))
            .await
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

    pub async fn set_machine_token(&self, id: MachineId, token_hash: &str) -> Result<()> {
        self.set_machine_text_col(id, "token_hash", Some(token_hash.to_string()))
            .await
    }

    pub async fn keep_machine_sleep(&self, id: MachineId, r: &str) -> Result<bool> {
        let r = r.to_string();
        self.write(move |c| -> rusqlite::Result<bool> {
            let n = c.execute(
                "UPDATE machines SET sleep_ref = ?2 WHERE id = ?1 AND status NOT IN ('destroying', 'destroyed')",
                params![id.to_string(), r],
            )?;
            if n > 0 {
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(n > 0)
        })
        .await
    }

    pub async fn machine_sleep_ref(&self, id: MachineId) -> Result<Option<String>> {
        self.machine_text_col(id, "sleep_ref").await
    }

    pub async fn set_machine_sleep_ref(&self, id: MachineId, r: Option<&str>) -> Result<()> {
        self.set_machine_text_col(id, "sleep_ref", r.map(str::to_string))
            .await
    }

    pub async fn set_machine_provider_ref(&self, id: MachineId, r: &str) -> Result<()> {
        self.set_machine_text_col(id, "provider_ref", Some(r.to_string()))
            .await
    }

    pub async fn clear_machine_provider_ref(&self, id: MachineId) -> Result<()> {
        self.write(move |c| -> rusqlite::Result<()> {
            let n = c.execute(
                "UPDATE machines SET provider_ref = NULL WHERE id = ?1",
                [id.to_string()],
            )?;
            if n > 0 {
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(())
        })
        .await
    }

    pub async fn forget_machine_refs(&self, id: MachineId) -> Result<()> {
        self.write(move |c| -> rusqlite::Result<()> {
            let n = c.execute(
                "UPDATE machines SET provider_ref = NULL, sleep_ref = NULL WHERE id = ?1",
                [id.to_string()],
            )?;
            if n > 0 {
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(())
        })
        .await
    }

    pub async fn activate_machine(&self, id: MachineId, r: &str, at: i64) -> Result<bool> {
        let r = r.to_string();
        self.write(move |c| -> rusqlite::Result<bool> {
            let n = c.execute(
                "UPDATE machines SET provider_ref = ?2, awake_since = ?3 WHERE id = ?1 AND status NOT IN ('destroying', 'destroyed')",
                params![id.to_string(), r, at],
            )?;
            if n == 1 {
                crate::machine_usage::begin_awake(c, id, at)?;
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(n == 1)
        })
        .await
    }

    pub async fn set_machine_replaced(&self, id: MachineId, at: i64) -> Result<()> {
        self.write(move |c| {
            c.execute(
                "UPDATE machines SET replaced_at = ?2 WHERE id = ?1",
                params![id.to_string(), at],
            )
        })
        .await?;
        Ok(())
    }

    pub async fn machine_replaced(&self, id: MachineId) -> Result<bool> {
        self.read(move |c| {
            c.query_row(
                "SELECT replaced_at IS NOT NULL FROM machines WHERE id = ?1",
                [id.to_string()],
                |r| r.get(0),
            )
        })
        .await
    }

    pub async fn set_machine_starting(&self, id: MachineId, at: i64) -> Result<()> {
        self.write(move |c| -> rusqlite::Result<()> {
            let n = c.execute(
                "UPDATE machines SET starting_since = ?2 WHERE id = ?1",
                params![id.to_string(), at],
            )?;
            if n > 0 {
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(())
        })
        .await
    }

    pub async fn set_machine_awake(&self, id: MachineId, at: Option<i64>) -> Result<()> {
        self.write(move |c| -> rusqlite::Result<()> {
            let now = now_ms();
            let n = c.execute(
                "UPDATE machines SET awake_since = ?2 WHERE id = ?1",
                params![id.to_string(), at],
            )?;
            if n > 0 {
                match at {
                    Some(at) => crate::machine_usage::begin_awake(c, id, at)?,
                    None => crate::machine_usage::end_awake(c, id, now)?,
                }
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(())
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
        self.write(move |c| -> rusqlite::Result<()> {
            let n = c.execute(
                "UPDATE machines SET fresh_for = ?2, expires_at = ?3 WHERE id = ?1",
                params![id.to_string(), thread.to_string(), expires_at],
            )?;
            if n > 0 {
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(())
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
            let n = c.execute(
                "UPDATE machines SET use_hub_logins = COALESCE(?2, use_hub_logins), apply_setup = COALESCE(?3, apply_setup) WHERE id = ?1",
                params![id.to_string(), use_hub_logins, apply_setup],
            )?;
            if n > 0 {
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(apply_setup.is_some_and(|v| v != was))
        })
        .await
    }

    pub async fn retire_machine(&self, id: MachineId, token_hash: &str) -> Result<()> {
        let token_hash = token_hash.to_string();
        self.write(move |c| -> rusqlite::Result<()> {
            let now = now_ms();
            let n = c.execute(
                "UPDATE machines SET status = ?2, last_seen = ?3, token_hash = ?4, provider_ref = NULL, sleep_ref = NULL, awake_since = NULL, starting_since = NULL, fresh_for = NULL, expires_at = NULL WHERE id = ?1",
                params![
                    id.to_string(),
                    MachineStatus::Destroyed.as_str(),
                    now,
                    token_hash
                ],
            )?;
            if n > 0 {
                crate::machine_usage::close_all(c, id, now)?;
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(())
        }).await
    }

    pub async fn queue_sleep_cleanup(
        &self,
        provider: &str,
        sleep_ref: &str,
        since: i64,
    ) -> Result<()> {
        let (provider, sleep_ref) = (provider.to_string(), sleep_ref.to_string());
        self.write(move |c| -> rusqlite::Result<()> {
            c.execute(
                "INSERT INTO sleep_cleanup(provider, sleep_ref, since) VALUES (?1, ?2, ?3) ON CONFLICT(provider, sleep_ref) DO NOTHING",
                params![provider, sleep_ref, since],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn sleep_cleanups(&self) -> Result<Vec<(String, String)>> {
        self.read(|c| {
            c.prepare("SELECT provider, sleep_ref FROM sleep_cleanup ORDER BY since, sleep_ref")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
        .await
    }

    pub async fn finish_sleep_cleanup(&self, provider: &str, sleep_ref: &str) -> Result<()> {
        let (provider, sleep_ref) = (provider.to_string(), sleep_ref.to_string());
        self.write(move |c| -> rusqlite::Result<()> {
            c.execute(
                "DELETE FROM sleep_cleanup WHERE provider = ?1 AND sleep_ref = ?2",
                params![provider, sleep_ref],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn provider_env(&self, provider: &str, provider_ref: &str) -> Result<Option<String>> {
        let (provider, provider_ref) = (provider.to_string(), provider_ref.to_string());
        self.read(move |c| {
            c.query_row(
                "SELECT fingerprint FROM provider_env WHERE provider = ?1 AND provider_ref = ?2",
                params![provider, provider_ref],
                |r| r.get(0),
            )
            .optional()
        })
        .await
    }

    pub async fn set_provider_env(
        &self,
        provider: &str,
        provider_ref: &str,
        fingerprint: &str,
    ) -> Result<()> {
        let (provider, provider_ref, fingerprint) = (
            provider.to_string(),
            provider_ref.to_string(),
            fingerprint.to_string(),
        );
        self.write(move |c| -> rusqlite::Result<()> {
            c.execute(
                "INSERT INTO provider_env(provider, provider_ref, fingerprint) VALUES (?1, ?2, ?3) ON CONFLICT(provider, provider_ref) DO UPDATE SET fingerprint = excluded.fingerprint",
                params![provider, provider_ref, fingerprint],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn clear_provider_env(&self, provider: &str, provider_ref: &str) -> Result<()> {
        let (provider, provider_ref) = (provider.to_string(), provider_ref.to_string());
        self.write(move |c| -> rusqlite::Result<()> {
            c.execute(
                "DELETE FROM provider_env WHERE provider = ?1 AND provider_ref = ?2",
                params![provider, provider_ref],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn threads(&self) -> Result<Vec<Thread>> {
        self.read(corra_core::threads::select_threads).await
    }

    pub async fn thread_deleted(&self, id: ThreadId) -> Result<bool> {
        self.read(move |c| {
            c.query_row(
                "SELECT EXISTS (SELECT 1 FROM thread_gone WHERE thread = ?1)",
                [id.to_string()],
                |r| r.get(0),
            )
        })
        .await
    }

    pub async fn thread(&self, id: ThreadId) -> Result<Option<Thread>> {
        self.read(move |c| corra_core::threads::thread(c, id)).await
    }

    pub async fn threads_on_machine(&self, machine: MachineId) -> Result<Vec<Thread>> {
        self.read(move |c| corra_core::threads::threads_on_machine(c, machine))
            .await
    }

    pub(crate) async fn sessions_saved_since_their_turn(
        &self,
        machine: MachineId,
    ) -> Result<std::collections::HashSet<ThreadId>> {
        self.read(move |c| crate::session_files::saved_since_their_turn(c, machine))
            .await
    }

    pub async fn threads_in_project(&self, project: ProjectId) -> Result<Vec<Thread>> {
        self.read(move |c| corra_core::threads::threads_in_project(c, project))
            .await
    }

    pub(crate) async fn nested_threads(&self, parent: ThreadId) -> Result<Vec<Thread>> {
        self.read(move |c| corra_core::threads::nested_threads(c, parent))
            .await
    }

    pub async fn insert_thread(&self, t: &Thread) -> Result<()> {
        self.insert_thread_with(t, |_| Ok(())).await
    }

    pub(crate) async fn insert_thread_with<T: Send + 'static>(
        &self,
        t: &Thread,
        save: impl FnOnce(&mut rusqlite::Transaction) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let t = t.clone();
        let added = self
            .write(move |c| -> Result<_> {
                if corra_core::threads::insert_thread(c, &t)? == 0 {
                    anyhow::bail!(
                        "another thread already carries on this {} session",
                        t.agent.name()
                    );
                }
                index::begin(c, t.id)?;
                save(c)
            })
            .await;
        match added {
            Err(e) if e.chain().any(|c| c.is::<corra_core::threads::ThreadGone>()) => {
                anyhow::bail!("that thread was deleted and can't come back");
            }
            other => other,
        }
    }

    pub async fn follower(&self, thread: ThreadId) -> Result<Option<ThreadId>> {
        self.read(move |c| corra_core::threads::follower(c, thread))
            .await
    }

    pub async fn set_follower(&self, thread: ThreadId, follower: Option<ThreadId>) -> Result<()> {
        self.write(move |c| corra_core::threads::set_follower(c, thread, follower))
            .await
    }

    pub async fn unfollow(&self, thread: ThreadId, follower: ThreadId) -> Result<bool> {
        self.write(move |c| corra_core::threads::unfollow(c, thread, follower))
            .await
    }

    pub async fn follow(&self, thread: ThreadId, follower: ThreadId) -> Result<bool> {
        self.write(move |c| corra_core::threads::follow(c, thread, follower))
            .await
    }

    pub async fn modify_thread(
        &self,
        id: ThreadId,
        change: impl FnOnce(&mut Thread) -> bool + Send + 'static,
    ) -> Result<Option<Thread>> {
        let at = self.clock.now(now_ms());
        self.write(move |c| corra_core::threads::modify_thread_with_clock(c, id, change, &at))
            .await
    }

    pub async fn change_thread<T: Send + 'static>(
        &self,
        id: ThreadId,
        change: impl FnOnce(&mut Thread) -> Option<T> + Send + 'static,
    ) -> Result<Option<(Thread, T)>> {
        self.change_thread_at(id, now_ms(), change).await
    }

    pub async fn change_thread_at<T: Send + 'static>(
        &self,
        id: ThreadId,
        wall: i64,
        change: impl FnOnce(&mut Thread) -> Option<T> + Send + 'static,
    ) -> Result<Option<(Thread, T)>> {
        let at = self.clock.now(wall);
        self.write(move |c| corra_core::threads::change_thread_with_clock(c, id, change, &at))
            .await
    }

    pub async fn rehome_thread<T: Send + 'static>(
        &self,
        id: ThreadId,
        change: impl FnOnce(&mut Thread) -> Option<T> + Send + 'static,
    ) -> Result<Option<(Thread, T)>> {
        self.write(move |c| corra_core::threads::rehome_thread(c, id, change))
            .await
    }

    pub async fn runner_seq(&self, thread: ThreadId) -> Result<i64> {
        self.read(move |c| corra_core::threads::runner_seq(c, thread))
            .await
    }

    pub(crate) async fn event_seq_for_runner_seq(
        &self,
        thread: ThreadId,
        runner_seq: i64,
    ) -> Result<Option<i64>> {
        self.read(move |c| corra_core::events::event_seq_for_runner_seq(c, thread, runner_seq))
            .await
    }

    pub async fn latest_change(&self) -> Result<i64> {
        self.read(|c| c.query_row("SELECT COALESCE(MAX(n), 0) FROM changes", [], |r| r.get(0)))
            .await
    }

    pub(crate) fn admit(&self, at: &Hlc, now: i64, max_ahead_ms: i64) -> Hlc {
        self.clock.admit(at, now, max_ahead_ms)
    }

    pub async fn append_event(
        &self,
        thread: ThreadId,
        runner_seq: Option<i64>,
        ts: i64,
        event: &Event,
    ) -> Result<Option<StoredEvent>> {
        let appended = self.append_event_with(thread, runner_seq, ts, event, |_, _| Ok(()));
        Ok(appended.await?.map(|(stored, ())| stored))
    }

    pub(crate) fn clock(&self) -> &Clock {
        &self.clock
    }

    pub(crate) async fn append_event_with<T: Send + 'static>(
        &self,
        thread: ThreadId,
        runner_seq: Option<i64>,
        ts: i64,
        event: &Event,
        follow: impl FnOnce(&rusqlite::Transaction, &StoredEvent) -> rusqlite::Result<T>
        + Send
        + 'static,
    ) -> Result<Option<(StoredEvent, T)>> {
        let event = event.clone();
        self.write(move |tx| {
            let Some(stored) = append_in(tx, thread, runner_seq, ts, event)? else {
                return Ok(None);
            };
            let followed = follow(tx, &stored)?;
            anyhow::Ok(Some((stored, followed)))
        })
        .await
    }

    pub(crate) async fn insert_brought(
        &self,
        t: &Thread,
        events: Vec<StoredEvent>,
        files: Vec<corra_proto::files::SessionFile>,
        repo: Option<String>,
    ) -> Result<()> {
        let (thread, agent) = (t.id, t.agent);
        self.insert_thread_with(t, move |tx| {
            import_events(tx, thread, events)?;
            crate::session_files::save(tx, thread, Some(agent), &files, now_ms())?;
            tx.execute(
                "INSERT INTO brought_from (thread, repo) SELECT ?1, ?2 WHERE ?2 IS NOT NULL",
                params![thread.to_string(), repo],
            )?;
            anyhow::Ok(())
        })
        .await?;
        self.behind.notify_one();
        Ok(())
    }

    pub async fn insert_imported_events(
        &self,
        thread: ThreadId,
        events: Vec<StoredEvent>,
    ) -> Result<Vec<StoredEvent>> {
        let fresh = self
            .write(move |tx| import_events(tx, thread, events))
            .await?;
        self.behind.notify_one();
        Ok(fresh)
    }

    pub async fn delete_events_after(&self, thread: ThreadId, seq: i64) -> Result<()> {
        self.write(move |tx| {
            index::forget_after(tx, thread, seq)?;
            corra_core::events::delete_events_after(tx, thread, seq)
        })
        .await?;
        self.behind.notify_one();
        Ok(())
    }

    pub(crate) async fn search_behind(&self) {
        self.behind.notified().await;
    }

    pub(crate) async fn index_some(&self) -> Result<bool> {
        let batches = self.read(index::next_batches).await?;
        if batches.is_empty() {
            return Ok(false);
        }
        self.write(move |tx| {
            batches
                .iter()
                .try_for_each(|b| index::keep(tx, b).map(drop))
        })
        .await?;
        Ok(true)
    }

    pub(crate) async fn search_untidy(&self) -> Result<bool> {
        self.read(index::untidy).await
    }

    pub(crate) async fn tidy_search(&self, first: bool) -> Result<bool> {
        self.write(move |tx| index::tidy(tx, first)).await
    }

    pub async fn note_reply(&self, thread: ThreadId, seq: i64) -> Result<()> {
        self.write(move |c| corra_core::threads::note_reply(c, thread, seq))
            .await
    }

    pub async fn mark_seen(&self, thread: ThreadId, seq: i64) -> Result<bool> {
        self.write(move |c| corra_core::threads::mark_seen(c, thread, seq))
            .await
    }

    pub async fn mark_unread(&self, thread: ThreadId) -> Result<bool> {
        self.write(move |c| corra_core::threads::mark_unread(c, thread))
            .await
    }

    pub async fn held_images(&self, thread: ThreadId) -> Result<images::HeldImages> {
        self.read(move |c| held_images_of(c, thread)).await
    }

    pub async fn recount_held_images(&self, thread: ThreadId) -> Result<()> {
        let read = self.read(move |c| count_held_images(c, thread, Default::default()));
        let Some(read) = read.await? else {
            return Ok(());
        };
        self.write(move |tx| recount_held_images(tx, thread, read))
            .await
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

    pub(crate) async fn rewrite_file(&self) -> Result<std::time::Duration> {
        let checkpoints = self.pool.checkpoints;
        self.pool
            .on_writer(move |conn| {
                let began = std::time::Instant::now();
                conn.execute_batch(
                    "PRAGMA auto_vacuum = INCREMENTAL; PRAGMA temp_store = FILE; VACUUM; PRAGMA temp_store = DEFAULT;",
                )?;
                if checkpoints == Checkpoints::Sqlite {
                    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
                }
                Ok(began.elapsed())
            })
            .await
    }

    pub(crate) async fn fold_wal(&self) -> Result<()> {
        if self.pool.checkpoints == Checkpoints::Litestream {
            return Ok(());
        }
        self.pool
            .on_writer(|conn| {
                conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
                Ok(())
            })
            .await
    }

    pub async fn replace_events(
        &self,
        thread: ThreadId,
        events: Vec<(i64, String, Event)>,
    ) -> Result<usize> {
        self.write(move |tx| -> rusqlite::Result<_> {
            let changed = corra_core::events::replace_events(tx, thread, &events)?;
            for &i in &changed {
                let (seq, _, event) = &events[i];
                link_blobs(tx, thread, *seq, event)?;
            }
            Ok(changed.len())
        })
        .await
    }

    pub async fn copy_events(&self, from: ThreadId, to: ThreadId, up_to: i64) -> Result<i64> {
        let copied = self
            .write(move |c| -> rusqlite::Result<_> {
                index::catch_up_from(c, to, 0)?;
                let n = corra_core::events::copy_events(c, from, to, up_to)?;
                c.execute(
                    "INSERT OR IGNORE INTO sent_by_threads (thread, message)
                     SELECT ?2, message FROM sent_by_threads WHERE thread = ?1",
                    params![from.to_string(), to.to_string()],
                )?;
                recount_held_images(c, to, Default::default())?;
                Ok(n)
            })
            .await?;
        self.behind.notify_one();
        Ok(copied)
    }

    pub(crate) async fn apply_thread_change(
        &self,
        thread: ThreadId,
        change: &corra_core::ThreadChange,
        at: Option<Hlc>,
    ) -> Result<corra_core::threads::Applied> {
        let now = now_ms();
        let at = at.unwrap_or_else(|| self.clock.now(now));
        let change = change.clone();
        self.write(move |tx| -> rusqlite::Result<_> {
            let applied = corra_core::threads::apply_change(tx, thread, &change, &at, now)?;
            if change.settled == Some(true) && applied.fields().iter().any(|s| s == "settled") {
                tx.execute("DELETE FROM queue WHERE thread = ?1", [thread.to_string()])?;
                tx.execute(
                    "DELETE FROM deliveries WHERE thread = ?1",
                    [thread.to_string()],
                )?;
                crate::hub::notes::thread_settled(tx, thread)?;
                crate::worktrees::clean_later(tx, &thread.to_string(), now)?;
            }
            rusqlite::Result::Ok(applied)
        })
        .await
    }

    pub async fn delete_thread(&self, thread: ThreadId) -> Result<()> {
        self.delete_thread_at(thread, None).await.map(|_| ())
    }

    pub(crate) async fn delete_thread_at(
        &self,
        thread: ThreadId,
        at: Option<Hlc>,
    ) -> Result<Vec<ThreadId>> {
        let now = now_ms();
        let at = at.unwrap_or_else(|| self.clock.now(now));
        self.write(move |c| {
            let started = corra_core::threads::delete_thread(c, thread, &at, now)?;
            forget_empty_projects(c)?;
            Ok::<_, rusqlite::Error>(started)
        })
        .await
    }

    pub async fn events_tail(&self, thread: ThreadId, limit: i64) -> Result<Vec<StoredEvent>> {
        self.read(move |c| corra_core::events::tail(c, thread, limit))
            .await
    }

    pub async fn events_after(
        &self,
        thread: ThreadId,
        after: i64,
        limit: i64,
    ) -> Result<Vec<StoredEvent>> {
        self.read(move |c| corra_core::events::events_after(c, thread, after, limit))
            .await
    }

    pub async fn turn_marks(&self, thread: ThreadId) -> Result<Vec<StoredEvent>> {
        self.read(move |c| corra_core::events::turn_marks(c, thread))
            .await
    }

    pub async fn turn_starts_before(
        &self,
        thread: ThreadId,
        before: i64,
        n: i64,
    ) -> Result<Vec<i64>> {
        self.read(move |c| corra_core::events::turn_starts_before(c, thread, before, n))
            .await
    }

    pub async fn turns_between(&self, thread: ThreadId, from: i64, before: i64) -> Result<i64> {
        self.read(move |c| corra_core::events::turns_between(c, thread, from, before))
            .await
    }

    pub async fn turn_start(
        &self,
        thread: ThreadId,
        turn: &str,
        at_most: i64,
    ) -> Result<Option<i64>> {
        let turn = turn.to_string();
        self.read(move |c| corra_core::events::turn_start(c, thread, &turn, at_most))
            .await
    }

    pub async fn event_at(&self, thread: ThreadId, seq: i64) -> Result<Option<StoredEvent>> {
        self.read(move |c| corra_core::events::event_at(c, thread, seq))
            .await
    }

    pub async fn messages_between(
        &self,
        thread: ThreadId,
        after: i64,
        upto: i64,
    ) -> Result<Vec<StoredEvent>> {
        self.read(move |c| corra_core::events::messages_between(c, thread, after, upto))
            .await
    }

    pub async fn events_between(
        &self,
        thread: ThreadId,
        from: i64,
        to: i64,
    ) -> Result<Vec<StoredEvent>> {
        self.read(move |c| corra_core::events::events_between(c, thread, from, to))
            .await
    }

    pub async fn last_of_kind_before(
        &self,
        thread: ThreadId,
        kind: &str,
        before: i64,
    ) -> Result<Option<StoredEvent>> {
        let kind = kind.to_string();
        self.read(move |c| corra_core::events::last_of_kind_before(c, thread, &kind, before))
            .await
    }

    pub async fn compact_turn(
        &self,
        thread: ThreadId,
        command: Option<String>,
        turn: &str,
    ) -> Result<bool> {
        let turn = turn.to_string();
        self.read(move |c| corra_core::events::compact_turn(c, thread, command, &turn))
            .await
    }

    pub async fn turn_back(
        &self,
        thread: ThreadId,
        skip: Option<String>,
        back: i64,
    ) -> Result<(i64, Option<(StoredEvent, i64)>)> {
        self.read(move |c| corra_core::events::turn_back(c, thread, skip, back))
            .await
    }

    pub async fn turns_back_to(
        &self,
        thread: ThreadId,
        skip: Option<String>,
        seq: i64,
    ) -> Result<i64> {
        self.read(move |c| corra_core::events::turns_back_to(c, thread, skip, seq))
            .await
    }

    pub async fn steps_between(&self, thread: ThreadId, after: i64, before: i64) -> Result<i64> {
        self.read(move |c| corra_core::events::steps_between(c, thread, after, before))
            .await
    }

    pub async fn step_page(
        &self,
        thread: ThreadId,
        after: i64,
        before: i64,
        skip: i64,
        take: i64,
    ) -> Result<Vec<StoredEvent>> {
        self.read(move |c| corra_core::events::step_page(c, thread, after, before, skip, take))
            .await
    }

    pub async fn last_message_between(
        &self,
        thread: ThreadId,
        after: i64,
        before: i64,
    ) -> Result<Option<String>> {
        self.read(move |c| corra_core::events::last_message_between(c, thread, after, before))
            .await
    }

    pub async fn latest_turn(&self, thread: ThreadId) -> Result<Option<String>> {
        self.read(move |c| corra_core::events::latest_turn(c, thread))
            .await
    }

    pub async fn last_reply(
        &self,
        thread: ThreadId,
    ) -> Result<Option<corra_proto::app::LastReply>> {
        self.read(move |c| corra_core::events::last_reply(c, thread))
            .await
    }

    pub async fn turn_end(
        &self,
        thread: ThreadId,
        after: i64,
        turn: &str,
    ) -> Result<Option<StoredEvent>> {
        let turn = turn.to_string();
        self.read(move |c| corra_core::events::turn_end(c, thread, after, &turn))
            .await
    }

    pub async fn last_turns_started(&self, thread: ThreadId, n: i64) -> Result<Vec<StoredEvent>> {
        self.read(move |c| corra_core::events::last_turns_started(c, thread, n))
            .await
    }

    pub async fn open_requests(&self, thread: ThreadId) -> Result<Vec<StoredEvent>> {
        self.read(move |c| corra_core::events::open_requests(c, thread))
            .await
    }

    pub async fn request_resolution(
        &self,
        thread: ThreadId,
        id: &str,
    ) -> Result<Option<RequestResponse>> {
        let id = id.to_string();
        self.read(move |c| corra_core::events::request_resolution(c, thread, &id))
            .await
    }

    pub async fn open_turn(&self, thread: ThreadId) -> Result<Option<String>> {
        self.read(move |c| corra_core::events::open_turn(c, thread))
            .await
    }

    pub async fn turn_the_hub_ended(&self, thread: ThreadId) -> Result<Option<String>> {
        self.read(move |c| {
            c.query_row(
                "SELECT CASE WHEN runner_seq IS NULL THEN data ->> '$.turn' END
                   FROM events INDEXED BY events_by_kind
                  WHERE thread = ?1 AND kind = 'turn_completed'
                    AND seq > (SELECT MAX(seq) FROM events INDEXED BY events_by_kind
                                WHERE thread = ?1 AND kind = 'turn_started')
                  ORDER BY seq DESC LIMIT 1",
                [thread.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map(Option::flatten)
        })
        .await
    }

    pub async fn prices_due(&self, now: i64) -> Result<bool> {
        self.read(move |c| crate::model_prices::due(c, now)).await
    }

    pub async fn record_exa_call(
        &self,
        thread: ThreadId,
        project: ProjectId,
        at: i64,
        tool: String,
        usd: f64,
    ) -> Result<()> {
        self.write(move |c| {
            crate::machine_usage::insert_exa_call(c, thread, project, at, &tool, usd)
        })
        .await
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
        let cache = self.usage_cache.clone();
        self.read(move |c| {
            crate::usage_stats::report_cached(
                c,
                crate::usage_stats::Ask {
                    range,
                    filter: &filter,
                    thread,
                    zone: zone.as_deref(),
                    now,
                },
                &cache,
            )
        })
        .await
    }

    pub async fn last_outcome(&self, thread: ThreadId) -> Result<Option<TurnOutcome>> {
        self.read(move |c| corra_core::events::last_outcome(c, thread))
            .await
    }
}

const PROJECT_COLUMNS: &str = "id, name, icon, repos, default_machine, provider, size, settings, created_at, path, rules, env, allow_main, trusted, kind, script, computer, disk_gb, size_chosen, script_by_agent";

fn import_events(
    tx: &mut rusqlite::Transaction,
    thread: ThreadId,
    events: Vec<StoredEvent>,
) -> Result<Vec<StoredEvent>> {
    index::catch_up_from(tx, thread, events.first().map_or(0, |e| e.seq - 1))?;
    let imported = corra_core::events::insert_imported_events(tx, thread, events)?;
    let mut fresh = Vec::with_capacity(imported.len());
    for item in imported {
        if item.inserted {
            link_blobs(tx, thread, item.stored.seq, &item.stored.event)?;
        }
        crate::usage_stats::record_usage(
            tx,
            thread,
            item.stored.seq,
            item.stored.ts,
            &item.stored.event,
        );
        fresh.push(item.stored);
    }
    Ok(fresh)
}

const MACHINE_SELECT: &str = "SELECT id, name, provider, status, project, size, info, created_at, last_seen, kind, fresh_for IS NOT NULL, expires_at, use_hub_logins, apply_setup, disk_gb FROM machines";

pub(crate) fn append_in(
    tx: &mut rusqlite::Transaction,
    thread: ThreadId,
    runner_seq: Option<i64>,
    ts: i64,
    mut event: Event,
) -> Result<Option<StoredEvent>> {
    let Some(appended) = corra_core::events::append_event(tx, thread, runner_seq, ts, &event)?
    else {
        return Ok(None);
    };
    link_blobs(tx, thread, appended.seq, &event)?;
    hold_images(tx, thread, appended.agent, &event)?;
    crate::usage_stats::record_usage(tx, thread, appended.seq, ts, &event);
    index::follow(tx, thread, appended.seq, &event)?;
    event.explain(appended.agent);
    Ok(Some(StoredEvent {
        seq: appended.seq,
        ts,
        event,
    }))
}

pub(crate) fn save_project(c: &rusqlite::Transaction, p: &Project) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE projects SET name = ?2, repos = ?3, default_machine = ?4, provider = ?5, size = ?6, settings = ?7, path = ?8, rules = ?9, env = ?10, allow_main = ?11, trusted = ?12, kind = ?13, script = ?14, icon = ?15, disk_gb = ?16, size_chosen = ?17, script_by_agent = ?18 WHERE id = ?1",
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
            p.script,
            p.icon,
            p.disk_gb,
            p.size_chosen,
            !p.script_by.is_user()
        ],
    )?;
    changes::note(c, ChangeKind::Project, p.id).map(drop)
}

pub(crate) fn project_by_id(c: &Connection, id: ProjectId) -> rusqlite::Result<Option<Project>> {
    c.query_row(
        &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1 AND deleted_at IS NULL"),
        [id.to_string()],
        row_project,
    )
    .optional()
}

pub(crate) fn machine_by_id(c: &Connection, id: MachineId) -> rusqlite::Result<Option<Machine>> {
    c.query_row(
        &format!("{MACHINE_SELECT} WHERE id = ?1"),
        [id.to_string()],
        row_machine,
    )
    .optional()
}

pub(crate) fn forget_empty_projects(c: &Connection) -> rusqlite::Result<()> {
    c.execute(
        "DELETE FROM projects WHERE deleted_at IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM threads WHERE project = projects.id)",
        [],
    )
    .map(drop)
}

fn row_deleted_project(r: &rusqlite::Row) -> rusqlite::Result<DeletedProject> {
    Ok(DeletedProject {
        id: uuid(r.get(0)?),
        name: r.get(1)?,
        icon: r.get(2)?,
    })
}

fn row_project(r: &rusqlite::Row) -> rusqlite::Result<Project> {
    Ok(Project {
        id: uuid(r.get(0)?),
        name: r.get(1)?,
        icon: r.get(2)?,
        repos: parse(r.get(3)?),
        default_machine: opt_uuid(r.get(4)?),
        provider: r.get(5)?,
        size: r.get(6)?,
        settings: parse(r.get(7)?),
        path: r.get(9)?,
        rules: r.get(10)?,
        script: r.get(15)?,
        computer: opt_uuid(r.get(16)?),
        env: parse(r.get(11)?),
        allow_main: r.get(12)?,
        trusted: r.get(13)?,
        kind: r.get(14)?,
        created_at: r.get(8)?,
        disk_gb: r.get(17)?,
        size_chosen: r.get(18)?,
        script_by: if r.get(19)? {
            ScriptBy::Agent
        } else {
            ScriptBy::User
        },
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
        updating: None,
        agents_wanted: vec![],
        trouble: None,
        outside: None,
        disk_gb: r.get(14)?,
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
    let sql =
        format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE deleted_at IS NULL ORDER BY name");
    select_all(c, &sql, row_project)
}

pub(crate) fn select_machines(c: &Connection, filter: &str) -> rusqlite::Result<Vec<Machine>> {
    let sql = format!("{MACHINE_SELECT} WHERE {filter} ORDER BY created_at");
    select_all(c, &sql, row_machine)
}

#[cfg(test)]
mod tests;
