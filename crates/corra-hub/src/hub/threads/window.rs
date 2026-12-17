use anyhow::Result;
use corra_proto::reply::History;
use corra_proto::*;

pub use corra_core::window::slim_events;

use crate::hub::Hub;

pub const TAIL_MAX_EVENTS: i64 = 600;

impl Hub {
    fn tail_bounds(
        starts: &[i64],
        end_seq: i64,
        turns: usize,
        max_events: Option<i64>,
    ) -> (i64, bool) {
        if starts.is_empty() || turns == 0 {
            return (0, false);
        }
        if let Some(cap) = max_events {
            let mut keep = 1;
            while keep < starts.len() && keep < turns {
                if end_seq.saturating_sub(starts[keep]) + 1 > cap {
                    return (starts[keep - 1], true);
                }
                keep += 1;
            }
            if starts.len() > keep {
                return (starts[keep - 1], true);
            }
            return (0, false);
        }
        match starts.get(turns) {
            Some(_) => (starts[turns - 1], true),
            None => (0, false),
        }
    }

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
        let starts = self
            .db
            .turn_starts_before(thread, before, turns + 1)
            .await?;
        let end_seq = if before == i64::MAX {
            self.db
                .thread(thread)
                .await?
                .map(|t| t.last_seq)
                .unwrap_or(0)
        } else {
            before.saturating_sub(1)
        };
        let (from, earlier) =
            Self::tail_bounds(&starts, end_seq, turns.max(0) as usize, max_events);
        self.load_window(thread, from, before, earlier).await
    }

    pub async fn tail_window_if_needed(
        &self,
        thread: ThreadId,
        after: i64,
        last: i64,
        turns: i64,
    ) -> Result<Option<History>> {
        if after > 0 && after >= last {
            return Ok(None);
        }
        let starts = self
            .db
            .turn_starts_before(thread, i64::MAX, turns + 1)
            .await?;
        let (from, earlier) =
            Self::tail_bounds(&starts, last, turns.max(0) as usize, Some(TAIL_MAX_EVENTS));
        if after > 0 && (!earlier || after >= from - 1) {
            return Ok(None);
        }
        Ok(Some(
            self.load_window(thread, from, i64::MAX, earlier).await?,
        ))
    }

    async fn load_window(
        &self,
        thread: ThreadId,
        from: i64,
        before: i64,
        earlier: bool,
    ) -> Result<History> {
        let mut events = self.db.events_between(thread, from, before).await?;
        if earlier
            && before == i64::MAX
            && let Some(s) = self.db.last_of_kind_before(thread, "session", from).await?
        {
            events.insert(0, s);
        }
        Ok(History {
            events,
            from_seq: from,
            earlier,
        })
    }
}
