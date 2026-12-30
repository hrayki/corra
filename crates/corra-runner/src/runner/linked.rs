use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use corra_proto::app::{AppCall, HubToApp};
use corra_proto::runner::RunnerRequest;
use corra_proto::*;
use serde_json::Value;
use tokio::sync::mpsc;

use super::desktop::{Client, Subs, file_request_with_cwd, needs_hub};
use super::link::{LinkCmd, LinkEvent, LinkId, LinkKind};
use super::{OutTx, Runner};
use crate::agents::SessionCmd;
use crate::local::socket::{LocalCommand, send_app_msg};

static NEXT_LINK: AtomicU64 = AtomicU64::new(1);

const USE_HUB_ANSWER: Duration = Duration::from_secs(2);
const PULL_PUSH_LIMIT: usize = 50;
const LOST: &str = "The connection to the hub dropped before it answered. Try again.";
const HUB_AWAY: &str = "The hub is offline. The message sends when it's back.";
const MAYBE_THERE: &str =
    "The hub may already have this message, so it can't change until the hub is back.";

enum Pending {
    Client {
        id: u64,
        repeatable: Option<Box<AppCall>>,
    },
    Queued {
        row_id: String,
        thread: ThreadId,
        client_id: String,
    },
}

fn repeatable(call: &AppCall) -> Option<Box<AppCall>> {
    let (AppCall::Send { client_id: id, .. }
    | AppCall::CreateThread { client_id: id, .. }
    | AppCall::Interrupt { stop: id, .. }) = call
    else {
        return None;
    };
    id.as_ref().map(|_| Box::new(call.clone()))
}

fn message_id(call: &AppCall) -> Option<&str> {
    let AppCall::Send { client_id, .. } = call else {
        return None;
    };
    client_id.as_deref()
}

impl Pending {
    fn message(&self) -> Option<&str> {
        match self {
            Pending::Client { repeatable, .. } => repeatable.as_deref().and_then(message_id),
            Pending::Queued { row_id, .. } => Some(row_id),
        }
    }
}

pub(super) fn or_none<T>(what: &str, read: anyhow::Result<Vec<T>>) -> Vec<T> {
    read.unwrap_or_else(|e| {
        tracing::warn!("couldn't read the {what} in this computer's copy, so none show: {e:#}");
        vec![]
    })
}

impl Runner {
    pub(super) fn on_local(&mut self, cmd: LocalCommand, tx: Option<&OutTx>) {
        match cmd {
            LocalCommand::Connected {
                client_id,
                client_tx,
                subs,
            } => {
                let link = NEXT_LINK.fetch_add(1, Ordering::Relaxed);
                self.linked.insert(
                    client_id,
                    Linked {
                        link,
                        tx: client_tx.clone(),
                        subs,
                        catches_up: false,
                        cmd: None,
                        mode: LinkMode::Local,
                        pending_use_hub: None,
                        next_hub_id: 0,
                        pending: HashMap::new(),
                        unanswered: vec![],
                        flushing: false,
                    },
                );
                let snapshot = self.copy_snapshot(self.hub_up);
                send_app_msg(&client_tx, &snapshot);
            }
            LocalCommand::Call {
                client_id,
                id,
                call,
                client_tx,
                subs,
            } => self.dispatch_local_call(client_id, id, *call, client_tx, subs, tx),
            LocalCommand::Disconnected { client_id } => self.on_local_disconnect(client_id),
        }
    }

    fn dispatch_local_call(
        &mut self,
        client_id: u64,
        id: u64,
        call: AppCall,
        client_tx: mpsc::UnboundedSender<String>,
        subs: Subs,
        tx: Option<&OutTx>,
    ) {
        if let AppCall::UseHub { token, catches_up } = call {
            return self.link_client(client_id, id, token, catches_up, client_tx, subs);
        }
        self.linked_call(client_id, id, call, client_tx, subs, tx);
    }

    fn linked_call(
        &mut self,
        client_id: u64,
        id: u64,
        call: AppCall,
        client_tx: mpsc::UnboundedSender<String>,
        subs: Subs,
        tx: Option<&OutTx>,
    ) {
        let client = Client { id, tx: client_tx };
        if self.is_local_linked_call(&call) {
            if matches!(
                call,
                AppCall::TermOpen { .. }
                    | AppCall::TermAttach { .. }
                    | AppCall::TermInput { .. }
                    | AppCall::TermResize { .. }
                    | AppCall::TermClose { .. }
            ) {
                self.term_call(&client, call);
            } else {
                match self.linked_file_request(call) {
                    Ok(req) => self.spawn_local_request(client, req),
                    Err(e) => client.err(e),
                }
            }
            return;
        }
        if let AppCall::Unqueue { thread, item, send } = &call
            && self.take_back(&client, client_id, *thread, item, *send)
        {
            return;
        }
        if self.is_linked_online(client_id) {
            if !self.forward_to_hub(client_id, id, call) {
                client.err("this action needs the hub to be connected");
            }
            return;
        }
        if let Some(LinkMode::Connecting { deferred }) =
            self.linked.get_mut(&client_id).map(|l| &mut l.mode)
        {
            deferred.push((id, call));
            return;
        }
        if let AppCall::Send { thread, .. } = &call
            && self.linked.get(&client_id).is_some_and(Linked::local)
            && !self.is_own_thread(*thread)
        {
            return needs_hub(&client);
        }
        let flush = matches!(call, AppCall::Send { .. });
        self.linked_offline_call(&client, call, &subs, tx);
        if flush {
            self.flush_queued_anywhere();
        }
    }

    fn take_back(
        &mut self,
        client: &Client,
        client_id: u64,
        thread: ThreadId,
        item: &str,
        send: bool,
    ) -> bool {
        let Some(copy) = &self.copy else {
            return false;
        };
        let held = match copy.queued_sends(Some(thread)) {
            Ok(rows) => rows.iter().any(|q| q.id == item),
            Err(e) => {
                client.err(format!("{e:#}"));
                return true;
            }
        };
        if !held {
            return false;
        }
        let online = self.is_linked_online(client_id);
        let handed = self.handed.contains(item);
        if send || handed {
            if !online {
                client.err(if send { HUB_AWAY } else { MAYBE_THERE });
            }
            return !online;
        }
        if let Err(e) = copy.remove_queued_send(item) {
            client.err(format!("{e:#}"));
            return true;
        }
        if !online {
            self.push_queue(client, thread);
        }
        client.ok(Value::Null);
        true
    }

    fn run_deferred(&mut self, client_id: u64, deferred: Vec<(u64, AppCall)>, tx: Option<&OutTx>) {
        let Some((client_tx, subs)) = self
            .linked
            .get(&client_id)
            .map(|l| (l.tx.clone(), l.subs.clone()))
        else {
            return;
        };
        for (id, call) in deferred {
            self.linked_call(client_id, id, call, client_tx.clone(), subs.clone(), tx);
        }
    }

    fn is_local_linked_call(&self, call: &AppCall) -> bool {
        if let AppCall::ListFolders { machine, .. } = call {
            return *machine == self.log.machine_id();
        }
        if let AppCall::TermOpen { thread, .. }
        | AppCall::TermAttach { thread, .. }
        | AppCall::TermInput { thread, .. }
        | AppCall::TermResize { thread, .. }
        | AppCall::TermClose { thread, .. }
        | AppCall::ListDir { thread, .. }
        | AppCall::ReadFile { thread, .. }
        | AppCall::Changes { thread }
        | AppCall::Git { thread, .. } = call
        {
            return self.is_own_thread(*thread);
        }
        false
    }

    fn linked_file_request(&self, call: AppCall) -> Result<RunnerRequest, &'static str> {
        file_request_with_cwd(call, |thread| self.thread_cwd_any(thread))
    }
}

impl Runner {
    pub(super) fn set_connected(&mut self, on: bool) {
        self.hub_up = on;
        if self.log.serves_app() {
            self.push_local_snapshot(on);
        }
    }

    pub(super) fn copy_snapshot(&self, hub_connected: bool) -> HubToApp {
        let (mut projects, mut machines, mut threads) = match &self.copy {
            Some(copy) => (
                or_none("projects", copy.projects()),
                or_none("machines", copy.machines()),
                or_none("threads", copy.threads()),
            ),
            None => (vec![], vec![], vec![]),
        };
        let machine = self.local_machine();
        if !machines.iter().any(|m| m.id == machine.id) {
            machines.push(machine.clone());
        }
        let threads: Vec<Thread> = threads.drain(..).map(|t| self.offline_thread(t)).collect();
        let project = self.local_project(&machine);
        let computer_known = projects.iter().any(|p| p.computer == Some(machine.id));
        let used = threads.iter().any(|t| t.project == project.id);
        if !projects.iter().any(|p| p.id == project.id) && (used || !computer_known) {
            projects.push(project);
        }
        HubToApp::Snapshot {
            projects,
            deleted_projects: vec![],
            machines,
            threads,
            build: None,
            settings: None,
            local: Some(self.local_state(hub_connected)),
            providers: vec![ProviderInfo::existing()],
            picks: vec![],
            harnesses: HarnessInfo::all(),
            logins: vec![],
            accounts: vec![],
            servers: vec![],
            choices: vec![],
            phone: None,
            speech: None,
            sent: None,
        }
    }

    pub(super) fn after_pull(&mut self, pulled: &crate::copy::Pulled) {
        for &thread in &pulled.gone {
            self.cmd(thread, SessionCmd::Stop);
            self.terms.close(&terminal_of(thread));
            tokio::spawn(crate::files::cleanup_uploads(thread));
        }
        if !self.linked.values().any(|l| !l.online()) {
            return;
        }
        if pulled.updated.len() + pulled.removed.len() > PULL_PUSH_LIMIT {
            self.push_local_snapshot(self.hub_up);
            self.push_offline_snapshot();
            return;
        }
        for &thread in &pulled.removed {
            self.push(HubToApp::ThreadRemoved { thread });
        }
        let updated: Vec<Thread> = match &self.copy {
            Some(copy) => pulled
                .updated
                .iter()
                .filter_map(|&thread| copy.thread(thread).ok().flatten())
                .map(|t| self.offline_thread(t))
                .collect(),
            None => vec![],
        };
        for thread in updated {
            self.push(HubToApp::Thread { thread });
        }
    }

    fn push_offline_snapshot(&self) {
        let offline = |l: &&Linked| matches!(l.mode, LinkMode::Offline);
        if !self.linked.values().any(|l| offline(&l)) {
            return;
        }
        let snapshot = self.copy_snapshot(false);
        for linked in self.linked.values().filter(offline) {
            send_app_msg(&linked.tx, &snapshot);
        }
    }

    fn push_local_snapshot(&self, hub_connected: bool) {
        if !self.linked.values().any(Linked::local) {
            return;
        }
        let snapshot = self.copy_snapshot(hub_connected);
        for linked in self.linked.values().filter(|l| l.local()) {
            send_app_msg(&linked.tx, &snapshot);
        }
    }

    fn snapshot_for_client(&self, msg: &HubToApp, hub_connected: bool) -> HubToApp {
        let mut out = msg.clone();
        if let HubToApp::Snapshot { local, .. } = &mut out {
            *local = Some(self.local_state(hub_connected));
        }
        out
    }
}

enum LinkMode {
    Local,
    Connecting {
        deferred: Vec<(u64, AppCall)>,
    },
    Offline,
    Online {
        snapshot: bool,
        waits: HashMap<ThreadId, i64>,
    },
}

pub(super) struct Linked {
    link: u64,
    tx: mpsc::UnboundedSender<String>,
    subs: Subs,
    catches_up: bool,
    cmd: Option<mpsc::UnboundedSender<LinkCmd>>,
    mode: LinkMode,
    pending_use_hub: Option<u64>,
    next_hub_id: u64,
    pending: HashMap<u64, Pending>,
    unanswered: Vec<(u64, AppCall)>,
    flushing: bool,
}

impl Linked {
    fn online(&self) -> bool {
        matches!(self.mode, LinkMode::Online { .. })
    }

    fn local(&self) -> bool {
        matches!(self.mode, LinkMode::Local)
    }

    fn connecting(&self) -> bool {
        matches!(self.mode, LinkMode::Connecting { .. })
    }

    fn take_deferred(&mut self) -> Vec<(u64, AppCall)> {
        match &mut self.mode {
            LinkMode::Connecting { deferred } => std::mem::take(deferred),
            LinkMode::Local | LinkMode::Offline | LinkMode::Online { .. } => vec![],
        }
    }

    fn awaiting_snapshot(&self) -> bool {
        matches!(self.mode, LinkMode::Online { snapshot: true, .. })
    }

    fn set_offline(&mut self) {
        self.mode = LinkMode::Offline;
    }

    fn set_online(&mut self) {
        self.mode = LinkMode::Online {
            snapshot: true,
            waits: HashMap::new(),
        };
    }

    fn snapshot_done(&mut self, waits: HashMap<ThreadId, i64>) {
        if let LinkMode::Online {
            snapshot,
            waits: waiting,
        } = &mut self.mode
        {
            *snapshot = false;
            *waiting = waits;
        }
    }

    fn waits_mut(&mut self) -> Option<&mut HashMap<ThreadId, i64>> {
        match &mut self.mode {
            LinkMode::Online { waits, .. } if !waits.is_empty() => Some(waits),
            LinkMode::Online { .. }
            | LinkMode::Local
            | LinkMode::Offline
            | LinkMode::Connecting { .. } => None,
        }
    }

    fn take_unanswered(&mut self) -> Vec<(u64, AppCall)> {
        let mut again = std::mem::take(&mut self.unanswered);
        let mut pending: Vec<_> = self.pending.drain().collect();
        pending.sort_by_key(|(hub_id, _)| *hub_id);
        for (_, pending) in pending {
            let Pending::Client { id, repeatable } = pending else {
                continue;
            };
            match repeatable {
                Some(call) => again.push((id, *call)),
                None => self.lost(id),
            }
        }
        self.flushing = false;
        again
    }

    fn fail_pending(&mut self) {
        for (id, _) in self.take_unanswered() {
            self.lost(id);
        }
    }

    fn lost(&self, id: u64) {
        send_app_msg(
            &self.tx,
            &HubToApp::Reply {
                id,
                ok: None,
                err: Some(LOST.into()),
            },
        );
    }
}

fn send_resets(tx: &mpsc::UnboundedSender<String>, subs: &Subs) {
    let mut threads: Vec<ThreadId> = {
        let subs = subs.lock().unwrap();
        subs.iter().copied().collect()
    };
    threads.sort();
    for thread in threads {
        send_app_msg(tx, &HubToApp::Reset { thread });
    }
}

impl Runner {
    pub(super) fn link_client(
        &mut self,
        client_id: u64,
        use_hub_id: u64,
        token: String,
        catches_up: bool,
        tx: mpsc::UnboundedSender<String>,
        subs: Subs,
    ) {
        let mut deferred = vec![];
        if let Some(mut old) = self.linked.remove(&client_id) {
            deferred = old.take_unanswered();
            deferred.extend(old.take_deferred());
            if let Some(id) = old.pending_use_hub.take() {
                send_app_msg(
                    &old.tx,
                    &HubToApp::Reply {
                        id,
                        ok: None,
                        err: Some("A newer sign-in replaced this one.".into()),
                    },
                );
            }
            if let Some(cmd) = old.cmd
                && cmd.send(LinkCmd::Close).is_err()
            {
                tracing::debug!("an old hub app connection had already stopped");
            }
        }
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let link = NEXT_LINK.fetch_add(1, Ordering::Relaxed);
        self.linked.insert(
            client_id,
            Linked {
                link,
                tx,
                subs,
                catches_up,
                cmd: Some(cmd_tx),
                mode: LinkMode::Connecting { deferred },
                pending_use_hub: Some(use_hub_id),
                next_hub_id: 0,
                pending: HashMap::new(),
                unanswered: vec![],
                flushing: false,
            },
        );
        let events = self.link_tx.clone();
        let hub_url = self.hub_url.clone();
        let id = LinkId {
            client: client_id,
            link,
        };
        tokio::spawn(super::link::run(id, hub_url, token, events.clone(), cmd_rx));
        tokio::spawn(async move {
            tokio::time::sleep(USE_HUB_ANSWER).await;
            if events
                .send(LinkEvent {
                    link: id,
                    kind: LinkKind::Slow,
                })
                .is_err()
            {
                tracing::debug!("the runner stopped before a slow hub link was noticed");
            }
        });
    }

    pub(super) fn on_local_disconnect(&mut self, client_id: u64) {
        if let Some(linked) = self.linked.remove(&client_id)
            && let Some(cmd) = linked.cmd
            && cmd.send(LinkCmd::Close).is_err()
        {
            tracing::debug!("a linked hub app connection had already stopped");
        }
        self.flush_queued_anywhere();
    }

    pub(super) fn is_linked_online(&self, client_id: u64) -> bool {
        self.linked.get(&client_id).is_some_and(Linked::online)
    }

    pub(super) fn forward_to_hub(&mut self, client_id: u64, id: u64, call: AppCall) -> bool {
        let Some(linked) = self.linked.get_mut(&client_id) else {
            return false;
        };
        if !linked.online() {
            return false;
        }
        if let AppCall::Subscribe { thread, .. } = &call {
            linked.subs.lock().unwrap().insert(*thread);
        } else if let AppCall::Unsubscribe { thread } = &call {
            linked.subs.lock().unwrap().remove(thread);
        }
        let Some(cmd) = linked.cmd.clone() else {
            return false;
        };
        linked.next_hub_id += 1;
        let hub_id = linked.next_hub_id;
        let again = repeatable(&call);
        self.handed.extend(message_id(&call).map(str::to_owned));
        linked.pending.insert(
            hub_id,
            Pending::Client {
                id,
                repeatable: again,
            },
        );
        if cmd
            .send(LinkCmd::Call {
                id: hub_id,
                body: Box::new(call),
            })
            .is_err()
        {
            let unsent = linked.pending.remove(&hub_id);
            self.no_longer_handed(unsent.as_ref());
            return false;
        }
        true
    }

    fn enter_offline(&mut self, client_id: u64) {
        let Some((tx, subs, catches_up)) = self
            .linked
            .get(&client_id)
            .map(|l| (l.tx.clone(), l.subs.clone(), l.catches_up))
        else {
            return;
        };
        let snapshot = self.copy_snapshot(false);
        send_app_msg(&tx, &snapshot);
        if !catches_up {
            send_resets(&tx, &subs);
        }
        if let Some(linked) = self.linked.get_mut(&client_id) {
            linked.set_offline();
        }
    }

    fn finish_use_hub(&mut self, client_id: u64) {
        let Some(linked) = self.linked.get_mut(&client_id) else {
            return;
        };
        if let Some(id) = linked.pending_use_hub.take() {
            send_app_msg(
                &linked.tx,
                &HubToApp::Reply {
                    id,
                    ok: Some(Value::Null),
                    err: None,
                },
            );
        }
    }

    pub(super) fn on_link_event(&mut self, event: LinkEvent, tx: Option<&OutTx>) {
        let client_id = event.link.client;
        if self
            .linked
            .get(&client_id)
            .is_none_or(|l| l.link != event.link.link)
        {
            return;
        }
        match event.kind {
            LinkKind::Opened => self.on_link_opened(client_id, tx),
            LinkKind::Slow | LinkKind::Unreachable => self.on_link_unreachable(client_id, tx),
            LinkKind::Refused { reason } => self.on_link_refused(client_id, reason, tx),
            LinkKind::Closed => self.on_link_closed(client_id, tx),
            LinkKind::Message(msg) => self.on_link_message(client_id, *msg),
            LinkKind::Unsent { id } => self.on_link_unsent(client_id, id),
        }
    }

    fn on_link_opened(&mut self, client_id: u64, tx: Option<&OutTx>) {
        let deferred = match self.linked.get_mut(&client_id) {
            Some(linked) => {
                let mut deferred = linked.take_unanswered();
                deferred.extend(linked.take_deferred());
                linked.set_online();
                deferred
            }
            None => return,
        };
        self.start_queued_flush(client_id);
        self.run_deferred(client_id, deferred, tx);
    }

    fn on_link_unreachable(&mut self, client_id: u64, tx: Option<&OutTx>) {
        let Some(deferred) = self
            .linked
            .get_mut(&client_id)
            .filter(|l| l.connecting())
            .map(Linked::take_deferred)
        else {
            return;
        };
        self.finish_use_hub(client_id);
        self.enter_offline(client_id);
        self.run_deferred(client_id, deferred, tx);
    }

    fn on_link_refused(&mut self, client_id: u64, reason: String, tx: Option<&OutTx>) {
        let Some((client_tx, deferred, announce, use_hub)) =
            self.linked.get_mut(&client_id).map(|linked| {
                let announce = !matches!(linked.mode, LinkMode::Offline);
                let deferred = linked.take_deferred();
                let use_hub = linked.pending_use_hub.take();
                linked.set_offline();
                linked.fail_pending();
                linked.cmd = None;
                (linked.tx.clone(), deferred, announce, use_hub)
            })
        else {
            return;
        };
        if let Some(id) = use_hub {
            send_app_msg(
                &client_tx,
                &HubToApp::Reply {
                    id,
                    ok: None,
                    err: Some(reason),
                },
            );
        }
        if announce {
            self.enter_offline(client_id);
        }
        send_app_msg(&client_tx, &HubToApp::SignedOut);
        self.run_deferred(client_id, deferred, tx);
        self.flush_queued_anywhere();
    }

    fn on_link_closed(&mut self, client_id: u64, tx: Option<&OutTx>) {
        let Some(linked) = self.linked.get_mut(&client_id).filter(|l| l.online()) else {
            return;
        };
        linked.set_offline();
        let unanswered = linked.take_unanswered();
        self.finish_use_hub(client_id);
        self.enter_offline(client_id);
        let (mine, hubs): (Vec<_>, Vec<_>) = unanswered
            .into_iter()
            .partition(|(_, call)| self.runs_offline(call));
        if let Some(linked) = self.linked.get_mut(&client_id) {
            linked.unanswered = hubs;
        }
        self.run_deferred(client_id, mine, tx);
        self.flush_queued_anywhere();
    }

    fn flush_queued_anywhere(&mut self) {
        let online: Vec<u64> = self
            .linked
            .iter()
            .filter(|(_, l)| l.online())
            .map(|(id, _)| *id)
            .collect();
        for id in online {
            self.start_queued_flush(id);
        }
    }

    fn no_longer_handed(&mut self, pending: Option<&Pending>) {
        if let Some(message) = pending.and_then(Pending::message) {
            self.handed.remove(message);
        }
    }

    fn on_link_unsent(&mut self, client_id: u64, id: u64) {
        let pending = self
            .linked
            .get_mut(&client_id)
            .and_then(|linked| linked.pending.remove(&id));
        self.no_longer_handed(pending.as_ref());
        if let Some(Pending::Client { id, repeatable }) = pending {
            let Some(linked) = self.linked.get_mut(&client_id) else {
                return;
            };
            match repeatable {
                Some(call) => linked.unanswered.push((id, *call)),
                None => linked.lost(id),
            }
        } else if let Some(Pending::Queued { .. }) = pending
            && let Some(linked) = self.linked.get_mut(&client_id)
        {
            linked.flushing = false;
        }
    }

    fn on_link_message(&mut self, client_id: u64, msg: HubToApp) {
        let Some(linked) = self.linked.get_mut(&client_id) else {
            return;
        };
        if !linked.online() {
            return;
        }
        if matches!(&msg, HubToApp::Snapshot { .. }) && linked.awaiting_snapshot() {
            self.on_hub_snapshot(client_id, &msg);
            return;
        }
        if let HubToApp::Reply { id, ok, err } = msg {
            self.on_hub_reply(client_id, id, ok, err);
            return;
        }
        if let HubToApp::TermOutput { thread, .. } | HubToApp::TermExit { thread, .. } = &msg
            && self.is_own_thread(*thread)
        {
            return;
        }
        if let Some(linked) = self.linked.get(&client_id) {
            let msg = if matches!(msg, HubToApp::Snapshot { .. }) {
                self.snapshot_for_client(&msg, true)
            } else {
                msg
            };
            send_app_msg(&linked.tx, &msg);
        }
    }

    fn on_hub_snapshot(&mut self, client_id: u64, msg: &HubToApp) {
        let Some((tx, subs, catches_up, use_hub)) = self.linked.get_mut(&client_id).map(|linked| {
            (
                linked.tx.clone(),
                linked.subs.clone(),
                linked.catches_up,
                linked.pending_use_hub.take(),
            )
        }) else {
            return;
        };
        if let Some(id) = use_hub {
            send_app_msg(
                &tx,
                &HubToApp::Reply {
                    id,
                    ok: Some(Value::Null),
                    err: None,
                },
            );
        }
        let msg = self.snapshot_for_client(msg, true);
        send_app_msg(&tx, &msg);
        let mut threads: Vec<ThreadId> = subs.lock().unwrap().iter().copied().collect();
        threads.sort();
        let mut waits = HashMap::new();
        for thread in threads {
            match self.log.unsynced_span(thread) {
                Ok(Some((_, newest))) => {
                    waits.insert(thread, newest);
                }
                Ok(None) if catches_up => {}
                Ok(None) => send_app_msg(&tx, &HubToApp::Reset { thread }),
                Err(e) => {
                    tracing::warn!(%thread, "couldn't read unsent events: {e:#}");
                    send_app_msg(&tx, &HubToApp::Reset { thread });
                }
            }
        }
        if let Some(linked) = self.linked.get_mut(&client_id) {
            linked.snapshot_done(waits);
        }
    }

    fn on_hub_reply(
        &mut self,
        client_id: u64,
        hub_id: u64,
        ok: Option<Value>,
        err: Option<String>,
    ) {
        let pending = self
            .linked
            .get_mut(&client_id)
            .and_then(|linked| linked.pending.remove(&hub_id));
        self.no_longer_handed(pending.as_ref());
        match pending {
            None => {}
            Some(Pending::Client { id: call_id, .. }) => {
                if let Some(linked) = self.linked.get(&client_id) {
                    send_app_msg(
                        &linked.tx,
                        &HubToApp::Reply {
                            id: call_id,
                            ok,
                            err,
                        },
                    );
                }
            }
            Some(Pending::Queued {
                row_id,
                thread,
                client_id: reply_id,
            }) => {
                self.on_queued_reply(client_id, row_id, thread, reply_id, err);
            }
        }
    }

    fn on_queued_reply(
        &mut self,
        client_id: u64,
        row_id: String,
        thread: ThreadId,
        reply_id: String,
        err: Option<String>,
    ) {
        if let Some(copy) = &self.copy
            && let Err(e) = copy.remove_queued_send(&row_id)
        {
            tracing::warn!(%row_id, "couldn't drop a queued send the hub answered: {e:#}");
        }
        if err.is_some()
            && let Some(linked) = self.linked.get(&client_id)
        {
            send_app_msg(
                &linked.tx,
                &HubToApp::NotSent {
                    thread,
                    client_id: reply_id,
                    input: vec![],
                },
            );
        }
        let online = if let Some(linked) = self.linked.get_mut(&client_id) {
            linked.flushing = false;
            linked.online()
        } else {
            false
        };
        if online {
            self.start_queued_flush(client_id);
        }
    }

    fn start_queued_flush(&mut self, client_id: u64) {
        if self.linked.values().any(|l| l.flushing) {
            return;
        }
        let first = match &self.copy {
            Some(copy) => match copy.queued_sends(None) {
                Ok(rows) => rows.into_iter().next(),
                Err(e) => {
                    tracing::warn!("couldn't read queued sends from the copy: {e:#}");
                    None
                }
            },
            None => None,
        };
        let Some(row) = first else {
            return;
        };
        let reply_id = if let AppCall::Send { client_id, .. } = &row.call {
            client_id.clone().unwrap_or_else(|| row.id.clone())
        } else {
            row.id.clone()
        };
        let Some(linked) = self.linked.get_mut(&client_id) else {
            return;
        };
        if !linked.online() {
            return;
        }
        let Some(cmd) = linked.cmd.clone() else {
            return;
        };
        linked.next_hub_id += 1;
        let hub_id = linked.next_hub_id;
        linked.flushing = true;
        self.handed.insert(row.id.clone());
        linked.pending.insert(
            hub_id,
            Pending::Queued {
                row_id: row.id,
                thread: row.thread,
                client_id: reply_id,
            },
        );
        if cmd
            .send(LinkCmd::Call {
                id: hub_id,
                body: Box::new(row.call),
            })
            .is_err()
        {
            let unsent = linked.pending.remove(&hub_id);
            linked.flushing = false;
            self.no_longer_handed(unsent.as_ref());
        }
    }

    pub(super) fn maybe_flush_linked_resets(&mut self) {
        for linked in self.linked.values_mut() {
            let tx = linked.tx.clone();
            let Some(waits) = linked.waits_mut() else {
                continue;
            };
            waits.retain(|thread, newest| {
                let sent = match self.log.unsynced_span(*thread) {
                    Ok(span) => span.is_none_or(|(oldest, _)| oldest > *newest),
                    Err(e) => {
                        tracing::warn!(%thread, "couldn't read unsent events: {e:#}");
                        true
                    }
                };
                if sent {
                    send_app_msg(&tx, &HubToApp::Reset { thread: *thread });
                }
                !sent
            });
        }
    }

    fn provisional_push_events(
        &self,
        thread: ThreadId,
        events: &[StoredEvent],
    ) -> Option<Vec<StoredEvent>> {
        let mut out = vec![];
        for ev in events {
            match self.unacked_event(thread, ev.seq) {
                Ok(Some(mapped)) => out.push(mapped),
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(%thread, "couldn't number offline events: {e:#}");
                    return None;
                }
            }
        }
        if out.is_empty() { None } else { Some(out) }
    }

    pub(super) fn push_queue(&self, client: &Client, thread: ThreadId) {
        let msg = HubToApp::Queue {
            thread,
            items: self.queued_items_for(thread),
        };
        client.send(&msg);
        for linked in self.linked.values() {
            if !linked.online()
                && !linked.tx.same_channel(&client.tx)
                && linked.subs.lock().unwrap().contains(&thread)
            {
                send_app_msg(&linked.tx, &msg);
            }
        }
    }

    pub(super) fn push_linked(&self, msg: &HubToApp) {
        for linked in self.linked.values() {
            let subscribed = |thread: ThreadId| linked.subs.lock().unwrap().contains(&thread);
            match msg {
                HubToApp::TermOutput { thread, .. } | HubToApp::TermExit { thread, .. } => {
                    if subscribed(*thread) {
                        send_app_msg(&linked.tx, msg);
                    }
                }
                HubToApp::Events { thread, events } if !linked.online() => {
                    if subscribed(*thread)
                        && let Some(events) = self.provisional_push_events(*thread, events)
                    {
                        send_app_msg(
                            &linked.tx,
                            &HubToApp::Events {
                                thread: *thread,
                                events,
                            },
                        );
                    }
                }
                HubToApp::Status { thread, .. } if !linked.online() => {
                    if subscribed(*thread) {
                        send_app_msg(&linked.tx, msg);
                    }
                }
                HubToApp::Delta { delta } if !linked.online() => {
                    if subscribed(delta.thread) {
                        send_app_msg(&linked.tx, msg);
                    }
                }
                HubToApp::Thread { thread } if !linked.online() => {
                    send_app_msg(
                        &linked.tx,
                        &HubToApp::Thread {
                            thread: self.offline_push_thread(thread),
                        },
                    );
                }
                HubToApp::ThreadRemoved { .. } if !linked.online() => {
                    send_app_msg(&linked.tx, msg);
                }
                HubToApp::Snapshot { .. }
                | HubToApp::Thread { .. }
                | HubToApp::Events { .. }
                | HubToApp::Delta { .. }
                | HubToApp::Status { .. }
                | HubToApp::ThreadRemoved { .. }
                | HubToApp::Reply { .. }
                | HubToApp::Settings { .. }
                | HubToApp::Picks { .. }
                | HubToApp::Logins { .. }
                | HubToApp::Accounts { .. }
                | HubToApp::Servers { .. }
                | HubToApp::EnvVars { .. }
                | HubToApp::Choices { .. }
                | HubToApp::Project { .. }
                | HubToApp::ProjectRemoved { .. }
                | HubToApp::ProjectStatus { .. }
                | HubToApp::Machine { .. }
                | HubToApp::Window { .. }
                | HubToApp::Reset { .. }
                | HubToApp::Queue { .. }
                | HubToApp::NotSent { .. }
                | HubToApp::TakenBack { .. }
                | HubToApp::Usage { .. }
                | HubToApp::Sent { .. }
                | HubToApp::AsksAccess { .. }
                | HubToApp::Working { .. }
                | HubToApp::Doing { .. }
                | HubToApp::HubUpdate { .. }
                | HubToApp::Notify { .. }
                | HubToApp::SignedOut
                | HubToApp::ChatgptAuth { .. }
                | HubToApp::GithubAuth { .. }
                | HubToApp::PhoneStatus { .. }
                | HubToApp::PhoneVideo { .. }
                | HubToApp::PhoneFrame { .. }
                | HubToApp::Speech { .. }
                | HubToApp::Dictated(_) => {}
            }
        }
    }
}
