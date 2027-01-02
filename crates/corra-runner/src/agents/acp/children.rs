use std::collections::{HashMap, HashSet};

use corra_proto::*;
use serde_json::{Value, json};

use super::agent::{ChildNotice, ChildUpdate};
use super::compaction::compacted;
use super::left::leave;
use super::tools::{Tool, output_text, tool_view};
use super::turn::{close_text, current};
use super::{Side, State};
use crate::agents::session::{AboutAgent, add_usage};
use crate::agents::{SessionCtx, pictures};

pub(super) struct Child {
    pub(super) anchor: String,
    pub(super) turn: String,
    text: Option<Said>,
    pub(super) last: String,
    pub(super) tools: HashMap<String, Tool>,
    pub(super) n: u64,
    pub(super) owned: bool,
    pub(super) background: bool,
}

struct Said {
    id: String,
    text: String,
    thought: bool,
}

pub(super) fn on_child_update(ctx: &SessionCtx, st: &mut State, notice: ChildNotice) {
    let ChildNotice { child, title, what } = notice;
    match what {
        ChildUpdate::Update(u) => on_child(ctx, st, &child, title, &u),
        ChildUpdate::Running => {
            adopt(ctx, st, &child, title, None);
            child_state(ctx, st, &child, &json!({ "state": "running" }));
        }
        ChildUpdate::Ended { failed } => {
            adopt(ctx, st, &child, title, None);
            let stop = if failed { "error" } else { "end_turn" };
            child_state(
                ctx,
                st,
                &child,
                &json!({ "state": "idle", "stopReason": stop }),
            );
        }
    }
}

pub(super) fn session_of(st: &State, tool: &str) -> Option<String> {
    let waiting = st.waiting.iter().find(|(_, t)| *t == tool);
    let known = st.children.iter().find(|(_, c)| c.anchor == tool);
    st.sessions
        .get(tool)
        .or(known.map(|(child, _)| child))
        .or(waiting.map(|(child, _)| child))
        .cloned()
}

pub(super) fn turn_of(ctx: &SessionCtx, st: &mut State, anchor: &str) -> String {
    match st.homes.get(anchor) {
        Some(t) => t.clone(),
        None => st.turns.open_or_last().unwrap_or_else(|| current(ctx, st)),
    }
}

pub(super) fn adopt(
    ctx: &SessionCtx,
    st: &mut State,
    child: &str,
    title: Option<String>,
    description: Option<String>,
) {
    if st.children.contains_key(child) {
        return;
    }
    let background = st.waiting.contains_key(child);
    let claimed: HashSet<String> = st.children.values().map(|c| c.anchor.clone()).collect();
    let open: Vec<(&String, &Tool)> = st
        .tools
        .iter()
        .filter(|(id, t)| t.subagent.is_some() && !claimed.contains(*id))
        .collect();
    let fits = |t: &Tool| {
        title.as_deref().is_some_and(|ti| {
            let d = &t.subagent.as_ref().unwrap().description;
            !d.is_empty() && ti.contains(d.as_str())
        })
    };
    let found = st.waiting.remove(child).or_else(|| {
        open.iter()
            .find(|(_, t)| fits(t))
            .or_else(|| (open.len() == 1).then(|| &open[0]))
            .map(|(id, _)| (*id).clone())
    });
    let (anchor, owned) = match found {
        Some(id) => (id, false),
        None => (format!("subagent:{child}"), true),
    };
    let turn = turn_of(ctx, st, &anchor);
    if owned {
        close_text(ctx, st);
        let sub = Subagent {
            description: title.clone().unwrap_or_else(|| "Subagent".into()),
            prompt: String::new(),
            kind: description,
            model: None,
            effort: None,
            background: false,
            session: Some(child.to_string()),
        };
        st.homes.insert(anchor.clone(), turn.clone());
        st.subagents.insert(anchor.clone(), sub.clone());
        ctx.out.event(Event::ItemStarted {
            turn: turn.clone(),
            item: Item {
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
        });
    }
    st.children.insert(
        child.to_string(),
        Child {
            anchor,
            turn,
            text: None,
            last: String::new(),
            tools: HashMap::new(),
            n: 0,
            owned,
            background,
        },
    );
}

pub(super) fn close_child_text(ctx: &SessionCtx, c: &mut Child) -> Option<String> {
    let Said { id, text, thought } = c.text.take()?;
    let body = if thought {
        ItemBody::Reasoning { text: text.clone() }
    } else {
        ItemBody::AgentMessage { text: text.clone() }
    };
    ctx.out.event(Event::ItemCompleted {
        turn: c.turn.clone(),
        item: Item {
            id,
            parent: Some(c.anchor.clone()),
            body,
        },
    });
    if thought {
        return None;
    }
    c.last.clone_from(&text);
    Some(text)
}

pub(super) fn on_child(
    ctx: &SessionCtx,
    st: &mut State,
    child: &str,
    title: Option<String>,
    u: &Value,
) {
    let prefix = title.as_ref().map(|t| format!("{t}: "));
    let own;
    let u = match (prefix, u["title"].as_str()) {
        (Some(p), Some(full)) if full.starts_with(&p) => {
            own = {
                let mut v = u.clone();
                v["title"] = json!(full[p.len()..]);
                v
            };
            &own
        }
        _ => u,
    };
    adopt(ctx, st, child, title, None);
    let kind = u["sessionUpdate"].as_str().unwrap_or("");
    if kind == "state_update" {
        child_state(ctx, st, child, u);
        return;
    }
    let view = matches!(kind, "tool_call" | "tool_call_update").then(|| {
        let k = u["kind"].as_str().unwrap_or("");
        tool_view(st, k, u)
    });
    let Some(c) = st.children.get_mut(child) else {
        return;
    };
    match (kind, view) {
        ("agent_message_chunk", _) => child_chunk(ctx, c, u, false),
        ("agent_thought_chunk", _) => child_chunk(ctx, c, u, true),
        ("session_message", _) => child_prompt(ctx, c, &mut st.subagents, u),
        (_, Some((name, input, _))) => child_tool(ctx, c, u, name, input),
        _ => {}
    }
}

fn child_chunk(ctx: &SessionCtx, c: &mut Child, u: &Value, thought: bool) {
    let Some(text) = u["content"]["text"].as_str() else {
        return;
    };
    if c.text.as_ref().is_some_and(|t| t.thought != thought) {
        close_child_text(ctx, c);
    }
    let said = c.text.get_or_insert_with(|| {
        c.n += 1;
        Said {
            id: format!("{}:m{}", c.anchor, c.n),
            text: String::new(),
            thought,
        }
    });
    said.text.push_str(text);
    ctx.out.delta(
        c.turn.clone(),
        said.id.clone(),
        Some(c.anchor.clone()),
        if thought {
            Delta::Reasoning { text: text.into() }
        } else {
            Delta::Text { text: text.into() }
        },
    );
}

fn child_prompt(ctx: &SessionCtx, c: &Child, subagents: &mut HashMap<String, Subagent>, u: &Value) {
    let text = output_text(
        &json!({ "content": u["content"].as_array().map(|a| a.iter().map(|b| json!({"type": "content", "content": b})).collect::<Vec<_>>()) }),
    );
    if c.owned
        && !text.is_empty()
        && let Some(sub) = subagents.get_mut(&c.anchor)
        && sub.prompt.is_empty()
    {
        sub.prompt = text;
        let sub = sub.clone();
        ctx.out.started(
            c.turn.clone(),
            Item {
                id: c.anchor.clone(),
                parent: None,
                body: ItemBody::ToolCall {
                    name: "Agent".into(),
                    input: json!({ "description": sub.description, "prompt": sub.prompt }),
                    output: None,
                    status: ToolStatus::Running,
                    subagent: Some(Box::new(sub)),
                },
            },
        );
    }
}

fn child_tool(ctx: &SessionCtx, c: &mut Child, u: &Value, name: String, input: Value) {
    let Some(id) = u["toolCallId"].as_str() else {
        return;
    };
    close_child_text(ctx, c);
    let status = u["status"].as_str().unwrap_or("pending");
    let out = output_text(u);
    let mut changed = !c.tools.contains_key(id);
    let t = c.tools.entry(id.to_string()).or_insert(Tool {
        kind: u["kind"].as_str().unwrap_or("").to_string(),
        raw: u["name"].as_str().unwrap_or_default().to_string(),
        name,
        input: json!({}),
        output: String::new(),
        images: vec![],
        subagent: None,
    });
    if let (Value::Object(have), Value::Object(more)) = (&mut t.input, input) {
        for (k, v) in more {
            changed |= have.get(&k) != Some(&v);
            have.insert(k, v);
        }
    }
    if !out.is_empty() {
        t.output = out;
    }
    let done = matches!(status, "completed" | "failed");
    let body = ItemBody::ToolCall {
        name: t.name.clone(),
        input: t.input.clone(),
        output: done.then(|| ToolOutput {
            text: t.output.clone(),
            is_error: status == "failed",
            images: pictures::in_result(&u["content"]),
            parts: vec![],
            deferred: None,
        }),
        status: match status {
            "completed" => ToolStatus::Completed,
            "failed" => ToolStatus::Failed,
            _ => ToolStatus::Running,
        },
        subagent: None,
    };
    let item = Item {
        id: id.to_string(),
        parent: Some(c.anchor.clone()),
        body,
    };
    let turn = c.turn.clone();
    if done {
        c.tools.remove(id);
        ctx.out.completed(turn, item);
    } else if changed {
        ctx.out.started(turn, item);
    }
}

pub(super) fn child_state(ctx: &SessionCtx, st: &mut State, child: &str, state: &Value) {
    let Some(c) = st.children.get_mut(child) else {
        return;
    };
    match state["state"].as_str() {
        Some("running") => {
            if c.owned {
                let anchor = c.anchor.clone();
                let label = st.subagents.get(&anchor).map(|s| s.description.clone());
                st.work.add(
                    &ctx.out,
                    BackgroundWork {
                        id: anchor,
                        kind: WorkKind::Agent,
                        label,
                        since: Some(now_ms()),
                        until: None,
                    },
                );
            }
        }
        Some("idle") => {
            let text = close_child_text(ctx, c).unwrap_or_else(|| c.last.clone());
            let failed = state["stopReason"] == "error";
            if c.background && !c.owned {
                let anchor = c.anchor.clone();
                if !st.work.has(&anchor, WorkKind::Agent) {
                    return;
                }
                let turn = c.turn.clone();
                ctx.out.event(Event::ItemCompleted {
                    turn,
                    item: Item {
                        id: format!("task:{anchor}"),
                        parent: Some(anchor.clone()),
                        body: ItemBody::TaskResult {
                            status: if failed { "failed" } else { "completed" }.into(),
                            summary: None,
                            text,
                        },
                    },
                });
                st.work.end(&ctx.out, &anchor);
            } else if c.owned {
                let anchor = c.anchor.clone();
                let turn = c.turn.clone();
                let sub = st.subagents.get(&anchor).cloned();
                ctx.out.event(Event::ItemCompleted {
                    turn,
                    item: Item {
                        id: anchor.clone(),
                        parent: None,
                        body: ItemBody::ToolCall {
                            name: "Agent".into(),
                            input: json!({
                                "description": sub.as_ref().map(|s| s.description.clone()),
                                "prompt": sub.as_ref().map(|s| s.prompt.clone()),
                            }),
                            output: Some(ToolOutput {
                                text,
                                is_error: failed,
                                images: vec![],
                                parts: vec![],
                                deferred: None,
                            }),
                            status: if failed {
                                ToolStatus::Failed
                            } else {
                                ToolStatus::Completed
                            },
                            subagent: sub.map(Box::new),
                        },
                    },
                });
                st.work.end(&ctx.out, &anchor);
            }
        }
        _ => {}
    }
}

pub(super) fn child_spent(ctx: &SessionCtx, st: &State, child: &str, spent: &Value) {
    let Some(c) = st.children.get(child) else {
        return;
    };
    let text = |k: &str| spent[k].as_str().map(String::from);
    let about = AboutAgent {
        background: c.background || c.owned,
        model: text("model"),
        kind: text("kind"),
        tokens: spent["tokens"].as_u64(),
        tool_uses: spent["toolUses"].as_u64(),
        duration_ms: spent["durationMs"].as_u64(),
    };
    ctx.out.about_agent(&c.turn, &c.anchor, about);
}

pub(super) fn on_side(ctx: &SessionCtx, st: &mut State, side: Side) {
    match side {
        Side::Started { tool, session } => {
            st.sessions.insert(tool.clone(), session.clone());
            if let Some(sub) = st.subagents.get_mut(&tool) {
                sub.session = Some(session);
            }
            let label = st.subagents.get(&tool).map(|s| s.description.clone());
            let turn = turn_of(ctx, st, &tool);
            st.homes.insert(tool.clone(), turn);
            st.work.add(
                &ctx.out,
                BackgroundWork {
                    id: tool,
                    kind: WorkKind::Agent,
                    label,
                    since: Some(now_ms()),
                    until: None,
                },
            );
        }
        Side::Item { tool, item, done } => {
            let turn = turn_of(ctx, st, &tool);
            ctx.out.event(if done {
                Event::ItemCompleted { turn, item }
            } else {
                Event::ItemStarted { turn, item }
            });
        }
        Side::Finished { tool, text, failed } => {
            if st.work.has(&tool, WorkKind::Agent) {
                let status = if failed { "failed" } else { "completed" };
                task_over(ctx, st, &tool, status, text);
            }
        }
        Side::Spent { tool, usage, about } => {
            st.children_spent = add_usage(std::mem::take(&mut st.children_spent), usage);
            let turn = turn_of(ctx, st, &tool);
            ctx.out.about_agent(&turn, &tool, about);
        }
        Side::Compacted => compacted(ctx, st),
        Side::Left {
            item,
            task,
            command,
        } => {
            leave(ctx, st, &item, task, command, None);
        }
    }
}

pub(super) fn task_over(ctx: &SessionCtx, st: &mut State, tool: &str, status: &str, text: String) {
    let turn = turn_of(ctx, st, tool);
    ctx.out.completed(
        turn,
        Item {
            id: format!("task:{tool}"),
            parent: Some(tool.to_string()),
            body: ItemBody::TaskResult {
                status: status.into(),
                summary: None,
                text,
            },
        },
    );
    st.work.end(&ctx.out, tool);
}
