use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use super::HARNESSES;
use super::updates::Places;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Mark {
    size: u64,
    modified: Option<SystemTime>,
}

impl Mark {
    fn of(program: &Path) -> Option<Mark> {
        let m = std::fs::metadata(program).ok()?;
        m.is_file().then(|| Mark {
            size: m.len(),
            modified: m.modified().ok(),
        })
    }
}

type CameWith = BTreeMap<PathBuf, Mark>;

fn folders() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).collect()
}

fn load(places: &Places) -> Option<CameWith> {
    serde_json::from_slice(&std::fs::read(places.came_with()).ok()?).ok()
}

pub fn on_cloud_machine() -> bool {
    Places::here(true).came_with().exists()
}

pub fn note() -> bool {
    let places = Places::here(true);
    if on_cloud_machine() {
        return false;
    }
    if let Err(e) = noted(&places, &folders()) {
        tracing::warn!("couldn't note which agents this machine came with: {e:#}");
    }
    true
}

fn noted(places: &Places, folders: &[PathBuf]) -> anyhow::Result<()> {
    let used_before = places.record().exists();
    if used_before {
        super::claude::adopt(places)?;
    }
    let since = used_before.then(|| started_at(places));
    let found: CameWith = HARNESSES
        .iter()
        .flat_map(|h| folders.iter().map(|d| d.join(h.program())))
        .filter(|p| !places.keeps(p))
        .filter(|p| since.is_none_or(|t| t.is_some_and(|t| put_there_before(p, t))))
        .filter_map(|p| Some((p.clone(), Mark::of(&p)?)))
        .collect();
    std::fs::create_dir_all(places.corra())?;
    let file = places.came_with();
    let next = file.with_extension(super::updates::PART);
    std::fs::write(&next, serde_json::to_vec(&found)?)?;
    Ok(std::fs::rename(&next, &file)?)
}

fn started_at(places: &Places) -> Option<SystemTime> {
    let first_start = crate::cleanup::state(&places.corra());
    std::fs::metadata(first_start).ok()?.modified().ok()
}

fn put_there_before(program: &Path, then: SystemTime) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(m) = std::fs::metadata(program) else {
        return false;
    };
    then.duration_since(SystemTime::UNIX_EPOCH)
        .is_ok_and(|t| m.ctime() < i64::try_from(t.as_secs()).unwrap_or(i64::MAX))
}

pub fn on_path(program: &str) -> Option<PathBuf> {
    first(&Places::here(false), &folders(), program)
}

fn first(places: &Places, folders: &[PathBuf], program: &str) -> Option<PathBuf> {
    let came_with = load(places).unwrap_or_default();
    folders
        .iter()
        .map(|d| d.join(program))
        .filter(|p| p.is_file())
        .find(|p| {
            came_with
                .get(p)
                .is_none_or(|had| Mark::of(p).as_ref() != Some(had))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(at: PathBuf, text: &str) -> PathBuf {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, text).unwrap();
        at
    }

    fn places(home: &Path) -> Places {
        Places {
            home: home.to_path_buf(),
            ..Places::here(true)
        }
    }

    #[test]
    fn an_agent_the_provider_ships_is_passed_over_and_one_the_setup_installs_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(&dir.path().join("home"));
        let (shims, system) = (dir.path().join("shims"), dir.path().join("system"));
        let path = [shims.clone(), system.clone()];
        for program in ["claude", "codex", "opencode", "agy"] {
            put(system.join(program), "shipped");
        }
        noted(&places, &path).unwrap();
        for program in ["claude", "codex", "opencode", "agy"] {
            assert_eq!(first(&places, &path, program), None, "{program}");
        }

        put(system.join("codex"), "installed by the setup script");
        assert_eq!(first(&places, &path, "codex"), Some(system.join("codex")));
        let shim = put(shims.join("opencode"), "mise");
        assert_eq!(first(&places, &path, "opencode"), Some(shim));
    }

    #[test]
    fn a_machine_from_before_keeps_its_claude_and_passes_over_what_it_came_with() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(&dir.path().join("home"));
        let system = dir.path().join("system");
        put(places.record(), "{}");
        let old = put(
            places.home.join(".local/share/claude/versions/2.1.1"),
            "claude",
        );
        let link = places.home.join(".local/bin/claude");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&old, &link).unwrap();
        put(system.join("opencode"), "shipped");
        let first_start = std::fs::File::create(crate::cleanup::state(&places.corra())).unwrap();
        let later = SystemTime::now() + std::time::Duration::from_secs(60);
        first_start.set_modified(later).unwrap();

        noted(&places, std::slice::from_ref(&system)).unwrap();
        assert_eq!(
            first(&places, std::slice::from_ref(&system), "opencode"),
            None
        );
        assert_eq!(std::fs::read(places.claude_launcher()).unwrap(), b"claude");
        assert_eq!(std::fs::read(&link).unwrap(), b"claude");
        assert!(!old.exists());
    }
}
