use std::collections::HashMap;

use corra_proto::*;
use serde_json::{Value, json};

use super::super::SessionCtx;
use super::super::session::{Turns, Work};
use super::stream::tool_view;

struct Kid {
    turn: String,
    anchor: String,
    label: String,
    owned: bool,
    native: Option<String>,
    stop: bool,
    text: HashMap<String, String>,
    last: String,
    error: Option<String>,
}

#[derive(Default)]
pub struct Kids {
    map: HashMap<String, Kid>,
    work: Work,
    stopped: bool,
}

pub enum Next {
    Nothing,
    Interrupt(String),
}

fn description(item: &Value) -> String {
    item["prompt"]
        .as_str()
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(80).collect())
        .unwrap_or_else(|| "Subagent".into())
}

pub fn item_id(child: &str, id: &str) -> String {
    format!("{child}:{id}")
}

impl Kids {
    pub fn adopt(&mut self, ctx: &SessionCtx, turn: &str, item: &Value) {
        if item["type"] != "collabAgentToolCall" {
            return;
        }
        let Some(anchor) = item["id"].as_str() else {
            return;
        };
        let receivers = item["receiverThreadIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        let tool = item["tool"].as_str().unwrap_or("");
        if matches!(
            tool,
            "sendInput" | "resumeAgent" | "sendMessage" | "followupTask"
        ) {
            for child in receivers {
                if let Some(kid) = self.map.get_mut(child).filter(|k| k.turn != turn) {
                    release(ctx, kid);
                    kid.turn = turn.to_string();
                    kid.anchor = anchor.to_string();
                    kid.label = description(item);
                    kid.owned = false;
                }
            }
            return;
        }
        if tool != "spawnAgent" {
            return;
        }
        for child in receivers {
            let kid = self.map.entry(child.to_string()).or_insert_with(|| Kid {
                turn: turn.to_string(),
                anchor: anchor.to_string(),
                label: description(item),
                owned: false,
                native: None,
                stop: self.stopped,
                text: HashMap::new(),
                last: String::new(),
                error: None,
            });
            if kid.owned {
                release(ctx, kid);
                kid.turn = turn.to_string();
                kid.anchor = anchor.to_string();
                kid.owned = false;
            }
        }
    }

    pub fn stopped(&self, child: &str) -> bool {
        self.map.get(child).is_some_and(|k| k.stop)
    }

    pub fn stop_all(&mut self) -> Vec<(String, String)> {
        self.stopped = true;
        let mut out = vec![];
        for (child, kid) in &mut self.map {
            kid.stop = true;
            if let Some(turn) = &kid.native {
                out.push((child.clone(), turn.clone()));
            }
        }
        out
    }

    pub fn resume(&mut self) {
        self.stopped = false;
        for kid in self.map.values_mut() {
            kid.stop = false;
        }
    }

    pub fn clear(&mut self, ctx: &SessionCtx) {
        self.work.set(&ctx.out, vec![]);
    }

    fn known(&mut self, ctx: &SessionCtx, turns: &Turns, child: &str) -> Option<&mut Kid> {
        if !self.map.contains_key(child) {
            let turn = turns.open_or_last()?;
            let anchor = format!("subagent:{child}");
            let sub = Subagent {
                description: "Subagent".into(),
                prompt: String::new(),
                kind: Some("spawnAgent".into()),
                model: None,
                effort: None,
                background: false,
                session: Some(child.to_string()),
            };
            ctx.out.started(
                turn.clone(),
                Item {
                    id: anchor.clone(),
                    parent: None,
                    body: ItemBody::ToolCall {
                        name: "Agent".into(),
                        input: json!({ "description": sub.description }),
                        output: None,
                        status: ToolStatus::Running,
                        subagent: Some(Box::new(sub)),
                    },
                },
            );
            self.map.insert(
                child.to_string(),
                Kid {
                    turn,
                    anchor,
                    label: "Subagent".into(),
                    owned: true,
                    native: None,
                    stop: self.stopped,
                    text: HashMap::new(),
                    last: String::new(),
                    error: None,
                },
            );
        }
        self.map.get_mut(child)
    }

    pub fn on_notification(
        &mut self,
        ctx: &SessionCtx,
        turns: &Turns,
        child: &str,
        method: &str,
        params: &Value,
    ) -> Next {
        match method {
            "turn/started" => {
                let Some(id) = params["turn"]["id"].as_str() else {
                    return Next::Nothing;
                };
                let Some(kid) = self.known(ctx, turns, child) else {
                    return Next::Nothing;
                };
                kid.native = Some(id.to_string());
                kid.error = None;
                let stop = kid.stop;
                let work = BackgroundWork {
                    id: kid.anchor.clone(),
                    kind: WorkKind::Agent,
                    label: Some(kid.label.clone()),
                    since: Some(now_ms()),
                    until: None,
                };
                self.work.add(&ctx.out, work);
                if stop {
                    return Next::Interrupt(id.to_string());
                }
            }
            "turn/completed" => self.ended(ctx, turns, child, &params["turn"]),
            "item/started" => {
                if let Some(kid) = self.known(ctx, turns, child) {
                    started(ctx, kid, child, &params["item"]);
                }
            }
            "item/completed" => {
                if let Some(kid) = self.known(ctx, turns, child) {
                    completed(ctx, kid, child, &params["item"]);
                }
            }
            "item/agentMessage/delta" | "item/plan/delta" => {
                if let Some(kid) = self.known(ctx, turns, child) {
                    delta(ctx, kid, child, params);
                }
            }
            "error" if params["willRetry"] != true => {
                if let Some(kid) = self.map.get_mut(child) {
                    kid.error = params["error"]["message"].as_str().map(String::from);
                }
            }
            _ => {}
        }
        Next::Nothing
    }

    fn ended(&mut self, ctx: &SessionCtx, turns: &Turns, child: &str, turn: &Value) {
        if turn["status"] == "inProgress" {
            return;
        }
        let Some(kid) = self.map.get_mut(child) else {
            return;
        };
        if kid.native.as_deref() != turn["id"].as_str() && kid.native.is_some() {
            return;
        }
        kid.native = None;
        let ids: Vec<String> = kid.text.keys().cloned().collect();
        for id in ids {
            if let Some(text) = kid.text.remove(&id).filter(|t| !t.is_empty()) {
                kid.last = text.clone();
                ctx.out.completed(
                    kid.turn.clone(),
                    Item {
                        id: item_id(child, &id),
                        parent: Some(kid.anchor.clone()),
                        body: ItemBody::AgentMessage { text },
                    },
                );
            }
        }
        let failed = turn["status"] == "failed";
        let error = turn["error"]["message"]
            .as_str()
            .map(String::from)
            .or_else(|| kid.error.take());
        let background = turns.open() != Some(&kid.turn);
        let anchor = kid.anchor.clone();
        let result = if failed {
            Some((
                "failed",
                error.unwrap_or_else(|| "The subagent failed".into()),
            ))
        } else if background && turn["status"] == "completed" {
            Some(("completed", kid.last.clone()))
        } else {
            None
        };
        if let Some((status, text)) = result {
            ctx.out.completed(
                kid.turn.clone(),
                Item {
                    id: format!("task:{child}:{}", turn["id"].as_str().unwrap_or("")),
                    parent: Some(anchor.clone()),
                    body: ItemBody::TaskResult {
                        status: status.into(),
                        summary: None,
                        text,
                    },
                },
            );
        }
        if kid.owned {
            ctx.out.completed(
                kid.turn.clone(),
                Item {
                    id: anchor.clone(),
                    parent: None,
                    body: ItemBody::ToolCall {
                        name: "Agent".into(),
                        input: json!({ "description": kid.label }),
                        output: None,
                        status: if failed {
                            ToolStatus::Failed
                        } else {
                            ToolStatus::Completed
                        },
                        subagent: None,
                    },
                },
            );
        }
        self.work.end(&ctx.out, &anchor);
    }
}

fn release(ctx: &SessionCtx, kid: &mut Kid) {
    if !kid.owned {
        return;
    }
    kid.owned = false;
    ctx.out.completed(
        kid.turn.clone(),
        Item {
            id: kid.anchor.clone(),
            parent: None,
            body: ItemBody::ToolCall {
                name: "Agent".into(),
                input: json!({ "description": kid.label }),
                output: None,
                status: ToolStatus::Completed,
                subagent: None,
            },
        },
    );
}

fn started(ctx: &SessionCtx, kid: &mut Kid, child: &str, item: &Value) {
    let Some(id) = item["id"].as_str() else {
        return;
    };
    match item["type"].as_str().unwrap_or("") {
        "agentMessage" | "plan" => {
            kid.text.entry(id.to_string()).or_default();
        }
        _ => {
            if let Some(view) = tool_view(item) {
                ctx.out.started(
                    kid.turn.clone(),
                    Item {
                        id: item_id(child, id),
                        parent: Some(kid.anchor.clone()),
                        body: ItemBody::ToolCall {
                            name: view.name,
                            input: view.input,
                            output: None,
                            status: ToolStatus::Running,
                            subagent: view.subagent.map(Box::new),
                        },
                    },
                );
            }
        }
    }
}

fn completed(ctx: &SessionCtx, kid: &mut Kid, child: &str, item: &Value) {
    let Some(id) = item["id"].as_str() else {
        return;
    };
    let body = match item["type"].as_str().unwrap_or("") {
        "agentMessage" | "plan" => {
            let kept = kid.text.remove(id).unwrap_or_default();
            let text = item["text"]
                .as_str()
                .filter(|t| !t.is_empty())
                .map(String::from)
                .unwrap_or(kept);
            if text.is_empty() {
                return;
            }
            kid.last = text.clone();
            ItemBody::AgentMessage { text }
        }
        _ => {
            let Some(view) = tool_view(item) else {
                return;
            };
            ItemBody::ToolCall {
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
            }
        }
    };
    ctx.out.completed(
        kid.turn.clone(),
        Item {
            id: item_id(child, id),
            parent: Some(kid.anchor.clone()),
            body,
        },
    );
}

fn delta(ctx: &SessionCtx, kid: &mut Kid, child: &str, params: &Value) {
    let (Some(id), Some(text)) = (
        params["itemId"].as_str(),
        params["delta"].as_str().filter(|d| !d.is_empty()),
    ) else {
        return;
    };
    kid.text.entry(id.to_string()).or_default().push_str(text);
    ctx.out.delta(
        kid.turn.clone(),
        item_id(child, id),
        Some(kid.anchor.clone()),
        Delta::Text {
            text: text.to_string(),
        },
    );
}
