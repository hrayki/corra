use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};
use corra_proto::runner::MachineSetup;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::paths::expand;

pub struct HubAuth<'a> {
    pub url: &'a str,
    pub token: &'a str,
    pub git_token: &'a str,
    pub git_proxy: Option<&'a str>,
}

#[derive(Default, Serialize, Deserialize)]
struct Applied {
    #[serde(default)]
    script: Option<String>,
    #[serde(default)]
    tools: Option<String>,
}

static SCRIPTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

static SKILLS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn prepare(setup: &MachineSetup, hub: HubAuth<'_>, force: bool) -> Result<Value> {
    let root = expand(&setup.cwd);
    let state_file = crate::paths::setup_state(setup.project);
    let this_project = crate::git::alone_in(&state_file);
    let _alone = this_project.lock().await;
    tokio::fs::create_dir_all(&root).await?;
    let mut applied: Applied = std::fs::read(&state_file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let env = setup_env(setup, &root, &hub);
    let mut log = String::new();
    let work = async {
        let problems = crate::git::ensure_repos_with_proxy(
            &root,
            hub.url,
            hub.git_token,
            hub.git_proxy,
            &setup.repos,
        )
        .await;
        for p in &problems {
            line(&mut log, p);
        }
        let ready = async {
            repo_tools(setup, &root, &env, force, &mut applied, &mut log).await?;
            script(setup, &root, &env, force, &mut applied, &mut log).await
        }
        .await;
        if let Err(e) = &ready {
            line(&mut log, &format!("{e:#}"));
        }
        problems.is_empty() && ready.is_ok()
    };
    let mut skills_log = vec![];
    let shared = async {
        let _alone = SKILLS.lock().await;
        crate::skills::apply(
            setup.skills.as_deref(),
            &crate::agents::skill_folders(),
            crate::skills::Hub {
                url: hub.url,
                token: hub.token,
            },
            &mut skills_log,
        )
        .await
    };
    let (mut ok, skills) = tokio::join!(work, shared);
    for l in skills_log {
        line(&mut log, &l);
    }
    if let Err(e) = skills {
        ok = false;
        line(
            &mut log,
            &format!("The shared skills didn't install: {e:#}"),
        );
    }
    if let Some(dir) = state_file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&state_file, serde_json::to_vec(&applied)?)?;
    Ok(json!({ "ok": ok, "log": log }))
}

fn line(log: &mut String, text: &str) {
    log.push_str(text.trim_end());
    log.push('\n');
}

fn setup_env(setup: &MachineSetup, root: &Path, hub: &HubAuth<'_>) -> Vec<(String, String)> {
    let mut env = setup.env.clone();
    env.extend(crate::git::proxy_env_pairs(hub.url, hub.git_proxy, None));
    env.push(("CORRA_PROJECT".into(), setup.name.clone()));
    env.push((
        "CORRA_PROJECT_DIR".into(),
        root.to_string_lossy().to_string(),
    ));
    env.push(("DEBIAN_FRONTEND".into(), "noninteractive".into()));
    env.push(("MISE_YES".into(), "1".into()));
    if let Some(path) = crate::paths::with_mise_shims(std::env::var_os("PATH")) {
        env.push(("PATH".into(), path.to_string_lossy().to_string()));
    }
    env
}

async fn repo_tools(
    setup: &MachineSetup,
    root: &Path,
    env: &[(String, String)],
    force: bool,
    applied: &mut Applied,
    log: &mut String,
) -> Result<()> {
    let repos: Vec<(PathBuf, Vec<PathBuf>)> = setup
        .repos
        .iter()
        .map(|r| {
            if r.name == "." {
                root.to_path_buf()
            } else {
                root.join(&r.name)
            }
        })
        .map(|d| {
            let configs = crate::mise::configs_in(&d);
            (d, configs)
        })
        .filter(|(_, configs)| !configs.is_empty())
        .collect();
    let asked = asked_of_mise(&repos, &setup.env)?;
    if repos.is_empty() || !force && applied.tools.as_ref() == Some(&asked) {
        return Ok(());
    }
    applied.tools = None;
    let Some(mise) = crate::mise::ready().await? else {
        line(
            log,
            "This machine has no mise, so the repos' mise.toml tools weren't installed.",
        );
        return Ok(());
    };
    for (dir, configs) in repos {
        for config in &configs {
            run(
                &mise,
                &["trust", &config.to_string_lossy()],
                &dir,
                env,
                Duration::from_secs(60),
                log,
            )
            .await?;
        }
        let ceiling = dir.parent().unwrap_or(&dir);
        run(
            &mise,
            &["install"],
            &dir,
            &crate::mise::install_env(env, ceiling)?,
            Duration::from_secs(30 * 60),
            log,
        )
        .await?;
    }
    applied.tools = Some(asked);
    Ok(())
}

fn asked_of_mise(repos: &[(PathBuf, Vec<PathBuf>)], env: &[(String, String)]) -> Result<String> {
    let mut asked = serde_json::to_vec(env)?;
    for (_, configs) in repos {
        for config in configs {
            for file in [config.clone(), config.with_extension("lock")] {
                asked.extend(file.as_os_str().as_encoded_bytes());
                asked.extend(std::fs::read(&file).unwrap_or_default());
            }
        }
    }
    Ok(crate::skills::sha256_hex(&asked))
}

async fn script(
    setup: &MachineSetup,
    root: &Path,
    env: &[(String, String)],
    force: bool,
    applied: &mut Applied,
    log: &mut String,
) -> Result<()> {
    if setup.script_held {
        bail!(
            "An agent changed the setup script, so it hasn't run on this computer yet. Read it on the project's page, then press Run it."
        );
    }
    if setup.script.trim().is_empty() {
        applied.script = None;
        return crate::mise::ProjectTools::begin(setup.project)?.end(true);
    }
    if !force && applied.script.as_deref() == Some(setup.script.as_str()) {
        return Ok(());
    }
    let file = crate::paths::setup_script(setup.project);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&file, &setup.script)?;
    if setup.script.contains("mise") {
        crate::mise::ready().await?;
    }
    let _alone = SCRIPTS.lock().await;
    let tools = crate::mise::ProjectTools::begin(setup.project)?;
    let ran = run(
        Path::new("bash"),
        &["-e", &file.to_string_lossy()],
        root,
        &tools.env(env),
        Duration::from_secs(40 * 60),
        log,
    )
    .await;
    tools.end(ran.is_ok())?;
    ran?;
    applied.script = Some(setup.script.clone());
    Ok(())
}

async fn run(
    program: &Path,
    args: &[&str],
    cwd: &Path,
    env: &[(String, String)],
    limit: Duration,
    log: &mut String,
) -> Result<()> {
    let shown = std::iter::once(program.file_name().map_or_else(
        || program.display().to_string(),
        |n| n.to_string_lossy().to_string(),
    ))
    .chain(args.iter().map(|a| a.to_string()))
    .collect::<Vec<_>>()
    .join(" ");
    line(log, &format!("$ {shown}"));
    let child = tokio::process::Command::new(program)
        .args(args)
        .current_dir(cwd)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()?;
    let group = child.id().and_then(|id| i32::try_from(id).ok());
    let Ok(out) = tokio::time::timeout(limit, child.wait_with_output()).await else {
        if let Some(group) = group {
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
        let secs = limit.as_secs();
        bail!(
            "{shown} took longer than {}",
            if secs == 60 {
                "1 minute".to_string()
            } else if secs.is_multiple_of(60) {
                format!("{} minutes", secs / 60)
            } else {
                format!("{secs} seconds")
            }
        );
    };
    let out = out?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let lines: Vec<&str> = text.lines().collect();
    if !lines.is_empty() {
        line(log, &lines[lines.len().saturating_sub(200)..].join("\n"));
    }
    if !out.status.success() {
        bail!("{shown} exited with {}", out.status);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{exits, fifo, pids_written};

    #[tokio::test(start_paused = true)]
    async fn a_setup_past_its_limit_is_stopped_with_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("setup.sh");
        let started = dir.path().join("started");
        fifo(&started);
        std::fs::write(
            &script,
            format!("sleep 600 &\necho $! > {}\nwait\n", started.display()),
        )
        .unwrap();
        let limit = Duration::from_secs(1800);
        let mut pids = pids_written(&started, 1);
        let running = tokio::spawn(async move {
            let mut log = String::new();
            run(
                Path::new("bash"),
                &[&script.to_string_lossy()],
                dir.path(),
                &[],
                limit,
                &mut log,
            )
            .await
        });
        let pid = pids.recv().await.unwrap();
        let began = tokio::time::Instant::now();
        tokio::time::advance(limit).await;
        assert!(running.await.unwrap().is_err());
        let ran = tokio::time::Instant::now() - began;
        assert!(ran < limit * 2, "it ran for {ran:?}");
        assert!(exits(pid).await, "the setup's sleep {pid} kept running");
    }
}
