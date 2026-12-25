use corra_proto::*;
use serde_json::Value;

use super::system::{agent_result, context_seen, show_agent};
use super::turns::{tool_body, turn_for};
use super::{State, StreamState, ToolInfo};
use crate::agents::SessionCtx;

pub(super) fn parent_of(msg: &Value) -> Option<String> {
    msg["parent_tool_use_id"].as_str().map(String::from)
}

pub(super) fn on_stream(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    let parent = parent_of(msg);
    let ev = &msg["event"];
    let turn = turn_for(ctx, st, &parent);
    let s = st.streams.entry(parent.clone()).or_default();
    match ev["type"].as_str().unwrap_or("") {
        "message_start" => {
            *s = StreamState {
                message_id: ev["message"]["id"].as_str().map(String::from),
                parent: parent.clone(),
                ..Default::default()
            };
        }
        "content_block_start" => {
            let index = ev["index"].as_u64().unwrap_or(0);
            let block = &ev["content_block"];
            let kind = block["type"].as_str().unwrap_or("").to_string();
            let mid = s.message_id.clone().unwrap_or_default();
            let id = match kind.as_str() {
                "tool_use" | "server_tool_use" => {
                    block["id"].as_str().unwrap_or_default().to_string()
                }
                _ => {
                    let n = s.block_count;
                    s.block_count += 1;
                    format!("{mid}:{n}")
                }
            };
            s.blocks.insert(index, (kind, id));
        }
        "content_block_delta" => {
            let index = ev["index"].as_u64().unwrap_or(0);
            let Some((_, id)) = s.blocks.get(&index) else {
                return;
            };
            let d = &ev["delta"];
            let delta = match d["type"].as_str().unwrap_or("") {
                "text_delta" => Delta::Text {
                    text: d["text"].as_str().unwrap_or_default().to_string(),
                },
                "thinking_delta" => Delta::Reasoning {
                    text: d["thinking"].as_str().unwrap_or_default().to_string(),
                },
                "input_json_delta" => Delta::ToolInput {
                    json: d["partial_json"].as_str().unwrap_or_default().to_string(),
                },
                _ => return,
            };
            ctx.out.delta(turn, id.clone(), s.parent.clone(), delta);
        }
        "message_delta" => {
            if let Some(u) = ev["usage"].as_object() {
                let used = [
                    "input_tokens",
                    "cache_read_input_tokens",
                    "cache_creation_input_tokens",
                    "output_tokens",
                ]
                .iter()
                .filter_map(|k| u.get(*k).and_then(|v| v.as_u64()))
                .sum::<u64>();
                if parent.is_none() && used > 0 {
                    ctx.out.context(used, st.context_window);
                    context_seen(ctx, st, used);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn on_assistant(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    let parent = parent_of(msg);
    if let Some(p) = &parent
        && let Some(a) = st.agents.get_mut(p)
        && a.model.is_none()
        && let Some(model) = msg["message"]["model"].as_str()
    {
        a.model = Some(model.to_string());
        show_agent(ctx, st, p, true);
    }
    let turn = turn_for(ctx, st, &parent);
    let m = &msg["message"];
    let mid = m["id"].as_str().unwrap_or_default().to_string();
    if parent.is_none() {
        if let Some(u) = msg["uuid"].as_str() {
            st.anchor = Some(u.to_string());
        }
        let u = &m["usage"];
        let used = [
            "input_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
            "output_tokens",
        ]
        .iter()
        .filter_map(|k| u[*k].as_u64())
        .sum::<u64>();
        if used > 0 {
            ctx.out.context(used, st.context_window);
            context_seen(ctx, st, used);
        }
    }
    if let Some(err) = msg["error"].as_str() {
        let text = m["content"][0]["text"].as_str().unwrap_or(err);
        if parent.is_none() {
            let kind = msg["api_error"].as_str().unwrap_or(err);
            st.api_error = Some((kind.to_string(), text.to_string()));
            return;
        }
        ctx.out.event(Event::Notice {
            level: NoticeLevel::Error,
            text: corra_proto::turn_error::summary(&AgentKind::Claude.harness(), text)
                .unwrap_or_else(|| text.to_string()),
        });
        return;
    }
    let Some(content) = m["content"].as_array() else {
        return;
    };
    for block in content {
        match block["type"].as_str().unwrap_or("") {
            "text" | "thinking" | "redacted_thinking" => {
                let n = st.message_blocks.entry(mid.clone()).or_insert(0);
                let id = format!("{mid}:{n}");
                *n += 1;
                let body = if block["type"] == "text" {
                    ItemBody::AgentMessage {
                        text: block["text"].as_str().unwrap_or_default().to_string(),
                    }
                } else {
                    ItemBody::Reasoning {
                        text: block["thinking"].as_str().unwrap_or_default().to_string(),
                    }
                };
                ctx.out.event(Event::ItemCompleted {
                    turn: turn.clone(),
                    item: Item {
                        id,
                        parent: parent.clone(),
                        body,
                    },
                });
            }
            "tool_use" | "server_tool_use" => {
                let id = block["id"].as_str().unwrap_or_default().to_string();
                let name = block["name"].as_str().unwrap_or_default().to_string();
                let input = block["input"].clone();
                st.tools.insert(
                    id.clone(),
                    ToolInfo {
                        turn: turn.clone(),
                        name: name.clone(),
                        input: input.clone(),
                        parent: parent.clone(),
                    },
                );
                ctx.out.event(Event::ItemStarted {
                    turn: turn.clone(),
                    item: Item {
                        id,
                        parent: parent.clone(),
                        body: tool_body(&name, input, None, ToolStatus::Running),
                    },
                });
            }
            _ => {}
        }
    }
}

pub(super) fn parse_todos(input: &Value) -> Option<Vec<Todo>> {
    let arr = input["todos"].as_array()?;
    Some(
        arr.iter()
            .map(|t| Todo {
                content: t["content"].as_str().unwrap_or_default().to_string(),
                status: t["status"].as_str().unwrap_or("pending").to_string(),
                active_form: t["activeForm"].as_str().map(String::from),
            })
            .collect(),
    )
}

fn tool_image(source: &Value) -> Option<InputPart> {
    use base64::Engine;
    let data = source["data"].as_str()?;
    let media_type = source["media_type"].as_str().unwrap_or("image/png");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .ok()?;
    match crate::images::keep(&bytes, media_type, &crate::images::Shelf::here()) {
        Ok(image) => Some(InputPart::StoredImage(image)),
        Err(e) => {
            tracing::warn!("couldn't keep an image from a tool's result: {e:#}");
            None
        }
    }
}

pub(super) fn tool_result_text(content: &Value) -> (String, Vec<InputPart>) {
    match content {
        Value::String(s) => (s.clone(), vec![]),
        Value::Array(parts) => {
            let mut text = String::new();
            let mut images = vec![];
            for p in parts {
                match p["type"].as_str().unwrap_or("") {
                    "text" => {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(p["text"].as_str().unwrap_or_default());
                    }
                    "image" => images.extend(tool_image(&p["source"])),
                    _ => {}
                }
            }
            (text, images)
        }
        Value::Null => (String::new(), vec![]),
        other @ (Value::Bool(_) | Value::Number(_) | Value::Object(_)) => {
            (other.to_string(), vec![])
        }
    }
}

pub(super) fn on_user(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    if msg["isReplay"].as_bool().unwrap_or(false) {
        return;
    }
    let Some(content) = msg["message"]["content"].as_array() else {
        return;
    };
    let rejected: Vec<String> = msg["tool_result_meta"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|m| m["permission_decision"]["decision"] == "reject")
                .filter_map(|m| m["id"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    for block in content {
        if block["type"] != "tool_result" {
            continue;
        }
        let here = turn_for(ctx, st, &parent_of(msg));
        let id = block["tool_use_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let is_error = block["is_error"].as_bool().unwrap_or(false);
        let (text, images) = tool_result_text(&block["content"]);
        let info = st.tools.remove(&id);
        let (turn, name, input, parent) = match info {
            Some(t) => (t.turn, t.name, t.input, t.parent),
            None => (here, String::new(), Value::Null, parent_of(msg)),
        };
        let status = if rejected.contains(&id) {
            ToolStatus::Denied
        } else if is_error {
            ToolStatus::Failed
        } else {
            ToolStatus::Completed
        };
        if name == "Agent" || name == "Task" {
            agent_result(ctx, st, &id, &turn, &msg["tool_use_result"]);
        }
        if !is_error {
            track_tasks(
                ctx,
                st,
                &turn,
                &name,
                &input,
                &msg["tool_use_result"],
                parent.clone(),
            );
        }
        ctx.out.event(Event::ItemCompleted {
            turn: turn.clone(),
            item: Item {
                id,
                parent,
                body: tool_body(
                    &name,
                    input,
                    Some(ToolOutput {
                        text,
                        is_error,
                        images,
                        deferred: None,
                    }),
                    status,
                ),
            },
        });
    }
}

pub(super) fn track_tasks(
    ctx: &SessionCtx,
    st: &mut State,
    turn: &str,
    tool: &str,
    input: &Value,
    result: &Value,
    parent: Option<String>,
) {
    if parent.is_some() {
        return;
    }
    let changed = match tool {
        "TodoWrite" => match parse_todos(input) {
            Some(todos) => {
                st.tasks = todos
                    .into_iter()
                    .enumerate()
                    .map(|(i, t)| (i.to_string(), t))
                    .collect();
                true
            }
            None => false,
        },
        "TaskCreate" => {
            let id = result["task"]["id"]
                .as_str()
                .map(String::from)
                .or_else(|| result["id"].as_str().map(String::from))
                .or_else(|| result["taskId"].as_str().map(String::from))
                .unwrap_or_else(|| (st.tasks.len() + 1).to_string());
            st.tasks.push((
                id,
                Todo {
                    content: input["subject"].as_str().unwrap_or_default().to_string(),
                    status: "pending".into(),
                    active_form: input["activeForm"].as_str().map(String::from),
                },
            ));
            true
        }
        "TaskUpdate" => {
            let id = input["taskId"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| input["taskId"].to_string());
            if input["status"] == "deleted" {
                st.tasks.retain(|(i, _)| *i != id);
                true
            } else if let Some((_, t)) = st.tasks.iter_mut().find(|(i, _)| *i == id) {
                if let Some(s) = input["status"].as_str() {
                    t.status = s.to_string();
                }
                if let Some(s) = input["subject"].as_str() {
                    t.content = s.to_string();
                }
                if let Some(s) = input["activeForm"].as_str() {
                    t.active_form = Some(s.to_string());
                }
                true
            } else {
                false
            }
        }
        _ => false,
    };
    if changed {
        ctx.out
            .todos(turn, st.tasks.iter().map(|(_, t)| t.clone()).collect());
    }
}
