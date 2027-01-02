use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use corra_core::changes::{self, ChangeKind};
use corra_core::uuid;
use corra_proto::app::ManagerPlace;
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, params};

use super::{Hub, NewProject, NewThread};

const HOME: &str = "manager";

fn written(text: Option<String>) -> Option<String> {
    text.filter(|t| !t.trim().is_empty())
}

pub struct NewManager {
    pub place: ManagerPlace,
    pub name: Option<String>,
    pub rules: Option<String>,
    pub agent: AgentKind,
    pub settings: AgentSettings,
    pub mcp: Vec<McpServerId>,
}

pub(super) fn is_home(c: &Connection, project: ProjectId) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT trusted FROM projects WHERE id = ?1",
        [project.to_string()],
        |r| r.get(0),
    )
    .optional()
    .map(Option::unwrap_or_default)
}

impl Hub {
    pub async fn is_manager(&self, t: &Thread) -> Result<bool> {
        let project = t.project;
        self.db.read(move |c| is_home(c, project)).await
    }

    pub async fn homes(&self) -> Result<HashSet<ProjectId>> {
        self.db
            .read(|c| {
                c.prepare("SELECT id FROM projects WHERE trusted = 1")?
                    .query_map([], |r| Ok(uuid(r.get(0)?)))?
                    .collect()
            })
            .await
    }

    async fn home_at(&self, place: ManagerPlace) -> Result<Project> {
        let new = NewProject {
            name: HOME.into(),
            trusted: true,
            ..Default::default()
        };
        match place {
            ManagerPlace::Shared { project } => self
                .db
                .project(project)
                .await?
                .filter(|p| p.trusted)
                .ok_or_else(|| anyhow!("no manager runs there any more")),
            ManagerPlace::New {
                provider,
                kind,
                size,
                disk_gb,
            } => {
                self.create_project(NewProject {
                    provider,
                    kind,
                    size,
                    disk_gb,
                    ..new
                })
                .await
            }
            ManagerPlace::Computer { machine, path } => {
                let m = self
                    .db
                    .machine(machine)
                    .await?
                    .ok_or_else(|| anyhow!("no such machine"))?;
                if !self.paired(&m) || self.machine_gone(&m).await? {
                    bail!("{} isn't one of your computers", m.name);
                }
                let homes = self.db.projects().await?;
                if let Some(home) = homes
                    .into_iter()
                    .find(|p| p.trusted && p.default_machine == Some(machine))
                {
                    let folder = Hub::project_cwd(&home);
                    if path.is_some_and(|p| p.trim().trim_end_matches('/') != folder) {
                        bail!("managers on {} work in {folder}", m.name);
                    }
                    return Ok(home);
                }
                self.create_project(NewProject {
                    machine: Some(machine),
                    path,
                    ..new
                })
                .await
            }
        }
    }

    pub async fn create_manager(
        self: &Arc<Self>,
        new: NewManager,
        input: Vec<InputPart>,
        client_id: Option<String>,
    ) -> Result<Thread> {
        self.mcp_there(&new.mcp).await?;
        let home = self.home_at(new.place).await?;
        let name = new.name.unwrap_or_default();
        let n = NewThread {
            settings: new.settings,
            title: written(Some(name.split_whitespace().collect::<Vec<_>>().join(" "))),
            rules: written(new.rules),
            mcp: new.mcp,
            ..NewThread::new(home.id, new.agent)
        };
        let made = self.create_thread_once(n, input, client_id).await;
        self.drop_empty_home(home.id).await?;
        made
    }

    pub async fn make_manager(
        self: &Arc<Self>,
        thread: ThreadId,
        place: ManagerPlace,
        rules: Option<String>,
    ) -> Result<Thread> {
        let t = self.moving_thread(thread).await?;
        let home = self.home_at(place).await?;
        let rules = written(rules.or_else(|| t.rules.clone()));
        let moved = self.move_family(t, &home, rules).await;
        self.drop_empty_home(home.id).await?;
        moved?;
        self.moving_thread(thread).await
    }

    pub async fn end_manager(
        self: &Arc<Self>,
        thread: ThreadId,
        project: ProjectId,
    ) -> Result<Thread> {
        let t = self.moving_thread(thread).await?;
        if !self.is_manager(&t).await? {
            bail!("{} isn't a manager", t.title);
        }
        let to = self.db.project(project).await?;
        let to = to.ok_or_else(|| anyhow!("no such project"))?;
        if to.trusted {
            bail!("pick one of your projects for {} to go to", t.title);
        }
        self.move_family(t, &to, None).await?;
        self.moving_thread(thread).await
    }

    pub async fn set_manager_rules(
        self: &Arc<Self>,
        thread: ThreadId,
        rules: String,
    ) -> Result<()> {
        let rules = written(Some(rules));
        let set = self
            .db
            .write(move |tx| -> rusqlite::Result<bool> {
                let n = tx.execute(
                    "UPDATE threads SET rules = ?2
                      WHERE id = ?1 AND project IN (SELECT id FROM projects WHERE trusted = 1)",
                    params![thread.to_string(), rules],
                )?;
                if n > 0 {
                    changes::note(tx, ChangeKind::Thread, thread)?;
                }
                Ok(n > 0)
            })
            .await?;
        if !set {
            bail!("only a manager has rules of its own");
        }
        self.publish_thread(thread).await;
        Ok(())
    }

    pub(super) async fn drop_empty_home(self: &Arc<Self>, project: ProjectId) -> Result<()> {
        let empty = self
            .db
            .read(move |c| {
                c.query_row(
                    "SELECT EXISTS (SELECT 1 FROM projects WHERE id = ?1 AND trusted = 1 AND deleted_at IS NULL
                       AND NOT EXISTS (SELECT 1 FROM threads WHERE project = ?1))",
                    params![project.to_string()],
                    |r| r.get(0),
                )
            })
            .await?;
        if empty {
            self.delete_project(project).await?;
        }
        Ok(())
    }

    pub async fn keep_apart(&self, manager: bool, machine: MachineId) -> Result<()> {
        let Some(m) = self.db.machine(machine).await? else {
            return Ok(());
        };
        if self.paired(&m) {
            return Ok(());
        }
        let managers = match m.project {
            Some(p) => self.db.read(move |c| is_home(c, p)).await?,
            None => false,
        };
        if managers && !manager {
            bail!(
                "{} is a manager's machine, and only managers run there",
                m.name
            );
        }
        if manager && !managers {
            bail!(
                "{} is where other threads run, so a manager can't run there",
                m.name
            );
        }
        Ok(())
    }

    pub async fn keep_thread_apart(&self, t: &Thread, machine: MachineId) -> Result<()> {
        self.keep_apart(self.is_manager(t).await?, machine).await
    }
}
