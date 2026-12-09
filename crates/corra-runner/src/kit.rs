use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::files::home;

fn kit_dir() -> PathBuf {
    home().join(".corra/kit")
}

fn state_file() -> PathBuf {
    home().join(".corra/kit.applied")
}

pub struct HubAuth<'a> {
    pub url: &'a str,
    pub token: &'a str,
    pub git_token: &'a str,
    pub git_proxy: Option<&'a str>,
}

pub async fn prepare(
    root: &Path,
    repos: &[corra_proto::Repo],
    hub: HubAuth<'_>,
    setup: Option<&str>,
    kit: Option<&str>,
    env: &[(String, String)],
    force: bool,
) -> Result<Value> {
    tokio::fs::create_dir_all(root).await?;
    let mut log = String::new();
    let problems =
        crate::git::ensure_repos_with_proxy(root, hub.url, hub.git_token, hub.git_proxy, repos)
            .await;
    for p in &problems {
        log.push_str(p);
        log.push('\n');
    }
    let mut ok = problems.is_empty();
    if let Some(version) = kit
        && let Err(e) = apply(
            root,
            hub.url,
            hub.token,
            hub.git_proxy,
            version,
            setup,
            env,
            force,
            &mut log,
        )
        .await
    {
        ok = false;
        log.push_str(&format!("{e:#}\n"));
    }
    write_note(root, repos, kit.and(setup));
    Ok(json!({ "ok": ok, "log": log }))
}

fn write_note(root: &Path, repos: &[corra_proto::Repo], setup: Option<&str>) {
    if root.join(".git").exists() {
        return;
    }
    let mut note = String::new();
    if repos.len() > 1 {
        let list: Vec<String> = repos
            .iter()
            .map(|r| match &r.github {
                Some(g) => format!("`{}/` ({g})", r.name),
                None => format!("`{}/`", r.name),
            })
            .collect();
        note = format!(
            "This project holds {}. Each has its own AGENTS.md.\n",
            list.join(", ")
        );
    }
    if let Some(rules) = setup.and_then(|name| {
        std::fs::read_to_string(kit_dir().join("setups").join(name).join("AGENTS.md")).ok()
    }) {
        if !note.is_empty() {
            note.push('\n');
        }
        note.push_str(&rules);
    }
    let (agents, claude) = (root.join("AGENTS.md"), root.join("CLAUDE.md"));
    if note.is_empty() {
        let _ = std::fs::remove_file(agents);
        let _ = std::fs::remove_file(claude);
        return;
    }
    let _ = std::fs::write(agents, note);
    let _ = std::fs::write(claude, "@AGENTS.md\n");
}

#[allow(clippy::too_many_arguments)]
async fn apply(
    root: &Path,
    hub_url: &str,
    token: &str,
    git_proxy: Option<&str>,
    version: &str,
    setup: Option<&str>,
    env: &[(String, String)],
    force: bool,
    log: &mut String,
) -> Result<()> {
    let want = json!({ "version": version, "setup": setup });
    let have: Value = std::fs::read(state_file())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if !force && have == want {
        return Ok(());
    }
    if force || have["version"] != want["version"] || !kit_dir().exists() {
        download(hub_url, token).await?;
    }
    let dir = kit_dir();
    let shared = dir.join("shared");
    let project = root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut envs: Vec<(String, String)> = env.to_vec();
    envs.extend(crate::git::proxy_env_pairs(hub_url, git_proxy, None));
    envs.push(("CORRA_PROJECT".into(), project));
    envs.push((
        "CORRA_PROJECT_DIR".into(),
        root.to_string_lossy().to_string(),
    ));
    if shared.exists() {
        install_shared(&shared)?;
        let script = shared.join("setup");
        if script.exists() {
            run(&script, &shared, &envs, Duration::from_secs(15 * 60), log).await?;
        }
    }
    if let Some(name) = setup {
        let d = dir.join("setups").join(name);
        let script = d.join("setup");
        if !script.exists() {
            bail!("the setup repo has no corra/setups/{name}/setup");
        }
        run(&script, &d, &envs, Duration::from_secs(40 * 60), log).await?;
    }
    std::fs::write(state_file(), want.to_string())?;
    Ok(())
}

async fn download(hub_url: &str, token: &str) -> Result<()> {
    let r = crate::tls::hub_http_client(Some(Duration::from_secs(120)))
        .get(format!("{}/runner/kit", hub_url.trim_end_matches('/')))
        .bearer_auth(token)
        .send()
        .await?;
    if !r.status().is_success() {
        bail!("the hub answered {} for the setup kit", r.status());
    }
    let bytes = r.bytes().await?;
    let parent = home().join(".corra");
    std::fs::create_dir_all(&parent)?;
    let fresh = parent.join("kit.new");
    let _ = std::fs::remove_dir_all(&fresh);
    std::fs::create_dir_all(&fresh)?;
    tar::Archive::new(flate2::read::GzDecoder::new(&bytes[..])).unpack(&fresh)?;
    let _ = std::fs::remove_dir_all(kit_dir());
    std::fs::rename(&fresh, kit_dir())?;
    Ok(())
}

fn install_shared(shared: &Path) -> Result<()> {
    let claude = home().join(".claude");
    let gemini = home().join(".gemini");
    std::fs::create_dir_all(&claude)?;
    std::fs::create_dir_all(&gemini)?;
    let agents = shared.join("AGENTS.md");
    if agents.exists() {
        std::fs::copy(&agents, claude.join("CLAUDE.md"))?;
        std::fs::copy(&agents, gemini.join("AGENTS.md"))?;
    }
    let skills = shared.join("skills");
    link_skills(&skills, &claude.join("skills"))?;
    link_skills(&skills, &gemini.join("skills"))?;
    let path = claude.join("settings.json");
    let mut settings: Value = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({}));
    if let Some(extra) = std::fs::read(shared.join("claude-settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    {
        merge(&mut settings, &extra);
    }
    settings["disableClaudeAiConnectors"] = json!(true);
    std::fs::write(&path, serde_json::to_vec_pretty(&settings)?)?;
    Ok(())
}

fn link_skills(skills: &Path, dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    if let Ok(rd) = std::fs::read_dir(dest) {
        for e in rd.flatten() {
            let p = e.path();
            if let Ok(target) = std::fs::read_link(&p)
                && target.starts_with(kit_dir())
                && !target.exists()
            {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    if let Ok(rd) = std::fs::read_dir(skills) {
        for e in rd.flatten() {
            if !e.path().is_dir() {
                continue;
            }
            let link = dest.join(e.file_name());
            if link.symlink_metadata().is_ok() {
                if link.read_link().is_err() {
                    continue;
                }
                let _ = std::fs::remove_file(&link);
            }
            std::os::unix::fs::symlink(e.path(), &link)?;
        }
    }
    Ok(())
}

fn merge(into: &mut Value, from: &Value) {
    match (into, from) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                match a.get_mut(k) {
                    Some(existing) => merge(existing, v),
                    None => {
                        a.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for v in b {
                if !a.contains(v) {
                    a.push(v.clone());
                }
            }
        }
        (slot, v) => *slot = v.clone(),
    }
}

async fn run(
    script: &Path,
    cwd: &Path,
    env: &[(String, String)],
    limit: Duration,
    log: &mut String,
) -> Result<()> {
    log.push_str(&format!("$ {}\n", script.display()));
    let child = tokio::process::Command::new("bash")
        .arg(script)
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
        bail!(
            "{} took longer than {} minutes",
            script.display(),
            limit.as_secs() / 60
        );
    };
    let out = out?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let lines: Vec<&str> = text.lines().collect();
    log.push_str(&lines[lines.len().saturating_sub(200)..].join("\n"));
    log.push('\n');
    if !out.status.success() {
        bail!("{} exited with {}", script.display(), out.status);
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
        let err = run(&script, dir.path(), &[], Duration::from_secs(2), &mut log)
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
