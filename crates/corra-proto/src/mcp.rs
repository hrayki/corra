use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
#[cfg(feature = "ts")]
use ts_rs::TS;

use crate::images::ImageRef;
use crate::{Event, ItemBody, ToolOutput, ToolStatus, mcp_tool_name};

pub const MCP_SERVERS: u32 = 18;
pub const MCP_QUESTION: &str = "mcp.question";
pub const PAGE_TYPE: &str = "text/html;profile=mcp-app";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct McpServer {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub instance: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<McpDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<McpDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_templates: Vec<McpDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompts: Vec<McpDef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub unavailable: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct McpDef {
    pub name: String,
    #[serde(flatten)]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub rest: Map<String, Value>,
}

impl McpDef {
    pub fn get(&self, key: &str) -> &Value {
        self.rest.get(key).unwrap_or(&Value::Null)
    }

    pub fn page(&self) -> Option<&str> {
        let meta = self.get("_meta");
        meta["ui"]["resourceUri"]
            .as_str()
            .or_else(|| meta["ui/resourceUri"].as_str())
            .filter(|uri| uri.starts_with("ui://"))
    }

    fn visible_to(&self, who: &str) -> bool {
        self.get("_meta")["ui"]["visibility"]
            .as_array()
            .is_none_or(|all| all.iter().any(|v| v == who))
    }

    pub fn for_agents(&self) -> bool {
        self.visible_to("model")
    }

    pub fn for_pages(&self) -> bool {
        self.visible_to("app")
    }
}

impl McpServer {
    pub fn shown_as(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.name)
    }
}

pub fn in_order(mut servers: Vec<McpServer>) -> Vec<McpServer> {
    for s in &mut servers {
        for list in [
            &mut s.tools,
            &mut s.resources,
            &mut s.resource_templates,
            &mut s.prompts,
        ] {
            list.sort_by(|a, b| a.name.cmp(&b.name));
        }
    }
    servers.sort_by(|a, b| a.name.cmp(&b.name));
    servers
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct PageAnswer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub error: Option<McpError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct McpError {
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub data: Option<Value>,
}

impl McpError {
    pub const FAILED: i64 = -32603;
    pub const UNKNOWN: i64 = -32601;
    pub const REFUSED: i64 = -32000;

    pub fn new(code: i64, message: impl Into<String>) -> McpError {
        McpError {
            code,
            message: message.into(),
            data: None,
        }
    }
}

impl std::fmt::Display for McpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for McpError {}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Progress {
    pub progress: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub total: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct McpReach {
    #[serde(default)]
    pub prompts: bool,
    #[serde(default)]
    pub structured: bool,
    #[serde(default)]
    pub keeps_long_answers: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(tag = "type", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum ToolPart {
    Sound {
        file: Box<ImageRef>,
    },
    File {
        uri: String,
        file: Box<ImageRef>,
    },
    Link {
        uri: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        media_type: Option<String>,
    },
    Structured {
        value: Value,
    },
}

impl ToolPart {
    pub fn file(&self) -> Option<&ImageRef> {
        match self {
            ToolPart::Sound { file } | ToolPart::File { file, .. } => Some(file),
            ToolPart::Link { .. } | ToolPart::Structured { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct AppPage {
    pub server: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub instance: Option<uuid::Uuid>,
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub title: Option<String>,
    pub uri: String,
    pub html: ImageRef,
    #[serde(default, skip_serializing_if = "PageRules::is_default")]
    pub rules: PageRules,
    pub input: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub result: Option<ImageRef>,
    pub status: ToolStatus,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct PageRules {
    #[serde(default)]
    pub connect: Vec<String>,
    #[serde(default)]
    pub resources: Vec<String>,
    #[serde(default)]
    pub frames: Vec<String>,
    #[serde(default)]
    pub base: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub border: Option<bool>,
}

impl PageRules {
    fn is_default(&self) -> bool {
        *self == PageRules::default()
    }

    pub fn of(ui: &Value) -> PageRules {
        let origins = |key: &str| {
            let all = ui["csp"][key].as_array().into_iter().flatten();
            all.filter_map(|o| o.as_str().filter(|o| is_origin(o)))
                .map(String::from)
                .collect()
        };
        let asked = ui["permissions"].as_object();
        PageRules {
            connect: origins("connectDomains"),
            resources: origins("resourceDomains"),
            frames: origins("frameDomains"),
            base: origins("baseUriDomains"),
            permissions: asked
                .into_iter()
                .flatten()
                .filter(|(_, v)| v.is_object())
                .map(|(k, _)| k.clone())
                .collect(),
            domain: ui["domain"].as_str().map(String::from),
            border: ui["prefersBorder"].as_bool(),
        }
    }
}

fn is_origin(said: &str) -> bool {
    let Some((scheme, host)) = said.split_once("://") else {
        return false;
    };
    let host = host.strip_prefix("*.").unwrap_or(host);
    matches!(scheme, "https" | "wss" | "http" | "ws")
        && !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
}

impl Event {
    pub(crate) fn without_pages(&mut self) {
        let (Event::ItemStarted { item, .. } | Event::ItemCompleted { item, .. }) = self else {
            return;
        };
        if let ItemBody::App { page } = &mut item.body {
            item.body = ItemBody::ToolCall {
                name: mcp_tool_name(&page.server, &page.tool),
                input: page.input.take(),
                output: page.result.as_ref().map(|_| ToolOutput {
                    text: String::new(),
                    is_error: page.status == ToolStatus::Failed,
                    images: vec![],
                    parts: vec![],
                    deferred: None,
                }),
                status: page.status,
                subagent: None,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn server(v: Value) -> McpServer {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_definition_passes_through_whole_and_says_who_may_use_it() {
        let given = json!({
            "name": "desk",
            "tools": [
                { "name": "refresh", "inputSchema": { "type": "object" },
                  "_meta": { "ui": { "resourceUri": "ui://desk/board", "visibility": ["app"] } } },
                { "name": "board", "title": "Board", "icons": [{ "src": "https://desk.example/i.png" }],
                  "annotations": { "readOnlyHint": true }, "inputSchema": { "type": "object" },
                  "_meta": { "ui/resourceUri": "ui://desk/board" } },
            ],
        });
        let s = server(given.clone());
        assert_eq!(serde_json::to_value(&s).unwrap(), given);
        let [refresh, board] = &s.tools[..] else {
            panic!("{s:?}");
        };
        assert!(!refresh.for_agents() && refresh.for_pages());
        assert!(board.for_agents() && board.for_pages());
        assert_eq!(board.page(), Some("ui://desk/board"));
    }

    #[test]
    fn a_page_gets_only_origins_and_nothing_that_could_end_its_policy_early() {
        let rules = PageRules::of(&json!({
            "csp": {
                "connectDomains": ["https://api.desk.example", "*", "https://a.example; script-src *", 4],
                "resourceDomains": ["https://*.desk.example", "data:"],
            },
            "permissions": { "camera": {}, "microphone": false },
        }));
        assert_eq!(rules.connect, ["https://api.desk.example"]);
        assert_eq!(rules.resources, ["https://*.desk.example"]);
        assert_eq!(rules.permissions, ["camera"]);
    }
}
