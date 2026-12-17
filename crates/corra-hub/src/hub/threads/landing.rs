use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde::{Deserialize, Serialize};

use crate::hub::{Hub, input_text};
use corra_core::uuid;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approved {
    pub machines: Vec<MachineId>,
    pub new: bool,
    pub at: i64,
}

pub(crate) enum Landing {
    Fresh(MachineId),
    Own(Box<Machine>),
    Project,
}

fn gone(status: MachineStatus) -> bool {
    matches!(
        status,
        MachineStatus::Destroyed | MachineStatus::Destroying | MachineStatus::Failed
    )
}

pub enum UploadTarget {
    Machine(MachineId),
    Hub(String),
}

impl Hub {
    fn offline_paired(&self, m: &Machine) -> bool {
        self.paired(m) && (!self.runner_connected(m.id) || self.providers.is_starting(m.id))
    }

    pub(crate) async fn offline_computer(&self, thread: ThreadId) -> Result<Option<Machine>> {
        let Some(t) = self.db.thread(thread).await? else {
            return Ok(None);
        };
        Ok(match self.landing(t.machine).await? {
            Landing::Own(m) if self.offline_paired(&m) => Some(*m),
            Landing::Own(_) | Landing::Fresh(_) | Landing::Project => None,
        })
    }

    pub(crate) async fn removed_computer(&self, thread: ThreadId) -> Result<Option<Machine>> {
        let Some(id) = self.db.thread(thread).await?.and_then(|t| t.machine) else {
            return Ok(None);
        };
        Ok(self.db.machine(id).await?.filter(|m| {
            self.paired(m)
                && matches!(
                    m.status,
                    MachineStatus::Destroyed | MachineStatus::Destroying
                )
        }))
    }

    pub(crate) async fn give_back_waiting(&self, machine: MachineId, name: &str) {
        let taken = self
            .db
            .write(move |tx| -> rusqlite::Result<Vec<(ThreadId, String)>> {
                let taken = tx
                    .prepare("SELECT thread, input FROM queue WHERE waits_for = ?1 ORDER BY seq")?
                    .query_map([machine.to_string()], |r| Ok((uuid(r.get(0)?), r.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                tx.execute(
                    "DELETE FROM queue WHERE waits_for = ?1",
                    [machine.to_string()],
                )?;
                Ok(taken)
            })
            .await;
        let taken = match taken {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(%machine, "couldn't give back the messages that waited for a removed computer: {e:#}");
                return;
            }
        };
        let mut threads = HashSet::new();
        for (thread, input) in taken {
            let input: Vec<InputPart> = serde_json::from_str(&input).unwrap_or_default();
            let words = input_text(&input);
            let attached = input
                .iter()
                .filter(|p| !matches!(p, InputPart::Text { .. }))
                .count();
            let with = match attached {
                0 => String::new(),
                1 => " with an attachment".to_string(),
                n => format!(" with {n} attachments"),
            };
            let said = if words.is_empty() {
                format!(
                    "{name} was removed from Corra, so a message{with} waiting for it wasn't sent."
                )
            } else {
                format!(
                    "{name} was removed from Corra, so this message{with} waiting for it wasn't sent:\n\n{words}"
                )
            };
            self.hub_notice(thread, NoticeLevel::Warning, said).await;
            threads.insert(thread);
        }
        for thread in threads {
            self.publish_queue(thread, self.queued(thread).await);
        }
    }

    pub async fn upload_target(self: &Arc<Self>, thread: ThreadId) -> Result<UploadTarget> {
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if let Landing::Own(m) = self.landing(t.machine).await?
            && self.offline_paired(&m)
        {
            return Ok(UploadTarget::Hub(m.name));
        }
        self.machine_for_upload(thread)
            .await
            .map(UploadTarget::Machine)
    }

    pub(crate) async fn landing(&self, machine: Option<MachineId>) -> Result<Landing> {
        let Some(id) = machine else {
            return Ok(Landing::Project);
        };
        let Some(m) = self.db.machine(id).await?.filter(|m| !gone(m.status)) else {
            return Ok(Landing::Project);
        };
        Ok(match self.ephemeral_info(id).await {
            Some(eph) if eph.live() => Landing::Fresh(id),
            Some(_) => Landing::Project,
            None => Landing::Own(Box::new(m)),
        })
    }

    pub async fn approve(&self, machine: Option<MachineId>, p: &Project) -> Result<Approved> {
        let at = now_ms();
        let mut machines = match self.landing(machine).await? {
            Landing::Fresh(m) => {
                return Ok(Approved {
                    machines: vec![m],
                    new: false,
                    at,
                });
            }
            Landing::Own(m) if !self.providers.ours(p, &m) => {
                return Ok(Approved {
                    machines: vec![m.id],
                    new: false,
                    at,
                });
            }
            Landing::Own(m) => vec![m.id],
            Landing::Project => vec![],
        };
        machines.extend(p.default_machine);
        for m in self.db.machines().await? {
            if self.providers.ours(p, &m) && !gone(m.status) && !machines.contains(&m.id) {
                machines.push(m.id);
            }
        }
        Ok(Approved {
            machines,
            new: true,
            at,
        })
    }

    async fn may_land(&self, approved: Option<&Approved>, m: MachineId) -> Result<()> {
        let Some(a) = approved else {
            return Ok(());
        };
        if a.machines.contains(&m) {
            return Ok(());
        }
        let found = self.db.machine(m).await?;
        if a.new && found.as_ref().is_some_and(|x| x.created_at >= a.at) {
            return Ok(());
        }
        let name = found.map_or_else(|| m.to_string(), |x| x.name);
        bail!(
            "the thread would now run on {name}, which isn't the machine another thread's message was checked for, so Corra didn't send it; send it again to have it checked there"
        )
    }

    pub(crate) async fn ensure_machine(
        self: &Arc<Self>,
        t: &mut Thread,
        approved: Option<&Approved>,
    ) -> Result<MachineId> {
        let p = self
            .db
            .project(t.project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        match self.landing(t.machine).await? {
            Landing::Fresh(m) => {
                self.may_land(approved, m).await?;
                self.providers.ensure_ephemeral(self, &p, m).await
            }
            Landing::Own(m) => {
                self.may_land(approved, m.id).await?;
                if self.offline_paired(&m) {
                    bail!("{} is offline", m.name);
                }
                if (!self.runner_connected(m.id) || self.providers.is_starting(m.id))
                    && let Err(e) = self.providers.wake_own(self, &p, &m).await
                {
                    if self.providers.ours(&p, &m)
                        && matches!(self.landing(Some(m.id)).await?, Landing::Project)
                    {
                        return self.replace_machine(t, &p, approved).await;
                    }
                    return Err(e);
                }
                self.prepare_paired(p.id, m.id).await?;
                Ok(m.id)
            }
            Landing::Project => self.replace_machine(t, &p, approved).await,
        }
    }

    async fn replace_machine(
        self: &Arc<Self>,
        t: &mut Thread,
        p: &Project,
        approved: Option<&Approved>,
    ) -> Result<MachineId> {
        let m = self.providers.start_for_project(self, p).await?;
        self.may_land(approved, m).await?;
        if t.machine != Some(m) {
            self.keep_apart(p.id, p.trusted, m).await?;
        }
        self.prepare_paired(p.id, m).await?;
        if t.machine != Some(m) {
            let cwd = t.machine.map(|_| Self::project_cwd(p));
            let moved = self
                .db
                .rehome_thread(t.id, move |row| {
                    row.machine = Some(m);
                    if let Some(cwd) = cwd {
                        row.cwd = cwd;
                    }
                    Some(())
                })
                .await?
                .ok_or_else(|| anyhow!("no such thread"))?
                .0;
            self.publish_thread(&moved);
            *t = moved;
        }
        Ok(m)
    }
}
