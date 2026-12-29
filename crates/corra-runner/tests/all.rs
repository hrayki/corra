use std::ffi::{OsStr, OsString};
use std::sync::OnceLock;

use tokio::sync::{Mutex, MutexGuard};

pub(crate) const RETRY: std::time::Duration = std::time::Duration::from_millis(10);

pub(crate) struct EnvGuard {
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(String, Option<OsString>)>,
}

impl EnvGuard {
    pub(crate) async fn lock() -> Self {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        let mut guard = Self {
            _lock: LOCK.get_or_init(|| Mutex::new(())).lock().await,
            saved: Vec::new(),
        };
        guard.set("PATH", path_without_agents());
        guard
    }

    pub(crate) fn set(&mut self, key: &str, val: impl AsRef<OsStr>) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_string(), std::env::var_os(key)));
        }
        unsafe { std::env::set_var(key, val) };
    }

    pub(crate) fn unset(&mut self, key: &str) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_string(), std::env::var_os(key)));
        }
        unsafe { std::env::remove_var(key) };
    }
}

fn path_without_agents() -> OsString {
    let holds_one = |dir: &std::path::PathBuf| {
        ["claude", "codex", "opencode", "agy"]
            .iter()
            .any(|agent| dir.join(agent).exists())
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::env::split_paths(&path).filter(|dir| !holds_one(dir))).unwrap()
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, prev) in self.saved.iter().rev() {
            match prev {
                Some(v) => unsafe { std::env::set_var(key, v) },
                None => unsafe { std::env::remove_var(key) },
            }
        }
    }
}

mod all {
    mod copy;
    mod deliveries;
    mod gh;
    mod hub_silence;
    mod linked;
    mod local_daemon;
    mod local_store;
    #[cfg(target_os = "linux")]
    mod reaper;
    mod reliability;
    mod rewind;
    mod session_sync;
    mod setup;
    mod sign_in;
    mod telemetry;
    mod upgrade;
}
