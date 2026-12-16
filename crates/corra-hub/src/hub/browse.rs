use std::sync::Arc;

use anyhow::{Result, anyhow};
use corra_proto::reply::DirListing;
use corra_proto::runner::RunnerRequest;
use corra_proto::{MachineId, MachineStatus, ThreadId};

use super::{Hub, Landing};

pub fn resolve(cwd: &str, path: &str) -> String {
    if path.starts_with('/') || path.starts_with('~') {
        path.to_string()
    } else if path.is_empty() || path == "." {
        cwd.to_string()
    } else {
        format!("{}/{}", cwd.trim_end_matches('/'), path)
    }
}

impl Hub {
    pub async fn list_dir(&self, thread: ThreadId, path: &str) -> Result<DirListing> {
        let (t, m) = self.machine_for_thread(thread).await?;
        let listing = self
            .runner_request(
                m,
                RunnerRequest::ListDir {
                    path: resolve(&t.cwd, path),
                },
            )
            .await?;
        Ok(serde_json::from_value(listing)?)
    }

    pub async fn file_source(
        self: &Arc<Self>,
        thread: ThreadId,
        path: &str,
    ) -> Result<(String, MachineId)> {
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if let Some(m) = t.machine {
            if self.going_to_sleep(m) {
                self.wait_for_sleep(m).await;
            }
            if !self.runner_connected(m) && self.makes_machine(m).await {
                let p = self
                    .db
                    .project(t.project)
                    .await?
                    .ok_or_else(|| anyhow!("no such project"))?;
                match self.landing(Some(m)).await? {
                    Landing::Fresh(id) => {
                        self.providers.ensure_ephemeral(self, &p, id).await?;
                    }
                    Landing::Own(machine)
                        if matches!(
                            machine.status,
                            MachineStatus::Asleep | MachineStatus::Creating
                        ) =>
                    {
                        self.providers.wake_own(self, &p, &machine).await?;
                    }
                    Landing::Own(_) | Landing::Project => {}
                }
            }
        }
        let (t, m) = self.machine_for_thread(thread).await?;
        self.touch_machine(m);
        Ok((resolve(&t.cwd, path), m))
    }
}
