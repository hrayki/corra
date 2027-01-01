mod limit;
pub mod packs;
pub mod private;
mod strain;
mod transfers;

use std::path::Path;

pub use limit::UNIT;
pub use strain::Strain;
pub use transfers::{Load, Priority, Rank, Slot, Transfers, Tried, bucket_timed_out};

const FALLBACK_MEMORY: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Host {
    pub cores: usize,
    pub memory: u64,
}

impl Host {
    pub fn read() -> Host {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let total = meminfo("MemTotal:");
        let limited = cgroup_limit();
        let memory = match (total, limited) {
            (Some(t), Some(l)) => t.min(l),
            (t, l) => t.or(l).unwrap_or(FALLBACK_MEMORY),
        };
        Host { cores, memory }
    }

    pub fn budget(&self) -> u64 {
        (self.memory / 32).clamp(8 << 20, 512 << 20)
    }

    pub fn most_at_once(&self) -> usize {
        ((self.budget() / UNIT) as usize).clamp(4, 256)
    }

    pub fn most_behind(&self) -> u64 {
        self.budget() / 4
    }

    pub fn readers(&self) -> usize {
        (self.cores * 2 + 2).clamp(4, 16)
    }

    pub fn page_cache(&self) -> u64 {
        (self.memory / 64 / (self.readers() as u64 + 1)).clamp(2 << 20, 64 << 20)
    }

    pub fn jobs(&self, job_bytes: u64) -> usize {
        ((self.memory / 4 / job_bytes.max(1)) as usize).clamp(1, self.cores.max(1))
    }

    pub fn decode_threads(&self, decode_bytes: u64) -> usize {
        (self.cores / self.jobs(decode_bytes)).clamp(1, 4)
    }
}

pub(crate) fn meminfo(key: &str) -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb: u64 = text
        .lines()
        .find_map(|l| l.strip_prefix(key))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some(kb << 10)
}

pub(crate) fn cgroup_dir() -> Option<std::path::PathBuf> {
    let own = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let rel = own.lines().find_map(|l| l.strip_prefix("0::"))?;
    Some(Path::new("/sys/fs/cgroup").join(rel.trim_start_matches('/')))
}

pub(crate) fn read_number(path: &Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn cgroup_limit() -> Option<u64> {
    if let Some(mut dir) = cgroup_dir() {
        let mut least: Option<u64> = None;
        loop {
            if let Some(max) = read_number(&dir.join("memory.max")) {
                least = Some(least.map_or(max, |l| l.min(max)));
            }
            if dir == Path::new("/sys/fs/cgroup") || !dir.pop() {
                break;
            }
        }
        if least.is_some() {
            return least;
        }
    }
    read_number(Path::new("/sys/fs/cgroup/memory/memory.limit_in_bytes")).filter(|&n| n < 1 << 60)
}
