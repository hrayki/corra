use anyhow::Result;
use corra_core::changes::{self, ChangeKind};
use corra_core::uuid;
use corra_proto::*;
use rusqlite::{OptionalExtension, params};

use super::{Db, MachineAuth, NewMachine, machine_by_id, select_machines};

impl Db {
    pub async fn machines(&self) -> Result<Vec<Machine>> {
        self.read(|c| select_machines(c, "status != 'destroyed'"))
            .await
    }

    pub async fn machine(&self, id: MachineId) -> Result<Option<Machine>> {
        self.read(move |c| machine_by_id(c, id)).await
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
        }).await?;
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
            let reused_by =
                |c: &rusqlite::Transaction, found: Option<String>| -> rusqlite::Result<Option<Machine>> {
                let Some(found) = found else { return Ok(None) };
                let id = uuid(found);
                let n = c.execute(
                    "UPDATE machines SET token_hash = ?2, status = 'offline', computer_id = COALESCE(?3, computer_id), awake_since = NULL, starting_since = NULL, fresh_for = NULL, expires_at = NULL WHERE id = ?1 AND provider = ?4 AND status NOT IN ('destroying', 'destroyed')",
                    params![id.to_string(), token_hash, computer_id, EXISTING_PROVIDER],
                )?;
                if n != 1 { return Ok(None) }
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
            let m =
                machine_by_id(c, id)?.ok_or_else(|| anyhow::anyhow!("no such machine"))?;
            anyhow::Ok((m, false))
        })
        .await
    }

    pub async fn set_machine_computer_id(
        &self,
        id: MachineId,
        computer_id: Option<&str>,
    ) -> Result<()> {
        let computer_id = computer_id.map(str::to_string);
        self.write(move |c| -> rusqlite::Result<()> {
            let n = c.execute(
                "UPDATE machines SET computer_id = ?2 WHERE id = ?1",
                params![id.to_string(), computer_id],
            )?;
            if n > 0 {
                changes::note(c, ChangeKind::Machine, id)?;
            }
            Ok(())
        })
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
}
