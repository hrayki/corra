use std::collections::HashSet;
use std::path::Path;

use anyhow::Result;
use corra_proto::mcp::McpServer;
use corra_proto::*;

use crate::copy::hubs::{self, Hub};
use crate::copy::{Copy, OwnThread};
use crate::local;
use crate::local::queue::{EventQueue, EventsPage, QueueCursor, UnsentPage};

pub(super) enum Storage {
    Copy {
        copy: Copy,
        local: crate::local::state::Local,
    },
    Queue(EventQueue),
}

pub(super) struct EventLog {
    storage: Storage,
    history: bool,
}

fn noted(r: Result<()>, what: &str) {
    if let Err(e) = r {
        tracing::warn!("couldn't {what} in the local store: {e:#}");
    }
}

impl EventLog {
    pub(super) fn open(
        data_dir: Option<&Path>,
        serving: bool,
        hub: Option<Hub>,
    ) -> Result<EventLog> {
        let dir = data_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(local::default_data_dir);
        if serving {
            let path = match &hub {
                Some(hub) => hub.copy_in(&dir)?,
                None => hubs::last_used_in(&dir)?,
            };
            let (copy, local) = Copy::open_shared(&path)?;
            if let Some(hub) = &hub {
                local.note_hub(hub)?;
            }
            if let Err(e) = copy.settle_interrupted() {
                tracing::warn!("couldn't settle threads interrupted by the last shutdown: {e:#}");
            }
            return Ok(EventLog {
                storage: Storage::Copy { copy, local },
                history: true,
            });
        }
        let path = dir.join("events.db");
        let queue = EventQueue::open(&path).or_else(|e| {
            tracing::warn!(
                "couldn't open {}, so unsent events are kept in memory only: {e:#}",
                path.display()
            );
            EventQueue::in_memory()
        })?;
        Ok(EventLog {
            storage: Storage::Queue(queue),
            history: false,
        })
    }

    pub(super) fn serves_app(&self) -> bool {
        self.history
    }

    pub(super) fn copy(&self) -> Option<&Copy> {
        match &self.storage {
            Storage::Copy { copy, .. } => Some(copy),
            Storage::Queue(_) => None,
        }
    }

    pub(super) fn is_seeded(&self, thread: ThreadId) -> bool {
        match &self.storage {
            Storage::Copy { copy, .. } => copy.is_seeded(thread).unwrap_or(false),
            Storage::Queue(_) => false,
        }
    }

    pub(super) fn own_thread(&self, thread: ThreadId) -> Option<OwnThread> {
        match &self.storage {
            Storage::Copy { local, .. } => local.own_thread(thread).ok().flatten(),
            Storage::Queue(_) => None,
        }
    }

    pub(super) fn unacked_last_seq(&self, thread: ThreadId) -> Option<i64> {
        match &self.storage {
            Storage::Copy { local, .. } => local.unacked_last_seq(thread).ok().flatten(),
            Storage::Queue(_) => None,
        }
    }

    pub(super) fn queue_events_after_batch(
        &self,
        thread: ThreadId,
        after: i64,
        limit: usize,
    ) -> Result<EventsPage> {
        match &self.storage {
            Storage::Copy { local, .. } => local.queue_events_after_batch(thread, after, limit),
            Storage::Queue(queue) => queue.events_after_batch(thread, after, limit),
        }
    }

    pub(super) fn unsent_batch(&self, after: &QueueCursor, limit: usize) -> Result<UnsentPage> {
        match &self.storage {
            Storage::Copy { local, .. } => local.unsent_batch(after, limit),
            Storage::Queue(queue) => queue.unsent_batch(after, limit),
        }
    }

    pub(super) fn queue_event(
        &self,
        thread: ThreadId,
        seq: i64,
    ) -> Result<Option<(i64, i64, Event)>> {
        match &self.storage {
            Storage::Copy { local, .. } => local.queue_event(thread, seq),
            Storage::Queue(queue) => queue.queue_event(thread, seq),
        }
    }

    pub(super) fn queue_count_between(
        &self,
        thread: ThreadId,
        after: i64,
        before: i64,
    ) -> Result<i64> {
        match &self.storage {
            Storage::Copy { local, .. } => local.queue_count_between(thread, after, before),
            Storage::Queue(queue) => queue.count_events_between(thread, after, before),
        }
    }

    pub(super) fn machine_id(&self) -> MachineId {
        match &self.storage {
            Storage::Copy { local, .. } => local.machine_id(),
            Storage::Queue(_) => new_id(),
        }
    }

    pub(super) fn set_machine_id(&self, id: MachineId) {
        if let Storage::Copy { local, .. } = &self.storage {
            local.set_machine_id(id);
        }
    }

    pub(super) fn project_id(&self) -> ProjectId {
        match &self.storage {
            Storage::Copy { local, .. } => local.project_id(),
            Storage::Queue(_) => new_id(),
        }
    }

    pub(super) fn recent_folders(&self, limit: usize) -> Vec<String> {
        match &self.storage {
            Storage::Copy { local, .. } => local.recent_folders(limit).unwrap_or_default(),
            Storage::Queue(_) => vec![],
        }
    }

    pub(super) fn append(&self, thread: ThreadId, seq: i64, ts: i64, event: &Event) -> Result<()> {
        match &self.storage {
            Storage::Copy { local, .. } => local.append_event(thread, seq, ts, event),
            Storage::Queue(queue) => queue.append(thread, seq, ts, event),
        }
    }

    pub(super) fn has_message(&self, id: &str) -> bool {
        match &self.storage {
            Storage::Copy { local, .. } => local.has_message(id),
            Storage::Queue(queue) => queue.has_message(id),
        }
        .unwrap_or_else(|e| {
            tracing::warn!("couldn't check whether a message already ran: {e:#}");
            false
        })
    }

    pub(super) fn acked(&self, thread: ThreadId, seq: i64) {
        let r = match &self.storage {
            Storage::Copy { copy, .. } => copy.mark_acked(thread, seq),
            Storage::Queue(queue) => queue.acked(thread, seq),
        };
        noted(r, "mark events the hub has");
    }

    pub(super) fn next_seq(&self, thread: ThreadId, offered: i64) -> i64 {
        let last = match &self.storage {
            Storage::Copy { local, .. } => local.next_seq(thread),
            Storage::Queue(queue) => queue.max_seq(thread),
        };
        match last {
            Ok(last) => offered.max(last + 1),
            Err(e) => {
                tracing::warn!(%thread, "couldn't read the thread's last event: {e:#}");
                offered
            }
        }
    }

    pub(super) fn unsent_threads(&self) -> Vec<Thread> {
        let rows = match &self.storage {
            Storage::Copy { copy, .. } => copy.seeded_threads(),
            Storage::Queue(_) => Ok(vec![]),
        };
        rows.unwrap_or_else(|e| {
            tracing::warn!("couldn't read the threads the hub doesn't have yet: {e:#}");
            vec![]
        })
    }

    pub(super) fn pending(&self) -> Vec<(ThreadId, i64)> {
        let rows = match &self.storage {
            Storage::Copy { local, .. } => local.unsynced_thread_ids(),
            Storage::Queue(queue) => queue.unsent_thread_ids(),
        };
        rows.unwrap_or_else(|e| {
            tracing::warn!("couldn't read which threads have unsent events: {e:#}");
            vec![]
        })
    }

    pub(super) fn mirror(&self, spec: &StartSpec) {
        if !self.history {
            return;
        }
        if let Storage::Copy { local, .. } = &self.storage {
            noted(local.mirror(spec), "save a thread");
        }
        self.folder(&spec.cwd);
    }

    pub(super) fn shared(&self) -> Option<SharedSession> {
        match &self.storage {
            Storage::Copy { local, .. } => local.shared(),
            Storage::Queue(_) => None,
        }
    }

    pub(super) fn keep_shared(&self, shared: &SharedSession) {
        if let Storage::Copy { local, .. } = &self.storage {
            local.keep_shared(shared);
        }
    }

    pub(super) fn keep_servers(&self, spec: &StartSpec) {
        if let (Storage::Copy { local, .. }, Some(project)) = (&self.storage, spec.project) {
            local.keep_servers(project, &spec.mcp);
        }
    }

    pub(super) fn servers_away(&self, project: ProjectId) -> Vec<McpServer> {
        match &self.storage {
            Storage::Copy { local, .. } => local.servers_away(project),
            Storage::Queue(_) => vec![],
        }
    }

    pub(super) fn folder(&self, cwd: &str) {
        if let Storage::Copy { local, .. } = &self.storage {
            noted(local.record_folder(cwd), "record a folder");
        }
    }

    pub(super) fn status(&self, thread: ThreadId, status: ThreadStatus) {
        if !self.history {
            return;
        }
        if let Storage::Copy { local, .. } = &self.storage {
            noted(local.set_status(thread, status), "save a thread's status");
        }
    }

    pub(super) fn session(&self, thread: ThreadId, session: &str) {
        if !self.history {
            return;
        }
        if let Storage::Copy { local, .. } = &self.storage {
            noted(
                local.set_session(thread, session),
                "save a thread's session",
            );
        }
    }

    pub(super) fn unsent_images(&self) -> Result<HashSet<String>> {
        match &self.storage {
            Storage::Copy { local, .. } => local.unsent_images(),
            Storage::Queue(queue) => queue.unsent_images(),
        }
    }

    pub(super) fn unsynced_event_count(&self) -> Result<u64> {
        match &self.storage {
            Storage::Copy { local, .. } => local.unsynced_event_count(),
            Storage::Queue(queue) => queue.unsent_count(),
        }
    }

    pub(super) fn unsynced_span(&self, thread: ThreadId) -> Result<Option<(i64, i64)>> {
        match &self.storage {
            Storage::Copy { local, .. } => local.unsynced_span(thread),
            Storage::Queue(queue) => queue.unsent_span(thread),
        }
    }
}
