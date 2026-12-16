use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use anyhow::Result;
use corra_proto::runner::RunnerMsg;
use corra_proto::{Event, ThreadId};
use tokio::sync::mpsc;

use super::{OutTx, Runner};
use crate::images::upload::{Sender, Sent};

const RETRY: Duration = Duration::from_secs(5);

pub(super) type Done = (ThreadId, Result<Sent>);

pub(super) struct Outgoing {
    held: HashMap<ThreadId, VecDeque<(i64, i64, Event)>>,
    there: HashSet<String>,
    sending: HashSet<ThreadId>,
    sender: Option<Sender>,
    done: mpsc::UnboundedSender<Done>,
}

impl Outgoing {
    pub(super) fn new(sender: Option<Sender>, done: mpsc::UnboundedSender<Done>) -> Outgoing {
        Outgoing {
            held: HashMap::new(),
            there: HashSet::new(),
            sending: HashSet::new(),
            sender,
            done,
        }
    }

    fn lacking(&self, event: &Event) -> Vec<String> {
        let mut out: Vec<String> = event
            .images()
            .iter()
            .flat_map(|i| i.blobs())
            .map(|(sha, _)| sha)
            .filter(|sha| !self.there.contains(sha))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    pub(super) fn reconnected(&mut self) {
        self.held.clear();
        self.there.clear();
    }
}

impl Runner {
    pub(super) fn send_event(
        &mut self,
        thread: ThreadId,
        seq: i64,
        ts: i64,
        event: Event,
        tx: &OutTx,
    ) {
        let o = &mut self.outgoing;
        let waiting = o.held.get(&thread).is_some_and(|q| !q.is_empty());
        if !waiting && o.lacking(&event).is_empty() {
            tx.send(RunnerMsg::Event {
                thread,
                seq,
                ts,
                event,
            });
            return;
        }
        o.held
            .entry(thread)
            .or_default()
            .push_back((seq, ts, event));
        self.send_blobs(thread, Duration::ZERO);
    }

    fn send_blobs(&mut self, thread: ThreadId, after: Duration) {
        let o = &mut self.outgoing;
        if o.sending.contains(&thread) {
            return;
        }
        let Some((_, _, first)) = o.held.get(&thread).and_then(|q| q.front()) else {
            return;
        };
        let blobs = o.lacking(first);
        let done = o.done.clone();
        let Some(sender) = o.sender.clone() else {
            let sent = Sent {
                here: blobs,
                lost: vec![],
                refused: vec![],
            };
            if done.send((thread, Ok(sent))).is_err() {
                tracing::debug!("the runner stopped before its images were sent");
            }
            return;
        };
        o.sending.insert(thread);
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            let sent = sender.send(thread, blobs).await;
            if done.send((thread, sent)).is_err() {
                tracing::debug!("the runner stopped before its images were sent");
            }
        });
    }

    pub(super) fn on_sent(&mut self, thread: ThreadId, sent: Result<Sent>, tx: Option<&OutTx>) {
        let o = &mut self.outgoing;
        o.sending.remove(&thread);
        match sent {
            Ok(Sent {
                here,
                lost,
                refused,
            }) => {
                if !lost.is_empty() {
                    tracing::warn!(
                        %thread,
                        "{} images an event names aren't on this machine any more; the hub shows a notice in their place",
                        lost.len()
                    );
                }
                o.there.extend(here);
                o.there.extend(lost);
                o.there.extend(refused);
            }
            Err(e) => {
                tracing::warn!(%thread, "couldn't send an event's images to the hub, trying again: {e:#}");
                self.send_blobs(thread, RETRY);
                return;
            }
        }
        let Some(tx) = tx else {
            return;
        };
        loop {
            let o = &self.outgoing;
            let Some((_, _, front)) = o.held.get(&thread).and_then(|q| q.front()) else {
                return;
            };
            if !o.lacking(front).is_empty() {
                self.send_blobs(thread, Duration::ZERO);
                return;
            }
            let Some((seq, ts, event)) = self
                .outgoing
                .held
                .get_mut(&thread)
                .and_then(|q| q.pop_front())
            else {
                return;
            };
            tx.send(RunnerMsg::Event {
                thread,
                seq,
                ts,
                event,
            });
        }
    }
}
