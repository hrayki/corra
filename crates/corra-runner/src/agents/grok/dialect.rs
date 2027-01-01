use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use corra_proto::{AgentKind, HarnessInfo};
use serde_json::{Value, json};

use super::spend::{Spent, spent_of};
use super::{store, tools};
use crate::agents::acp::{Dialect, Heard};
use crate::agents::codex::edits::stay_in;

const ASKS: &str = "default";
const EDITS: &str = "acceptEdits";
const PLAN: &str = "plan";
const AUTO: &str = "auto";
const BYPASS: &str = "bypassPermissions";
const KEY_METHOD: &str = "xai.api_key";
const OTHER_KEY: &str = "~/.grok/config.toml has a model with a key of its own, which Grok Build would use instead of your Grok plan. Take that model out, or turn off the hub's logins for this computer";
const OWN_WORDS: [&str; 2] = [
    "This session's model wasn't recorded",
    "This session was started in",
];

enum Sent {
    Init,
    Open { fresh: bool },
    Prompt,
    Steer(String),
}

enum Wait {
    Nothing,
    SpentBefore,
    Spent {
        then: Option<Value>,
        used: u64,
    },
    Compacted {
        then: Value,
    },
    Forked {
        id: Value,
        params: Value,
    },
    Opened {
        id: Value,
        session: String,
        at: Option<String>,
    },
    Points {
        id: Value,
        session: String,
        at: String,
        opened: Value,
    },
    Rewound {
        id: Value,
        opened: Value,
    },
}

enum Asked {
    Question(Vec<Value>),
    Form,
    Plan,
}

struct Command {
    task: String,
    session: String,
    title: String,
    shown: bool,
}

pub struct Grok {
    on_plan: bool,
    compact_at: Option<u64>,
    roots: Vec<PathBuf>,
    session: String,
    mode: String,
    planning: bool,
    model: String,
    windows: HashMap<String, u64>,
    next: u64,
    sent: HashMap<u64, Sent>,
    waits: HashMap<String, Wait>,
    asked: HashMap<String, Asked>,
    prompting: usize,
    steers: HashMap<String, Value>,
    children: HashMap<String, String>,
    models: HashMap<String, (String, String)>,
    shown: HashSet<String>,
    commands: Vec<Command>,
    anchor: String,
    message: u64,
    compacting: Option<String>,
    spent: Spent,
}

fn response(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn inner(result: &Value) -> &Value {
    result.get("result").unwrap_or(result)
}

fn prompt_of(session: &str, text: &str) -> Value {
    json!({ "sessionId": session, "prompt": [{ "type": "text", "text": text }] })
}

impl Grok {
    pub fn new(on_plan: bool, compact_at: Option<u64>) -> Grok {
        Grok {
            on_plan,
            compact_at,
            roots: vec![],
            session: String::new(),
            mode: ASKS.into(),
            planning: false,
            model: String::new(),
            windows: HashMap::new(),
            next: 0,
            sent: HashMap::new(),
            waits: HashMap::new(),
            asked: HashMap::new(),
            prompting: 0,
            steers: HashMap::new(),
            children: HashMap::new(),
            models: HashMap::new(),
            shown: HashSet::new(),
            commands: vec![],
            anchor: String::new(),
            message: 0,
            compacting: None,
            spent: Spent::new(),
        }
    }

    fn ask(&mut self, method: &str, params: Value, wait: Wait) -> Value {
        self.next += 1;
        let id = format!("corra-{}", self.next);
        self.waits.insert(id.clone(), wait);
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
    }

    fn update(&self, update: Value) -> Value {
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": self.session, "update": update },
        })
    }

    fn opens(&mut self, params: &mut Value) -> Option<String> {
        let dirs = params["additionalDirectories"].as_array();
        self.roots = [&params["cwd"]]
            .into_iter()
            .chain(dirs.into_iter().flatten())
            .filter_map(|d| d.as_str().map(PathBuf::from))
            .collect();
        let params = params.as_object_mut()?;
        params.remove("additionalDirectories");
        let said = params.remove("systemPrompt")?;
        said["content"][0]["text"].as_str().map(String::from)
    }

    fn reopens(&mut self, params: &mut Value) {
        let rules = self.opens(params);
        let session = params["sessionId"].as_str().unwrap_or_default();
        self.session = session.to_string();
        if let Err(e) = store::fit(
            session,
            self.roots.get(..1).unwrap_or_default(),
            rules.as_deref(),
        ) {
            tracing::warn!("couldn't fit a Grok Build session to this thread: {e:#}");
        }
    }

    fn set_mode(&mut self, msg: Value) -> Vec<Value> {
        let wanted = msg["params"]["modeId"].as_str().unwrap_or(ASKS).to_string();
        self.planning = wanted == PLAN;
        self.mode = if self.planning { ASKS.into() } else { wanted };
        let approves = match self.mode.as_str() {
            BYPASS => "always-approve",
            AUTO => "auto",
            _ => "ask",
        };
        let told = json!({
            "jsonrpc": "2.0",
            "method": "_x.ai/yolo_mode_changed",
            "params": {
                "sessionId": msg["params"]["sessionId"],
                "yolo_mode": self.mode == BYPASS,
                "auto_mode": self.mode == AUTO,
                "permission_mode": approves,
            },
        });
        let mut msg = msg;
        msg["params"]["modeId"] = json!(if self.planning { PLAN } else { ASKS });
        vec![told, msg]
    }

    fn cancel(&mut self, msg: Value) -> Vec<Value> {
        let session = msg["params"]["sessionId"].as_str().unwrap_or_default();
        if self.children.contains_key(session) {
            let child = json!({ "subagentId": session });
            return vec![self.ask("_x.ai/subagent/cancel", child, Wait::Nothing)];
        }
        let waiting: Vec<String> = self.steers.keys().cloned().collect();
        let mut out: Vec<Value> = waiting
            .into_iter()
            .map(|id| {
                let steer = json!({ "sessionId": self.session, "interjectionId": id });
                self.ask("_x.ai/interject/withdraw", steer, Wait::Nothing)
            })
            .collect();
        out.push(msg);
        out
    }

    fn steer(&mut self, msg: &Value) -> Vec<Value> {
        let (id, content) = (msg["id"].clone(), msg["params"]["prompt"].clone());
        let texts = content.as_array().into_iter().flatten();
        let text: Vec<&str> = texts.filter_map(|c| c["text"].as_str()).collect();
        let steer = uuid::Uuid::now_v7().to_string();
        let params = json!({
            "sessionId": msg["params"]["sessionId"],
            "text": text.join("\n"),
            "content": content,
            "interjectionId": steer,
        });
        self.steers.insert(steer.clone(), id.clone());
        if let Some(rpc) = id.as_u64() {
            self.sent.insert(rpc, Sent::Steer(steer));
        }
        vec![json!({ "jsonrpc": "2.0", "id": id, "method": "_x.ai/interject", "params": params })]
    }

    fn fork(&mut self, msg: &Value) -> Value {
        let params = msg["params"].clone();
        let copy = json!({
            "sourceSessionId": params["sessionId"],
            "sourceCwd": params["cwd"],
            "newCwd": params["cwd"],
        });
        let id = msg["id"].clone();
        self.ask("_x.ai/session/fork", copy, Wait::Forked { id, params })
    }

    fn answer(&mut self, msg: Value) -> Value {
        let Some(asked) = self.asked.remove(&msg["id"].to_string()) else {
            return msg;
        };
        let said = &msg["result"];
        let result = match asked {
            Asked::Question(questions) => tools::answers(&questions, said),
            Asked::Form => json!({ "outcome": said["action"], "content": said["content"] }),
            Asked::Plan if said["outcome"]["optionId"] == "approved" => {
                self.mode = EDITS.into();
                json!({ "outcome": "approved" })
            }
            Asked::Plan => json!({ "outcome": "cancelled" }),
        };
        response(&msg["id"], result)
    }

    fn learn(&mut self, result: &mut Value) {
        let models = result["_meta"]["modelState"].take();
        for state in [&models, &result["models"]] {
            for m in state["availableModels"].as_array().into_iter().flatten() {
                if let (Some(id), Some(window)) = (
                    m["modelId"].as_str(),
                    m["_meta"]["totalContextTokens"].as_u64(),
                ) {
                    self.windows.insert(id.to_string(), window);
                }
            }
            if let Some(now) = state["currentModelId"].as_str() {
                self.model = now.to_string();
            }
        }
        if result["modes"].is_object() {
            let modes: Vec<Value> = HarnessInfo::of(AgentKind::Grok)
                .modes
                .iter()
                .map(|m| json!({ "id": m.id, "name": m.name, "description": m.hint }))
                .collect();
            result["modes"] = json!({ "availableModes": modes });
        }
    }

    fn opened(&mut self, fresh: bool, mut msg: Value) -> Heard {
        self.learn(&mut msg["result"]);
        if fresh {
            self.session = msg["result"]["sessionId"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            return Heard::pass(msg);
        }
        Heard {
            pass: vec![msg],
            send: vec![self.spent_before()],
        }
    }

    fn spent_before(&mut self) -> Value {
        let session = json!({ "sessionId": self.session });
        self.ask("_x.ai/session/usage", session, Wait::SpentBefore)
    }

    fn spending(&mut self, then: Option<Value>, used: u64) -> Value {
        let session = json!({ "sessionId": self.session });
        self.ask("_x.ai/session/usage", session, Wait::Spent { then, used })
    }

    fn replied(&mut self, msg: Value) -> Heard {
        self.prompting = self.prompting.saturating_sub(1);
        let used = msg["result"]["_meta"]["totalTokens"].as_u64().unwrap_or(0);
        Heard::send(self.spending(Some(msg), used))
    }

    fn context(&self, used: u64) -> Value {
        json!({ "sessionUpdate": "usage_update", "used": used, "size": self.windows.get(&self.model) })
    }

    fn counted(&mut self, result: &Value, then: Option<Value>, used: u64) -> Heard {
        let mut out = Heard::default();
        let mut update = if used > 0 {
            self.context(used)
        } else {
            json!({ "sessionUpdate": "usage_update" })
        };
        let now = spent_of(result);
        update["usage"] = now.since(&self.spent);
        if result["usage"].is_object() {
            self.spent = now;
        }
        out.pass.push(self.update(update));
        let Some(reply) = then else { return out };
        let full = self.compact_at.is_some_and(|size| used >= size);
        if full && reply["result"]["stopReason"] == "end_turn" {
            let compact = prompt_of(&self.session, "/compact");
            let wait = Wait::Compacted { then: reply };
            out.send.push(self.ask("session/prompt", compact, wait));
        } else {
            out.pass.push(plain_error(reply));
        }
        out
    }

    fn heard_back(&mut self, wait: Wait, mut msg: Value) -> Heard {
        let failed = |id: Value| {
            let mut error = plain_error(msg.clone());
            error["id"] = id;
            Heard::pass(error)
        };
        let refused = msg.get("error").is_some();
        match wait {
            Wait::Nothing => {
                if refused {
                    tracing::debug!("Grok Build refused a request: {}", msg["error"]);
                }
                Heard::default()
            }
            Wait::SpentBefore => {
                self.spent = spent_of(&msg["result"]);
                Heard::default()
            }
            Wait::Spent { then, used } => self.counted(&msg["result"], then, used),
            Wait::Compacted { then } => Heard::pass(then),
            Wait::Forked { id, .. } | Wait::Opened { id, .. } | Wait::Rewound { id, .. }
                if refused =>
            {
                failed(id)
            }
            Wait::Points { id, .. } if refused => failed(id),
            Wait::Forked { id, mut params } => {
                let session = msg["result"]["newSessionId"].as_str().unwrap_or_default();
                let session = session.to_string();
                let at = params["_meta"]["fork"]["at"].as_str().map(String::from);
                params["sessionId"] = json!(session);
                self.reopens(&mut params);
                Heard::send(self.ask("session/resume", params, Wait::Opened { id, session, at }))
            }
            Wait::Opened { id, session, at } => {
                self.learn(&mut msg["result"]);
                let mut opened = msg["result"].take();
                opened["sessionId"] = json!(session);
                let Some(at) = at else {
                    return Heard {
                        pass: vec![response(&id, opened)],
                        send: vec![self.spent_before()],
                    };
                };
                let of = json!({ "sessionId": session });
                let wait = Wait::Points {
                    id,
                    session,
                    at,
                    opened,
                };
                Heard::send(self.ask("_x.ai/rewind/points", of, wait))
            }
            Wait::Points {
                id,
                session,
                at,
                opened,
            } => {
                let prompt = at.split(':').next().unwrap_or_default();
                let points = msg["result"]["rewind_points"].as_array();
                let last = points
                    .into_iter()
                    .flatten()
                    .filter(|p| p["messageId"] == prompt);
                let next = last.filter_map(|p| p["prompt_index"].as_u64()).next_back();
                let all = points.map_or(0, |p| p.len() as u64);
                match next.map(|n| n + 1) {
                    Some(to) if to < all => {
                        let to = json!({
                            "sessionId": session,
                            "targetPromptIndex": to,
                            "mode": "conversation_only",
                            "force": true,
                        });
                        let wait = Wait::Rewound { id, opened };
                        Heard::send(self.ask("_x.ai/rewind/execute", to, wait))
                    }
                    Some(_) => self.rewound(&id, opened),
                    None => Heard::pass(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32602, "message": "Grok Build no longer has that message" },
                    })),
                }
            }
            Wait::Rewound { id, opened } => {
                if inner(&msg["result"])["success"] == false {
                    let why = inner(&msg["result"])["error"]
                        .as_str()
                        .unwrap_or("it didn't say why");
                    return Heard::pass(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32603, "message": why },
                    }));
                }
                self.rewound(&id, opened)
            }
        }
    }

    fn rewound(&mut self, id: &Value, opened: Value) -> Heard {
        Heard {
            pass: vec![response(id, opened)],
            send: vec![self.spent_before()],
        }
    }

    fn back(&mut self, msg: Value) -> Heard {
        if let Some(wait) = msg["id"].as_str().and_then(|id| self.waits.remove(id)) {
            return self.heard_back(wait, msg);
        }
        let Some(sent) = msg["id"].as_u64().and_then(|id| self.sent.remove(&id)) else {
            return Heard::pass(msg);
        };
        let failed = msg.get("error").is_some();
        match sent {
            Sent::Init if !failed => Heard::pass(self.initialized(msg)),
            Sent::Open { fresh } if !failed => self.opened(fresh, msg),
            Sent::Prompt => self.replied(msg),
            Sent::Steer(steer) if failed => {
                self.steers.remove(&steer);
                Heard::pass(plain_error(msg))
            }
            Sent::Steer(_) => Heard::default(),
            Sent::Init | Sent::Open { .. } => Heard::pass(plain_error(msg)),
        }
    }

    fn initialized(&mut self, mut msg: Value) -> Value {
        let result = &mut msg["result"];
        let ways = result["authMethods"].as_array();
        let other_key = ways.into_iter().flatten().any(|w| w["id"] == KEY_METHOD);
        if self.on_plan && other_key {
            return json!({
                "jsonrpc": "2.0",
                "id": msg["id"],
                "error": { "code": -32000, "message": OTHER_KEY },
            });
        }
        let version = result["_meta"]["agentVersion"].take();
        self.learn(result);
        result["agentInfo"] = json!({ "name": "Grok Build", "version": version });
        let can = &mut result["agentCapabilities"]["sessionCapabilities"];
        can["fork"] = json!({});
        can["systemPrompt"] = json!({});
        result["_meta"]["steering"] = json!({ "supported": true });
        msg
    }

    fn permission(&mut self, msg: Value) -> Heard {
        let call = &msg["params"]["toolCall"];
        let edit = call["kind"] == "edit" && self.mode == EDITS && !self.planning;
        let path = call["rawInput"]["file_path"]
            .as_str()
            .or_else(|| call["_meta"]["x.ai/tool"]["input"]["path"].as_str());
        if edit && stay_in(&json!([{ "path": path }]), &self.roots) {
            let options = msg["params"]["options"].as_array();
            let yes = options
                .into_iter()
                .flatten()
                .find(|o| o["kind"] == "allow_once");
            if let Some(yes) = yes {
                let picked =
                    json!({ "outcome": { "outcome": "selected", "optionId": yes["optionId"] } });
                return Heard::send(response(&msg["id"], picked));
            }
        }
        let mut msg = msg;
        tools::translate(&mut msg["params"]["toolCall"]);
        msg["params"]["sessionId"] = json!(self.session);
        Heard::pass(msg)
    }

    fn question(&mut self, msg: &Value) -> Heard {
        let questions = msg["params"]["questions"].as_array().cloned();
        let questions = questions.unwrap_or_default();
        let form = json!({
            "sessionId": self.session,
            "mode": "form",
            "message": "",
            "requestedSchema": tools::form(&questions),
        });
        let id = msg["id"].clone();
        self.asked
            .insert(id.to_string(), Asked::Question(questions));
        Heard::pass(
            json!({ "jsonrpc": "2.0", "id": id, "method": "elicitation/create", "params": form }),
        )
    }

    fn plan(&mut self, msg: &Value) -> Heard {
        let plan = msg["params"]["planContent"].as_str().unwrap_or_default();
        let id = msg["id"].clone();
        self.asked.insert(id.to_string(), Asked::Plan);
        let params = json!({
            "sessionId": self.session,
            "toolCall": {
                "toolCallId": msg["params"]["toolCallId"],
                "kind": "switch_mode",
                "rawInput": { "plan": tools::plan_text(plan) },
            },
            "options": [
                { "optionId": "approved", "kind": "allow_once", "name": "Approve" },
                { "optionId": "cancelled", "kind": "reject_once", "name": "Keep planning" },
            ],
        });
        Heard::pass(
            json!({ "jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": params }),
        )
    }

    fn said(&mut self, sid: &str, mut msg: Value) -> Heard {
        let replayed = msg["params"]["_meta"]["isReplay"] == true;
        let prompt = msg["params"]["_meta"]["promptId"]
            .as_str()
            .map(String::from);
        let ours = sid == self.session;
        let kind = msg["params"]["update"]["sessionUpdate"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let mut out = Heard::default();
        if !ours && self.shown.insert(sid.to_string()) {
            let child = json!({
                "sessionUpdate": "subagent_update",
                "sessionId": sid,
                "title": self.children.entry(sid.to_string()).or_default(),
                "state": { "state": "running" },
            });
            out.pass.push(self.update(child));
        }
        match kind.as_str() {
            "agent_message_chunk" | "agent_thought_chunk" if ours => {
                let text = msg["params"]["update"]["content"]["text"]
                    .as_str()
                    .unwrap_or("");
                if prompt.is_none()
                    && !replayed
                    && OWN_WORDS.iter().any(|w| text.trim().starts_with(w))
                {
                    return out;
                }
                if let Some(p) = prompt.filter(|p| uuid::Uuid::parse_str(p).is_ok()) {
                    self.at(&p);
                }
                msg["params"]["update"]["messageId"] =
                    json!(format!("{}:{}", self.anchor, self.message));
            }
            "user_message_chunk" if ours => {
                let update = &mut msg["params"]["update"];
                if let Some(id) = update["_meta"]["messageId"].as_str().map(String::from) {
                    self.at(&id);
                }
                let text = update["content"]["text"].as_str().unwrap_or_default();
                if text.starts_with("<system_notification>") {
                    update["content"]["annotations"] = json!({ "audience": ["assistant"] });
                }
            }
            "tool_call" | "tool_call_update" => {
                if ours {
                    self.message += 1;
                }
                let update = &mut msg["params"]["update"];
                let ended = tools::translate(update);
                let id = update["toolCallId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                out.pass.push(msg);
                if ended
                    && let Some(c) = self.commands.iter_mut().find(|c| c.task == id && !c.shown)
                {
                    c.shown = true;
                    out.pass.push(self.background());
                }
                return out;
            }
            "current_mode_update" => {
                self.planning = msg["params"]["update"]["currentModeId"] == PLAN;
                let now = if self.planning {
                    PLAN
                } else {
                    self.mode.as_str()
                };
                msg["params"]["update"]["currentModeId"] = json!(now);
            }
            "config_option_update" => {
                let options = msg["params"]["update"]["configOptions"].as_array();
                let model = options.into_iter().flatten().find(|o| o["id"] == "model");
                if let Some(now) = model.and_then(|o| o["currentValue"].as_str()) {
                    self.model = now.to_string();
                }
            }
            _ => {}
        }
        out.pass.push(msg);
        out
    }

    fn at(&mut self, prompt: &str) {
        if self.anchor != prompt {
            self.anchor = prompt.to_string();
            self.message += 1;
        }
    }

    fn background(&self) -> Value {
        let shown = self.commands.iter().filter(|c| c.shown);
        let list: Vec<Value> = shown
            .map(|c| json!({ "type": "tool_call", "toolCallId": c.task, "title": c.title }))
            .collect();
        self.update(json!({ "sessionUpdate": "commands_update", "background": list }))
    }

    fn told(&mut self, msg: &Value) -> Heard {
        let (sid, u) = (&msg["params"]["sessionId"], &msg["params"]["update"]);
        let text = |k: &str| u[k].as_str().unwrap_or_default().to_string();
        let mut out = Heard::default();
        match u["sessionUpdate"].as_str().unwrap_or("") {
            "task_backgrounded" => self.commands.push(Command {
                task: text("tool_call_id"),
                session: sid.as_str().unwrap_or_default().to_string(),
                title: text("command"),
                shown: false,
            }),
            "task_completed" => {
                let task = u["task_snapshot"]["task_id"].as_str().unwrap_or_default();
                self.commands.retain(|c| c.task != task);
                out.pass.push(self.background());
            }
            "subagent_finished" => {
                let stop = if u["status"] == "failed" {
                    "error"
                } else {
                    "end_turn"
                };
                let id = u["child_session_id"].as_str().unwrap_or_default();
                let told = u["tokens_used"].as_u64().filter(|n| *n > 0);
                let about = self.models.get(id);
                let child = json!({
                    "sessionUpdate": "subagent_update",
                    "sessionId": id,
                    "state": { "state": "idle", "stopReason": stop },
                    "spent": {
                        "model": about.map(|a| &a.0),
                        "kind": about.map(|a| &a.1),
                        "tokens": super::store::context_of(id).or(told),
                        "toolUses": u["tool_calls"],
                        "durationMs": u["duration_ms"],
                    },
                });
                out.pass.push(self.update(child));
            }
            "subagent_spawned" => {
                if let Some(child) = u["child_session_id"].as_str() {
                    self.children.insert(child.to_string(), text("description"));
                    let about = (text("model"), text("subagent_type"));
                    self.models.insert(child.to_string(), about);
                }
            }
            "auto_compact_started" if *sid == self.session => {
                let id = uuid::Uuid::now_v7().to_string();
                if let Some(used) = u["tokens_used"].as_u64().filter(|n| *n > 0) {
                    out.pass.push(self.update(self.context(used)));
                }
                out.pass.push(self.compaction(&id, "in_progress", None));
                self.compacting = Some(id);
            }
            "auto_compact_completed" if *sid == self.session => {
                let id = self
                    .compacting
                    .take()
                    .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
                out.pass.push(self.compaction(&id, "completed", None));
                let before = u["tokens_before"].as_u64().unwrap_or(u64::MAX);
                let after = u["tokens_after"].as_u64();
                if let Some(used) = after.filter(|n| *n > 0 && *n < before) {
                    out.pass.push(self.update(self.context(used)));
                }
            }
            what @ ("auto_compact_failed" | "auto_compact_cancelled") if *sid == self.session => {
                if let Some(id) = self.compacting.take() {
                    let status = what.trim_start_matches("auto_compact_");
                    out.pass
                        .push(self.compaction(&id, status, u["error"].as_str()));
                }
            }
            "retry_state" if *sid == self.session => {
                let told =
                    json!({ "sessionUpdate": "session_info_update", "_meta": { "retry": u } });
                out.pass.push(self.update(told));
            }
            "turn_completed" if *sid == self.session && self.prompting == 0 => {
                out.send.push(self.spending(None, 0));
            }
            _ => {}
        }
        out
    }

    fn compaction(&self, id: &str, status: &str, error: Option<&str>) -> Value {
        self.update(json!({
            "sessionUpdate": "compaction_update",
            "compactionId": id,
            "status": status,
            "error": error,
        }))
    }

    fn settled(&mut self, params: &Value) -> Heard {
        let steer = params["interjectionId"].as_str().unwrap_or_default();
        let Some(id) = self.steers.remove(steer) else {
            return Heard::default();
        };
        let outcome = if params["state"] == "cancelled" {
            "withdrawn"
        } else {
            self.at(steer);
            "delivered"
        };
        Heard::pass(response(&id, json!({ "outcome": outcome })))
    }
}

fn plain_error(mut msg: Value) -> Value {
    let Some(error) = msg.get_mut("error") else {
        return msg;
    };
    let data = &error["data"];
    let said = data.as_str().or_else(|| data["message"].as_str());
    if let Some(said) = said.map(|s| s.split("\n\n").next().unwrap_or(s).trim().to_string())
        && !said.is_empty()
        && error["code"] != -32000
    {
        error["message"] = json!(said);
    }
    msg
}

impl Dialect for Grok {
    fn say(&mut self, mut msg: Value) -> Vec<Value> {
        let Some(method) = msg["method"].as_str().map(String::from) else {
            return vec![self.answer(msg)];
        };
        let sent = match method.as_str() {
            "initialize" => Sent::Init,
            "authenticate" => {
                msg["params"]["methodId"] = json!(KEY_METHOD);
                return vec![msg];
            }
            "session/new" => {
                if let Some(rules) = self.opens(&mut msg["params"]) {
                    msg["params"]["_meta"]["rules"] = json!(rules);
                }
                Sent::Open { fresh: true }
            }
            "session/resume" | "session/load" => {
                self.reopens(&mut msg["params"]);
                Sent::Open { fresh: false }
            }
            "session/prompt" => {
                self.prompting += 1;
                Sent::Prompt
            }
            "session/fork" => return vec![self.fork(&msg)],
            "session/set_mode" => return self.set_mode(msg),
            "session/cancel" => return self.cancel(msg),
            "_session/steering" => return self.steer(&msg),
            "_x.ai/task/kill" => {
                let task = msg["params"]["taskId"].as_str().unwrap_or_default();
                if let Some(c) = self.commands.iter().find(|c| c.task == task) {
                    msg["params"]["sessionId"] = json!(c.session);
                }
                return vec![msg];
            }
            _ => return vec![msg],
        };
        if let Some(id) = msg["id"].as_u64() {
            self.sent.insert(id, sent);
        }
        vec![msg]
    }

    fn hear(&mut self, msg: Value) -> Heard {
        let Some(method) = msg["method"].as_str().map(String::from) else {
            return self.back(msg);
        };
        match method.as_str() {
            "session/update" => {
                let sid = msg["params"]["sessionId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                self.said(&sid, msg)
            }
            "session/request_permission" => self.permission(msg),
            "_x.ai/ask_user_question" => self.question(&msg),
            "_x.ai/mcp/elicit" => {
                self.asked.insert(msg["id"].to_string(), Asked::Form);
                let mut msg = msg;
                msg["method"] = json!("elicitation/create");
                msg["params"]["sessionId"] = json!(self.session);
                Heard::pass(msg)
            }
            "_x.ai/exit_plan_mode" => self.plan(&msg),
            "_x.ai/session/steer_settled" => self.settled(&msg["params"]),
            "_x.ai/session_notification" | "_x.ai/task_backgrounded" | "_x.ai/task_completed" => {
                self.told(&msg)
            }
            _ if msg.get("id").is_some() => Heard::pass(msg),
            _ => Heard::default(),
        }
    }
}
