use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use anyhow::{Result, bail};
use corra_proto::reply::{ChangedFile, RepoChanges};
use corra_proto::{FileChange, RepoCheckpoint, ThreadId};
use futures_util::StreamExt;
use futures_util::stream::{Buffered, Collect, Iter};
use tokio::process::Command;

pub type Checkpoints = Vec<(String, String)>;
pub type Baseline = std::sync::Arc<tokio::sync::Mutex<Checkpoints>>;

const PULL: &str = "corra pull";

pub const STALLED_FOR_A_MINUTE: [&str; 4] =
    ["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=60"];

const CLONE_BYTES: u64 = 256 << 20;

pub(crate) async fn git(repo: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String> {
    let mut c = Command::new("git");
    c.arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0");
    for (k, v) in env {
        c.env(k, v);
    }
    let out = c.output().await?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

pub fn repos(root: &Path) -> Vec<(String, PathBuf)> {
    if root.join(".git").exists() {
        return vec![(".".into(), root.to_path_buf())];
    }
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            let p = e.path();
            if p.join(".git").exists() {
                out.push((e.file_name().to_string_lossy().to_string(), p));
            }
        }
    }
    out.sort();
    out
}

#[derive(Debug, Default)]
pub struct Standing {
    pub branch: String,
    pub upstream: String,
    pub head: String,
    pub ahead: u64,
    pub behind: u64,
    pub changed: bool,
}

pub async fn standing(repo: &Path) -> Option<Standing> {
    let ahead_behind = ["rev-list", "--count", "--left-right", "HEAD...@{upstream}"];
    let counts = git(repo, &ahead_behind, &[]).await.ok()?;
    if counts.ends_with("\t0") {
        return None;
    }
    let args = [
        "status",
        "--porcelain=v2",
        "--branch",
        "--ahead-behind",
        "--untracked-files=no",
        "--ignore-submodules=all",
    ];
    let mut at = Standing::default();
    for line in git(repo, &args, &[]).await.ok()?.lines() {
        let Some(header) = line.strip_prefix("# ") else {
            at.changed = true;
            continue;
        };
        match header.split_once(' ')? {
            ("branch.oid", head) => at.head = head.into(),
            ("branch.head", branch) => at.branch = branch.into(),
            ("branch.upstream", upstream) => at.upstream = upstream.into(),
            ("branch.ab", counts) => {
                let (ahead, behind) = counts.split_once(' ')?;
                at.ahead = ahead.strip_prefix('+')?.parse().ok()?;
                at.behind = behind.strip_prefix('-')?.parse().ok()?;
            }
            _ => {}
        }
    }
    (at.behind > 0 && at.upstream.starts_with("origin/")).then_some(at)
}

pub async fn in_progress(repo: &Path) -> Option<&'static str> {
    let dir = git(repo, &["rev-parse", "--absolute-git-dir"], &[]).await;
    let dir = PathBuf::from(dir.ok()?);
    [
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase"),
        ("MERGE_HEAD", "merge"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
        ("sequencer", "cherry-pick or revert"),
        ("BISECT_LOG", "bisect"),
    ]
    .into_iter()
    .find_map(|(mark, what)| dir.join(mark).exists().then_some(what))
}

pub async fn fast_forward(repo: &Path) -> std::result::Result<(), String> {
    let args = [
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "submodule.recurse=false",
        "merge",
        "--quiet",
        "--ff-only",
        "--no-autostash",
        "--no-overwrite-ignore",
        "@{upstream}",
    ];
    let env = [("GIT_REFLOG_ACTION", PULL), ("LC_ALL", "C")];
    let Err(e) = git(repo, &args, &env).await else {
        return Ok(());
    };
    let e = e.to_string();
    tracing::warn!("couldn't fast-forward {}: {e}", repo.display());
    Err(if e.contains("untracked working tree files would be") {
        "files git doesn't track are in the way".into()
    } else if e.contains("local changes") {
        "it has uncommitted changes".into()
    } else {
        "git refused to move it".into()
    })
}

const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

pub async fn uncommitted(root: &Path) -> Vec<RepoChanges> {
    let mut out = vec![];
    for (name, path) in repos(root) {
        let base = match git(&path, &["rev-parse", "--verify", "-q", "HEAD"], &[]).await {
            Ok(h) if !h.is_empty() => h,
            _ => EMPTY_TREE.to_string(),
        };
        let mut files = vec![];
        if let Ok(stat) = git(&path, &["diff", "--numstat", "--find-renames", &base], &[]).await {
            for line in stat.lines() {
                let mut it = line.splitn(3, '\t');
                let (a, r, p) = (it.next(), it.next(), it.next());
                let Some(p) = p else { continue };
                files.push(ChangedFile {
                    path: p.to_string(),
                    added: a.and_then(|x| x.parse::<u64>().ok()).unwrap_or(0),
                    removed: r.and_then(|x| x.parse::<u64>().ok()).unwrap_or(0),
                    binary: a == Some("-"),
                    untracked: false,
                });
            }
        }
        if let Ok(list) = git(&path, &["ls-files", "--others", "--exclude-standard"], &[]).await {
            for p in list.lines().filter(|l| !l.is_empty()).take(500) {
                let file_path = path.join(p);
                let (lines, binary) = match tokio::fs::metadata(&file_path).await {
                    Ok(meta) if meta.len() > 4 << 20 => (0, true),
                    Ok(_) => match tokio::fs::read(&file_path).await {
                        Ok(bytes) if bytes.len() > 4 << 20 || bytes.contains(&0) => (0, true),
                        Ok(bytes) => (line_count(&bytes), false),
                        Err(_) => (0, false),
                    },
                    Err(_) => (0, false),
                };
                files.push(ChangedFile {
                    path: p.to_string(),
                    added: lines,
                    removed: 0,
                    binary,
                    untracked: true,
                });
            }
        }
        let branch = git(&path, &["symbolic-ref", "--short", "HEAD"], &[])
            .await
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| (base != EMPTY_TREE).then(|| base.chars().take(7).collect::<String>()));
        out.push(RepoChanges {
            repo: name,
            base,
            branch,
            files,
        });
    }
    out
}

fn line_count(bytes: &[u8]) -> u64 {
    let n = bytes.iter().filter(|b| **b == b'\n').count() as u64;
    if bytes.last().is_some_and(|b| *b != b'\n') {
        n + 1
    } else {
        n
    }
}

pub async fn snapshot(repo: &Path) -> Result<String> {
    let head = git(repo, &["rev-parse", "--verify", "-q", "HEAD"], &[])
        .await
        .ok();
    let dir = tempdir();
    std::fs::create_dir_all(&dir)?;
    let index = dir.join(format!("index-{}", uuid::Uuid::now_v7()));
    let index_s = index.to_string_lossy().to_string();
    let env = [("GIT_INDEX_FILE", index_s.as_str())];
    let result = async {
        let add = ["add", "-A", "--", "."];
        let quick = head.is_some()
            && copy_index(repo, &index).await.is_ok()
            && git(repo, &["ls-files", "-v", "-z"], &env)
                .await
                .is_ok_and(|files| {
                    files
                        .split('\0')
                        .filter(|f| !f.is_empty())
                        .all(|f| f.starts_with("H "))
                })
            && git(repo, &add, &env).await.is_ok();
        if !quick {
            if head.is_some() {
                git(repo, &["read-tree", "HEAD"], &env).await?;
            }
            git(repo, &add, &env).await?;
        }
        let tree = git(repo, &["write-tree"], &env).await?;
        let mut args = vec!["commit-tree", tree.as_str(), "-m", "corra checkpoint"];
        if let Some(h) = &head {
            args.push("-p");
            args.push(h);
        }
        git(
            repo,
            &args,
            &[
                ("GIT_AUTHOR_NAME", "corra"),
                ("GIT_AUTHOR_EMAIL", "corra@localhost"),
                ("GIT_COMMITTER_NAME", "corra"),
                ("GIT_COMMITTER_EMAIL", "corra@localhost"),
            ],
        )
        .await
    }
    .await;
    let _ = std::fs::remove_file(&index);
    result
}

async fn copy_index(repo: &Path, to: &Path) -> Result<()> {
    let from = repo.join(git(repo, &["rev-parse", "--git-path", "index"], &[]).await?);
    let written = std::fs::metadata(&from)?.modified()?;
    std::fs::copy(&from, to)?;
    std::fs::File::options()
        .write(true)
        .open(to)?
        .set_modified(written)?;
    Ok(())
}

fn tempdir() -> PathBuf {
    std::env::temp_dir().join("corra-git")
}

pub async fn changes(repo: &Path, from: &str, to: &str) -> Result<Vec<FileChange>> {
    let out = git(repo, &["diff", "--numstat", "--no-renames", from, to], &[]).await?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, '\t');
            let a = it.next()?;
            let r = it.next()?;
            let p = it.next()?;
            Some(FileChange {
                path: p.to_string(),
                added: a.parse().unwrap_or(0),
                removed: r.parse().unwrap_or(0),
            })
        })
        .collect())
}

pub async fn snapshots(root: &Path) -> Checkpoints {
    let taken = repos(root).into_iter().map(async |(name, path)| {
        let sha = snapshot(&path).await.ok()?;
        Some((name, sha))
    });
    let taken = side_by_side(taken, crate::HOST.cores).await;
    taken.into_iter().flatten().collect()
}

pub async fn checkpoint_all(
    root: &Path,
    thread: &str,
    turn: &str,
    before: &[(String, String)],
) -> Vec<RepoCheckpoint> {
    let taken = repos(root).into_iter().map(|(name, path)| {
        let prev = before.iter().find(|(n, _)| *n == name);
        checkpoint(name, path, thread, turn, prev.map(|(_, s)| s.clone()))
    });
    let taken = side_by_side(taken, crate::HOST.cores).await;
    taken.into_iter().flatten().collect()
}

async fn checkpoint(
    name: String,
    path: PathBuf,
    thread: &str,
    turn: &str,
    prev: Option<String>,
) -> Option<RepoCheckpoint> {
    let after = snapshot(&path).await.ok()?;
    let files = match &prev {
        Some(b) if *b != after => changes(&path, b, &after).await.unwrap_or_default(),
        Some(_) | None => vec![],
    };
    let keep = async |to: String, sha: &str| {
        let _ = git(
            &path,
            &["update-ref", &format!("refs/corra/{thread}/{to}"), sha],
            &[],
        )
        .await;
    };
    keep(turn.to_string(), &after).await;
    if let Some(b) = &prev {
        keep(format!("{turn}.before"), b).await;
    }
    keep("latest".into(), &after).await;
    let branch = git(&path, &["branch", "--show-current"], &[])
        .await
        .ok()
        .filter(|b| !b.is_empty());
    Some(RepoCheckpoint {
        repo: name,
        before: prev,
        after,
        branch,
        files,
    })
}

pub fn proxy_env_pairs(
    hub_url: &str,
    git_proxy: Option<&str>,
    thread: Option<ThreadId>,
) -> Vec<(String, String)> {
    config_env(proxy_entries(hub_url, git_proxy, thread))
}

pub fn session_env_pairs(
    hub_url: &str,
    git_proxy: Option<&str>,
    thread: Option<ThreadId>,
    github_sign_in: bool,
) -> Vec<(String, String)> {
    let mut entries = proxy_entries(hub_url, git_proxy, thread);
    if !github_sign_in {
        return config_env(entries);
    }
    for host in ["https://github.com", "https://gist.github.com"] {
        let key = format!("credential.{host}.helper");
        entries.push((key.clone(), String::new()));
        entries.push((key, "!gh auth git-credential".into()));
    }
    let mut env = config_env(entries);
    env.push((
        "GH_CONFIG_DIR".into(),
        crate::paths::gh_config().to_string_lossy().into_owned(),
    ));
    env
}

pub(crate) fn thread_header_key(hub_url: &str, git_proxy: Option<&str>) -> Option<String> {
    let hub = hub_url.trim_end_matches('/');
    if hub.is_empty() {
        return None;
    }
    let proxy = git_proxy
        .map(|p| p.trim_end_matches('/'))
        .filter(|p| !p.is_empty());
    Some(match proxy {
        Some(proxy) => format!("http.{proxy}/.extraHeader"),
        None => format!("http.{hub}/.extraHeader"),
    })
}

fn proxy_entries(
    hub_url: &str,
    git_proxy: Option<&str>,
    thread: Option<ThreadId>,
) -> Vec<(String, String)> {
    let hub = hub_url.trim_end_matches('/');
    if hub.is_empty() {
        return vec![];
    }
    let proxy = git_proxy
        .map(|p| p.trim_end_matches('/'))
        .filter(|p| !p.is_empty());
    let mut entries: Vec<(String, String)> = Vec::new();
    if let Some(proxy) = proxy {
        entries.push((format!("url.{proxy}/git/.insteadOf"), format!("{hub}/git/")));
        if let Some(thread) = thread {
            entries.push((
                format!("http.{proxy}/.extraHeader"),
                format!("X-Corra-Thread: {thread}"),
            ));
        }
    } else if let Some(thread) = thread {
        entries.push((
            format!("http.{hub}/.extraHeader"),
            format!("X-Corra-Thread: {thread}"),
        ));
    }
    entries
}

fn config_env(entries: Vec<(String, String)>) -> Vec<(String, String)> {
    if entries.is_empty() {
        return vec![];
    }
    let base: usize = std::env::var("GIT_CONFIG_COUNT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut out = Vec::with_capacity(1 + entries.len() * 2);
    out.push((
        "GIT_CONFIG_COUNT".to_string(),
        (base + entries.len()).to_string(),
    ));
    for (i, (k, v)) in entries.into_iter().enumerate() {
        out.push((format!("GIT_CONFIG_KEY_{}", base + i), k));
        out.push((format!("GIT_CONFIG_VALUE_{}", base + i), v));
    }
    out
}

pub fn apply_git_env(
    cmd: &mut Command,
    hub_url: &str,
    git_proxy: Option<&str>,
    thread: Option<ThreadId>,
) {
    for (k, v) in proxy_env_pairs(hub_url, git_proxy, thread) {
        cmd.env(k, v);
    }
}

pub fn repo_of_url(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let rest = rest.rsplit_once('@').map_or(rest, |(_, rest)| rest);
    let (host, path) = rest.split_once(['/', ':'])?;
    let path = path.trim_start_matches('/');
    let path = path.strip_prefix("443/").unwrap_or(path);
    if !["github.com", "www.github.com", "ssh.github.com"]
        .iter()
        .any(|h| host.eq_ignore_ascii_case(h))
    {
        return None;
    }
    let (owner, name) = path.split_once('/')?;
    (!owner.is_empty() && !name.is_empty() && !name.contains('/')).then(|| path.to_string())
}

pub async fn github_repo(dir: &Path) -> Option<String> {
    if !dir.is_dir() {
        return None;
    }
    let url = git(dir, &["config", "--get", "remote.origin.url"], &[]).await;
    repo_of_url(&url.ok()?)
}

fn hub_remote_base<'a>(remote: &'a str, gh: &str) -> Option<&'a str> {
    let gh = gh.trim().trim_matches('/').trim_end_matches(".git");
    if !gh.contains('/') {
        return None;
    }
    let trimmed = remote.trim().trim_end_matches('/');
    let no_git = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let after_scheme = ["https://", "http://"].iter().find_map(|scheme| {
        let (start, rest) = no_git.split_at_checked(scheme.len())?;
        start.eq_ignore_ascii_case(scheme).then_some(rest)
    })?;
    let (authority, _) = after_scheme.split_once('/')?;
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split_once(']')?.0
    } else {
        host_port
            .split_once(':')
            .map(|(h, _)| h)
            .unwrap_or(host_port)
    };
    if host.is_empty()
        || host.eq_ignore_ascii_case("github.com")
        || host.eq_ignore_ascii_case("www.github.com")
    {
        return None;
    }
    let suffix = format!("/git/{gh}");
    let split = no_git.len().checked_sub(suffix.len())?;
    let authority_end = no_git.len() - after_scheme.len() + authority.len();
    if split < authority_end
        || !no_git.is_char_boundary(split)
        || !no_git[split..].eq_ignore_ascii_case(&suffix)
    {
        return None;
    }
    Some(no_git[..split].trim_end_matches('/'))
}

async fn sync_existing_repo(
    dir: &Path,
    gh: &str,
    hub: &str,
    url: &str,
    key: &str,
    header: &str,
) -> Option<String> {
    if !hub.is_empty()
        && let Ok(origin) = git(dir, &["remote", "get-url", "origin"], &[]).await
        && let Some(old_base) = hub_remote_base(&origin, gh)
    {
        if origin.trim() != url
            && let Err(e) = git(dir, &["remote", "set-url", "origin", url], &[]).await
        {
            return Some(format!("couldn't update origin for {gh}: {e}"));
        }
        if old_base != hub {
            let old_key = format!("http.{old_base}/.extraHeader");
            if git(dir, &["config", "--get", &old_key], &[]).await.is_ok()
                && let Err(e) = git(dir, &["config", "--unset-all", &old_key], &[]).await
            {
                tracing::warn!("couldn't clear {old_key} in {}: {e:#}", dir.display());
            }
        }
    }
    if let Err(e) = git(dir, &["config", key, header], &[]).await {
        tracing::warn!("couldn't set {key} in {}: {e:#}", dir.display());
    }
    None
}

pub(crate) fn alone_in(root: &Path) -> Arc<tokio::sync::Mutex<()>> {
    static FOLDERS: LazyLock<std::sync::Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> =
        LazyLock::new(Default::default);
    let mut folders = FOLDERS.lock().unwrap();
    folders.retain(|_, held| Arc::strong_count(held) > 1);
    folders.entry(root.to_path_buf()).or_default().clone()
}

pub async fn ensure_repos_with_proxy(
    root: &Path,
    hub: &str,
    token: &str,
    git_proxy: Option<&str>,
    repos: &[corra_proto::Repo],
) -> Vec<String> {
    let at_once = crate::HOST.jobs(CLONE_BYTES);
    fill(root, hub, token, git_proxy, repos, at_once).await
}

async fn fill(
    root: &Path,
    hub: &str,
    token: &str,
    git_proxy: Option<&str>,
    repos: &[corra_proto::Repo],
    at_once: usize,
) -> Vec<String> {
    let folder = alone_in(root);
    let _alone = folder.lock().await;
    let hub = hub.trim_end_matches('/');
    let header = format!("Authorization: Bearer {token}");
    let whole_folder = repos.iter().any(|r| r.name == ".");
    let filling = repos
        .iter()
        .map(|r| ensure_repo(root, hub, &header, git_proxy, r));
    let at_once = if whole_folder { 1 } else { at_once };
    let problems = side_by_side(filling, at_once).await;
    problems.into_iter().flatten().collect()
}

type SideBySide<F> = Collect<Buffered<Iter<std::vec::IntoIter<F>>>, Vec<<F as Future>::Output>>;

pub(crate) fn side_by_side<F: Future>(
    jobs: impl IntoIterator<Item = F>,
    at_once: usize,
) -> SideBySide<F> {
    let jobs: Vec<F> = jobs.into_iter().collect();
    futures_util::stream::iter(jobs)
        .buffered(at_once.max(1))
        .collect()
}

async fn ensure_repo(
    root: &Path,
    hub: &str,
    header: &str,
    git_proxy: Option<&str>,
    r: &corra_proto::Repo,
) -> Option<String> {
    let gh = r.github.as_ref()?;
    let dir = if r.name == "." {
        root.to_path_buf()
    } else {
        root.join(&r.name)
    };
    let url = format!("{hub}/git/{gh}.git");
    let key = format!("http.{hub}/.extraHeader");
    if dir.join(".git").exists() {
        return sync_existing_repo(&dir, gh, hub, &url, &key, header).await;
    }
    let existed = match std::fs::read_dir(&dir).map(|mut e| e.next().is_none()) {
        Ok(false) => {
            return Some(format!(
                "{} already holds files and isn't a clone of {gh}, so Corra left it alone; move it away to have {gh} cloned there",
                dir.display()
            ));
        }
        Ok(true) => true,
        Err(_) if dir.symlink_metadata().is_ok() => {
            return Some(format!(
                "{} isn't a folder, so Corra didn't clone {gh} there",
                dir.display()
            ));
        }
        Err(_) => false,
    };
    if let Some(parent) = dir.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    let mut last = String::new();
    for attempt in 0..3 {
        if attempt > 0 {
            undo_clone(&dir, existed).await;
            tokio::time::sleep(std::time::Duration::from_secs(2 * attempt)).await;
        }
        let mut cmd = Command::new("git");
        cmd.arg("-c")
            .arg(format!("{key}={header}"))
            .args(STALLED_FOR_A_MINUTE)
            .arg("clone")
            .arg("--quiet")
            .arg(&url)
            .arg(&dir)
            .kill_on_drop(true);
        apply_git_env(&mut cmd, hub, git_proxy, None);
        match cmd.output().await {
            Ok(o) if o.status.success() => {
                let _ = git(&dir, &["config", &key, header], &[]).await;
                return None;
            }
            Ok(o) => last = String::from_utf8_lossy(&o.stderr).trim().to_string(),
            Err(e) => {
                last = format!("couldn't run git: {e}");
                break;
            }
        }
    }
    Some(format!("couldn't clone {gh}: {last}"))
}

async fn undo_clone(dir: &Path, existed: bool) {
    if !existed {
        let _ = tokio::fs::remove_dir_all(dir).await;
        return;
    }
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        let gone = match entry.file_type().await {
            Ok(t) if t.is_dir() => tokio::fs::remove_dir_all(&path).await,
            Ok(_) | Err(_) => tokio::fs::remove_file(&path).await,
        };
        if let Err(e) = gone {
            tracing::warn!("couldn't clear a failed clone from {}: {e}", path.display());
        }
    }
}

fn names(out: &str) -> impl Iterator<Item = String> {
    out.split('\0').filter(|f| !f.is_empty()).map(String::from)
}

async fn put_back(
    repo: &Path,
    source: &str,
    files: &std::collections::BTreeSet<String>,
) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let tree = git(repo, &["ls-tree", "-r", "--name-only", "-z", source], &[]).await?;
    let there: std::collections::HashSet<String> = names(&tree).collect();
    let (keep, gone): (Vec<&String>, Vec<&String>) = files.iter().partition(|f| there.contains(*f));
    let source = format!("--source={source}");
    for chunk in keep.chunks(200) {
        let mut args = vec!["restore", source.as_str(), "--worktree", "--"];
        args.extend(chunk.iter().map(|f| f.as_str()));
        git(repo, &args, &[]).await?;
    }
    for f in gone {
        let _ = tokio::fs::remove_file(repo.join(f)).await;
    }
    Ok(())
}

async fn pulls(repo: &Path) -> Vec<(String, String)> {
    let args = ["log", "--walk-reflogs", "--format=%H %gs", "HEAD"];
    let log = git(repo, &args, &[]).await.unwrap_or_default();
    let moves: Vec<(&str, &str)> = log.lines().filter_map(|l| l.split_once(' ')).collect();
    moves
        .windows(2)
        .filter(|w| w[0].1.starts_with(PULL))
        .map(|w| (w[1].0.to_string(), w[0].0.to_string()))
        .collect()
}

async fn pulled_since(
    repo: &Path,
    turns: &[(String, String)],
) -> Result<Vec<(Option<String>, std::collections::BTreeSet<String>)>> {
    let pulls = pulls(repo).await;
    if pulls.is_empty() {
        return Ok(vec![]);
    }
    let mut out = vec![];
    for (i, (_, ended)) in turns.iter().enumerate() {
        let (kept, came) = match turns.get(i + 1) {
            Some((next, _)) => (Some(next.clone()), format!("{ended}^..{next}^")),
            None => (None, format!("{ended}^..HEAD")),
        };
        let Ok(came) = git(repo, &["rev-list", &came], &[]).await else {
            continue;
        };
        let came: std::collections::HashSet<&str> = came.lines().collect();
        let mut files = std::collections::BTreeSet::new();
        for (from, to) in pulls.iter().filter(|(_, to)| came.contains(to.as_str())) {
            let args = ["diff", "--name-only", "--no-renames", "-z", from, to];
            files.extend(names(&git(repo, &args, &[]).await?));
        }
        if !files.is_empty() {
            out.push((kept, files));
        }
    }
    Ok(out)
}

pub async fn rewind_all(
    root: &Path,
    thread: &str,
    turn: &str,
    turns: &[String],
) -> Result<Vec<String>> {
    let mut done = vec![];
    let turns: Vec<String> = if turns.is_empty() {
        vec![turn.to_string()]
    } else {
        turns.to_vec()
    };
    for (name, path) in repos(root) {
        let rev = |r: String| {
            let path = path.clone();
            async move {
                git(&path, &["rev-parse", "--verify", "-q", &r], &[])
                    .await
                    .ok()
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
            }
        };
        let Some(target) = rev(format!("refs/corra/{thread}/{turn}.before")).await else {
            continue;
        };
        let mut touched = std::collections::BTreeSet::new();
        let mut spans = vec![];
        for t in &turns {
            let (Some(b), Some(a)) = (
                rev(format!("refs/corra/{thread}/{t}.before")).await,
                rev(format!("refs/corra/{thread}/{t}")).await,
            ) else {
                continue;
            };
            let out = git(
                &path,
                &["diff", "--name-only", "--no-renames", "-z", &b, &a],
                &[],
            )
            .await?;
            touched.extend(names(&out));
            spans.push((b, a));
        }
        if touched.is_empty() {
            continue;
        }
        let mut back_to = vec![(Some(target), touched)];
        for (kept, pulled) in pulled_since(&path, &spans).await? {
            let mut newer = std::collections::BTreeSet::new();
            for (_, files) in &mut back_to {
                newer.extend(files.extract_if(.., |f| pulled.contains(f)));
            }
            back_to.push((kept, newer));
        }
        for (source, files) in back_to {
            if let Some(source) = source {
                put_back(&path, &source, &files).await?;
            }
        }
        if let Ok(now) = snapshot(&path).await {
            let _ = git(
                &path,
                &["update-ref", &format!("refs/corra/{thread}/latest"), &now],
                &[],
            )
            .await;
        }
        done.push(name);
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git_sync(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_repo_with_origin(dir: &Path, origin: &str) {
        std::fs::create_dir_all(dir).unwrap();
        git_sync(dir, &["init", "-q", "-b", "main"]);
        git_sync(dir, &["remote", "add", "origin", origin]);
    }

    struct RemoteCase {
        name: &'static str,
        gh: &'static str,
        before: &'static str,
        stale_base: Option<&'static str>,
        want: &'static str,
    }

    const REMOTE_CASES: &[RemoteCase] = &[
        RemoteCase {
            name: "old-hub",
            gh: "acme/app",
            before: "https://old-hub.example.com/git/acme/app.git",
            stale_base: Some("https://old-hub.example.com"),
            want: "https://corra.example.com/git/acme/app.git",
        },
        RemoteCase {
            name: "subpath-and-case",
            gh: "acme/app",
            before: "https://old-hub.example.com/corra/git/Acme/App.git",
            stale_base: Some("https://old-hub.example.com/corra"),
            want: "https://corra.example.com/git/acme/app.git",
        },
        RemoteCase {
            name: "loopback-v4",
            gh: "acme/app",
            before: "http://127.0.0.1:7810/git/acme/app.git",
            stale_base: Some("http://127.0.0.1:7810"),
            want: "https://corra.example.com/git/acme/app.git",
        },
        RemoteCase {
            name: "already-current",
            gh: "acme/app",
            before: "https://corra.example.com/git/acme/app.git",
            stale_base: None,
            want: "https://corra.example.com/git/acme/app.git",
        },
        RemoteCase {
            name: "github-https",
            gh: "acme/app",
            before: "https://github.com/acme/app.git",
            stale_base: None,
            want: "https://github.com/acme/app.git",
        },
        RemoteCase {
            name: "github-ssh",
            gh: "acme/app",
            before: "git@github.com:acme/app.git",
            stale_base: None,
            want: "git@github.com:acme/app.git",
        },
        RemoteCase {
            name: "github-org-named-git",
            gh: "git/app",
            before: "https://github.com/git/app.git",
            stale_base: None,
            want: "https://github.com/git/app.git",
        },
        RemoteCase {
            name: "different-repo-slug",
            gh: "acme/app",
            before: "https://old-hub.example.com/git/other/repo.git",
            stale_base: None,
            want: "https://old-hub.example.com/git/other/repo.git",
        },
    ];

    #[tokio::test]
    async fn a_snapshot_holds_every_file_as_it_is_now_and_leaves_the_index_alone() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("app");
        init_repo_with_origin(&repo, "https://github.com/acme/app.git");
        let write = |name: &str, text: &str| std::fs::write(repo.join(name), text).unwrap();
        write(".gitignore", "*.log\n");
        let long_ago = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1);
        let date = |name: &str| {
            let f = std::fs::File::options().write(true).open(repo.join(name));
            f.unwrap().set_modified(long_ago).unwrap();
        };
        write("same-size", "one");
        date("same-size");
        write("gone", "x");
        write("kept.log", "a");
        git_sync(&repo, &["add", "-f", "."]);
        let first = snapshot(&repo).await.unwrap();
        assert!(git_sync(&repo, &["ls-tree", "--name-only", &first]).contains("same-size"));
        git_sync(&repo, &["commit", "-q", "-m", "start"]);
        date(".git/index");

        write("same-size", "two");
        date("same-size");
        write("kept.log", "b");
        write("new", "n");
        write("skipped.log", "s");
        std::fs::remove_file(repo.join("gone")).unwrap();
        let index = || std::fs::read(repo.join(".git/index")).unwrap();
        let before = index();
        let now = snapshot(&repo).await.unwrap();
        assert_eq!(index(), before);
        let names = git_sync(&repo, &["ls-tree", "--name-only", &now]);
        assert_eq!(
            names.lines().collect::<Vec<_>>(),
            [".gitignore", "kept.log", "new", "same-size"]
        );
        for (name, text) in [("same-size", "two"), ("kept.log", "b"), ("new", "n")] {
            assert_eq!(git_sync(&repo, &["show", &format!("{now}:{name}")]), text);
        }

        for (on, off, text) in [
            ("--assume-unchanged", "--no-assume-unchanged", "c"),
            ("--skip-worktree", "--no-skip-worktree", "d"),
        ] {
            git_sync(&repo, &["update-index", on, "kept.log"]);
            write("kept.log", text);
            let flagged = snapshot(&repo).await.unwrap();
            assert_eq!(
                git_sync(&repo, &["show", &format!("{flagged}:kept.log")]),
                text,
                "{on}"
            );
            git_sync(&repo, &["update-index", off, "kept.log"]);
        }
        write("kept.log", "b");

        std::fs::write(repo.join(".git/index"), "broken").unwrap();
        let again = snapshot(&repo).await.unwrap();
        assert_eq!(
            git_sync(&repo, &["rev-parse", &format!("{again}^{{tree}}")]),
            git_sync(&repo, &["rev-parse", &format!("{now}^{{tree}}")])
        );
    }

    #[tokio::test]
    async fn a_folder_with_files_where_a_repo_goes_is_never_cloned_over_or_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let mine = tmp.path().join("notes.md");
        std::fs::write(&mine, "my own notes").unwrap();
        let repos = vec![corra_proto::Repo {
            name: ".".into(),
            github: Some("acme/app".into()),
        }];
        let problems =
            ensure_repos_with_proxy(tmp.path(), "http://127.0.0.1:9", "cg", None, &repos).await;
        assert_eq!(std::fs::read_to_string(&mine).unwrap(), "my own notes");
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    #[tokio::test]
    async fn a_projects_repos_are_cloned_side_by_side() {
        let tmp = tempfile::tempdir().unwrap();
        let hub = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", hub.local_addr().unwrap());
        let repos = ["app", "lib"].map(|name| corra_proto::Repo {
            name: name.into(),
            github: Some(format!("acme/{name}")),
        });
        let root = tmp.path().to_path_buf();
        let filling = tokio::spawn(async move { fill(&root, &url, "", None, &repos, 2).await });
        let (one, _) = hub.accept().await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), hub.accept())
            .await
            .expect("the second clone waited for the first")
            .unwrap();
        drop(one);
        filling.abort();
    }

    #[tokio::test]
    async fn ensure_repos_rewrites_stale_hub_remotes_and_leaves_other_remotes_alone() {
        let new_hub = "https://corra.example.com";
        for case in REMOTE_CASES {
            let tmp = tempfile::tempdir().unwrap();
            let repo_dir = tmp.path().join(case.name);
            init_repo_with_origin(&repo_dir, case.before);
            if let Some(old_base) = case.stale_base {
                let old_key = format!("http.{old_base}/.extraHeader");
                git_sync(
                    &repo_dir,
                    &["config", &old_key, "Authorization: Bearer old"],
                );
            }

            let repos = vec![corra_proto::Repo {
                name: case.name.into(),
                github: Some(case.gh.into()),
            }];
            let problems =
                ensure_repos_with_proxy(tmp.path(), new_hub, "cg_new", None, &repos).await;
            assert!(problems.is_empty(), "{}: {problems:?}", case.name);
            assert_eq!(
                git_sync(&repo_dir, &["remote", "get-url", "origin"]),
                case.want,
                "{}",
                case.name
            );
            assert_eq!(
                git_sync(
                    &repo_dir,
                    &[
                        "config",
                        "--get",
                        "http.https://corra.example.com/.extraHeader"
                    ],
                ),
                "Authorization: Bearer cg_new",
                "{}",
                case.name
            );
            if let Some(old_base) = case.stale_base {
                let old_key = format!("http.{old_base}/.extraHeader");
                let status = std::process::Command::new("git")
                    .arg("-C")
                    .arg(&repo_dir)
                    .args(["config", "--get", &old_key])
                    .status()
                    .unwrap();
                assert!(
                    !status.success(),
                    "{}: stale {old_key} wasn't cleared",
                    case.name
                );
            }
        }
    }

    #[test]
    fn a_folders_github_repo_is_read_from_every_kind_of_address() {
        for url in [
            "https://github.com/acme/shop.git",
            "https://me:token@github.com/acme/shop",
            "git@github.com:acme/shop.git",
            "ssh://git@github.com/acme/shop.git",
            "ssh://git@ssh.github.com:443/acme/shop.git",
        ] {
            assert_eq!(repo_of_url(url).as_deref(), Some("acme/shop"), "{url}");
        }
        for url in [
            "https://gitlab.com/acme/shop",
            "/srv/git/shop.git",
            "https://github.com/acme",
            "https://notgithub.com/acme/shop",
        ] {
            assert_eq!(repo_of_url(url), None, "{url}");
        }
    }

    #[test]
    fn a_remote_that_isnt_a_hubs_address_is_left_alone() {
        for remote in ["/home/jérôme/shop.git", "/homes/é/shop", "é"] {
            assert_eq!(hub_remote_base(remote, "acme/shop"), None, "{remote}");
        }
        assert_eq!(
            hub_remote_base("HTTPS://hub.example/git/acme/shop.git", "acme/shop"),
            Some("HTTPS://hub.example")
        );
    }
}
