use anyhow::Result;
use corra_proto::ThreadId;
use corra_proto::app::{Found, Said};

use crate::hub::Hub;

impl Hub {
    pub async fn find(&self, thread: ThreadId, query: &str) -> Result<Found> {
        self.thread_ready(thread).await?;
        let query = query.to_string();
        self.db()
            .read(move |c| corra_core::find::find(c, thread, &query))
            .await
    }

    pub async fn said(&self, thread: ThreadId) -> Result<Vec<Said>> {
        self.thread_ready(thread).await?;
        self.db()
            .read(move |c| corra_core::find::said(c, thread))
            .await
    }

    pub async fn turns_down_to(&self, thread: ThreadId, before: i64, to: i64) -> Result<i64> {
        self.db()
            .read(move |c| corra_core::find::turns_down_to(c, thread, before, to))
            .await
    }
}
