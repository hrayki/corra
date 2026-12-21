use anyhow::Result;
use corra_proto::*;

use super::Hub;
use crate::batch::wake::{Change, Outcome, WakeUp};
use crate::batch::{Named, Stepped, change_of, message, step_in};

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

    fn hubs_own_turn(&self, thread: ThreadId, event: &Event) -> bool {
        let compacting = if let Event::TurnStarted { input, .. } = event {
            matches!(&input[..], [InputPart::Text { text }] if text == crate::schedule::COMPACT)
        } else {
            matches!(event, Event::TurnCompleted { .. })
        };
        compacting && crate::schedule::is_quiet_turn(self, thread)
    }

    pub(super) async fn waiter_news(
        &self,
        thread: ThreadId,
        event: &Event,
    ) -> Option<(ThreadId, String)> {
        let change = change_of(event)?;
        if self.hubs_own_turn(thread, event) {
            return None;
        }
        let (error, summary) = if let Event::TurnCompleted {
            turn,
            error,
            summary: plain,
            ..
        } = event
        {
            let tail = self.db.events_tail(thread, 200).await.ok();
            (
                crate::follow::failure(error.as_deref(), plain.as_deref()),
                tail.and_then(|tail| crate::follow::last_message(&tail, turn)),
            )
        } else {
            (None, None)
        };
        self.step_wait(thread, change, error, summary, true).await
    }

    pub(super) async fn waiter_news_failed(
        &self,
        thread: ThreadId,
        what: &str,
    ) -> Option<(ThreadId, String)> {
        self.step_wait(thread, Change::Started, None, None, false)
            .await;
        self.step_wait(
            thread,
            Change::Finished(Outcome::Failed),
            Some(what.to_string()),
            None,
            true,
        )
        .await
    }

    pub(super) async fn stopped_unstarted(&self, thread: ThreadId) -> Option<(ThreadId, String)> {
        let stopped = Change::Finished(Outcome::Stopped);
        self.step_wait(thread, stopped, None, None, true).await
    }

    pub async fn stopped_by(&self, thread: ThreadId, caller: ThreadId) -> Option<Option<String>> {
        if self.waiter(thread).await != Some(caller) {
            return None;
        }
        let stopped = Change::Finished(Outcome::Stopped);
        let stepped = self.step(thread, stopped, None, None).await?;
        let others = stepped.batch.len() > 1;
        Some(match stepped.step.wake.filter(|_| others) {
            Some(wake) => self.wake_text(wake, thread, &stepped).await,
            None => None,
        })
    }

    pub async fn stop_failed(&self, thread: ThreadId) {
        self.step_wait(thread, Change::StopFailed, None, None, false)
            .await;
    }

    pub(super) async fn member_deleted(&self, thread: ThreadId) -> Option<(ThreadId, String)> {
        let deleted = Change::Finished(Outcome::Deleted);
        self.step_wait(thread, deleted, None, None, true).await
    }

    async fn step(
        &self,
        thread: ThreadId,
        change: Change,
        error: Option<String>,
        summary: Option<String>,
    ) -> Option<Stepped> {
        let stepped = self
            .db
            .write(move |c| step_in(c, thread, change, error.as_deref(), summary.as_deref()))
            .await;
        stepped.unwrap_or_else(|e| {
            tracing::warn!(%thread, "couldn't note the thread's turn for the thread waiting on it: {e:#}");
            None
        })
    }

    async fn step_wait(
        &self,
        thread: ThreadId,
        change: Change,
        error: Option<String>,
        summary: Option<String>,
        tell: bool,
    ) -> Option<(ThreadId, String)> {
        let s = self.step(thread, change, error, summary).await?;
        let wake = s.step.wake.filter(|_| tell)?;
        let text = self.wake_text(wake, thread, &s).await?;
        Some((s.waiter, text))
    }

    async fn wake_text(&self, wake: WakeUp, thread: ThreadId, s: &Stepped) -> Option<String> {
        let threads = self.db.threads().await.unwrap_or_default();
        let projects = self.db.projects().await.unwrap_or_default();
        let waiter_project = threads.iter().find(|t| t.id == s.waiter).map(|t| t.project);
        let name = |id: ThreadId| {
            let t = threads.iter().find(|t| t.id == id);
            Named {
                title: t.map(|t| t.title.clone()).unwrap_or_default(),
                project: t
                    .and_then(|t| projects.iter().find(|p| p.id == t.project))
                    .map(|p| p.name.clone())
                    .unwrap_or_default(),
                same_project: t.is_some_and(|t| Some(t.project) == waiter_project),
            }
        };
        message(wake, thread, &s.batch, name)
    }
}
