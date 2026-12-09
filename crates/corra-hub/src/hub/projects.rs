use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use corra_proto::app::HubToApp;
use corra_proto::*;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::{Hub, NewProject, Outbound};

impl Hub {
    pub fn default_provider(&self) -> String {
        self.providers
            .info(self)
            .into_iter()
            .find(|p| p.creates_machines && p.connected && !p.credentials.is_empty())
            .map(|p| p.name)
            .unwrap_or_else(|| self.providers.default_name().to_string())
    }

    pub fn create_project(&self, n: NewProject) -> Result<Project> {
        let machine = n.machine;
        let mut repos: Vec<Repo> = vec![];
        for full in &n.repos {
            let full = full.trim().trim_end_matches(".git").to_string();
            let short = full.rsplit('/').next().unwrap_or(&full).to_string();
            if !full.contains('/') || repos.iter().any(|r| r.name == short) {
                continue;
            }
            repos.push(Repo {
                name: short,
                github: Some(full),
            });
        }
        let base = match n.name.trim() {
            "" => repos
                .first()
                .map(|r| r.name.clone())
                .ok_or_else(|| anyhow!("give the project a name or a repo"))?,
            name => name.to_string(),
        };
        if !base
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            bail!("a project name may use letters, digits, '-', '_' and '.'");
        }
        let mut name = base.clone();
        let mut i = 2;
        while self.db.project_by_name(&name)?.is_some() {
            name = format!("{base}-{i}");
            i += 1;
        }
        let provider = match machine {
            Some(m) => {
                self.db
                    .machine(m)?
                    .ok_or_else(|| anyhow!("no such machine"))?
                    .provider
            }
            None => n.provider.unwrap_or_else(|| self.default_provider()),
        };
        let env = self.resolve_env(&n.env, false)?;
        let mut p = Project {
            id: new_id(),
            name,
            repos,
            default_machine: machine,
            provider: provider.clone(),
            kind: None,
            size: "4x8".into(),
            settings: AgentSettings {
                permission_mode: n.permission_mode,
                ..Default::default()
            },
            path: n
                .path
                .map(|p| p.trim().trim_end_matches('/').to_string())
                .filter(|p| !p.is_empty()),
            setup: n.setup.filter(|s| !s.trim().is_empty()),
            env,
            allow_main: n.allow_main,
            trusted: n.trusted,
            personal: false,
            created_at: now_ms(),
        };
        self.place_project(&mut p, Some(provider), n.kind, n.size)?;
        self.db.insert_project(&p)?;
        self.publish_project(&p);
        Ok(p)
    }

    pub fn change_project(
        self: &Arc<Self>,
        project: ProjectId,
        c: super::ProjectChange,
    ) -> Result<Project> {
        let mut p = self
            .db
            .project(project)?
            .ok_or_else(|| anyhow!("no such project"))?;
        if let Some(r) = c.repos {
            p.repos = r;
        }
        if let Some(s) = c.setup {
            p.setup = Some(s.trim().to_string()).filter(|s| !s.is_empty());
        }
        if let Some(e) = c.env {
            p.env = self.resolve_env(&e, false)?;
        }
        if let Some(a) = c.allow_main {
            p.allow_main = a;
        }
        if let Some(t) = c.trusted {
            p.trusted = t;
        }
        if let Some(m) = c.default_machine {
            p.default_machine = Some(m);
        }
        if let Some(s) = c.settings {
            p.settings = s;
        }
        self.place_project(&mut p, c.provider, c.kind, c.size)?;
        self.db.update_project(&p)?;
        crate::lifecycle::retire_moved(self, p.id);
        self.publish_project(&p);
        Ok(p)
    }

    pub fn place_project(
        &self,
        p: &mut Project,
        provider: Option<String>,
        kind: Option<String>,
        size: Option<String>,
    ) -> Result<()> {
        let before = (
            p.provider.clone(),
            self.providers.disk_kind(&p.provider, p.kind.as_deref()),
        );
        if let Some(pr) = provider {
            if self.providers.get(&pr).is_none() {
                bail!("unknown provider {pr}");
            }
            if pr != p.provider {
                p.provider = pr;
                p.kind = None;
            }
        }
        let kinds = self
            .providers
            .get(&p.provider)
            .map(|x| x.describe().kinds)
            .unwrap_or_default();
        if let Some(k) = kind.filter(|k| !k.is_empty()) {
            if !kinds.iter().any(|x| x.name == k) {
                let names: Vec<_> = kinds.iter().map(|x| x.name.as_str()).collect();
                bail!(
                    "{} has no kind called {k}; it has {}",
                    p.provider,
                    if names.is_empty() {
                        "none".to_string()
                    } else {
                        names.join(", ")
                    }
                );
            }
            p.kind = Some(k);
        }
        if p.kind.is_none() && !kinds.is_empty() && p.default_machine.is_none() {
            p.kind = kinds.first().map(|k| k.name.clone());
        }
        let kind = self.providers.kind(&p.provider, p.kind.as_deref());
        if let Some(sz) = size.filter(|s| !s.trim().is_empty()) {
            if let Some(l) = kind.as_ref().and_then(|k| k.limits.as_ref()) {
                crate::providers::check_limits(l, sz.trim())?;
            }
            p.size = sz.trim().to_string();
        }
        if let Some(l) = kind.as_ref().and_then(|k| k.limits.as_ref()) {
            p.size = crate::providers::fit_limits(l, &p.size);
        }
        let after = (
            p.provider.clone(),
            self.providers.disk_kind(&p.provider, p.kind.as_deref()),
        );
        if after != before
            && self
                .providers
                .get(&p.provider)
                .is_some_and(|x| x.creates_machines())
        {
            p.default_machine = None;
        }
        Ok(())
    }

    pub fn project_cwd(p: &Project) -> String {
        p.path
            .clone()
            .unwrap_or_else(|| format!("~/projects/{}", p.name))
    }

    pub fn project_stage(&self, project: ProjectId) -> Option<String> {
        self.project_stages.lock().unwrap().get(&project).cloned()
    }

    pub fn set_project_stage(&self, project: ProjectId, stage: Option<String>) {
        {
            let mut stages = self.project_stages.lock().unwrap();
            match &stage {
                Some(s) => {
                    stages.insert(project, s.clone());
                }
                None => {
                    stages.remove(&project);
                }
            }
        }
        self.publish_project_status(project);
    }

    pub fn project_setup_log(&self, project: ProjectId) -> Option<SetupLog> {
        let found = self.db.with(|c| {
            c.query_row(
                "SELECT setup_ok, setup_at, setup_ran, setup_log FROM projects WHERE id = ?1 AND setup_at IS NOT NULL",
                [project.to_string()],
                |r| {
                    Ok(SetupLog {
                        ok: r.get(0)?,
                        at: r.get(1)?,
                        setup: r.get(2)?,
                        log: r.get(3)?,
                    })
                },
            )
            .optional()
        });
        found.unwrap_or_else(|e| {
            tracing::warn!(%project, "couldn't read the project's setup log: {e:#}");
            None
        })
    }

    pub fn save_project_setup_log(&self, project: ProjectId, log: &SetupLog) {
        let saved = self.db.with(|c| {
            c.execute(
                "UPDATE projects SET setup_ok = ?2, setup_at = ?3, setup_ran = ?4, setup_log = ?5 WHERE id = ?1",
                params![project.to_string(), log.ok, log.at, log.setup, log.log],
            )
        });
        if let Err(e) = saved {
            tracing::warn!(%project, "couldn't save the project's setup log: {e:#}");
        }
        self.publish_project_status(project);
    }

    pub(crate) fn set_setup_failed(&self, project: ProjectId, tail: Option<&str>) -> Result<()> {
        self.db.with(|c| {
            c.execute(
                "UPDATE projects SET setup_failed = ?2 WHERE id = ?1",
                params![project.to_string(), tail],
            )
            .map(|_| ())
        })
    }

    pub(crate) fn take_setup_failed(&self, project: ProjectId) -> Result<Option<String>> {
        self.db.write(|tx| {
            let tail: Option<String> = tx
                .query_row(
                    "SELECT setup_failed FROM projects WHERE id = ?1",
                    [project.to_string()],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            if tail.is_some() {
                tx.execute(
                    "UPDATE projects SET setup_failed = NULL WHERE id = ?1",
                    [project.to_string()],
                )?;
            }
            Ok(tail)
        })
    }

    pub fn publish_project_status(&self, project: ProjectId) {
        self.publish(Outbound::All(HubToApp::ProjectStatus {
            project,
            stage: self.project_stage(project),
            setup: self.project_setup_log(project),
        }));
    }

    pub fn project_status_messages(&self) -> Vec<HubToApp> {
        let Ok(projects) = self.db.projects() else {
            return vec![];
        };
        projects
            .into_iter()
            .filter_map(|p| {
                let stage = self.project_stage(p.id);
                let setup = self.project_setup_log(p.id);
                (stage.is_some() || setup.is_some()).then_some(HubToApp::ProjectStatus {
                    project: p.id,
                    stage,
                    setup,
                })
            })
            .collect()
    }

    pub fn project_runtime_info(&self, project: ProjectId) -> Result<Value> {
        let p = self
            .db
            .project(project)?
            .ok_or_else(|| anyhow!("no such project"))?;
        let env_set: Vec<String> = self.project_env(&p).into_iter().map(|(k, _)| k).collect();
        let manager_env: Vec<String> = if p.trusted {
            self.trusted_env().into_iter().map(|(k, _)| k).collect()
        } else {
            vec![]
        };
        let mut tools = vec!["github.*", "threads.*", "secret.request"];
        if p.trusted {
            tools.extend(["projects.*", "machines.*", "credentials.*"]);
        }
        Ok(json!({
            "stage": self.project_stage(project),
            "setup": self.project_setup_log(project),
            "env_injected": env_set,
            "manager_env": manager_env,
            "tools": tools,
        }))
    }

    pub fn attach_repo(
        &self,
        project: ProjectId,
        github: &str,
    ) -> Result<(Project, Option<MachineId>)> {
        let mut p = self
            .db
            .project(project)?
            .ok_or_else(|| anyhow!("no such project"))?;
        let full = github.trim().trim_end_matches(".git").to_string();
        let short = full.rsplit('/').next().unwrap_or(&full).to_string();
        if !full.contains('/') {
            bail!("give the repo as owner/name");
        }
        if !p.repos.iter().any(|r| r.name == short) {
            p.repos.push(Repo {
                name: short,
                github: Some(full),
            });
            self.db.update_project(&p)?;
            self.publish_project(&p);
        }
        let awake = self
            .db
            .machines()?
            .into_iter()
            .find(|m| m.project == Some(p.id) && self.runner_connected(m.id))
            .map(|m| m.id);
        Ok((p, awake))
    }

    pub fn remove_repo(&self, project: ProjectId, name: &str) -> Result<Project> {
        let mut p = self
            .db
            .project(project)?
            .ok_or_else(|| anyhow!("no such project"))?;
        let before = p.repos.len();
        p.repos
            .retain(|r| r.name != name && r.github.as_deref() != Some(name));
        if p.repos.len() == before {
            bail!("no such repo {name}");
        }
        self.db.update_project(&p)?;
        self.publish_project(&p);
        Ok(p)
    }

    pub async fn wake_project(self: &Arc<Self>, project: ProjectId) -> Result<MachineId> {
        let p = self
            .db
            .project(project)?
            .ok_or_else(|| anyhow!("no such project"))?;
        let m = self.providers.start_for_project(self, &p).await?;
        self.prepare_paired(p.id, m).await?;
        self.compact_woke.lock().unwrap().remove(&m);
        self.touch_machine(m);
        Ok(m)
    }

    pub async fn sleep_project(self: &Arc<Self>, project: ProjectId) -> Result<()> {
        crate::lifecycle::sleep_project(self, project).await
    }

    pub fn ensure_personal_project(&self, machine: MachineId) -> Result<Project> {
        let m = self
            .db
            .machine(machine)?
            .ok_or_else(|| anyhow!("no such machine"))?;
        if m.provider != "existing" {
            bail!("{} is not a personal computer", m.name);
        }
        if matches!(
            m.status,
            MachineStatus::Destroyed | MachineStatus::Destroying
        ) {
            bail!("{} has been removed", m.name);
        }
        let existing: Option<String> = self.db.with(|c| {
            c.query_row(
                "SELECT id FROM projects WHERE personal_machine = ?1",
                [machine.to_string()],
                |r| r.get(0),
            )
            .optional()
        })?;
        if let Some(id) = existing
            && let Some(existing) = self.db.project(crate::db::uuid(id))?
        {
            return Ok(existing);
        }
        let sanitized: String = m
            .name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let base = if sanitized.trim_matches('-').is_empty() {
            "computer".to_string()
        } else {
            sanitized
        };
        let mut p = self.create_project(NewProject {
            name: base,
            machine: Some(machine),
            path: Some("~".into()),
            ..Default::default()
        })?;
        self.db.with(|c| {
            c.execute(
                "UPDATE projects SET personal_machine = ?2 WHERE id = ?1",
                params![p.id.to_string(), machine.to_string()],
            )
        })?;
        p.personal = true;
        self.publish_project(&p);
        Ok(p)
    }

    pub async fn rerun_setup(self: &Arc<Self>, project: ProjectId) -> Result<SetupLog> {
        let p = self
            .db
            .project(project)?
            .ok_or_else(|| anyhow!("no such project"))?;
        let m = self.providers.start_for_project(self, &p).await?;
        if !self.machine_prefs(m).apply_kit {
            bail!(
                "Cloud setup is off for this computer. Turn on \"Apply hub setup & kit\" in Settings › Machines."
            );
        }
        self.compact_woke.lock().unwrap().remove(&m);
        self.touch_machine(m);
        let log = crate::kit::prepare_with(self, &p, m, true).await?;
        if let Some(c) = self.runners.lock().unwrap().get_mut(&m) {
            c.prepared.insert(p.id);
        }
        Ok(log)
    }

    pub async fn delete_project(self: &Arc<Self>, project: ProjectId) -> Result<()> {
        let _ = self
            .db
            .project(project)?
            .ok_or_else(|| anyhow!("no such project"))?;
        for t in self.db.threads_in_project(project)? {
            crate::swarm::delete_workers(self, &t).await?;
        }
        for t in self.db.threads_in_project(project)? {
            self.discard_thread(&t).await?;
        }
        crate::lifecycle::reset_project(self, project).await?;
        self.project_stages.lock().unwrap().remove(&project);
        self.db.delete_project(project)?;
        self.publish(Outbound::All(HubToApp::ProjectRemoved { project }));
        Ok(())
    }
}
