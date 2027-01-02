use base64::Engine;
use rmcp::model::{MetaObject, Resource, ResourceContents, Tool};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::error::{Error, Result};

pub const APPS_EXTENSION_ID: &str = "io.modelcontextprotocol/ui";
pub const APP_MIME_TYPE: &str = "text/html;profile=mcp-app";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct App {
    pub uri: String,
    pub html: String,
    pub settings: AppSettings,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppSettings {
    pub csp: AppDomains,
    pub permissions: Map<String, Value>,
    pub domain: Option<String>,
    pub prefers_border: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppDomains {
    pub connect_domains: Vec<String>,
    pub resource_domains: Vec<String>,
    pub frame_domains: Vec<String>,
    pub base_uri_domains: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AppReply {
    Send(Value),
    Nothing,
    ForTheHost,
}

fn ui(meta: Option<&MetaObject>) -> Option<Value> {
    let meta = serde_json::to_value(meta?).ok()?;
    meta.get("ui").filter(|ui| ui.is_object()).cloned()
}

pub fn app_of(tool: &Tool) -> Option<String> {
    let named = ui(tool.meta.as_ref())
        .and_then(|ui| ui["resourceUri"].as_str().map(String::from))
        .or_else(|| {
            let meta = serde_json::to_value(tool.meta.as_ref()?).ok()?;
            meta["ui/resourceUri"].as_str().map(String::from)
        })?;
    named.starts_with("ui://").then_some(named)
}

fn shown_to(tool: &Tool, whom: &str) -> bool {
    let ui = ui(tool.meta.as_ref()).unwrap_or_default();
    ui["visibility"]
        .as_array()
        .is_none_or(|all| all.iter().any(|who| who == whom))
}

pub fn for_agents(tool: &Tool) -> bool {
    shown_to(tool, "model")
}

pub fn for_apps(tool: &Tool) -> bool {
    shown_to(tool, "app")
}

pub(crate) fn listed_settings(resources: &[Resource], uri: &str) -> Option<AppSettings> {
    let listed = resources.iter().find(|r| r.uri == uri)?;
    settings(listed.meta.as_ref())
}

fn settings(meta: Option<&MetaObject>) -> Option<AppSettings> {
    serde_json::from_value(ui(meta)?).ok()
}

pub(crate) fn read(uri: &str, contents: Vec<ResourceContents>) -> Result<(App, bool)> {
    let wrong = |why: &str| Error::Protocol(format!("its app {uri} {why}"));
    for content in contents {
        let (kind, html, meta) = match content {
            ResourceContents::TextResourceContents {
                mime_type,
                text,
                meta,
                ..
            } => (mime_type, Some(text), meta),
            ResourceContents::BlobResourceContents {
                mime_type,
                blob,
                meta,
                ..
            } => {
                let bytes = base64::engine::general_purpose::STANDARD.decode(blob).ok();
                let text = bytes.and_then(|bytes| String::from_utf8(bytes).ok());
                (mime_type, text, meta)
            }
            _ => continue,
        };
        let kind: String = kind.unwrap_or_default().split_whitespace().collect();
        if !kind.eq_ignore_ascii_case(APP_MIME_TYPE) {
            continue;
        }
        let own = settings(meta.as_ref());
        let app = App {
            uri: uri.to_string(),
            html: html.ok_or_else(|| wrong("isn't readable"))?,
            settings: own.clone().unwrap_or_default(),
        };
        return Ok((app, own.is_some()));
    }
    Err(wrong("isn't a page that Corra can show"))
}

impl AppSettings {
    pub fn content_security_policy(&self) -> String {
        let csp = &self.csp;
        let own = |start: &str, domains: &[String]| {
            let domains = safe(domains);
            format!("{start} {domains}").trim_end().to_string()
        };
        let or_none = |domains: &[String]| match safe(domains) {
            domains if domains.is_empty() => "'none'".to_string(),
            domains => domains,
        };
        let assets = &csp.resource_domains;
        [
            "default-src 'none'".to_string(),
            own("script-src 'self' 'unsafe-inline'", assets),
            own("style-src 'self' 'unsafe-inline'", assets),
            own("img-src 'self' data:", assets),
            own("font-src 'self'", assets),
            own("media-src 'self' data:", assets),
            format!("connect-src {}", or_none(&csp.connect_domains)),
            format!("frame-src {}", or_none(&csp.frame_domains)),
            "object-src 'none'".to_string(),
            "form-action 'none'".to_string(),
            own("base-uri 'self'", &csp.base_uri_domains),
        ]
        .join("; ")
    }

    pub fn allow(&self) -> String {
        [
            ("camera", "camera"),
            ("microphone", "microphone"),
            ("geolocation", "geolocation"),
            ("clipboardWrite", "clipboard-write"),
        ]
        .iter()
        .filter(|(asked, _)| self.permissions.contains_key(*asked))
        .map(|(_, feature)| *feature)
        .collect::<Vec<_>>()
        .join("; ")
    }
}

fn safe(domains: &[String]) -> String {
    let fits = |domain: &&String| {
        let Some((scheme, host)) = domain.split_once("://") else {
            return false;
        };
        let host = host.strip_prefix("*.").unwrap_or(host);
        matches!(scheme, "https" | "wss")
            && !host.is_empty()
            && host.contains(|c: char| c.is_ascii_alphanumeric())
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '/' | '_'))
    };
    let kept: Vec<&str> = domains.iter().filter(fits).map(String::as_str).collect();
    kept.join(" ")
}

pub(crate) struct Asked {
    pub(crate) id: Value,
    pub(crate) method: String,
    pub(crate) params: Value,
}

pub(crate) enum FromApp {
    Asked(Asked),
    Told,
    ForTheHost,
    Broken(Value),
}

pub(crate) fn hear(message: &Value) -> FromApp {
    let Some(method) = message["method"].as_str() else {
        let answers = message.get("result").or(message.get("error")).is_some();
        return if answers {
            FromApp::ForTheHost
        } else {
            FromApp::Broken(problem(&message["id"], -32600, "that isn't a request"))
        };
    };
    if method.starts_with("ui/") {
        return FromApp::ForTheHost;
    }
    match message.get("id") {
        Some(id) if id.is_string() || id.is_number() => FromApp::Asked(Asked {
            id: id.clone(),
            method: method.to_string(),
            params: message["params"].clone(),
        }),
        Some(_) => FromApp::Broken(problem(&Value::Null, -32600, "a request needs an id")),
        None => FromApp::Told,
    }
}

pub(crate) fn answer(id: &Value, result: Result<Value>) -> Value {
    match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(Error::Server {
            code,
            message,
            data,
        }) => {
            let mut answer = problem(id, code, &message);
            if let Some(data) = data {
                answer["error"]["data"] = data;
            }
            answer
        }
        Err(error) => problem(id, -32603, &error.to_string()),
    }
}

fn problem(id: &Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(ui: Value) -> AppSettings {
        serde_json::from_value(ui).unwrap()
    }

    #[test]
    fn an_app_without_settings_can_reach_nothing() {
        let app = AppSettings::default();
        assert_eq!(
            app.content_security_policy(),
            "default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data:; font-src 'self'; media-src 'self' data:; connect-src 'none'; \
             frame-src 'none'; object-src 'none'; form-action 'none'; base-uri 'self'"
        );
        assert_eq!(app.allow(), "");
    }

    #[test]
    fn an_app_gets_what_it_declares_and_cant_slip_in_more() {
        let app = settings(json!({
            "csp": {
                "connectDomains": [
                    "https://api.example.com", "wss://live.example.com:8443",
                    "*", "https:", "https://*", "http://plain.example.com", "'self'", "data:",
                    "https://a.com; script-src *", "https://a.com https://b.com",
                ],
                "resourceDomains": ["https://*.example.com"],
            },
            "permissions": { "camera": {}, "clipboardWrite": {}, "usb": {} },
        }));
        let policy = app.content_security_policy();
        assert!(
            policy.contains("connect-src https://api.example.com wss://live.example.com:8443;")
        );
        assert!(policy.contains("script-src 'self' 'unsafe-inline' https://*.example.com;"));
        assert_eq!(policy.matches("script-src").count(), 1);
        assert_eq!(app.allow(), "camera; clipboard-write");
    }
}
