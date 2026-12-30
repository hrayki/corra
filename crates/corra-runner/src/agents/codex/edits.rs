use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

const GUARDED: [&str; 3] = [".git", ".codex", ".agents"];

fn real(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return None;
    }
    path.ancestors().find_map(|up| {
        let found = std::fs::canonicalize(up).ok()?;
        Some(found.join(path.strip_prefix(up).ok()?))
    })
}

fn inside(path: &Path, roots: &[PathBuf]) -> bool {
    let Some(path) = real(path) else {
        return false;
    };
    roots.iter().filter_map(|r| real(r)).any(|root| {
        path.strip_prefix(&root).is_ok_and(|rest| {
            !rest
                .iter()
                .any(|p| GUARDED.iter().any(|g| p == OsStr::new(g)))
        })
    })
}

pub fn stay_in(changes: &Value, roots: &[PathBuf]) -> bool {
    let Some(changes) = changes.as_array().filter(|c| !c.is_empty()) else {
        return false;
    };
    changes.iter().all(|c| {
        let moved = c["kind"]["move_path"].as_str();
        c["path"]
            .as_str()
            .into_iter()
            .chain(moved)
            .all(|p| inside(Path::new(p), roots))
            && c["path"].is_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_edits_that_stay_in_the_workspace_go_without_asking() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        let other = dir.path().join("other");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::os::unix::fs::symlink(&other, work.join("link")).unwrap();
        let roots = [work.clone()];
        let at = |p: &str| json!([{ "path": work.join(p), "kind": { "type": "add" } }]);
        assert!(stay_in(&at("src/new/a.rs"), &roots));
        assert!(!stay_in(&at("../other/a.rs"), &roots));
        assert!(!stay_in(&at("link/a.rs"), &roots));
        assert!(!stay_in(&at(".git/hooks/pre-commit"), &roots));
        assert!(!stay_in(&at("app/.git/config"), &roots));
        assert!(!stay_in(&json!([]), &roots));
        assert!(!stay_in(&Value::Null, &roots));
        assert!(!stay_in(&json!([{ "path": "a.rs" }]), &roots));
        let moved = json!([{
            "path": work.join("a.rs"),
            "kind": { "type": "update", "move_path": other.join("a.rs") },
        }]);
        assert!(!stay_in(&moved, &roots));
    }
}
