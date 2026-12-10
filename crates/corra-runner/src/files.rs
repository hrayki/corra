use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use corra_proto::reply::{
    DirEntry, DirListing, FileContent, FolderEntry, Folders, GitOutput, SessionFile,
};
use corra_proto::runner::RunnerRequest;
use serde_json::{Value, json};

pub fn expand(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        return home().join(rest);
    }
    if path == "~" {
        return home();
    }
    PathBuf::from(path)
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub async fn handle(
    req: RunnerRequest,
    hub_url: &str,
    token: &str,
    git_token: &str,
    sync: Option<crate::sync::SyncRef>,
) -> Result<Value> {
    handle_with_git_proxy(req, hub_url, token, git_token, None, sync).await
}

pub async fn handle_with_git_proxy(
    req: RunnerRequest,
    hub_url: &str,
    token: &str,
    git_token: &str,
    git_proxy: Option<&str>,
    sync: Option<crate::sync::SyncRef>,
) -> Result<Value> {
    match req {
        RunnerRequest::ListDir { path } => to_value(list_dir(&expand(&path)).await?),
        RunnerRequest::ReadFile { path, max_bytes } => {
            to_value(read_file(&expand(&path), max_bytes).await?)
        }
        RunnerRequest::StatFile { path } => stat_file(&expand(&path)).await,
        RunnerRequest::StreamFile { transfer, path } => {
            stream_file(hub_url, token, &transfer, expand(&path)).await
        }
        RunnerRequest::ReceiveUpload {
            transfer,
            thread,
            name,
        } => receive_upload(hub_url, token, &transfer, thread, &name).await,
        RunnerRequest::Git { cwd, args } => to_value(git(&expand(&cwd), &args).await?),
        RunnerRequest::Prepare {
            cwd,
            repos,
            setup,
            kit,
            env,
            force,
        } => {
            crate::kit::prepare(
                &expand(&cwd),
                &repos,
                crate::kit::HubAuth {
                    url: hub_url,
                    token,
                    git_token,
                    git_proxy,
                },
                setup.as_deref(),
                kit.as_deref(),
                &env,
                force,
            )
            .await
        }
        RunnerRequest::Rewind {
            cwd,
            thread,
            turn,
            turns,
        } => {
            let root = expand(&cwd);
            let done = crate::git::rewind_all(&root, &thread.to_string(), &turn, &turns).await?;
            Ok(json!({ "repos": done }))
        }
        RunnerRequest::SaveWork { cwd, thread } => match sync {
            Some(s) => {
                Ok(json!({ "repos": crate::git::save_current(&s, thread, &expand(&cwd)).await? }))
            }
            None => Ok(json!({ "repos": 0 })),
        },
        RunnerRequest::Changes { cwd } => to_value(crate::git::uncommitted(&expand(&cwd)).await),
        RunnerRequest::WorktreeAdd { cwd, dest, branch } => {
            crate::worktree::add(&expand(&cwd), &expand(&dest), &branch).await
        }
        RunnerRequest::WorktreeRemove {
            cwd,
            dest,
            branch,
            delete_branch,
            force,
        } => {
            crate::worktree::remove(&expand(&cwd), &expand(&dest), &branch, delete_branch, force)
                .await
        }
        RunnerRequest::WorkSummary { cwd } => Ok(crate::worktree::summary(&expand(&cwd)).await),
        RunnerRequest::Folders { path } => {
            to_value(tokio::task::spawn_blocking(move || folders(&path)).await?)
        }
        RunnerRequest::Title { prompt, env } => Ok(json!({
            "title": crate::agents::claude::title(&prompt, env).await?
        })),
        RunnerRequest::ClaudeSessions => to_value(claude_sessions().await?),
        RunnerRequest::ImportSession { session, cwd } => {
            tokio::task::spawn_blocking(move || import_session(&session, &cwd)).await?
        }
        RunnerRequest::Secret { name, value } => save_secret(&name, &value),
        RunnerRequest::AgentUsage { agent } => Ok(serde_json::to_value(
            crate::agents::harness(agent).usage().await?,
        )?),
        RunnerRequest::TermOpen { .. }
        | RunnerRequest::TermAttach { .. }
        | RunnerRequest::Stop { .. }
        | RunnerRequest::UpdateRunner => {
            bail!("handled elsewhere")
        }
    }
}

fn to_value<T: serde::Serialize>(v: T) -> Result<Value> {
    Ok(serde_json::to_value(v)?)
}

async fn claude_sessions() -> Result<Vec<SessionFile>> {
    let list = tokio::task::spawn_blocking(crate::agents::import::list_sessions).await?;
    Ok(list
        .into_iter()
        .map(|s| SessionFile {
            id: s.id,
            cwd: s.cwd,
            title: s.title,
            updated_at: s.updated_at,
            size: s.size,
            project: None,
        })
        .collect())
}

fn save_secret(name: &str, value: &str) -> Result<Value> {
    let dir = crate::secrets::dir();
    crate::secrets::sweep(&dir, crate::secrets::KEPT_FOR);
    let path = crate::secrets::write(&dir, name, value)?;
    Ok(json!({ "path": path.to_string_lossy() }))
}

pub(crate) fn folders(path: &str) -> Folders {
    let home = home();
    let path: PathBuf = if path.trim().is_empty() {
        home.clone()
    } else {
        expand(path.trim())
    };
    let (dir, prefix) = if path.is_dir() {
        (path.clone(), String::new())
    } else {
        (
            path.parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| home.clone()),
            path.file_name()
                .map(|f| f.to_string_lossy().to_lowercase())
                .unwrap_or_default(),
        )
    };
    let mut entries: Vec<FolderEntry> = vec![];
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !e.path().is_dir() || (name.starts_with('.') && !prefix.starts_with('.')) {
                continue;
            }
            if !prefix.is_empty() && !name.to_lowercase().starts_with(&prefix) {
                continue;
            }
            entries.push(FolderEntry {
                path: e.path().to_string_lossy().into_owned(),
                git: e.path().join(".git").exists(),
                name,
            });
        }
    }
    entries.sort_by_key(|e| e.name.to_lowercase());
    entries.truncate(200);
    Folders {
        path: dir.to_string_lossy().into_owned(),
        exists: path.is_dir(),
        git: path.join(".git").exists(),
        parent: dir.parent().map(|p| p.to_string_lossy().into_owned()),
        home: home.to_string_lossy().into_owned(),
        entries,
    }
}

fn import_session(session: &str, cwd: &Option<String>) -> Result<Value> {
    use crate::agents::import;
    let found = import::find_session(session)
        .ok_or_else(|| anyhow!("there's no Claude Code session {session} on this machine"))?;
    let target = match cwd {
        Some(c) => c.clone(),
        None if !found.cwd.is_empty() && Path::new(&found.cwd).is_dir() => found.cwd.clone(),
        None => bail!(
            "the session's folder {} isn't on this machine; pick a project",
            found.cwd
        ),
    };
    import::copy_into(&found, &expand(&target))?;
    let history = import::history(&found)?;
    Ok(json!({ "cwd": target, "title": found.title, "history": history }))
}

async fn list_dir(path: &Path) -> Result<DirListing> {
    let mut rd = tokio::fs::read_dir(path)
        .await
        .with_context(|| format!("reading {}", path.display()))?;
    let mut entries = vec![];
    while let Some(e) = rd.next_entry().await? {
        let name = e.file_name().to_string_lossy().to_string();
        let ft = e.file_type().await?;
        let meta = e.metadata().await.ok();
        entries.push(DirEntry {
            name,
            dir: ft.is_dir(),
            link: ft.is_symlink(),
            size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
        });
    }
    entries.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(DirListing {
        path: path.to_string_lossy().into_owned(),
        entries,
    })
}

async fn read_file(path: &Path, max_bytes: u64) -> Result<FileContent> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(path)
        .await
        .with_context(|| format!("reading {}", path.display()))?;
    let meta = file.metadata().await?;
    if meta.is_dir() {
        bail!("{} is a folder", path.display());
    }
    let size = meta.len();
    let cap = size.min(max_bytes).min(16 << 20) as usize;
    let mut data = Vec::with_capacity(cap);
    file.take(max_bytes).read_to_end(&mut data).await?;
    let truncated = size > max_bytes;
    let (text, base64) = match String::from_utf8(data) {
        Ok(s) => (Some(s), None),
        Err(e) => {
            use base64::Engine;
            (
                None,
                Some(base64::engine::general_purpose::STANDARD.encode(e.into_bytes())),
            )
        }
    };
    Ok(FileContent {
        path: path.to_string_lossy().into_owned(),
        size,
        truncated,
        text,
        base64,
    })
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

async fn stat_file(path: &Path) -> Result<Value> {
    let meta = tokio::fs::metadata(path)
        .await
        .with_context(|| format!("reading {}", path.display()))?;
    let dir = meta.is_dir();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("download")
        .to_string();
    Ok(json!({
        "path": path.to_string_lossy(),
        "name": name,
        "dir": dir,
        "size": (!dir).then_some(meta.len()),
    }))
}

async fn stream_file(hub_url: &str, token: &str, transfer: &str, path: PathBuf) -> Result<Value> {
    let meta = tokio::fs::metadata(&path)
        .await
        .with_context(|| format!("reading {}", path.display()))?;
    let base_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("download")
        .to_string();
    let url = format!(
        "{}/runner/download/{transfer}",
        hub_url.trim_end_matches('/')
    );
    let token = token.to_string();
    if meta.is_dir() {
        let filename = format!("{base_name}.zip");
        tokio::spawn(async move {
            let (writer, reader) = tokio::io::duplex(256 * 1024);
            let writer_sync = tokio_util::io::SyncIoBridge::new(writer);
            let zip_task = tokio::task::spawn_blocking(move || {
                crate::zipstream::write_dir_zip(&path, writer_sync)
            });
            let stream = tokio_util::io::ReaderStream::new(reader);
            let res = crate::tls::hub_http_client(None)
                .put(&url)
                .bearer_auth(&token)
                .header("content-type", "application/zip")
                .header("x-corra-filename", percent_encode(&filename))
                .body(reqwest::Body::wrap_stream(stream))
                .send()
                .await;
            if let Err(e) = res {
                tracing::warn!("failed to upload zipped download {filename}: {e:#}");
            }
            if let Ok(Err(e)) = zip_task.await {
                tracing::warn!("zip stream error for {filename}: {e}");
            }
        });
    } else {
        let file = tokio::fs::File::open(&path)
            .await
            .with_context(|| format!("opening {}", path.display()))?;
        let len = meta.len();
        let mime = mime_guess::from_path(&path)
            .first_or_octet_stream()
            .essence_str()
            .to_string();
        tokio::spawn(async move {
            let stream = tokio_util::io::ReaderStream::new(file);
            let res = crate::tls::hub_http_client(None)
                .put(&url)
                .bearer_auth(&token)
                .header("content-type", &mime)
                .header("content-length", len)
                .header("x-corra-filename", percent_encode(&base_name))
                .body(reqwest::Body::wrap_stream(stream))
                .send()
                .await;
            if let Err(e) = res {
                tracing::warn!("failed to stream download {base_name}: {e:#}");
            }
        });
    }
    Ok(json!({ "ok": true }))
}

pub fn upload_dir(thread: corra_proto::ThreadId) -> PathBuf {
    home().join(".corra/uploads").join(thread.to_string())
}

pub async fn cleanup_uploads(thread: corra_proto::ThreadId) {
    match tokio::fs::remove_dir_all(upload_dir(thread)).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(%thread, "couldn't remove the thread's uploads: {e}");
        }
        _ => {}
    }
}

fn safe_upload_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\'))
        .take(180)
        .collect();
    let trimmed = clean.trim().trim_start_matches('.');
    if trimmed.is_empty() {
        "file".to_string()
    } else {
        trimmed.to_string()
    }
}

async fn receive_upload(
    hub_url: &str,
    token: &str,
    transfer: &str,
    thread: corra_proto::ThreadId,
    raw_name: &str,
) -> Result<Value> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;

    let name = safe_upload_name(raw_name);
    let dir = upload_dir(thread);
    tokio::fs::create_dir_all(&dir).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let id = corra_proto::new_id().simple().to_string();
    let prefix = &id[id.len().saturating_sub(8)..];
    let dest = dir.join(format!("{prefix}-{name}"));
    let part = dir.join(format!(".{prefix}-{name}.part"));

    let url = format!("{}/runner/upload/{transfer}", hub_url.trim_end_matches('/'));
    let resp = crate::tls::hub_http_client(None)
        .get(&url)
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?;

    let mut file = tokio::fs::File::create(&part).await?;
    let mut stream = resp.bytes_stream();
    let mut size: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(c) => c,
            Err(e) => {
                drop(file);
                let _ = tokio::fs::remove_file(&part).await;
                return Err(e.into());
            }
        };
        if let Err(e) = file.write_all(&chunk).await {
            drop(file);
            let _ = tokio::fs::remove_file(&part).await;
            return Err(e.into());
        }
        size += chunk.len() as u64;
    }
    file.flush().await?;
    drop(file);
    tokio::fs::rename(&part, &dest).await?;
    Ok(json!({
        "name": name,
        "path": dest.to_string_lossy(),
        "size": size,
    }))
}

const GIT_READ_ONLY: &[&str] = &["status", "diff", "log", "show", "rev-parse", "ls-files"];

async fn git(cwd: &Path, args: &[String]) -> Result<GitOutput> {
    let Some(sub) = args.first() else {
        bail!("no git command")
    };
    if !GIT_READ_ONLY.contains(&sub.as_str()) {
        bail!("git {sub} isn't allowed here");
    }
    if args
        .iter()
        .any(|a| a == "--output" || a.starts_with("--output="))
    {
        bail!("git --output isn't allowed here");
    }
    let out = tokio::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .arg("--no-pager")
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .await?;
    Ok(GitOutput {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[tokio::test]
    async fn the_read_only_git_command_refuses_commands_that_write() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        run(&repo, &["init", "-q"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        run(&repo, &["add", "a.txt"]);
        run(&repo, &["commit", "-qm", "first"]);
        run(&repo, &["branch", "keep"]);
        std::fs::write(repo.join("a.txt"), "two\n").unwrap();

        let tree = dir.path().join("tree");
        let out = dir.path().join("out.patch");
        for args in [
            vec!["branch", "-D", "keep"],
            vec!["worktree", "add", tree.to_str().unwrap()],
            vec!["diff", &format!("--output={}", out.display())],
            vec!["log", "-p", "--output", out.to_str().unwrap()],
        ] {
            assert!(
                git(&repo, &strings(&args)).await.is_err(),
                "git {args:?} was allowed"
            );
        }
        run(&repo, &["rev-parse", "--verify", "-q", "keep"]);
        assert!(!tree.exists());
        assert!(!out.exists());

        let diff = git(&repo, &strings(&["diff", "--no-color"])).await.unwrap();
        assert!(diff.stdout.contains("+two"));
        let files = git(&repo, &strings(&["ls-files"])).await.unwrap();
        assert_eq!(files.stdout, "a.txt\n");
    }
}
