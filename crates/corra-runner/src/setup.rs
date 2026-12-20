use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::runner::MachineSetup;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::paths::{expand, on_path};

pub struct HubAuth<'a> {
    pub url: &'a str,
    pub token: &'a str,
    pub git_token: &'a str,
    pub git_proxy: Option<&'a str>,
}

#[derive(Default, Serialize, Deserialize)]
struct Applied {
    #[serde(default)]
    tools: Option<String>,
    #[serde(default)]
    script: Option<String>,
}

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn prepare(setup: &MachineSetup, hub: HubAuth<'_>, force: bool) -> Result<Value> {
    let _turn = ONE_AT_A_TIME.lock().await;
    let root = expand(&setup.cwd);
    tokio::fs::create_dir_all(&root).await?;
    let state_file = crate::paths::setup_state(setup.project);
    let mut applied: Applied = std::fs::read(&state_file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut log = String::new();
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
    let env = setup_env(setup, &root, &hub);
    let mut ok = problems.is_empty();
    let ready = async {
        tools(setup, &env, force, &mut applied, &mut log).await?;
        packages(&setup.packages, &env, &mut log).await?;
        repo_tools(setup, &root, &env, &mut log).await?;
        script(setup, &root, &env, force, &mut applied, &mut log).await
    }
    .await;
    if let Err(e) = ready {
        ok = false;
        line(&mut log, &format!("{e:#}"));
    }
    let mut skills_log = vec![];
    let skills = crate::skills::apply(
        setup.skills.as_deref(),
        &crate::agents::skill_folders(),
        crate::skills::Hub {
            url: hub.url,
            token: hub.token,
        },
        &mut skills_log,
    )
    .await;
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
    if !setup.tools.is_empty() {
        env.push((
            crate::mise::SYSTEM_CONFIG.into(),
            crate::paths::project_tools(setup.project)
                .to_string_lossy()
                .to_string(),
        ));
    }
    if let Some(path) = crate::paths::with_mise_shims(std::env::var_os("PATH")) {
        env.push(("PATH".into(), path.to_string_lossy().to_string()));
    }
    env
}

async fn tools(
    setup: &MachineSetup,
    env: &[(String, String)],
    force: bool,
    applied: &mut Applied,
    log: &mut String,
) -> Result<()> {
    let file = crate::paths::project_tools(setup.project);
    if setup.tools.is_empty() {
        if file.exists() {
            std::fs::remove_file(&file)?;
        }
        applied.tools = None;
        return Ok(());
    }
    let want = crate::mise::config(&setup.tools);
    let written = std::fs::read_to_string(&file).ok();
    if !force && applied.tools.as_deref() == Some(want.as_str()) && written.as_ref() == Some(&want)
    {
        return Ok(());
    }
    let mise = on_path("mise").ok_or_else(|| {
        anyhow!(
            "this machine has no mise, so {} can't be installed",
            setup.tools.join(", ")
        )
    })?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&file, &want)?;
    run(
        &mise,
        &["install"],
        Path::new("/"),
        &crate::mise::install_env(env, &[(crate::mise::GLOBAL_CONFIG, &file)])?,
        Duration::from_secs(30 * 60),
        log,
    )
    .await?;
    applied.tools = Some(want);
    Ok(())
}

async fn installed(package: &str) -> bool {
    let name = package.split(['=', ':']).next().unwrap_or(package);
    tokio::process::Command::new("dpkg-query")
        .args(["-W", "-f=${Status}", name])
        .output()
        .await
        .is_ok_and(|o| o.status.success() && o.stdout.ends_with(b"install ok installed"))
}

async fn packages(list: &[String], env: &[(String, String)], log: &mut String) -> Result<()> {
    let mut missing: Vec<&str> = vec![];
    for p in list {
        if !installed(p).await {
            missing.push(p);
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let Some(apt) = on_path("apt-get") else {
        bail!(
            "this machine has no apt-get, so {} can't be installed",
            missing.join(", ")
        );
    };
    let mut apt = vec![apt.to_string_lossy().to_string()];
    if unsafe { libc::geteuid() } != 0 {
        let sudo = on_path("sudo").ok_or_else(|| {
            anyhow!(
                "installing {} needs root, and this machine has no sudo",
                missing.join(", ")
            )
        })?;
        apt.splice(0..0, [sudo.to_string_lossy().to_string(), "-n".into()]);
    }
    let (program, prefix) = apt.split_first().expect("apt-get is in the list");
    let program = PathBuf::from(program);
    let with = |more: &[&str]| -> Vec<String> {
        prefix
            .iter()
            .cloned()
            .chain(more.iter().map(|a| a.to_string()))
            .collect()
    };
    let update = with(&["update", "-qq"]);
    let mut install = with(&["install", "-y", "-qq", "--no-install-recommends"]);
    install.extend(missing.iter().map(|m| m.to_string()));
    let update: Vec<&str> = update.iter().map(String::as_str).collect();
    let install: Vec<&str> = install.iter().map(String::as_str).collect();
    let slash = Path::new("/");
    run(
        &program,
        &update,
        slash,
        env,
        Duration::from_secs(5 * 60),
        log,
    )
    .await?;
    run(
        &program,
        &install,
        slash,
        env,
        Duration::from_secs(20 * 60),
        log,
    )
    .await
}

async fn repo_tools(
    setup: &MachineSetup,
    root: &Path,
    env: &[(String, String)],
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
    if repos.is_empty() {
        return Ok(());
    }
    let Some(mise) = on_path("mise") else {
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
        let mut extra: Vec<(&str, &Path)> = vec![("MISE_CEILING_PATHS", ceiling)];
        let tools = crate::paths::project_tools(setup.project);
        if !setup.tools.is_empty() {
            extra.push((crate::mise::SYSTEM_CONFIG, &tools));
        }
        run(
            &mise,
            &["install"],
            &dir,
            &crate::mise::install_env(env, &extra)?,
            Duration::from_secs(30 * 60),
            log,
        )
        .await?;
    }
    Ok(())
}

async fn script(
    setup: &MachineSetup,
    root: &Path,
    env: &[(String, String)],
    force: bool,
    applied: &mut Applied,
    log: &mut String,
) -> Result<()> {
    if setup.script.trim().is_empty() {
        applied.script = None;
        return Ok(());
    }
    if !force && applied.script.as_deref() == Some(setup.script.as_str()) {
        return Ok(());
    }
    let file = crate::paths::setup_script(setup.project);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&file, &setup.script)?;
    run(
        Path::new("bash"),
        &[&file.to_string_lossy()],
        root,
        env,
        Duration::from_secs(40 * 60),
        log,
    )
    .await?;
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

    fn exits_within(pid: i32, ms: i32) -> bool {
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
        if fd < 0 {
            return true;
        }
        let mut p = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut p, 1, ms) };
        unsafe { libc::close(fd) };
        ready == 1
    }

    #[tokio::test]
    async fn a_setup_past_its_limit_is_stopped_with_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("setup.sh");
        let started = dir.path().join("started");
        std::fs::write(
            &script,
            format!(
                "sleep 600 &\necho $! > {}.tmp && mv {0}.tmp {0}\nwait\n",
                started.display()
            ),
        )
        .unwrap();
        let mut log = String::new();
        let err = run(
            Path::new("bash"),
            &[&script.to_string_lossy()],
            dir.path(),
            &[],
            Duration::from_secs(2),
            &mut log,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("took longer"), "{err:#}");
        let pid: i32 = std::fs::read_to_string(&started)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            exits_within(pid, 5_000),
            "the setup's sleep {pid} kept running"
        );
    }
}
