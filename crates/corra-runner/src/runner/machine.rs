use std::time::Duration;

use corra_proto::*;

use crate::{agents, files};

const VERSION_WAIT: Duration = Duration::from_secs(5);

pub(super) fn machine_info_with_cache(
    cached: Option<Vec<AgentAvailability>>,
    runner_build: Option<String>,
) -> MachineInfo {
    let hostname = std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let os = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|s| {
            s.lines().find_map(|l| {
                l.strip_prefix("PRETTY_NAME=")
                    .map(|v| v.trim_matches('"').to_string())
            })
        })
        .unwrap_or_else(|| std::env::consts::OS.to_string());
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1);
    MachineInfo {
        hostname,
        os,
        cpus,
        memory_mb: memory_limit_mb(),
        runner_version: env!("CARGO_PKG_VERSION").to_string(),
        runner_build,
        runner_api: Some(RUNNER_API),
        home: files::home().to_string_lossy().to_string(),
        agents: detect_agents(cached.as_deref()),
        disk_used_mb: disk_used_mb(),
    }
}

fn detect_agents(cached: Option<&[AgentAvailability]>) -> Vec<AgentAvailability> {
    let pick = |kind: AgentKind, bin: Option<std::path::PathBuf>| {
        let known = cached
            .into_iter()
            .flatten()
            .find(|a| a.kind == kind)
            .cloned();
        if known.as_ref().is_some_and(|a| a.version.is_some()) {
            return known;
        }
        match bin.and_then(|b| agents::updates::installed_version(&b, VERSION_WAIT)) {
            Some(v) => Some(AgentAvailability {
                kind,
                version: Some(v),
                update: None,
                latest: None,
                harness: None,
            }),
            None => known,
        }
    };
    AgentKind::ALL
        .into_iter()
        .filter_map(|kind| {
            let harness = HarnessInfo::of(kind);
            let found = pick(kind, agents::harness(kind).installed()).or_else(|| {
                harness.installs_itself.then_some(AgentAvailability {
                    kind,
                    version: None,
                    update: None,
                    latest: None,
                    harness: None,
                })
            });
            found.map(|a| AgentAvailability {
                harness: Some(harness),
                ..a
            })
        })
        .collect()
}

pub(super) fn disk_used_mb() -> u64 {
    let Ok(path) = std::ffi::CString::new("/") else {
        return 0;
    };
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut st) } != 0 {
        return 0;
    }
    ((st.f_blocks - st.f_bfree) as u64 * st.f_frsize as u64) / (1 << 20)
}

pub(super) fn memory_limit_mb() -> u64 {
    let cg = std::fs::read_to_string("/sys/fs/cgroup/memory.max")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok());
    let total = std::fs::read_to_string("/proc/meminfo").ok().and_then(|s| {
        s.lines()
            .find_map(|l| l.strip_prefix("MemTotal:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .map(|kb| kb * 1024)
    });
    match (cg, total) {
        (Some(c), Some(t)) => c.min(t) / (1 << 20),
        (Some(c), None) => c / (1 << 20),
        (None, Some(t)) => t / (1 << 20),
        (None, None) => 0,
    }
}
