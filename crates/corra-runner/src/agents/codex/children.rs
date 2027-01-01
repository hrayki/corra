use std::collections::HashMap;

use corra_proto::*;
use serde_json::{Value, json};

use super::super::SessionCtx;
use super::super::session::{AboutAgent, Turns, Work};
use super::commands::{Commands, Place};
use super::stream::{agent_name, plain_error, thought_of, tool_view};

struct Owner {
    turn: String,
    anchor: String,
    since: i64,
}

struct Kid {
    turn: String,
    anchor: String,
    label: String,
    model: Option<String>,
    owned: bool,
    native: Option<String>,
    owner: Option<Owner>,
    stop: bool,
    text: HashMap<String, String>,
    last: String,
    error: Option<String>,
    steps: u64,
    used: Option<u64>,
}

#[derive(Default)]
pub struct Kids {
    map: HashMap<String, Kid>,
    stopped: bool,
}

pub enum Next {
    Nothing,
    Interrupt(String),
    Look,
}

pub struct Running<'a> {
    pub work: &'a mut Work,
    pub commands: &'a mut Commands,
}

enum Reach {
    Spawns,
    Talks,
}

fn reach_of(item: &Value) -> Option<(Reach, Vec<&str>)> {
    let text = |k: &str| item[k].as_str().unwrap_or("");
    let reach = match (text("type"), text("tool"), text("kind")) {
        ("collabAgentToolCall", "spawnAgent", _) | ("subAgentActivity", _, "started") => {
            Reach::Spawns
        }
        (
            "collabAgentToolCall",
            "sendInput" | "resumeAgent" | "sendMessage" | "followupTask",
            _,
        )
        | ("subAgentActivity", _, "interacted") => Reach::Talks,
        _ => return None,
    };
    let listed = item["receiverThreadIds"].as_array().into_iter().flatten();
    let children = listed.chain([&item["agentThreadId"]]);
    Some((reach, children.filter_map(Value::as_str).collect()))
}

fn description(item: &Value) -> String {
    if let Some(name) = item["agentPath"].as_str().and_then(agent_name) {
        return name;
    }
    item["prompt"]
        .as_str()
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(80).collect())
        .unwrap_or_else(|| "Subagent".into())
}

fn model_of(item: &Value) -> Option<String> {
    item["model"]
        .as_str()
        .filter(|m| !m.is_empty())
        .map(String::from)
}

pub fn item_id(child: &str, id: &str) -> String {
    format!("{child}:{id}")
}

pub fn says(item: &Value) -> bool {
    matches!(item["type"].as_str(), Some("agentMessage" | "reasoning"))
}

fn stand_in(child: &str) -> Subagent {
    Subagent {
        description: "Subagent".into(),
        prompt: String::new(),
        kind: None,
        model: None,
        effort: None,
        background: true,
        session: Some(child.to_string()),
    }
}

fn stand_in_body(child: &str, status: ToolStatus) -> ItemBody {
    let sub = stand_in(child);
    ItemBody::ToolCall {
        name: "Agent".into(),
        input: json!({ "description": sub.description }),
        output: None,
        status,
        subagent: Some(Box::new(sub)),
    }
}

fn work_of(kid: &Kid, since: i64) -> BackgroundWork {
    BackgroundWork {
        id: kid.anchor.clone(),
        kind: WorkKind::Agent,
        label: Some(kid.label.clone()),
        since: Some(since),
        until: None,
    }
}

impl Kids {
    pub fn adopt(&mut self, ctx: &SessionCtx, work: &mut Work, turn: &str, item: &Value) {
        if let Some(id) = item["id"].as_str() {
            self.adopt_at(ctx, work, turn, id, item);
        }
    }

    fn adopt_at(
        &mut self,
        ctx: &SessionCtx,
        work: &mut Work,
        turn: &str,
        anchor: &str,
        item: &Value,
    ) {
        let Some((reach, children)) = reach_of(item) else {
            return;
        };
        if let Reach::Talks = reach {
            for child in children {
                if let Some(kid) = self.map.get_mut(child).filter(|k| k.turn != turn) {
                    move_to(ctx, work, child, kid, turn, anchor, item);
                }
            }
            return;
        }
        for child in children {
            let kid = self.map.entry(child.to_string()).or_insert_with(|| Kid {
                turn: turn.to_string(),
                anchor: anchor.to_string(),
                label: description(item),
                model: model_of(item),
                owned: false,
                native: None,
                owner: None,
                stop: self.stopped,
                text: HashMap::new(),
                last: String::new(),
                error: None,
                steps: 0,
                used: None,
            });
            if kid.owned {
                move_to(ctx, work, child, kid, turn, anchor, item);
            }
        }
    }

    pub fn model(&self, child: &str) -> Option<String> {
        self.map.get(child)?.model.clone()
    }

    pub fn used(&mut self, child: &str, tokens: Option<u64>) {
        if let (Some(kid), Some(tokens)) = (self.map.get_mut(child), tokens) {
            kid.used = Some(tokens);
        }
    }

    pub fn runs(&self, child: &str, turn: &str) -> bool {
        self.map
            .get(child)
            .is_some_and(|k| k.native.as_deref() == Some(turn))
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

    pub fn running_under(&self, tool: &str) -> Vec<(String, String)> {
        let mut found: Vec<&String> = self
            .map
            .iter()
            .filter(|(_, k)| k.owner.as_ref().map_or(&k.anchor, |o| &o.anchor) == tool)
            .map(|(child, _)| child)
            .collect();
        let mut at = 0;
        while let Some(parent) = found.get(at) {
            let nested = item_id(parent, "");
            let more: Vec<&String> = self
                .map
                .iter()
                .filter(|(c, k)| k.anchor.starts_with(&nested) && !found.contains(c))
                .map(|(child, _)| child)
                .collect();
            found.extend(more);
            at += 1;
        }
        found
            .into_iter()
            .filter_map(|c| Some((c.clone(), self.map[c].native.clone()?)))
            .collect()
    }

    fn known(&mut self, ctx: &SessionCtx, turns: &Turns, child: &str) -> Option<&mut Kid> {
        if !self.map.contains_key(child) {
            let turn = turns.open_or_last()?;
            let anchor = format!("subagent:{child}");
            ctx.out.started(
                turn.clone(),
                Item {
                    id: anchor.clone(),
                    parent: None,
                    body: stand_in_body(child, ToolStatus::Running),
                },
            );
            self.map.insert(
                child.to_string(),
                Kid {
                    turn,
                    anchor,
                    label: "Subagent".into(),
                    model: None,
                    owned: true,
                    native: None,
                    owner: None,
                    stop: self.stopped,
                    text: HashMap::new(),
                    last: String::new(),
                    error: None,
                    steps: 0,
                    used: None,
                },
            );
        }
        self.map.get_mut(child)
    }

    pub fn on_notification(
        &mut self,
        ctx: &SessionCtx,
        turns: &Turns,
        running: Running,
        child: &str,
        method: &str,
        params: &Value,
    ) -> Next {
        let Running { work, commands } = running;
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
                kid.last.clear();
                let since = now_ms();
                let old = kid.owner.replace(Owner {
                    turn: kid.turn.clone(),
                    anchor: kid.anchor.clone(),
                    since,
                });
                let now = work_of(kid, since);
                let stop = kid.stop;
                if let Some(old) = old {
                    work.end(&ctx.out, &old.anchor);
                }
                work.add(&ctx.out, now);
                if stop {
                    return Next::Interrupt(id.to_string());
                }
            }
            "turn/completed" => {
                self.ended(ctx, work, child, &params["turn"]);
                if commands.left_behind(&ctx.out, work, child) {
                    return Next::Look;
                }
            }
            "item/started" => {
                if says(&params["item"]) {
                    commands.left_behind(&ctx.out, work, child);
                }
                if let Some(kid) = self.known(ctx, turns, child) {
                    started(ctx, commands, kid, child, &params["item"]);
                    self.adopt_nested(ctx, work, child, &params["item"]);
                }
            }
            "item/completed" => {
                let item = &params["item"];
                if let Some(id) = item["id"].as_str() {
                    commands.ended(&ctx.out, work, &item_id(child, id));
                }
                if let Some(kid) = self.known(ctx, turns, child) {
                    completed(ctx, kid, child, item);
                }
            }
            "item/commandExecution/outputDelta" => {
                if let (Some(id), Some(more)) =
                    (params["itemId"].as_str(), params["delta"].as_str())
                {
                    commands.printed(&item_id(child, id), more);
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

    fn adopt_nested(&mut self, ctx: &SessionCtx, work: &mut Work, parent: &str, item: &Value) {
        let turn = self.map.get(parent).map(|k| k.turn.clone());
        if let (Some(turn), Some(id)) = (turn, item["id"].as_str()) {
            self.adopt_at(ctx, work, &turn, &item_id(parent, id), item);
        }
    }

    fn ended(&mut self, ctx: &SessionCtx, work: &mut Work, child: &str, turn: &Value) {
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
        let error = turn["error"]["message"]
            .as_str()
            .map(String::from)
            .or_else(|| kid.error.take());
        let (status, text, summary) = match turn["status"].as_str().unwrap_or("") {
            "failed" => {
                let raw = error.unwrap_or_else(|| "The subagent failed".into());
                let summary = corra_proto::turn_error::summary(&AgentKind::Codex.harness(), &raw);
                ("failed", plain_error(&raw), summary)
            }
            "interrupted" => ("stopped", String::new(), None),
            _ => ("completed", kid.last.clone(), None),
        };
        let owner = kid.owner.take();
        let took = owner.as_ref().map(|o| (now_ms() - o.since).max(0) as u64);
        let (owner_turn, owner) = match owner {
            Some(o) => (o.turn, o.anchor),
            None => (kid.turn.clone(), kid.anchor.clone()),
        };
        let about = AboutAgent {
            background: true,
            model: kid.model.clone(),
            tokens: kid.used,
            tool_uses: Some(kid.steps),
            duration_ms: took,
            ..AboutAgent::default()
        };
        ctx.out.about_agent(&owner_turn, &owner, about);
        ctx.out.completed(
            owner_turn,
            Item {
                id: format!("task:{child}:{}", turn["id"].as_str().unwrap_or("")),
                parent: Some(owner.clone()),
                body: ItemBody::TaskResult {
                    status: status.into(),
                    summary,
                    text,
                },
            },
        );
        if kid.owned {
            let status = if status == "failed" {
                ToolStatus::Failed
            } else {
                ToolStatus::Completed
            };
            ctx.out.completed(
                kid.turn.clone(),
                Item {
                    id: kid.anchor.clone(),
                    parent: None,
                    body: stand_in_body(child, status),
                },
            );
        }
        work.end(&ctx.out, &owner);
    }
}

fn move_to(
    ctx: &SessionCtx,
    work: &mut Work,
    child: &str,
    kid: &mut Kid,
    turn: &str,
    anchor: &str,
    item: &Value,
) {
    if kid.owned {
        ctx.out.completed(
            kid.turn.clone(),
            Item {
                id: kid.anchor.clone(),
                parent: None,
                body: stand_in_body(child, ToolStatus::Completed),
            },
        );
    }
    let old = kid.anchor.clone();
    let carried = kid.owned;
    kid.turn = turn.to_string();
    kid.anchor = anchor.to_string();
    kid.label = description(item);
    kid.model = model_of(item).or(kid.model.take());
    kid.owned = false;
    if let Some(owner) = kid.owner.as_mut().filter(|o| carried && o.anchor == old) {
        owner.turn = turn.to_string();
        owner.anchor = anchor.to_string();
        let since = owner.since;
        work.end(&ctx.out, &old);
        work.add(&ctx.out, work_of(kid, since));
    }
}

fn started(ctx: &SessionCtx, commands: &mut Commands, kid: &mut Kid, child: &str, item: &Value) {
    let Some(id) = item["id"].as_str() else {
        return;
    };
    match item["type"].as_str().unwrap_or("") {
        "agentMessage" | "plan" => {
            kid.text.entry(id.to_string()).or_default();
        }
        _ => {
            if let Some(view) = tool_view(item) {
                commands.began(
                    Place {
                        thread: child,
                        turn: &kid.turn,
                        id: item_id(child, id),
                        parent: Some(kid.anchor.clone()),
                    },
                    item,
                );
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
        "reasoning" => {
            let Some(text) = thought_of(item) else {
                return;
            };
            ItemBody::Reasoning { text }
        }
        _ => {
            let Some(view) = tool_view(item) else {
                return;
            };
            kid.steps += 1;
            let images = view.pictures(&ctx.out);
            let is_error = view.failed();
            ItemBody::ToolCall {
                name: view.name,
                input: view.input,
                output: Some(ToolOutput {
                    text: view.output,
                    is_error,
                    images,
                    deferred: None,
                }),
                status: view.status,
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
