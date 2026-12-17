use anyhow::Result;
use corra_core::find::{Messages, fold, turn_of};
use corra_proto::ThreadId;
use corra_proto::app::Found;

use crate::hub::Hub;

const CHUNK: i64 = 2000;

impl Hub {
    pub async fn find(&self, thread: ThreadId, query: &str) -> Result<Found> {
        self.thread_ready(thread).await?;
        let needle = fold(query);
        if needle.is_empty() {
            return Ok(Found::default());
        }
        let last = self
            .db()
            .thread(thread)
            .await?
            .map(|t| t.last_seq)
            .unwrap_or(0);
        let mut messages = Messages::default();
        let mut after = 0;
        while after < last {
            for e in self
                .db()
                .messages_between(thread, after, after + CHUNK)
                .await?
            {
                messages.add(e);
            }
            after += CHUNK;
        }
        Ok(messages.found(&needle))
    }

    pub async fn turns_down_to(&self, thread: ThreadId, before: i64, to: i64) -> Result<i64> {
        let held = self.db().event_at(thread, to).await?;
        let start = match held.as_ref().and_then(|e| turn_of(&e.event)) {
            Some(turn) => self.db().turn_start(thread, turn, to).await?,
            None => None,
        };
        let start = match start {
            Some(s) => s,
            None => self
                .db()
                .turn_starts_before(thread, to + 1, 1)
                .await?
                .first()
                .copied()
                .unwrap_or(0),
        };
        self.db().turns_between(thread, start, before).await
    }
}
