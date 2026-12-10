use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use corra_proto::reply::{ChangedFile, RepoChanges};
use corra_proto::{FileChange, RepoCheckpoint, ThreadId};
use tokio::process::Command;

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
        if head.is_some() {
            git(repo, &["read-tree", "HEAD"], &env).await?;
        }
        git(repo, &["add", "-A", "--", "."], &env).await?;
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

pub async fn checkpoint_all(
    root: &Path,
    thread: &str,
    turn: &str,
    before: &[(String, String)],
) -> Vec<RepoCheckpoint> {
    let mut out = vec![];
    for (name, path) in repos(root) {
        let Ok(after) = snapshot(&path).await else {
            continue;
        };
        let prev = before
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, s)| s.clone());
        let files = match &prev {
            Some(b) if *b != after => changes(&path, b, &after).await.unwrap_or_default(),
            Some(_) => vec![],
            None => vec![],
        };
        let _ = git(
            &path,
            &["update-ref", &format!("refs/corra/{thread}/{turn}"), &after],
            &[],
        )
        .await;
        if let Some(b) = &prev {
            let _ = git(
                &path,
                &[
                    "update-ref",
                    &format!("refs/corra/{thread}/{turn}.before"),
                    b,
                ],
                &[],
            )
            .await;
        }
        let _ = git(
            &path,
            &["update-ref", &format!("refs/corra/{thread}/latest"), &after],
            &[],
        )
        .await;
        let branch = git(&path, &["branch", "--show-current"], &[])
            .await
            .ok()
            .filter(|b| !b.is_empty());
        out.push(RepoCheckpoint {
            repo: name,
            before: prev,
            after,
            branch,
            files,
        });
    }
    out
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

pub fn thread_header_env(cmd: &mut Command, hub_url: &str, thread: ThreadId) {
    apply_git_env(cmd, hub_url, None, Some(thread));
}

pub async fn ensure_repos(
    root: &Path,
    hub: &str,
    token: &str,
    repos: &[corra_proto::Repo],
) -> Vec<String> {
    ensure_repos_with_proxy(root, hub, token, None, repos).await
}

fn hub_remote_base<'a>(remote: &'a str, gh: &str) -> Option<&'a str> {
    let gh = gh.trim().trim_matches('/').trim_end_matches(".git");
    if !gh.contains('/') {
        return None;
    }
    let trimmed = remote.trim().trim_end_matches('/');
    let no_git = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let after_scheme = if no_git.len() >= 8 && no_git[..8].eq_ignore_ascii_case("https://") {
        &no_git[8..]
    } else if no_git.len() >= 7 && no_git[..7].eq_ignore_ascii_case("http://") {
        &no_git[7..]
    } else {
        return None;
    };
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

pub async fn ensure_repos_with_proxy(
    root: &Path,
    hub: &str,
    token: &str,
    git_proxy: Option<&str>,
    repos: &[corra_proto::Repo],
) -> Vec<String> {
    let mut problems = vec![];
    let hub = hub.trim_end_matches('/');
    let header = format!("Authorization: Bearer {token}");
    for r in repos {
        let Some(gh) = &r.github else { continue };
        let dir = if r.name == "." {
            root.to_path_buf()
        } else {
            root.join(&r.name)
        };
        let url = format!("{hub}/git/{gh}.git");
        let key = format!("http.{hub}/.extraHeader");
        if dir.join(".git").exists() {
            if let Some(problem) = sync_existing_repo(&dir, gh, hub, &url, &key, &header).await {
                problems.push(problem);
            }
            continue;
        }
        let existed = match std::fs::read_dir(&dir).map(|mut e| e.next().is_none()) {
            Ok(false) => {
                problems.push(format!(
                    "{} already holds files and isn't a clone of {gh}, so corra left it alone; move it away to have {gh} cloned there",
                    dir.display()
                ));
                continue;
            }
            Ok(true) => true,
            Err(_) if dir.symlink_metadata().is_ok() => {
                problems.push(format!(
                    "{} isn't a folder, so corra didn't clone {gh} there",
                    dir.display()
                ));
                continue;
            }
            Err(_) => false,
        };
        if let Some(parent) = dir.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        let mut last = String::new();
        let mut done = false;
        for attempt in 0..3 {
            if attempt > 0 {
                undo_clone(&dir, existed).await;
                tokio::time::sleep(std::time::Duration::from_secs(2 * attempt)).await;
            }
            let mut cmd = Command::new("git");
            cmd.arg("-c")
                .arg(format!("{key}={header}"))
                .arg("clone")
                .arg("--quiet")
                .arg(&url)
                .arg(&dir);
            apply_git_env(&mut cmd, hub, git_proxy, None);
            let out = cmd.output().await;
            match out {
                Ok(o) if o.status.success() => {
                    let _ = git(&dir, &["config", &key, &header], &[]).await;
                    done = true;
                    break;
                }
                Ok(o) => last = String::from_utf8_lossy(&o.stderr).trim().to_string(),
                Err(e) => {
                    last = format!("couldn't run git: {e}");
                    break;
                }
            }
        }
        if !done {
            problems.push(format!("couldn't clone {gh}: {last}"));
        }
    }
    problems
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

fn work_name(repo: &str) -> String {
    if repo == "." {
        "_root".into()
    } else {
        repo.replace('/', "_")
    }
}

pub async fn save_work(
    sync: &crate::sync::Syncer,
    thread: corra_proto::ThreadId,
    root: &Path,
    repos: &[RepoCheckpoint],
) -> Result<()> {
    for r in repos {
        let path = if r.repo == "." {
            root.to_path_buf()
        } else {
            root.join(&r.repo)
        };
        let mut refs = thread_refs(&path, &thread.to_string()).await;
        if refs.is_empty() {
            refs.push(format!("refs/corra/{thread}/latest"));
        }
        let has_remote = !git(&path, &["remote"], &[])
            .await
            .unwrap_or_default()
            .trim()
            .is_empty();
        let file = tempdir().join(format!("work-{}.bundle", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(tempdir())?;
        let file_s = file.to_string_lossy().to_string();
        let mut args = vec!["bundle", "create", "-q", file_s.as_str()];
        args.extend(refs.iter().map(String::as_str));
        if has_remote {
            args.extend(["--not", "--remotes"]);
        }
        let made = git(&path, &args, &[]).await;
        let data = match made {
            Ok(_) => tokio::fs::read(&file).await?,
            Err(e) => {
                let _ = std::fs::remove_file(&file);
                return Err(e);
            }
        };
        let _ = std::fs::remove_file(&file);
        let head = git(&path, &["rev-parse", &format!("{}^", r.after)], &[])
            .await
            .ok();
        let name = work_name(&r.repo);
        sync.put_file(thread, &format!("work/{name}.bundle"), data)
            .await?;
        let meta = serde_json::json!({ "repo": r.repo, "branch": r.branch, "head": head, "wip": r.after, "origin": origin_slug(&path).await });
        sync.put_file(
            thread,
            &format!("work/{name}.json"),
            meta.to_string().into_bytes(),
        )
        .await?;
    }
    Ok(())
}

async fn thread_refs(path: &Path, thread: &str) -> Vec<String> {
    git(
        path,
        &[
            "for-each-ref",
            "--format=%(refname)",
            &format!("refs/corra/{thread}/"),
        ],
        &[],
    )
    .await
    .map(|o| {
        o.lines()
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect()
    })
    .unwrap_or_default()
}

async fn repo_for(root: &Path, meta: &serde_json::Value) -> Option<PathBuf> {
    let repo = meta["repo"].as_str().unwrap_or(".");
    let path = if repo == "." {
        root.to_path_buf()
    } else {
        root.join(repo)
    };
    if path.join(".git").exists() {
        return Some(path);
    }
    let want = meta["origin"].as_str()?;
    for (_, candidate) in repos(root) {
        if origin_slug(&candidate).await.as_deref() == Some(want) {
            return Some(candidate);
        }
    }
    None
}

async fn fetch_bundle(
    path: &Path,
    bundle: &[u8],
    thread: ThreadId,
    hub_url: &str,
    git_proxy: Option<&str>,
) -> Result<()> {
    std::fs::create_dir_all(tempdir())?;
    let file = tempdir().join(format!("restore-{}.bundle", uuid::Uuid::now_v7()));
    tokio::fs::write(&file, bundle).await?;
    let file_s = file.to_string_lossy().to_string();
    let pairs = proxy_env_pairs(hub_url, git_proxy, Some(thread));
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let _ = git(path, &["fetch", "-q", "origin"], &refs).await;
    let spec = format!("+refs/corra/{thread}/*:refs/corra/{thread}/*");
    let fetched = git(path, &["fetch", "-q", &file_s, &spec], &[]).await;
    let _ = std::fs::remove_file(&file);
    fetched.map(|_| ())
}

pub async fn restore_work_with_proxy(
    sync: &crate::sync::Syncer,
    thread: corra_proto::ThreadId,
    root: &Path,
    hub_url: &str,
    git_proxy: Option<&str>,
) -> Result<Vec<String>> {
    restore_work_checked_with_proxy(sync, thread, root, false, hub_url, git_proxy).await
}

pub async fn origin_slug(repo: &Path) -> Option<String> {
    let url = git(repo, &["remote", "get-url", "origin"], &[])
        .await
        .ok()?;
    let url = url.trim().trim_end_matches('/').trim_end_matches(".git");
    let tail = if let Some(i) = url.find("/git/") {
        &url[i + 5..]
    } else {
        let i = url.find("github.com")?;
        url[i + 10..].trim_start_matches([':', '/'])
    };
    let mut parts = tail.split('/');
    let (o, r) = (parts.next()?, parts.next()?);
    Some(format!("{o}/{r}").to_lowercase())
}

pub async fn save_current(
    sync: &crate::sync::Syncer,
    thread: corra_proto::ThreadId,
    root: &Path,
) -> Result<usize> {
    let mut cps = vec![];
    for (name, path) in repos(root) {
        let Ok(after) = snapshot(&path).await else {
            continue;
        };
        let _ = git(
            &path,
            &["update-ref", &format!("refs/corra/{thread}/latest"), &after],
            &[],
        )
        .await;
        let branch = git(&path, &["branch", "--show-current"], &[])
            .await
            .ok()
            .filter(|b| !b.is_empty());
        cps.push(RepoCheckpoint {
            repo: name,
            before: None,
            after,
            branch,
            files: vec![],
        });
    }
    save_work(sync, thread, root, &cps).await?;
    Ok(cps.len())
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
            touched.extend(out.split('\0').filter(|f| !f.is_empty()).map(String::from));
        }
        if touched.is_empty() {
            continue;
        }
        let in_target: std::collections::HashSet<String> =
            git(&path, &["ls-tree", "-r", "--name-only", "-z", &target], &[])
                .await?
                .split('\0')
                .filter(|f| !f.is_empty())
                .map(String::from)
                .collect();
        let (keep, gone): (Vec<&String>, Vec<&String>) =
            touched.iter().partition(|f| in_target.contains(*f));
        for chunk in keep.chunks(200) {
            let source = format!("--source={target}");
            let mut args = vec!["restore", source.as_str(), "--worktree", "--"];
            args.extend(chunk.iter().map(|f| f.as_str()));
            git(&path, &args, &[]).await?;
        }
        for f in gone {
            let _ = tokio::fs::remove_file(path.join(f)).await;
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

async fn restore_work_checked_with_proxy(
    sync: &crate::sync::Syncer,
    thread: corra_proto::ThreadId,
    root: &Path,
    clean_only: bool,
    hub_url: &str,
    git_proxy: Option<&str>,
) -> Result<Vec<String>> {
    let mut restored = vec![];
    for rel in sync.list_prefix(thread, "work/").await? {
        let Some(name) = rel
            .strip_prefix("work/")
            .and_then(|n| n.strip_suffix(".json"))
        else {
            continue;
        };
        let Some(meta) = sync.get_file(thread, &rel).await? else {
            continue;
        };
        let meta: serde_json::Value = serde_json::from_slice(&meta)?;
        let repo = meta["repo"].as_str().unwrap_or(".");
        let Some(path) = repo_for(root, &meta).await else {
            continue;
        };
        if clean_only
            && !git(&path, &["status", "--porcelain"], &[])
                .await
                .unwrap_or_default()
                .trim()
                .is_empty()
        {
            let known = git(
                &path,
                &[
                    "rev-parse",
                    "--verify",
                    "-q",
                    &format!("refs/corra/{thread}/latest^{{tree}}"),
                ],
                &[],
            )
            .await
            .ok();
            let now = match snapshot(&path).await {
                Ok(sha) => git(&path, &["rev-parse", &format!("{sha}^{{tree}}")], &[])
                    .await
                    .ok(),
                Err(_) => None,
            };
            if known.is_none() || known != now {
                bail!(
                    "{} has uncommitted changes that aren't this thread's; commit or stash them first",
                    path.display()
                );
            }
        }
        let reference = format!("refs/corra/{thread}/latest");
        let wip_want = meta["wip"].as_str().unwrap_or_default();
        if let Ok(cur) = git(&path, &["rev-parse", "--verify", "-q", &reference], &[]).await
            && cur.trim() == wip_want
        {
            continue;
        }
        let Some(bundle) = sync
            .get_file(thread, &format!("work/{name}.bundle"))
            .await?
        else {
            continue;
        };
        fetch_bundle(&path, &bundle, thread, hub_url, git_proxy).await?;
        let wip = meta["wip"].as_str().unwrap_or_default().to_string();
        if let (Some(branch), Some(head)) = (meta["branch"].as_str(), meta["head"].as_str()) {
            git(&path, &["checkout", "-q", "-B", branch, head], &[]).await?;
        } else if let Some(head) = meta["head"].as_str() {
            git(&path, &["checkout", "-q", "--detach", head], &[]).await?;
        }
        git(
            &path,
            &[
                "restore",
                &format!("--source={wip}"),
                "--worktree",
                "--",
                ".",
            ],
            &[],
        )
        .await?;
        restored.push(repo.to_string());
    }
    Ok(restored)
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
            name: "no-dot-git",
            gh: "acme/app",
            before: "https://old-hub.example.com/git/acme/app",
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
            name: "loopback-v6",
            gh: "acme/app",
            before: "http://[::1]:7810/git/acme/app.git",
            stale_base: Some("http://[::1]:7810"),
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
            name: "gitlab-https",
            gh: "acme/app",
            before: "https://gitlab.com/acme/app.git",
            stale_base: None,
            want: "https://gitlab.com/acme/app.git",
        },
        RemoteCase {
            name: "different-repo-slug",
            gh: "acme/app",
            before: "https://old-hub.example.com/git/other/repo.git",
            stale_base: None,
            want: "https://old-hub.example.com/git/other/repo.git",
        },
        RemoteCase {
            name: "file-url",
            gh: "acme/app",
            before: "file:///tmp/git/acme/app.git",
            stale_base: None,
            want: "file:///tmp/git/acme/app.git",
        },
    ];

    #[tokio::test]
    async fn a_folder_with_files_where_a_repo_goes_is_never_cloned_over_or_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let mine = tmp.path().join("notes.md");
        std::fs::write(&mine, "my own notes").unwrap();
        let repos = vec![corra_proto::Repo {
            name: ".".into(),
            github: Some("acme/app".into()),
        }];
        let problems = ensure_repos(tmp.path(), "http://127.0.0.1:9", "cg", &repos).await;
        assert_eq!(std::fs::read_to_string(&mine).unwrap(), "my own notes");
        assert!(
            problems.len() == 1 && problems[0].contains("left it alone"),
            "{problems:?}"
        );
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
            let problems = ensure_repos(tmp.path(), new_hub, "cg_new", &repos).await;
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

    #[tokio::test]
    async fn rewritten_stale_hub_remote_routes_through_the_local_git_proxy() {
        let tmp = tempfile::tempdir().unwrap();
        let bare = tmp.path().join("bare.git");
        let seed = tmp.path().join("seed");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::create_dir_all(&seed).unwrap();
        git_sync(&bare, &["init", "--bare", "-q"]);
        git_sync(&seed, &["init", "-q", "-b", "main"]);
        std::fs::write(seed.join("readme.txt"), "hello\n").unwrap();
        git_sync(&seed, &["add", "readme.txt"]);
        git_sync(&seed, &["commit", "-q", "-m", "init"]);
        git_sync(
            &seed,
            &["push", "-q", bare.to_str().unwrap(), "HEAD:refs/heads/main"],
        );
        git_sync(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);

        let bare_srv = bare.clone();
        let seen_auth = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));
        let seen_srv = seen_auth.clone();
        let hub = axum::Router::new().route(
            "/git/acme/app.git/info/refs",
            axum::routing::get(move |req: axum::extract::Request| {
                let bare_srv = bare_srv.clone();
                let seen_srv = seen_srv.clone();
                async move {
                    let auth = req
                        .headers()
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    seen_srv.lock().unwrap().push(auth);
                    let out = tokio::process::Command::new("git")
                        .args(["upload-pack", "--stateless-rpc", "--advertise-refs"])
                        .arg(&bare_srv)
                        .output()
                        .await
                        .unwrap();
                    let line = "# service=git-upload-pack\n";
                    let mut resp = format!("{:04x}{line}0000", line.len() + 4).into_bytes();
                    resp.extend_from_slice(&out.stdout);
                    axum::response::Response::builder()
                        .status(axum::http::StatusCode::OK)
                        .header(
                            "content-type",
                            "application/x-git-upload-pack-advertisement",
                        )
                        .body(axum::body::Body::from(resp))
                        .unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hub_addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, hub).await {
                tracing::warn!("test hub stopped: {e}");
            }
        });
        let hub_url = format!("http://{hub_addr}");
        let proxy = crate::git_proxy::GitProxy::start(
            hub_url.clone(),
            crate::git_proxy::Token::new("cg_live".to_string().into()),
        )
        .await
        .unwrap();

        let repo_dir = tmp.path().join("app");
        init_repo_with_origin(&repo_dir, "https://dead-hub.invalid/git/acme/app.git");
        let repos = vec![corra_proto::Repo {
            name: "app".into(),
            github: Some("acme/app".into()),
        }];
        let problems =
            ensure_repos_with_proxy(tmp.path(), &hub_url, "cg_cfg", Some(proxy.url()), &repos)
                .await;
        assert!(problems.is_empty(), "{problems:?}");

        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(&repo_dir).args(["ls-remote", "origin"]);
        apply_git_env(&mut cmd, &hub_url, Some(proxy.url()), None);
        let out = cmd.output().await.unwrap();
        assert!(
            out.status.success(),
            "ls-remote failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("refs/heads/main"),
            "missing main ref in {}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert_eq!(
            *seen_auth.lock().unwrap(),
            vec![Some("Bearer cg_live".to_string())]
        );
    }
}
