use crate::hub::input_text;
use anyhow::Result;
use corra_core::uuid;
use corra_core::{Readable, from_json, json, opt_uuid};
use corra_proto::app::HubToApp;
use corra_proto::*;
use rusqlite::params;
use std::collections::HashSet;

use super::{Approved, Hub, Outbound};

impl Hub {
    pub(crate) async fn give_back_waiting(&self, machine: MachineId, name: &str) {
        let taken = self
            .db
            .write(move |tx| -> rusqlite::Result<Vec<(ThreadId, String)>> {
                crate::hub::notes::hold_waiting_for(tx, machine)?;
                let taken = tx
                    .prepare("SELECT thread, input FROM queue WHERE waits_for = ?1 ORDER BY seq")?
                    .query_map([machine.to_string()], |r| Ok((uuid(r.get(0)?), r.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                tx.execute(
                    "DELETE FROM queue WHERE waits_for = ?1",
                    [machine.to_string()],
                )?;
                Ok(taken)
            })
            .await;
        let taken = match taken {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(%machine, "couldn't give back the messages that waited for a removed computer: {e:#}");
                return;
            }
        };
        let mut threads = HashSet::new();
        for (thread, input) in taken {
            let input: Vec<InputPart> = serde_json::from_str(&input).unwrap_or_default();
            let words = input_text(&input);
            let attached = input
                .iter()
                .filter(|p| !matches!(p, InputPart::Text { .. }))
                .count();
            let with = match attached {
                0 => String::new(),
                1 => " with an attachment".to_string(),
                n => format!(" with {n} attachments"),
            };
            let said = if words.is_empty() {
                format!(
                    "{name} was removed from Corra, so a message{with} waiting for it wasn't sent."
                )
            } else {
                format!(
                    "{name} was removed from Corra, so this message{with} waiting for it wasn't sent:\n\n{words}"
                )
            };
            self.hub_notice(thread, NoticeLevel::Warning, said).await;
            threads.insert(thread);
        }
        for thread in threads {
            self.publish_queue(thread, self.queued(thread).await);
        }
    }

    pub async fn queued(&self, thread: ThreadId) -> Vec<Queued> {
        self.db
            .read(move |c| queue_of(c, thread))
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(%thread, "couldn't read the queue: {e:#}");
                vec![]
            })
    }

    pub(super) fn publish_queue(&self, thread: ThreadId, items: Vec<Queued>) {
        self.publish(Outbound::Thread(thread, HubToApp::Queue { thread, items }));
    }

    pub(crate) async fn take_queue(&self, thread: ThreadId) -> Result<Vec<Queued>> {
        let items = self
            .db
            .write(move |tx| -> rusqlite::Result<_> {
                let items = queue_of(tx, thread)?;
                tx.execute("DELETE FROM queue WHERE thread = ?1", [thread.to_string()])?;
                Ok(items)
            })
            .await?;
        if !items.is_empty() {
            self.publish_queue(thread, vec![]);
        }
        Ok(items)
    }

    pub(super) async fn take_queued(
        &self,
        thread: ThreadId,
        id: Option<&str>,
    ) -> Result<Option<Queued>> {
        Ok(self
            .take_queued_as(thread, id, Take::Away)
            .await?
            .map(|(item, _)| item))
    }

    pub(super) async fn next_delivery(
        &self,
        thread: ThreadId,
        id: Option<&str>,
    ) -> Result<Option<(Queued, (String, Delivery))>> {
        let taken = self.take_queued_as(thread, id, Take::ToSend).await?;
        Ok(taken.and_then(|(item, delivery)| Some((item, delivery?))))
    }

    pub(super) async fn take_queued_as(
        &self,
        thread: ThreadId,
        id: Option<&str>,
        take: Take,
    ) -> Result<Option<(Queued, Option<(String, Delivery)>)>> {
        let id = id.map(str::to_string);
        let taken = self
            .db
            .write(move |tx| -> rusqlite::Result<_> {
                let mut items = queue_of(tx, thread)?;
                let Some(at) = items
                    .iter()
                    .position(|q| id.as_deref().is_none_or(|id| q.id == id))
                else {
                    return Ok(None);
                };
                let item = items.remove(at);
                let approved: Option<String> = tx.query_row(
                    "DELETE FROM queue WHERE thread = ?1 AND id = ?2 RETURNING approved",
                    params![thread.to_string(), item.id],
                    |r| r.get(0),
                )?;
                if take == Take::Away {
                    return Ok(Some((item, None, items)));
                }
                let approved = approved
                    .filter(|_| take == Take::ToSend)
                    .map(|a| from_json(0, a))
                    .transpose()?;
                let delivery = message_id(Some(&item.id));
                Delivery::store_delivery(tx, &delivery, thread, &item.input, approved.as_ref())?;
                let d = Delivery {
                    thread,
                    input: item.input.clone(),
                    at: now_ms(),
                    approved,
                };
                Ok(Some((item, Some((delivery, d)), items)))
            })
            .await?;
        Ok(taken.map(|(item, delivery, items)| {
            self.publish_queue(thread, items);
            (item, delivery)
        }))
    }

    pub async fn enqueue(
        &self,
        thread: ThreadId,
        input: Vec<InputPart>,
        id: Option<String>,
    ) -> Result<Queued> {
        let id = id.unwrap_or_else(|| new_id().to_string());
        let d = Delivery {
            thread,
            input,
            at: now_ms(),
            approved: None,
        };
        let (item, items) = self
            .db
            .write(move |tx| -> rusqlite::Result<_> {
                d.store_queued(tx, &id, None)?;
                let item = Queued {
                    id,
                    input: d.input,
                    at: d.at,
                    waits_for: None,
                };
                Ok((item, queue_of(tx, thread)?))
            })
            .await?;
        self.publish_queue(thread, items);
        Ok(item)
    }
}

#[derive(Clone)]
pub struct Delivery {
    pub thread: ThreadId,
    pub input: Vec<InputPart>,
    pub at: i64,
    pub approved: Option<Approved>,
}

pub(super) enum By {
    User,
    Hub { reopens: bool },
    Thread(Option<Approved>),
    Reminder(String, crate::hub::notes::Note),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Take {
    Away,
    ToSend,
    ByUser,
}

pub(super) enum Accepted {
    Duplicate(bool),
    Queued(Vec<Queued>),
    Now(String, Delivery, Option<String>),
}

impl Delivery {
    pub(super) fn accept(
        self,
        tx: &rusqlite::Transaction,
        client_id: Option<String>,
        by_thread: bool,
        hold: bool,
        waits_for: Option<MachineId>,
    ) -> rusqlite::Result<Accepted> {
        let thread = self.thread;
        if let Some(cid) = &client_id {
            let inserted = tx.execute(
                "INSERT OR IGNORE INTO client_sends (id, at) VALUES (?1, ?2)",
                params![cid, self.at],
            )?;
            if inserted == 0 {
                let queued = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM queue WHERE thread=?1 AND id=?2)",
                    params![thread.to_string(), cid],
                    |r| r.get(0),
                )?;
                return Ok(Accepted::Duplicate(queued));
            }
        }
        if hold {
            let id = client_id.unwrap_or_else(|| new_id().to_string());
            if by_thread {
                note_sent_by_thread(tx, thread, &id)?;
            }
            self.store_queued(tx, &id, waits_for)?;
            Ok(Accepted::Queued(queue_of(tx, thread)?))
        } else {
            let id = message_id(client_id.as_deref());
            if by_thread {
                note_sent_by_thread(tx, thread, &id)?;
            }
            Self::store_delivery(tx, &id, thread, &self.input, self.approved.as_ref())?;
            Ok(Accepted::Now(id, self, client_id))
        }
    }

    fn store_delivery(
        tx: &rusqlite::Transaction,
        id: &str,
        thread: ThreadId,
        input: &[InputPart],
        approved: Option<&Approved>,
    ) -> rusqlite::Result<()> {
        tx.execute(
            "INSERT INTO deliveries (id, thread, input, at, approved) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id,
                thread.to_string(),
                json(&input),
                now_ms(),
                approved.map(json)
            ],
        )?;
        Ok(())
    }

    fn store_queued(
        &self,
        tx: &rusqlite::Transaction,
        id: &str,
        waits_for: Option<MachineId>,
    ) -> rusqlite::Result<()> {
        tx.execute("INSERT INTO queue (thread, id, input, at, approved, waits_for) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![self.thread.to_string(), id, json(&self.input), self.at, self.approved.as_ref().map(json), waits_for.map(|m|m.to_string())])?;
        Ok(())
    }
}

fn note_sent_by_thread(
    tx: &rusqlite::Transaction,
    thread: ThreadId,
    message: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO sent_by_threads (thread, message) VALUES (?1, ?2)",
        params![thread.to_string(), message],
    )?;
    Ok(())
}

fn row_queued(r: &rusqlite::Row) -> rusqlite::Result<Queued> {
    Ok(Queued {
        id: r.get(0)?,
        input: from_json(1, r.get(1)?)?,
        at: r.get(2)?,
        waits_for: opt_uuid(r.get(3)?),
    })
}

fn queue_of(c: &rusqlite::Connection, thread: ThreadId) -> rusqlite::Result<Vec<Queued>> {
    c.prepare("SELECT id, input, at, waits_for FROM queue WHERE thread = ?1 ORDER BY seq")?
        .query_map([thread.to_string()], row_queued)?
        .readable("a thread's queue")
}
