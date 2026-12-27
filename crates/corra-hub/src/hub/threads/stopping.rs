use anyhow::{Result, anyhow};
use corra_core::{Readable, from_json, json};
use corra_proto::reply::GivenBack;
use corra_proto::runner::HubMsg;
use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::messages::queue_of;
use super::{Hub, lock_of};
use crate::hub::notes;

const LEFT_AFTER_MS: i64 = 60_000;

#[derive(Debug, Clone, Default)]
pub struct Press {
    pub turn: Option<String>,
    pub stop: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Pressed {
    conn: u64,
    turn: Option<String>,
}

struct Taken {
    on_their_way: Vec<String>,
    queued: bool,
    unsent: Vec<Queued>,
}

fn take(
    tx: &Transaction,
    thread: ThreadId,
    on_their_way: Vec<String>,
    stop: Option<&str>,
) -> rusqlite::Result<Taken> {
    let mut taken = vec![];
    for id in on_their_way {
        let row: Option<(String, i64)> = tx
            .query_row(
                "DELETE FROM deliveries WHERE id = ?1 RETURNING input, at",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((input, at)) = row {
            taken.push(Queued {
                id,
                input: from_json(0, input)?,
                at,
                waits_for: None,
            });
        }
    }
    taken.sort_by_key(|q| q.at);
    let on_their_way = taken.iter().map(|q| q.id.clone()).collect();
    let queue = queue_of(tx, thread)?;
    tx.execute("DELETE FROM queue WHERE thread = ?1", [thread.to_string()])?;
    let queued = !queue.is_empty();
    let mut unsent = vec![];
    for q in taken.into_iter().chain(queue) {
        if !notes::hold(tx, &q.id)? {
            unsent.push(q);
        }
    }
    if let Some(stop) = stop {
        keep(tx, thread, stop, &unsent)?;
    }
    Ok(Taken {
        on_their_way,
        queued,
        unsent,
    })
}

fn keep(c: &Connection, thread: ThreadId, stop: &str, unsent: &[Queued]) -> rusqlite::Result<()> {
    let now = now_ms();
    c.execute(
        "INSERT OR IGNORE INTO client_sends (id, at) VALUES (?1, ?2)",
        params![stop, now],
    )?;
    for (nth, q) in unsent.iter().enumerate() {
        c.execute(
            "INSERT OR REPLACE INTO given_back (id, stop, thread, input, at, nth, kept_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![q.id, stop, thread.to_string(), json(&q.input), q.at, nth as i64, now],
        )?;
    }
    Ok(())
}

fn kept_by(c: &Connection, stop: &str) -> rusqlite::Result<Vec<Queued>> {
    c.prepare("SELECT id, input, at FROM given_back WHERE stop = ?1 ORDER BY nth")?
        .query_map([stop], |r| {
            Ok(Queued {
                id: r.get(0)?,
                input: from_json(1, r.get(1)?)?,
                at: r.get(2)?,
                waits_for: None,
            })
        })?
        .readable("what a stop took back")
}

impl Hub {
    pub async fn interrupt(&self, thread: ThreadId) -> Result<Vec<Queued>> {
        self.press_stop(thread, Press::default()).await
    }

    pub async fn press_stop(&self, thread: ThreadId, press: Press) -> Result<Vec<Queued>> {
        let _guard = lock_of(&self.sends, thread).await;
        if let Some(stop) = press.stop.clone()
            && let Some(kept) = self.stopped_already(stop).await?
        {
            return Ok(kept);
        }
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let now = self.db.open_turn(thread).await?;
        if let Some(turn) = &press.turn
            && now.as_ref() != Some(turn)
            && (now.is_some() || !self.on_their_way(thread).await?.contains(turn))
        {
            tracing::info!(%thread, turn, "a stop for a turn that isn't running any more stopped nothing");
            return Ok(vec![]);
        }
        let turn = now.clone().or(press.turn);
        let unhanded = self.unhanded_of(thread);
        let open = now.is_some();
        let active = matches!(
            t.status,
            ThreadStatus::Running | ThreadStatus::Waiting | ThreadStatus::Starting
        ) || self.delivering(thread).await
            || open;
        if active {
            let conn = t.machine.and_then(|m| self.runner_conn(m));
            let pressed = Pressed {
                conn: conn.unwrap_or_default(),
                turn: turn.clone(),
            };
            self.stopping.lock().unwrap().insert(thread, pressed);
        }
        let reached = match t.machine {
            Some(m) => self.send_runner(m, HubMsg::Interrupt { thread, turn }),
            None => Err(anyhow!("thread has no machine")),
        };
        if let Err(e) = &reached {
            if active {
                self.stopping.lock().unwrap().remove(&thread);
            }
            if unhanded.is_empty() || open {
                return Err(anyhow!("{e:#}"));
            }
        }
        let taken = self
            .db
            .write(move |tx| take(tx, thread, unhanded, press.stop.as_deref()))
            .await?;
        self.taken_back.notify_waiters();
        let never_started = !taken.on_their_way.is_empty() && !open;
        self.publish_taken_back(thread, taken.on_their_way);
        if never_started {
            self.tell_never_started(thread).await;
        }
        if reached.is_err() && !self.delivering(thread).await {
            self.change_status_from(thread, ThreadStatus::Starting, ThreadStatus::Idle)
                .await?;
        }
        if taken.queued {
            self.publish_queue(thread).await;
        }
        Ok(taken.unsent)
    }

    async fn stopped_already(&self, stop: String) -> Result<Option<Vec<Queued>>> {
        self.db
            .read(move |c| -> rusqlite::Result<_> {
                let done: bool = c.query_row(
                    "SELECT EXISTS (SELECT 1 FROM client_sends WHERE id = ?1)",
                    [&stop],
                    |r| r.get(0),
                )?;
                done.then(|| kept_by(c, &stop)).transpose()
            })
            .await
    }

    pub async fn took_back(&self, thread: ThreadId, stop: String) -> Result<()> {
        self.db
            .write(move |c| {
                c.execute(
                    "DELETE FROM given_back WHERE thread = ?1 AND stop = ?2",
                    params![thread.to_string(), stop],
                )
                .map(drop)
            })
            .await
    }

    pub async fn left_behind(&self, thread: ThreadId, now: i64) -> Result<Vec<GivenBack>> {
        self.db
            .read(move |c| -> rusqlite::Result<_> {
                let stops: Vec<String> = c
                    .prepare(
                        "SELECT stop FROM given_back WHERE thread = ?1 AND kept_at < ?2 GROUP BY stop ORDER BY MIN(kept_at)",
                    )?
                    .query_map(params![thread.to_string(), now - LEFT_AFTER_MS], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                stops
                    .into_iter()
                    .map(|stop| {
                        let messages = kept_by(c, &stop)?;
                        Ok(GivenBack { stop, messages })
                    })
                    .collect()
            })
            .await
    }

    pub(super) fn unhanded_of(&self, thread: ThreadId) -> Vec<String> {
        self.unhanded
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, t)| **t == thread)
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(crate) fn is_stopping(&self, thread: ThreadId) -> bool {
        self.stopping.lock().unwrap().contains_key(&thread)
    }

    pub(crate) fn clear_stopping(&self, thread: ThreadId) {
        self.stopping.lock().unwrap().remove(&thread);
    }

    pub(crate) fn take_stopping(&self, thread: ThreadId) -> bool {
        self.stopping.lock().unwrap().remove(&thread).is_some()
    }

    pub(crate) fn stop_again(&self, thread: ThreadId, conn: u64, turn: String) -> HubMsg {
        let turn = Some(turn);
        let pressed = Pressed {
            conn,
            turn: turn.clone(),
        };
        self.stopping.lock().unwrap().insert(thread, pressed);
        HubMsg::Interrupt { thread, turn }
    }

    pub(crate) fn stop_to_repeat(&self, thread: ThreadId, conn: u64) -> Option<HubMsg> {
        let mut stopping = self.stopping.lock().unwrap();
        let pressed = stopping.get_mut(&thread).filter(|p| p.conn != conn)?;
        pressed.conn = conn;
        Some(HubMsg::Interrupt {
            thread,
            turn: pressed.turn.clone(),
        })
    }
}
