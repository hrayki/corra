use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::Result;
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, params};

use super::{Hub, ThreadId};
use corra_core::{Readable, uuid};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum When {
    Now,
    NextTurn,
}

#[derive(Debug, Clone)]
pub(crate) struct Note {
    pub(super) id: String,
    pub(super) thread: ThreadId,
    pub(super) text: String,
    pub(super) request: Option<String>,
    pub(super) needs_grant: bool,
    pub(super) reopens: bool,
}

const NOTE: &str = "SELECT id, thread, text, request, needs_grant, reopens FROM hub_notes";

fn row_note(r: &rusqlite::Row) -> rusqlite::Result<Note> {
    Ok(Note {
        id: r.get(0)?,
        thread: uuid(r.get(1)?),
        text: r.get(2)?,
        request: r.get(3)?,
        needs_grant: r.get(4)?,
        reopens: r.get(5)?,
    })
}

impl Note {
    pub(super) fn about_access(thread: ThreadId, text: String) -> Self {
        Note {
            id: new_id().to_string(),
            thread,
            text,
            request: None,
            needs_grant: false,
            reopens: false,
        }
    }

    pub(super) fn that_reopens(thread: ThreadId, text: String) -> Self {
        Note {
            reopens: true,
            ..Note::about_access(thread, text)
        }
    }

    pub(super) fn keep(&self, c: &Connection, when: When) -> rusqlite::Result<()> {
        c.execute(
            "INSERT INTO hub_notes (id, thread, text, at, request, needs_grant, reopens, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                self.id,
                self.thread.to_string(),
                self.text,
                now_ms(),
                self.request,
                self.needs_grant,
                self.reopens,
                match when {
                    When::Now => "due",
                    When::NextTurn => "held",
                }
            ],
        )
        .map(drop)
    }
}

pub(super) fn sent(c: &Connection, id: &str) -> rusqlite::Result<()> {
    c.execute("UPDATE hub_notes SET state = 'sent' WHERE id = ?1", [id])
        .map(drop)
}

pub(super) fn read(c: &Connection, id: &str) -> rusqlite::Result<()> {
    c.execute("UPDATE hub_notes SET state = 'read' WHERE id = ?1", [id])
        .map(drop)
}

pub(super) fn hold(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    c.execute(
        "UPDATE hub_notes SET state = 'held', id = ?2 WHERE id = ?1",
        params![id, new_id().to_string()],
    )
    .map(|n| n > 0)
}

pub(crate) fn hold_waiting_for(c: &Connection, machine: MachineId) -> rusqlite::Result<()> {
    let ids: Vec<String> = c
        .prepare("SELECT q.id FROM queue q JOIN hub_notes n ON n.id = q.id WHERE q.waits_for = ?1")?
        .query_map([machine.to_string()], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in ids {
        c.execute("DELETE FROM queue WHERE id = ?1", [&id])?;
        hold(c, &id)?;
    }
    Ok(())
}

pub(crate) fn thread_settled(c: &Connection, thread: ThreadId) -> rusqlite::Result<()> {
    c.execute(
        "DELETE FROM hub_notes WHERE thread = ?1 AND reopens = 1",
        [thread.to_string()],
    )?;
    let ids: Vec<String> = c
        .prepare("SELECT id FROM hub_notes WHERE thread = ?1 AND state IN ('due', 'sent')")?
        .query_map([thread.to_string()], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    ids.iter().try_for_each(|id| hold(c, id).map(drop))
}

impl Hub {
    pub(super) async fn note(&self, id: &str) -> Result<Option<Note>> {
        let id = id.to_string();
        self.db
            .read(move |c| {
                c.query_row(&format!("{NOTE} WHERE id = ?1"), [id], row_note)
                    .optional()
            })
            .await
    }

    pub(super) async fn hold_note(&self, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.db.write(move |c| hold(c, &id)).await
    }

    pub(super) async fn drop_note(&self, id: &str) -> Result<()> {
        let id = id.to_string();
        self.db
            .write(move |c| {
                c.execute("DELETE FROM hub_notes WHERE id = ?1", [id])
                    .map(drop)
            })
            .await
    }

    pub async fn say(self: &Arc<Self>, thread: ThreadId, text: String, queue: bool) -> Result<()> {
        let note = Note::that_reopens(thread, text);
        let kept = note.clone();
        self.db.write(move |c| kept.keep(c, When::Now)).await?;
        self.send_or_drop(&note, queue).await
    }

    pub async fn say_if_open(self: &Arc<Self>, thread: ThreadId, text: String) -> Result<()> {
        let t = self.db.thread(thread).await?;
        if t.is_none_or(|t| t.settled_at.is_some() || t.hidden_at.is_some()) {
            return Ok(());
        }
        let note = Note::about_access(thread, text);
        let kept = note.clone();
        self.db.write(move |c| kept.keep(c, When::Now)).await?;
        self.send_or_hold(&note).await
    }

    pub(super) async fn send_kept(self: &Arc<Self>, note: &Note) -> Result<()> {
        self.send_or_drop(note, false).await
    }

    async fn send_or_drop(self: &Arc<Self>, note: &Note, queue: bool) -> Result<()> {
        let sent = self.send_note(note, queue).await;
        if sent.is_err() {
            self.drop_note(&note.id).await?;
        }
        sent
    }

    pub(super) async fn note_stands(&self, note: &Note) -> Result<bool> {
        match &note.request {
            Some(request) if note.needs_grant => self.access_holds(request).await,
            Some(_) | None => Ok(true),
        }
    }

    pub(super) async fn send_due_notes(self: &Arc<Self>, thread: ThreadId) {
        let due = self
            .db
            .read(move |c| {
                c.prepare(&format!(
                    "{NOTE} WHERE thread = ?1 AND state = 'due' ORDER BY at, id"
                ))?
                .query_map([thread.to_string()], row_note)?
                .readable("the hub's notes to a thread")
            })
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(%thread, "couldn't read the hub's notes to a thread: {e:#}");
                vec![]
            });
        for note in due {
            if let Err(e) = self.send_or_hold(&note).await {
                tracing::warn!(%thread, "couldn't tell the agent, so it hears in its next turn: {e:#}");
            }
        }
    }

    async fn send_or_hold(self: &Arc<Self>, note: &Note) -> Result<()> {
        if !self.note_stands(note).await? {
            return self.drop_note(&note.id).await;
        }
        let compacting = self.compacting.lock().unwrap().contains(&note.thread);
        let sent = self.send_note(note, compacting).await;
        if sent.is_err() {
            self.hold_note(&note.id).await?;
        }
        sent
    }

    pub(super) async fn tell_running(self: &Arc<Self>, thread: ThreadId) -> Result<()> {
        let running = self.db.open_turn(thread).await?.is_some()
            && !self.compacting.lock().unwrap().contains(&thread);
        if !running {
            return Ok(());
        }
        let due = self
            .db
            .write(move |c| {
                c.execute(
                    "UPDATE hub_notes SET state = 'due' WHERE thread = ?1 AND state = 'held'",
                    [thread.to_string()],
                )
            })
            .await?;
        if due > 0 {
            let hub = self.clone();
            tokio::spawn(async move { hub.send_due_notes(thread).await });
        }
        Ok(())
    }

    pub(super) async fn note_due_again(&self, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE hub_notes SET state = 'due', id = ?2 WHERE id = ?1",
                    params![id, new_id().to_string()],
                )
                .map(|n| n > 0)
            })
            .await
    }

    pub(super) async fn notes_heard(&self, thread: ThreadId, starting: Option<&str>) -> Result<()> {
        let starting = starting.map(str::to_string);
        self.db
            .write(move |c| {
                c.execute(
                    "DELETE FROM hub_notes WHERE thread = ?1 AND state = 'read' AND id IS NOT ?2",
                    params![thread.to_string(), starting],
                )
                .map(drop)
            })
            .await
    }

    pub(super) async fn send_all_due_notes(self: &Arc<Self>) -> Result<()> {
        let threads: BTreeSet<ThreadId> = self
            .db
            .read(|c| {
                c.prepare("SELECT DISTINCT thread FROM hub_notes WHERE state = 'due'")?
                    .query_map([], |r| Ok(uuid(r.get(0)?)))?
                    .readable("which threads the hub has notes for")
            })
            .await?
            .into_iter()
            .collect();
        for thread in threads {
            self.send_due_notes(thread).await;
        }
        Ok(())
    }

    pub(super) async fn restore_notes(&self) -> Result<()> {
        self.db
            .write(|c| {
                c.execute_batch(
                    "UPDATE hub_notes SET state = 'due' WHERE state = 'sent'
                       AND id NOT IN (SELECT id FROM queue) AND id NOT IN (SELECT id FROM deliveries)",
                )
            })
            .await
    }
}
