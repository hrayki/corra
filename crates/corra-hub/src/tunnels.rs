use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use corra_proto::MachineId;
use corra_proto::runner::HubMsg;
use tokio::sync::mpsc;

use crate::hub::HubRef;

static TUNNELS: LazyLock<Tunnels> = LazyLock::new(Tunnels::default);

pub fn tunnels() -> &'static Tunnels {
    &TUNNELS
}

#[derive(Default)]
pub struct Tunnels {
    forwards: Mutex<HashMap<(MachineId, u16), MachineId>>,
    pairs: Mutex<HashMap<String, (MachineId, MachineId)>>,
}

impl Tunnels {
    pub fn forward(&self, source: MachineId, port: u16, target: MachineId) {
        self.forwards.lock().unwrap().insert((source, port), target);
    }

    pub fn reset(&self) {
        self.forwards.lock().unwrap().clear();
        self.pairs.lock().unwrap().clear();
    }

    pub fn forget_machine(&self, machine: MachineId) {
        self.forwards
            .lock()
            .unwrap()
            .retain(|(source, _), _| *source != machine);
        self.pairs
            .lock()
            .unwrap()
            .retain(|_, (a, b)| *a != machine && *b != machine);
    }

    fn target(&self, source: MachineId, port: u16) -> Option<MachineId> {
        self.forwards
            .lock()
            .unwrap()
            .get(&(source, port))
            .copied()
            .filter(|target| *target != source)
    }

    fn pair(&self, id: String, a: MachineId, b: MachineId) {
        self.pairs.lock().unwrap().insert(id, (a, b));
    }

    fn other(&self, id: &str, machine: MachineId) -> Option<MachineId> {
        self.pairs.lock().unwrap().get(id).and_then(|(a, b)| {
            if *a == machine {
                Some(*b)
            } else if *b == machine {
                Some(*a)
            } else {
                None
            }
        })
    }

    fn close(&self, id: &str, machine: MachineId) -> Option<MachineId> {
        let mut pairs = self.pairs.lock().unwrap();
        let other = pairs.get(id).and_then(|(a, b)| {
            if *a == machine {
                Some(*b)
            } else if *b == machine {
                Some(*a)
            } else {
                None
            }
        });
        if other.is_some() {
            pairs.remove(id);
        }
        other
    }
}

fn tell(tx: &mpsc::UnboundedSender<HubMsg>, msg: HubMsg) {
    if tx.send(msg).is_err() {
        tracing::debug!("a runner went away before its tunnel message arrived");
    }
}

fn send(hub: &HubRef, machine: MachineId, msg: HubMsg) -> bool {
    match hub.send_runner_pub(machine, msg) {
        Ok(()) => true,
        Err(e) => {
            tracing::debug!(%machine, "couldn't send a tunnel message: {e:#}");
            false
        }
    }
}

pub fn open(
    hub: &HubRef,
    machine: MachineId,
    tx: &mpsc::UnboundedSender<HubMsg>,
    id: String,
    port: u16,
) {
    let target = tunnels()
        .target(machine, port)
        .filter(|target| hub.runner_connected(*target));
    if let Some(target) = target {
        tunnels().pair(id.clone(), machine, target);
        hub.touch_machine(target);
        if !send(
            hub,
            target,
            HubMsg::TunnelOpen {
                id: id.clone(),
                port,
            },
        ) {
            tunnels().close(&id, machine);
            tell(tx, HubMsg::TunnelClose { id });
        }
    } else {
        tell(tx, HubMsg::TunnelClose { id });
    }
}

pub fn data(hub: &HubRef, machine: MachineId, id: String, data: String) {
    if let Some(other) = tunnels().other(&id, machine) {
        hub.touch_machine(machine);
        hub.touch_machine(other);
        if !send(
            hub,
            other,
            HubMsg::TunnelData {
                id: id.clone(),
                data,
            },
        ) {
            tunnels().close(&id, machine);
        }
    }
}

pub fn close(hub: &HubRef, machine: MachineId, id: String) {
    if let Some(other) = tunnels().close(&id, machine)
        && !send(hub, other, HubMsg::TunnelClose { id })
    {
        tracing::debug!("the other end of a closed tunnel was gone");
    }
}
