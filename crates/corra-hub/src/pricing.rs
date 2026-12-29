use corra_proto::MachineInfo;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source {
    pub url: &'static str,
    pub date: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    pub usd: f64,
    pub unit: &'static str,
    pub source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Factor {
    pub factor: f64,
    pub source: Source,
}

const MODAL_PRICE: Source = Source {
    url: "https://modal.com/pricing",
    date: "2026-12-29",
};
pub const MODAL_CPU: Rate = Rate {
    usd: 0.00003942,
    unit: "physical-core-second",
    source: MODAL_PRICE,
};
pub const MODAL_MEMORY: Rate = Rate {
    usd: 0.00000667,
    unit: "gib-second",
    source: MODAL_PRICE,
};

const SPRITES_PRICE: Source = Source {
    url: "https://fly.io/pricing/",
    date: "2026-12-29",
};
pub const SPRITES_CPU: Rate = Rate {
    usd: 0.0385,
    unit: "cpu-hour",
    source: SPRITES_PRICE,
};
pub const SPRITES_MEMORY: Rate = Rate {
    usd: 0.021875,
    unit: "gb-hour",
    source: SPRITES_PRICE,
};
pub const SPRITES_HOT_STORAGE: Rate = Rate {
    usd: 0.000683,
    unit: "gb-hour",
    source: SPRITES_PRICE,
};
pub const SPRITES_COLD_STORAGE: Rate = Rate {
    usd: 0.000027,
    unit: "gb-hour",
    source: SPRITES_PRICE,
};
pub const SPRITES_DISK_GB: f64 = 100.0;

const DAYTONA_PRICE: Source = Source {
    url: "https://www.daytona.com/pricing",
    date: "2026-12-29",
};
pub const DAYTONA_CPU: Rate = Rate {
    usd: 0.0706,
    unit: "core-hour",
    source: DAYTONA_PRICE,
};
pub const DAYTONA_MEMORY: Rate = Rate {
    usd: 0.0113,
    unit: "gib-hour",
    source: DAYTONA_PRICE,
};

pub const DAYTONA_STORAGE: Rate = Rate {
    usd: 0.000108,
    unit: "gib-hour",
    source: DAYTONA_PRICE,
};

const E2B_PRICE: Source = Source {
    url: "https://e2b.dev/pricing",
    date: "2026-12-29",
};
pub const E2B_CPU: Rate = Rate {
    usd: 0.000014,
    unit: "vcpu-second",
    source: E2B_PRICE,
};
pub const E2B_MEMORY: Rate = Rate {
    usd: 0.0000045,
    unit: "gib-second",
    source: E2B_PRICE,
};

const AGENT37_PRICE: Source = Source {
    url: "https://www.agent37.com/pricing",
    date: "2026-12-29",
};
pub const AGENT37_CPU: Rate = Rate {
    usd: 0.80,
    unit: "vcpu-730-hour-month",
    source: AGENT37_PRICE,
};
pub const AGENT37_MEMORY: Rate = Rate {
    usd: 0.70,
    unit: "gb-730-hour-month",
    source: AGENT37_PRICE,
};
pub const AGENT37_DISK: Rate = Rate {
    usd: 0.08,
    unit: "gb-730-hour-month",
    source: AGENT37_PRICE,
};
pub const AGENT37_VM_COMPUTE: Factor = Factor {
    factor: 2.5,
    source: AGENT37_PRICE,
};
pub const AGENT37_PERFORMANCE_COMPUTE: Factor = Factor {
    factor: 4.0,
    source: AGENT37_PRICE,
};
pub const AGENT37_MINUTES_PER_MONTH: f64 = 730.0 * 60.0;

const SAIL_PRICE: Source = Source {
    url: "https://docs.sailresearch.com/sailboxes-pricing",
    date: "2026-12-29",
};
pub const SAIL_CPU: Rate = Rate {
    usd: 0.015,
    unit: "vcpu-hour",
    source: SAIL_PRICE,
};
pub const SAIL_MEMORY: Rate = Rate {
    usd: 0.008,
    unit: "gib-hour",
    source: SAIL_PRICE,
};
pub const SAIL_DISK: Rate = Rate {
    usd: 0.0007,
    unit: "gib-hour",
    source: SAIL_PRICE,
};

fn seconds(ms: i64) -> f64 {
    ms.max(0) as f64 / 1000.0
}

fn hours(ms: i64) -> f64 {
    ms.max(0) as f64 / 3_600_000.0
}

fn minutes(ms: i64) -> f64 {
    ms.max(0) as f64 / 60_000.0
}

fn parse_size(s: &str) -> (f64, f64) {
    s.split_once('x')
        .and_then(|(c, m)| {
            let cpu = c.trim().parse().ok()?;
            let memory = m
                .trim()
                .trim_end_matches("gb")
                .trim_end_matches("GB")
                .parse()
                .ok()?;
            (cpu > 0.0 && memory > 0.0).then_some((cpu, memory))
        })
        .unwrap_or((4.0, 8.0))
}

pub fn shape(provider: &str, size: &str, info: Option<&MachineInfo>) -> String {
    let usual = match provider {
        "sprites" => "8x8",
        "e2b" => "2x0.5",
        _ => return size.to_string(),
    };
    match info.filter(|i| i.cpus > 0 && i.memory_mb > 0) {
        Some(i) => {
            let memory_gb = (i.memory_mb as f64 / 512.0).round().max(1.0) / 2.0;
            format!("{}x{memory_gb}", i.cpus)
        }
        None => usual.to_string(),
    }
}

pub fn bills_use(provider: &str) -> bool {
    matches!(provider, "modal" | "sprites" | "daytona" | "sail")
}

pub fn bills_stored(provider: &str) -> bool {
    matches!(provider, "sprites" | "daytona")
}

pub fn stored_gb(info: Option<&MachineInfo>) -> Option<f64> {
    let used = info?.disk_used_mb;
    (used > 0).then(|| used as f64 / 1024.0)
}

pub fn daytona_cores(cpu: f64) -> f64 {
    (cpu.max(1.0) / 2.0).max(0.5)
}

pub fn label(provider: &str) -> Option<&'static str> {
    match provider {
        "modal" => Some("Modal"),
        "sprites" => Some("Sprites"),
        "daytona" => Some("Daytona"),
        "e2b" => Some("E2B"),
        "agent37" => Some("Agent37"),
        "sail" => Some("Sail"),
        _ => None,
    }
}

pub fn source(provider: &str) -> Option<Source> {
    match provider {
        "modal" => Some(MODAL_PRICE),
        "sprites" => Some(SPRITES_PRICE),
        "daytona" => Some(DAYTONA_PRICE),
        "e2b" => Some(E2B_PRICE),
        "agent37" => Some(AGENT37_PRICE),
        "sail" => Some(SAIL_PRICE),
        _ => None,
    }
}

pub fn agent37_disk_gb(kind: Option<&str>, memory_gb: u32, disk_gb: Option<u32>) -> f64 {
    if kind != Some("android")
        && let Some(disk) = disk_gb
    {
        return f64::from(disk);
    }
    match kind {
        Some("android") => 20.0,
        Some("container") => match memory_gb {
            0..=4 => 12.0,
            5..=8 => 20.0,
            _ => 40.0,
        },
        _ => 40.0,
    }
}

pub fn machine_cost(
    provider: &str,
    kind: Option<&str>,
    size: &str,
    disk_gb: Option<u32>,
    stored_gb: Option<f64>,
    asleep: bool,
    duration_ms: i64,
) -> Option<f64> {
    let (cpu, memory) = parse_size(size);
    match provider {
        "modal" => Some(if asleep {
            0.0
        } else {
            seconds(duration_ms) * (cpu * MODAL_CPU.usd + memory * MODAL_MEMORY.usd)
        }),
        "sprites" => {
            let stored = stored_gb.unwrap_or(SPRITES_DISK_GB);
            let awake = cpu * SPRITES_CPU.usd
                + memory * SPRITES_MEMORY.usd
                + stored * SPRITES_HOT_STORAGE.usd;
            let compute = if asleep { 0.0 } else { awake };
            Some(hours(duration_ms) * (compute + stored * SPRITES_COLD_STORAGE.usd))
        }
        "daytona" => {
            let stored = stored_gb.unwrap_or(0.0);
            let awake = daytona_cores(cpu) * DAYTONA_CPU.usd + memory * DAYTONA_MEMORY.usd;
            let compute = if asleep { 0.0 } else { awake };
            Some(hours(duration_ms) * (compute + stored * DAYTONA_STORAGE.usd))
        }
        "e2b" => Some(if asleep {
            0.0
        } else {
            seconds(duration_ms) * (cpu * E2B_CPU.usd + memory * E2B_MEMORY.usd)
        }),
        "sail" => {
            let disk = f64::from(disk_gb.unwrap_or(crate::providers::sail::DEFAULT_DISK_GB));
            Some(if asleep {
                0.0
            } else {
                hours(duration_ms)
                    * (cpu * SAIL_CPU.usd + memory * SAIL_MEMORY.usd + disk * SAIL_DISK.usd)
            })
        }
        "agent37" => {
            let memory_u32 = memory as u32;
            let compute = cpu * AGENT37_CPU.usd + memory * AGENT37_MEMORY.usd;
            let compute = match kind {
                Some("performance") => compute * AGENT37_PERFORMANCE_COMPUTE.factor,
                Some("vm" | "android") => compute * AGENT37_VM_COMPUTE.factor,
                _ => compute,
            };
            let disk = agent37_disk_gb(kind, memory_u32, disk_gb) * AGENT37_DISK.usd;
            let months = minutes(duration_ms) / AGENT37_MINUTES_PER_MONTH;
            Some(if asleep {
                disk * months
            } else {
                (compute + disk) * months
            })
        }
        _ => None,
    }
}
