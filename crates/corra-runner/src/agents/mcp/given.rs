use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use corra_proto::images::ImageRef;
use corra_proto::mcp::{
    AppPage, McpDef, McpError, McpReach, McpServer, PAGE_TYPE, PageRules, Progress,
};
use corra_proto::{HarnessInfo, Item, ItemBody, ThreadId, ToolStatus, mcp_tool_name};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};

use super::answer::{Fitting, read_resource};
use super::ask::{Asked, McpAnswer, McpAsk, News, Whose, ask};
use super::{Answer, Looks, Notify};
use crate::agents::SessionCtx;
use crate::agents::session::Step;

const PROMPT_TOOL: &str = "get_prompt";
const PROGRESS_EVERY: Duration = Duration::from_millis(250);
const OWN_WORDS: usize = 200;

#[derive(Clone)]
pub struct Given(Arc<Inner>);

struct Inner {
    server: McpServer,
    called: String,
    tools: Vec<Tool>,
    thread: ThreadId,
    asks: mpsc::UnboundedSender<McpAsk>,
    looks: Looks,
    folder: PathBuf,
    reach: McpReach,
    pages: Mutex<HashMap<String, (ImageRef, PageRules)>>,
}

struct Tool {
    shown: String,
    does: Does,
}

enum Does {
    Call(McpDef),
    Prompt,
}

fn shown_names(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut taken = HashSet::new();
    names
        .map(|name| {
            let plain: String = name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let more = (2..).map(|n| format!("{plain}_{n}"));
            let free = std::iter::once(plain.clone())
                .chain(more)
                .find(|n| !taken.contains(n))
                .expect("there is always a next number");
            taken.insert(free.clone());
            free
        })
        .collect()
}

fn tools_of(server: &McpServer, reach: &McpReach) -> Vec<Tool> {
    let calls = server.tools.iter().filter(|t| t.for_agents()).cloned();
    let mut does: Vec<Does> = calls.map(Does::Call).collect();
    if !server.prompts.is_empty() && !reach.prompts {
        does.push(Does::Prompt);
    }
    let names = does.iter().map(|d| match d {
        Does::Call(def) => def.name.clone(),
        Does::Prompt => PROMPT_TOOL.into(),
    });
    let names = shown_names(names);
    let all = names.into_iter().zip(does);
    all.map(|(shown, does)| Tool { shown, does }).collect()
}

fn one_line(said: &str, most: usize) -> String {
    let line = said.split_whitespace().collect::<Vec<_>>().join(" ");
    let sentence = line.find(". ").map_or(line.len(), |at| at + 1);
    let cut: String = line[..sentence].chars().take(most).collect();
    if cut.len() < sentence {
        format!("{cut}…")
    } else {
        cut
    }
}

pub fn prompt_lines(
    servers: &[McpServer],
    reach: &McpReach,
    called: impl Fn(&str) -> String,
) -> String {
    if servers.is_empty() {
        return String::new();
    }
    let mut out = "MCP servers this thread has besides Corra's own tools, each under its own name, with all its tools by name. You may not see their definitions yet: look a tool up before you first use it, and search for it when you can't call it.\n".to_string();
    for s in servers {
        let called = called(&s.name);
        let mut line = format!("- {called}");
        if let Some(title) = s.title.as_deref().filter(|t| *t != s.name) {
            line.push_str(&format!(" ({})", one_line(title, 80)));
        }
        if let Some(why) = &s.unavailable {
            line.push_str(&format!(": not available now, {why}"));
        }
        let says = s.instructions.as_deref().map(|i| one_line(i, OWN_WORDS));
        if let Some(says) = says.filter(|i| !i.is_empty()) {
            line.push_str(&format!(". It says of itself: \"{says}\""));
        }
        let names: Vec<String> = tools_of(s, reach).into_iter().map(|t| t.shown).collect();
        if !names.is_empty() {
            line.push_str(&format!(". Tools: {}", names.join(", ")));
        }
        if !s.resources.is_empty() || !s.resource_templates.is_empty() {
            line.push_str(". It has resources to read, too");
        }
        if called != s.name {
            line.push_str(&format!(
                ". Use it rather than the other server here named {}",
                s.name
            ));
        }
        out.push_str(&line);
        out.push('\n');
    }
    out
}

fn without_ui(meta: &Value) -> Option<Value> {
    let mut meta = meta.as_object()?.clone();
    meta.retain(|k, _| k != "ui" && !k.starts_with("ui/"));
    (!meta.is_empty()).then_some(Value::Object(meta))
}

fn said(text: impl Into<String>, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text.into() }], "isError": is_error })
}

impl Tool {
    fn definition(&self, server: &McpServer, reach: &McpReach) -> Value {
        let def = match &self.does {
            Does::Call(def) => def,
            Does::Prompt => return self.prompt_definition(server),
        };
        let mut out: Map<String, Value> = def.rest.clone();
        out.insert("name".into(), json!(self.shown));
        if !out.get("inputSchema").is_some_and(Value::is_object) {
            out.insert("inputSchema".into(), json!({ "type": "object" }));
        }
        if !reach.structured {
            out.remove("outputSchema");
        }
        out.remove("execution");
        if let Some(meta) = out.remove("_meta").as_ref().and_then(without_ui) {
            out.insert("_meta".into(), meta);
        }
        Value::Object(out)
    }

    fn prompt_definition(&self, server: &McpServer) -> Value {
        let prompts: Vec<String> = server
            .prompts
            .iter()
            .map(|p| {
                let args = p.get("arguments").as_array().into_iter().flatten();
                let args: Vec<String> = args
                    .filter_map(|a| {
                        let name = a["name"].as_str()?;
                        let optional = if a["required"] == true { "" } else { "?" };
                        Some(format!("{name}{optional}"))
                    })
                    .collect();
                let about = p.get("description").as_str().unwrap_or_default();
                format!("{}({}) {about}", p.name, args.join(", "))
            })
            .collect();
        let names: Vec<&str> = server.prompts.iter().map(|p| p.name.as_str()).collect();
        json!({
            "name": self.shown,
            "description": format!("Gets one of the prompts {} has ready, filled in, to follow as if the user had written it. Prompts:\n{}", server.shown_as(), prompts.join("\n")),
            "annotations": { "readOnlyHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "enum": names },
                    "arguments": { "type": "object", "additionalProperties": { "type": "string" } },
                },
                "required": ["name"],
            },
        })
    }
}

fn prompt_as_result(prompt: &Value) -> Value {
    let messages = prompt["messages"].as_array().cloned().unwrap_or_default();
    let alone = messages.iter().all(|m| m["role"] == "user");
    let mut content = vec![];
    for m in messages {
        if !alone {
            let role = m["role"].as_str().unwrap_or("user");
            content.push(json!({ "type": "text", "text": format!("[{role}]") }));
        }
        content.push(m["content"].clone());
    }
    json!({ "content": content })
}

impl Given {
    pub fn of(ctx: &SessionCtx, server: McpServer, looks: Looks) -> Given {
        let folder = crate::paths::upload_dir(ctx.spec.thread);
        let called = super::called(ctx, &server.name);
        Given::new(
            ctx.spec.thread,
            server,
            called,
            ctx.mcp.clone(),
            looks,
            folder,
        )
    }

    pub(super) fn new(
        thread: ThreadId,
        server: McpServer,
        called: String,
        asks: mpsc::UnboundedSender<McpAsk>,
        looks: Looks,
        folder: PathBuf,
    ) -> Given {
        let reach = HarnessInfo::of(looks.agent).mcp;
        Given(Arc::new(Inner {
            tools: tools_of(&server, &reach),
            server,
            called,
            thread,
            asks,
            looks,
            folder,
            reach,
            pages: Mutex::default(),
        }))
    }

    pub fn name(&self) -> &str {
        &self.0.called
    }

    fn ask(&self, turn: &str, method: &str, params: Value) -> Asked {
        let whose = Whose {
            thread: self.0.thread,
            turn: turn.into(),
            server: self.0.server.name.clone(),
        };
        ask(&self.0.asks, whose, method, params)
    }

    pub fn answer(&self, msg: &Value, turn: impl FnOnce() -> String, notify: Notify) -> Answer {
        let Some(id) = msg.get("id").filter(|v| !v.is_null()).cloned() else {
            return Answer::Nothing;
        };
        let now =
            |result: Value| Answer::Now(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
        let s = &self.0.server;
        let params = &msg["params"];
        let listed = |list: &[McpDef]| list.iter().map(|d| json!(d)).collect::<Vec<_>>();
        match msg["method"].as_str().unwrap_or_default() {
            "initialize" => {
                let version = params["protocolVersion"].as_str().unwrap_or("2025-06-18");
                let mut can = json!({ "tools": {} });
                if !s.resources.is_empty() || !s.resource_templates.is_empty() {
                    can["resources"] = json!({});
                }
                if !s.prompts.is_empty() {
                    can["prompts"] = json!({});
                }
                let mut hello = json!({
                    "protocolVersion": version,
                    "capabilities": can,
                    "serverInfo": { "name": s.name, "title": s.shown_as(), "version": env!("CARGO_PKG_VERSION") },
                });
                if let Some(said) = &s.instructions {
                    hello["instructions"] = json!(said);
                }
                now(hello)
            }
            "ping" => now(json!({})),
            "tools/list" => {
                let all = self.0.tools.iter();
                let all: Vec<Value> = all.map(|t| t.definition(s, &self.0.reach)).collect();
                now(json!({ "tools": all }))
            }
            "resources/list" => now(json!({ "resources": listed(&s.resources) })),
            "resources/templates/list" => {
                now(json!({ "resourceTemplates": listed(&s.resource_templates) }))
            }
            "prompts/list" => now(json!({ "prompts": listed(&s.prompts) })),
            method @ ("resources/read" | "prompts/get") => {
                let mut params = params.clone();
                if let Some(fields) = params.as_object_mut() {
                    fields.remove("_meta");
                }
                let asked = self.ask(&turn(), method, params);
                let (me, reads) = (self.clone(), method == "resources/read");
                Answer::Later(Box::pin(async move {
                    match asked.answer().await {
                        Ok(v) if reads => {
                            json!({ "jsonrpc": "2.0", "id": id, "result": read_resource(v, &me.0.folder).await })
                        }
                        Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
                        Err(e) => {
                            let message = me.why(&e);
                            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": e.code, "message": message } })
                        }
                    }
                }))
            }
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default();
                let Some(at) = self.0.tools.iter().position(|t| t.shown == name) else {
                    let here: Vec<&str> = self.0.tools.iter().map(|t| t.shown.as_str()).collect();
                    let text = format!(
                        "There is no tool {name}. The tools here: {}.",
                        here.join(", ")
                    );
                    return now(said(text, true));
                };
                let step = Step {
                    call: call_id(&params["_meta"]),
                    name: mcp_tool_name(&s.name, name),
                    input: Some(&params["arguments"])
                        .filter(|a| a.is_object())
                        .map_or_else(|| json!({}), Value::clone),
                };
                let (me, turn) = (self.clone(), turn());
                Answer::Later(Box::pin(async move {
                    let result = me.call(at, step, turn, notify).await;
                    json!({ "jsonrpc": "2.0", "id": id, "result": result })
                }))
            }
            other => Answer::Now(
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": McpError::UNKNOWN, "message": format!("no method {other}") } }),
            ),
        }
    }

    fn why(&self, e: &McpError) -> String {
        if e.code == McpError::REFUSED {
            format!(
                "{} isn't available: {}",
                self.0.server.shown_as(),
                e.message
            )
        } else {
            e.message.clone()
        }
    }

    async fn call(&self, at: usize, step: Step, turn: String, notify: Notify) -> Value {
        let tool = &self.0.tools[at];
        let (method, params) = match &tool.does {
            Does::Call(def) => (
                "tools/call",
                json!({ "name": def.name, "arguments": step.input }),
            ),
            Does::Prompt => (
                "prompts/get",
                json!({ "name": step.input["name"], "arguments": step.input["arguments"].as_object().cloned().unwrap_or_default() }),
            ),
        };
        let page = match &tool.does {
            Does::Call(def) => def.page().map(|uri| self.show_page(def, uri, &step, &turn)),
            Does::Prompt => None,
        };
        let answer = self
            .hear(self.ask(&turn, method, params), &step, &turn, &notify)
            .await;
        let result = match (answer, &tool.does) {
            (Ok(v), Does::Call(_)) => v,
            (Ok(v), Does::Prompt) => prompt_as_result(&v),
            (Err(e), _) => said(self.why(&e), true),
        };
        if let Some(page) = page
            && page.send(result.clone()).is_err()
        {
            tracing::debug!("a page wasn't shown, so its result has nowhere to go");
        }
        let fitting = Fitting::new(&self.0.looks, &self.0.reach, &self.0.folder);
        let fitted = fitting.fit(result).await;
        let result = fitted.result.clone();
        self.0.looks.out.park_answer(step, fitted);
        result
    }

    async fn hear(&self, mut asked: Asked, step: &Step, turn: &str, notify: &Notify) -> McpAnswer {
        let mut told: Option<Instant> = None;
        let mut waiting: Option<Progress> = None;
        loop {
            let due = told.map(|at| at + PROGRESS_EVERY);
            let pause = async {
                match due {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::ready(()).await,
                }
            };
            tokio::select! {
                biased;
                news = asked.next() => match news {
                    News::Answer(answer) => return answer,
                    News::Progress(now) => waiting = Some(now),
                },
                () = pause, if waiting.is_some() => {
                    if let Some(now) = waiting.take() {
                        told = Some(Instant::now());
                        notify.progress(&now);
                        self.0.looks.out.progress(step, turn, now);
                    }
                }
            }
        }
    }

    fn show_page(
        &self,
        def: &McpDef,
        uri: &str,
        step: &Step,
        turn: &str,
    ) -> oneshot::Sender<Value> {
        let (tx, rx) = oneshot::channel::<Value>();
        let (me, uri, turn) = (self.clone(), uri.to_string(), turn.to_string());
        let (tool, title) = (
            def.name.clone(),
            def.get("title").as_str().map(String::from),
        );
        let input = step.input.clone();
        tokio::spawn(async move {
            let (html, rules) = match me.page(&uri, &turn).await {
                Ok(page) => page,
                Err(e) => {
                    return tracing::warn!("couldn't read the page {uri} to show it: {e:#}");
                }
            };
            let id = format!("app-{}", uuid::Uuid::now_v7());
            let item = |page: &AppPage| Item {
                id: id.clone(),
                parent: None,
                body: ItemBody::App {
                    page: Box::new(page.clone()),
                },
            };
            let mut page = AppPage {
                server: me.0.server.name.clone(),
                instance: me.0.server.instance,
                tool,
                title,
                uri,
                html,
                rules,
                input,
                result: None,
                status: ToolStatus::Running,
            };
            let out = &me.0.looks.out;
            out.started(turn.clone(), item(&page));
            page.status = ToolStatus::Failed;
            if let Ok(result) = rx.await {
                if result["isError"] != true {
                    page.status = ToolStatus::Completed;
                }
                match me.keep(result.to_string().as_bytes(), "application/json") {
                    Ok(file) => page.result = Some(file),
                    Err(e) => tracing::warn!("couldn't keep what a page is to show: {e:#}"),
                }
            }
            out.completed(turn, item(&page));
        });
        tx
    }

    fn keep(&self, bytes: &[u8], media_type: &str) -> Result<ImageRef> {
        Ok(ImageRef {
            media_type: media_type.into(),
            sha256: self.0.looks.shelf.put(bytes)?,
            size: bytes.len() as u64,
            name: None,
            width: None,
            height: None,
            path: None,
            thumb: None,
        })
    }

    async fn page(&self, uri: &str, turn: &str) -> Result<(ImageRef, PageRules)> {
        if let Some(known) = self.0.pages.lock().unwrap().get(uri) {
            return Ok(known.clone());
        }
        let read = self
            .ask(turn, "resources/read", json!({ "uri": uri }))
            .answer();
        let read = read.await?;
        let c = &read["contents"][0];
        let kind = c["mimeType"].as_str().unwrap_or_default().replace(' ', "");
        if kind != PAGE_TYPE {
            bail!("it is {kind}, not {PAGE_TYPE}");
        }
        let html = match (c["text"].as_str(), c["blob"].as_str()) {
            (Some(text), _) => text.as_bytes().to_vec(),
            (None, Some(blob)) => {
                use base64::Engine;
                base64::engine::general_purpose::STANDARD.decode(blob)?
            }
            (None, None) => return Err(anyhow!("it has no content")),
        };
        let declared = self.0.server.resources.iter();
        let declared = declared
            .filter(|r| r.get("uri") == uri)
            .map(|r| &r.get("_meta")["ui"]);
        let own = &c["_meta"]["ui"];
        let ui = std::iter::once(own)
            .chain(declared)
            .find(|ui| ui.is_object())
            .unwrap_or(&Value::Null);
        let page = (self.keep(&html, PAGE_TYPE)?, PageRules::of(ui));
        let mut pages = self.0.pages.lock().unwrap();
        pages.insert(uri.to_string(), page.clone());
        Ok(page)
    }
}

fn call_id(meta: &Value) -> Option<String> {
    ["claudecode/toolUseId", "callId"]
        .iter()
        .find_map(|k| meta[*k].as_str())
        .map(String::from)
}
