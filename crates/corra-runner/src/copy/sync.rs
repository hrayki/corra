use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};

use anyhow::Result;
use corra_core::threads::{Applied, ThreadChange};
use corra_proto::app::LastReply;
use corra_proto::runner::{CopiedEvent, CopyItem, RunnerMsg};
use corra_proto::{Machine, MachineId, Project, StoredEvent, Thread, ThreadId};

use super::store::{Copy, Pending, Pulled, QueuedSend, Tail};

pub struct Sync {
    copy: Copy,
    pulling: bool,
    fetching: HashMap<ThreadId, i64>,
    force_fetch: HashSet<ThreadId>,
    wanted: i64,
}

impl Sync {
    pub fn with_copy(copy: Copy) -> Sync {
        Sync {
            copy,
            pulling: false,
            fetching: HashMap::new(),
            force_fetch: HashSet::new(),
            wanted: 0,
        }
    }

    pub fn copy(&self) -> &Copy {
        &self.copy
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        self.copy.projects()
    }

    pub fn machines(&self) -> Result<Vec<Machine>> {
        self.copy.machines()
    }

    pub fn threads(&self) -> Result<Vec<Thread>> {
        self.copy.threads()
    }

    pub fn thread(&self, thread: ThreadId) -> Result<Option<Thread>> {
        self.copy.thread(thread)
    }

    pub fn last_replies(&self, threads: &[ThreadId]) -> Result<Vec<LastReply>> {
        self.copy.last_replies(threads)
    }

    pub fn events(&self, thread: ThreadId) -> Result<Vec<StoredEvent>> {
        self.copy.events(thread)
    }

    pub fn resume_at(&self, thread: ThreadId) -> Result<Option<String>> {
        self.copy.resume_at(thread)
    }

    pub fn newest_runner_seq(&self, thread: ThreadId) -> Result<Option<i64>> {
        self.copy.newest_runner_seq(thread)
    }

    pub fn newest_seq(&self, thread: ThreadId) -> Result<i64> {
        self.copy.newest_seq(thread)
    }

    pub fn is_thread(&self, thread: ThreadId) -> Result<bool> {
        self.copy.is_thread(thread)
    }

    pub fn seed_thread(&self, thread: &Thread) -> Result<()> {
        self.copy.seed_thread(thread)
    }

    pub fn queued_sends(&self, only: Option<ThreadId>) -> Result<Vec<QueuedSend>> {
        self.copy.queued_sends(only)
    }

    pub fn enqueue_send(
        &self,
        id: &str,
        thread: ThreadId,
        call: &corra_proto::app::AppCall,
        made: i64,
    ) -> Result<()> {
        self.copy.enqueue_send(id, thread, call, made)
    }

    pub fn remove_queued_send(&self, id: &str) -> Result<bool> {
        self.copy.remove_queued_send(id)
    }

    pub fn set_forwarder(
        &self,
        forwarder: Option<Box<dyn Fn(RunnerMsg) + Send + std::marker::Sync>>,
    ) {
        self.copy.set_forwarder(forwarder);
    }

    pub fn busy(&self) -> bool {
        self.pulling || !self.fetching.is_empty() || !self.force_fetch.is_empty()
    }

    pub fn disconnected(&mut self) {
        self.pulling = false;
        self.fetching.clear();
        self.force_fetch.clear();
        self.wanted = 0;
    }

    pub fn welcome(&mut self, machine: MachineId) -> Result<Vec<RunnerMsg>> {
        self.copy.set_machine(machine);
        self.disconnected();
        let mut msgs = vec![];
        for pending in self.copy.outbox()? {
            msgs.push(pending.message());
        }
        self.start_pull(&mut msgs)?;
        Ok(msgs)
    }

    fn start_pull(&mut self, msgs: &mut Vec<RunnerMsg>) -> Result<()> {
        let cursor = self.copy.cursor()?;
        self.pulling = true;
        self.wanted = 0;
        msgs.push(RunnerMsg::Pull { after: cursor });
        Ok(())
    }

    pub fn on_changed(&mut self, n: i64) -> Result<Vec<RunnerMsg>> {
        let cursor = self.copy.cursor()?;
        if n <= cursor {
            return Ok(vec![]);
        }
        if self.pulling {
            self.wanted = self.wanted.max(n);
            return Ok(vec![]);
        }
        let mut msgs = vec![];
        self.start_pull(&mut msgs)?;
        Ok(msgs)
    }

    pub fn on_pulled(
        &mut self,
        items: Vec<CopyItem>,
        last: i64,
        more: bool,
    ) -> Result<(Vec<RunnerMsg>, Pulled)> {
        let applied: Pulled = self.copy.apply_pulled(&items, last)?;
        for id in &applied.removed {
            self.fetching.remove(id);
            self.force_fetch.remove(id);
        }
        for id in &applied.seeded {
            self.force_fetch.insert(*id);
        }
        for id in &applied.rewound {
            self.force_fetch.insert(*id);
        }
        let mut msgs = vec![];
        if more {
            let cursor = self.copy.cursor()?;
            self.pulling = true;
            self.wanted = 0;
            msgs.push(RunnerMsg::Pull { after: cursor });
        } else {
            self.pulling = false;
            let cursor = self.copy.cursor()?;
            if self.wanted > cursor {
                self.start_pull(&mut msgs)?;
            } else {
                self.wanted = 0;
            }
        }
        self.pending_fetches(&mut msgs)?;
        Ok((msgs, applied))
    }

    fn pending_fetches(&mut self, msgs: &mut Vec<RunnerMsg>) -> Result<()> {
        let forced: Vec<ThreadId> = self.force_fetch.drain().collect();
        for thread in forced {
            if self.fetching.contains_key(&thread) || !self.copy.is_thread(thread)? {
                continue;
            }
            msgs.push(self.fetch(thread, Tail { seq: 0, ts: None }));
        }
        for thread in self.copy.threads_needing_fetch()? {
            if self.fetching.contains_key(&thread) {
                continue;
            }
            let tail = self.copy.tail(thread)?;
            msgs.push(self.fetch(thread, tail));
        }
        Ok(())
    }

    fn fetch(&mut self, thread: ThreadId, tail: Tail) -> RunnerMsg {
        self.fetching.insert(thread, tail.seq);
        RunnerMsg::Fetch {
            thread,
            after: tail.seq,
            after_ts: tail.ts,
        }
    }

    pub fn on_fetched(
        &mut self,
        thread: ThreadId,
        start: i64,
        events: Vec<CopiedEvent>,
        last_seq: i64,
        more: bool,
    ) -> Result<Vec<RunnerMsg>> {
        let after = self
            .fetching
            .get(&thread)
            .copied()
            .unwrap_or_else(|| start.saturating_sub(1));
        let exists = self
            .copy
            .apply_fetched(thread, start, after, &events, last_seq)?;
        if !exists {
            self.fetching.remove(&thread);
            return Ok(vec![]);
        }
        if more {
            let tail = self.copy.tail(thread)?;
            return Ok(vec![self.fetch(thread, tail)]);
        }
        self.fetching.remove(&thread);
        Ok(vec![])
    }

    pub fn place_ack(
        &self,
        thread: ThreadId,
        runner_seq: i64,
        hub_seq: Option<i64>,
    ) -> Result<bool> {
        match hub_seq {
            Some(hub_seq) => self.copy.place_acked(thread, runner_seq, hub_seq),
            None => {
                self.copy.mark_acked(thread, runner_seq)?;
                Ok(true)
            }
        }
    }

    pub fn change_done(&self, id: &str) -> Result<bool> {
        self.copy.remove_outbox(id)
    }

    pub fn change_recorded(
        &self,
        thread: ThreadId,
        change: impl Borrow<ThreadChange>,
    ) -> Result<(Applied, Pending)> {
        self.copy.change_recorded(thread, change, None)
    }

    pub fn change(&self, thread: ThreadId, change: impl Borrow<ThreadChange>) -> Result<Applied> {
        self.copy.change(thread, change)
    }

    pub fn delete_recorded(&self, thread: ThreadId) -> Result<Pending> {
        self.copy.delete_recorded(thread, None)
    }

    pub fn delete(&self, thread: ThreadId) -> Result<()> {
        self.copy.delete(thread)
    }
}
