use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use corra_proto::{MachineId, now_ms};

use super::Hub;

const KEPT_FOR_MS: i64 = 60 * 60 * 1000;
const MOST: usize = 200;

#[derive(Default)]
struct Log {
    connected: Option<i64>,
    drops: VecDeque<i64>,
    error: Option<(i64, String)>,
}

#[derive(Default)]
pub struct MachineLogs(Mutex<HashMap<MachineId, Log>>);

pub struct Recent {
    pub connected: Option<i64>,
    pub drops: usize,
    pub last_drop: Option<i64>,
    pub error: Option<(i64, String)>,
}

impl Hub {
    pub fn machine_failed(&self, machine: MachineId, error: String) {
        self.machine_log.failed(machine, error);
    }

    pub fn machine_health(&self, machine: MachineId) -> Recent {
        self.machine_log.recent(machine)
    }
}

impl MachineLogs {
    pub fn connected(&self, machine: MachineId) {
        self.0.lock().unwrap().entry(machine).or_default().connected = Some(now_ms());
    }

    pub fn dropped(&self, machine: MachineId, error: Option<String>) {
        let now = now_ms();
        let mut logs = self.0.lock().unwrap();
        let log = logs.entry(machine).or_default();
        log.connected = None;
        log.drops.push_back(now);
        while log.drops.len() > MOST || log.drops.front().is_some_and(|&at| now - at > KEPT_FOR_MS)
        {
            log.drops.pop_front();
        }
        if let Some(e) = error {
            log.error = Some((now, e));
        }
    }

    pub fn failed(&self, machine: MachineId, error: String) {
        self.0.lock().unwrap().entry(machine).or_default().error = Some((now_ms(), error));
    }

    pub fn recent(&self, machine: MachineId) -> Recent {
        let now = now_ms();
        let logs = self.0.lock().unwrap();
        let Some(log) = logs.get(&machine) else {
            return Recent {
                connected: None,
                drops: 0,
                last_drop: None,
                error: None,
            };
        };
        let drops: Vec<i64> = log
            .drops
            .iter()
            .copied()
            .filter(|&at| now - at <= KEPT_FOR_MS)
            .collect();
        Recent {
            connected: log.connected,
            drops: drops.len(),
            last_drop: drops.last().copied(),
            error: log.error.clone(),
        }
    }
}
