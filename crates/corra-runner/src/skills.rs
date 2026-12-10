use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::runner::Skill;

pub struct Hub<'a> {
    pub url: &'a str,
    pub token: &'a str,
}

pub async fn apply(
    wanted: Option<&[Skill]>,
    folders: &[PathBuf],
    hub: Hub<'_>,
    log: &mut Vec<String>,
) -> Result<()> {
    let client = crate::tls::hub_http_client(Some(Duration::from_secs(120)));
    let base = hub.url.trim_end_matches('/');
    let fetch = |sha256: String| {
        let request = client
            .get(format!("{base}/runner/skill/{sha256}"))
            .bearer_auth(hub.token);
        async move {
            let answer = request.send().await?.error_for_status()?;
            Ok(answer.bytes().await?.to_vec())
        }
    };
    apply_in(&crate::paths::corra_dir(), wanted, folders, fetch, log).await
}

async fn apply_in<F, Fut>(
    corra: &Path,
    wanted: Option<&[Skill]>,
    folders: &[PathBuf],
    fetch: F,
    log: &mut Vec<String>,
) -> Result<()>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Vec<u8>>>,
{
    let shared = corra.join("agents");
    let store = shared.join(".claude/skills");
    let Some(skills) = wanted else {
        for folder in folders {
            unlink(corra, folder, &store, &[], log);
        }
        if shared.exists() {
            std::fs::remove_dir_all(&shared)?;
        }
        return Ok(());
    };
    std::fs::create_dir_all(&store)?;
    for entry in std::fs::read_dir(&store)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !skills.iter().any(|s| s.name == name) {
            remove(&entry.path())?;
            log.push(format!("Removed the skill {name}"));
        }
    }
    let mut ready: Vec<&str> = vec![];
    let mut failed: Vec<&str> = vec![];
    for skill in skills {
        let dir = store.join(&skill.name);
        match write_skill(&dir, skill, &fetch).await {
            Ok(changed) => {
                if changed {
                    log.push(format!("Wrote the skill {}", skill.name));
                }
                ready.push(&skill.name);
            }
            Err(e) => {
                log.push(format!("The skill {} didn't install: {e:#}", skill.name));
                if dir.starts_with(&store)
                    && let Err(e) = remove(&dir)
                {
                    log.push(format!("Couldn't remove {}: {e}", dir.display()));
                }
                failed.push(&skill.name);
            }
        }
    }
    for folder in folders {
        unlink(corra, folder, &store, &ready, log);
        link(corra, folder, &store, &ready, log);
    }
    if !failed.is_empty() {
        bail!("{} didn't install", failed.join(", "));
    }
    Ok(())
}

fn remove(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn unlink(corra: &Path, folder: &Path, store: &Path, names: &[&str], log: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(target) = std::fs::read_link(&path) else {
            continue;
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let wanted = names.contains(&name.as_ref()) && target == store.join(name.as_ref());
        if !target.starts_with(corra) || wanted {
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => log.push(format!("Unlinked {}", path.display())),
            Err(e) => log.push(format!("Couldn't unlink {}: {e}", path.display())),
        }
    }
}

fn link(corra: &Path, folder: &Path, store: &Path, names: &[&str], log: &mut Vec<String>) {
    for name in names {
        let path = folder.join(name);
        let target = store.join(name);
        match std::fs::read_link(&path) {
            Ok(t) if t == target => continue,
            Ok(t) if t.starts_with(corra) => {
                if let Err(e) = std::fs::remove_file(&path) {
                    log.push(format!("Couldn't unlink {}: {e}", path.display()));
                    continue;
                }
            }
            Ok(_) => {
                log.push(format!(
                    "Left {} as it is, since corra didn't make it",
                    path.display()
                ));
                continue;
            }
            Err(_) if path.symlink_metadata().is_ok() => {
                log.push(format!(
                    "Left {} as it is, since corra didn't make it",
                    path.display()
                ));
                continue;
            }
            Err(_) => {}
        }
        let made = std::fs::create_dir_all(folder)
            .and_then(|()| std::os::unix::fs::symlink(&target, &path));
        if let Err(e) = made {
            log.push(format!("Couldn't link {}: {e}", path.display()));
        }
    }
}

fn inside(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn holds(path: &Path, sha256: &str, mode: u32) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o777 == mode)
        && std::fs::read(path).is_ok_and(|data| sha256_hex(&data) == sha256)
}

async fn write_skill<F, Fut>(dir: &Path, skill: &Skill, fetch: &F) -> Result<bool>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Vec<u8>>>,
{
    if !inside(&skill.name) || skill.name.contains('/') {
        bail!("{} isn't a skill's name", skill.name);
    }
    if let Some(f) = skill.files.iter().find(|f| !inside(&f.path)) {
        bail!("{} isn't a path inside the skill", f.path);
    }
    if std::fs::symlink_metadata(dir).is_ok_and(|m| !m.is_dir()) {
        std::fs::remove_file(dir)?;
    }
    std::fs::create_dir_all(dir)?;
    let kept: Vec<PathBuf> = skill.files.iter().map(|f| dir.join(&f.path)).collect();
    let mut changed = prune(dir, &kept)?;
    for (f, path) in skill.files.iter().zip(&kept) {
        let mode = if f.executable { 0o755 } else { 0o644 };
        if holds(path, &f.sha256, mode) {
            continue;
        }
        let data = fetch(f.sha256.clone()).await?;
        if data.len() as u64 != f.size || sha256_hex(&data) != f.sha256 {
            bail!("{} didn't arrive whole", f.path);
        }
        let parent = path
            .parent()
            .ok_or_else(|| anyhow!("{} has no folder", f.path))?;
        std::fs::create_dir_all(parent)?;
        let part = parent.join(format!(
            ".{}.part",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
        std::fs::write(&part, &data)?;
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(mode))?;
        std::fs::rename(&part, path)?;
        changed = true;
    }
    Ok(changed)
}

fn prune(dir: &Path, kept: &[PathBuf]) -> Result<bool> {
    let mut changed = false;
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.is_dir() && !kept.contains(&path) && kept.iter().any(|k| k.starts_with(&path)) {
            changed |= prune(&path, kept)?;
        } else if meta.is_dir() || meta.is_symlink() || !kept.contains(&path) {
            remove(&path)?;
            changed = true;
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use corra_proto::runner::SkillFileRef;

    struct Hub {
        files: HashMap<String, Vec<u8>>,
        asked: std::cell::RefCell<Vec<String>>,
    }

    impl Hub {
        fn new() -> Self {
            Hub {
                files: HashMap::new(),
                asked: Default::default(),
            }
        }

        fn skill(&mut self, name: &str, files: &[(&str, &str, bool)]) -> Skill {
            Skill {
                name: name.into(),
                files: files
                    .iter()
                    .map(|(path, text, executable)| {
                        let sha256 = sha256_hex(text.as_bytes());
                        self.files.insert(sha256.clone(), text.as_bytes().to_vec());
                        SkillFileRef {
                            path: (*path).into(),
                            sha256,
                            size: text.len() as u64,
                            executable: *executable,
                        }
                    })
                    .collect(),
            }
        }

        async fn apply(
            &self,
            corra: &Path,
            wanted: Option<&[Skill]>,
            folders: &[PathBuf],
            log: &mut Vec<String>,
        ) -> Result<()> {
            let fetch = |sha256: String| {
                self.asked.borrow_mut().push(sha256.clone());
                let found = self.files.get(&sha256).cloned();
                async move { found.ok_or_else(|| anyhow!("the hub has no {sha256}")) }
            };
            apply_in(corra, wanted, folders, fetch, log).await
        }
    }

    #[tokio::test]
    async fn skills_reach_each_agents_folder_without_touching_the_users_own() {
        let home = tempfile::tempdir().unwrap();
        let corra = home.path().join("corra");
        let (codex, gemini) = (
            home.path().join(".agents/skills"),
            home.path().join(".gemini/skills"),
        );
        std::fs::create_dir_all(gemini.join("review")).unwrap();
        std::fs::create_dir_all(corra.join("kit/skills/old")).unwrap();
        std::fs::create_dir_all(&codex).unwrap();
        std::os::unix::fs::symlink(corra.join("kit/skills/old"), codex.join("old")).unwrap();
        let folders = vec![codex.clone(), gemini.clone()];
        let mut hub = Hub::new();
        let wanted = vec![
            hub.skill("review", &[("SKILL.md", "---\nname: review\n---\n", false)]),
            hub.skill(
                "deploy",
                &[
                    ("SKILL.md", "deploy", false),
                    ("scripts/go.sh", "#!/bin/sh\n", true),
                ],
            ),
        ];
        let mut log = vec![];
        hub.apply(&corra, Some(&wanted), &folders, &mut log)
            .await
            .unwrap();

        let store = corra.join("agents/.claude/skills");
        let script = store.join("deploy/scripts/go.sh");
        assert_eq!(
            std::fs::metadata(&script).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(
            std::fs::read_link(codex.join("deploy")).unwrap(),
            store.join("deploy")
        );
        assert_eq!(
            std::fs::read_link(codex.join("review")).unwrap(),
            store.join("review")
        );
        assert!(codex.join("old").symlink_metadata().is_err());
        assert!(std::fs::read_link(gemini.join("review")).is_err());
        assert!(log.iter().any(|l| l.contains("review as it is")), "{log:?}");

        hub.asked.borrow_mut().clear();
        hub.apply(&corra, Some(&wanted), &folders, &mut log)
            .await
            .unwrap();
        assert!(
            hub.asked.borrow().is_empty(),
            "files already in place were fetched again"
        );

        let fewer = vec![hub.skill("deploy", &[("SKILL.md", "deploy, again", false)])];
        hub.apply(&corra, Some(&fewer), &folders, &mut log)
            .await
            .unwrap();
        assert!(!store.join("review").exists() && !store.join("deploy/scripts").exists());
        assert!(codex.join("review").symlink_metadata().is_err());

        hub.apply(&corra, None, &folders, &mut log).await.unwrap();
        assert!(!corra.join("agents").exists());
        assert!(codex.join("deploy").symlink_metadata().is_err());
        assert!(gemini.join("review").is_dir());
    }

    #[tokio::test]
    async fn a_file_that_becomes_a_folder_installs_and_one_broken_skill_spares_the_rest() {
        let home = tempfile::tempdir().unwrap();
        let corra = home.path().join("corra");
        let codex = home.path().join(".agents/skills");
        let folders = vec![codex.clone()];
        let mut hub = Hub::new();
        let before = vec![hub.skill(
            "deploy",
            &[("SKILL.md", "deploy", false), ("notes", "a file", false)],
        )];
        let mut log = vec![];
        hub.apply(&corra, Some(&before), &folders, &mut log)
            .await
            .unwrap();

        let mut broken = hub.skill("broken", &[("SKILL.md", "lost on the way", false)]);
        broken.files[0].sha256 = sha256_hex(b"something else");
        let after = vec![
            broken,
            hub.skill(
                "deploy",
                &[
                    ("SKILL.md", "deploy", false),
                    ("notes/today.md", "now a folder", false),
                ],
            ),
            hub.skill("review", &[("SKILL.md", "review", false)]),
        ];
        let err = hub
            .apply(&corra, Some(&after), &folders, &mut log)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("broken"), "{err:#}");
        let store = corra.join("agents/.claude/skills");
        assert_eq!(
            std::fs::read_to_string(store.join("deploy/notes/today.md")).unwrap(),
            "now a folder"
        );
        assert_eq!(
            std::fs::read_to_string(store.join("review/SKILL.md")).unwrap(),
            "review"
        );
        assert!(!store.join("broken").exists());
        assert!(codex.join("review").symlink_metadata().is_ok());
        assert!(codex.join("broken").symlink_metadata().is_err());
    }
}
