use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use tokio::process::Command;

use crate::git::{EMPTY_TREE, STALLED_FOR_A_MINUTE, apply_git_env, git, hub_remote_base};

const HIDDEN: &str = ".corra-clone-";

const TRIES: u64 = 3;

pub struct Wanted<'a> {
    pub gh: &'a str,
    pub url: &'a str,
    pub hub: &'a str,
    pub key: &'a str,
    pub header: &'a str,
    pub git_proxy: Option<&'a str>,
}

struct Hidden {
    at: PathBuf,
    held: std::fs::File,
}

impl Hidden {
    fn beside(target: &Path) -> std::io::Result<Hidden> {
        let parent = target
            .parent()
            .ok_or_else(|| std::io::Error::other("it has no folder above it"))?;
        loop {
            let at = parent.join(format!("{HIDDEN}{}", uuid::Uuid::now_v7()));
            std::fs::create_dir(&at)?;
            let Some(held) = hold(&at)? else { continue };
            return Ok(Hidden { at, held });
        }
    }

    fn repo(&self) -> PathBuf {
        self.at.join("repo")
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.at) {
            tracing::warn!("couldn't remove {}: {e}", self.at.display());
        }
    }
}

fn hold(folder: &Path) -> std::io::Result<Option<std::fs::File>> {
    let held = match std::fs::File::open(folder) {
        Ok(held) => held,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    match held.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
        Err(std::fs::TryLockError::Error(e)) => return Err(e),
    }
    let still = std::fs::symlink_metadata(folder)
        .is_ok_and(|now| held.metadata().is_ok_and(|had| had.ino() == now.ino()));
    Ok(still.then_some(held))
}

pub fn sweep(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let ours = name
            .to_str()
            .and_then(|n| n.strip_prefix(HIDDEN))
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok());
        if !ours || !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        match hold(&entry.path()) {
            Ok(Some(held)) => drop(Hidden {
                at: entry.path(),
                held,
            }),
            Ok(None) => {}
            Err(e) => tracing::warn!("couldn't look at {}: {e}", entry.path().display()),
        }
    }
}

pub async fn clone(dir: &Path, want: &Wanted<'_>) -> Option<String> {
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let hidden = match Hidden::beside(&dir) {
        Ok(hidden) if can_replace(&hidden.at, &dir) => hidden,
        Ok(_) | Err(_) => return clone_in_place(&dir, want).await,
    };
    let repo = hidden.repo();
    if let Err(why) = tried(&repo, want, Some(&hidden)).await {
        return Some(format!("couldn't clone {}: {why}", want.gh));
    }
    let to = dir.clone();
    let named = tokio::task::spawn_blocking(move || give_name(&hidden, &to)).await;
    match named.unwrap_or_else(|e| Err(std::io::Error::other(e))) {
        Ok(()) => None,
        Err(e) if e.raw_os_error() == Some(libc::EBUSY) => clone_in_place(&dir, want).await,
        Err(e) => Some(format!(
            "{} was cloned, but couldn't be put in {}, so Corra left that as it is: {e}",
            want.gh,
            dir.display()
        )),
    }
}

fn can_replace(hidden: &Path, dir: &Path) -> bool {
    let device = |p: &Path| std::fs::metadata(p).map(|m| m.dev());
    match (device(hidden), device(dir)) {
        (Ok(above), Ok(here)) => above == here && !in_use(dir),
        (Ok(_), Err(_)) => true,
        (Err(_), _) => false,
    }
}

#[cfg(target_os = "linux")]
fn flush(folder: &std::fs::File) -> std::io::Result<()> {
    match unsafe { libc::syncfs(folder.as_raw_fd()) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

#[cfg(not(target_os = "linux"))]
fn flush(folder: &std::fs::File) -> std::io::Result<()> {
    folder.sync_all()
}

fn give_name(hidden: &Hidden, dir: &Path) -> std::io::Result<()> {
    flush(&hidden.held)?;
    if let Ok(folder) = std::fs::metadata(dir) {
        std::fs::set_permissions(hidden.repo(), folder.permissions())?;
    }
    std::fs::rename(hidden.repo(), dir)
}

async fn clone_in_place(dir: &Path, want: &Wanted<'_>) -> Option<String> {
    let why = tried(dir, want, None).await.err()?;
    Some(format!("couldn't clone {}: {why}", want.gh))
}

async fn tried(to: &Path, want: &Wanted<'_>, hidden: Option<&Hidden>) -> Result<(), String> {
    let existed = to.exists();
    let mut last = String::new();
    for attempt in 0..TRIES {
        if attempt > 0 {
            undo(to, existed).await;
            tokio::time::sleep(Duration::from_secs(2 * attempt)).await;
        }
        let mut cmd = Command::new("git");
        cmd.arg("-c")
            .arg(format!("{}={}", want.key, want.header))
            .args(STALLED_FOR_A_MINUTE)
            .arg("clone")
            .arg("--quiet")
            .arg(want.url)
            .arg(to)
            .kill_on_drop(true);
        apply_git_env(&mut cmd, want.hub, want.git_proxy, None);
        if let Some(held) = hidden.map(|h| h.held.as_raw_fd()) {
            unsafe {
                cmd.pre_exec(move || match libc::fcntl(held, libc::F_SETFD, 0) {
                    0 => Ok(()),
                    _ => Err(std::io::Error::last_os_error()),
                });
            }
        }
        match cmd.output().await {
            Ok(o) if o.status.success() => {
                if let Err(e) = git(to, &["config", want.key, want.header], &[]).await {
                    tracing::warn!("couldn't set {} in {}: {e:#}", want.key, to.display());
                }
                return Ok(());
            }
            Ok(o) => last = String::from_utf8_lossy(&o.stderr).trim().to_string(),
            Err(e) => {
                last = format!("couldn't run git: {e}");
                break;
            }
        }
    }
    Err(last)
}

async fn undo(dir: &Path, existed: bool) {
    if !existed {
        if let Err(e) = tokio::fs::remove_dir_all(dir).await
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("couldn't clear a failed clone, {}: {e}", dir.display());
        }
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

pub enum Found {
    Repo,
    Cleared,
    CutOff(String),
}

pub async fn look_at(dir: &Path, want: &Wanted<'_>) -> Found {
    let half = Half { dir, want };
    if !half.is_one().await {
        return Found::Repo;
    }
    let left = format!(
        "the clone of {} in {} was cut off before it was complete",
        want.gh,
        dir.display()
    );
    if half.is_nobodys().await {
        let at = dir.to_path_buf();
        let cleared = tokio::task::spawn_blocking(move || {
            let hidden = at.join(format!("{HIDDEN}{}", uuid::Uuid::now_v7()));
            std::fs::rename(at.join(".git"), &hidden)?;
            sweep(&at);
            std::io::Result::Ok(())
        })
        .await;
        match cleared.unwrap_or_else(|e| Err(std::io::Error::other(e))) {
            Ok(()) => {
                tracing::warn!("{left}, so it's cloned again");
                return Found::Cleared;
            }
            Err(e) => tracing::warn!("couldn't clear {}: {e}", dir.display()),
        }
    }
    Found::CutOff(format!(
        "{left}, and Corra left it alone because something may be using it or have changed it; move it away to have {} cloned again",
        want.gh
    ))
}

struct Half<'a> {
    dir: &'a Path,
    want: &'a Wanted<'a>,
}

impl Half<'_> {
    fn git_dir(&self) -> PathBuf {
        self.dir.join(".git")
    }

    async fn ask(&self, args: &[&str]) -> Result<String> {
        let at = format!("--git-dir={}", self.git_dir().display());
        let args: Vec<&str> = std::iter::once(at.as_str())
            .chain(args.iter().copied())
            .collect();
        git(self.dir, &args, &[]).await
    }

    async fn is_one(&self) -> bool {
        if !std::fs::symlink_metadata(self.git_dir()).is_ok_and(|m| m.is_dir()) {
            return false;
        }
        let Ok(config) = self.ask(&["config", "--local", "--list"]).await else {
            return false;
        };
        let origin = config
            .lines()
            .find_map(|l| l.strip_prefix("remote.origin.url="));
        let ours = origin.is_some_and(|origin| {
            origin == self.want.url || hub_remote_base(origin, self.want.gh).is_some()
        });
        if !ours {
            return false;
        }
        let head = ["rev-parse", "--verify", "-q", "HEAD"];
        if self.ask(&head).await.is_ok() {
            return !self.git_dir().join("index").exists();
        }
        let has = |key: &str| config.lines().any(|l| l.starts_with(key));
        !has("branch.") && (!has("remote.origin.fetch=") || self.has_an_unfinished_pack())
    }

    fn has_an_unfinished_pack(&self) -> bool {
        let packs = std::fs::read_dir(self.git_dir().join("objects/pack"));
        packs.into_iter().flatten().flatten().any(|p| {
            let name = p.file_name();
            name.to_str().is_some_and(|n| n.starts_with("tmp_pack_"))
        })
    }

    async fn is_nobodys(&self) -> bool {
        let at = self.git_dir();
        let only = |folder: &Path, may_be: &dyn Fn(&str) -> bool| match std::fs::read_dir(folder) {
            Ok(entries) => entries
                .into_iter()
                .all(|e| e.is_ok_and(|e| e.file_name().to_str().is_some_and(may_be))),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        };
        let plain = [
            "HEAD",
            "branches",
            "config",
            "description",
            "hooks",
            "info",
            "logs",
            "objects",
            "packed-refs",
            "refs",
        ];
        let excludes = std::fs::read_to_string(at.join("info/exclude")).unwrap_or_default();
        let untouched = only(self.dir, &|n| n == ".git")
            && only(&at, &|n| plain.contains(&n))
            && only(&at.join("hooks"), &|n| n.ends_with(".sample"))
            && only(&at.join("info"), &|n| n == "exclude")
            && only(&at.join("logs"), &|n| n == "refs")
            && only(&at.join("logs/refs"), &|n| n == "remotes")
            && excludes.lines().all(|l| l.is_empty() || l.starts_with('#'));
        untouched && self.config_is_ours().await && self.held_no_files().await && !in_use(self.dir)
    }

    async fn config_is_ours(&self) -> bool {
        let names = ["config", "--local", "--list", "--name-only"];
        let names = self.ask(&names).await;
        names.is_ok_and(|names| {
            names.lines().all(|n| {
                n.starts_with("core.")
                    || n.starts_with("extensions.")
                    || n.starts_with("http.") && n.ends_with("/.extraheader")
                    || ["remote.origin.url", "remote.origin.fetch"].contains(&n)
            })
        })
    }

    async fn held_no_files(&self) -> bool {
        let refs = ["for-each-ref", "--format=%(refname) %(tree)"];
        let refs = self.ask(&refs).await;
        refs.is_ok_and(|refs| {
            refs.lines().all(|l| {
                let (name, tree) = l.split_once(' ').unwrap_or((l, ""));
                let fetched = ["refs/remotes/origin/", "refs/tags/"];
                fetched.iter().any(|from| name.starts_with(from))
                    || name.starts_with("refs/corra/") && tree == EMPTY_TREE
            })
        })
    }
}

fn in_use(folder: &Path) -> bool {
    let (Ok(folder), Ok(processes)) = (folder.canonicalize(), std::fs::read_dir("/proc")) else {
        return true;
    };
    let inside = |link: PathBuf| std::fs::read_link(link).is_ok_and(|to| to.starts_with(&folder));
    processes.flatten().any(|p| {
        let open = std::fs::read_dir(p.path().join("fd"));
        inside(p.path().join("cwd"))
            || open
                .into_iter()
                .flatten()
                .flatten()
                .any(|fd| inside(fd.path()))
    })
}

#[cfg(test)]
mod tests;
