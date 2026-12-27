use std::collections::HashSet;
use std::path::Path;

use crate::git::{git, repos};

const MOST: usize = 40_000;
const MOST_LISTS: usize = 60;
const LARGEST_LIST: u64 = 1 << 20;

#[derive(Default)]
struct Found {
    names: Vec<String>,
    seen: HashSet<String>,
}

impl Found {
    fn add(&mut self, name: &str) {
        let name = name.trim();
        if self.names.len() < MOST && (3..=80).contains(&name.len()) && !self.seen.contains(name) {
            self.seen.insert(name.to_string());
            self.names.push(name.to_string());
        }
    }
}

fn cargo_packages(text: &str) -> Vec<String> {
    let mut depends = false;
    let mut out = vec![];
    for line in text.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[') {
            let section = section.trim_end_matches(']');
            depends = section.ends_with("dependencies");
            if let Some((_, name)) = section.split_once("dependencies.") {
                out.push(name.to_string());
            }
        } else if let Some((key, value)) = line.split_once('=') {
            let key = key.trim().split('.').next().unwrap_or_default();
            if depends {
                out.push(key.to_string());
            } else if key == "name" {
                out.push(value.trim().trim_matches('"').to_string());
            }
        }
    }
    out
}

fn node_packages(text: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
        return vec![];
    };
    let keys = ["dependencies", "devDependencies", "scripts"]
        .into_iter()
        .filter_map(|k| v[k].as_object())
        .flat_map(|o| o.keys().cloned());
    v["name"]
        .as_str()
        .map(String::from)
        .into_iter()
        .chain(keys)
        .collect()
}

fn go_packages(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| {
            l.split_whitespace()
                .find(|w| w.contains('.') && w.contains('/'))
        })
        .filter_map(|path| {
            path.rsplit('/').find(|p| {
                !p.strip_prefix('v')
                    .is_some_and(|v| v.bytes().all(|b| b.is_ascii_digit()))
            })
        })
        .map(String::from)
        .collect()
}

fn python_packages(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.trim().trim_start_matches(['"', '\'']))
        .filter(|l| l.starts_with(|c: char| c.is_ascii_alphabetic()))
        .filter_map(|l| {
            let end = l
                .find(|c: char| !c.is_ascii_alphanumeric() && !"-_.".contains(c))
                .unwrap_or(l.len());
            let after = l[end..].trim_start();
            (after.is_empty()
                || after.starts_with(['=', '>', '<', '~', '!', '[', ';', '"', '\'', '^']))
            .then(|| l[..end].to_string())
        })
        .collect()
}

type Packages = fn(&str) -> Vec<String>;

fn packages_in(file: &str) -> Option<Packages> {
    Some(match file {
        "Cargo.toml" => cargo_packages,
        "package.json" => node_packages,
        "go.mod" => go_packages,
        "requirements.txt" | "pyproject.toml" => python_packages,
        _ => return None,
    })
}

fn made_up(stem: &str) -> bool {
    stem.contains(['-', '_'])
        || stem.contains(|c: char| c.is_ascii_lowercase())
            && stem.chars().skip(1).any(|c| c.is_ascii_uppercase())
}

async fn add_repo(found: &mut Found, name: &str, repo: &Path) {
    if name != "." {
        found.add(name);
    }
    let branches = ["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"];
    let remote = [
        "for-each-ref",
        "--format=%(refname:lstrip=3)",
        "refs/remotes",
    ];
    let files = [
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ];
    let (branches, remote, files) = tokio::join!(
        git(repo, &branches, &[]),
        git(repo, &remote, &[]),
        git(repo, &files, &[]),
    );
    for branch in [branches, remote].into_iter().flatten() {
        branch.lines().for_each(|b| found.add(b));
    }
    let files = files.unwrap_or_default();
    let mut lists: Vec<(&str, Packages)> = files
        .split('\0')
        .filter_map(|path| Some((path, packages_in(path.rsplit('/').next()?)?)))
        .collect();
    lists.sort_by_key(|(path, _)| path.matches('/').count());
    for (path, packages) in lists.into_iter().take(MOST_LISTS) {
        let path = repo.join(path);
        let small = tokio::fs::metadata(&path)
            .await
            .is_ok_and(|m| m.is_file() && m.len() <= LARGEST_LIST);
        if small && let Ok(text) = tokio::fs::read_to_string(&path).await {
            packages(&text).iter().for_each(|p| found.add(p));
        }
    }
    for part in files.split('\0').flat_map(|path| path.rsplit('/')) {
        found.add(part);
        if let Some((stem, _)) = part.split_once('.').filter(|(stem, _)| made_up(stem)) {
            found.add(stem);
        }
    }
}

pub async fn of(root: &Path) -> Vec<String> {
    let mut found = Found::default();
    for (name, repo) in repos(root) {
        add_repo(&mut found, &name, &repo).await;
    }
    found.names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_project_gives_its_files_branches_and_packages() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("orbit");
        let write = |path: &str, text: &str| {
            let to = repo.join(path);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(to, text).unwrap();
        };
        write(
            "Cargo.toml",
            "[package]\nname = \"orbit-store\"\nversion = \"1.0.0\"\n\n[workspace.dependencies]\nserde_json.workspace = true\ntokio = { version = \"1\" }\n[dependencies.rusqlite]\nversion = \"0.1\"\n",
        );
        write(
            "web/package.json",
            r#"{"name":"orbit-web","scripts":{"typecheck":"tsc"},"dependencies":{"solid-js":"1"}}"#,
        );
        write(
            "go.mod",
            "module github.com/a/orbit\nrequire (\n\tgithub.com/spf13/cobra v1.8.0\n\tgithub.com/jackc/pgx/v5 v5.1.0\n)\n",
        );
        write(
            "tools/requirements.txt",
            "# pinned\nfastapi>=0.1\nuvicorn[standard]==1\nThis is prose\n",
        );
        write("src/session_store.rs", "");
        write("not added/yet.ts", "");
        write("web/OrbitCache.test.ts", "");
        write("web/Button.tsx", "");
        write("target/Hidden.rs", "");
        write(".gitignore", "target\n");
        for args in [
            &["init", "-q", "-b", "fix/login"][..],
            &["add", "Cargo.toml", "src"],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "x",
            ],
        ] {
            git(&repo, args, &[]).await.unwrap();
        }
        let names = of(dir.path()).await;
        for name in [
            "orbit",
            "fix/login",
            "orbit-store",
            "serde_json",
            "tokio",
            "rusqlite",
            "orbit-web",
            "typecheck",
            "solid-js",
            "cobra",
            "pgx",
            "fastapi",
            "uvicorn",
            "session_store.rs",
            "session_store",
            "OrbitCache",
            "yet.ts",
        ] {
            assert!(names.iter().any(|n| n == name), "{name} isn't in {names:?}");
        }
        for name in ["Hidden.rs", "This", "version", "1.0.0", "Button", "yet"] {
            assert!(!names.iter().any(|n| n == name), "{name}");
        }
    }
}
