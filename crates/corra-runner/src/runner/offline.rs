use anyhow::{Result, anyhow, bail};
use corra_core::events::{EventSource, MemorySource};
use corra_core::threads::ThreadChange;
use corra_core::window::slim_events;
use corra_proto::app::AppCall;
use corra_proto::app::HubToApp;
use corra_proto::reply::{Sent, Subscribed};
use corra_proto::*;
use serde_json::Value;

use super::desktop::{Client, NewThread, Subs, needs_hub};
use super::{OutTx, Runner};
use crate::agents::SessionCmd;
use crate::files;
use crate::local::store::{LocalStore, LocalThread};

pub(super) struct Unacked {
    pub(super) local_seqs: Vec<i64>,
    pub(super) events: Vec<StoredEvent>,
}

impl Runner {
    pub(super) fn unacked(&self, thread: ThreadId) -> Result<Unacked> {
        let copy = self
            .copy
            .as_ref()
            .ok_or_else(|| anyhow!("no such thread"))?;
        let base = copy.newest_seq(thread)?;
        let store = self.log.store();
        let rows = match copy.newest_runner_seq(thread)? {
            Some(placed) => store.events_after_in(thread, placed)?,
            None => store.unsynced_events_in(thread)?,
        };
        let agent = match copy.thread(thread)? {
            Some(t) => t.agent,
            None => match store.get_thread(thread)? {
                Some(t) => t.agent,
                None => bail!("no such thread"),
            },
        };
        let mut out = Unacked {
            local_seqs: vec![],
            events: vec![],
        };
        for (local_seq, ts, mut event) in rows {
            event.explain(agent);
            out.events.push(StoredEvent {
                seq: base + 1 + out.local_seqs.len() as i64,
                ts,
                event,
            });
            out.local_seqs.push(local_seq);
        }
        Ok(out)
    }

    pub(super) fn offline_thread(&self, mut t: Thread) -> Thread {
        if let Ok(Some(lt)) = self.log.store().get_thread(t.id) {
            t.status = lt.status;
            if lt.session_id.is_some() {
                t.session_id = lt.session_id;
            }
        }
        if let Some(s) = self.sessions.get(&t.id) {
            t.status = s.status;
        }
        if self.is_own_thread(t.id)
            && let Ok(unacked) = self.unacked(t.id)
            && let Some(last) = unacked.events.last()
        {
            t.last_seq = t.last_seq.max(last.seq);
        }
        t
    }

    pub(super) fn offline_push_thread(&self, pushed: &Thread) -> Thread {
        let Some(copied) = self
            .copy
            .as_ref()
            .and_then(|c| c.thread(pushed.id).ok().flatten())
        else {
            return pushed.clone();
        };
        let mut t = self.offline_thread(copied);
        t.status = pushed.status;
        if pushed.session_id.is_some() {
            t.session_id.clone_from(&pushed.session_id);
        }
        t
    }

    fn offline_source(&self, thread: ThreadId) -> Result<MemorySource> {
        let copy = self
            .copy
            .as_ref()
            .ok_or_else(|| anyhow!("no such thread"))?;
        let t = copy
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let mut events = copy.events(thread)?;
        if self.is_own_thread(thread) {
            events.extend(self.unacked(thread)?.events);
        }
        let last_seq = events.last().map_or(0, |e| e.seq).max(t.last_seq);
        Ok(MemorySource::new(events, last_seq))
    }

    fn offline_read_call(&mut self, client: &Client, subs: &Subs, call: AppCall) {
        if let AppCall::Subscribe {
            thread,
            after_seq,
            tail,
            after_ts,
        } = call
        {
            subs.lock().unwrap().insert(thread);
            return match self.offline_source(thread) {
                Ok(s) => self.offline_subscribe(client, &s, thread, after_seq, tail, after_ts),
                Err(e) => client.err(format!("{e:#}")),
            };
        }
        if let AppCall::Unsubscribe { thread } = call {
            subs.lock().unwrap().remove(&thread);
            return client.ok(Value::Null);
        }
        if let AppCall::Earlier {
            thread,
            before_seq,
            to_seq,
        } = call
        {
            return client
                .answer(self.offline_source(thread).and_then(|s| {
                    Ok(corra_core::window::earlier(&s, thread, before_seq, to_seq)?)
                }));
        }
        if let AppCall::EventDetail { thread, seq } = call {
            return match self
                .offline_source(thread)
                .and_then(|s| Ok(s.event_at(thread, seq)?))
            {
                Ok(Some(event)) => client.answer(Ok(event)),
                Ok(None) => client.err("no such event"),
                Err(e) => client.err(format!("{e:#}")),
            };
        }
        if let AppCall::Find { thread, query } = call {
            return client.answer(
                self.offline_source(thread)
                    .and_then(|s| Ok(corra_core::find::find(&s, thread, &query)?)),
            );
        }
        needs_hub(client);
    }

    fn offline_subscribe(
        &self,
        client: &Client,
        source: &MemorySource,
        thread: ThreadId,
        after_seq: i64,
        tail: Option<u32>,
        after_ts: Option<i64>,
    ) {
        let last = source.thread_last_seq(thread).unwrap_or(0);
        let mut after = after_seq;
        let stale = after > last
            || (after > 0
                && after_ts.is_some_and(|ts| {
                    source
                        .event_at(thread, after)
                        .ok()
                        .flatten()
                        .is_none_or(|ev| ev.ts != ts)
                }));
        if stale {
            client.send(&HubToApp::Reset { thread });
            after = 0;
        }
        if let Some(turns) = tail.filter(|n| *n > 0) {
            match corra_core::window::tail_window_if_needed(
                source,
                thread,
                after,
                last,
                i64::from(turns),
            ) {
                Ok(Some(mut h)) => {
                    slim_events(&mut h.events);
                    if let Some(last_ev) = h.events.last() {
                        after = last_ev.seq;
                    }
                    client.send(&HubToApp::Window {
                        thread,
                        events: h.events,
                        from_seq: h.from_seq,
                        earlier: h.earlier,
                    });
                }
                Ok(None) => {}
                Err(e) => return client.err(format!("{e:#}")),
            }
        }
        loop {
            let mut events = match source.events_after(thread, after, 500) {
                Ok(events) => events,
                Err(e) => return client.err(format!("{e:#}")),
            };
            let Some(last_ev) = events.last() else {
                break;
            };
            after = last_ev.seq;
            let full = events.len() == 500;
            slim_events(&mut events);
            client.send(&HubToApp::Events { thread, events });
            if !full {
                break;
            }
        }
        client.send(&HubToApp::Queue {
            thread,
            items: self.queued_items_for(thread),
        });
        client.answer(Ok(Subscribed { last_seq: after }));
    }

    pub(super) fn linked_offline_call(
        &mut self,
        client: &Client,
        call: AppCall,
        subs: &Subs,
        tx: Option<&OutTx>,
    ) {
        if matches!(
            call,
            AppCall::GetSettings | AppCall::ListProviders | AppCall::Presence { .. }
        ) {
            return self.handle_local_call(client.id, call, client.tx.clone());
        }
        if matches!(
            call,
            AppCall::Subscribe { .. }
                | AppCall::Unsubscribe { .. }
                | AppCall::Earlier { .. }
                | AppCall::EventDetail { .. }
                | AppCall::Find { .. }
        ) {
            return self.offline_read_call(client, subs, call);
        }
        if matches!(call, AppCall::CreateThread { .. }) {
            return self.offline_create_call(client, call, subs, tx);
        }
        if matches!(call, AppCall::Send { .. }) {
            return self.offline_send_call(client, call, tx);
        }
        if matches!(call, AppCall::Interrupt { .. }) {
            return self.offline_interrupt(client, call);
        }
        if matches!(call, AppCall::StopAgent { .. }) {
            return self.offline_stop_agent(client, call);
        }
        if matches!(call, AppCall::Respond { .. }) {
            return self.offline_respond(client, call);
        }
        if matches!(call, AppCall::UpdateThread { .. }) {
            return self.offline_update_call(client, call);
        }
        if matches!(call, AppCall::DeleteThread { .. }) {
            return self.offline_delete_call(client, call);
        }
        needs_hub(client);
    }

    fn offline_create_call(
        &mut self,
        client: &Client,
        call: AppCall,
        subs: &Subs,
        tx: Option<&OutTx>,
    ) {
        let AppCall::CreateThread {
            project,
            agent,
            machine,
            cwd,
            settings,
            input,
            ..
        } = call
        else {
            return;
        };
        if !self.create_is_local(project, machine) {
            return needs_hub(client);
        }
        let new = NewThread {
            agent,
            cwd,
            settings,
            input,
            project: self.offline_thread_project(project),
            seed: true,
        };
        let store = self.log.store().clone();
        self.create_thread(client, &store, subs, new, tx);
    }

    fn offline_send_call(&mut self, client: &Client, call: AppCall, tx: Option<&OutTx>) {
        let AppCall::Send {
            thread,
            input,
            settings,
            queue,
            client_id,
        } = call
        else {
            return;
        };
        let store = self.log.store().clone();
        if self.is_own_thread(thread) {
            if let Err(e) = self.ensure_local_thread(&store, thread) {
                return client.err(format!("{e:#}"));
            }
            self.local_send(client, &store, thread, input, settings, tx);
        } else if self.copy_has_thread(thread) {
            let call = AppCall::Send {
                thread,
                input,
                settings,
                queue,
                client_id,
            };
            self.queue_send(client, thread, call);
        } else {
            client.err("no such thread");
        }
    }

    fn offline_interrupt(&mut self, client: &Client, call: AppCall) {
        let AppCall::Interrupt { thread } = call else {
            return;
        };
        if !self.is_own_thread(thread) {
            return needs_hub(client);
        }
        let store = self.log.store().clone();
        self.thread_call(client, &store, AppCall::Interrupt { thread });
    }

    fn offline_stop_agent(&mut self, client: &Client, call: AppCall) {
        let AppCall::StopAgent { thread, tool } = call else {
            return;
        };
        if !self.is_own_thread(thread) {
            return needs_hub(client);
        }
        let store = self.log.store().clone();
        self.thread_call(client, &store, AppCall::StopAgent { thread, tool });
    }

    fn offline_respond(&mut self, client: &Client, call: AppCall) {
        let AppCall::Respond {
            thread,
            request,
            response,
        } = call
        else {
            return;
        };
        if !self.is_own_thread(thread) {
            return needs_hub(client);
        }
        let store = self.log.store().clone();
        self.thread_call(
            client,
            &store,
            AppCall::Respond {
                thread,
                request,
                response,
            },
        );
    }

    fn offline_update_call(&mut self, client: &Client, call: AppCall) {
        let AppCall::UpdateThread {
            thread,
            title,
            pinned,
            settled,
            hidden,
            settings,
        } = call
        else {
            return;
        };
        if !self.is_own_thread(thread) {
            return needs_hub(client);
        }
        let change = ThreadChange {
            title,
            pinned,
            settled,
            hidden,
            settings,
        };
        self.offline_update(client, thread, change);
    }

    fn offline_delete_call(&mut self, client: &Client, call: AppCall) {
        let AppCall::DeleteThread { thread } = call else {
            return;
        };
        if !self.is_own_thread(thread) {
            return needs_hub(client);
        }
        self.offline_delete(client, thread);
    }

    fn queued_items_for(&self, thread: ThreadId) -> Vec<Queued> {
        let Some(copy) = &self.copy else {
            return vec![];
        };
        let mut items = vec![];
        for row in copy.queued_sends(Some(thread)).unwrap_or_default() {
            if let AppCall::Send { input, .. } = row.call {
                items.push(Queued {
                    id: row.id,
                    input,
                    at: row.made,
                    waits_for: None,
                });
            }
        }
        items
    }

    fn queue_send(&mut self, client: &Client, thread: ThreadId, mut call: AppCall) {
        let Some(copy) = &self.copy else {
            return needs_hub(client);
        };
        let AppCall::Send { client_id, .. } = &mut call else {
            return needs_hub(client);
        };
        let id = client_id
            .get_or_insert_with(|| new_id().to_string())
            .clone();
        if let Err(e) = copy.enqueue_send(&id, thread, &call, now_ms()) {
            return client.err(format!("{e:#}"));
        }
        let items = self.queued_items_for(thread);
        client.send(&HubToApp::Queue { thread, items });
        client.answer(Ok(Sent { queued: true }));
    }

    fn offline_update(&mut self, client: &Client, thread: ThreadId, change: ThreadChange) {
        let Some(copy) = &self.copy else {
            return needs_hub(client);
        };
        let applied = match copy.change(thread, &change) {
            Ok(applied) => applied,
            Err(e) => return client.err(format!("{e:#}")),
        };
        let Some(updated) = applied.into_thread() else {
            return client.err("no such thread");
        };
        let store = self.log.store().clone();
        if let Err(e) = store.update_thread_meta(
            thread,
            change.title,
            change.pinned,
            change.settled,
            change.hidden,
            change.settings.clone(),
        ) {
            return client.err(format!("{e:#}"));
        }
        if let Some(s) = change.settings {
            self.cmd(thread, SessionCmd::Settings(s));
        }
        let mut t = updated;
        if let Some(s) = self.sessions.get(&thread) {
            t.status = s.status;
        }
        self.push(HubToApp::Thread { thread: t });
        client.ok(Value::Null);
    }

    fn offline_delete(&mut self, client: &Client, thread: ThreadId) {
        let Some(copy) = &self.copy else {
            return needs_hub(client);
        };
        if let Err(e) = copy.delete(thread) {
            return client.err(format!("{e:#}"));
        }
        self.cmd(thread, SessionCmd::Stop);
        let store = self.log.store();
        if let Err(e) = store.delete_thread(thread) {
            tracing::warn!(%thread, "couldn't delete the local thread: {e:#}");
        }
        tokio::spawn(files::cleanup_uploads(thread));
        self.push(HubToApp::ThreadRemoved { thread });
        client.ok(Value::Null);
    }

    fn copy_has_thread(&self, thread: ThreadId) -> bool {
        self.copy
            .as_ref()
            .and_then(|c| c.is_thread(thread).ok())
            .unwrap_or(false)
    }

    fn ensure_local_thread(&self, store: &LocalStore, thread: ThreadId) -> Result<()> {
        if store.get_thread(thread)?.is_some() {
            return Ok(());
        }
        let copy = self
            .copy
            .as_ref()
            .ok_or_else(|| anyhow!("no such thread"))?;
        let t = copy
            .thread(thread)?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if t.machine != Some(store.machine_id()) {
            bail!("that thread isn't on this machine");
        }
        let newest = copy.newest_seq(thread)?;
        store.upsert_thread(&LocalThread {
            id: t.id,
            title: t.title,
            agent: t.agent,
            cwd: t.cwd,
            settings: t.settings,
            session_id: t.session_id,
            status: t.status,
            created_at: t.created_at,
            updated_at: t.updated_at,
            last_seq: t.last_seq.max(newest),
            synced_thread: true,
            pinned_at: t.pinned_at,
            settled_at: t.settled_at,
            hidden_at: t.hidden_at,
        })?;
        Ok(())
    }

    fn create_is_local(&self, project: ProjectId, machine: Option<MachineId>) -> bool {
        let me = self.log.store().machine_id();
        if let Some(m) = machine {
            return m == me;
        }
        let Some(copy) = &self.copy else {
            return true;
        };
        let Ok(projects) = copy.projects() else {
            return true;
        };
        let Some(p) = projects.into_iter().find(|p| p.id == project) else {
            return true;
        };
        if p.computer.is_some_and(|m| m == me) || p.default_machine.is_some_and(|m| m == me) {
            return true;
        }
        if p.computer.is_some() || p.default_machine.is_some() {
            return false;
        }
        p.provider == EXISTING_PROVIDER
    }

    fn offline_thread_project(&self, requested: ProjectId) -> ProjectId {
        let me = self.log.store().machine_id();
        let Some(copy) = &self.copy else {
            return requested;
        };
        let Ok(projects) = copy.projects() else {
            return requested;
        };
        if projects.iter().any(|p| p.id == requested) {
            return requested;
        }
        if let Some(p) = projects.iter().find(|p| p.computer == Some(me)) {
            return p.id;
        }
        if let Some(p) = projects.iter().find(|p| p.default_machine == Some(me)) {
            return p.id;
        }
        requested
    }
}
