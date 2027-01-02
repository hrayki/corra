use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as Shelf};

use futures_util::StreamExt;
use tokio::sync::broadcast;

use crate::http::Events;
use crate::watch::Change;

pub(crate) struct Ear {
    open: AtomicBool,
    opened_before: AtomicBool,
    last: Shelf<Option<String>>,
    changes: broadcast::Sender<Change>,
}

struct Closes(Arc<Ear>);

impl Drop for Closes {
    fn drop(&mut self) {
        self.0.open.store(false, Ordering::SeqCst);
    }
}

impl Ear {
    pub(crate) fn new(changes: broadcast::Sender<Change>) -> Arc<Ear> {
        Arc::new(Ear {
            open: AtomicBool::new(false),
            opened_before: AtomicBool::new(false),
            last: Shelf::default(),
            changes,
        })
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    fn last(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.last.lock().unwrap_or_else(|held| held.into_inner())
    }

    pub(crate) fn goes_on_from(&self, event: Option<&str>) -> bool {
        event.is_none_or(|event| self.last().as_deref() == Some(event))
    }

    pub(crate) fn listens(self: &Arc<Self>, events: Events) -> Events {
        if self.opened_before.swap(true, Ordering::SeqCst) {
            for change in [Change::Tools, Change::Prompts, Change::Resources] {
                if self.changes.send(change).is_err() {
                    tracing::trace!("nobody waits for an MCP server's changes");
                }
            }
        }
        self.open.store(true, Ordering::SeqCst);
        let closes = Closes(self.clone());
        Box::pin(events.inspect(move |event| {
            if let Ok(event) = event
                && event.id.is_some()
            {
                closes.0.last().clone_from(&event.id);
            }
        }))
    }
}
