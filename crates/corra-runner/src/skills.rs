use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use corra_host::{Load, Priority, Transfers, Tried};
use corra_proto::runner::{Skill, SkillFileRef};
use futures_util::StreamExt;

use crate::sync::unsent;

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
    let fetch = |sha256: &str| {
        let request = client
            .get(format!("{base}/runner/skill/{sha256}"))
            .bearer_auth(hub.token);
        async move {
            let answer = match request.send().await {
                Ok(answer) => answer,
                Err(e) => return unsent(e),
            };
            if let Err(e) = answer.error_for_status_ref() {
                return Tried::answered(answer.status().as_u16(), e.into());
            }
            match answer.bytes().await {
                Ok(data) => Tried::Done(data.to_vec()),
                Err(e) => unsent(e),
            }
        }
    };
    let gate = crate::transfers();
    apply_in(
        &crate::paths::corra_dir(),
        wanted,
        folders,
        fetch,
        gate,
        log,
    )
    .await
}

async fn apply_in<F, Fut>(
    corra: &Path,
    wanted: Option<&[Skill]>,
    folders: &[PathBuf],
    fetch: F,
    gate: &Transfers,
    log: &mut Vec<String>,
) -> Result<()>
where
    F: Fn(&str) -> Fut,
    Fut: Future<Output = Tried<Vec<u8>, anyhow::Error>>,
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
    let arrived = shared.join("arrived");
    std::fs::create_dir_all(&arrived)?;
    let lost = bring(&store, skills, &arrived, fetch, gate).await;
    let mut ready: Vec<&str> = vec![];
    let mut failed: Vec<&str> = vec![];
    for skill in skills {
        let dir = store.join(&skill.name);
        match write_skill(&dir, skill, &arrived, &lost) {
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
    std::fs::remove_dir_all(&arrived)?;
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
                    "Left {} as it is, since Corra didn't make it",
                    path.display()
                ));
                continue;
            }
            Err(_) if path.symlink_metadata().is_ok() => {
                log.push(format!(
                    "Left {} as it is, since Corra didn't make it",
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

pub(crate) fn sha256_hex(data: &[u8]) -> String {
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

fn sound(skill: &Skill) -> Result<()> {
    if !inside(&skill.name) || skill.name.contains('/') {
        bail!("{} isn't a skill's name", skill.name);
    }
    if let Some(f) = skill.files.iter().find(|f| !inside(&f.path)) {
        bail!("{} isn't a path inside the skill", f.path);
    }
    Ok(())
}

fn mode(f: &SkillFileRef) -> u32 {
    if f.executable { 0o755 } else { 0o644 }
}

async fn bring<F, Fut>(
    store: &Path,
    skills: &[Skill],
    arrived: &Path,
    fetch: F,
    gate: &Transfers,
) -> HashMap<String, String>
where
    F: Fn(&str) -> Fut,
    Fut: Future<Output = Tried<Vec<u8>, anyhow::Error>>,
{
    let lacking: BTreeMap<&str, u64> = skills
        .iter()
        .filter(|s| sound(s).is_ok())
        .flat_map(|s| s.files.iter().map(|f| (store.join(&s.name), f)))
        .filter(|(dir, f)| !holds(&dir.join(&f.path), &f.sha256, mode(f)))
        .filter(|(_, f)| !holds(&arrived.join(&f.sha256), &f.sha256, 0o644))
        .map(|(_, f)| (f.sha256.as_str(), f.size))
        .collect();
    let one = |(sha256, size): (&str, u64)| {
        let (sha256, fetch) = (sha256.to_string(), &fetch);
        async move {
            let get = || async {
                let got = fetch(&sha256).await;
                match &got {
                    Tried::Done(data) if sha256_hex(data) != sha256 => {
                        Tried::Failed(anyhow!("it didn't arrive whole"))
                    }
                    Tried::Done(_) | Tried::Throttled(_) | Tried::Failed(_) | Tried::Refused(_) => {
                        got
                    }
                }
            };
            let got = gate.run(Priority::Waited, Load::in_memory(size), get);
            let kept = got.await.and_then(|data| {
                let to = arrived.join(&sha256);
                place(&data, &to, 0o644).with_context(|| format!("writing {}", to.display()))
            });
            kept.err().map(|e| (sha256, format!("{e:#}")))
        }
    };
    let coming: Vec<_> = lacking.into_iter().map(one).collect();
    futures_util::stream::iter(coming)
        .buffer_unordered(gate.most())
        .filter_map(async |lost| lost)
        .collect()
        .await
}

fn place(data: &[u8], to: &Path, mode: u32) -> std::io::Result<()> {
    let part = to.with_file_name(format!(
        ".{}.part",
        to.file_name().unwrap_or_default().to_string_lossy()
    ));
    std::fs::write(&part, data)?;
    std::fs::set_permissions(&part, std::fs::Permissions::from_mode(mode))?;
    std::fs::rename(&part, to)
}

fn write_skill(
    dir: &Path,
    skill: &Skill,
    arrived: &Path,
    lost: &HashMap<String, String>,
) -> Result<bool> {
    sound(skill)?;
    if let Some((f, why)) = skill
        .files
        .iter()
        .find_map(|f| Some((f, lost.get(&f.sha256)?)))
    {
        bail!("{} didn't come: {why}", f.path);
    }
    if std::fs::symlink_metadata(dir).is_ok_and(|m| !m.is_dir()) {
        std::fs::remove_file(dir)?;
    }
    std::fs::create_dir_all(dir)?;
    let kept: Vec<PathBuf> = skill.files.iter().map(|f| dir.join(&f.path)).collect();
    let mut changed = prune(dir, &kept)?;
    for (f, path) in skill.files.iter().zip(&kept) {
        if holds(path, &f.sha256, mode(f)) {
            continue;
        }
        let data = std::fs::read(arrived.join(&f.sha256))?;
        let parent = path
            .parent()
            .ok_or_else(|| anyhow!("{} has no folder", f.path))?;
        std::fs::create_dir_all(parent)?;
        place(&data, path, mode(f))?;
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
    use super::*;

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
            let fetch = |sha256: &str| {
                self.asked.borrow_mut().push(sha256.to_string());
                let found = self.files.get(sha256).cloned();
                async move { found.map_or_else(|| Tried::Refused(anyhow!("it has none")), Tried::Done) }
            };
            let gate = Transfers::new(8, 1 << 20, corra_host::Strain::default());
            apply_in(corra, wanted, folders, fetch, &gate, log).await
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
        let applied = hub.apply(&corra, Some(&after), &folders, &mut log).await;
        assert!(applied.is_err());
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

    #[tokio::test(start_paused = true)]
    async fn skill_files_come_side_by_side_and_one_that_failed_is_asked_for_again() {
        let home = tempfile::tempdir().unwrap();
        let mut hub = Hub::new();
        let wanted = [hub.skill(
            "review",
            &[("SKILL.md", "one", false), ("b.md", "two", false)],
        )];
        let both = tokio::sync::Barrier::new(2);
        let fetch = |sha256: &str| {
            let first = !hub.asked.borrow().iter().any(|asked| asked == sha256);
            hub.asked.borrow_mut().push(sha256.to_string());
            let (data, both) = (hub.files[sha256].clone(), &both);
            async move {
                if first {
                    both.wait().await;
                    return Tried::Failed(anyhow!("the connection broke"));
                }
                Tried::Done(data)
            }
        };
        let gate = Transfers::new(8, 1 << 20, corra_host::Strain::default());
        let mut log = vec![];
        let applied = apply_in(home.path(), Some(&wanted), &[], fetch, &gate, &mut log);
        tokio::time::timeout(Duration::from_secs(60), applied)
            .await
            .expect("one file waited for the other")
            .unwrap();
        assert_eq!(hub.asked.borrow().len(), 4);
        let store = home.path().join("agents/.claude/skills/review");
        assert_eq!(std::fs::read_to_string(store.join("b.md")).unwrap(), "two");
        assert!(!home.path().join("agents/arrived").exists());
    }
}
