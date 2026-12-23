use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

use crate::MachineId;

pub const ACCESS_REQUEST: &str = "access.request";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum AccessThing {
    Env {
        key: String,
        label: String,
        var: String,
    },
    Repo {
        repo: String,
        push: bool,
    },
    Computer {
        machine: MachineId,
        name: String,
    },
}

impl AccessThing {
    pub fn named(&self) -> &str {
        match self {
            AccessThing::Env { label, .. } => label,
            AccessThing::Repo { repo, .. } => repo,
            AccessThing::Computer { name, .. } => name,
        }
    }

    pub fn id(&self) -> String {
        match self {
            AccessThing::Env { key, .. } => format!("env:{key}"),
            AccessThing::Repo { repo, .. } => format!("repo:{}", repo.to_lowercase()),
            AccessThing::Computer { machine, .. } => format!("computer:{machine}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct AccessAsk {
    pub project: String,
    pub things: Vec<AccessThing>,
    pub why: String,
    pub hours: u32,
    pub always: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct AccessCard {
    pub request: String,
    pub ask: AccessAsk,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub until: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum AccessEnd {
    Time,
    User,
    Thread,
    Removed,
    Changed,
    Extended,
    Fork,
    Restored,
    Refused,
}

pub(crate) fn known_end<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<AccessEnd>, D::Error> {
    let why = Option::<serde_json::Value>::deserialize(d)?;
    Ok(why.and_then(|w| serde_json::from_value(w).ok()))
}
