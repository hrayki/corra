use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use corra_proto::Unpushed;
use serde_json::{Value, json};

use crate::git::{git, repos, standing};

const COMMON_DIR: [&str; 3] = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
const BUILT: [&str; 3] = ["target", "node_modules", "dist"];

fn place(dest: &Path, repo: &str) -> PathBuf {
    if repo == "." {
        dest.to_path_buf()
    } else {
        dest.join(repo)
    }
}

fn base_key(branch: &str) -> String {
    format!("branch.{branch}.corrabase")
}

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

pub async fn add(root: &Path, dest: &Path, branch: &str) -> Result<Value> {
    let found = repos(root);
    if found.is_empty() {
        bail!("there's no git repository in {}", root.display());
    }
    if dest.exists() && std::fs::read_dir(dest)?.next().is_some() {
        bail!("{} already exists", dest.display());
    }
    std::fs::create_dir_all(dest)?;
    let mut added: Vec<(PathBuf, String, PathBuf, String)> = vec![];
    for (name, repo) in found {
        let wt = place(dest, &name);
        match add_one(&repo, &wt, branch).await {
            Ok(base) => added.push((repo, name, wt, base)),
            Err(e) => {
                for (repo, _, wt, _) in &added {
                    let _ = git(repo, &["worktree", "remove", "--force", &text(wt)], &[]).await;
                    let _ = git(repo, &["branch", "-D", branch], &[]).await;
                }
                let _ = std::fs::remove_dir_all(dest);
                return Err(e.context(format!("couldn't make a worktree of {name}")));
            }
        }
    }
    Ok(json!({
        "path": text(dest),
        "repos": added
            .iter()
            .map(|(_, name, wt, base)| json!({ "repo": name, "path": text(wt), "base": base }))
            .collect::<Vec<_>>(),
    }))
}

async fn add_one(repo: &Path, wt: &Path, branch: &str) -> Result<String> {
    let head = git(repo, &["rev-parse", "--verify", "-q", "HEAD"], &[])
        .await
        .map_err(|_| anyhow!("{} has no commits yet", repo.display()))?;
    let base = match standing(repo).await {
        Some(at) if at.ahead == 0 => git(repo, &["rev-parse", "@{upstream}"], &[]).await?,
        _ => head,
    };
    git(
        repo,
        &["worktree", "add", "-q", "-b", branch, &text(wt), &base],
        &[],
    )
    .await?;
    git(repo, &["config", &base_key(branch), &base], &[]).await?;
    Ok(base)
}

pub async fn remove(
    root: &Path,
    dest: &Path,
    branch: &str,
    delete_branch: bool,
    force: bool,
) -> Result<Value> {
    let mut removed = vec![];
    let mut kept = vec![];
    let mut deleted = vec![];
    let mut found = repos(root);
    for (name, wt) in repos(dest) {
        if let Ok(home) = git(&wt, &COMMON_DIR, &[]).await {
            found.retain(|(n, _)| *n != name);
            found.push((name, PathBuf::from(home)));
        }
    }
    for (name, repo) in found {
        let place = place(dest, &name);
        if place.exists() {
            let wt = text(&place);
            let mut args = vec!["worktree", "remove"];
            if force {
                args.push("--force");
            }
            args.push(&wt);
            if let Err(e) = git(&repo, &args, &[]).await {
                clean_one(&place).await?;
                kept.push(json!({ "repo": name, "reason": e.to_string() }));
                continue;
            }
            removed.push(name.clone());
        }
        let _ = git(&repo, &["worktree", "prune"], &[]).await;
        let local = format!("refs/heads/{branch}");
        if delete_branch
            && git(&repo, &["rev-parse", "--verify", "-q", &local], &[])
                .await
                .is_ok()
        {
            git(&repo, &["branch", "-D", branch], &[]).await?;
            deleted.push(name);
        }
    }
    if kept.is_empty() {
        let _ = std::fs::remove_dir(dest);
        if let Some(parent) = dest.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }
    Ok(json!({ "removed": removed, "kept": kept, "branches_deleted": deleted }))
}

async fn clean_one(wt: &Path) -> Result<Vec<String>> {
    if !wt.join(".git").is_file() {
        bail!("{} isn't a worktree", wt.display());
    }
    let ignored = git(
        wt,
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
        &[],
    )
    .await?;
    let mut cleaned = vec![];
    for dir in ignored.split('\0').filter_map(|p| p.strip_suffix('/')) {
        let name = dir.rsplit('/').next().unwrap_or(dir);
        if BUILT.contains(&name) {
            tokio::fs::remove_dir_all(wt.join(dir)).await?;
            cleaned.push(dir.to_string());
        }
    }
    Ok(cleaned)
}

pub async fn clean(dest: &Path) -> Result<Value> {
    let mut cleaned = vec![];
    for (name, wt) in repos(dest) {
        cleaned.push(json!({ "repo": name, "folders": clean_one(&wt).await? }));
    }
    Ok(json!({ "cleaned": cleaned }))
}

const MAX_COMMITS: &str = "30";
const MAX_FILES: usize = 100;

pub async fn unpushed(root: &Path) -> Vec<Unpushed> {
    let mut out = vec![];
    for (name, repo) in repos(root) {
        let Ok(list) = git(&repo, &["worktree", "list", "--porcelain"], &[]).await else {
            continue;
        };
        for folder in list.lines().filter_map(|l| l.strip_prefix("worktree ")) {
            let at = Path::new(folder);
            let ahead = ["rev-list", "--count", "HEAD", "--not", "--remotes"];
            let commits = git(at, &ahead, &[]).await.ok();
            let changed = git(at, &["status", "--porcelain"], &[]).await.ok();
            let (Some(commits), Some(changed)) = (commits, changed) else {
                continue;
            };
            let (commits, files) = (
                commits.trim().parse().unwrap_or(0),
                changed.lines().count() as u32,
            );
            if commits > 0 || files > 0 {
                out.push(Unpushed {
                    repo: name.clone(),
                    folder: folder.into(),
                    commits,
                    files,
                });
            }
        }
    }
    out
}

pub async fn summary(root: &Path) -> Value {
    let mut out = vec![];
    for (name, repo) in repos(root) {
        let branch = git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"], &[])
            .await
            .ok();
        let base = match &branch {
            Some(b) => git(&repo, &["config", "--get", &base_key(b)], &[])
                .await
                .ok()
                .filter(|s| !s.is_empty()),
            None => None,
        };
        let commits: Vec<String> = match &base {
            Some(base) => git(
                &repo,
                &[
                    "log",
                    "--oneline",
                    "--no-decorate",
                    "-n",
                    MAX_COMMITS,
                    &format!("{base}..HEAD"),
                ],
                &[],
            )
            .await
            .map(|s| s.lines().map(String::from).collect())
            .unwrap_or_default(),
            None => vec![],
        };
        let against = base.clone().unwrap_or_else(|| "HEAD".into());
        let files: Vec<Value> = git(&repo, &["diff", "--numstat", &against], &[])
            .await
            .unwrap_or_default()
            .lines()
            .take(MAX_FILES)
            .filter_map(|l| {
                let mut it = l.splitn(3, '\t');
                let (a, r, p) = (it.next()?, it.next()?, it.next()?);
                Some(json!({ "path": p, "added": a.parse::<u64>().ok(), "removed": r.parse::<u64>().ok() }))
            })
            .collect();
        let untracked: Vec<String> =
            git(&repo, &["ls-files", "--others", "--exclude-standard"], &[])
                .await
                .unwrap_or_default()
                .lines()
                .take(MAX_FILES)
                .map(String::from)
                .collect();
        out.push(json!({
            "repo": name,
            "branch": branch,
            "base": base,
            "commits": commits,
            "files": files,
            "untracked": untracked,
        }));
    }
    json!(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, args: &[&str]) -> String {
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

    fn repo(dir: &Path, file: &str) {
        std::fs::create_dir_all(dir).unwrap();
        sh(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join(file), "one\n").unwrap();
        sh(dir, &["add", "-A"]);
        sh(dir, &["commit", "-q", "-m", "first"]);
    }

    fn branches(repo: &Path) -> Vec<String> {
        sh(repo, &["branch", "--format=%(refname:short)"])
            .lines()
            .map(String::from)
            .collect()
    }

    #[tokio::test]
    async fn a_worker_gets_its_own_branch_per_repo_and_the_main_copy_stays_as_it_was() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        repo(&root.join("app"), "a.txt");
        repo(&root.join("lib"), "b.txt");
        std::fs::write(root.join("app/a.txt"), "uncommitted in main\n").unwrap();
        let status_before = sh(&root.join("app"), &["status", "--porcelain"]);
        let head_before = sh(&root.join("app"), &["rev-parse", "HEAD"]);
        let dest = tmp.path().join("swarms/s1/reviewer");

        let made = add(&root, &dest, "swarm/s1/reviewer").await.unwrap();
        assert_eq!(made["repos"].as_array().unwrap().len(), 2);
        assert_eq!(
            std::fs::read_to_string(dest.join("app/a.txt")).unwrap(),
            "one\n"
        );
        assert_eq!(
            sh(&dest.join("app"), &["rev-parse", "--abbrev-ref", "HEAD"]),
            "swarm/s1/reviewer"
        );

        std::fs::write(dest.join("app/a.txt"), "worker change\n").unwrap();
        sh(&dest.join("app"), &["commit", "-qam", "worker commit"]);
        std::fs::write(dest.join("app/new.txt"), "x\n").unwrap();
        let work = summary(&dest).await;
        let app = &work[0];
        assert_eq!(app["repo"], "app");
        assert_eq!(app["branch"], "swarm/s1/reviewer");
        assert_eq!(app["base"], head_before);
        assert_eq!(app["commits"].as_array().unwrap().len(), 1);
        assert_eq!(app["files"][0]["path"], "a.txt");
        assert_eq!(app["untracked"][0], "new.txt");
        assert_eq!(work[1]["commits"].as_array().unwrap().len(), 0);

        assert_eq!(
            sh(&root.join("app"), &["status", "--porcelain"]),
            status_before
        );
        assert_eq!(sh(&root.join("app"), &["rev-parse", "HEAD"]), head_before);
        assert_eq!(
            sh(&root.join("app"), &["rev-parse", "--abbrev-ref", "HEAD"]),
            "main"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("app/a.txt")).unwrap(),
            "uncommitted in main\n"
        );
    }

    #[tokio::test]
    async fn work_no_remote_has_is_found_in_every_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let (root, remote) = (tmp.path().join("project"), tmp.path().join("remote.git"));
        let api = root.join("api");
        repo(&api, "a.txt");
        repo(&root.join("local"), "b.txt");
        let at = |p: &Path| text(&p.canonicalize().unwrap());
        sh(tmp.path(), &["init", "-q", "--bare", &text(&remote)]);
        sh(&api, &["remote", "add", "origin", &text(&remote)]);
        sh(&api, &["push", "-q", "origin", "main"]);
        let found = unpushed(&root).await;
        let never = &found[0];
        assert_eq!((found.len(), never.repo.as_str()), (1, "local"));
        assert_eq!((never.commits, never.files), (1, 0));
        std::fs::remove_dir_all(root.join("local")).unwrap();
        assert!(unpushed(&root).await.is_empty());

        let work = tmp.path().join("work");
        add(&root, &work, "corra/one").await.unwrap();
        let there = work.join("api");
        std::fs::write(there.join("a.txt"), "two\n").unwrap();
        sh(&there, &["commit", "-qam", "second"]);
        std::fs::write(there.join("new.txt"), "x\n").unwrap();
        std::fs::write(api.join("a.txt"), "changed\n").unwrap();
        let mut found = unpushed(&root).await;
        found.sort_by_key(|u| u.commits);
        let seen: Vec<_> = found
            .iter()
            .map(|u| (u.folder.clone(), u.commits, u.files))
            .collect();
        assert_eq!(seen, [(at(&api), 0, 1), (at(&there), 1, 1)]);
    }

    #[tokio::test]
    async fn removing_keeps_committed_branches_and_refuses_uncommitted_work_unless_forced() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        repo(&root.join("app"), "a.txt");
        let dest = tmp.path().join("swarms/s2/fixer");
        add(&root, &dest, "swarm/s2/fixer").await.unwrap();
        std::fs::write(dest.join("app/a.txt"), "done\n").unwrap();
        sh(&dest.join("app"), &["commit", "-qam", "fix"]);
        std::fs::write(dest.join("app/a.txt"), "half done\n").unwrap();

        let kept = remove(&root, &dest, "swarm/s2/fixer", false, false)
            .await
            .unwrap();
        assert_eq!(kept["kept"].as_array().unwrap().len(), 1);
        assert!(dest.join("app/a.txt").exists());

        let gone = remove(&root, &dest, "swarm/s2/fixer", false, true)
            .await
            .unwrap();
        assert_eq!(gone["removed"], json!(["app"]));
        assert!(!dest.exists());
        assert!(!dest.parent().unwrap().exists());
        assert!(branches(&root.join("app")).contains(&"swarm/s2/fixer".to_string()));
        assert_eq!(
            sh(
                &root.join("app"),
                &["log", "-1", "--format=%s", "swarm/s2/fixer"]
            ),
            "fix"
        );
        assert_eq!(
            sh(&root.join("app"), &["worktree", "list"]).lines().count(),
            1
        );

        let again = remove(&root, &dest, "swarm/s2/fixer", false, false)
            .await
            .unwrap();
        assert_eq!(again["removed"], json!([]));
        assert_eq!(again["kept"], json!([]));
    }

    #[tokio::test]
    async fn deleting_the_branch_on_request_leaves_other_branches_and_main_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        repo(&root, "a.txt");
        let dest = tmp.path().join("swarms/s3/docs");
        add(&root, &dest, "swarm/s3/docs").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(dest.join("a.txt")).unwrap(),
            "one\n"
        );
        add(&root, &tmp.path().join("swarms/s3/other"), "swarm/s3/other")
            .await
            .unwrap();

        let done = remove(&root, &dest, "swarm/s3/docs", true, false)
            .await
            .unwrap();
        assert_eq!(done["branches_deleted"], json!(["."]));
        assert!(!dest.exists());
        let left = branches(&root);
        assert!(left.contains(&"main".to_string()));
        assert!(left.contains(&"swarm/s3/other".to_string()));
        assert!(!left.contains(&"swarm/s3/docs".to_string()));
        assert!(sh(&root, &["config", "--get-regexp", "corrabase"]).contains("swarm/s3/other"),);
        assert!(!sh(&root, &["config", "--get-regexp", "corrabase"]).contains("swarm/s3/docs"));
    }

    #[tokio::test]
    async fn cleaning_takes_build_folders_git_ignores_and_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        let app = root.join("app");
        repo(&app, "a.txt");
        std::fs::write(
            app.join(".gitignore"),
            "target/\nnode_modules/\n.env\ndata/\n",
        )
        .unwrap();
        std::fs::create_dir_all(app.join("lib/dist")).unwrap();
        std::fs::write(app.join("lib/dist/kept.js"), "x\n").unwrap();
        sh(&app, &["add", "-A"]);
        sh(&app, &["commit", "-qm", "rules"]);
        let dest = tmp.path().join("worktrees/w1");
        add(&root, &dest, "corra/w1").await.unwrap();
        let fill = |at: &Path| {
            for dir in ["target/debug", "web/node_modules/x", "data"] {
                std::fs::create_dir_all(at.join(dir)).unwrap();
                std::fs::write(at.join(dir).join("f"), "x").unwrap();
            }
            std::fs::write(at.join(".env"), "KEY=1\n").unwrap();
        };
        let wt = dest.join("app");
        fill(&wt);
        fill(&app);
        std::fs::write(wt.join("web/new.ts"), "x\n").unwrap();
        std::fs::write(wt.join("a.txt"), "half done\n").unwrap();

        clean(&dest).await.unwrap();
        assert!(!wt.join("target").exists() && !wt.join("web/node_modules").exists());
        for kept in [".env", "data/f", "web/new.ts", "lib/dist/kept.js"] {
            assert!(wt.join(kept).exists(), "{kept} is gone");
        }
        assert_eq!(
            std::fs::read_to_string(wt.join("a.txt")).unwrap(),
            "half done\n"
        );
        assert!(clean(&root).await.is_err());
        assert!(app.join("target/debug/f").exists());

        fill(&wt);
        let refused = remove(&root, &dest, "corra/w1", false, false)
            .await
            .unwrap();
        assert_eq!(refused["kept"].as_array().unwrap().len(), 1);
        assert!(wt.join("a.txt").exists() && !wt.join("target").exists());
    }

    #[tokio::test]
    async fn a_worktree_goes_even_when_the_folder_it_was_made_from_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        repo(&root.join("app"), "a.txt");
        let (first, second) = (tmp.path().join("w/one"), tmp.path().join("w/two"));
        add(&root, &first, "corra/one").await.unwrap();
        add(&first, &second, "corra/two").await.unwrap();
        remove(&root, &first, "corra/one", false, false)
            .await
            .unwrap();
        remove(&first, &second, "corra/two", false, false)
            .await
            .unwrap();
        assert!(!second.exists());
        assert_eq!(
            sh(&root.join("app"), &["worktree", "list"]).lines().count(),
            1
        );
    }

    #[tokio::test]
    async fn a_failed_add_leaves_nothing_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        repo(&root.join("app"), "a.txt");
        std::fs::create_dir_all(root.join("empty")).unwrap();
        sh(&root.join("empty"), &["init", "-q", "-b", "main"]);
        let dest = tmp.path().join("swarms/s4/w");

        assert!(add(&root, &dest, "swarm/s4/w").await.is_err());
        assert!(!dest.exists());
        assert!(!branches(&root.join("app")).contains(&"swarm/s4/w".to_string()));
        assert_eq!(
            sh(&root.join("app"), &["worktree", "list"]).lines().count(),
            1
        );
    }
}
