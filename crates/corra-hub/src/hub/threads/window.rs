use anyhow::Result;
use corra_proto::reply::History;
use corra_proto::*;

pub use corra_core::window::{TAIL_MAX_EVENTS, slim_events};

use crate::hub::Hub;

impl Hub {
    pub async fn history_before(
        &self,
        thread: ThreadId,
        before: i64,
        turns: i64,
    ) -> Result<History> {
        self.history_window(thread, before, turns, None).await
    }

    pub(crate) async fn history_window(
        &self,
        thread: ThreadId,
        before: i64,
        turns: i64,
        max_events: Option<i64>,
    ) -> Result<History> {
        self.thread_ready(thread).await?;
        self.db
            .read(move |c| corra_core::window::history_window(c, thread, before, turns, max_events))
            .await
    }

    pub async fn tail_window_if_needed(
        &self,
        thread: ThreadId,
        after: i64,
        last: i64,
        turns: i64,
    ) -> Result<Option<History>> {
        self.db
            .read(move |c| corra_core::window::tail_window_if_needed(c, thread, after, last, turns))
            .await
    }

    pub async fn turn_detail(&self, thread: ThreadId, turn: String) -> Result<Vec<StoredEvent>> {
        self.thread_ready(thread).await?;
        self.db
            .read(move |c| corra_core::window::turn_events(c, thread, &turn))
            .await
    }

    pub(crate) async fn earlier(
        &self,
        thread: ThreadId,
        before: i64,
        to_seq: Option<i64>,
    ) -> Result<History> {
        self.thread_ready(thread).await?;
        self.db
            .read(move |c| corra_core::window::earlier(c, thread, before, to_seq))
            .await
    }
}
