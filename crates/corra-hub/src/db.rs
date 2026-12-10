use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context, Result};
use corra_proto::app::{HubSettings, SettingChange, SharedAgentSettings, SkillInfo};
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

pub use crate::schema::{NewerDatabase, SCHEMA_VERSION, is_newer_database, schema_of};
use crate::swarm::wake::{Member, Outcome, Step, Wake};
use crate::swarm::{Stepped, Worker};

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
    conn: Arc<Mutex<Connection>>,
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
                auto_compact_window: crate::schema::compact_window_of(r.get(5)?),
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

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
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

impl Db {
    pub fn open(path: &Path, checkpoints: Checkpoints) -> Result<Self> {
        let mut conn =
            Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        if checkpoints == Checkpoints::Litestream {
            conn.pragma_update(None, "wal_autocheckpoint", 0)?;
        }
        conn.pragma_update(None, "foreign_keys", "OFF")?;
        crate::schema::migrate(&mut conn)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let settings = read_settings(&conn)?;
        Ok(Db {
            conn: Arc::new(Mutex::new(conn)),
            settings: Arc::new(RwLock::new(settings)),
        })
    }

    pub(crate) fn with<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let conn = self.conn.lock().unwrap();
        Ok(f(&conn)?)
    }

    pub(crate) fn write<T>(
        &self,
        f: impl FnOnce(&rusqlite::Transaction) -> rusqlite::Result<T>,
    ) -> Result<T> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    pub fn settings(&self) -> HubSettings {
        self.settings.read().unwrap().clone()
    }

    pub fn change_setting(&self, change: SettingChange) -> Result<HubSettings> {
        let conn = self.conn.lock().unwrap();
        let mut next = self.settings();
        next.change(change).map_err(anyhow::Error::msg)?;
        conn.execute(
            "UPDATE settings SET retention_days = ?1, auto_settle_days = ?2, auto_resume = ?3, compact_idle = ?4, compact_over = ?5, auto_compact_window = ?6, notify_needs = ?7, notify_done = ?8, notify_failed = ?9, agent_rules = ?10, git_name = ?11, git_email = ?12, agent_memory = ?13, ai_attribution = ?14, agent_telemetry = ?15 WHERE id = 1",
            params![
                next.retention_days,
                next.auto_settle_days,
                next.auto_resume,
                next.compact_idle,
                next.compact_over as i64,
                crate::schema::compact_window_column(next.auto_compact_window),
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
        *self.settings.write().unwrap() = next.clone();
        Ok(next)
    }

    pub fn set_skill(&self, name: &str, files: &[NewSkillFile], limit: u64) -> Result<HubSettings> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM skill_files WHERE skill = ?1", [name])?;
        for f in files {
            tx.execute(
                "INSERT INTO skill_files (skill, path, executable, sha256, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    name,
                    f.path,
                    f.executable,
                    sha256_hex(&f.data),
                    f.data
                ],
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
        let skills = skill_list(&tx)?;
        tx.commit()?;
        let mut settings = self.settings.write().unwrap();
        settings.agents.skills = skills;
        Ok(settings.clone())
    }

    pub fn delete_skill(&self, name: &str) -> Result<HubSettings> {
        self.set_skill(name, &[], u64::MAX)
    }

    pub fn skill_files(&self) -> Result<Vec<StoredSkillFile>> {
        self.with(|c| {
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
        })
    }

    pub fn skill_file_data(&self, sha256: &str) -> Result<Option<Vec<u8>>> {
        self.with(|c| {
            c.query_row(
                "SELECT data FROM skill_files WHERE sha256 = ?1 LIMIT 1",
                [sha256],
                |r| r.get(0),
            )
            .optional()
        })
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

    pub fn first_send(&self, id: &str, now: i64) -> Result<bool> {
        self.with(|c| {
            let added = c.execute(
                "INSERT OR IGNORE INTO client_sends (id, at) VALUES (?1, ?2)",
                params![id, now],
            )?;
            Ok(added == 1)
        })
    }

    pub fn forget_stale_records(&self, now: i64) -> Result<()> {
        const DAY: i64 = 86_400_000;
        self.with(|c| {
            c.execute("DELETE FROM client_sends WHERE at < ?1", [now - DAY])?;
            c.execute("DELETE FROM push_grants WHERE at < ?1", [now - DAY])?;
            c.execute("DELETE FROM default_branches WHERE at < ?1", [now - DAY])?;
            c.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now])?;
            Ok(())
        })
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        self.with(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {PROJECT_COLUMNS} FROM projects ORDER BY name"
            ))?;
            st.query_map([], row_project)?.collect()
        })
    }

    pub fn project(&self, id: ProjectId) -> Result<Option<Project>> {
        self.with(|c| {
            c.query_row(
                &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1"),
                [id.to_string()],
                row_project,
            )
            .optional()
        })
    }

    pub fn insert_project(&self, p: &Project) -> Result<()> {
        self.with(|c| {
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
        })
    }

    pub fn update_project(&self, p: &Project) -> Result<()> {
        self.with(|c| {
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
            )
            .map(|_| ())
        })
    }

    pub fn project_by_name(&self, name: &str) -> Result<Option<Project>> {
        self.with(|c| {
            c.query_row(
                &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE name = ?1"),
                [name],
                row_project,
            )
            .optional()
        })
    }

    pub fn project_of_computer(&self, machine: MachineId) -> Result<Option<Project>> {
        self.with(|c| {
            c.query_row(
                &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE computer = ?1"),
                [machine.to_string()],
                row_project,
            )
            .optional()
        })
    }

    pub fn delete_project(&self, id: ProjectId) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM projects WHERE id = ?1", [id.to_string()])
                .map(|_| ())
        })
    }

    pub fn machines(&self) -> Result<Vec<Machine>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT id, name, provider, status, project, size, info, created_at, last_seen, kind, fresh_for IS NOT NULL, expires_at, use_hub_claude, apply_setup FROM machines WHERE status != 'destroyed' ORDER BY created_at",
            )?;
            st.query_map([], row_machine)?.collect()
        })
    }

    pub fn machine(&self, id: MachineId) -> Result<Option<Machine>> {
        self.with(|c| {
            c.query_row(
                "SELECT id, name, provider, status, project, size, info, created_at, last_seen, kind, fresh_for IS NOT NULL, expires_at, use_hub_claude, apply_setup FROM machines WHERE id = ?1",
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

    pub fn move_machine(&self, id: MachineId, to: MachineStatus) -> Result<bool> {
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
        self.with(|c| {
            c.execute(
                &format!(
                    "UPDATE machines SET status = ?2, last_seen = ?3{starting} WHERE id = ?1 AND status IN ({from})"
                ),
                params![id.to_string(), to.as_str(), now_ms()],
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

    pub fn set_machine_starting(&self, id: MachineId, at: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE machines SET starting_since = ?2 WHERE id = ?1",
                params![id.to_string(), at],
            )
            .map(|_| ())
        })
    }

    pub fn set_machine_awake(&self, id: MachineId, at: Option<i64>) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE machines SET awake_since = ?2 WHERE id = ?1",
                params![id.to_string(), at],
            )
            .map(|_| ())
        })
    }

    pub fn machine_since(&self, id: MachineId) -> Result<MachineSince> {
        self.with(|c| {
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
    }

    pub fn set_machine_fresh(
        &self,
        id: MachineId,
        thread: ThreadId,
        expires_at: i64,
    ) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE machines SET fresh_for = ?2, expires_at = ?3 WHERE id = ?1",
                params![id.to_string(), thread.to_string(), expires_at],
            )
            .map(|_| ())
        })
    }

    pub fn machine_fresh_for(&self, id: MachineId) -> Result<Option<(ThreadId, i64)>> {
        self.with(|c| {
            c.query_row(
                "SELECT fresh_for, expires_at FROM machines WHERE id = ?1 AND fresh_for IS NOT NULL",
                [id.to_string()],
                |r| Ok((uuid(r.get(0)?), r.get(1)?)),
            )
            .optional()
        })
    }

    pub fn set_machine_prefs(
        &self,
        id: MachineId,
        use_hub_claude: bool,
        apply_setup: bool,
    ) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE machines SET use_hub_claude = ?2, apply_setup = ?3 WHERE id = ?1",
                params![id.to_string(), use_hub_claude, apply_setup],
            )
            .map(|_| ())
        })
    }

    pub fn retire_machine(&self, id: MachineId, token_hash: &str) -> Result<()> {
        self.with(|c| {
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

    pub fn follow(&self, thread: ThreadId, follower: ThreadId) -> Result<bool> {
        self.with(|c| {
            let looped: bool = c.query_row(
                "WITH RECURSIVE up(id, n) AS (
                   SELECT ?2, 0
                   UNION ALL
                   SELECT t.follower, up.n + 1 FROM threads t JOIN up ON t.id = up.id
                   WHERE t.follower IS NOT NULL AND up.n < 64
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
        self.with(|c| write_thread(c, t))
    }

    pub fn modify_thread(
        &self,
        id: ThreadId,
        change: impl FnOnce(&mut Thread) -> bool,
    ) -> Result<Option<Thread>> {
        self.with(|c| {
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
            if !change(&mut t) {
                return Ok(None);
            }
            write_thread(c, &t)?;
            Ok(Some(t))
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

const PROJECT_COLUMNS: &str = "id, name, repos, default_machine, provider, size, settings, created_at, path, rules, env, allow_main, trusted, kind, tools, packages, script, computer";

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
        use_hub_claude: r.get(12)?,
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
        let db = Db::open(&path, Checkpoints::Sqlite).unwrap();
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
        let db = Db::open(&path, Checkpoints::Sqlite).unwrap();
        assert_eq!(usage(&db, app::UsageRange::All).totals, after.totals);
    }

    #[test]
    fn under_litestream_the_hub_never_checkpoints_the_wal_itself() {
        for (mode, checkpointed) in [
            (Checkpoints::Sqlite, true),
            (Checkpoints::Litestream, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("corra.db");
            let db = Db::open(&path, mode).unwrap();
            for i in 0..8 {
                let file = NewSkillFile {
                    path: format!("f{i}"),
                    executable: false,
                    data: vec![i as u8; 1 << 20],
                };
                db.set_skill(&format!("s{i}"), &[file], u64::MAX).unwrap();
            }
            let main = std::fs::metadata(&path).unwrap().len();
            assert_eq!(main > 4 << 20, checkpointed, "{mode:?}: {main} bytes");
        }
    }
}
