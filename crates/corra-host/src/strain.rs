use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::{Host, cgroup_dir, meminfo, read_number};

const EVERY: Duration = Duration::from_millis(100);
const LAGGING: Duration = Duration::from_millis(50);
const LOW_MEMORY_PERMILLE: u64 = 100;

#[derive(Clone, Default)]
pub struct Strain {
    signals: Arc<Signals>,
}

#[derive(Default)]
struct Signals {
    lag_us: AtomicU64,
    free_permille: AtomicU64,
    watched: std::sync::atomic::AtomicBool,
}

impl Strain {
    pub fn watch(host: Host) -> Strain {
        let strain = Strain::default();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return strain;
        };
        strain.signals.free_permille.store(1000, Ordering::Relaxed);
        strain.signals.watched.store(true, Ordering::Relaxed);
        let weak = Arc::downgrade(&strain.signals);
        runtime.spawn(async move {
            let mut tick = tokio::time::interval(EVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut lag = 0.0_f64;
            let mut since_memory = Duration::MAX;
            loop {
                let expected = tick.tick().await;
                let Some(signals) = weak.upgrade() else {
                    return;
                };
                let late = tokio::time::Instant::now().saturating_duration_since(expected);
                lag = 0.8 * lag + 0.2 * late.as_micros() as f64;
                signals.lag_us.store(lag as u64, Ordering::Relaxed);
                since_memory = since_memory.saturating_add(EVERY);
                if since_memory >= Duration::from_secs(1) {
                    since_memory = Duration::ZERO;
                    let free = free_memory().map_or(1000, |f| f * 1000 / host.memory.max(1));
                    signals.free_permille.store(free, Ordering::Relaxed);
                }
            }
        });
        strain
    }

    pub fn strained(&self) -> bool {
        let s = &self.signals;
        if !s.watched.load(Ordering::Relaxed) {
            return false;
        }
        s.lag_us.load(Ordering::Relaxed) > LAGGING.as_micros() as u64
            || s.free_permille.load(Ordering::Relaxed) < LOW_MEMORY_PERMILLE
    }
}

fn free_memory() -> Option<u64> {
    let available = meminfo("MemAvailable:");
    let in_cgroup = cgroup_dir().and_then(|dir| {
        let max = read_number(&dir.join("memory.max"))?;
        let stat = std::fs::read_to_string(dir.join("memory.stat")).ok()?;
        let anon: u64 = stat
            .lines()
            .find_map(|l| l.strip_prefix("anon "))?
            .trim()
            .parse()
            .ok()?;
        Some(max.saturating_sub(anon))
    });
    match (available, in_cgroup) {
        (Some(a), Some(c)) => Some(a.min(c)),
        (a, c) => a.or(c),
    }
}
