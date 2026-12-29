use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde::{Deserialize, Serialize};

use crate::hub::Hub;
use crate::hub::runner::NoAnswer;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approved {
    pub machines: Vec<MachineId>,
    pub new: bool,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
}

pub(crate) enum Landing {
    Fresh(MachineId),
    Own(Box<Machine>),
    Project,
}

pub enum UploadTarget {
    Machine(MachineId),
    Hub(String),
}

impl Hub {
    pub(super) fn offline_paired(&self, m: &Machine) -> bool {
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

    pub(crate) async fn machine_gone(&self, m: &Machine) -> Result<bool> {
        Ok(match m.status {
            MachineStatus::Destroyed | MachineStatus::Destroying => true,
            MachineStatus::Failed => self.db.machine_sleep_ref(m.id).await?.is_none(),
            MachineStatus::Creating
            | MachineStatus::Connected
            | MachineStatus::Offline
            | MachineStatus::Asleep => false,
        })
    }

    pub(crate) async fn landing(&self, machine: Option<MachineId>) -> Result<Landing> {
        let Some(id) = machine else {
            return Ok(Landing::Project);
        };
        let Some(m) = self.db.machine(id).await? else {
            return Ok(Landing::Project);
        };
        if self.machine_gone(&m).await? {
            return Ok(Landing::Project);
        }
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
                    access: None,
                });
            }
            Landing::Own(m) if !self.providers.ours(p, &m) => {
                return Ok(Approved {
                    machines: vec![m.id],
                    new: false,
                    at,
                    access: None,
                });
            }
            Landing::Own(m) => vec![m.id],
            Landing::Project => vec![],
        };
        machines.extend(p.default_machine);
        for m in self.db.machines().await? {
            if self.providers.ours(p, &m)
                && !machines.contains(&m.id)
                && !self.machine_gone(&m).await?
            {
                machines.push(m.id);
            }
        }
        Ok(Approved {
            machines,
            new: true,
            at,
            access: None,
        })
    }

    async fn may_land(&self, approved: Option<&Approved>, m: MachineId) -> Result<()> {
        let Some(a) = approved else {
            return Ok(());
        };
        if let Some(request) = &a.access
            && !self.access_holds(request).await?
        {
            bail!("the access another thread sent this with has ended, so Corra didn't send it");
        }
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
        let p = self.project_of(t).await?;
        match self.landing(t.machine).await? {
            Landing::Fresh(m) => {
                self.may_land(approved, m).await?;
                self.bring_up(&p, &Landing::Fresh(m)).await
            }
            Landing::Own(m) => {
                self.may_land(approved, m.id).await?;
                if self.offline_paired(&m) {
                    bail!("{} is offline", m.name);
                }
                if let Err(e) = self.bring_up(&p, &Landing::Own(m.clone())).await {
                    if self.providers.ours(&p, &m)
                        && matches!(self.landing(Some(m.id)).await?, Landing::Project)
                    {
                        if matches!(m.status, MachineStatus::Asleep | MachineStatus::Failed) {
                            let lost = format!(
                                "{} couldn't be woken: {e:#}. This thread carries on on a new machine, and what wasn't pushed from the old one is lost.",
                                m.name
                            );
                            self.hub_notice(t.id, NoticeLevel::Warning, lost).await;
                        }
                        return self.replace_machine(t, &p, approved).await;
                    }
                    return Err(e);
                }
                Ok(m.id)
            }
            Landing::Project => self.replace_machine(t, &p, approved).await,
        }
    }

    pub(crate) async fn bring_up(self: &Arc<Self>, p: &Project, to: &Landing) -> Result<MachineId> {
        for _ in 0..3 {
            let m = match to {
                Landing::Fresh(m) => self.providers.ensure_ephemeral(self, p, *m).await?,
                Landing::Own(m)
                    if self.runner_connected(m.id) && !self.providers.is_starting(m.id) =>
                {
                    m.id
                }
                Landing::Own(m) => self.providers.wake_own(self, p, m).await?,
                Landing::Project => self.providers.start_for_project(self, p).await?,
            };
            if self.ensure_set_up(p.id, m).await? {
                return Ok(m);
            }
            if !self.makes_machine(m).await {
                bail!(NoAnswer::Gone);
            }
        }
        bail!("the machine keeps disconnecting before its setup is done")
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
        let there = self.db.machine(m).await?;
        let there = there.ok_or_else(|| anyhow!("the project's machine was removed"))?;
        self.bring_up(p, &Landing::Own(Box::new(there))).await?;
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
            self.publish_thread(moved.id).await;
            *t = moved;
        }
        Ok(m)
    }
}
