use std::cmp::Ordering::Equal;
use std::collections::HashMap;

use corra_proto::*;
use serde_json::{Value, json};

use super::super::session::{Asks, Out, Turns, Work, after_note, with_exit_code};
use super::super::{SessionCtx, pictures};
use super::commands::Commands;
use super::skills::Skill;
use super::spend::{Limits, Meter};
use corra_proto::forms::Form;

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
    Plan { item: Item },
    Wonder { questions: Vec<String> },
    Form { form: Form },
    McpTool,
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
    pub commands: Commands,
    pub changes: HashMap<String, Value>,
    pub skills: Vec<Skill>,
    pub work: Work,
    pub asks: Asks<Ask>,
    pub failed: Option<String>,
    pub limited: bool,
    pub retries: u32,
    pub meter: Meter,
    pub limits: Limits,
    pub context: Option<u64>,
    pub compacted_from: Option<u64>,
    pub compacts_since: Option<std::time::Instant>,
    pub began: Option<std::time::Instant>,
    pub compacting: bool,
    pub plan: Option<Item>,
    pub goal: Option<(String, String)>,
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
            commands: Commands::default(),
            changes: HashMap::new(),
            skills: vec![],
            work: Work::default(),
            asks: Asks::default(),
            failed: None,
            limited: false,
            retries: 0,
            meter: Meter::default(),
            limits: Limits::default(),
            context: None,
            compacted_from: None,
            compacts_since: None,
            began: None,
            compacting: false,
            plan: None,
            goal: None,
        }
    }

    pub fn planning(&self) -> bool {
        self.settings.permission_mode.as_deref() == Some("plan")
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
        for id in self.work.ids_of(WorkKind::Wait) {
            self.work.end(&ctx.out, &id);
        }
        let Some(turn) = self.turns.open_or_last() else {
            return;
        };
        let ids: Vec<String> = self.tools.keys().cloned().collect();
        for id in ids {
            let Some(t) = self.tools.remove(&id).filter(|_| !self.commands.runs(&id)) else {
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
                            parts: vec![],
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
        let mut usage = self.meter.take();
        usage.duration_ms = self.began.take().map(|at| at.elapsed().as_millis() as u64);
        usage
    }

    pub fn model_now(&self) -> String {
        self.model
            .clone()
            .or_else(|| self.settings.model.clone())
            .unwrap_or_default()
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
        "plan" if st.planning() => {
            st.text.remove(&id);
            let plan = item["text"].as_str().unwrap_or("").trim();
            if !plan.is_empty() {
                let newest = plan_item(&id, plan);
                if let Some(older) = st.plan.replace(newest) {
                    close_plan(ctx, st, older, ToolStatus::Completed);
                }
            }
        }
        "agentMessage" if wonders(item) => {
            st.text.remove(&id);
            wonder(ctx, st, turn, item);
        }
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
            let said = st.reasoning.remove(&id);
            let text = thought_of(item).or(said).unwrap_or_default();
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
            let from = st.compacted_from.take();
            let took = st.compacts_since.take();
            ctx.out.event(Event::ItemCompleted {
                turn,
                item: Item {
                    id,
                    parent: None,
                    body: ItemBody::Compaction {
                        trigger: Some(if was_compacting { "manual" } else { "auto" }.into()),
                        pre_tokens: from,
                        post_tokens: st.context.filter(|now| Some(*now) != from),
                        duration_ms: took.map(|at| at.elapsed().as_millis().max(1) as u64),
                        error: None,
                    },
                },
            });
        }
        "userMessage" | "hookPrompt" | "functionCallOutput" => {}
        _ => {
            if let Some(view) = tool_view(item) {
                complete_tool(ctx, &turn, &id, view);
                st.tools.remove(&id);
                if st.work.has(&id, WorkKind::Wait) {
                    st.work.end(&ctx.out, &id);
                }
            }
        }
    }
}

pub fn thought_of(item: &Value) -> Option<String> {
    ["content", "summary"].iter().find_map(|k| {
        let parts = item[*k].as_array()?.iter().filter_map(Value::as_str);
        let said: Vec<&str> = parts.filter(|s| !s.is_empty()).collect();
        (!said.is_empty()).then(|| said.join("\n"))
    })
}

fn wonders(item: &Value) -> bool {
    item["questions"].as_array().is_some_and(|q| !q.is_empty())
}

fn wonder(ctx: &SessionCtx, st: &mut State, turn: String, item: &Value) {
    let asked = item["questions"].as_array().into_iter().flatten();
    let questions: Vec<Question> = asked
        .map(|q| Question {
            question: q["title"]
                .as_str()
                .unwrap_or("Codex has a question")
                .to_string(),
            header: None,
            options: q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|o| {
                    Some(QuestionOption {
                        label: o.as_str()?.to_string(),
                        description: None,
                    })
                })
                .collect(),
            multi_select: false,
            options_only: false,
        })
        .collect();
    let ask = Ask {
        rpc: Value::Null,
        kind: AskKind::Wonder {
            questions: questions.iter().map(|q| q.question.clone()).collect(),
        },
    };
    let id = format!("codex-{}", uuid::Uuid::now_v7());
    st.asks.ask(
        &ctx.out,
        id,
        turn,
        AgentRequest::Question {
            questions,
            form: None,
        },
        ask,
    );
}

pub fn close_plan(ctx: &SessionCtx, st: &State, mut plan: Item, ended: ToolStatus) {
    if let ItemBody::ToolCall { status, .. } = &mut plan.body {
        *status = ended;
    }
    if let Some(turn) = st.turns.open_or_last() {
        ctx.out.completed(turn, plan);
    }
}

fn plan_item(id: &str, plan: &str) -> Item {
    Item {
        id: id.to_string(),
        parent: None,
        body: ItemBody::ToolCall {
            name: "ExitPlanMode".into(),
            input: json!({ "plan": plan }),
            output: None,
            status: ToolStatus::Running,
            subagent: None,
        },
    }
}

pub fn complete_tool(ctx: &SessionCtx, turn: &str, id: &str, view: ToolView) {
    let output = view.settled(&ctx.out, id);
    ctx.out.event(Event::ItemCompleted {
        turn: turn.to_string(),
        item: Item {
            id: id.to_string(),
            parent: None,
            body: ItemBody::ToolCall {
                name: view.name,
                input: view.input,
                output: Some(output),
                status: view.status,
                subagent: view.subagent.map(Box::new),
            },
        },
    });
}

const MCP_REJECTED: &str = "user rejected MCP tool call";

pub struct ToolView {
    pub name: String,
    pub input: Value,
    pub output: String,
    pub images: Vec<InputPart>,
    pub status: ToolStatus,
    pub subagent: Option<Subagent>,
}

impl ToolView {
    pub fn failed(&self) -> bool {
        self.status != ToolStatus::Completed
    }

    pub fn settled(&self, out: &Out, id: &str) -> ToolOutput {
        let own = ToolOutput {
            text: self.output.clone(),
            is_error: self.failed(),
            images: self.images.clone(),
            parts: vec![],
            deferred: None,
        };
        out.settle(id, &self.name, &self.input, self.status, own)
    }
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

fn status_of(item: &Value, failed: bool) -> ToolStatus {
    match item["status"].as_str() {
        Some("declined") => ToolStatus::Denied,
        Some("failed" | "errored") => ToolStatus::Failed,
        _ if failed => ToolStatus::Failed,
        _ => ToolStatus::Completed,
    }
}

pub fn tool_view(item: &Value) -> Option<ToolView> {
    match item["type"].as_str().unwrap_or("") {
        "commandExecution" => command_view(item),
        "fileChange" => file_view(item),
        "mcpToolCall" => mcp_view(item),
        "dynamicToolCall" => dynamic_view(item),
        "collabAgentToolCall" => collab_view(item),
        "subAgentActivity" => activity_view(item),
        "webSearch" => search_view(item),
        "imageView" => image_view(item),
        "imageGeneration" => picture_view(item),
        "sleep" => Some(sleep_view(item)),
        "agentMessage" | "plan" | "reasoning" | "userMessage" | "hookPrompt"
        | "functionCallOutput" | "enteredReviewMode" | "exitedReviewMode" | "contextCompaction" => {
            None
        }
        _ => None,
    }
}

pub fn typed(command: &Value) -> Value {
    let Some(whole) = command.as_str() else {
        return command.clone();
    };
    let script = whole.split_once(" -lc ").or(whole.split_once(" -c "));
    let Some((shell, script)) = script else {
        return command.clone();
    };
    let named = shell.rsplit('/').next().unwrap_or(shell);
    if !["bash", "sh", "zsh"].contains(&named) {
        return command.clone();
    }
    unquoted(script).map_or_else(|| command.clone(), Value::String)
}

fn unquoted(word: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = word.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => loop {
                match chars.next()? {
                    '\'' => break,
                    c => out.push(c),
                }
            },
            '"' => loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => match chars.next()? {
                        c @ ('"' | '\\' | '$' | '`') => out.push(c),
                        c => out.extend(['\\', c]),
                    },
                    c => out.push(c),
                }
            },
            '\\' => out.push(chars.next()?),
            c if c.is_whitespace() => return None,
            c => out.push(c),
        }
    }
    Some(out)
}

fn command_view(item: &Value) -> Option<ToolView> {
    let exit = item["exitCode"].as_i64().unwrap_or(0);
    let output = item["aggregatedOutput"].as_str().unwrap_or("").to_string();
    Some(ToolView {
        name: "Bash".into(),
        input: json!({
            "command": typed(&item["command"]),
            "cwd": item["cwd"],
        }),
        output: with_exit_code(output, exit),
        images: vec![],
        status: status_of(item, exit != 0),
        subagent: None,
    })
}

fn file_view(item: &Value) -> Option<ToolView> {
    let changes = item["changes"].clone();
    let output = changes
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| format!("Changed {}", c["path"].as_str().unwrap_or("a file")))
        .collect::<Vec<_>>()
        .join("\n");
    let all = changes.as_array().into_iter().flatten();
    let wrote = all.clone().count() > 0 && all.clone().all(|c| c["kind"]["type"] == "add");
    let mut input = json!({ "changes": changes });
    if let Some(path) = changes[0]["path"].as_str() {
        input["file_path"] = json!(path);
    }
    Some(ToolView {
        name: if wrote { "Write" } else { "Edit" }.into(),
        input,
        output,
        images: vec![],
        status: status_of(item, false),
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
        images: pictures::in_result(&result["content"]),
        status: if item["error"]["message"] == MCP_REJECTED {
            ToolStatus::Denied
        } else {
            status_of(item, !item["error"].is_null())
        },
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
        images: pictures::in_result(&item["contentItems"]),
        status: status_of(item, item["success"] == false),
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
    let status = status_of(item, false);
    let spawns = tool == "spawnAgent";
    let subagent = Subagent {
        description: description.clone(),
        prompt: prompt.clone(),
        kind: None,
        model: item["model"].as_str().map(String::from),
        effort: item["reasoningEffort"].as_str().map(String::from),
        background: status == ToolStatus::Completed,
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
        name: if spawns {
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
        images: vec![],
        status,
        subagent: spawns.then_some(subagent),
    })
}

pub fn agent_name(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?.replace('_', " ");
    let mut letters = name.trim().chars();
    let first = letters.next()?;
    Some(first.to_uppercase().chain(letters).collect())
}

fn activity_view(item: &Value) -> Option<ToolView> {
    let child = item["agentThreadId"].as_str()?;
    let spawns = match item["kind"].as_str() {
        Some("started") => true,
        Some("interacted") => false,
        _ => return None,
    };
    let name = item["agentPath"].as_str().and_then(agent_name);
    let description = name.unwrap_or_else(|| "Subagent".into());
    let subagent = Subagent {
        description: description.clone(),
        prompt: String::new(),
        kind: None,
        model: item["model"].as_str().map(String::from),
        effort: item["reasoningEffort"].as_str().map(String::from),
        background: true,
        session: Some(child.to_string()),
    };
    Some(ToolView {
        name: if spawns { "Agent" } else { "sendInput" }.into(),
        input: if spawns {
            json!({ "description": description })
        } else {
            json!({ "prompt": description, "receivers": [child] })
        },
        output: String::new(),
        images: vec![],
        status: ToolStatus::Completed,
        subagent: spawns.then_some(subagent),
    })
}

fn search_view(item: &Value) -> Option<ToolView> {
    let action = &item["action"];
    let (name, input) = match action["url"].as_str() {
        Some(url) => {
            let mut input = json!({ "url": url });
            if let Some(pattern) = action["pattern"].as_str() {
                input["pattern"] = json!(pattern);
            }
            ("WebFetch", input)
        }
        None => ("WebSearch", json!({ "query": item["query"] })),
    };
    Some(ToolView {
        name: name.into(),
        input,
        output: String::new(),
        images: vec![],
        status: ToolStatus::Completed,
        subagent: None,
    })
}

fn image_view(item: &Value) -> Option<ToolView> {
    Some(ToolView {
        name: "Read".into(),
        input: json!({ "file_path": item["path"] }),
        output: String::new(),
        images: vec![],
        status: ToolStatus::Completed,
        subagent: None,
    })
}

fn picture_view(item: &Value) -> Option<ToolView> {
    let saved = item["savedPath"].as_str();
    Some(ToolView {
        name: "GenerateImage".into(),
        input: json!({ "prompt": item["revisedPrompt"] }),
        output: match item["failure"]["type"].as_str() {
            Some("usageLimitExceeded") => "You've used up your image generation limit.".into(),
            other => other.unwrap_or_default().to_string(),
        },
        images: match saved {
            Some(path) => vec![pictures::saved_at(path)],
            None => pictures::of_base64(item["result"].as_str().unwrap_or_default()),
        },
        status: status_of(item, !item["failure"].is_null()),
        subagent: None,
    })
}

fn sleep_view(item: &Value) -> ToolView {
    ToolView {
        name: "Wait".into(),
        input: json!({ "seconds": item["durationMs"].as_f64().unwrap_or(0.0) / 1000.0 }),
        output: String::new(),
        images: vec![],
        status: ToolStatus::Completed,
        subagent: None,
    }
}

pub fn input_of_turn(turn: &Value) -> Vec<InputPart> {
    let mut out = vec![];
    for item in turn["items"].as_array().into_iter().flatten() {
        if item["type"] != "userMessage" {
            continue;
        }
        for part in item["content"]
            .as_array()
            .map_or(&[][..], |c| after_note(c))
        {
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
                    let id = e["reasoningEffort"].as_str()?;
                    Some(Choice {
                        id: id.to_string(),
                        name: corra_proto::settings::effort_name(id),
                        hint: e["description"].as_str().map(String::from),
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

pub fn windows_of(snapshot: &Value, complete: bool) -> Option<AgentUsage> {
    fn one(snap: &Value, all: &mut Vec<UsageWindow>) {
        let mut windows = vec![];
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
            let name = UsageWindow::span_label(mins, label);
            let name = match limit_name.filter(|_| limit_id != "codex") {
                Some(of) => format!("{of} · {name}"),
                None => name,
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
                blocked: used >= 100.0,
                detail: None,
            });
        }
        if !snap["rateLimitReachedType"].is_null()
            && !windows.iter().any(|w| w.blocked)
            && let Some(fullest) = windows
                .iter_mut()
                .max_by(|a, b| a.used_pct.partial_cmp(&b.used_pct).unwrap_or(Equal))
        {
            fullest.blocked = true;
        }
        all.append(&mut windows);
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
        account: None,
        agent: AgentKind::Codex,
        updated_at: now_ms(),
        windows,
        error: None,
        refreshable: false,
        complete,
    })
}
