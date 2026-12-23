use anyhow::Result;
use corra_proto::*;

use super::Hub;

impl Hub {
    pub async fn wait_on(&self, waiter: ThreadId, threads: Vec<ThreadId>) -> Result<()> {
        let batch = crate::batch::new_batch();
        self.db
            .write(move |c| {
                threads
                    .iter()
                    .try_for_each(|t| crate::batch::join(c, waiter, &batch, *t))
            })
            .await
    }

    pub async fn waiter(&self, thread: ThreadId) -> Option<ThreadId> {
        match self.db.read(move |c| crate::batch::waiter(c, thread)).await {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!(%thread, "couldn't read which thread waits on this one: {e:#}");
                None
            }
        }
    }

    pub(super) async fn stop_waiting(&self, thread: ThreadId, waiter: ThreadId) {
        let left = self
            .db
            .write(move |c| crate::batch::leave(c, thread, waiter))
            .await;
        if let Err(e) = left {
            tracing::warn!(%thread, "couldn't stop waiting on the thread: {e:#}");
        }
    }
}
