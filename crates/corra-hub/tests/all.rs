use std::ffi::{OsStr, OsString};
use std::sync::OnceLock;

use tokio::sync::{Mutex, MutexGuard};

pub(crate) struct EnvGuard {
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(String, Option<OsString>)>,
}

impl EnvGuard {
    pub(crate) async fn lock() -> Self {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        Self {
            _lock: LOCK.get_or_init(|| Mutex::new(())).lock().await,
            saved: Vec::new(),
        }
    }

    pub(crate) fn set(&mut self, key: &str, val: impl AsRef<OsStr>) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_string(), std::env::var_os(key)));
        }
        unsafe { std::env::set_var(key, val) };
    }

    pub(crate) fn remove(&mut self, key: &str) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_string(), std::env::var_os(key)));
        }
        unsafe { std::env::remove_var(key) };
    }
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

pub(crate) async fn until<F, Fut>(hub: &corra_hub::hub::HubRef, what: &str, mut ready: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    use tokio::sync::broadcast::error::RecvError;
    let mut news = hub.subscribe();
    let waited = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !ready().await {
            match news.recv().await {
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return false,
            }
        }
        true
    })
    .await;
    assert_eq!(waited, Ok(true), "{what} never happened");
}

pub(crate) fn db_file(data: &std::path::Path) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(data.join("corra.db")).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    c
}

pub(crate) fn seed_default_branch(data: &std::path::Path, repo: &str, branch: &str) {
    db_file(data)
        .execute(
            "INSERT INTO default_branches (repo, branch, at) VALUES (?1, ?2, ?3)",
            rusqlite::params![repo, branch, corra_proto::now_ms()],
        )
        .unwrap();
}

mod all {
    mod antigravity;
    mod approvals;
    mod away;
    mod blobs;
    mod bucket;
    mod chatgpt;
    mod claude_sign_in;
    mod computers;
    mod deliveries;
    mod devices;
    mod downloads;
    mod env;
    mod exa;
    mod find;
    mod follow;
    mod fresh_machines;
    mod github_signin;
    mod github_tools;
    mod history;
    mod import;
    mod kinds;
    mod lease;
    mod local_sync;
    mod locking;
    mod media;
    mod merge;
    mod outdated;
    mod projects;
    mod push;
    mod queue;
    mod reminders;
    mod restart;
    mod retention;
    mod runtime_context;
    mod sandboxes;
    mod schema;
    mod schema_fixture;
    mod secret;
    mod security;
    mod seen;
    mod session_files;
    mod settle;
    mod setup;
    mod shared_agents;
    mod signin;
    mod sleep;
    mod speed_budget;
    mod started;
    mod status;
    mod strays;
    mod titles;
    mod tools_scope;
    mod update;
    mod uploads;
    mod usage;
    mod wake;
    mod window;
}

pub(crate) async fn sign_in_to_github(hub: &corra_hub::hub::Hub, token: &str) {
    let tokens = corra_hub::github_auth::Tokens {
        access_token: token.into(),
        expires_at: None,
        refresh_token: None,
        refresh_expires_at: None,
        login: "octocat".into(),
        needs_sign_in: false,
    };
    hub.secrets()
        .set(
            corra_hub::keys::GITHUB_SIGN_IN,
            &serde_json::to_string(&tokens).unwrap(),
        )
        .await
        .unwrap();
}
