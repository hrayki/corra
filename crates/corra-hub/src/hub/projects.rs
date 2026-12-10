use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use corra_proto::app::{HubSettings, HubToApp, SkillFile};
use corra_proto::reply::ProjectRuntime;
use corra_proto::runner::{MachineSetup, RunnerRequest, Skill, SkillFileRef};
use corra_proto::*;
use rusqlite::{OptionalExtension, params};

use super::{Hub, NewProject, Outbound};
use crate::db::NewSkillFile;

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
            computer: machine.filter(|_| n.computer),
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
            rules: n.rules,
            tools: names(n.tools, "tool", tool_name)?,
            packages: names(n.packages, "package", package_name)?,
            script: n.script,
            env,
            allow_main: n.allow_main,
            trusted: n.trusted,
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
        let before = self.machine_setup(&p);
        if let Some(r) = c.repos {
            p.repos = r;
        }
        if let Some(r) = c.rules {
            p.rules = r;
        }
        if let Some(t) = c.tools {
            p.tools = names(t, "tool", tool_name)?;
        }
        if let Some(k) = c.packages {
            p.packages = names(k, "package", package_name)?;
        }
        if let Some(s) = c.script {
            p.script = s;
        }
        if let Some(e) = c.env {
            p.env = self.resolve_env(&e, c.env_by_name)?;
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
        if self.machine_setup(&p) != before {
            self.reapply_setup(p.id);
        }
        Ok(p)
    }

    pub fn set_skill(self: &Arc<Self>, name: &str, files: Vec<SkillFile>) -> Result<HubSettings> {
        let name = skill_name(name)?;
        let files = skill_files(files)?;
        let settings = self.db.set_skill(name, &files, MAX_SKILLS_BYTES)?;
        self.publish_settings(&settings);
        self.reapply_skills(None);
        Ok(settings)
    }

    pub fn delete_skill(self: &Arc<Self>, name: &str) -> Result<HubSettings> {
        let settings = self.db.delete_skill(name.trim())?;
        self.publish_settings(&settings);
        self.reapply_skills(None);
        Ok(settings)
    }

    pub fn reapply_skills(self: &Arc<Self>, only: Option<MachineId>) {
        for m in self.db.machines().unwrap_or_default() {
            if !self.runner_connected(m.id)
                || only.is_some_and(|o| o != m.id)
                || (only.is_none() && !self.machine_prefs(m.id).apply_setup)
            {
                continue;
            }
            let p = if self.makes_machine(m.id) {
                m.project.and_then(|p| self.db.project(p).ok().flatten())
            } else {
                self.computer_project(m.id).ok()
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

    pub fn reapply_setup(self: &Arc<Self>, project: ProjectId) {
        let Ok(Some(p)) = self.db.project(project) else {
            return;
        };
        let machines: Vec<MachineId> = self
            .db
            .machines()
            .unwrap_or_default()
            .into_iter()
            .filter(|m| self.runner_connected(m.id))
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
                "SELECT setup_ok, setup_at, setup_log FROM projects WHERE id = ?1 AND setup_at IS NOT NULL",
                [project.to_string()],
                |r| {
                    Ok(SetupLog {
                        ok: r.get(0)?,
                        at: r.get(1)?,
                        log: r.get(2)?,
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
                "UPDATE projects SET setup_ok = ?2, setup_at = ?3, setup_log = ?4 WHERE id = ?1",
                params![project.to_string(), log.ok, log.at, log.log],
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

    pub fn project_runtime_info(&self, project: ProjectId) -> Result<ProjectRuntime> {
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
        Ok(ProjectRuntime {
            stage: self.project_stage(project),
            setup: self.project_setup_log(project),
            env_injected: env_set,
            manager_env,
            tools: tools.into_iter().map(String::from).collect(),
        })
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
        self.used_beyond_compacting(m);
        self.touch_machine(m);
        Ok(m)
    }

    pub async fn sleep_project(self: &Arc<Self>, project: ProjectId) -> Result<()> {
        crate::lifecycle::sleep_project(self, project).await
    }

    pub fn computer_project(&self, machine: MachineId) -> Result<Project> {
        if let Some(p) = self.db.project_of_computer(machine)? {
            return Ok(p);
        }
        let m = self
            .db
            .machine(machine)?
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
        let made = self.create_project(NewProject {
            name: corra_proto::computer_project_name(&m.name),
            machine: Some(machine),
            computer: true,
            path: Some("~".into()),
            ..Default::default()
        });
        match made {
            Ok(p) => Ok(p),
            Err(e) => self.db.project_of_computer(machine)?.ok_or(e),
        }
    }

    pub async fn rerun_setup(self: &Arc<Self>, project: ProjectId) -> Result<SetupLog> {
        let p = self
            .db
            .project(project)?
            .ok_or_else(|| anyhow!("no such project"))?;
        let m = self.providers.start_for_project(self, &p).await?;
        self.used_beyond_compacting(m);
        self.touch_machine(m);
        let log = self.prepare_setup_with(&p, m, true).await?;
        self.mark_prepared(m, p.id);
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

impl Hub {
    pub fn machine_setup(&self, p: &Project) -> MachineSetup {
        let hub = self;
        MachineSetup {
            project: p.id,
            name: p.name.clone(),
            cwd: Hub::project_cwd(p),
            repos: p.repos.clone(),
            tools: p.tools.clone(),
            packages: p.packages.clone(),
            script: p.script.clone(),
            env: hub.project_env(p),
            skills: None,
        }
    }

    pub fn setup_on(&self, p: &Project, machine: MachineId) -> Result<MachineSetup> {
        let setup = self.machine_setup(p);
        if !self.machine_prefs(machine).apply_setup {
            return Ok(MachineSetup {
                tools: vec![],
                packages: vec![],
                script: String::new(),
                skills: None,
                ..setup
            });
        }
        let mut skills: Vec<Skill> = vec![];
        for f in self.db.skill_files()? {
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
        Ok(MachineSetup {
            skills: Some(skills),
            ..setup
        })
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
        let hub = self;
        hub.set_project_stage(p.id, Some("Setting up repos and tools…".into()));
        let result = hub
            .runner_request_timeout(
                machine,
                RunnerRequest::Prepare {
                    setup: Box::new(hub.setup_on(p, machine)?),
                    force,
                },
                Duration::from_secs(45 * 60),
            )
            .await;
        hub.set_project_stage(p.id, None);
        let (ok, raw_log) = match &result {
            Ok(v) if v["ok"] == true => (true, v["log"].as_str().unwrap_or_default().to_string()),
            Ok(v) => (false, v["log"].as_str().unwrap_or_default().to_string()),
            Err(e) => (false, format!("setup didn't run: {e:#}")),
        };
        let all_lines: Vec<&str> = raw_log.lines().collect();
        let entry = SetupLog {
            ok,
            at: now_ms(),
            log: all_lines[all_lines.len().saturating_sub(200)..].join("\n"),
        };
        if ok {
            hub.set_setup_failed(p.id, None)?;
        } else {
            tracing::warn!(project = %p.name, "setup failed: {raw_log}");
            let tail = all_lines[all_lines.len().saturating_sub(30)..].join("\n");
            hub.set_setup_failed(p.id, Some(&tail))?;
        }
        hub.save_project_setup_log(p.id, &entry);
        Ok(entry)
    }
}

const MAX_SKILL_FILES: usize = 500;
const MAX_SKILL_BYTES: usize = 5 << 20;
const MAX_SKILLS_BYTES: u64 = 50 << 20;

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

fn names(list: Vec<String>, what: &str, valid: fn(&str) -> bool) -> Result<Vec<String>> {
    let mut out: Vec<String> = vec![];
    for name in list.iter().flat_map(|n| n.split_whitespace()) {
        if !valid(name) {
            bail!("{name} isn't a {what} name");
        }
        if !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    }
    Ok(out)
}

fn tool_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@:/._+~-".contains(c))
}

fn package_name(name: &str) -> bool {
    let (head, version) = match name.split_once('=') {
        Some((head, version)) => (head, Some(version)),
        None => (name, None),
    };
    let (package, arch) = match head.split_once(':') {
        Some((package, arch)) => (package, Some(arch)),
        None => (head, None),
    };
    let package_ok = package.len() >= 2
        && package.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && package
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+.-".contains(c));
    let arch_ok = arch.is_none_or(|a| {
        !a.is_empty()
            && a.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    });
    let version_ok = version.is_none_or(|v| {
        v.starts_with(|c: char| c.is_ascii_digit())
            && v.chars()
                .all(|c| c.is_ascii_alphanumeric() || ".+~:-".contains(c))
    });
    package_ok && arch_ok && version_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_debian_package_names_pass_as_packages() {
        for good in [
            "ffmpeg",
            "poppler-utils",
            "libssl3t64",
            "g++",
            "python3.12-venv",
            "libc6:arm64",
            "nodejs=22.11.0-1nodesource1",
            "ca-certificates:all=20240203",
            "tzdata=1:2024a-0",
        ] {
            assert!(package_name(good), "{good}");
        }
        for bad in [
            "-o",
            "--allow-unauthenticated",
            "-oAPT::Get::AllowUnauthenticated=true",
            "x",
            "Firefox",
            "ffmpeg\"",
            "ffmpeg=",
            "ffmpeg:",
            "ffmpeg=latest",
            "./local.deb",
            "/tmp/evil.deb",
        ] {
            assert!(!package_name(bad), "{bad}");
        }
        assert!(!tool_name("-v") && !tool_name("node;rm") && tool_name("npm:@scope/pkg@1.2"));
    }
}
