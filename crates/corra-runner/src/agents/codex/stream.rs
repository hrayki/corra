use std::collections::HashMap;

use corra_proto::*;
use serde_json::{Value, json};

use super::super::SessionCtx;
use super::super::session::{Asks, Turns};

pub struct ToolInfo {
    pub name: String,
    pub input: Value,
    pub output: String,
    pub subagent: Option<Subagent>,
}

pub enum AskKind {
    Command,
    FileChange,
    Permissions { permissions: Value },
    Question { ids: Vec<String> },
}

pub struct Ask {
    pub rpc: Value,
    pub kind: AskKind,
}

pub struct State {
    pub settings: AgentSettings,
    pub turns: Turns,
    pub model: Option<String>,
    pub models: Vec<Choice>,
    pub text: HashMap<String, String>,
    pub reasoning: HashMap<String, String>,
    pub tools: HashMap<String, ToolInfo>,
    pub asks: Asks<Ask>,
    pub failed: Option<String>,
    pub last_usage: Option<Value>,
    pub began: Option<std::time::Instant>,
    pub compacting: bool,
}

impl State {
    pub fn new(ctx: &SessionCtx) -> State {
        State {
            settings: ctx.spec.settings.clone(),
            turns: Turns::default(),
            model: ctx.spec.settings.model.clone(),
            models: vec![],
            text: HashMap::new(),
            reasoning: HashMap::new(),
            tools: HashMap::new(),
            asks: Asks::default(),
            failed: None,
            last_usage: None,
            began: None,
            compacting: false,
        }
    }

    pub fn for_replay(ctx: &SessionCtx) -> State {
        State::new(ctx)
    }

    pub fn current_turn(&mut self, ctx: &SessionCtx) -> String {
        match self.turns.open().cloned() {
            Some(t) => t,
            None => self.turns.wake(
                &ctx.out,
                &self.settings,
                Some("Continued on its own.".into()),
            ),
        }
    }

    pub fn close_text(&mut self, ctx: &SessionCtx) {
        let Some(turn) = self.turns.open_or_last() else {
            return;
        };
        for thought in [true, false] {
            let slots = if thought {
                &mut self.reasoning
            } else {
                &mut self.text
            };
            let drained: Vec<(String, String)> = slots.drain().collect();
            for (id, text) in drained {
                if text.is_empty() {
                    continue;
                }
                let body = if thought {
                    ItemBody::Reasoning { text }
                } else {
                    ItemBody::AgentMessage { text }
                };
                ctx.out.event(Event::ItemCompleted {
                    turn: turn.clone(),
                    item: Item {
                        id,
                        parent: None,
                        body,
                    },
                });
            }
        }
    }

    pub fn complete_open_tools(&mut self, ctx: &SessionCtx, failed: bool) {
        let Some(turn) = self.turns.open_or_last() else {
            return;
        };
        let ids: Vec<String> = self.tools.keys().cloned().collect();
        for id in ids {
            let Some(t) = self.tools.remove(&id) else {
                continue;
            };
            ctx.out.event(Event::ItemCompleted {
                turn: turn.clone(),
                item: Item {
                    id: id.clone(),
                    parent: None,
                    body: ItemBody::ToolCall {
                        name: t.name,
                        input: t.input,
                        output: (!t.output.is_empty()).then(|| ToolOutput {
                            text: t.output,
                            is_error: failed,
                            images: vec![],
                            deferred: None,
                        }),
                        status: if failed {
                            ToolStatus::Failed
                        } else {
                            ToolStatus::Completed
                        },
                        subagent: t.subagent.map(Box::new),
                    },
                },
            });
        }
    }

    pub fn usage(&mut self) -> Usage {
        let model = self
            .model
            .clone()
            .or_else(|| self.settings.model.clone())
            .unwrap_or_default();
        let duration = self.began.take().map(|at| at.elapsed().as_millis() as u64);
        let mut usage = match &self.last_usage {
            Some(b) => usage_of(b, &model, duration),
            None => Usage {
                duration_ms: duration,
                ..Usage::default()
            },
        };
        usage.duration_ms = duration.or(usage.duration_ms);
        usage
    }
}

pub fn on_item_completed(ctx: &SessionCtx, st: &mut State, item: &Value) {
    let was_compacting = st.compacting;
    if item["type"] == "contextCompaction" {
        st.compacting = false;
    }
    let turn = st.current_turn(ctx);
    let id = item["id"].as_str().unwrap_or_default().to_string();
    if id.is_empty() {
        return;
    }
    match item["type"].as_str().unwrap_or("") {
        "agentMessage" | "plan" => {
            let text = item["text"]
                .as_str()
                .filter(|t| !t.is_empty())
                .map(String::from)
                .or_else(|| st.text.remove(&id))
                .unwrap_or_default();
            st.text.remove(&id);
            if text.is_empty() {
                return;
            }
            ctx.out.event(Event::ItemCompleted {
                turn,
                item: Item {
                    id,
                    parent: None,
                    body: ItemBody::AgentMessage { text },
                },
            });
        }
        "reasoning" => {
            let joined = |k: &str| {
                item[k]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let text = {
                let content = joined("content");
                if !content.is_empty() {
                    content
                } else {
                    let summary = joined("summary");
                    if !summary.is_empty() {
                        summary
                    } else {
                        st.reasoning.remove(&id).unwrap_or_default()
                    }
                }
            };
            st.reasoning.remove(&id);
            if text.is_empty() {
                return;
            }
            ctx.out.event(Event::ItemCompleted {
                turn,
                item: Item {
                    id,
                    parent: None,
                    body: ItemBody::Reasoning { text },
                },
            });
        }
        "contextCompaction" => {
            ctx.out.event(Event::ItemCompleted {
                turn,
                item: Item {
                    id,
                    parent: None,
                    body: ItemBody::Compaction {
                        trigger: if was_compacting {
                            Some("manual".into())
                        } else {
                            None
                        },
                        pre_tokens: None,
                        post_tokens: None,
                        duration_ms: None,
                        error: None,
                    },
                },
            });
        }
        "userMessage" | "hookPrompt" | "functionCallOutput" | "subAgentActivity" => {}
        _ => {
            if let Some(view) = tool_view(item) {
                complete_tool(ctx, &turn, &id, view);
                st.tools.remove(&id);
            }
        }
    }
}

fn complete_tool(ctx: &SessionCtx, turn: &str, id: &str, view: ToolView) {
    ctx.out.event(Event::ItemCompleted {
        turn: turn.to_string(),
        item: Item {
            id: id.to_string(),
            parent: None,
            body: ItemBody::ToolCall {
                name: view.name,
                input: view.input,
                output: Some(ToolOutput {
                    text: view.output,
                    is_error: view.failed,
                    images: vec![],
                    deferred: None,
                }),
                status: if view.failed {
                    ToolStatus::Failed
                } else {
                    ToolStatus::Completed
                },
                subagent: view.subagent.map(Box::new),
            },
        },
    });
}

pub struct ToolView {
    pub name: String,
    pub input: Value,
    pub output: String,
    pub failed: bool,
    pub subagent: Option<Subagent>,
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(list) => list
            .iter()
            .filter_map(|c| c["text"].as_str().map(String::from))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => String::new(),
    }
}

pub fn plain_error(raw: &str) -> String {
    let parsed = serde_json::from_str::<Value>(raw.trim()).ok();
    parsed
        .as_ref()
        .and_then(|v| v["error"]["message"].as_str().or(v["message"].as_str()))
        .unwrap_or(raw)
        .trim()
        .to_string()
}

fn failed_status(s: &str) -> bool {
    matches!(s, "failed" | "declined" | "errored")
}

pub fn tool_view(item: &Value) -> Option<ToolView> {
    match item["type"].as_str().unwrap_or("") {
        "commandExecution" => command_view(item),
        "fileChange" => file_view(item),
        "mcpToolCall" => mcp_view(item),
        "dynamicToolCall" => dynamic_view(item),
        "collabAgentToolCall" => collab_view(item),
        "webSearch" => search_view(item),
        "imageView" => image_view(item),
        "agentMessage" | "plan" | "reasoning" | "userMessage" | "hookPrompt"
        | "functionCallOutput" | "subAgentActivity" | "sleep" | "imageGeneration"
        | "enteredReviewMode" | "exitedReviewMode" | "contextCompaction" => None,
        _ => None,
    }
}

fn command_view(item: &Value) -> Option<ToolView> {
    let status = item["status"].as_str().unwrap_or("");
    let exit = item["exitCode"].as_i64();
    Some(ToolView {
        name: "Bash".into(),
        input: json!({
            "command": item["command"],
            "cwd": item["cwd"],
        }),
        output: item["aggregatedOutput"].as_str().unwrap_or("").to_string(),
        failed: failed_status(status) || exit.is_some_and(|c| c != 0),
        subagent: None,
    })
}

fn file_view(item: &Value) -> Option<ToolView> {
    let status = item["status"].as_str().unwrap_or("");
    let changes = item["changes"].clone();
    let output = changes
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| format!("Changed {}", c["path"].as_str().unwrap_or("a file")))
        .collect::<Vec<_>>()
        .join("\n");
    Some(ToolView {
        name: "Edit".into(),
        input: json!({ "changes": changes }),
        output,
        failed: failed_status(status),
        subagent: None,
    })
}

fn mcp_view(item: &Value) -> Option<ToolView> {
    let server = item["server"].as_str().unwrap_or_default();
    let tool = item["tool"].as_str().unwrap_or_default();
    let result = &item["result"];
    let output = if !item["error"].is_null() {
        item["error"]["message"].as_str().unwrap_or("").to_string()
    } else {
        let text = text_of(&result["content"]);
        if !text.is_empty() {
            text
        } else if !result["structuredContent"].is_null() {
            serde_json::to_string_pretty(&result["structuredContent"]).unwrap_or_default()
        } else {
            String::new()
        }
    };
    Some(ToolView {
        name: mcp_tool_name(server, tool),
        input: item["arguments"].clone(),
        output,
        failed: failed_status(item["status"].as_str().unwrap_or("")) || !item["error"].is_null(),
        subagent: None,
    })
}

fn dynamic_view(item: &Value) -> Option<ToolView> {
    let tool = item["tool"].as_str().unwrap_or_default();
    let name = match item["namespace"].as_str() {
        Some(ns) if !ns.is_empty() => format!("{ns}.{tool}"),
        _ => tool.to_string(),
    };
    let output = text_of(&item["contentItems"].clone());
    Some(ToolView {
        name,
        input: item["arguments"].clone(),
        output,
        failed: failed_status(item["status"].as_str().unwrap_or("")) || item["success"] == false,
        subagent: None,
    })
}

fn collab_view(item: &Value) -> Option<ToolView> {
    let tool = item["tool"].as_str().unwrap_or_default();
    let prompt = item["prompt"].as_str().unwrap_or("").to_string();
    let receivers: Vec<String> = item["receiverThreadIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let description = prompt
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(80).collect())
        .unwrap_or_else(|| tool.to_string());
    let failed = failed_status(item["status"].as_str().unwrap_or(""));
    let subagent = Subagent {
        description: description.clone(),
        prompt: prompt.clone(),
        kind: Some(tool.to_string()),
        model: item["model"].as_str().map(String::from),
        effort: item["reasoningEffort"].as_str().map(String::from),
        background: tool == "spawnAgent" && !failed,
        session: receivers.first().cloned(),
    };
    let states = item["agentsStates"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(_, s)| s["message"].as_str().map(plain_error))
        .collect::<Vec<_>>()
        .join("\n");
    Some(ToolView {
        name: if tool == "spawnAgent" {
            "Agent".into()
        } else {
            tool.to_string()
        },
        input: json!({
            "description": description,
            "prompt": prompt,
            "tool": tool,
            "receivers": receivers,
        }),
        output: states,
        failed,
        subagent: Some(subagent),
    })
}

fn search_view(item: &Value) -> Option<ToolView> {
    Some(ToolView {
        name: "WebSearch".into(),
        input: json!({ "query": item["query"], "action": item["action"] }),
        output: String::new(),
        failed: false,
        subagent: None,
    })
}

fn image_view(item: &Value) -> Option<ToolView> {
    Some(ToolView {
        name: "Read".into(),
        input: json!({ "file_path": item["path"] }),
        output: String::new(),
        failed: false,
        subagent: None,
    })
}

pub fn input_of_turn(turn: &Value) -> Vec<InputPart> {
    let mut out = vec![];
    for item in turn["items"].as_array().into_iter().flatten() {
        if item["type"] != "userMessage" {
            continue;
        }
        for part in item["content"].as_array().into_iter().flatten() {
            match part["type"].as_str().unwrap_or("") {
                "text" => {
                    if let Some(t) = part["text"].as_str() {
                        out.push(InputPart::Text {
                            text: t.to_string(),
                        });
                    }
                }
                "localImage" => {
                    if let Some(p) = part["path"].as_str() {
                        out.push(InputPart::File {
                            name: p.rsplit('/').next().unwrap_or("image").to_string(),
                            path: p.to_string(),
                            size: std::fs::metadata(p).map(|m| m.len()).unwrap_or(0),
                            media_type: None,
                            hub_copy: None,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    out
}

pub fn model_usage(b: &Value, model: String) -> ModelUsage {
    let n = |k: &str| b[k].as_u64().unwrap_or(0);
    let reasoning = n("reasoningOutputTokens");
    let cached = n("cachedInputTokens");
    let cache_write = n("cacheWriteInputTokens");
    ModelUsage {
        model,
        input_tokens: n("inputTokens")
            .saturating_sub(cached)
            .saturating_sub(cache_write),
        output_tokens: n("outputTokens").saturating_sub(reasoning),
        cache_read_tokens: cached,
        cache_write_tokens: cache_write,
        cost_usd: None,
        reasoning_tokens: (reasoning > 0).then_some(reasoning),
    }
}

pub fn usage_of(b: &Value, model: &str, duration_ms: Option<u64>) -> Usage {
    let m = model_usage(b, model.to_string());
    Usage {
        input_tokens: m.input_tokens,
        output_tokens: m.output_tokens,
        cache_read_tokens: m.cache_read_tokens,
        cache_write_tokens: m.cache_write_tokens,
        cost_usd: None,
        duration_ms,
        reasoning_tokens: m.reasoning_tokens,
        models: if model.is_empty() { vec![] } else { vec![m] },
    }
}

pub fn models_of(reply: &Value) -> Vec<Choice> {
    reply["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["hidden"] != true)
        .map(|m| {
            let id = m["model"].as_str().unwrap_or_default().to_string();
            let efforts: Vec<Choice> = m["supportedReasoningEfforts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| {
                    Some(Choice {
                        id: e["reasoningEffort"].as_str()?.to_string(),
                        name: e["description"]
                            .as_str()
                            .map(String::from)
                            .unwrap_or_else(|| e["reasoningEffort"].as_str().unwrap().to_string()),
                        ..Default::default()
                    })
                })
                .collect();
            Choice {
                id,
                name: m["displayName"].as_str().unwrap_or_default().to_string(),
                hint: m["description"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(String::from),
                efforts: (!efforts.is_empty()).then_some(efforts),
                ..Default::default()
            }
        })
        .collect()
}

fn slug(name: &str) -> String {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let collapsed = slug
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if collapsed.is_empty() {
        "extra".into()
    } else {
        collapsed
    }
}

pub fn windows_of(snapshot: &Value, account: Option<String>) -> Option<AgentUsage> {
    fn one(snap: &Value, windows: &mut Vec<UsageWindow>) {
        let limit_id = snap["limitId"].as_str().unwrap_or("codex");
        let limit_name = snap["limitName"].as_str().filter(|s| !s.is_empty());
        for (label, w) in [
            ("primary", &snap["primary"]),
            ("secondary", &snap["secondary"]),
        ] {
            if w.is_null() || !w.is_object() {
                continue;
            }
            let Some(used) = w["usedPercent"].as_f64().filter(|v| v.is_finite()) else {
                continue;
            };
            let mins = w["windowDurationMins"].as_u64();
            let name = match mins {
                Some(m) if m <= 360 => "5-hour".into(),
                Some(m) if m >= 8_640 => "Weekly".into(),
                _ => limit_name
                    .map(|s| format!("{s} · {label}"))
                    .unwrap_or_else(|| label.into()),
            };
            let key = if limit_id == "codex" {
                format!("codex.{label}")
            } else {
                let base = slug(limit_name.unwrap_or(limit_id));
                if label == "primary" {
                    format!("codex.{base}")
                } else {
                    format!("codex.{base}.secondary")
                }
            };
            windows.push(UsageWindow {
                source: None,
                key,
                label: name,
                used_pct: Some(used),
                resets_at: w["resetsAt"].as_i64().map(|n| {
                    if n > 1_000_000_000_000 {
                        n
                    } else {
                        n.saturating_mul(1000)
                    }
                }),
                blocked: used >= 100.0 || !snap["rateLimitReachedType"].is_null(),
                detail: None,
            });
        }
    }
    let mut windows = vec![];
    if let Some(by_id) = snapshot["rateLimitsByLimitId"].as_object() {
        for snap in by_id.values() {
            one(snap, &mut windows);
        }
    }
    if windows.is_empty() && snapshot["rateLimits"].is_object() {
        one(&snapshot["rateLimits"], &mut windows);
    }
    if windows.is_empty() && snapshot["primary"].is_object() {
        one(snapshot, &mut windows);
    }
    (!windows.is_empty()).then(|| AgentUsage {
        source: Some("codex-app-server".into()),
        account,
        agent: AgentKind::Codex,
        updated_at: now_ms(),
        windows,
        error: None,
        refreshable: false,
        complete: true,
    })
}
