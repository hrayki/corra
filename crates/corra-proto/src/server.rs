use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

use crate::{MachineId, ThreadId};

pub const SERVER_PROVIDER: &str = "server";

pub type ServerId = uuid::Uuid;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ServerFacts {
    pub os: String,
    pub cpus: u32,
    pub memory_mb: u64,
    pub disk_mb: u64,
    pub disk_free_mb: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Rented {
    pub from: String,
    pub label: String,
    pub region: String,
    pub plan: String,
    pub monthly: f64,
    pub hourly: f64,
    pub currency: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct AgentRental {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub thread: Option<ThreadId>,
    pub ends_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Server {
    pub id: ServerId,
    pub name: String,
    pub connected: bool,
    pub joined: bool,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub facts: Option<ServerFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub rented: Option<Rented>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub by_agent: Option<AgentRental>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
    pub leaving: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ServerPlan {
    pub id: String,
    pub name: String,
    pub cpus: u32,
    pub memory_gb: f64,
    pub disk_gb: u32,
    pub monthly: f64,
    pub hourly: f64,
    pub currency: String,
    pub shared: bool,
    pub regions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ServerRegion {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ServerOffers {
    pub regions: Vec<ServerRegion>,
    pub plans: Vec<ServerPlan>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ServerLine {
    pub line: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub expires_in: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseSystem {
    pub key: String,
    pub script: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum ServerWork {
    Prepare {
        base: BaseSystem,
    },
    Make {
        machine: MachineId,
        hostname: String,
        base: BaseSystem,
    },
    Start {
        machine: MachineId,
        env: Vec<(String, String)>,
    },
    Pause {
        machine: MachineId,
    },
    Delete {
        machine: MachineId,
    },
    State {
        machine: MachineId,
    },
    Leave,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum HubToServer {
    Welcome {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runner: Option<String>,
    },
    Work {
        id: u64,
        #[serde(flatten)]
        work: ServerWork,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ServerToHub {
    Hello {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        build: Option<String>,
        facts: ServerFacts,
    },
    Facts {
        facts: ServerFacts,
    },
    Stage {
        machine: MachineId,
        text: String,
    },
    Done {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        out: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        err: Option<String>,
    },
}

pub const MACHINE_UNKNOWN: &str = "gone";
