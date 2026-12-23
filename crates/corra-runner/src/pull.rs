use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use corra_core::find::typed;
use corra_core::notes::is_message;
use corra_proto::{InputPart, Repo, ThreadId};
use futures_util::future::join_all;
use tokio::sync::{OwnedMutexGuard, watch};

use crate::git::{self, Baseline, Checkpoints, Standing, git};

pub const PATIENCE: Duration = Duration::from_secs(3);
const FRESH_FOR: Duration = Duration::from_secs(60);
const GIVE_UP_AFTER: Duration = Duration::from_secs(600);

pub struct Workplace {
    pub root: PathBuf,
    pub repos: Vec<Repo>,
    pub baseline: Baseline,
    pub ours: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Starting,
    InTurn,
}

struct Thread {
    at: Workplace,
    phase: Phase,
    told: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub struct Told {
    pub text: String,
    pub news: Option<String>,
}

#[derive(Clone)]
struct Fetch {
    began: SystemTime,
    done: watch::Receiver<bool>,
}

impl Fetch {
    fn age(&self) -> Duration {
        self.began.elapsed().unwrap_or(FRESH_FOR)
    }

    fn holds(&self) -> bool {
        self.age() < FRESH_FOR || !*self.done.borrow()
    }
}

struct Found {
    name: String,
    path: PathBuf,
}

pub struct Pulls {
    hub: String,
    proxy: Option<String>,
    patience: Duration,
    fetches: Mutex<HashMap<PathBuf, Fetch>>,
    threads: Mutex<HashMap<ThreadId, Thread>>,
    moving: tokio::sync::Mutex<()>,
}

impl Default for Pulls {
    fn default() -> Pulls {
        Pulls::new("", None, PATIENCE)
    }
}

impl Pulls {
    pub fn new(hub: &str, proxy: Option<&str>, patience: Duration) -> Pulls {
        Pulls {
            hub: hub.trim_end_matches('/').to_string(),
            proxy: proxy.map(String::from),
            patience,
            fetches: Mutex::default(),
            threads: Mutex::default(),
            moving: tokio::sync::Mutex::default(),
        }
    }

    pub fn join(&self, thread: ThreadId, mut at: Workplace) {
        if let Ok(root) = at.root.canonicalize() {
            at.root = root;
        }
        let joined = Thread {
            at,
            phase: Phase::Idle,
            told: vec![],
        };
        self.threads.lock().unwrap().insert(thread, joined);
    }

    pub fn leave(&self, thread: ThreadId) {
        self.threads.lock().unwrap().remove(&thread);
    }

    pub fn project_repos(&self, thread: ThreadId, repos: &[Repo]) {
        if let Some(t) = self.threads.lock().unwrap().get_mut(&thread) {
            t.at.repos = repos.to_vec();
        }
    }

    pub fn in_turn(&self, thread: ThreadId, now: bool) {
        if let Some(t) = self.threads.lock().unwrap().get_mut(&thread) {
            t.phase = match (now, t.phase) {
                (false, _) => Phase::Idle,
                (true, Phase::Starting) => Phase::Starting,
                (true, Phase::Idle | Phase::InTurn) => Phase::InTurn,
            };
        }
    }

    pub fn starts_turn(&self, thread: ThreadId) -> bool {
        let mut threads = self.threads.lock().unwrap();
        let idle = threads.get_mut(&thread).filter(|t| t.phase == Phase::Idle);
        idle.map(|t| t.phase = Phase::Starting).is_some()
    }

    pub async fn begin(&self, thread: ThreadId, input: &[InputPart]) -> Option<Told> {
        let (root, repos, ours) = {
            let mut threads = self.threads.lock().unwrap();
            let t = threads.get_mut(&thread)?;
            t.phase = Phase::Starting;
            let at = &t.at;
            (at.root.clone(), at.repos.clone(), at.ours)
        };
        let found = if is_message(&typed(input)) {
            project_repos_in(&root, &repos).await
        } else {
            vec![]
        };
        let behind = join_all(found.into_iter().map(|repo| async move {
            self.fetch(&repo.path, Some(thread)).await;
            git::standing(&repo.path).await.map(|_| repo)
        }))
        .await;
        let _moving = self.moving.lock().await;
        let mut lines = vec![];
        for repo in behind.into_iter().flatten() {
            lines.extend(self.bring_forward(thread, &repo, ours).await);
        }
        let mut threads = self.threads.lock().unwrap();
        let t = threads.get_mut(&thread)?;
        t.phase = Phase::InTurn;
        let new: Vec<&str> = lines
            .iter()
            .filter(|l| !t.told.contains(l))
            .map(String::as_str)
            .collect();
        let told = (!lines.is_empty()).then(|| Told {
            text: lines.join(" "),
            news: (!new.is_empty()).then(|| new.join(" ")),
        });
        t.told = lines;
        told
    }

    pub async fn refresh(&self, root: &Path, repos: &[Repo]) {
        let found = project_repos_in(root, repos).await;
        join_all(found.iter().map(|r| self.fetch(&r.path, None))).await;
    }

    async fn fetch(&self, repo: &Path, thread: Option<ThreadId>) {
        let Ok(dir) = git(repo, &["rev-parse", "--git-common-dir"], &[]).await else {
            return;
        };
        let dir = repo.join(dir);
        let mut fetch = {
            let mut fetches = self.fetches.lock().unwrap();
            match fetches.get(&dir).filter(|f| f.holds()) {
                Some(running) => running.clone(),
                None => {
                    let started = self.start_fetch(repo, thread);
                    fetches.insert(dir, started.clone());
                    started
                }
            }
        };
        let left = self.patience.saturating_sub(fetch.age());
        let waited = tokio::time::timeout(left, fetch.done.wait_for(|done| *done)).await;
        if waited.is_err() {
            tracing::info!(
                "a fetch in {} takes long, so the turn goes on without it",
                repo.display()
            );
        }
    }

    fn start_fetch(&self, repo: &Path, thread: Option<ThreadId>) -> Fetch {
        let mut cmd = tokio::process::Command::new("git");
        cmd.arg("-C")
            .arg(repo)
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
            .args(["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=60"])
            .args(["fetch", "--quiet", "--no-recurse-submodules"])
            .args(["--no-write-fetch-head", "origin"])
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "true")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        git::apply_git_env(&mut cmd, &self.hub, self.proxy.as_deref(), thread);
        #[cfg(unix)]
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let (ended, done) = watch::channel(false);
        let at = repo.to_path_buf();
        tokio::spawn(async move {
            match tokio::time::timeout(GIVE_UP_AFTER, cmd.output()).await {
                Ok(Ok(out)) if out.status.success() => {}
                Ok(Ok(out)) => tracing::warn!(
                    "couldn't fetch in {}: {}",
                    at.display(),
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
                Ok(Err(e)) => tracing::warn!("couldn't run git fetch in {}: {e}", at.display()),
                Err(_) => tracing::warn!("a fetch in {} never ended", at.display()),
            }
            ended.send_replace(true);
        });
        Fetch {
            began: SystemTime::now(),
            done,
        }
    }

    async fn bring_forward(&self, thread: ThreadId, repo: &Found, ours: bool) -> Option<String> {
        let at = git::standing(&repo.path).await?;
        if at.ahead > 0 {
            return Some(left(repo, &at, "it has commits of its own"));
        }
        if !ours {
            return Some(left(repo, &at, "it only fetches on a paired computer"));
        }
        if let Some(what) = git::in_progress(&repo.path).await {
            return Some(left(repo, &at, &format!("a {what} is in progress")));
        }
        if at.changed {
            return Some(left(repo, &at, "it has uncommitted changes"));
        }
        if self.others_in_turn(thread, &repo.path) {
            return Some(left(repo, &at, "another thread is working in this folder"));
        }
        let baselines = self.baselines_of(&repo.path).await;
        if let Err(why) = git::fast_forward(&repo.path).await {
            return Some(left(repo, &at, &why));
        }
        rebase(baselines, &repo.path).await;
        let range = format!("{}..HEAD", at.head);
        let count = git(&repo.path, &["rev-list", "--count", &range], &[]).await;
        let count = count.ok().and_then(|n| n.parse().ok());
        Some(format!(
            "Corra pulled {} into {}: {} → {}.",
            commits(count.unwrap_or(at.behind)),
            place(repo, &at),
            short(&repo.path, &at.head).await,
            short(&repo.path, "HEAD").await,
        ))
    }

    fn others_in_turn(&self, thread: ThreadId, repo: &Path) -> bool {
        let threads = self.threads.lock().unwrap();
        threads
            .iter()
            .any(|(id, t)| *id != thread && t.phase == Phase::InTurn && shares(&t.at.root, repo))
    }

    async fn baselines_of(&self, repo: &Path) -> Vec<(String, OwnedMutexGuard<Checkpoints>)> {
        let sharing: Vec<(PathBuf, Baseline)> = {
            let threads = self.threads.lock().unwrap();
            threads
                .values()
                .filter(|t| shares(&t.at.root, repo))
                .map(|t| (t.at.root.clone(), t.at.baseline.clone()))
                .collect()
        };
        let mut out = vec![];
        for (root, baseline) in sharing {
            let name = git::repos(&root).into_iter().find(|(_, p)| p == repo);
            if let Some((name, _)) = name {
                out.push((name, baseline.lock_owned().await));
            }
        }
        out
    }
}

async fn rebase(baselines: Vec<(String, OwnedMutexGuard<Checkpoints>)>, repo: &Path) {
    let mut now = None;
    for (name, mut baseline) in baselines {
        let Some(i) = baseline.iter().position(|(n, _)| *n == name) else {
            continue;
        };
        if now.is_none() {
            now = Some(git::snapshot(repo).await);
        }
        match &now {
            Some(Ok(sha)) => baseline[i].1.clone_from(sha),
            Some(Err(e)) => {
                tracing::warn!("no checkpoint of {} after a pull: {e:#}", repo.display());
                baseline.remove(i);
            }
            None => {}
        }
    }
}

fn shares(root: &Path, repo: &Path) -> bool {
    root.starts_with(repo) || repo.starts_with(root)
}

fn commits(n: u64) -> String {
    format!("{n} commit{}", if n == 1 { "" } else { "s" })
}

fn place(repo: &Found, at: &Standing) -> String {
    match repo.name.as_str() {
        "." => at.branch.clone(),
        name => format!("{} in {name}", at.branch),
    }
}

fn left(repo: &Found, at: &Standing, why: &str) -> String {
    let ahead = match at.ahead {
        0 => String::new(),
        n => format!(" and {n} ahead"),
    };
    format!(
        "{} is {} behind {}{ahead}. Corra left it there because {why}.",
        place(repo, at),
        commits(at.behind),
        at.upstream
    )
}

async fn short(repo: &Path, rev: &str) -> String {
    git(repo, &["rev-parse", "--short", rev], &[])
        .await
        .unwrap_or_else(|_| rev.to_string())
}

async fn project_repos_in(root: &Path, repos: &[Repo]) -> Vec<Found> {
    if repos.is_empty() {
        return vec![];
    }
    let known = git::repos(root).into_iter().map(|(name, path)| async move {
        let ours = repos.iter().any(|r| r.name == name) || comes_from(&path, repos).await;
        ours.then_some(Found { name, path })
    });
    join_all(known).await.into_iter().flatten().collect()
}

async fn comes_from(repo: &Path, repos: &[Repo]) -> bool {
    let Ok(origin) = git(repo, &["remote", "get-url", "origin"], &[]).await else {
        return false;
    };
    let origin = origin.trim_end_matches('/').to_ascii_lowercase();
    let origin = origin.strip_suffix(".git").unwrap_or(&origin);
    repos.iter().filter_map(|r| r.github.as_deref()).any(|gh| {
        origin
            .strip_suffix(&gh.to_ascii_lowercase())
            .is_some_and(|host| host.ends_with(['/', ':']))
    })
}

#[cfg(test)]
mod tests;
