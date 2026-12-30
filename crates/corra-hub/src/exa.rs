use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use corra_proto::ToolDef;
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::hub::hash_token;

pub const DEFAULT_MCP_URL: &str =
    "https://mcp.exa.ai/mcp?tools=web_search_exa,web_fetch_exa,web_search_advanced_exa,agent_run";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PricingSource {
    pub url: &'static str,
    pub date: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExaRate {
    pub usd: f64,
    pub unit: &'static str,
    pub source: PricingSource,
}

const EXA_PRICE: PricingSource = PricingSource {
    url: "https://exa.ai/pricing",
    date: "2026-12-18",
};

pub const EXA_SEARCH_AUTO: ExaRate = ExaRate {
    usd: 0.007,
    unit: "request",
    source: EXA_PRICE,
};
pub const EXA_SEARCH_LITE: ExaRate = ExaRate {
    usd: 0.004,
    unit: "request",
    source: EXA_PRICE,
};
pub const EXA_SEARCH_DEEP: ExaRate = ExaRate {
    usd: 0.012,
    unit: "request",
    source: EXA_PRICE,
};
pub const EXA_SEARCH_DEEP_REASONING: ExaRate = ExaRate {
    usd: 0.015,
    unit: "request",
    source: EXA_PRICE,
};
pub const EXA_EXTRA_RESULT: ExaRate = ExaRate {
    usd: 0.001,
    unit: "result",
    source: EXA_PRICE,
};
pub const EXA_CONTENTS_PAGE: ExaRate = ExaRate {
    usd: 0.001,
    unit: "page",
    source: EXA_PRICE,
};
pub const EXA_AGENT_MINIMAL: ExaRate = ExaRate {
    usd: 0.012,
    unit: "request",
    source: EXA_PRICE,
};
pub const EXA_AGENT_LOW: ExaRate = ExaRate {
    usd: 0.025,
    unit: "request",
    source: EXA_PRICE,
};
pub const EXA_AGENT_MEDIUM: ExaRate = ExaRate {
    usd: 0.10,
    unit: "request",
    source: EXA_PRICE,
};
pub const EXA_AGENT_HIGH: ExaRate = ExaRate {
    usd: 0.50,
    unit: "request",
    source: EXA_PRICE,
};
pub const EXA_AGENT_XHIGH: ExaRate = ExaRate {
    usd: 1.00,
    unit: "request",
    source: EXA_PRICE,
};

fn url_count(input: &Value) -> usize {
    match input.get("urls") {
        Some(Value::Array(urls)) => urls.len().max(1),
        Some(Value::String(raw)) => serde_json::from_str::<Vec<String>>(raw)
            .map(|urls| urls.len().max(1))
            .unwrap_or(1),
        _ => 1,
    }
}

fn search_rate(input: &Value) -> ExaRate {
    match input.get("type").and_then(Value::as_str) {
        Some("lite" | "instant") => EXA_SEARCH_LITE,
        Some("deep-lite" | "deep") => EXA_SEARCH_DEEP,
        Some("deep-reasoning") => EXA_SEARCH_DEEP_REASONING,
        Some("auto" | "fast") | Some(_) | None => EXA_SEARCH_AUTO,
    }
}

fn extra_results(input: &Value) -> f64 {
    let count = input
        .get("numResults")
        .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
        .unwrap_or(10);
    count.saturating_sub(10) as f64 * EXA_EXTRA_RESULT.usd
}

fn agent_rate(input: &Value) -> Option<ExaRate> {
    match input.get("effort").and_then(Value::as_str) {
        Some("minimal") => Some(EXA_AGENT_MINIMAL),
        Some("low") => Some(EXA_AGENT_LOW),
        Some("medium") => Some(EXA_AGENT_MEDIUM),
        Some("high") => Some(EXA_AGENT_HIGH),
        Some("xhigh") => Some(EXA_AGENT_XHIGH),
        Some("auto" | "ultra") | Some(_) | None => None,
    }
}

pub fn price_of(tool: &str, input: &Value) -> f64 {
    match tool {
        "web_search_exa" | "web_search_advanced_exa" => {
            search_rate(input).usd + extra_results(input)
        }
        "web_fetch_exa" => url_count(input) as f64 * EXA_CONTENTS_PAGE.usd,
        "agent_run" => agent_rate(input).map_or(0.0, |r| r.usd),
        _ => 0.0,
    }
}

fn reported_cost(result: &Value) -> Option<f64> {
    result["structuredContent"]["costDollars"]["total"]
        .as_f64()
        .or_else(|| result["costDollars"]["total"].as_f64())
}

pub fn result_price(tool: &str, input: &Value, result: &Value) -> f64 {
    if tool == "agent_run"
        && let Some(total) = reported_cost(result)
    {
        return total;
    }
    price_of(tool, input)
}

const LIST_AGAIN: Duration = Duration::from_secs(3600);
const LIST_AGAIN_AFTER_FAILURE: Duration = Duration::from_secs(60);
const LIST_TIMEOUT: Duration = Duration::from_secs(8);
const CALL_TIMEOUT: Duration = Duration::from_secs(300);

struct Listed {
    key_hash: String,
    url: String,
    defs: Vec<ToolDef>,
    ask_at: Instant,
}

impl Listed {
    fn is_of(&self, key_hash: &str, url: &str) -> bool {
        self.key_hash == key_hash && self.url == url
    }
}

pub struct Exa {
    url: Mutex<String>,
    listed: Arc<Mutex<Option<Listed>>>,
    first_list: tokio::sync::Mutex<()>,
}

impl Default for Exa {
    fn default() -> Exa {
        Exa {
            url: Mutex::new(
                std::env::var("CORRA_EXA_MCP_URL").unwrap_or_else(|_| DEFAULT_MCP_URL.to_string()),
            ),
            listed: Arc::default(),
            first_list: tokio::sync::Mutex::default(),
        }
    }
}

async fn list_tools(
    listed: Arc<Mutex<Option<Listed>>>,
    http: reqwest::Client,
    url: String,
    key: String,
) -> Vec<ToolDef> {
    let answer = post_rpc(&http, &url, &key, "tools/list", json!({}), LIST_TIMEOUT).await;
    let fresh = answer.map_or_else(
        |e| {
            tracing::warn!("couldn't fetch Exa MCP tools: {e:#}");
            vec![]
        },
        |result| parse_tool_defs(&result),
    );
    let key_hash = hash_token(&key);
    let mut listed = listed.lock().unwrap();
    let before = match listed.take() {
        Some(other) if !other.is_of(&key_hash, &url) => {
            *listed = Some(other);
            return fresh;
        }
        before => before.map(|l| l.defs).unwrap_or_default(),
    };
    let (defs, wait) = if fresh.is_empty() {
        (before, LIST_AGAIN_AFTER_FAILURE)
    } else {
        (fresh, LIST_AGAIN)
    };
    *listed = Some(Listed {
        key_hash,
        url,
        defs: defs.clone(),
        ask_at: Instant::now() + wait,
    });
    defs
}

fn valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn parse_sse_rpc(body: &str, want_id: u64) -> Option<Value> {
    let mut fallback: Option<Value> = None;
    let normalized = body.replace("\r\n", "\n");
    for block in normalized.split("\n\n") {
        let mut data_lines = Vec::new();
        for line in block.lines() {
            if let Some(rest) = line.strip_prefix("data:") {
                data_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
            }
        }
        if data_lines.is_empty() {
            continue;
        }
        let payload = data_lines.join("\n");
        let Ok(v) = serde_json::from_str::<Value>(&payload) else {
            continue;
        };
        if v.get("result").is_none() && v.get("error").is_none() {
            continue;
        }
        if v.get("id").and_then(Value::as_u64) == Some(want_id) {
            return Some(v);
        }
        fallback = Some(v);
    }
    fallback
}

fn parse_rpc_response(
    status: reqwest::StatusCode,
    content_type: &str,
    body: &str,
    want_id: u64,
) -> Result<Value> {
    let parsed = if content_type.contains("text/event-stream") || body.lstrip_has_sse() {
        parse_sse_rpc(body, want_id)
    } else {
        serde_json::from_str::<Value>(body).ok()
    };

    if let Some(msg) = parsed {
        if let Some(err) = msg.get("error") {
            let text = err["message"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| err.to_string());
            bail!("Exa MCP error: {text}");
        }
        if !status.is_success() {
            bail!("Exa MCP returned HTTP {}", status.as_u16());
        }
        return msg
            .get("result")
            .cloned()
            .ok_or_else(|| anyhow!("Exa MCP response had no result"));
    }

    let snippet: String = body.trim().chars().take(300).collect();
    if !status.is_success() {
        if snippet.is_empty() {
            bail!("Exa MCP returned HTTP {}", status.as_u16());
        }
        bail!("Exa MCP returned HTTP {}: {snippet}", status.as_u16());
    }
    bail!("Exa MCP returned an unreadable response")
}

trait SseHint {
    fn lstrip_has_sse(&self) -> bool;
}

impl SseHint for str {
    fn lstrip_has_sse(&self) -> bool {
        let t = self.trim_start();
        t.starts_with("event:") || t.starts_with("data:")
    }
}

async fn post_rpc(
    http: &reqwest::Client,
    url: &str,
    key: &str,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value> {
    let id = 1u64;
    let resp = http
        .post(url)
        .timeout(timeout)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("x-api-key", key)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .send()
        .await
        .with_context(|| format!("Exa MCP {method} request failed"))?;
    let status = resp.status();
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let body = resp
        .text()
        .await
        .with_context(|| format!("reading Exa MCP {method} response failed"))?;
    parse_rpc_response(status, &content_type, &body, id)
}

fn slim(mut schema: Value) -> Value {
    let Some(top) = schema.as_object_mut() else {
        return schema;
    };
    top.remove("$schema");
    let dropped: Vec<String> = top
        .get("properties")
        .and_then(Value::as_object)
        .map(|props| {
            props
                .iter()
                .filter(|(_, p)| {
                    p["description"]
                        .as_str()
                        .is_some_and(|d| d.starts_with("Deprecated"))
                })
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default();
    if let Some(props) = top.get_mut("properties").and_then(Value::as_object_mut) {
        for k in &dropped {
            props.remove(k);
        }
    }
    if let Some(required) = top.get_mut("required").and_then(Value::as_array_mut) {
        required.retain(|r| r.as_str().is_none_or(|r| !dropped.iter().any(|d| d == r)));
    }
    schema
}

fn parse_tool_defs(result: &Value) -> Vec<ToolDef> {
    let Some(list) = result["tools"].as_array() else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|item| {
            let name = item["name"].as_str()?;
            if !valid_tool_name(name) {
                return None;
            }
            let description = item["description"]
                .as_str()
                .unwrap_or("")
                .lines()
                .map(str::trim)
                .collect::<Vec<_>>()
                .join("\n");
            let input_schema = item
                .get("inputSchema")
                .cloned()
                .filter(Value::is_object)
                .map_or_else(|| json!({ "type": "object", "properties": {} }), slim);
            Some(ToolDef {
                action: format!("exa.{name}"),
                description,
                input_schema,
            })
        })
        .collect()
}

fn extract_call_text(result: &Value) -> String {
    if let Some(items) = result["content"].as_array() {
        let parts: Vec<String> = items
            .iter()
            .filter_map(|item| {
                if item["type"].as_str() == Some("text") {
                    item["text"].as_str().map(String::from)
                } else {
                    Some(item.to_string())
                }
            })
            .collect();
        if !parts.is_empty() {
            return parts.join("\n\n");
        }
    }
    match result {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl Exa {
    pub fn invalidate(&self) {
        *self.listed.lock().unwrap() = None;
    }

    pub fn set_url(&self, url: String) {
        *self.url.lock().unwrap() = url;
    }

    pub async fn defs(&self, http: &reqwest::Client, key: String) -> Vec<ToolDef> {
        if let Some(defs) = self.known(http, &key) {
            return defs;
        }
        let _one = self.first_list.lock().await;
        if let Some(defs) = self.known(http, &key) {
            return defs;
        }
        let url = self.url.lock().unwrap().clone();
        list_tools(self.listed.clone(), http.clone(), url, key).await
    }

    fn known(&self, http: &reqwest::Client, key: &str) -> Option<Vec<ToolDef>> {
        let url = self.url.lock().unwrap().clone();
        let mut listed = self.listed.lock().unwrap();
        let known = listed
            .as_mut()
            .filter(|l| l.is_of(&hash_token(key), &url))?;
        if known.ask_at <= Instant::now() {
            known.ask_at = Instant::now() + LIST_AGAIN_AFTER_FAILURE;
            let (listed, http, key) = (self.listed.clone(), http.clone(), key.to_string());
            tokio::spawn(list_tools(listed, http, url, key));
        }
        Some(known.defs.clone())
    }

    pub async fn call(
        &self,
        http: &reqwest::Client,
        key: Option<String>,
        tool: &str,
        input: Value,
    ) -> Result<Value> {
        Ok(self.call_priced(http, key, tool, input).await?.0)
    }

    pub async fn call_priced(
        &self,
        http: &reqwest::Client,
        key: Option<String>,
        tool: &str,
        input: Value,
    ) -> Result<(Value, f64)> {
        if !valid_tool_name(tool) {
            bail!("unknown Exa tool {tool}");
        }
        let key = key.ok_or_else(|| {
            anyhow!(
                "the hub has no Exa API key yet; add {} in Settings › Accounts",
                crate::keys::EXA
            )
        })?;
        let url = self.url.lock().unwrap().clone();
        let args = if input.is_null() {
            json!({})
        } else {
            input.clone()
        };
        let result = post_rpc(
            http,
            &url,
            &key,
            "tools/call",
            json!({ "name": tool, "arguments": args }),
            CALL_TIMEOUT,
        )
        .await?;
        let text = extract_call_text(&result);
        if result["isError"].as_bool() == Some(true) {
            bail!("{text}");
        }
        let usd = result_price(tool, &input, &result);
        Ok((Value::String(text), usd))
    }
}
