use std::path::{Path, PathBuf};

use serde_json::Value;

const VERSION: u32 = 3;

const SKILL_FOLDERS: [&str; 5] = [
    ".claude/skills",
    ".gemini/skills",
    ".agents/skills",
    ".codex/skills",
    ".config/opencode/skills",
];

const OLD_NOTE: &str = "@AGENTS.md\n";

pub fn once(managed: bool) {
    let home = crate::paths::home();
    let state = state(&crate::paths::corra_dir_in(&home));
    if done(&state) >= VERSION {
        return;
    }
    let mut removed = vec![];
    let mut failed = old_kit(&home, managed, &mut removed);
    failed.extend(old_git(&crate::paths::corra_dir_in(&home), &mut removed));
    for r in &removed {
        tracing::info!("removed what an older corra left: {r}");
    }
    for f in &failed {
        tracing::warn!("couldn't remove what an older corra left: {f}");
    }
    if failed.is_empty() {
        record(&state);
    }
}

pub(crate) fn state(corra: &Path) -> PathBuf {
    corra.join("cleaned")
}

fn done(state: &Path) -> u32 {
    std::fs::read_to_string(state)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

fn record(state: &Path) {
    let written = state
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(state, VERSION.to_string()));
    if let Err(e) = written {
        tracing::warn!("couldn't note the cleanup as done: {e}");
    }
}

fn old_git(corra: &Path, removed: &mut Vec<String>) -> Vec<String> {
    let mut failed = vec![];
    for left in [
        "access",
        "gh/bin",
        "gh/withheld",
        "opencode/bin",
        "opencode/sessions",
    ] {
        let path = corra.join(left);
        let gone = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match gone {
            Ok(()) => removed.push(path.display().to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => failed.push(format!("{}: {e}", path.display())),
        }
    }
    failed
}

fn old_kit(home: &Path, managed: bool, removed: &mut Vec<String>) -> Vec<String> {
    let corra = crate::paths::corra_dir_in(home);
    let kit = corra.join("kit");
    let applied = corra.join("kit.applied");
    let mut failed = vec![];
    if !kit.exists() && !applied.exists() {
        return failed;
    }
    let mut gone = |path: &Path, result: std::io::Result<()>| match result {
        Ok(()) => removed.push(path.display().to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => failed.push(format!("{}: {e}", path.display())),
    };
    for folder in SKILL_FOLDERS {
        let Ok(entries) = std::fs::read_dir(home.join(folder)) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if std::fs::read_link(&path).is_ok_and(|t| t.starts_with(&kit)) {
                gone(&path, std::fs::remove_file(&path));
            }
        }
    }
    if managed {
        let shared = kit.join("shared");
        let rules = std::fs::read(shared.join("AGENTS.md")).ok();
        for file in [
            home.join(".claude/CLAUDE.md"),
            home.join(".gemini/AGENTS.md"),
        ] {
            let ours = rules.is_none() || std::fs::read(&file).ok() == rules;
            if ours && file.exists() {
                gone(&file, std::fs::remove_file(&file));
            }
        }
        let settings = home.join(".claude/settings.json");
        if let Some(r) = unmerge_settings(&settings, &shared.join("claude-settings.json")) {
            gone(&settings, r);
        }
        for project in folders_in(&home.join("projects")) {
            let (agents, claude) = (project.join("AGENTS.md"), project.join("CLAUDE.md"));
            if project.join(".git").exists()
                || std::fs::read_to_string(&claude).ok().as_deref() != Some(OLD_NOTE)
            {
                continue;
            }
            gone(&claude, std::fs::remove_file(&claude));
            gone(&agents, std::fs::remove_file(&agents));
        }
    }
    for path in [corra.join("kit.new"), kit] {
        if path.exists() {
            let r = std::fs::remove_dir_all(&path);
            gone(&path, r);
        }
    }
    gone(&applied, std::fs::remove_file(&applied));
    failed
}

fn folders_in(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect()
}

fn unmerge_settings(settings: &Path, kit: &Path) -> Option<std::io::Result<()>> {
    let mut have: Value = serde_json::from_slice(&std::fs::read(settings).ok()?).ok()?;
    let mut merged: Value = std::fs::read(kit)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    merged["disableClaudeAiConnectors"] = Value::Bool(true);
    let before = have.clone();
    unmerge(&mut have, &merged);
    if have == before {
        return None;
    }
    if have.as_object().is_some_and(serde_json::Map::is_empty) {
        return Some(std::fs::remove_file(settings));
    }
    let text = serde_json::to_vec_pretty(&have).map_err(std::io::Error::other);
    Some(text.and_then(|t| std::fs::write(settings, t)))
}

fn unmerge(have: &mut Value, merged: &Value) {
    match (have, merged) {
        (Value::Object(have), Value::Object(merged)) => {
            for (k, v) in merged {
                let Some(mine) = have.get_mut(k) else {
                    continue;
                };
                if mine == v {
                    have.remove(k);
                    continue;
                }
                unmerge(mine, v);
                let emptied = match mine {
                    Value::Object(o) => o.is_empty(),
                    Value::Array(a) => a.is_empty(),
                    Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
                };
                if emptied {
                    have.remove(k);
                }
            }
        }
        (Value::Array(have), Value::Array(merged)) => have.retain(|v| !merged.contains(v)),
        (Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_), _)
        | (Value::Object(_) | Value::Array(_), _) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn old_kit_home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        let kit = crate::paths::corra_dir_in(h).join("kit");
        put(&kit.join("shared/AGENTS.md"), "Old shared rules.\n");
        put(&kit.join("shared/skills/review/SKILL.md"), "review");
        put(
            &kit.join("shared/claude-settings.json"),
            r#"{"autoMemoryEnabled":false,"env":{"NONESSENTIAL":"1"},"permissions":{"deny":["Read(~/.ssh/**)"]}}"#,
        );
        put(
            &crate::paths::corra_dir_in(h).join("kit.applied"),
            r#"{"setup":"web"}"#,
        );
        put(&h.join(".claude/CLAUDE.md"), "Old shared rules.\n");
        put(&h.join(".gemini/AGENTS.md"), "Old shared rules.\n");
        put(
            &h.join(".claude/settings.json"),
            r#"{"autoMemoryEnabled":false,"disableClaudeAiConnectors":true,"env":{"NONESSENTIAL":"1","MINE":"2"},"permissions":{"deny":["Read(~/.ssh/**)","Read(secrets/**)"]},"model":"opus"}"#,
        );
        for folder in [".claude/skills", ".gemini/skills"] {
            std::fs::create_dir_all(h.join(folder)).unwrap();
            std::os::unix::fs::symlink(
                kit.join("shared/skills/review"),
                h.join(folder).join("review"),
            )
            .unwrap();
        }
        std::fs::create_dir_all(h.join(".agents/skills/mine")).unwrap();
        std::os::unix::fs::symlink(
            crate::paths::corra_dir_in(h).join("agents/.claude/skills/new"),
            h.join(".agents/skills/new"),
        )
        .unwrap();
        put(&h.join("projects/web/AGENTS.md"), "Web rules.\n");
        put(&h.join("projects/web/CLAUDE.md"), OLD_NOTE);
        put(&h.join("projects/api/.git/HEAD"), "ref: refs/heads/main\n");
        put(&h.join("projects/api/AGENTS.md"), "The repo's own.\n");
        put(&h.join("projects/api/CLAUDE.md"), OLD_NOTE);
        home
    }

    #[test]
    fn a_machine_corra_made_loses_everything_the_old_kit_wrote() {
        let home = old_kit_home();
        let h = home.path();
        let mut removed = vec![];
        assert!(old_kit(h, true, &mut removed).is_empty());
        let corra = crate::paths::corra_dir_in(h);
        for gone in [corra.join("kit"), corra.join("kit.applied")] {
            assert!(!gone.exists(), "{} stayed", gone.display());
        }
        for gone in [
            ".claude/CLAUDE.md",
            ".gemini/AGENTS.md",
            ".claude/skills/review",
            ".gemini/skills/review",
            "projects/web/AGENTS.md",
            "projects/web/CLAUDE.md",
        ] {
            assert!(h.join(gone).symlink_metadata().is_err(), "{gone} stayed");
        }
        let settings: Value =
            serde_json::from_slice(&std::fs::read(h.join(".claude/settings.json")).unwrap())
                .unwrap();
        assert_eq!(
            settings,
            serde_json::json!({ "env": { "MINE": "2" }, "permissions": { "deny": ["Read(secrets/**)"] }, "model": "opus" })
        );
        assert!(h.join("projects/api/AGENTS.md").exists(), "a repo's own");
        assert!(h.join(".agents/skills/mine").is_dir());
        assert!(h.join(".agents/skills/new").symlink_metadata().is_ok());
        assert!(old_kit(h, true, &mut removed).is_empty());
    }

    #[test]
    fn a_paired_computer_loses_only_the_old_kits_links_and_folder() {
        let home = old_kit_home();
        let h = home.path();
        let mut removed = vec![];
        assert!(old_kit(h, false, &mut removed).is_empty());
        let corra = crate::paths::corra_dir_in(h);
        for gone in [corra.join("kit"), corra.join("kit.applied")] {
            assert!(!gone.exists(), "{} stayed", gone.display());
        }
        for gone in [".claude/skills/review", ".gemini/skills/review"] {
            assert!(h.join(gone).symlink_metadata().is_err(), "{gone} stayed");
        }
        for kept in [
            ".claude/CLAUDE.md",
            ".gemini/AGENTS.md",
            ".claude/settings.json",
            "projects/web/AGENTS.md",
            "projects/web/CLAUDE.md",
        ] {
            assert!(h.join(kept).exists(), "{kept} went");
        }
        assert!(
            std::fs::read_to_string(h.join(".claude/settings.json"))
                .unwrap()
                .contains("disableClaudeAiConnectors")
        );
    }

    #[test]
    fn a_home_the_old_kit_never_touched_is_left_alone() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        put(&h.join(".claude/CLAUDE.md"), "Mine.\n");
        put(&h.join("projects/web/CLAUDE.md"), OLD_NOTE);
        let mut removed = vec![];
        assert!(old_kit(h, true, &mut removed).is_empty());
        assert!(removed.is_empty());
        assert!(h.join(".claude/CLAUDE.md").exists() && h.join("projects/web/CLAUDE.md").exists());
    }
}
