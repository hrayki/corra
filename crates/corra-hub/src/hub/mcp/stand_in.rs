use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use async_trait::async_trait;
use corra_proto::Thread;
use corra_proto::mcp::{McpDef, McpError, McpServer, Progress};
use futures_util::StreamExt;
use serde_json::{Map, Value, json};

use super::{Servers, Talk};
use crate::hub::HubRef;

const VERSION: &str = "2026-07-28";
const LONGEST: Duration = Duration::from_secs(3600);

struct StandIn(PathBuf);

#[derive(serde::Deserialize)]
struct Known {
    name: String,
    url: String,
}

pub(super) fn from_env() -> Option<Arc<dyn Servers>> {
    let file = std::env::var_os("CORRA_MCP_STAND_IN")?;
    Some(Arc::new(StandIn(file.into())))
}

fn failed(e: impl std::fmt::Display) -> McpError {
    McpError::new(McpError::FAILED, e.to_string())
}

fn defs(listed: &Value) -> Vec<McpDef> {
    serde_json::from_value(listed.clone()).unwrap_or_default()
}

async fn rpc(
    hub: &HubRef,
    url: &str,
    method: &str,
    mut params: Value,
    heard: impl Fn(Progress),
) -> Result<Value, McpError> {
    params["_meta"] = json!({
        "progressToken": 1,
        "io.modelcontextprotocol/protocolVersion": VERSION,
        "io.modelcontextprotocol/clientInfo": { "name": "corra", "version": "0" },
        "io.modelcontextprotocol/clientCapabilities": {
            "elicitation": { "form": {}, "url": {} },
            "extensions": { "io.modelcontextprotocol/ui": { "mimeTypes": [corra_proto::mcp::PAGE_TYPE] } },
        },
    });
    let answer = hub
        .http()
        .post(url)
        .timeout(LONGEST)
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", VERSION)
        .header("mcp-method", method)
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
        .send()
        .await
        .map_err(failed)?;
    let mut body = answer.bytes_stream();
    let mut read = Vec::new();
    while let Some(bytes) = body.next().await {
        read.extend_from_slice(&bytes.map_err(failed)?);
        while let Some(end) = read.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = read.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let data = line.trim().strip_prefix("data:").unwrap_or(line.trim());
            let Ok(mut said) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if said["method"] == "notifications/progress" {
                heard(serde_json::from_value(said["params"].take()).map_err(failed)?);
            } else if said["error"].is_object() {
                return Err(serde_json::from_value(said["error"].take()).map_err(failed)?);
            } else {
                return Ok(said["result"].take());
            }
        }
    }
    Err(failed("the server hung up before it answered"))
}

impl StandIn {
    fn known(&self) -> Result<Vec<Known>> {
        let text = std::fs::read_to_string(&self.0).context("reading the stand-in's servers")?;
        Ok(serde_json::from_str(&text)?)
    }

    async fn listed(&self, hub: &HubRef) -> Result<Vec<McpServer>> {
        let mut out = vec![];
        for Known { name, url } in self.known()? {
            let list = async |method: &str| rpc(hub, &url, method, json!({}), |_| {}).await;
            let hello = list("server/discover").await?;
            let text = |v: &Value| v.as_str().map(String::from);
            out.push(McpServer {
                name,
                title: text(&hello["serverInfo"]["title"]),
                instructions: text(&hello["instructions"]),
                tools: defs(&list("tools/list").await?["tools"]),
                resources: defs(&list("resources/list").await?["resources"]),
                resource_templates: defs(
                    &list("resources/templates/list").await?["resourceTemplates"],
                ),
                prompts: defs(&list("prompts/list").await?["prompts"]),
                unavailable: None,
            });
        }
        Ok(out)
    }
}

#[async_trait]
impl Servers for StandIn {
    async fn of(&self, hub: &HubRef, _thread: &Thread) -> Vec<McpServer> {
        self.listed(hub).await.unwrap_or_else(|e| {
            tracing::warn!("couldn't list the stand-in's MCP servers: {e:#}");
            vec![]
        })
    }

    async fn ask(&self, talk: &Talk, method: &str, mut params: Value) -> Result<Value, McpError> {
        let known = self.known().map_err(failed)?;
        let known = known.iter().find(|k| k.name == talk.server.name);
        let url = &known.ok_or_else(|| failed("it is gone"))?.url;
        loop {
            let heard = |now| talk.progress(now);
            let mut result = rpc(&talk.hub, url, method, params.clone(), heard).await?;
            if result["resultType"] != "input_required" {
                if let Some(fields) = result.as_object_mut() {
                    fields.remove("resultType");
                }
                return Ok(result);
            }
            let asked = result["inputRequests"].as_object().cloned();
            let mut answers = Map::new();
            for (key, request) in asked.unwrap_or_default() {
                let answer = talk.elicit(&request["params"]).await;
                answers.insert(key, answer);
            }
            params["inputResponses"] = Value::Object(answers);
            if result["requestState"].is_string() {
                params["requestState"] = result["requestState"].take();
            }
        }
    }
}
