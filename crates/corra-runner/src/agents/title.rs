use std::path::{Path, PathBuf};

const FOLDER: &str = "corra-title-";

type Then = Box<dyn FnOnce(&Path) + Send>;

pub struct Scratch {
    path: PathBuf,
    then: Option<Then>,
}

impl Scratch {
    pub fn new() -> std::io::Result<Scratch> {
        let path = std::env::temp_dir().join(format!("{FOLDER}{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&path)?;
        Ok(Scratch { path, then: None })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn on_drop(&mut self, then: impl FnOnce(&Path) + Send + 'static) {
        self.then = Some(Box::new(then));
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Some(then) = self.then.take() {
            then(&self.path);
        }
        if let Err(e) = std::fs::remove_dir_all(&self.path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("couldn't remove {}: {e}", self.path.display());
        }
    }
}

fn canonical(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

fn under(path: &Path, temp: &Path) -> bool {
    canonical(path)
        .strip_prefix(canonical(temp))
        .ok()
        .and_then(|rest| rest.components().next())
        .is_some_and(|first| first.as_os_str().to_string_lossy().starts_with(FOLDER))
}

pub fn is_folder(path: &str) -> bool {
    under(Path::new(path), &std::env::temp_dir())
}

pub fn clean_title(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line
        .trim_start_matches(|c: char| c == '#' || c.is_whitespace())
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '*' | '“' | '”'))
        .trim_end_matches('.')
        .trim();
    let line = line
        .strip_prefix("Title:")
        .or_else(|| line.strip_prefix("title:"))
        .unwrap_or(line)
        .trim();
    (!line.is_empty() && line.chars().count() <= 80).then(|| line.to_string())
}

#[cfg(test)]
mod title_tests {
    use super::clean_title;

    #[test]
    fn a_title_comes_out_bare_however_the_model_wraps_it() {
        assert_eq!(
            clean_title("\"Split the session store\"\n").as_deref(),
            Some("Split the session store")
        );
        assert_eq!(
            clean_title("Title: Fix the flaky login test.").as_deref(),
            Some("Fix the flaky login test")
        );
        assert_eq!(
            clean_title("**Web Push on Android**").as_deref(),
            Some("Web Push on Android")
        );
        assert_eq!(clean_title("\n\n  "), None);
        assert_eq!(clean_title(&"x".repeat(81)), None);
    }
}

#[cfg(test)]
mod folder_tests {
    use super::{Scratch, is_folder, under};

    #[test]
    fn only_a_title_sessions_own_folder_counts_as_one() {
        let made = Scratch::new().unwrap();
        assert!(is_folder(&made.path().to_string_lossy()));
        assert!(is_folder(&made.path().join("src").to_string_lossy()));
        let tmp = std::env::temp_dir();
        assert!(!is_folder(&tmp.join("corra-titles").to_string_lossy()));
        assert!(!is_folder(
            &tmp.join("work/corra-title-x").to_string_lossy()
        ));
        assert!(!is_folder("/home/me/corra-title-x"));
    }

    #[test]
    fn a_title_folder_counts_when_the_agent_names_it_by_its_real_path() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        std::fs::create_dir_all(real.join("corra-title-1")).unwrap();
        let link = root.path().join("tmp");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(under(&real.join("corra-title-1"), &link));
        assert!(under(&link.join("corra-title-1"), &real));
        assert!(!under(&real.join("other"), &link));
    }

    #[test]
    fn a_dropped_title_session_leaves_nothing_behind() {
        let forgotten = std::sync::Arc::new(std::sync::Mutex::new(None));
        let path = {
            let mut scratch = Scratch::new().unwrap();
            std::fs::write(scratch.path().join("session.jsonl"), "{}").unwrap();
            let seen = forgotten.clone();
            scratch.on_drop(move |dir| *seen.lock().unwrap() = Some(dir.to_path_buf()));
            scratch.path().to_path_buf()
        };
        assert!(!path.exists());
        assert_eq!(forgotten.lock().unwrap().as_deref(), Some(path.as_path()));
    }
}
