use corra_proto::{AgentKind, MachineId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    AgentLogin,
    Cloud,
    HubService,
    Internal,
}

impl Kind {
    pub fn set_in_settings(self) -> bool {
        match self {
            Kind::AgentLogin | Kind::Cloud | Kind::HubService => true,
            Kind::Internal => false,
        }
    }
}

pub const EXA: &str = "exa.api_key";
pub const GITHUB_SIGN_IN: &str = "github.oauth";
pub const CHATGPT_SIGN_IN: &str = "codex.chatgpt";
pub const GROK_SIGN_IN: &str = "grok.plan";
pub const CODEX_ACCESS_TOKEN: &str = "codex.access_token";
pub const VAPID: &str = "push.vapid";
pub const KEY_CHECK: &str = "key-check";
const MACHINE_TOKEN: &str = "machine_token.";
const ENV_VALUE: &str = "env.";
const ACCOUNT: &str = "account.";
const MCP: &str = "mcp.";

const HUB_SERVICES: &[&str] = &[EXA];
const INTERNAL: &[&str] = &[
    GITHUB_SIGN_IN,
    CHATGPT_SIGN_IN,
    GROK_SIGN_IN,
    VAPID,
    KEY_CHECK,
];
const INTERNAL_FAMILIES: &[&str] = &[MACHINE_TOKEN, ENV_VALUE, ACCOUNT, MCP];

pub fn machine_token(machine: MachineId) -> String {
    format!("{MACHINE_TOKEN}{machine}")
}

pub fn env_value(key: &str) -> String {
    format!("{ENV_VALUE}{key}")
}

pub fn account(id: &str) -> String {
    format!("{ACCOUNT}{id}")
}

pub fn mcp(key: uuid::Uuid, part: McpPart) -> String {
    let part = match part {
        McpPart::Headers => "headers",
        McpPart::Login => "login",
        McpPart::Client => "client",
        McpPart::Pending => "pending",
        McpPart::Query => "query",
    };
    format!("{MCP}{key}.{part}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpPart {
    Headers,
    Login,
    Client,
    Pending,
    Query,
}

impl McpPart {
    pub const ALL: [McpPart; 5] = [
        McpPart::Headers,
        McpPart::Login,
        McpPart::Client,
        McpPart::Pending,
        McpPart::Query,
    ];
}

pub fn kind_of(name: &str, cloud_keys: &[&str]) -> Option<Kind> {
    if INTERNAL.contains(&name) || INTERNAL_FAMILIES.iter().any(|f| name.starts_with(f)) {
        Some(Kind::Internal)
    } else if agents_signing_in_with(name).next().is_some() {
        Some(Kind::AgentLogin)
    } else if cloud_keys.contains(&name) {
        Some(Kind::Cloud)
    } else if HUB_SERVICES.contains(&name) {
        Some(Kind::HubService)
    } else {
        None
    }
}

pub fn agents_signing_in_with(name: &str) -> impl Iterator<Item = AgentKind> + '_ {
    AgentKind::ALL.into_iter().filter(move |a| {
        a.logins()
            .iter()
            .flat_map(|group| group.iter())
            .any(|k| k.key == name)
    })
}
