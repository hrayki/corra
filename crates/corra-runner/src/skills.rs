use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Result, anyhow};
use base64::Engine;
use corra_proto::runner::Skill;

pub fn apply(wanted: Option<&[Skill]>, folders: &[PathBuf], log: &mut Vec<String>) -> Result<()> {
    apply_in(&crate::paths::corra_dir(), wanted, folders, log)
}

fn apply_in(
    corra: &Path,
    wanted: Option<&[Skill]>,
    folders: &[PathBuf],
    log: &mut Vec<String>,
) -> Result<()> {
    let shared = corra.join("agents");
    let store = shared.join(".claude/skills");
    let names: Vec<&str> = wanted
        .unwrap_or_default()
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    for folder in folders {
        unlink(corra, folder, &store, &names, log)?;
    }
    let Some(skills) = wanted else {
        if shared.exists() {
            std::fs::remove_dir_all(&shared)?;
        }
        return Ok(());
    };
    std::fs::create_dir_all(&store)?;
    for entry in std::fs::read_dir(&store)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !names.contains(&name.as_str()) {
            std::fs::remove_dir_all(entry.path())?;
            log.push(format!("Removed the skill {name}"));
        }
    }
    for skill in skills {
        if write_skill(&store.join(&skill.name), skill)? {
            log.push(format!("Wrote the skill {}", skill.name));
        }
    }
    for folder in folders {
        link(corra, folder, &store, &names, log)?;
    }
    Ok(())
}

fn unlink(
    corra: &Path,
    folder: &Path,
    store: &Path,
    names: &[&str],
    log: &mut Vec<String>,
) -> Result<()> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Ok(());
    };
    for entry in entries {
        let path = entry?.path();
        let Ok(target) = std::fs::read_link(&path) else {
            continue;
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let wanted = names.contains(&name.as_ref()) && target == store.join(name.as_ref());
        if target.starts_with(corra) && !wanted {
            std::fs::remove_file(&path)?;
            log.push(format!("Unlinked {}", path.display()));
        }
    }
    Ok(())
}

fn link(
    corra: &Path,
    folder: &Path,
    store: &Path,
    names: &[&str],
    log: &mut Vec<String>,
) -> Result<()> {
    for name in names {
        let path = folder.join(name);
        let target = store.join(name);
        match std::fs::read_link(&path) {
            Ok(t) if t == target => continue,
            Ok(t) if t.starts_with(corra) => std::fs::remove_file(&path)?,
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
        std::fs::create_dir_all(folder)?;
        std::os::unix::fs::symlink(&target, &path)?;
    }
    Ok(())
}

fn write_skill(dir: &Path, skill: &Skill) -> Result<bool> {
    let mut changed = false;
    let mut kept: Vec<PathBuf> = vec![];
    for f in &skill.files {
        let rel = Path::new(&f.path);
        if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(anyhow!(
                "{} isn't a path inside the skill {}",
                f.path,
                skill.name
            ));
        }
        let data = base64::engine::general_purpose::STANDARD.decode(&f.data)?;
        let path = dir.join(rel);
        let mode = if f.executable { 0o755 } else { 0o644 };
        let same = std::fs::read(&path).is_ok_and(|old| old == data)
            && std::fs::metadata(&path).is_ok_and(|m| m.permissions().mode() & 0o777 == mode);
        if !same {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, &data)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))?;
            changed = true;
        }
        kept.push(path);
    }
    changed |= prune(dir, &kept)?;
    Ok(changed)
}

fn prune(dir: &Path, kept: &[PathBuf]) -> Result<bool> {
    let mut changed = false;
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() && !path.is_symlink() {
            if kept.iter().any(|k| k.starts_with(&path)) {
                changed |= prune(&path, kept)?;
            } else {
                std::fs::remove_dir_all(&path)?;
                changed = true;
            }
        } else if !kept.contains(&path) {
            std::fs::remove_file(&path)?;
            changed = true;
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use corra_proto::app::SkillFile;

    fn skill(name: &str, files: &[(&str, &str, bool)]) -> Skill {
        Skill {
            name: name.into(),
            files: files
                .iter()
                .map(|(path, text, executable)| SkillFile {
                    path: (*path).into(),
                    data: base64::engine::general_purpose::STANDARD.encode(text),
                    executable: *executable,
                })
                .collect(),
        }
    }

    #[test]
    fn skills_reach_each_agents_folder_without_touching_the_users_own() {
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
        let wanted = vec![
            skill("review", &[("SKILL.md", "---\nname: review\n---\n", false)]),
            skill(
                "deploy",
                &[
                    ("SKILL.md", "deploy", false),
                    ("scripts/go.sh", "#!/bin/sh\n", true),
                ],
            ),
        ];
        let mut log = vec![];
        apply_in(&corra, Some(&wanted), &folders, &mut log).unwrap();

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

        let fewer = vec![skill("deploy", &[("SKILL.md", "deploy, again", false)])];
        apply_in(&corra, Some(&fewer), &folders, &mut log).unwrap();
        assert!(!store.join("review").exists() && !store.join("deploy/scripts").exists());
        assert!(codex.join("review").symlink_metadata().is_err());

        apply_in(&corra, None, &folders, &mut log).unwrap();
        assert!(!corra.join("agents").exists());
        assert!(codex.join("deploy").symlink_metadata().is_err());
        assert!(gemini.join("review").is_dir());
    }
}
