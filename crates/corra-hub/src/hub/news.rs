use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use corra_core::{Readable, uuid};
use corra_proto::*;
use rusqlite::{Connection, Transaction, params};

use super::Hub;
use super::managers::is_home;
use super::notes::Note;
use crate::batch::wake::{Change, Outcome, WakeUp};
use crate::batch::{Named, Stepped, change_of, message, step_in};
use crate::db::project_by_id;

pub(super) struct Step {
    change: Change,
    error: Option<String>,
    summary: Option<String>,
    tell: bool,
}

impl Step {
    pub(super) fn to(change: Change) -> Self {
        Step {
            change,
            error: None,
            summary: None,
            tell: true,
        }
    }

    pub(super) fn quietly(change: Change) -> Self {
        Step {
            tell: false,
            ..Step::to(change)
        }
    }

    fn take(&self, c: &Connection, thread: ThreadId) -> rusqlite::Result<Option<Stepped>> {
        let (error, summary) = (self.error.as_deref(), self.summary.as_deref());
        step_in(c, thread, self.change, error, summary)
    }
}

#[derive(Default)]
pub(super) struct News {
    pub(super) steps: Vec<Step>,
    pub(super) follower: Option<(ThreadId, String)>,
    pub(super) seq: Option<i64>,
}

fn wake_text(
    c: &Connection,
    wake: WakeUp,
    thread: ThreadId,
    s: &Stepped,
) -> rusqlite::Result<Option<String>> {
    let project_of = |t: &Option<Thread>| -> Option<ProjectId> { t.as_ref().map(|t| t.project) };
    let waiter = project_of(&corra_core::threads::thread(c, s.waiter)?);
    let mut names = std::collections::HashMap::new();
    for id in s.batch.iter().map(|e| e.thread) {
        let t = corra_core::threads::thread(c, id)?;
        let project = match &t {
            Some(t) => project_by_id(c, t.project)?,
            None => None,
        };
        let same_project = t.is_some() && project_of(&t) == waiter;
        names.insert(
            id,
            (
                t.map(|t| t.title).unwrap_or_default(),
                project.map(|p| p.name).unwrap_or_default(),
                same_project,
            ),
        );
    }
    Ok(message(wake, thread, &s.batch, |id| {
        let (title, project, same_project) = names.get(&id).cloned().unwrap_or_default();
        Named {
            title,
            project,
            same_project,
        }
    }))
}

fn keep(tx: &Transaction, thread: ThreadId, news: News) -> rusqlite::Result<Vec<Note>> {
    let mut told = vec![];
    for step in &news.steps {
        if let Some(s) = step.take(tx, thread)?
            && let Some(wake) = s.step.wake.filter(|_| step.tell)
            && let Some(text) = wake_text(tx, wake, thread, &s)?
        {
            told.push((s.waiter, text));
        }
    }
    told.extend(news.follower);
    let mut notes = vec![];
    for (to, text) in told {
        let there = corra_core::threads::thread(tx, to)?.is_some_and(|t| t.hidden_at.is_none());
        let hears = hears(tx, to, thread)?;
        if there && hears != Hears::Never {
            let note = Note::that_reopens(to, text);
            note.keep(tx)?;
            notes.push(note);
        }
        if !there || hears != Hears::Always {
            stop_hearing(tx, to, thread)?;
        }
    }
    if let Some(seq) = news.seq {
        told_of(tx, thread, seq)?;
    }
    Ok(notes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hears {
    Always,
    OnceMore,
    Never,
}

fn hears(c: &Connection, listener: ThreadId, heard: ThreadId) -> rusqlite::Result<Hears> {
    let (Some(listener), Some(heard)) = (
        corra_core::threads::thread(c, listener)?,
        corra_core::threads::thread(c, heard)?,
    ) else {
        return Ok(Hears::Never);
    };
    Ok(
        if listener.project == heard.project || is_home(c, listener.project)? {
            Hears::Always
        } else if is_home(c, heard.project)? {
            Hears::Never
        } else {
            Hears::OnceMore
        },
    )
}

fn stop_hearing(c: &Transaction, listener: ThreadId, heard: ThreadId) -> rusqlite::Result<()> {
    corra_core::threads::unfollow(c, heard, listener)?;
    crate::batch::leave(c, heard, listener).map(drop)
}

fn listened_to(c: &Connection, listener: ThreadId) -> rusqlite::Result<Vec<Thread>> {
    let ids: Vec<ThreadId> = c
        .prepare(
            "SELECT id FROM threads WHERE follower = ?1 UNION SELECT thread FROM waits WHERE waiter = ?1",
        )?
        .query_map([listener.to_string()], |r| Ok(uuid(r.get(0)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let threads = ids.into_iter().map(|id| corra_core::threads::thread(c, id));
    threads.filter_map(Result::transpose).collect()
}

pub(super) fn out_of_reach(tx: &Transaction, moved: ThreadId) -> rusqlite::Result<Vec<Note>> {
    let Some(t) = corra_core::threads::thread(tx, moved)? else {
        return Ok(vec![]);
    };
    let mut lost: Vec<(ThreadId, String)> = vec![];
    if let Some(waiter) = crate::batch::waiter(tx, moved)?
        && hears(tx, waiter, moved)? != Hears::Always
    {
        let away = Step::to(Change::Finished(Outcome::Away));
        if let Some(s) = away.take(tx, moved)?
            && let Some(wake) = s.step.wake
            && let Some(text) = wake_text(tx, wake, moved, &s)?
        {
            lost.push((waiter, text));
        }
        stop_hearing(tx, waiter, moved)?;
    }
    if let Some(follower) = corra_core::threads::follower(tx, moved)?
        && hears(tx, follower, moved)? != Hears::Always
    {
        stop_hearing(tx, follower, moved)?;
        lost.push((follower, no_longer_heard(&[t.title])));
    }
    let mut titles = vec![];
    for heard in listened_to(tx, moved)? {
        if hears(tx, moved, heard.id)? != Hears::Always {
            stop_hearing(tx, moved, heard.id)?;
            titles.push(heard.title);
        }
    }
    if !titles.is_empty() {
        lost.push((moved, no_longer_heard(&titles)));
    }
    let mut notes = vec![];
    for (to, text) in lost {
        let note = Note::if_open(to, text);
        note.keep(tx)?;
        notes.push(note);
    }
    Ok(notes)
}

fn no_longer_heard(titles: &[String]) -> String {
    let named: Vec<String> = titles.iter().map(|t| format!("\"{t}\"")).collect();
    format!(
        "[corra] The user moved a thread, so you no longer hear from {}.",
        named.join(", ")
    )
}

pub(super) fn told_of(c: &Connection, thread: ThreadId, seq: i64) -> rusqlite::Result<()> {
    c.execute(
        "DELETE FROM untold WHERE thread = ?1 AND seq = ?2",
        params![thread.to_string(), seq],
    )
    .map(drop)
}

pub(super) fn to_tell(
    c: &Connection,
    thread: ThreadId,
    seq: i64,
    event: &Event,
) -> rusqlite::Result<()> {
    let ends_or_asks = matches!(event, Event::TurnCompleted { .. } | Event::Request { .. });
    if !ends_or_asks && change_of(event).is_none() {
        return Ok(());
    }
    c.execute(
        "INSERT OR IGNORE INTO untold (thread, seq) SELECT ?1, ?2
          WHERE (?3 AND EXISTS (SELECT 1 FROM threads WHERE id = ?1 AND follower IS NOT NULL))
             OR (?4 AND EXISTS (SELECT 1 FROM waits WHERE thread = ?1))",
        params![
            thread.to_string(),
            seq,
            ends_or_asks,
            change_of(event).is_some()
        ],
    )
    .map(drop)
}

impl Hub {
    async fn followed(&self, thread: ThreadId) -> Option<(ThreadId, Thread, String)> {
        let follower = self.follower(thread).await.filter(|f| *f != thread)?;
        let t = self.db.thread(thread).await.ok()??;
        let project = self.db.project(t.project).await.ok()??.name;
        Some((follower, t, project))
    }

    pub(super) async fn tell(&self, thread: ThreadId, news: News) {
        let kept = self.db.write(move |tx| keep(tx, thread, news)).await;
        let notes = match kept {
            Ok(notes) => notes,
            Err(e) => {
                tracing::warn!(%thread, "couldn't note what other threads should hear of this one: {e:#}");
                return;
            }
        };
        self.send_news(notes);
    }

    pub(super) fn send_news(&self, notes: Vec<Note>) {
        let Some(hub) = self.me().filter(|_| !notes.is_empty()) else {
            return;
        };
        tokio::spawn(async move {
            for note in notes {
                let to = note.thread;
                if let Err(e) = hub.send_kept(&note).await {
                    tracing::warn!(follower = %to, "couldn't tell a thread about another: {e:#}");
                }
            }
        });
    }

    pub async fn tell_follower(&self, thread: ThreadId, seq: i64, event: &Event) {
        let mut news = News {
            seq: Some(seq),
            ..News::default()
        };
        let change = change_of(event);
        if let Some(change) = change.filter(|_| !self.hubs_own_turn(thread, event)) {
            news.steps.push(self.step_for(thread, change, event).await);
        }
        let ends_or_asks = matches!(event, Event::TurnCompleted { .. } | Event::Request { .. });
        let followed = if ends_or_asks {
            self.followed(thread).await
        } else {
            None
        };
        if change.is_none() && followed.is_none() {
            return;
        }
        if let Some((follower, t, project)) = followed {
            let text = self.follow_text(&t, &project, follower, event).await;
            news.follower = text.map(|text| (follower, text));
        }
        self.tell(thread, news).await;
    }

    async fn step_for(&self, thread: ThreadId, change: Change, event: &Event) -> Step {
        let Event::TurnCompleted {
            turn,
            error,
            summary,
            ..
        } = event
        else {
            return Step::to(change);
        };
        let tail = self.db.events_tail(thread, 200).await.ok();
        Step {
            error: crate::follow::failure(error.as_deref(), summary.as_deref()),
            summary: tail.and_then(|tail| crate::follow::last_message(&tail, turn)),
            ..Step::to(change)
        }
    }

    async fn follow_text(
        &self,
        t: &Thread,
        project: &str,
        follower: ThreadId,
        event: &Event,
    ) -> Option<String> {
        if let Event::TurnCompleted { outcome, turn, .. } = event {
            if crate::schedule::take_quiet_turn(self, t.id) {
                return None;
            }
            let command = t.agent.harness().compaction.command;
            let compacted = self.db.compact_turn(t.id, command, turn).await;
            if compacted.unwrap_or_else(|e| {
                tracing::warn!(thread = %t.id, "couldn't tell whether the turn compacted: {e:#}");
                false
            }) {
                return None;
            }
            let asked = self.quiet_stops.lock().unwrap().remove(&t.id);
            if *outcome == TurnOutcome::Interrupted
                && asked.is_some_and(|at| at.elapsed() < Duration::from_secs(60))
            {
                return None;
            }
        }
        let follower = self.db.thread(follower).await.ok().flatten();
        if follower.is_none_or(|f| f.project != t.project) {
            return crate::follow::status_note(t, project, event);
        }
        let last = if let Event::TurnCompleted { turn, .. } = event {
            let tail = self.db.events_tail(t.id, 200).await.ok();
            tail.and_then(|tail| crate::follow::last_message(&tail, turn))
        } else {
            None
        };
        crate::follow::note(t, project, event, last.as_deref())
    }

    fn hubs_own_turn(&self, thread: ThreadId, event: &Event) -> bool {
        let compacting = if let Event::TurnStarted { input, .. } = event {
            matches!(&input[..], [InputPart::Text { text }] if text == crate::schedule::COMPACT)
        } else {
            matches!(event, Event::TurnCompleted { .. })
        };
        compacting && crate::schedule::is_quiet_turn(self, thread)
    }

    pub async fn tell_follower_text(&self, thread: ThreadId, what: &str) {
        let failed = Step {
            error: Some(what.to_string()),
            ..Step::to(Change::Finished(Outcome::Failed))
        };
        let followed = self.followed(thread).await;
        let news = News {
            steps: vec![Step::quietly(Change::Started), failed],
            follower: followed.map(|(f, t, project)| (f, crate::follow::line(&t, &project, what))),
            seq: None,
        };
        self.tell(thread, news).await;
    }

    pub(super) async fn tell_never_started(&self, thread: ThreadId) {
        let quiet = self.quiet_stops.lock().unwrap().remove(&thread).is_some();
        let followed = if quiet {
            None
        } else {
            self.followed(thread).await
        };
        let line = |t: &Thread, project: &str| {
            crate::follow::line(t, project, "was stopped before it started")
        };
        let news = News {
            steps: vec![Step::to(Change::Finished(Outcome::Stopped))],
            follower: followed.map(|(f, t, project)| (f, line(&t, &project))),
            seq: None,
        };
        self.tell(thread, news).await;
    }

    pub(super) async fn tell_deleted(&self, thread: ThreadId) {
        let news = News {
            steps: vec![Step::to(Change::Finished(Outcome::Deleted))],
            ..News::default()
        };
        self.tell(thread, news).await;
    }

    pub(crate) async fn say_to(&self, thread: ThreadId, follower: ThreadId, text: String) {
        let news = News {
            follower: Some((follower, text)),
            ..News::default()
        };
        self.tell(thread, news).await;
    }

    pub async fn stopped_by(&self, thread: ThreadId, caller: ThreadId) -> Option<Option<String>> {
        if self.waiter(thread).await != Some(caller) {
            return None;
        }
        let stepped = self
            .db
            .write(move |c| -> rusqlite::Result<_> {
                let stopped = Step::to(Change::Finished(Outcome::Stopped));
                let Some(s) = stopped.take(c, thread)? else {
                    return Ok(None);
                };
                let others = s.batch.len() > 1;
                Ok(Some(match s.step.wake.filter(|_| others) {
                    Some(wake) => wake_text(c, wake, thread, &s)?,
                    None => None,
                }))
            })
            .await;
        stepped.unwrap_or_else(|e| {
            tracing::warn!(%thread, "couldn't note the stop for the thread waiting on it: {e:#}");
            None
        })
    }

    pub async fn stop_failed(&self, thread: ThreadId) {
        let news = News {
            steps: vec![Step::quietly(Change::StopFailed)],
            ..News::default()
        };
        self.tell(thread, news).await;
    }

    pub(super) async fn tell_untold(self: &Arc<Self>) -> Result<()> {
        let untold: Vec<(ThreadId, i64)> = self
            .db
            .read(|c| {
                c.prepare("SELECT thread, seq FROM untold ORDER BY seq")?
                    .query_map([], |r| Ok((uuid(r.get(0)?), r.get(1)?)))?
                    .readable("what no other thread has heard yet")
            })
            .await?;
        for (thread, seq) in untold {
            match self.db.event_at(thread, seq).await? {
                Some(e) => self.tell_follower(thread, seq, &e.event).await,
                None => {
                    self.db.write(move |c| told_of(c, thread, seq)).await?;
                }
            }
        }
        Ok(())
    }
}
