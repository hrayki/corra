use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use corra_proto::runner::RunnerRequest;
use corra_proto::*;
use serde::Serialize;

use crate::auth::AppState;
use crate::hub::Hub;

#[derive(Clone, Serialize)]
pub struct SetupInfo {
    pub name: String,
    pub repos: Vec<String>,
    pub env: Vec<String>,
}

pub struct Kit {
    pub repo: String,
    pub version: String,
    pub tar: Vec<u8>,
    pub setups: Vec<SetupInfo>,
}

fn lines(s: &str) -> Vec<String> {
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

fn entry_header(src: &tar::Header, size: u64) -> tar::Header {
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(src.entry_type());
    if let Ok(mode) = src.mode() {
        h.set_mode(mode);
    }
    if let Ok(mtime) = src.mtime() {
        h.set_mtime(mtime);
    }
    h.set_size(size);
    h
}

#[derive(Default)]
pub struct KitCache(std::sync::Mutex<Option<(Instant, Arc<Kit>)>>);

impl KitCache {
    pub(crate) fn get(&self) -> Option<(Instant, Arc<Kit>)> {
        self.0.lock().unwrap().clone()
    }

    pub(crate) fn keep(&self, kit: Arc<Kit>) {
        *self.0.lock().unwrap() = Some((Instant::now(), kit));
    }

    pub fn forget(&self) {
        self.0.lock().unwrap().take();
    }
}

pub async fn current(hub: &Hub) -> Result<Option<Arc<Kit>>> {
    let Some(repo) = hub.settings().setup_repo else {
        return Ok(None);
    };
    let repo = repo.trim_end_matches(".git").to_string();
    let cached = hub.cached_kit();
    if let Some((at, k)) = &cached
        && k.repo == repo
        && at.elapsed() < Duration::from_secs(60)
    {
        return Ok(Some(k.clone()));
    }
    let token = crate::github_auth::token(hub).await?;
    let gh = |url: String| {
        hub.http()
            .get(url)
            .bearer_auth(&token)
            .header("user-agent", "corra")
            .header("accept", "application/vnd.github+json")
    };
    let commits: serde_json::Value = gh(format!(
        "https://api.github.com/repos/{repo}/commits?path=corra&per_page=1"
    ))
    .send()
    .await?
    .error_for_status()?
    .json()
    .await?;
    let Some(version) = commits[0]["sha"].as_str().map(String::from) else {
        return Ok(None);
    };
    if let Some((_, k)) = cached
        && k.repo == repo
        && k.version == version
    {
        hub.keep_kit(k.clone());
        return Ok(Some(k));
    }
    let tarball = gh(format!(
        "https://api.github.com/repos/{repo}/tarball/{version}"
    ))
    .send()
    .await?
    .error_for_status()?
    .bytes()
    .await?;
    let (tar, setups) = tokio::task::spawn_blocking(move || extract(&tarball)).await??;
    let kit = Arc::new(Kit {
        repo,
        version,
        tar,
        setups,
    });
    hub.keep_kit(kit.clone());
    Ok(Some(kit))
}

pub fn extract(tarball: &[u8]) -> Result<(Vec<u8>, Vec<SetupInfo>)> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball));
    let out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(out);
    let mut setups: std::collections::BTreeMap<String, SetupInfo> = Default::default();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.to_path_buf();
        let mut parts = path.components();
        parts.next();
        let rest = parts.as_path();
        let Ok(inside) = rest.strip_prefix("corra") else {
            continue;
        };
        if inside.as_os_str().is_empty() {
            continue;
        }
        let kind = entry.header().entry_type();
        let mut data = vec![];
        if kind.is_file() {
            entry.read_to_end(&mut data)?;
        }
        let names: Vec<String> = inside
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect();
        if names.len() >= 2 && names[0] == "setups" {
            let s = setups.entry(names[1].clone()).or_insert_with(|| SetupInfo {
                name: names[1].clone(),
                repos: vec![],
                env: vec![],
            });
            if names.len() == 3 && kind.is_file() {
                let text = String::from_utf8_lossy(&data);
                match names[2].as_str() {
                    "repos" => s.repos = lines(&text),
                    "env" => s.env = lines(&text),
                    _ => {}
                }
            }
        }
        if kind.is_file() {
            let mut h = entry_header(entry.header(), data.len() as u64);
            builder.append_data(&mut h, inside, data.as_slice())?;
        } else if kind.is_dir() {
            let mut h = entry_header(entry.header(), 0);
            builder.append_data(&mut h, inside, std::io::empty())?;
        }
    }
    let tar = builder.into_inner()?.finish()?;
    Ok((tar, setups.into_values().collect()))
}

pub fn machine_setups(hub: &Hub, machine: MachineId) -> Vec<String> {
    let project = hub
        .db()
        .machine(machine)
        .ok()
        .flatten()
        .and_then(|m| m.project);
    let mut names: Vec<String> = hub
        .db()
        .projects()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.default_machine == Some(machine) || project == Some(p.id))
        .filter_map(|p| p.setup)
        .collect();
    names.sort();
    names.dedup();
    names
}

pub fn version_for(kit: &Kit, setups: &[String]) -> String {
    format!("{}+{}", kit.version, setups.join(","))
}

pub fn only(tar: &[u8], setups: &[String]) -> Result<Vec<u8>> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tar));
    let out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(out);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.to_path_buf();
        let names: Vec<String> = path
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect();
        let keep = match names.as_slice() {
            [top, ..] if top == "shared" => true,
            [top] if top == "setups" => true,
            [top, name, ..] if top == "setups" => setups.contains(name),
            _ => false,
        };
        if !keep {
            continue;
        }
        let mut data = vec![];
        entry.read_to_end(&mut data)?;
        let mut h = entry_header(entry.header(), data.len() as u64);
        builder.append_data(&mut h, &path, data.as_slice())?;
    }
    Ok(builder.into_inner()?.finish()?)
}

pub async fn serve(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let Some(machine) = s.hub.auth_machine_bearer(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    match current(&s.hub).await {
        Ok(Some(k)) => {
            let setups = machine_setups(&s.hub, machine);
            match only(&k.tar, &setups) {
                Ok(tar) => (
                    [
                        ("content-type", "application/gzip".to_string()),
                        ("x-corra-kit", version_for(&k, &setups)),
                    ],
                    tar,
                )
                    .into_response(),
                Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")).into_response(),
            }
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, format!("{e:#}")).into_response(),
    }
}

pub async fn prepare(hub: &Hub, p: &Project, machine: MachineId) -> Result<()> {
    prepare_with(hub, p, machine, false).await?;
    Ok(())
}

pub async fn prepare_with(
    hub: &Hub,
    p: &Project,
    machine: MachineId,
    force: bool,
) -> Result<SetupLog> {
    let stage = match &p.setup {
        Some(name) => format!("Cloning repos & running setup ({name})…"),
        None => "Cloning repos & preparing workspace…".into(),
    };
    hub.set_project_stage(p.id, Some(stage));
    let wants_kit = hub.machine_prefs(machine).apply_kit;
    let kit = match current(hub).await {
        Ok(k) if wants_kit => k.map(|k| version_for(&k, &machine_setups(hub, machine))),
        Ok(_) => None,
        Err(e) => {
            tracing::warn!(project = %p.name, "couldn't read the setup repo: {e:#}");
            None
        }
    };
    let result = hub
        .runner_request_timeout(
            machine,
            RunnerRequest::Prepare {
                cwd: Hub::project_cwd(p),
                repos: p.repos.clone(),
                setup: p.setup.clone(),
                kit,
                env: hub.project_env(p),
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
    let kept = all_lines[all_lines.len().saturating_sub(200)..].join("\n");
    let entry = SetupLog {
        ok,
        at: now_ms(),
        setup: p.setup.clone(),
        log: kept.clone(),
    };
    if !ok {
        tracing::warn!(project = %p.name, "setup failed: {raw_log}");
        let tail = all_lines[all_lines.len().saturating_sub(30)..].join("\n");
        hub.set_setup_failed(p.id, Some(&tail))?;
    } else {
        hub.set_setup_failed(p.id, None)?;
    }
    hub.save_project_setup_log(p.id, &entry);
    Ok(entry)
}

pub async fn setups(hub: &Hub) -> Result<Vec<SetupInfo>> {
    Ok(current(hub)
        .await?
        .map(|k| k.setups.clone())
        .unwrap_or_default())
}
