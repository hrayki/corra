use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use corra_proto::app::{HubSettings, HubToApp, SkillDetails, SkillFile, SkillFileDetails};
use corra_proto::reply::ProjectRuntime;
use corra_proto::runner::{MachineSetup, RunnerRequest, Skill, SkillFileRef};
use corra_proto::*;
use rusqlite::params;

use super::runner::NoAnswer;
use super::threads::Landing;
use super::{Hub, NewProject, Outbound};
use crate::db::NewSkillFile;

impl Hub {
    pub async fn default_provider(&self) -> String {
        self.providers
            .info(self)
            .await
            .into_iter()
            .find(|p| p.creates_machines && p.connected && !p.credentials.is_empty())
            .map(|p| p.name)
            .unwrap_or_else(|| self.providers.default_name().to_string())
    }

    pub async fn create_project(&self, n: NewProject) -> Result<Project> {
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
        check_project_name(&base)?;
        let projects = self.db.projects().await?;
        let mut name = base.clone();
        let mut i = 2;
        while projects.iter().any(|p| holds_name(p, &name)) {
            name = format!("{base}-{i}");
            i += 1;
        }
        let provider = match machine {
            Some(m) => {
                self.db
                    .machine(m)
                    .await?
                    .ok_or_else(|| anyhow!("no such machine"))?
                    .provider
            }
            None => match n.provider {
                Some(p) => p,
                None => self.default_provider().await,
            },
        };
        let env = self.resolve_env(&n.env, false).await?;
        let mut p = Project {
            id: new_id(),
            name,
            icon: None,
            repos,
            default_machine: machine,
            computer: machine.filter(|_| n.computer),
            provider: provider.clone(),
            kind: None,
            size: String::new(),
            size_chosen: false,
            disk_gb: None,
            settings: AgentSettings {
                permission_mode: n.permission_mode,
                ..Default::default()
            },
            path: n
                .path
                .map(|p| p.trim().trim_end_matches('/').to_string())
                .filter(|p| !p.is_empty()),
            rules: n.rules,
            script: n.script,
            script_by: ScriptBy::User,
            env,
            allow_main: n.allow_main,
            trusted: n.trusted,
            created_at: now_ms(),
        };
        self.place_project(&mut p, Some(provider), n.kind, n.size, n.disk_gb)?;
        self.db.insert_project(&p).await?;
        self.publish_project(p.id).await;
        Ok(p)
    }

    pub async fn change_project(
        self: &Arc<Self>,
        project: ProjectId,
        c: super::ProjectChange,
    ) -> Result<Project> {
        let env = match c.env {
            Some(e) => {
                let keys = self.keys_of(&e).await?;
                Some((e, keys, self.env_secrets().await?))
            }
            None => None,
        };
        if let Some(manager) = c.trusted {
            self.keep_apart_as(project, manager).await?;
        }
        let name = match c.name {
            Some(name) => Some(self.free_project_name(project, name.trim()).await?),
            None => None,
        };
        let by_agent_on = c.by_agent_on;
        let hub = self.clone();
        let (p, before) = self
            .db
            .change_project(project, move |p| {
                let before = p.clone();
                if let Some(n) = name.filter(|n| *n != p.name) {
                    p.path = Some(Hub::project_cwd(p));
                    p.name = n;
                }
                if let Some(r) = c.repos {
                    p.repos = r;
                }
                if let Some(r) = c.rules {
                    p.rules = r;
                }
                if let Some(s) = c.script {
                    if c.by_agent_on.is_none() {
                        p.script_by = ScriptBy::User;
                    } else if p.script != s {
                        p.script_by = ScriptBy::Agent;
                    }
                    p.script = s;
                }
                if let Some((change, keys, vars)) = env {
                    change.apply(&mut p.env, keys, &vars);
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
                hub.place_project(p, c.provider, c.kind, c.size, c.disk_gb)?;
                Ok(Some(before))
            })
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        self.drop_lost_access().await?;
        for m in self.db.machines().await? {
            if self.providers.ours(&before, &m) && !self.providers.ours(&p, &m) {
                self.db.set_machine_replaced(m.id, now_ms()).await?;
            }
        }
        crate::lifecycle::retire_replaced(self, p.id).await;
        self.publish_project(p.id).await;
        let setups = (
            self.machine_setup(&p).await,
            self.machine_setup(&before).await,
        );
        let same = match setups {
            (Ok(now), Ok(was)) => {
                now == MachineSetup {
                    name: now.name.clone(),
                    ..was
                }
            }
            _ => false,
        };
        if !same {
            self.reapply_setup(p.id, by_agent_on).await;
        }
        if p.trusted != before.trusted {
            self.github_recheck().await;
        }
        Ok(p)
    }

    async fn free_project_name(&self, project: ProjectId, name: &str) -> Result<String> {
        if name.is_empty() {
            bail!("a project needs a name");
        }
        check_project_name(name)?;
        let projects = self.db.projects().await?;
        if projects
            .iter()
            .any(|p| p.id != project && holds_name(p, name))
        {
            bail!("another project has the name {name}, or its folder");
        }
        Ok(name.to_string())
    }

    pub async fn set_skill(
        self: &Arc<Self>,
        name: &str,
        files: Vec<SkillFile>,
    ) -> Result<HubSettings> {
        let name = skill_name(name)?;
        let files = skill_files(files)?;
        let settings = self.db.set_skill(name, files, MAX_SKILLS_BYTES).await?;
        self.publish_settings(&settings);
        self.reapply_skills(None).await;
        Ok(settings)
    }

    pub async fn skill(&self, name: &str) -> Result<SkillDetails> {
        let name = name.trim();
        if !self.settings().agents.skills.iter().any(|s| s.name == name) {
            bail!("no skill is named {name}");
        }
        let files = self.db.skill_file_contents(name).await?;
        Ok(SkillDetails {
            name: name.to_string(),
            files: files
                .into_iter()
                .map(|f| SkillFileDetails {
                    size: f.data.len() as u64,
                    path: f.path,
                    executable: f.executable,
                    data: base64::engine::general_purpose::STANDARD.encode(f.data),
                })
                .collect(),
        })
    }

    pub async fn delete_skill(self: &Arc<Self>, name: &str) -> Result<HubSettings> {
        let settings = self.db.delete_skill(name.trim()).await?;
        self.publish_settings(&settings);
        self.reapply_skills(None).await;
        Ok(settings)
    }

    pub async fn reapply_skills(self: &Arc<Self>, only: Option<MachineId>) {
        for m in self.db.machines().await.unwrap_or_default() {
            if !self.runner_connected(m.id)
                || only.is_some_and(|o| o != m.id)
                || (only.is_none() && !self.machine_prefs(m.id).await.apply_setup)
            {
                continue;
            }
            let p = if self.makes_machine(m.id).await {
                match m.project {
                    Some(p) => self.db.project(p).await.ok().flatten(),
                    None => None,
                }
            } else {
                self.computer_project(m.id).await.ok()
            };
            let Some(p) = p else { continue };
            let hub = self.clone();
            tokio::spawn(async move {
                if let Err(e) = hub.prepare_setup(&p, m.id).await {
                    tracing::warn!(machine = %m.name, "couldn't apply the shared skills: {e:#}");
                }
            });
        }
    }

    pub async fn reapply_setup(self: &Arc<Self>, project: ProjectId, but: Option<MachineId>) {
        let Ok(Some(p)) = self.db.project(project).await else {
            return;
        };
        let machines: Vec<MachineId> = self
            .db
            .machines()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|m| self.runner_connected(m.id) && Some(m.id) != but)
            .filter(|m| m.project == Some(project) || p.default_machine == Some(m.id))
            .map(|m| m.id)
            .collect();
        for m in machines {
            let hub = self.clone();
            let p = p.clone();
            tokio::spawn(async move {
                if let Err(e) = hub.prepare_setup(&p, m).await {
                    tracing::warn!(project = %p.name, "couldn't apply the project's setup: {e:#}");
                }
            });
        }
    }

    pub fn place_project(
        &self,
        p: &mut Project,
        provider: Option<String>,
        kind: Option<String>,
        size: Option<String>,
        disk_gb: Option<u32>,
    ) -> Result<()> {
        let before = (
            p.provider.clone(),
            self.providers.disk_kind(&p.provider, p.kind.as_deref()),
        );
        let was = (p.provider.clone(), p.kind.clone());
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
        let limits = kind.as_ref().and_then(|k| k.limits.as_ref());
        let fitted = if let Some(sz) = size.filter(|s| !s.trim().is_empty()) {
            if let Some(l) = limits {
                crate::providers::check_limits(l, sz.trim())?;
            }
            p.size_chosen = true;
            match limits {
                Some(l) => crate::providers::fit_limits(l, sz.trim()),
                None => sz.trim().to_string(),
            }
        } else {
            let moves = p.size.is_empty() || was != (p.provider.clone(), p.kind.clone());
            match limits {
                _ if moves && !p.size_chosen => crate::providers::usual_size(limits),
                Some(l) => crate::providers::fit_limits(l, &p.size),
                None => p.size.clone(),
            }
        };
        let disk_gb = match disk_gb {
            Some(want) => {
                let Some(l) = limits else {
                    bail!("{} has no disk size to choose", p.provider);
                };
                if crate::providers::disk_range(l, &fitted).is_none() {
                    bail!("{} has no disk size to choose", p.provider);
                }
                crate::providers::check_disk(l, &fitted, want)?;
                Some(want)
            }
            None => match (limits, p.disk_gb) {
                (Some(l), Some(want)) => {
                    crate::providers::disk_range(l, &fitted).map(|r| want.clamp(r.min_gb, r.max_gb))
                }
                _ => None,
            },
        };
        p.size = fitted;
        p.disk_gb = disk_gb;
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

    pub async fn unpushed_work(self: &Arc<Self>, project: ProjectId) -> Result<Vec<Unpushed>> {
        let p = self
            .db
            .project(project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        let mut current = None;
        for m in self.db.machines().await? {
            if self.providers.ours(&p, &m) && !self.paired(&m) && !self.machine_gone(&m).await? {
                current = Some(m);
            }
        }
        let Some(m) = current else {
            return Ok(vec![]);
        };
        if !self.runner_connected(m.id) || self.providers.is_starting(m.id) {
            self.providers.wake_own(self, &p, &m).await?;
        }
        self.unpushed_at(m.id, Self::project_cwd(&p)).await
    }

    pub(crate) async fn unpushed_at(
        &self,
        machine: MachineId,
        root: String,
    ) -> Result<Vec<Unpushed>> {
        let ask = corra_proto::runner::RunnerRequest::Unpushed { root };
        let left = self
            .runner_request_timeout(machine, ask, std::time::Duration::from_secs(60))
            .await?;
        Ok(serde_json::from_value(left)?)
    }

    pub fn project_cwd(p: &Project) -> String {
        p.path
            .clone()
            .unwrap_or_else(|| format!("~/projects/{}", p.name))
    }

    pub fn project_stage(&self, project: ProjectId) -> Option<String> {
        self.project_stages.lock().unwrap().get(&project).cloned()
    }

    pub async fn set_project_stage(&self, project: ProjectId, stage: Option<String>) {
        self.note_project_stage(project, stage);
        self.publish_project_status(project).await;
    }

    pub(crate) fn note_project_stage(&self, project: ProjectId, stage: Option<String>) {
        let mut stages = self.project_stages.lock().unwrap();
        match stage {
            Some(s) => {
                stages.insert(project, s);
            }
            None => {
                stages.remove(&project);
            }
        }
    }

    pub async fn project_setups(&self, project: ProjectId) -> Vec<SetupLog> {
        let found = self
            .db
            .read(move |c| {
                c.prepare_cached(
                    "SELECT s.machine, s.ok, s.at, s.log, s.dismissed
                       FROM setups s JOIN machines m ON m.id = s.machine
                       JOIN projects p ON p.id = s.project
                      WHERE s.project = ?1 AND m.status <> 'destroyed'
                      ORDER BY s.machine IS p.default_machine DESC, s.at DESC",
                )?
                .query_map([project.to_string()], |r| {
                    Ok(SetupLog {
                        machine: corra_core::uuid(r.get(0)?),
                        ok: r.get(1)?,
                        at: r.get(2)?,
                        log: r.get(3)?,
                        dismissed: r.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()
            })
            .await;
        found.unwrap_or_else(|e| {
            tracing::warn!(%project, "couldn't read the project's setup logs: {e:#}");
            vec![]
        })
    }

    pub async fn save_setup(&self, project: ProjectId, log: &SetupLog) -> Result<()> {
        let log = log.to_owned();
        self.db
            .write(move |c| -> rusqlite::Result<()> {
                c.execute(
                    "INSERT INTO setups(project, machine, ok, at, log, dismissed)
                       SELECT ?1, ?2, ?3, ?4, ?5, ?6
                        WHERE EXISTS (SELECT 1 FROM projects WHERE id = ?1)
                          AND EXISTS (SELECT 1 FROM machines WHERE id = ?2)
                     ON CONFLICT(project, machine) DO UPDATE SET ok = excluded.ok, at = excluded.at,
                       log = excluded.log, dismissed = excluded.dismissed
                     WHERE NOT (excluded.ok AND setups.ok AND excluded.log = '')",
                    params![
                        project.to_string(),
                        log.machine.to_string(),
                        log.ok,
                        log.at,
                        log.log,
                        log.dismissed
                    ],
                )?;
                Ok(())
            })
            .await?;
        self.publish_project_status(project).await;
        Ok(())
    }

    pub async fn dismiss_setup_failure(
        &self,
        project: ProjectId,
        machine: MachineId,
    ) -> Result<()> {
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE setups SET dismissed = 1 WHERE project = ?1 AND machine = ?2 AND ok = 0",
                    params![project.to_string(), machine.to_string()],
                )
            })
            .await?;
        self.publish_project_status(project).await;
        Ok(())
    }

    pub async fn publish_project_status(&self, project: ProjectId) {
        let _newest_last = self.publishing.lock().await;
        self.publish(Outbound::All(HubToApp::ProjectStatus {
            project,
            stage: self.project_stage(project),
            setups: self.project_setups(project).await,
        }));
    }

    pub async fn project_status_messages(&self) -> Vec<HubToApp> {
        let Ok(projects) = self.db.projects().await else {
            return vec![];
        };
        let mut out = Vec::new();
        for p in projects {
            let stage = self.project_stage(p.id);
            let setups = self.project_setups(p.id).await;
            if stage.is_some() || !setups.is_empty() {
                out.push(HubToApp::ProjectStatus {
                    project: p.id,
                    stage,
                    setups,
                });
            }
        }
        out
    }

    pub async fn project_runtime_info(
        self: &Arc<Self>,
        project: ProjectId,
    ) -> Result<ProjectRuntime> {
        let p = self
            .db
            .project(project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        let env_set: Vec<String> = self
            .project_env(&p)
            .await?
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        Ok(ProjectRuntime {
            stage: self.project_stage(project),
            setups: self.project_setups(project).await,
            env_injected: env_set,
        })
    }

    pub async fn attach_repo(
        &self,
        project: ProjectId,
        github: &str,
    ) -> Result<(Project, Option<MachineId>)> {
        let full = github.trim().trim_end_matches(".git").to_string();
        let short = full.rsplit('/').next().unwrap_or(&full).to_string();
        if !full.contains('/') {
            bail!("give the repo as owner/name");
        }
        let changed = self
            .db
            .change_project(project, move |p| {
                if let Some(r) = p.repos.iter().find(|r| r.name == short) {
                    let same = r.github.as_ref().is_none_or(|g| g.eq_ignore_ascii_case(&full));
                    if !same {
                        bail!("this project already has another repo called {short}, and both need the folder {short}");
                    }
                    return Ok(None);
                }
                p.repos.push(Repo {
                    name: short,
                    github: Some(full),
                });
                Ok(Some(()))
            })
            .await?;
        let p = match changed {
            Some((p, ())) => {
                self.publish_project(p.id).await;
                p
            }
            None => self
                .db
                .project(project)
                .await?
                .ok_or_else(|| anyhow!("no such project"))?,
        };
        let awake = self
            .db
            .machines()
            .await?
            .into_iter()
            .find(|m| m.project == Some(p.id) && self.runner_connected(m.id))
            .map(|m| m.id);
        Ok((p, awake))
    }

    pub async fn remove_repo(self: &Arc<Self>, project: ProjectId, name: &str) -> Result<Project> {
        let gone = name.to_string();
        let (p, removed) = self
            .db
            .change_project(project, move |p| {
                let before = p.repos.len();
                p.repos
                    .retain(|r| r.name != gone && r.github.as_deref() != Some(gone.as_str()));
                Ok(Some(p.repos.len() != before))
            })
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        if !removed {
            bail!("no such repo {name}");
        }
        self.drop_lost_access().await?;
        self.publish_project(p.id).await;
        Ok(p)
    }

    pub async fn wake_project(self: &Arc<Self>, project: ProjectId) -> Result<MachineId> {
        let p = self
            .db
            .project(project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        let m = self.bring_up(&p, &Landing::Project).await?;
        self.used_beyond_compacting(m);
        self.touch_machine(m);
        Ok(m)
    }

    pub async fn sleep_project(self: &Arc<Self>, project: ProjectId) -> Result<()> {
        crate::lifecycle::sleep_project(self, project).await
    }

    pub async fn computer_project(&self, machine: MachineId) -> Result<Project> {
        if let Some(p) = self.db.project_of_computer(machine).await? {
            return Ok(p);
        }
        let m = self
            .db
            .machine(machine)
            .await?
            .ok_or_else(|| anyhow!("no such machine"))?;
        if self
            .providers
            .get(&m.provider)
            .is_none_or(|p| p.creates_machines())
        {
            bail!("{} is not a paired computer", m.name);
        }
        if matches!(
            m.status,
            MachineStatus::Destroyed | MachineStatus::Destroying
        ) {
            bail!("{} has been removed", m.name);
        }
        let made = self
            .create_project(NewProject {
                name: corra_proto::computer_project_name(&m.name),
                machine: Some(machine),
                computer: true,
                path: Some("~".into()),
                ..Default::default()
            })
            .await;
        match made {
            Ok(p) => Ok(p),
            Err(e) => self.db.project_of_computer(machine).await?.ok_or(e),
        }
    }

    pub async fn rerun_setup(
        self: &Arc<Self>,
        project: ProjectId,
        machine: Option<MachineId>,
    ) -> Result<SetupLog> {
        let mut p = self
            .db
            .project(project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        let m = match machine {
            Some(m) => m,
            None => self.providers.start_for_project(self, &p).await?,
        };
        if p.script_by == ScriptBy::Agent && self.is_paired(m).await? {
            let read = p.script.clone();
            if let Some((now, ())) = self
                .db
                .change_project(project, move |p| {
                    if p.script != read {
                        bail!("the setup script changed just now; read it again first");
                    }
                    p.script_by = ScriptBy::User;
                    Ok(Some(()))
                })
                .await?
            {
                p = now;
                self.publish_project(p.id).await;
            }
        }
        self.used_beyond_compacting(m);
        self.touch_machine(m);
        let log = self.prepare_setup_with(&p, m, true).await?;
        self.mark_prepared(m, p.id);
        Ok(log)
    }

    pub async fn delete_project(self: &Arc<Self>, project: ProjectId) -> Result<()> {
        if self.db.project(project).await?.is_none() {
            bail!("no such project");
        }
        self.settle_project(project).await?;
        crate::lifecycle::delete_with_project(self, project).await?;
        self.project_stages.lock().unwrap().remove(&project);
        self.forget_setup_locks_for_project(project);
        let kept = {
            let _icons = self.project_icons.lock().await;
            let icon = self.db.project(project).await?.and_then(|p| p.icon);
            let kept = self.db.delete_project(project).await?;
            if let (None, Some(icon)) = (&kept, icon) {
                self.release_icon(icon).await;
            }
            kept
        };
        self.publish_gone(HubToApp::ProjectRemoved { project, kept })
            .await;
        self.settle_project(project).await?;
        self.github_recheck().await;
        Ok(())
    }

    async fn settle_project(self: &Arc<Self>, project: ProjectId) -> Result<()> {
        let mut settled = vec![];
        for t in self.db.threads_in_project(project).await? {
            if self.busy(t.id).await
                && let Err(e) = self.interrupt(t.id).await
            {
                tracing::warn!(thread = %t.id, "a thread of a deleted project couldn't be stopped: {e:#}");
            }
            if t.settled_at.is_none() {
                let settled = super::ThreadChange {
                    settled: Some(true),
                    ..Default::default()
                };
                if let Err(e) = self.change_thread(t.id, settled).await {
                    if self.db.thread(t.id).await?.is_some() {
                        return Err(e);
                    }
                    continue;
                }
            }
            crate::reminders::clear_thread(self, t.id).await;
            self.release_phone(t.id).await;
            self.stop_live(&t);
            settled.push(t.id);
        }
        let hub = self.clone();
        tokio::spawn(async move {
            for thread in settled {
                crate::lifecycle::retire_thread_ephemeral(&hub, thread).await;
            }
        });
        Ok(())
    }

    pub async fn project_of(&self, t: &Thread) -> Result<Project> {
        if let Some(p) = self.db.project(t.project).await? {
            return Ok(p);
        }
        let gone = self.db.deleted_projects().await?;
        match gone.iter().find(|p| p.id == t.project) {
            Some(p) => bail!(
                "{} was deleted. Move this thread to another project to carry on",
                p.name
            ),
            None => bail!("no such project"),
        }
    }

    pub async fn set_project_icon(&self, project: ProjectId, png: Vec<u8>) -> Result<Project> {
        let _icons = self.project_icons.lock().await;
        check_project_icon(&png)?;
        let before = self
            .db
            .project(project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        let sha = self.put_blob(png).await?;
        let new_sha = sha.clone();
        let (p, _) = self
            .db
            .change_project(project, move |p| {
                p.icon = Some(new_sha);
                Ok(Some(()))
            })
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        self.publish_project(p.id).await;
        if let Some(old) = before.icon.filter(|old| old != &sha) {
            self.release_icon(old).await;
        }
        Ok(p)
    }

    pub async fn remove_project_icon(&self, project: ProjectId) -> Result<Project> {
        let _icons = self.project_icons.lock().await;
        let (p, old) = self
            .db
            .change_project(project, |p| Ok(Some(p.icon.take())))
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        self.publish_project(p.id).await;
        if let Some(old) = old {
            self.release_icon(old).await;
        }
        Ok(p)
    }

    async fn release_icon(&self, sha: String) {
        if let Err(e) = self.release_blob(sha).await {
            tracing::warn!("couldn't delete an old project icon: {e:#}");
        }
    }
}

impl Hub {
    pub async fn machine_projects(&self, machine: MachineId) -> Result<Vec<Project>> {
        let own = self.db.machine(machine).await?.and_then(|m| m.project);
        Ok(self
            .db
            .projects()
            .await?
            .into_iter()
            .filter(|p| p.default_machine == Some(machine) || own == Some(p.id))
            .collect())
    }

    pub async fn guarded_machine(&self, machine: MachineId) -> Result<Option<String>> {
        let Some(m) = self.db.machine(machine).await? else {
            return Ok(None);
        };
        let what = if self.paired(&m) {
            "a paired computer"
        } else if self.holds_github(machine).await? {
            "a machine holding the hub's GitHub sign-in"
        } else if self
            .machine_projects(machine)
            .await?
            .iter()
            .any(|p| p.trusted)
        {
            "a manager project's machine"
        } else {
            return Ok(None);
        };
        Ok(Some(format!("{} is {what}", m.name)))
    }

    async fn is_paired(&self, machine: MachineId) -> Result<bool> {
        Ok(self
            .db
            .machine(machine)
            .await?
            .is_some_and(|m| self.paired(&m)))
    }

    pub fn paired(&self, m: &Machine) -> bool {
        self.providers
            .get(&m.provider)
            .is_none_or(|p| !p.creates_machines())
    }

    pub async fn keep_apart(
        &self,
        project: ProjectId,
        manager: bool,
        machine: MachineId,
    ) -> Result<()> {
        let Some(m) = self.db.machine(machine).await? else {
            return Ok(());
        };
        if self.paired(&m) {
            return Ok(());
        }
        let managers: std::collections::HashSet<ProjectId> = self
            .db
            .projects()
            .await?
            .into_iter()
            .filter(|p| p.trusted)
            .map(|p| p.id)
            .collect();
        let clash = self.db.threads().await?.into_iter().any(|t| {
            t.machine == Some(machine)
                && t.project != project
                && t.is_open()
                && managers.contains(&t.project) != manager
        });
        if !clash {
            return Ok(());
        }
        if manager {
            bail!(
                "{} has open threads of projects that aren't managers, and a manager thread never shares a cloud machine with them; settle those threads and let their turns end, or use another machine",
                m.name
            );
        }
        bail!(
            "{} has open manager threads, and a thread of a project that isn't a manager never shares a cloud machine with them; settle those threads and let their turns end, or use another machine",
            m.name
        );
    }

    async fn keep_apart_as(&self, project: ProjectId, manager: bool) -> Result<()> {
        if self
            .db
            .project(project)
            .await?
            .is_none_or(|p| p.trusted == manager)
        {
            return Ok(());
        }
        let machines: std::collections::HashSet<MachineId> = self
            .db
            .threads_in_project(project)
            .await?
            .into_iter()
            .filter(|t| t.is_open())
            .filter_map(|t| t.machine)
            .collect();
        for m in machines {
            self.keep_apart(project, manager, m).await?;
        }
        Ok(())
    }

    pub async fn keep_thread_apart(&self, t: &Thread, machine: MachineId) -> Result<()> {
        let manager = self.db.project(t.project).await?.is_some_and(|p| p.trusted);
        self.keep_apart(t.project, manager, machine).await
    }

    pub async fn machine_setup(&self, p: &Project) -> Result<MachineSetup> {
        Ok(MachineSetup {
            project: p.id,
            name: p.name.clone(),
            cwd: Hub::project_cwd(p),
            repos: p.repos.clone(),
            script: script_of(p),
            script_held: false,
            env: self.project_env(p).await?,
            skills: None,
        })
    }

    pub async fn setup_on(&self, p: &Project, machine: MachineId) -> Result<MachineSetup> {
        let setup = self.machine_setup(p);
        if !self.machine_prefs(machine).await.apply_setup {
            return Ok(MachineSetup {
                script: String::new(),
                skills: None,
                ..setup.await?
            });
        }
        let held = p.script_by == ScriptBy::Agent && self.is_paired(machine).await?;
        let mut skills: Vec<Skill> = vec![];
        for f in self.db.skill_files().await? {
            let file = SkillFileRef {
                path: f.path,
                sha256: f.sha256,
                size: f.size,
                executable: f.executable,
            };
            match skills.last_mut() {
                Some(s) if s.name == f.skill => s.files.push(file),
                _ => skills.push(Skill {
                    name: f.skill,
                    files: vec![file],
                }),
            }
        }
        let mut setup = setup.await?;
        setup.skills = Some(skills);
        if held {
            setup.script = String::new();
            setup.script_held = true;
        }
        Ok(setup)
    }

    pub async fn prepare_setup(&self, p: &Project, machine: MachineId) -> Result<()> {
        self.prepare_setup_with(p, machine, false).await?;
        Ok(())
    }

    pub async fn prepare_setup_with(
        &self,
        p: &Project,
        machine: MachineId,
        force: bool,
    ) -> Result<SetupLog> {
        let lock = self.setup_lock(machine, p.id);
        let _setup = lock.lock().await;
        Ok(self.prepare_setup_locked(p, machine, force).await?.0)
    }

    pub(super) async fn prepare_setup_locked(
        &self,
        p: &Project,
        machine: MachineId,
        force: bool,
    ) -> Result<(SetupLog, bool)> {
        let hub = self;
        if hub.makes_machine(machine).await {
            hub.providers.owe_setup(machine);
        }
        hub.current_runner(machine, p.id).await?;
        hub.set_project_stage(p.id, Some("Setting up repos and tools…".into()))
            .await;
        let result = hub
            .runner_request_timeout(
                machine,
                RunnerRequest::Prepare {
                    setup: Box::new(hub.setup_on(p, machine).await?),
                    force,
                },
                Duration::from_secs(45 * 60),
            )
            .await;
        hub.set_project_stage(p.id, None).await;
        let ran = !matches!(&result, Err(e) if e.downcast_ref() == Some(&NoAnswer::Gone));
        if ran {
            hub.providers.setup_ran(machine);
        }
        let (ok, raw_log) = match &result {
            Ok(v) if v["ok"] == true => (true, v["log"].as_str().unwrap_or_default().to_string()),
            Ok(v) => (false, v["log"].as_str().unwrap_or_default().to_string()),
            Err(e) => (false, format!("setup didn't run: {e:#}")),
        };
        let all_lines: Vec<&str> = raw_log.lines().collect();
        let entry = SetupLog {
            machine,
            ok,
            at: now_ms(),
            log: all_lines[all_lines.len().saturating_sub(200)..].join("\n"),
            dismissed: false,
        };
        if !ok {
            tracing::warn!(project = %p.name, "setup failed: {raw_log}");
        }
        hub.save_setup(p.id, &entry).await?;
        Ok((entry, ran))
    }
}

pub const MAX_PROJECT_ICON_BYTES: usize = 2 << 20;

pub(crate) fn check_project_icon(png: &[u8]) -> Result<()> {
    if png.len() > MAX_PROJECT_ICON_BYTES {
        bail!("a project icon is at most 2 MB");
    }
    const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if png.len() < 24 || &png[..8] != SIGNATURE || &png[12..16] != b"IHDR" {
        bail!("a project icon must be a PNG image");
    }
    let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    if (width, height) != (128, 128) {
        bail!("a project icon must be 128 by 128 pixels");
    }
    Ok(())
}

const MAX_SKILL_FILES: usize = 500;
const MAX_SKILL_BYTES: usize = 5 << 20;
const MAX_SKILLS_BYTES: u64 = 50 << 20;

fn check_project_name(name: &str) -> Result<()> {
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        bail!("a project name may use letters, digits, '-', '_' and '.'");
    }
    Ok(())
}

fn holds_name(p: &Project, name: &str) -> bool {
    p.name == name || Hub::project_cwd(p) == format!("~/projects/{name}")
}

fn skill_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty()
        || name.len() > 64
        || name.starts_with('.')
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    {
        bail!("a skill's name is up to 64 letters, digits, '.', '_' and '-', like code-review");
    }
    if ["synced", "anthropic-skills"].contains(&name.to_ascii_lowercase().as_str()) {
        bail!("{name} is a name agents keep for themselves");
    }
    Ok(name)
}

fn skill_files(files: Vec<SkillFile>) -> Result<Vec<NewSkillFile>> {
    if files.len() > MAX_SKILL_FILES {
        bail!("a skill holds at most {MAX_SKILL_FILES} files");
    }
    let mut out: Vec<NewSkillFile> = vec![];
    let mut total = 0;
    for f in files {
        let path = f.path.trim_start_matches("./").to_string();
        let parts: Vec<&str> = path.split('/').collect();
        if parts
            .iter()
            .any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains(['\\', '\0']))
        {
            bail!("{} isn't a path inside the skill's folder", f.path);
        }
        let data = base64::engine::general_purpose::STANDARD
            .decode(f.data.as_bytes())
            .map_err(|_| anyhow!("{path} didn't arrive whole"))?;
        total += data.len();
        if total > MAX_SKILL_BYTES {
            bail!("a skill holds at most {} MB", MAX_SKILL_BYTES >> 20);
        }
        if out.iter().any(|o| {
            o.path == path
                || o.path.starts_with(&format!("{path}/"))
                || path.starts_with(&format!("{}/", o.path))
        }) {
            bail!("{path} is in the skill twice");
        }
        out.push(NewSkillFile {
            path,
            executable: f.executable,
            data,
        });
    }
    if !out.iter().any(|f| f.path == "SKILL.md") {
        bail!("a skill needs a SKILL.md at the top of its folder");
    }
    Ok(out)
}

fn script_of(p: &Project) -> String {
    if p.trusted {
        format!("mise use -g gh@latest\n{}", p.script)
    } else {
        p.script.clone()
    }
}
