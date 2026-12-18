use std::path::{Path, PathBuf};

use anyhow::Result;
use corra_proto::*;

use crate::local;
use crate::local::store::{LocalStore, LocalThread};

pub(super) struct EventLog {
    store: LocalStore,
    history: bool,
    path: PathBuf,
}

fn noted(r: Result<()>, what: &str) {
    if let Err(e) = r {
        tracing::warn!("couldn't {what} in the local store: {e:#}");
    }
}

impl EventLog {
    pub(super) fn open(db: Option<&Path>, serving: bool) -> Result<EventLog> {
        match db {
            Some(path) => EventLog::at(path, true),
            None if serving => EventLog::at(&local::default_db_path(), true),
            None => EventLog::at(&local::default_db_path().with_file_name("events.db"), false),
        }
    }

    pub(super) fn at(path: &Path, history: bool) -> Result<EventLog> {
        EventLog::at_with_history(path, history)
    }

    fn at_with_history(path: &Path, history: bool) -> Result<EventLog> {
        if !history {
            let store = LocalStore::open(path).or_else(|e| {
                tracing::warn!(
                    "couldn't open {}, so unsent events are kept in memory only: {e:#}",
                    path.display()
                );
                LocalStore::in_memory()
            })?;
            return Ok(EventLog {
                store,
                history,
                path: path.to_path_buf(),
            });
        }
        let store = LocalStore::open(path)?;
        if let Err(e) = store.settle_interrupted() {
            tracing::warn!("couldn't settle threads interrupted by the last shutdown: {e:#}");
        }
        Ok(EventLog {
            store,
            history,
            path: path.to_path_buf(),
        })
    }

    pub(super) fn serves_app(&self) -> bool {
        self.history
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn store(&self) -> &LocalStore {
        &self.store
    }

    pub(super) fn append(&self, thread: ThreadId, seq: i64, ts: i64, event: &Event) {
        noted(
            self.store.append_event(thread, seq, ts, event),
            "save an event",
        );
    }

    pub(super) fn acked(&self, thread: ThreadId, seq: i64) {
        let r = if self.history {
            self.store.mark_acked(thread, seq)
        } else {
            self.store.forget_acked(thread, seq)
        };
        noted(r, "mark events the hub has");
    }

    pub(super) fn next_seq(&self, thread: ThreadId, offered: i64) -> i64 {
        match self.store.last_seq(thread) {
            Ok(last) => offered.max(last + 1),
            Err(e) => {
                tracing::warn!(%thread, "couldn't read the thread's last event: {e:#}");
                offered
            }
        }
    }

    pub(super) fn unsent(&self) -> Vec<(ThreadId, i64, i64, Event)> {
        self.store.unsynced_events().unwrap_or_else(|e| {
            tracing::warn!("couldn't read the events the hub doesn't have yet: {e:#}");
            vec![]
        })
    }

    pub(super) fn unsent_threads(&self) -> Vec<LocalThread> {
        self.store.unsynced_threads().unwrap_or_else(|e| {
            tracing::warn!("couldn't read the threads the hub doesn't have yet: {e:#}");
            vec![]
        })
    }

    pub(super) fn pending(&self) -> Vec<(ThreadId, i64)> {
        self.store.unsynced_thread_ids().unwrap_or_else(|e| {
            tracing::warn!("couldn't read which threads have unsent events: {e:#}");
            vec![]
        })
    }

    pub(super) fn mirror(&self, spec: &StartSpec) {
        if !self.history {
            return;
        }
        let now = now_ms();
        noted(
            self.store.upsert_thread(&LocalThread {
                id: spec.thread,
                title: String::new(),
                agent: spec.agent,
                cwd: spec.cwd.clone(),
                settings: spec.settings.clone(),
                session_id: spec.resume_session.clone(),
                status: ThreadStatus::Starting,
                created_at: now,
                updated_at: now,
                last_seq: spec.next_seq.saturating_sub(1),
                synced_thread: true,
                pinned_at: None,
                settled_at: None,
                hidden_at: None,
            }),
            "save a thread",
        );
        self.folder(&spec.cwd);
    }

    pub(super) fn folder(&self, cwd: &str) {
        noted(self.store.record_folder(cwd), "record a folder");
    }

    pub(super) fn status(&self, thread: ThreadId, status: ThreadStatus) {
        if self.history {
            noted(
                self.store.update_status(thread, status),
                "save a thread's status",
            );
        }
    }

    pub(super) fn session(&self, thread: ThreadId, session: &str) {
        if self.history {
            noted(
                self.store.update_session(thread, session),
                "save a thread's session",
            );
        }
    }
}
