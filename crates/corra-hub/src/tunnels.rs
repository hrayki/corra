use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use corra_proto::runner::HubMsg;
use corra_proto::{MachineId, ThreadId};
use tokio::sync::mpsc;

use crate::hub::Hub;

static TUNNELS: LazyLock<Tunnels> = LazyLock::new(Tunnels::default);

pub fn tunnels() -> &'static Tunnels {
    &TUNNELS
}

#[derive(Clone, Copy)]
struct Forward {
    target: MachineId,
    thread: ThreadId,
}

#[derive(Clone, Copy)]
struct Pair {
    source: MachineId,
    target: MachineId,
    port: u16,
    thread: ThreadId,
}

#[derive(Default)]
struct State {
    forwards: HashMap<(MachineId, u16), Forward>,
    pairs: HashMap<String, Pair>,
}

#[derive(Default)]
pub struct Tunnels {
    state: Mutex<State>,
}

pub(crate) fn send(hub: &Hub, machine: MachineId, msg: HubMsg) -> bool {
    if hub.runner_behind(machine) {
        return false;
    }
    match hub.send_runner_pub(machine, msg) {
        Ok(()) => true,
        Err(e) => {
            tracing::debug!(%machine, "couldn't send a tunnel message: {e:#}");
            false
        }
    }
}

fn tell(tx: &mpsc::UnboundedSender<HubMsg>, msg: HubMsg) {
    if tx.send(msg).is_err() {
        tracing::debug!("a runner went away before its tunnel message arrived");
    }
}

fn other(pair: Pair, machine: MachineId) -> Option<MachineId> {
    if pair.source == machine {
        Some(pair.target)
    } else if pair.target == machine {
        Some(pair.source)
    } else {
        None
    }
}

impl Tunnels {
    pub fn forward(
        &self,
        source: MachineId,
        port: u16,
        target: MachineId,
        thread: ThreadId,
    ) -> Vec<(String, MachineId, MachineId)> {
        let mut state = self.state.lock().unwrap();
        state
            .forwards
            .insert((source, port), Forward { target, thread });
        let removed: Vec<(String, Pair)> = state
            .pairs
            .iter()
            .filter(|(_, p)| p.source == source && p.port == port)
            .map(|(id, p)| (id.clone(), *p))
            .collect();
        for (id, _) in &removed {
            state.pairs.remove(id);
        }
        removed
            .into_iter()
            .map(|(id, p)| (id, p.source, p.target))
            .collect()
    }

    pub fn release_thread(&self, thread: ThreadId) -> Vec<(String, MachineId, MachineId)> {
        let mut state = self.state.lock().unwrap();
        state.forwards.retain(|_, f| f.thread != thread);
        let removed: Vec<(String, Pair)> = state
            .pairs
            .iter()
            .filter(|(_, p)| p.thread == thread)
            .map(|(id, p)| (id.clone(), *p))
            .collect();
        for (id, _) in &removed {
            state.pairs.remove(id);
        }
        removed
            .into_iter()
            .map(|(id, p)| (id, p.source, p.target))
            .collect()
    }

    pub fn reset(&self) -> Vec<(String, MachineId, MachineId)> {
        let state = std::mem::take(&mut *self.state.lock().unwrap());
        state
            .pairs
            .into_iter()
            .map(|(id, p)| (id, p.source, p.target))
            .collect()
    }

    pub fn forget_machine(&self, machine: MachineId) -> Vec<(String, MachineId, MachineId)> {
        let mut state = self.state.lock().unwrap();
        state
            .forwards
            .retain(|(source, _), f| *source != machine && f.target != machine);
        let removed: Vec<(String, Pair)> = state
            .pairs
            .iter()
            .filter(|(_, p)| p.source == machine || p.target == machine)
            .map(|(id, p)| (id.clone(), *p))
            .collect();
        for (id, _) in &removed {
            state.pairs.remove(id);
        }
        removed
            .into_iter()
            .map(|(id, p)| (id, p.source, p.target))
            .collect()
    }
}

pub fn open(
    hub: &Hub,
    machine: MachineId,
    tx: &mpsc::UnboundedSender<HubMsg>,
    id: String,
    port: u16,
) {
    let target = {
        let mut state = tunnels().state.lock().unwrap();
        let Some(forward) = state.forwards.get(&(machine, port)).copied() else {
            drop(state);
            tell(tx, HubMsg::TunnelClose { id });
            return;
        };
        if !hub.runner_connected(forward.target) || hub.runner_behind(forward.target) {
            drop(state);
            tell(tx, HubMsg::TunnelClose { id });
            return;
        }
        state.pairs.insert(
            id.clone(),
            Pair {
                source: machine,
                target: forward.target,
                port,
                thread: forward.thread,
            },
        );
        forward.target
    };
    hub.touch_machine(target);
    if !send(
        hub,
        target,
        HubMsg::TunnelOpen {
            id: id.clone(),
            port,
        },
    ) {
        let removed = tunnels().state.lock().unwrap().pairs.remove(&id);
        if removed.is_some() {
            tell(tx, HubMsg::TunnelClose { id });
        }
    }
}

pub fn data(
    hub: &Hub,
    machine: MachineId,
    tx: &mpsc::UnboundedSender<HubMsg>,
    id: String,
    data: String,
) {
    let Some(pair) = tunnels().state.lock().unwrap().pairs.get(&id).copied() else {
        tell(tx, HubMsg::TunnelClose { id });
        return;
    };
    let Some(target) = other(pair, machine) else {
        tell(tx, HubMsg::TunnelClose { id });
        return;
    };
    hub.touch_machine(pair.target);
    let took = HubMsg::TunnelTook {
        id: id.clone(),
        bytes: decoded_len(&data),
    };
    if !send(
        hub,
        target,
        HubMsg::TunnelData {
            id: id.clone(),
            data,
        },
    ) {
        tunnels().state.lock().unwrap().pairs.remove(&id);
        tell(tx, HubMsg::TunnelClose { id });
    } else if !hub.runner_hears(target, &took) {
        send(hub, machine, took);
    }
}

fn decoded_len(base64: &str) -> u64 {
    let padding = base64.len() - base64.trim_end_matches('=').len();
    (base64.len() / 4 * 3).saturating_sub(padding) as u64
}

pub fn took(hub: &Hub, machine: MachineId, id: String, bytes: u64) {
    let pair = tunnels().state.lock().unwrap().pairs.get(&id).copied();
    if let Some(sender) = pair.and_then(|pair| other(pair, machine)) {
        send(hub, sender, HubMsg::TunnelTook { id, bytes });
    }
}

pub fn close(hub: &Hub, machine: MachineId, id: String) {
    let removed = {
        let mut state = tunnels().state.lock().unwrap();
        match state.pairs.get(&id).copied() {
            Some(pair) if other(pair, machine).is_some() => state.pairs.remove(&id),
            _ => None,
        }
    };
    if let Some(pair) = removed
        && let Some(target) = other(pair, machine)
    {
        send(hub, target, HubMsg::TunnelClose { id });
    }
}
