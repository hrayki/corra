use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use corra_proto::*;

use crate::hub::Hub;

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

impl Hub {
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

    pub async fn machines_for_work(
        &self,
        machine: Option<MachineId>,
        p: &Project,
    ) -> Result<Vec<MachineId>> {
        let mut all = match self.landing(machine).await? {
            Landing::Fresh(m) => return Ok(vec![m]),
            Landing::Own(m) if !self.providers.ours(p, &m) => return Ok(vec![m.id]),
            Landing::Own(m) => vec![m.id],
            Landing::Project => vec![],
        };
        all.extend(p.default_machine);
        for m in self.db.machines().await? {
            if self.providers.ours(p, &m) && !gone(m.status) && !all.contains(&m.id) {
                all.push(m.id);
            }
        }
        Ok(all)
    }

    pub(crate) async fn ensure_machine(self: &Arc<Self>, t: &mut Thread) -> Result<MachineId> {
        let p = self
            .db
            .project(t.project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        match self.landing(t.machine).await? {
            Landing::Fresh(m) => self.providers.ensure_ephemeral(self, &p, m).await,
            Landing::Own(m) => {
                if !self.runner_connected(m.id) || self.providers.is_starting(m.id) {
                    if self.paired(&m) {
                        bail!("{} is offline", m.name);
                    }
                    if let Err(e) = self.providers.wake_own(self, &p, &m).await {
                        if self.providers.ours(&p, &m)
                            && matches!(self.landing(Some(m.id)).await?, Landing::Project)
                        {
                            return self.replace_machine(t, &p).await;
                        }
                        return Err(e);
                    }
                }
                self.prepare_paired(p.id, m.id).await?;
                Ok(m.id)
            }
            Landing::Project => self.replace_machine(t, &p).await,
        }
    }

    async fn replace_machine(self: &Arc<Self>, t: &mut Thread, p: &Project) -> Result<MachineId> {
        let m = self.providers.start_for_project(self, p).await?;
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
