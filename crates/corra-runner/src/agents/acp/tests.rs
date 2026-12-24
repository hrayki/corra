use std::path::PathBuf;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use super::*;
use crate::agents::AgentOut;
use crate::agents::antigravity::Antigravity;

mod antigravity;
mod found;
mod opencode;

fn real_session() -> Value {
    json!({
        "sessionId": "s",
        "models": { "currentModelId": "gemini-3.1-pro-low", "availableModels": [
            { "modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)" },
            { "modelId": "gemini-4-neon-xhigh", "name": "Gemini 4 Neon (XHigh)" },
            { "modelId": "gemini-4-neon-medium", "name": "Gemini 4 Neon (Medium)" },
            { "modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon (Low)" },
            { "modelId": "gemini-3.1-pro-high", "name": "Gemini 3.1 Pro (High)" },
            { "modelId": "gemini-3.1-pro-low", "name": "Gemini 3.1 Pro (Low)" }
        ]},
        "modes": { "currentModeId": "default", "availableModes": [
            { "id": "default", "name": "Default", "description": "Ask before edits and commands, per your permission settings." },
            { "id": "accept-edits", "name": "Accept edits", "description": "Approve file edits in the workspace without asking." },
            { "id": "plan", "name": "Plan", "description": "Plan carefully before executing a task." }
        ]},
        "configOptions": [
            { "id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": "gemini-3.1-pro", "options": [
                { "value": "gemini-4-neon", "name": "Gemini 4 Neon" },
                { "value": "gemini-3.1-pro", "name": "Gemini 3.1 Pro" },
                { "value": "gpt-oss-120b-medium", "name": "GPT-OSS 120B (Medium)" }
            ]},
            { "id": "thought_level", "name": "Thinking Level", "category": "thought_level", "type": "select", "currentValue": "low", "options": [
                { "value": "low", "name": "Low" }, { "value": "high", "name": "High" }
            ]},
            { "id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": "default", "options": [
                { "value": "default", "name": "Default", "description": "Ask before edits and commands, per your permission settings." },
                { "value": "accept-edits", "name": "Accept edits", "description": "Approve file edits in the workspace without asking." },
                { "value": "plan", "name": "Plan", "description": "Plan carefully before executing a task." }
            ]}
        ]
    })
}

#[test]
fn each_model_gets_the_efforts_agy_lists_for_it() {
    let mut c = Choices::default();
    c.read(&real_session());
    let ids = |l: Vec<Choice>| l.into_iter().map(|c| (c.id, c.name)).collect::<Vec<_>>();
    assert_eq!(
        ids(c.efforts_of("gemini-4-neon")),
        [
            ("low", "Low"),
            ("medium", "Medium"),
            ("high", "High"),
            ("xhigh", "XHigh")
        ]
        .map(|(a, b)| (a.to_string(), b.to_string()))
    );
    assert_eq!(ids(c.efforts_of("gemini-3.1-pro")).len(), 2);
    assert!(c.efforts_of("gpt-oss-120b-medium").is_empty());
    let modes = c.mode_list();
    assert_eq!(modes[1].id, "acceptEdits");
    assert_eq!(
        modes[1].hint.as_deref(),
        Some("Approve file edits in the workspace without asking.")
    );
    assert!(modes.iter().any(|m| m.id == "bypassPermissions"));
    let pro = c.efforts_of("gemini-3.1-pro");
    assert_eq!(effort_for("xhigh", &pro).as_deref(), Some("high"));
    assert_eq!(effort_for("medium", &pro).as_deref(), Some("low"));
    assert_eq!(
        mode_for("accept-edits", &c.mode_ids()).as_deref(),
        Some("accept-edits")
    );
    assert_eq!(
        mode_for("acceptEdits", &c.mode_ids()).as_deref(),
        Some("accept-edits")
    );
    assert_eq!(mode_for("bypassPermissions", &c.mode_ids()), None);
    assert_eq!(mode_for("auto", &c.mode_ids()), None);
}

struct Agy {
    lines: tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
    out: tokio::io::WriteHalf<tokio::io::DuplexStream>,
}

impl Agy {
    async fn next(&mut self) -> Value {
        let l = tokio::time::timeout(WAKE_QUIET * 2, self.lines.next_line())
            .await
            .expect("the runner went quiet")
            .unwrap()
            .expect("the runner closed");
        serde_json::from_str(&l).unwrap()
    }
    async fn expect(&mut self, method: &str) -> Value {
        loop {
            let m = self.next().await;
            if m["method"] == method {
                return m;
            }
        }
    }
    async fn send(&mut self, v: Value) {
        let mut l = v.to_string();
        l.push('\n');
        self.out.write_all(l.as_bytes()).await.unwrap();
    }
    async fn answer(&mut self, req: &Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": req["id"], "result": result }))
            .await;
    }
    async fn update(&mut self, u: Value) {
        self.update_for("s1", u).await;
    }
    async fn update_for(&mut self, session: &str, u: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session, "update": u } })).await;
    }
}

fn start(
    settings: AgentSettings,
) -> (
    Agy,
    mpsc::UnboundedReceiver<AgentOut>,
    mpsc::UnboundedSender<SessionCmd>,
) {
    start_with(settings, None)
}

fn start_with(
    settings: AgentSettings,
    resume_session: Option<String>,
) -> (
    Agy,
    mpsc::UnboundedReceiver<AgentOut>,
    mpsc::UnboundedSender<SessionCmd>,
) {
    launch(&Antigravity, vec![], |spec| {
        spec.settings = settings;
        spec.resume_session = resume_session;
    })
}

fn launch(
    agent: &'static dyn AcpAgent,
    servers: Vec<Value>,
    edit: impl FnOnce(&mut StartSpec),
) -> (
    Agy,
    mpsc::UnboundedReceiver<AgentOut>,
    mpsc::UnboundedSender<SessionCmd>,
) {
    let (agy, rx, cmd, _) = launch_out(agent, servers, edit);
    (agy, rx, cmd)
}

fn launch_out(
    agent: &'static dyn AcpAgent,
    servers: Vec<Value>,
    edit: impl FnOnce(&mut StartSpec),
) -> (
    Agy,
    mpsc::UnboundedReceiver<AgentOut>,
    mpsc::UnboundedSender<SessionCmd>,
    crate::agents::session::Out,
) {
    crate::testing::no_home();
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    let (our_r, our_w) = tokio::io::split(ours);
    let (their_r, their_w) = tokio::io::split(theirs);
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (hub_tx, _hub_rx) = mpsc::unbounded_channel();
    let mut ctx = SessionCtx {
        baseline: Default::default(),
        pulls: Default::default(),
        tokens: None,
        hub_url: String::new(),
        git_token: String::new(),
        git_proxy: None,
        managed: false,
        hub: hub_tx,
        sync: None,
        spec: StartSpec {
            thread: new_id(),
            agent: agent.kind(),
            cwd: "/tmp".into(),
            extra_dirs: vec![],
            resume_session: None,
            settings: AgentSettings::default(),
            next_seq: 1,
            tools: vec![],
            repos: vec![],
            agent_env: vec![],
            account: None,
            resume_at: None,
            fork_of: None,
            context: None,
            shared: None,
            rules: String::new(),
            github_sign_in: false,
            images: Default::default(),
            agent_version: None,
            handoff: None,
            project: None,
        },
        cwd: "/tmp".into(),
        extra_dirs: vec![],
        out: crate::agents::session::Out::new(out_tx),
        cmds: cmd_rx,
        initial: Some(crate::agents::Message {
            id: corra_proto::message_id(None),
            input: vec![InputPart::Text {
                text: "fix the build".into(),
            }],
            note: None,
        }),
    };
    edit(&mut ctx.spec);
    ctx.cwd = PathBuf::from(&ctx.spec.cwd);
    ctx.extra_dirs = ctx.spec.extra_dirs.iter().map(PathBuf::from).collect();
    let exit = ctx.out.clone();
    let session_out = ctx.out.clone();
    tokio::spawn(async move {
        let mut acp = Acp::piped(Box::new(our_r), Box::new(our_w));
        let r = talk(
            &mut ctx,
            &mut acp,
            agent,
            &PathBuf::from(agent.program()),
            servers,
            Default::default(),
        )
        .await;
        exit.exited(r.err().map(|e| format!("{e:#}")));
    });
    (
        Agy {
            lines: BufReader::new(their_r).lines(),
            out: their_w,
        },
        out_rx,
        cmd_tx,
        session_out,
    )
}

#[derive(Clone)]
struct SharedFakes {
    servers: mpsc::UnboundedSender<Agy>,
    spawned: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl SharedFakes {
    fn new() -> (SharedFakes, mpsc::UnboundedReceiver<Agy>) {
        let (servers, rx) = mpsc::unbounded_channel();
        (
            SharedFakes {
                servers,
                spawned: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            },
            rx,
        )
    }
    fn spawned(&self) -> usize {
        self.spawned.load(std::sync::atomic::Ordering::SeqCst)
    }
}

fn launch_shared(
    agent: &'static dyn AcpAgent,
    fakes: &SharedFakes,
    servers: Vec<Value>,
    input: &str,
    edit: impl FnOnce(&mut StartSpec),
) -> (
    mpsc::UnboundedReceiver<AgentOut>,
    mpsc::UnboundedSender<SessionCmd>,
    tokio::task::JoinHandle<()>,
) {
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (hub_tx, _hub_rx) = mpsc::unbounded_channel();
    let mut ctx = SessionCtx {
        baseline: Default::default(),
        pulls: Default::default(),
        tokens: None,
        hub_url: String::new(),
        git_token: String::new(),
        git_proxy: None,
        managed: false,
        hub: hub_tx,
        sync: None,
        spec: StartSpec {
            thread: new_id(),
            agent: agent.kind(),
            cwd: "/tmp".into(),
            extra_dirs: vec![],
            resume_session: None,
            settings: AgentSettings::default(),
            next_seq: 1,
            tools: vec![],
            repos: vec![],
            agent_env: vec![],
            account: None,
            resume_at: None,
            fork_of: None,
            context: None,
            shared: None,
            rules: String::new(),
            github_sign_in: false,
            images: Default::default(),
            agent_version: None,
            handoff: None,
            project: None,
        },
        cwd: "/tmp".into(),
        extra_dirs: vec![],
        out: crate::agents::session::Out::new(out_tx),
        cmds: cmd_rx,
        initial: Some(crate::agents::Message {
            id: corra_proto::message_id(None),
            input: vec![InputPart::Text {
                text: input.to_string(),
            }],
            note: None,
        }),
    };
    edit(&mut ctx.spec);
    ctx.cwd = PathBuf::from(&ctx.spec.cwd);
    ctx.extra_dirs = ctx.spec.extra_dirs.iter().map(PathBuf::from).collect();
    let exit = ctx.out.clone();
    let fake = fakes.clone();
    let task = tokio::spawn(async move {
        let spawned = fake.spawned.clone();
        let sender = fake.servers.clone();
        let mut acp = match Acp::open_with(agent, &ctx, false, move || {
            spawned.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            crate::testing::no_home();
            let (ours, theirs) = tokio::io::duplex(1 << 20);
            let (our_r, our_w) = tokio::io::split(ours);
            let (their_r, their_w) = tokio::io::split(theirs);
            sender
                .send(Agy {
                    lines: BufReader::new(their_r).lines(),
                    out: their_w,
                })
                .expect("no one is serving the fake OpenCode process");
            Ok(crate::agents::child::JsonlChild::piped(
                Box::new(our_r),
                Box::new(our_w),
            ))
        })
        .await
        {
            Ok(acp) => acp,
            Err(e) => {
                exit.exited(Some(format!("{e:#}")));
                return;
            }
        };
        let r = talk(
            &mut ctx,
            &mut acp,
            agent,
            &PathBuf::from(agent.program()),
            servers,
            Default::default(),
        )
        .await;
        acp.kill().await;
        exit.exited(r.err().map(|e| format!("{e:#}")));
    });
    (out_rx, cmd_tx, task)
}

async fn open(agy: &mut Agy) {
    let init = agy.expect("initialize").await;
    agy.answer(&init, json!({ "protocolVersion": 1, "agentInfo": { "name": "Antigravity ACP Server", "version": "1.5.18" } })).await;
    let auth = agy.expect("authenticate").await;
    assert_eq!(auth["params"]["methodId"], "oauth-personal");
    agy.answer(&auth, json!({})).await;
    let new = agy.expect("session/new").await;
    agy.answer(&new, json!({
        "sessionId": "s1",
        "models": { "currentModelId": "gemini-4-neon-high", "availableModels": [
            { "modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)" },
            { "modelId": "gemini-4-neon-xhigh", "name": "Gemini 4 Neon (XHigh)" },
            { "modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon (Low)" },
            { "modelId": "gemini-4-carbon-high", "name": "Gemini 4 Carbon (High)" },
            { "modelId": "gemini-4-carbon-medium", "name": "Gemini 4 Carbon (Medium)" },
            { "modelId": "gemini-4-carbon-low", "name": "Gemini 4 Carbon (Low)" } ] },
        "configOptions": [
            { "id": "model", "name": "Model", "category": "model", "currentValue": "gemini-4-neon", "options": [
                { "value": "gemini-4-neon", "name": "Gemini 4 Neon" }, { "value": "gemini-4-carbon", "name": "Gemini 4 Carbon" } ] },
            { "id": "thought_level", "name": "Thinking", "category": "thought_level", "currentValue": "high", "options": [
                { "value": "low", "name": "Low" }, { "value": "high", "name": "High" }, { "value": "xhigh", "name": "Extra" } ] }
        ]
    })).await;
}

async fn drain(
    rx: &mut mpsc::UnboundedReceiver<AgentOut>,
    until: impl Fn(&AgentOut) -> bool,
) -> Vec<AgentOut> {
    let mut seen = vec![];
    loop {
        let o = tokio::time::timeout(WAKE_QUIET * 2, rx.recv())
            .await
            .expect("the driver went quiet")
            .expect("the driver stopped");
        let done = until(&o);
        seen.push(o);
        if done {
            return seen;
        }
    }
}

async fn sign_in(agy: &mut Agy) {
    let init = agy.expect("initialize").await;
    agy.answer(&init, json!({ "protocolVersion": 1 })).await;
    let auth = agy.expect("authenticate").await;
    agy.answer(&auth, json!({})).await;
}

fn option_set(req: &Value) -> (&str, &str) {
    if req["method"] != "session/set_config_option" {
        panic!("expected a config option, got {req}");
    }
    (
        req["params"]["configId"].as_str().unwrap_or_default(),
        req["params"]["value"].as_str().unwrap_or_default(),
    )
}

fn asked(o: &AgentOut) -> bool {
    matches!(o, AgentOut::Event(Event::Request { .. }))
}

fn picked(reply: &Value) -> (Option<u64>, Option<&str>) {
    (
        reply["id"].as_u64(),
        reply["result"]["outcome"]["optionId"].as_str(),
    )
}

fn ended(o: &AgentOut) -> bool {
    matches!(o, AgentOut::Event(Event::TurnCompleted { .. }))
}

#[tokio::test]
async fn a_turn_streams_text_tools_and_a_plan_and_reports_the_models_on_offer() {
    let (mut agy, mut rx, _cmd) = start(AgentSettings {
        model: Some("gemini-4-carbon".into()),
        effort: Some("xhigh".into()),
        ..Default::default()
    });
    open(&mut agy).await;
    let set1 = agy.expect("session/set_config_option").await;
    assert_eq!(option_set(&set1), ("model", "gemini-4-carbon"));
    agy.answer(&set1, json!({})).await;
    let set2 = agy.expect("session/set_config_option").await;
    assert_eq!(option_set(&set2), ("thought_level", "high"));
    agy.answer(&set2, json!({})).await;
    let p = agy.expect("session/prompt").await;
    assert_eq!(p["params"]["prompt"][0]["text"], "fix the build");
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Looking " } })).await;
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "at it." } })).await;
    agy.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "cargo build", "kind": "execute", "status": "pending", "rawInput": { "command": "cargo build" } })).await;
    agy.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "Finished" } }] })).await;
    agy.update(json!({ "sessionUpdate": "plan", "entries": [{ "content": "Fix the build", "priority": "high", "status": "completed" }] })).await;
    agy.update(json!({ "sessionUpdate": "usage_update", "used": 1200, "size": 1048576 }))
        .await;
    agy.update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Done, say so." } })).await;
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Fixed." } })).await;
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let out = drain(&mut rx, ended).await;
    let events = events(&out);
    let models = events.iter().find_map(|e| {
        if let Event::Session {
            models, efforts, ..
        } = e
        {
            Some((models.len(), efforts.len()))
        } else {
            None
        }
    });
    assert_eq!(models, Some((2, 3)));
    let done = completed(&events);
    let texts: Vec<&str> = done
        .iter()
        .filter_map(|i| {
            if let ItemBody::AgentMessage { text } = &i.body {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(texts, ["Looking at it.", "Fixed."]);
    let order: Vec<&str> = done
        .iter()
        .filter_map(|i| {
            if let ItemBody::Reasoning { .. } = &i.body {
                Some("thought")
            } else if let ItemBody::AgentMessage { .. } = &i.body {
                Some("text")
            } else {
                None
            }
        })
        .collect();
    assert_eq!(order, ["text", "thought", "text"]);
    assert!(done.iter().any(|i| matches!(&i.body, ItemBody::ToolCall { name, status: ToolStatus::Completed, output: Some(o), input, .. }
        if name == "Bash" && o.text == "Finished" && input["command"] == "cargo build" && input["title"] == "cargo build")));
    assert!(
        done.iter().any(
            |i| matches!(&i.body, ItemBody::Todos { todos } if todos[0].status == "completed")
        )
    );
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted {
            outcome: TurnOutcome::Completed,
            ..
        })
    ));
}

#[tokio::test]
async fn an_approval_goes_to_the_app_and_its_answer_back_to_antigravity() {
    let (mut agy, mut rx, cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let p = agy.expect("session/prompt").await;
    agy.send(json!({ "jsonrpc": "2.0", "id": 77, "method": "session/request_permission", "params": {
        "sessionId": "s1",
        "toolCall": { "toolCallId": "c9", "title": "rm -rf target", "kind": "execute", "rawInput": { "command": "rm -rf target" } },
        "options": [{ "optionId": "a1", "name": "Allow", "kind": "allow_once" }, { "optionId": "a2", "name": "Always", "kind": "allow_always" }, { "optionId": "r1", "name": "Deny", "kind": "reject_once" }]
    } })).await;
    let out = drain(&mut rx, asked).await;
    let Some(AgentOut::Event(Event::Request {
        id,
        request: AgentRequest::ToolApproval { tool, .. },
        ..
    })) = out.last()
    else {
        panic!()
    };
    assert_eq!(tool, "Bash");
    cmd.send(SessionCmd::Respond {
        request: id.clone(),
        response: RequestResponse::Allow { always: true },
    })
    .unwrap();
    let reply = agy.next().await;
    assert_eq!(picked(&reply), (Some(77), Some("a2")));
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
    drain(&mut rx, ended).await;
}

#[tokio::test]
async fn a_note_goes_before_the_message_as_not_the_users_and_waits_out_a_slash_command() {
    let (mut agy, mut rx, cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let p = agy.expect("session/prompt").await;
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
    drain(&mut rx, ended).await;
    let note = Some("[corra] Corra pulled.".to_string());
    let left = Some("[corra] Corra left it.".to_string());
    let mut asked = vec![];
    for (text, note) in [("/review it", note), ("go on", left), ("more", None)] {
        cmd.send(SessionCmd::Send {
            id: corra_proto::message_id(None),
            input: vec![InputPart::Text { text: text.into() }],
            settings: None,
            note,
        })
        .unwrap();
        let p = agy.expect("session/prompt").await;
        asked.push(p["params"]["prompt"].clone());
        agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
        drain(&mut rx, ended).await;
    }
    assert_eq!(
        asked,
        [
            json!([{ "type": "text", "text": "/review it" }]),
            json!([
                { "type": "text", "text": "[corra] Corra pulled.\n[corra] Corra left it.", "annotations": { "audience": ["assistant"] } },
                { "type": "text", "text": "go on" },
            ]),
            json!([{ "type": "text", "text": "more" }]),
        ]
    );
}

#[tokio::test]
async fn a_message_held_behind_an_approval_is_marked_unread_when_stopped() {
    let (mut agy, mut rx, cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let p = agy.expect("session/prompt").await;
    agy.send(json!({ "jsonrpc": "2.0", "id": 78, "method": "session/request_permission", "params": {
        "sessionId": "s1",
        "toolCall": { "toolCallId": "c1", "title": "ls", "kind": "execute", "rawInput": { "command": "ls" } },
        "options": [{ "optionId": "a1", "name": "Allow", "kind": "allow_once" }, { "optionId": "r1", "name": "Deny", "kind": "reject_once" }]
    } })).await;
    drain(&mut rx, asked).await;
    cmd.send(SessionCmd::Send {
        id: corra_proto::message_id(None),
        input: vec![InputPart::Text {
            text: "and this".into(),
        }],
        settings: None,
        note: None,
    })
    .unwrap();
    cmd.send(SessionCmd::Interrupt).unwrap();
    agy.expect("session/cancel").await;
    agy.answer(&p, json!({ "stopReason": "cancelled" })).await;
    let out = drain(&mut rx, ended).await;
    let shown: Vec<&str> = out
        .iter()
        .filter_map(|o| {
            if let AgentOut::Event(Event::ItemCompleted {
                item:
                    Item {
                        id,
                        body: ItemBody::UserMessage { .. },
                        ..
                    },
                ..
            }) = o
            {
                Some(id.as_str())
            } else {
                None
            }
        })
        .collect();
    let unread: Vec<&str> = out
        .iter()
        .filter_map(|o| {
            if let AgentOut::Event(Event::Unread { item }) = o {
                Some(item.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(shown.len(), 1, "{out:?}");
    assert_eq!(unread, shown);
}

#[tokio::test]
async fn a_mode_agy_doesnt_offer_fails_the_turn_and_says_so() {
    for stored in ["auto", "workspace-write", "docs"] {
        let (mut agy, mut rx, _cmd) = start(AgentSettings {
            permission_mode: Some(stored.into()),
            ..Default::default()
        });
        sign_in(&mut agy).await;
        let new = agy.expect("session/new").await;
        agy.answer(&new, real_session()).await;
        let out = drain(&mut rx, |o| {
            matches!(o, AgentOut::Event(Event::TurnCompleted { .. }))
        })
        .await;
        let failed = out.iter().find_map(|o| {
            if let AgentOut::Event(Event::TurnCompleted {
                outcome: TurnOutcome::Failed,
                error,
                ..
            }) = o
            {
                error.clone()
            } else {
                None
            }
        });
        assert_eq!(
            failed.as_deref(),
            Some(format!("Antigravity doesn't offer the permission mode {stored}, so this message didn't run. Pick one of its modes and send it again.").as_str()),
            "in {stored}"
        );
        assert!(
            out.iter()
                .any(|o| matches!(o, AgentOut::Event(Event::TurnStarted { .. }))),
            "in {stored}"
        );
    }
}

#[tokio::test]
async fn modes_normalize_onto_agy_ids() {
    for (stored, set) in [
        ("accept-edits", Some("accept-edits")),
        ("acceptEdits", Some("accept-edits")),
    ] {
        let (mut agy, mut rx, _cmd) = start(AgentSettings {
            permission_mode: Some(stored.into()),
            ..Default::default()
        });
        sign_in(&mut agy).await;
        let new = agy.expect("session/new").await;
        agy.answer(&new, real_session()).await;
        let next = agy.next().await;
        let p = match set {
            Some(mode) => {
                assert_eq!(
                    (
                        next["method"].as_str(),
                        next["params"]["configId"].as_str(),
                        next["params"]["value"].as_str()
                    ),
                    (Some("session/set_config_option"), Some("mode"), Some(mode))
                );
                agy.answer(&next, json!({})).await;
                agy.expect("session/prompt").await
            }
            None => {
                assert_eq!(
                    next["method"], "session/prompt",
                    "agy was asked to change its mode"
                );
                next
            }
        };
        for (n, kind) in ["edit", "read", "execute"].into_iter().enumerate() {
            agy.send(json!({ "jsonrpc": "2.0", "id": 80 + n, "method": "session/request_permission", "params": {
                "sessionId": "s",
                "toolCall": {
                    "toolCallId": format!("c{n}"),
                    "title": kind,
                    "kind": kind,
                    "locations": [{ "path": "src/lib.rs" }],
                    "rawInput": if kind == "edit" { json!({ "TargetContent": "old", "ReplacementContent": "new" }) } else { json!({}) }
                },
                "options": [{ "optionId": "a1", "name": "Allow", "kind": "allow_once" }, { "optionId": "r1", "name": "Deny", "kind": "reject_once" }]
            } })).await;
        }
        let out = drain(&mut rx, |o| {
            matches!(o, AgentOut::Event(Event::Request { request: AgentRequest::ToolApproval { tool, .. }, .. }) if tool == "Bash")
        })
        .await;
        let asked: Vec<&str> = out
            .iter()
            .filter_map(|o| {
                if let AgentOut::Event(Event::Request {
                    request: AgentRequest::ToolApproval { tool, .. },
                    ..
                }) = o
                {
                    Some(tool.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(asked, ["Edit", "Read", "Bash"], "in {stored}");
        let edit_input = out.iter().find_map(|o| {
            if let AgentOut::Event(Event::Request {
                request: AgentRequest::ToolApproval { tool, input, .. },
                ..
            }) = o
                && tool == "Edit"
            {
                Some(input)
            } else {
                None
            }
        });
        let edit_input = edit_input.expect("Edit approval");
        assert_eq!(edit_input["file_path"], "src/lib.rs");
        assert_eq!(edit_input["old_string"], "old");
        assert_eq!(edit_input["new_string"], "new");
        let shown = out.iter().find_map(|o| {
            if let AgentOut::Event(Event::Session {
                permission_mode, ..
            }) = o
            {
                Some(permission_mode.clone())
            } else {
                None
            }
        });
        if set.is_none() {
            assert_eq!(shown, Some(Some("default".to_string())));
        }
        agy.answer(&p, json!({ "stopReason": "cancelled" })).await;
    }
}

#[tokio::test]
async fn bypass_mode_auto_approves_tools_but_still_surfaces_questions_and_toggles_live() {
    let (mut agy, mut rx, cmd) = start(AgentSettings {
        permission_mode: Some("bypassPermissions".into()),
        ..Default::default()
    });
    sign_in(&mut agy).await;
    let new = agy.expect("session/new").await;
    agy.answer(&new, real_session()).await;
    let p = agy.expect("session/prompt").await;

    agy.send(
        json!({ "jsonrpc": "2.0", "id": 90, "method": "session/request_permission", "params": {
        "sessionId": "s",
        "toolCall": { "toolCallId": "c0", "title": "cargo test", "kind": "execute" },
        "options": [
            { "optionId": "a1", "name": "Allow", "kind": "allow_once" },
            { "optionId": "a2", "name": "Always", "kind": "allow_always" },
            { "optionId": "r1", "name": "Deny", "kind": "reject_once" }
        ]
    } }),
    )
    .await;
    let auto_reply = agy.next().await;
    assert_eq!(picked(&auto_reply), (Some(90), Some("a2")));

    agy.send(json!({ "jsonrpc": "2.0", "id": 91, "method": "session/request_permission", "params": {
        "sessionId": "s",
        "toolCall": { "toolCallId": "interaction_1", "title": "Which database?", "kind": "other" },
        "options": [{ "optionId": "o1", "name": "SQLite" }, { "optionId": "o2", "name": "Postgres" }]
    } })).await;
    let out = drain(&mut rx, asked).await;
    let Some(Event::Session {
        permission_mode, ..
    }) = session(&events(&out))
    else {
        panic!("no session")
    };
    assert_eq!(permission_mode.as_deref(), Some("bypassPermissions"));
    let q_id = match out.last() {
        Some(AgentOut::Event(Event::Request {
            id,
            request: AgentRequest::Question { questions },
            ..
        })) => {
            assert_eq!(questions[0].question, "Which database?");
            id.clone()
        }
        other => panic!("expected Question request, got {other:?}"),
    };
    assert!(
        !out.iter().any(|o| matches!(
            o,
            AgentOut::Event(Event::Request {
                request: AgentRequest::ToolApproval { .. },
                ..
            })
        )),
        "tool approval should not have been sent to the app in bypass mode"
    );
    cmd.send(SessionCmd::Respond {
        request: q_id,
        response: RequestResponse::Answers {
            answers: vec![vec!["SQLite".into()]],
        },
    })
    .unwrap();
    let q_reply = agy.next().await;
    assert_eq!(picked(&q_reply), (Some(91), Some("o1")));

    cmd.send(SessionCmd::Settings(AgentSettings {
        permission_mode: Some("default".into()),
        ..Default::default()
    }))
    .unwrap();
    drain(&mut rx, |o| {
        matches!(o, AgentOut::Event(Event::SettingsChanged { .. }))
    })
    .await;
    agy.send(json!({ "jsonrpc": "2.0", "id": 92, "method": "session/request_permission", "params": {
        "sessionId": "s",
        "toolCall": { "toolCallId": "c2", "title": "git status", "kind": "execute" },
        "options": [{ "optionId": "a1", "name": "Allow", "kind": "allow_once" }, { "optionId": "r1", "name": "Deny", "kind": "reject_once" }]
    } })).await;
    drain(&mut rx, |o| {
        matches!(
            o,
            AgentOut::Event(Event::Request {
                request: AgentRequest::ToolApproval { .. },
                ..
            })
        )
    })
    .await;

    cmd.send(SessionCmd::Settings(AgentSettings {
        permission_mode: Some("bypassPermissions".into()),
        ..Default::default()
    }))
    .unwrap();
    let live_reply = agy.next().await;
    assert_eq!(picked(&live_reply), (Some(92), Some("a1")));
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
    drain(&mut rx, ended).await;
}

#[tokio::test]
async fn an_interrupt_while_idle_leaves_the_next_message_alone() {
    let (mut agy, mut rx, cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let first = agy.expect("session/prompt").await;
    agy.answer(&first, json!({ "stopReason": "end_turn" }))
        .await;
    drain(&mut rx, |o| {
        matches!(o, AgentOut::Status(ThreadStatus::Idle))
    })
    .await;

    cmd.send(SessionCmd::Interrupt).unwrap();
    cmd.send(SessionCmd::Send {
        id: corra_proto::message_id(None),
        input: vec![InputPart::Text {
            text: "next after idle stop".into(),
        }],
        settings: None,
        note: None,
    })
    .unwrap();
    let next = agy.next().await;
    assert_eq!(
        next["method"], "session/prompt",
        "the idle stop reached the agent: {next}"
    );
    assert_eq!(next["params"]["prompt"][0]["text"], "next after idle stop");
    agy.answer(&next, json!({ "stopReason": "end_turn" })).await;
    let out = drain(&mut rx, ended).await;
    let completed = events(&out).into_iter().any(|e| {
        matches!(
            e,
            Event::TurnCompleted {
                outcome: TurnOutcome::Completed,
                ..
            }
        )
    });
    assert!(completed, "{out:?}");
}

#[tokio::test]
async fn a_cancelled_steer_is_marked_unread_and_the_turn_still_ends() {
    let (mut agy, mut rx, cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let first = agy.expect("session/prompt").await;
    cmd.send(SessionCmd::Send {
        id: corra_proto::message_id(None),
        input: vec![InputPart::Text {
            text: "cancelled steer".into(),
        }],
        settings: None,
        note: None,
    })
    .unwrap();
    let second = agy.expect("session/prompt").await;
    cmd.send(SessionCmd::Interrupt).unwrap();
    agy.expect("session/cancel").await;
    agy.answer(&second, json!({ "stopReason": "cancelled" }))
        .await;
    agy.answer(&first, json!({ "stopReason": "cancelled" }))
        .await;
    let out = drain(&mut rx, ended).await;
    let shown = out
        .iter()
        .find_map(|o| {
            if let AgentOut::Event(Event::ItemCompleted {
                item:
                    Item {
                        id,
                        body: ItemBody::UserMessage { content },
                        ..
                    },
                ..
            }) = o
                && matches!(&content[..], [InputPart::Text { text }] if text == "cancelled steer")
            {
                Some(id.clone())
            } else {
                None
            }
        })
        .expect("the steer wasn't shown");
    assert!(
        out.iter()
            .any(|o| matches!(o, AgentOut::Event(Event::Unread { item }) if *item == shown)),
        "the cancelled steer wasn't marked unread"
    );
}

#[tokio::test]
async fn a_message_sent_mid_turn_steers_it_and_the_turn_ends_once_after_both_prompts() {
    let (mut agy, mut rx, cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let first = agy.expect("session/prompt").await;
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Working on it." } })).await;
    drain(&mut rx, |o| matches!(o, AgentOut::Delta { .. })).await;
    cmd.send(SessionCmd::Send {
        id: corra_proto::message_id(None),
        input: vec![InputPart::Text {
            text: "also update the docs".into(),
        }],
        settings: None,
        note: None,
    })
    .unwrap();
    let second = agy.expect("session/prompt").await;
    assert_eq!(
        second["params"]["prompt"][0]["text"],
        "also update the docs"
    );
    agy.answer(&first, json!({ "stopReason": "end_turn" }))
        .await;
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Docs too." } })).await;
    agy.answer(&second, json!({ "stopReason": "end_turn" }))
        .await;
    let out = drain(&mut rx, ended).await;
    let turns: Vec<&String> = out
        .iter()
        .filter_map(|o| {
            if let AgentOut::Event(Event::TurnStarted { turn, .. }) = o {
                Some(turn)
            } else {
                None
            }
        })
        .collect();
    assert!(turns.is_empty(), "the steer started a turn of its own");
    let said: Vec<&str> = out
        .iter()
        .filter_map(|o| {
            if let AgentOut::Event(Event::ItemCompleted {
                item:
                    Item {
                        body: ItemBody::AgentMessage { text },
                        ..
                    },
                ..
            }) = o
            {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        said,
        ["Working on it.", "Docs too."],
        "the turn ended before the second prompt finished"
    );
}

#[tokio::test]
async fn a_message_agy_refuses_mid_turn_is_marked_not_read_and_the_turn_goes_on() {
    let (mut agy, mut rx, cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let first = agy.expect("session/prompt").await;
    cmd.send(SessionCmd::Send {
        id: corra_proto::message_id(None),
        input: vec![InputPart::Text {
            text: "also update the docs".into(),
        }],
        settings: None,
        note: None,
    })
    .unwrap();
    let second = agy.expect("session/prompt").await;
    agy.send(json!({ "jsonrpc": "2.0", "id": second["id"], "error": { "code": -32603, "message": "a prompt is already running" } }))
        .await;
    agy.answer(&first, json!({ "stopReason": "end_turn" }))
        .await;
    let out = drain(&mut rx, ended).await;
    let shown = out
        .iter()
        .find_map(|o| if let AgentOut::Event(Event::ItemCompleted {
                item:
                    Item {
                        id,
                        body: ItemBody::UserMessage { content },
                        ..
                    },
                ..
            }) = o && matches!(&content[..], [InputPart::Text { text }] if text == "also update the docs") {
                Some(id.clone())
            } else { None })
        .expect("the message wasn't shown");
    assert!(
        out.iter()
            .any(|o| matches!(o, AgentOut::Event(Event::Unread { item }) if *item == shown)),
        "the refused message wasn't marked not read"
    );
    assert!(out.iter().any(|o| matches!(
        o,
        AgentOut::Event(Event::TurnCompleted {
            outcome: TurnOutcome::Completed,
            ..
        })
    )));
}

fn request_of(out: &[AgentOut]) -> (String, AgentRequest) {
    out.iter()
        .rev()
        .find_map(|o| {
            if let AgentOut::Event(Event::Request { id, request, .. }) = o {
                Some((id.clone(), request.clone()))
            } else {
                None
            }
        })
        .expect("no request reached the app")
}

#[tokio::test]
async fn a_form_of_questions_is_asked_in_order_and_answered_with_its_values() {
    let (mut agy, mut rx, cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let p = agy.expect("session/prompt").await;
    agy.send(json!({ "jsonrpc": "2.0", "id": 88, "method": "elicitation/create", "params": {
        "sessionId": "s1", "mode": "form", "message": "The agent has 3 questions.",
        "requestedSchema": { "type": "object", "properties": {
            "q1": { "type": "string", "title": "Which deploy target?", "oneOf": [{ "const": "1", "title": "staging" }, { "const": "2", "title": "production" }] },
            "q1_other": { "type": "string", "title": "Other" },
            "q10": { "type": "string", "title": "Ship it today?", "oneOf": [{ "const": "1", "title": "Yes" }, { "const": "2", "title": "No" }] },
            "q2": { "type": "array", "title": "Which checks?", "items": { "anyOf": [{ "const": "1", "title": "Type checking" }, { "const": "2", "title": "Unit tests" }, { "const": "3", "title": "E2E" }] } },
            "q2_other": { "type": "string", "title": "Other" }
        } }
    } })).await;
    let out = drain(&mut rx, asked).await;
    let (id, AgentRequest::Question { questions }) = request_of(&out) else {
        panic!("not a question")
    };
    let asked: Vec<(&str, bool, usize)> = questions
        .iter()
        .map(|q| (q.question.as_str(), q.multi_select, q.options.len()))
        .collect();
    assert_eq!(
        asked,
        [
            ("Which deploy target?", false, 2),
            ("Which checks?", true, 3),
            ("Ship it today?", false, 2)
        ]
    );
    cmd.send(SessionCmd::Respond {
        request: id,
        response: RequestResponse::Answers {
            answers: vec![
                vec!["Use canary".into()],
                vec!["Type checking".into(), "E2E".into(), "lint".into()],
                vec!["No".into()],
            ],
        },
    })
    .unwrap();
    let reply = agy.next().await;
    assert_eq!(reply["id"], 88);
    assert_eq!(
        reply["result"],
        json!({ "action": "accept", "content": {
            "q1_other": "Use canary",
            "q2": ["1", "3"],
            "q2_other": "lint",
            "q10": "2"
        } })
    );
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
    drain(&mut rx, ended).await;
}

#[tokio::test]
async fn resume_retries_and_falls_back_to_session_load_without_replaying_history() {
    let (mut agy, mut rx, _cmd) = start_with(
        AgentSettings {
            permission_mode: Some("auto".into()),
            ..Default::default()
        },
        Some("old-sid".into()),
    );
    sign_in(&mut agy).await;

    let r1 = agy.expect("session/resume").await;
    assert_eq!(r1["params"]["sessionId"], "old-sid");
    agy.send(json!({
        "jsonrpc": "2.0",
        "id": r1["id"],
        "error": { "code": -32603, "message": "Failed to read session old-sid; retry, or load it with session/load" }
    }))
    .await;

    let r2 = agy.expect("session/resume").await;
    assert_eq!(r2["params"]["sessionId"], "old-sid");
    agy.send(json!({
        "jsonrpc": "2.0",
        "id": r2["id"],
        "error": { "code": -32603, "message": "Failed to read session old-sid; retry, or load it with session/load" }
    }))
    .await;

    let load = agy.expect("session/load").await;
    assert_eq!(load["params"]["sessionId"], "old-sid");
    agy.update(json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "old question" } })).await;
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "old answer" } })).await;
    agy.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "old-tool", "title": "old cmd", "kind": "execute", "status": "completed" })).await;
    agy.answer(
        &load,
        json!({
            "modes": { "currentModeId": "default", "availableModes": [
                { "id": "default", "name": "Default" },
                { "id": "auto", "name": "Auto" }
            ] },
            "configOptions": [
                { "id": "mode", "name": "Mode", "category": "mode", "currentValue": "default", "options": [
                    { "value": "default", "name": "Default" },
                    { "value": "auto", "name": "Auto" }
                ] }
            ]
        }),
    )
    .await;

    let set_mode = agy.next().await;
    assert_eq!(option_set(&set_mode), ("mode", "auto"));
    agy.answer(&set_mode, json!({})).await;

    let p = agy.next().await;
    assert_eq!(p["method"], "session/prompt");
    assert_eq!(p["params"]["sessionId"], "old-sid");
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "fresh answer" } })).await;
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;

    let out = drain(&mut rx, ended).await;
    let session = out.iter().find_map(|o| {
        if let AgentOut::Event(Event::Session {
            session_id,
            permission_mode,
            ..
        }) = o
        {
            Some((session_id.clone(), permission_mode.clone()))
        } else {
            None
        }
    });
    assert_eq!(
        session,
        Some(("old-sid".to_string(), Some("auto".to_string())))
    );
    let texts: Vec<&str> = out
        .iter()
        .filter_map(|o| {
            if let AgentOut::Event(Event::ItemCompleted {
                item:
                    Item {
                        body: ItemBody::AgentMessage { text },
                        ..
                    },
                ..
            }) = o
            {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(texts, ["fresh answer"]);
    assert!(!out.iter().any(|o| matches!(
        o,
        AgentOut::Event(Event::ItemStarted {
            item: Item {
                body: ItemBody::ToolCall { .. },
                ..
            },
            ..
        })
    )));
}

#[tokio::test]
async fn startup_awaits_model_effort_and_mode_before_first_prompt() {
    let (mut agy, mut rx, _cmd) = start(AgentSettings {
        model: Some("gemini-4-neon".into()),
        effort: Some("xhigh".into()),
        permission_mode: Some("auto".into()),
        account: None,
    });
    sign_in(&mut agy).await;
    let new = agy.expect("session/new").await;
    agy.answer(
        &new,
        json!({
            "sessionId": "s2",
            "configOptions": [
                { "id": "model", "name": "Model", "category": "model", "currentValue": "gemini-3.1-pro", "options": [
                    { "value": "gemini-3.1-pro", "name": "Gemini 3.1 Pro" },
                    { "value": "gemini-4-neon", "name": "Gemini 4 Neon" }
                ] },
                { "id": "thought_level", "name": "Thinking", "category": "thought_level", "currentValue": "high", "options": [
                    { "value": "low", "name": "Low" },
                    { "value": "high", "name": "High" }
                ] },
                { "id": "mode", "name": "Mode", "category": "mode", "currentValue": "default", "options": [
                    { "value": "default", "name": "Default" },
                    { "value": "auto", "name": "Auto" }
                ] }
            ]
        }),
    )
    .await;

    let req_model = agy.next().await;
    assert_eq!(option_set(&req_model), ("model", "gemini-4-neon"));
    agy.answer(
        &req_model,
        json!({
            "configOptions": [
                { "id": "model", "name": "Model", "category": "model", "currentValue": "gemini-4-neon", "options": [
                    { "value": "gemini-3.1-pro", "name": "Gemini 3.1 Pro" },
                    { "value": "gemini-4-neon", "name": "Gemini 4 Neon" }
                ] },
                { "id": "thought_level", "name": "Thinking", "category": "thought_level", "currentValue": "high", "options": [
                    { "value": "low", "name": "Low" },
                    { "value": "high", "name": "High" },
                    { "value": "xhigh", "name": "XHigh" }
                ] },
                { "id": "mode", "name": "Mode", "category": "mode", "currentValue": "default", "options": [
                    { "value": "default", "name": "Default" },
                    { "value": "auto", "name": "Auto" }
                ] }
            ]
        }),
    )
    .await;

    let req_effort = agy.next().await;
    assert_eq!(option_set(&req_effort), ("thought_level", "xhigh"));
    agy.answer(&req_effort, json!({})).await;

    let req_mode = agy.next().await;
    assert_eq!(option_set(&req_mode), ("mode", "auto"));
    agy.answer(&req_mode, json!({})).await;

    let p = agy.next().await;
    assert_eq!(p["method"], "session/prompt");
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;

    let out = drain(&mut rx, ended).await;
    let session = out.iter().find_map(|o| {
        if let AgentOut::Event(Event::Session {
            model,
            permission_mode,
            ..
        }) = o
        {
            Some((model.clone(), permission_mode.clone()))
        } else {
            None
        }
    });
    assert_eq!(
        session,
        Some((Some("gemini-4-neon".to_string()), Some("auto".to_string())))
    );
}

#[tokio::test]
async fn permission_inherits_tracked_tool_call_details_when_sparse() {
    let (mut agy, mut rx, cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let p = agy.expect("session/prompt").await;
    agy.send(json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "c42",
                "kind": "execute",
                "title": "Run tests",
                "rawInput": { "command": "cargo test" },
                "status": "pending"
            }
        }
    }))
    .await;
    agy.send(json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "session/request_permission",
        "params": {
            "sessionId": "s1",
            "toolCall": { "toolCallId": "c42" },
            "options": [
                { "optionId": "a1", "name": "Allow", "kind": "allow_once" },
                { "optionId": "r1", "name": "Deny", "kind": "reject_once" }
            ]
        }
    }))
    .await;
    let out = drain(&mut rx, asked).await;
    let Some(AgentOut::Event(Event::Request {
        id,
        request: AgentRequest::ToolApproval { tool, input, .. },
        ..
    })) = out.last()
    else {
        panic!("expected ToolApproval")
    };
    assert_eq!(tool, "Bash");
    assert_eq!(input["command"], "cargo test");
    assert_eq!(input["description"], "Run tests");
    cmd.send(SessionCmd::Respond {
        request: id.clone(),
        response: RequestResponse::Allow { always: false },
    })
    .unwrap();
    let _ = agy.next().await;
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
    drain(&mut rx, ended).await;
}

fn events(out: &[AgentOut]) -> Vec<&Event> {
    out.iter()
        .filter_map(|o| {
            if let AgentOut::Event(e) = o {
                Some(e)
            } else {
                None
            }
        })
        .collect()
}

fn session<'a>(evs: &[&'a Event]) -> Option<&'a Event> {
    evs.iter()
        .find(|e| matches!(e, Event::Session { .. }))
        .copied()
}

fn completed<'a>(evs: &[&'a Event]) -> Vec<&'a Item> {
    evs.iter()
        .filter_map(|e| {
            if let Event::ItemCompleted { item, .. } = e {
                Some(item)
            } else {
                None
            }
        })
        .collect()
}

fn tool_items<'a>(evs: &[&'a Event], done: bool) -> Vec<&'a Item> {
    evs.iter()
        .filter_map(|e| {
            if let Event::ItemCompleted { item, .. } = e
                && done
            {
                Some(item)
            } else if let Event::ItemStarted { item, .. } = e
                && !done
            {
                Some(item)
            } else {
                None
            }
        })
        .filter(|i| matches!(i.body, ItemBody::ToolCall { .. }))
        .collect()
}

fn last_work(evs: &[&Event]) -> Option<Vec<(String, WorkKind)>> {
    evs.iter().rev().find_map(|e| {
        if let Event::Status { work: Some(w), .. } = e {
            Some(w.iter().map(|w| (w.id.clone(), w.kind)).collect())
        } else {
            None
        }
    })
}

const AGY_INIT: &str = r#"{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true,"audio":false,"embeddedContext":true},"sessionCapabilities":{"resume":{},"close":{},"load":{},"list":{},"additionalDirectories":{},"fork":{}},"auth":{"logout":{}},"_meta":{"antigravity":{"tier":true,"systemPrompt":{"append":true},"autoReview":true}}},"agentInfo":{"name":"Antigravity ACP Server","version":"1.5.25"},"authMethods":[{"id":"oauth-personal","name":"Log in with Google"},{"id":"gemini-api-key","name":"Gemini API key"}]}"#;

#[tokio::test]
async fn a_fork_asks_the_agent_to_fork_the_parent_session() {
    let (mut agy, mut rx, _cmd) = launch(&Antigravity, vec![], |spec| {
        spec.fork_of = Some(ForkSource {
            session: "parent-sid".into(),
            at_message: None,
            thread: None,
        });
    });
    let init = agy.expect("initialize").await;
    agy.answer(&init, serde_json::from_str(AGY_INIT).unwrap())
        .await;
    let auth = agy.expect("authenticate").await;
    agy.answer(&auth, json!({})).await;
    let fork = agy.expect("session/fork").await;
    assert_eq!(fork["params"]["sessionId"], "parent-sid");
    assert_eq!(fork["params"]["cwd"], "/tmp");
    agy.answer(&fork, json!({ "sessionId": "forked-sid" }))
        .await;
    let p = agy.expect("session/prompt").await;
    assert_eq!(p["params"]["sessionId"], "forked-sid");
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let out = drain(&mut rx, ended).await;
    assert!(
        events(&out)
            .iter()
            .any(|e| matches!(e, Event::Session { session_id, .. } if session_id == "forked-sid"))
    );
}

async fn assert_no_more_acp_messages(agy: &mut Agy) {
    let read =
        tokio::time::timeout(std::time::Duration::from_millis(250), agy.lines.next_line()).await;
    assert!(
        read.is_err() || matches!(&read, Ok(Ok(None))),
        "the runner sent another ACP message: {read:?}"
    );
}

#[tokio::test]
async fn a_failed_resume_fails_the_turn_without_starting_a_new_conversation() {
    let (mut agy, mut rx, _cmd) = start_with(AgentSettings::default(), Some("old-sid".into()));
    sign_in(&mut agy).await;
    for method in ["session/resume", "session/resume", "session/load"] {
        let req = agy.expect(method).await;
        assert_eq!(req["params"]["sessionId"], "old-sid");
        agy.send(json!({
            "jsonrpc": "2.0",
            "id": req["id"],
            "error": { "code": -32603, "message": "session old-sid is gone" }
        }))
        .await;
    }
    let out = drain(&mut rx, |o| matches!(o, AgentOut::Exited { .. })).await;
    let Some(AgentOut::Exited { error: Some(e) }) = out.last() else {
        panic!("the session should end with an error: {out:?}")
    };
    assert!(format!("{out:?}").contains("session_lost: true"), "{out:?}");
    assert!(e.contains("couldn't reopen this conversation"), "{e}");
    assert!(e.contains("session old-sid is gone"), "{e}");
    assert!(e.contains("kept"), "{e}");
    assert!(events(&out).iter().any(|ev| matches!(ev,
        Event::TurnCompleted { outcome: TurnOutcome::Failed, error: Some(t), .. } if t == e)));
    assert_no_more_acp_messages(&mut agy).await;
}

#[tokio::test]
async fn a_failed_fork_fails_the_turn_without_starting_a_new_conversation() {
    let (mut agy, mut rx, _cmd) = launch(&Antigravity, vec![], |spec| {
        spec.fork_of = Some(ForkSource {
            session: "parent-sid".into(),
            at_message: None,
            thread: None,
        });
    });
    sign_in(&mut agy).await;
    let fork = agy.expect("session/fork").await;
    assert_eq!(fork["params"]["sessionId"], "parent-sid");
    agy.send(json!({
        "jsonrpc": "2.0",
        "id": fork["id"],
        "error": { "code": -32603, "message": "fork unavailable" }
    }))
    .await;
    let out = drain(&mut rx, |o| matches!(o, AgentOut::Exited { .. })).await;
    let Some(AgentOut::Exited { error: Some(e) }) = out.last() else {
        panic!("the session should end with an error: {out:?}")
    };
    assert!(e.contains("couldn't fork that conversation"), "{e}");
    assert!(e.contains("fork unavailable"), "{e}");
    assert!(e.contains("kept"), "{e}");
    assert!(events(&out).iter().any(|ev| matches!(ev,
        Event::TurnCompleted { outcome: TurnOutcome::Failed, error: Some(t), .. } if t == e)));
    assert_no_more_acp_messages(&mut agy).await;
}

fn launch_with_bin(
    agent: &'static dyn AcpAgent,
    bin: PathBuf,
    edit: impl FnOnce(&mut StartSpec),
) -> (
    Agy,
    mpsc::UnboundedReceiver<AgentOut>,
    mpsc::UnboundedSender<SessionCmd>,
) {
    crate::testing::no_home();
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    let (our_r, our_w) = tokio::io::split(ours);
    let (their_r, their_w) = tokio::io::split(theirs);
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (hub_tx, _hub_rx) = mpsc::unbounded_channel();
    let mut ctx = SessionCtx {
        baseline: Default::default(),
        pulls: Default::default(),
        tokens: None,
        hub_url: String::new(),
        git_token: String::new(),
        git_proxy: None,
        managed: false,
        hub: hub_tx,
        sync: None,
        spec: StartSpec {
            thread: new_id(),
            agent: agent.kind(),
            cwd: "/tmp".into(),
            extra_dirs: vec![],
            resume_session: None,
            settings: AgentSettings::default(),
            next_seq: 1,
            tools: vec![],
            repos: vec![],
            agent_env: vec![],
            account: None,
            resume_at: None,
            fork_of: None,
            context: None,
            shared: None,
            rules: String::new(),
            github_sign_in: false,
            images: Default::default(),
            agent_version: None,
            handoff: None,
            project: None,
        },
        cwd: "/tmp".into(),
        extra_dirs: vec![],
        out: crate::agents::session::Out::new(out_tx),
        cmds: cmd_rx,
        initial: Some(crate::agents::Message {
            id: corra_proto::message_id(None),
            input: vec![InputPart::Text {
                text: "fix the build".into(),
            }],
            note: None,
        }),
    };
    edit(&mut ctx.spec);
    ctx.cwd = PathBuf::from(&ctx.spec.cwd);
    ctx.extra_dirs = ctx.spec.extra_dirs.iter().map(PathBuf::from).collect();
    let exit = ctx.out.clone();
    tokio::spawn(async move {
        let mut acp = Acp::piped(Box::new(our_r), Box::new(our_w));
        let r = talk(&mut ctx, &mut acp, agent, &bin, vec![], Default::default()).await;
        exit.exited(r.err().map(|e| format!("{e:#}")));
    });
    (
        Agy {
            lines: BufReader::new(their_r).lines(),
            out: their_w,
        },
        out_rx,
        cmd_tx,
    )
}

fn fake_login_bin(dir: &std::path::Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("fake-agy");
    std::fs::write(
        &path,
        "#!/bin/sh\necho 'Open https://example.test/login'\nread -r _code\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[tokio::test]
async fn sign_in_opens_a_turn_before_asking_and_resolves_it_before_finishing() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_login_bin(dir.path());
    let (mut agy, mut rx, cmd) = launch_with_bin(&Antigravity, bin, |_| {});
    let init = agy.expect("initialize").await;
    agy.answer(&init, serde_json::from_str(AGY_INIT).unwrap())
        .await;
    let auth = agy.expect("authenticate").await;
    agy.send(json!({
        "jsonrpc": "2.0",
        "id": auth["id"],
        "error": { "code": -32000, "message": "sign in required" }
    }))
    .await;
    let waiting = drain(&mut rx, |o| {
        matches!(o, AgentOut::Status(ThreadStatus::Waiting))
    })
    .await;
    let waiting_events = events(&waiting);
    let started_pos = waiting_events
        .iter()
        .position(|e| matches!(e, Event::TurnStarted { .. }))
        .expect("sign-in asked before opening a turn");
    let request_pos = waiting_events
        .iter()
        .position(|e| matches!(e, Event::Request { .. }))
        .expect("no sign-in request was emitted");
    assert!(
        started_pos < request_pos,
        "TurnStarted must precede Event::Request: {waiting_events:?}"
    );
    let Event::Request {
        id: req_id,
        turn: req_turn,
        ..
    } = waiting_events[request_pos]
    else {
        unreachable!()
    };
    let Event::TurnStarted {
        turn: started_turn, ..
    } = waiting_events[started_pos]
    else {
        unreachable!()
    };
    let (req_id, req_turn, started_turn) = (req_id.clone(), req_turn.clone(), started_turn.clone());
    assert_eq!(req_turn, started_turn);

    cmd.send(SessionCmd::Send {
        id: corra_proto::message_id(None),
        input: vec![InputPart::Text {
            text: "queued during sign in".into(),
        }],
        settings: None,
        note: None,
    })
    .unwrap();
    cmd.send(SessionCmd::Respond {
        request: req_id.clone(),
        response: RequestResponse::Deny { message: None },
    })
    .unwrap();
    let rest = drain(&mut rx, ended).await;
    let rest_events = events(&rest);
    assert!(
        !rest_events
            .iter()
            .any(|e| matches!(e, Event::TurnStarted { .. })),
        "turn was started twice: {rest_events:?}"
    );
    let user_msg_pos = rest_events
        .iter()
        .position(|e| {
            matches!(
                e,
                Event::ItemCompleted {
                    item: Item {
                        body: ItemBody::UserMessage { .. },
                        ..
                    },
                    ..
                }
            )
        })
        .expect("held prompt while waiting for sign-in was never shown");
    let resolved_pos = rest_events
        .iter()
        .position(|e| matches!(e, Event::RequestResolved { id, .. } if *id == req_id))
        .expect("sign-in request wasn't resolved");
    let completed_pos = rest_events
        .iter()
        .position(|e| {
            matches!(
                e,
                Event::TurnCompleted {
                    outcome: TurnOutcome::Interrupted,
                    ..
                }
            )
        })
        .expect("turn wasn't completed as interrupted");
    assert!(user_msg_pos < resolved_pos && resolved_pos < completed_pos);
}

#[tokio::test]
async fn a_session_failure_after_sign_in_still_finishes_the_open_turn() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_login_bin(dir.path());
    let (mut agy, mut rx, cmd) = launch_with_bin(&Antigravity, bin, |_| {});
    let init = agy.expect("initialize").await;
    agy.answer(&init, serde_json::from_str(AGY_INIT).unwrap())
        .await;
    let auth1 = agy.expect("authenticate").await;
    agy.send(json!({
        "jsonrpc": "2.0",
        "id": auth1["id"],
        "error": { "code": -32000, "message": "sign in required" }
    }))
    .await;
    let waiting = drain(&mut rx, |o| {
        matches!(o, AgentOut::Status(ThreadStatus::Waiting))
    })
    .await;
    let req_id = events(&waiting)
        .into_iter()
        .find_map(|e| {
            if let Event::Request { id, .. } = e {
                Some(id.clone())
            } else {
                None
            }
        })
        .expect("no sign-in request");
    cmd.send(SessionCmd::SignIn {
        request: req_id,
        code: "ok".into(),
    })
    .unwrap();
    let auth2 = agy.expect("authenticate").await;
    agy.answer(&auth2, json!({})).await;
    let new_sess = agy.expect("session/new").await;
    agy.send(json!({
        "jsonrpc": "2.0",
        "id": new_sess["id"],
        "error": { "code": -32000, "message": "workspace unavailable" }
    }))
    .await;
    let rest = drain(&mut rx, ended).await;
    assert!(
        events(&rest).into_iter().any(|e| matches!(
            e,
            Event::TurnCompleted {
                outcome: TurnOutcome::Failed,
                ..
            }
        )),
        "open turn wasn't finished after session/new failed post-sign-in: {rest:?}"
    );
}
