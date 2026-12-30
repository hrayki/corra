use std::collections::{HashMap, HashSet};
use std::time::Duration;

use corra_proto::*;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use super::Harness;
use super::{AgentOut, HubCall, SessionCmd, SessionCtx};

const WAIT: Duration = Duration::from_secs(5);

const PRIVATE: &[&str] = &[
    "isUsingOverage",
    "overageStatus",
    "overageDisabledReason",
    "overageResetsAt",
    "memory_paths",
    "messaging_socket_path",
    "email",
    "account",
];

fn scrub(v: &mut Value) {
    if let Value::Array(a) = v {
        a.iter_mut().for_each(scrub);
    }
    if let Value::Object(o) = v {
        o.retain(|k, _| !PRIVATE.contains(&k.as_str()));
        for (k, x) in o.iter_mut() {
            if k == "utilization" && x.is_number() {
                *x = json!(0);
            } else {
                scrub(x);
            }
        }
    }
}

fn scrub_file(text: &str) -> String {
    text.lines()
        .map(|l| match serde_json::from_str::<Value>(l) {
            Ok(mut v) => {
                scrub(&mut v);
                v.to_string()
            }
            Err(_) => l.to_string(),
        })
        .map(|l| l + "\n")
        .collect()
}

fn load(name: &str) -> Vec<Value> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/replays")
        .join(format!("{name}.ndjson"));
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn user_text(msg: &Value) -> String {
    match &msg["message"]["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

struct Ids(HashMap<String, String>);

impl Ids {
    fn learn(&mut self, recorded: &Value, actual: &Value) {
        if let (Some(a), Some(b)) = (recorded.as_str(), actual.as_str())
            && a != b
        {
            self.0.insert(format!("\"{a}\""), format!("\"{b}\""));
        }
    }

    fn apply(&self, line: String) -> String {
        self.0
            .iter()
            .fold(line, |l, (from, to)| l.replace(from.as_str(), to))
    }

    fn matches(&mut self, want: &Value, got: &Value) -> bool {
        if want["type"] != got["type"] {
            return false;
        }
        match want["type"].as_str().unwrap_or("") {
            "user" => {
                if user_text(want) != user_text(got) {
                    return false;
                }
                self.learn(&want["uuid"], &got["uuid"]);
                true
            }
            "control_request" => {
                if want["request"]["subtype"] != got["request"]["subtype"]
                    || want["request"]["cancel_queued"] != got["request"]["cancel_queued"]
                {
                    return false;
                }
                self.learn(&want["request_id"], &got["request_id"]);
                true
            }
            "control_response" => {
                want["response"]["subtype"] == got["response"]["subtype"]
                    && want["response"]["request_id"] == got["response"]["request_id"]
            }
            _ => true,
        }
    }
}

fn claude_session(
    initial: &str,
) -> (
    SessionCtx,
    mpsc::UnboundedReceiver<AgentOut>,
    mpsc::UnboundedSender<SessionCmd>,
) {
    let (out_tx, out) = mpsc::unbounded_channel();
    let (cmds, cmd_rx) = mpsc::unbounded_channel();
    let mut ctx = super::tests::session(cmd_rx);
    ctx.out = super::session::Out::new(out_tx);
    ctx.initial = Some(crate::agents::Message {
        id: corra_proto::message_id(None),
        input: vec![InputPart::Text {
            text: initial.into(),
        }],
        note: None,
    });
    (ctx, out, cmds)
}

fn agreeing_hub() -> mpsc::UnboundedSender<HubCall> {
    let (hub, mut calls) = mpsc::unbounded_channel::<HubCall>();
    tokio::spawn(async move {
        while let Some(call) = calls.recv().await {
            let _ = call.reply.send(Ok(json!("ok")));
        }
    });
    hub
}

struct Claude {
    session: tokio::task::JoinHandle<()>,
    reads: tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
    writes: tokio::io::WriteHalf<tokio::io::DuplexStream>,
}

fn run(ctx: SessionCtx) -> Claude {
    let (ours, theirs) = tokio::io::duplex(1 << 24);
    let (runner_reads, runner_writes) = tokio::io::split(theirs);
    let (claude_reads, writes) = tokio::io::split(ours);
    let session = tokio::spawn(super::claude::replay(
        ctx,
        Box::new(runner_reads),
        Box::new(runner_writes),
    ));
    Claude {
        session,
        reads: BufReader::new(claude_reads).lines(),
        writes,
    }
}

pub async fn replay(name: &str) -> Vec<AgentOut> {
    replay_entries(name, load(name)).await
}

async fn replay_without(name: &str, line: usize, linger: Duration) -> Vec<AgentOut> {
    let mut entries = load(name);
    entries.remove(line);
    replay_and_stay(name, entries, async { tokio::time::sleep(linger).await }).await
}

async fn replay_until_exit(name: &str, lines: usize) -> Vec<AgentOut> {
    let mut entries = load(name);
    entries.truncate(lines);
    entries.push(json!({ "from": "exit" }));
    replay_entries(name, entries).await
}

fn command(recorded: &Value) -> serde_json::Result<SessionCmd> {
    let mut cmd = recorded.clone();
    if let Some(send) = cmd.get_mut("send").and_then(Value::as_object_mut) {
        send.entry("id")
            .or_insert_with(|| corra_proto::message_id(None).into());
    }
    serde_json::from_value(cmd)
}

async fn replay_entries(name: &str, entries: Vec<Value>) -> Vec<AgentOut> {
    replay_and_stay(name, entries, async {}).await
}

async fn replay_and_stay(
    name: &str,
    entries: Vec<Value>,
    stay: impl Future<Output = ()>,
) -> Vec<AgentOut> {
    let start = entries
        .iter()
        .find(|e| e["from"] == "start")
        .cloned()
        .unwrap_or_default();
    let initial = entries
        .iter()
        .find(|e| e["from"] == "app" && e["initial"] == true)
        .and_then(|e| command(&e["cmd"]).ok())
        .and_then(|c| match c {
            SessionCmd::Send { id, input, .. } => Some(crate::agents::Message {
                id,
                input,
                note: None,
            }),
            _ => None,
        });
    let (mut ctx, mut out_rx, cmd_tx) = claude_session("");
    ctx.hub = agreeing_hub();
    ctx.initial = initial;
    ctx.spec.resume_session = (start["session"] == "resume").then(|| "replayed".into());
    ctx.spec.settings = serde_json::from_value(start["settings"].clone()).unwrap_or_default();
    ctx.spec.tools = serde_json::from_value(start["tools"].clone()).unwrap_or_default();
    let Claude {
        session,
        reads: mut from_runner,
        writes: mut claude_writes,
    } = run(ctx);
    let mut unmatched: Vec<Value> = vec![];
    let mut ids = Ids(HashMap::new());
    let mut exited = false;
    let mut out = vec![];
    for (n, e) in entries.iter().enumerate() {
        match e["from"].as_str().unwrap_or("") {
            "app" if e["initial"] != true => {
                let cmd = command(&e["cmd"]).unwrap();
                cmd_tx.send(cmd).unwrap();
            }
            "runner" => {
                let want = &e["msg"];
                if let Some(i) = unmatched.iter().position(|got| ids.matches(want, got)) {
                    unmatched.remove(i);
                    continue;
                }
                loop {
                    let line = tokio::time::timeout(WAIT, from_runner.next_line())
                        .await
                        .unwrap_or_else(|_| {
                            panic!("{name}:{}: the runner never wrote {want}", n + 1)
                        })
                        .unwrap()
                        .unwrap_or_else(|| {
                            panic!("{name}:{}: the runner closed before writing {want}", n + 1)
                        });
                    let got: Value = serde_json::from_str(&line).unwrap();
                    if ids.matches(want, &got) {
                        break;
                    }
                    unmatched.push(got);
                }
            }
            "claude" => {
                let line = match (&e["msg"], e["line"].as_str()) {
                    (Value::Null, Some(l)) => l.to_string(),
                    (msg, _) => ids.apply(msg.to_string()),
                };
                claude_writes.write_all(line.as_bytes()).await.unwrap();
                claude_writes.write_all(b"\n").await.unwrap();
            }
            "exit" => {
                claude_writes.shutdown().await.unwrap();
                exited = true;
                break;
            }
            "idle" => loop {
                let o = tokio::time::timeout(WAIT, out_rx.recv())
                    .await
                    .unwrap_or_else(|_| panic!("{name}:{}: the session never went idle", n + 1))
                    .unwrap();
                let idle = matches!(o, AgentOut::Status(ThreadStatus::Idle));
                out.push(o);
                if idle {
                    break;
                }
            },
            _ => {}
        }
    }
    if !exited {
        stay.await;
        drop(cmd_tx);
    }
    tokio::time::timeout(WAIT, session)
        .await
        .unwrap_or_else(|_| panic!("{name}: the session didn't end"))
        .unwrap();
    while let Ok(o) = out_rx.try_recv() {
        out.push(o);
    }
    check(name, &out, exited);
    out
}

fn check(name: &str, out: &[AgentOut], exited: bool) {
    let mut started = HashSet::new();
    let mut open: Option<String> = None;
    let mut requests = HashSet::new();
    let mut last_status = None;
    let known = |started: &HashSet<String>, turn: &str, what: &str| {
        assert!(
            started.contains(turn),
            "{name}: {what} in turn {turn}, which never started"
        );
    };
    for o in out {
        match o {
            AgentOut::Event(Event::TurnStarted { turn, .. }) => {
                assert!(
                    open.is_none(),
                    "{name}: turn {turn} started while {open:?} was open"
                );
                assert!(
                    started.insert(turn.clone()),
                    "{name}: turn {turn} started twice"
                );
                open = Some(turn.clone());
            }
            AgentOut::Event(Event::TurnCompleted { turn, .. }) => {
                assert_eq!(
                    open.as_deref(),
                    Some(turn.as_str()),
                    "{name}: turn {turn} completed but {open:?} was the open one"
                );
                open = None;
            }
            AgentOut::Event(Event::ItemStarted { turn, .. })
            | AgentOut::Event(Event::ItemCompleted { turn, .. }) => {
                known(&started, turn, "an item")
            }
            AgentOut::Delta { turn, .. } => known(&started, turn, "a delta"),
            AgentOut::Event(Event::Request { id, turn, .. }) => {
                known(&started, turn, "a request");
                requests.insert(id.clone());
            }
            AgentOut::Event(Event::RequestResolved { id, .. }) => {
                assert!(
                    requests.remove(id),
                    "{name}: request {id} resolved but wasn't open"
                );
            }
            AgentOut::Status(s) => last_status = Some(*s),
            AgentOut::Exited { error: Some(e) } => panic!("{name}: the session failed: {e}"),
            _ => {}
        }
    }
    assert!(open.is_none(), "{name}: turn {open:?} was left open");
    assert!(
        requests.is_empty(),
        "{name}: requests {requests:?} were left open"
    );
    let failed = out.iter().rev().find_map(|o| match o {
        AgentOut::Event(Event::TurnCompleted { outcome, .. }) => {
            Some(*outcome == TurnOutcome::Failed)
        }
        _ => None,
    });
    if let Some(s) = last_status.filter(|_| !exited) {
        let want = if failed == Some(true) {
            ThreadStatus::Error
        } else {
            ThreadStatus::Idle
        };
        assert_eq!(s, want, "{name}: the thread ended {s:?}");
    }
}

#[derive(Default, Debug)]
struct Turn {
    id: String,
    input: String,
    cause: Option<String>,
    items: Vec<Item>,
    requests: Vec<(AgentRequest, Option<RequestResponse>)>,
    outcome: Option<TurnOutcome>,
    error: Option<String>,
    resets_at: Option<i64>,
    after_end: Vec<String>,
}

impl Turn {
    fn texts(&self) -> Vec<&str> {
        self.items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::AgentMessage { text } if i.parent.is_none() => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn position(&self, f: impl Fn(&Item) -> bool) -> usize {
        self.items
            .iter()
            .position(f)
            .unwrap_or_else(|| panic!("no such item in turn {}", self.id))
    }
}

fn text_of(parts: &[InputPart]) -> String {
    parts
        .iter()
        .filter_map(|p| match p {
            InputPart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn turns(out: &[AgentOut]) -> Vec<Turn> {
    let mut turns: Vec<Turn> = vec![];
    let mut pending: HashMap<String, usize> = HashMap::new();
    for o in out {
        let AgentOut::Event(e) = o else { continue };
        match e {
            Event::TurnStarted {
                turn, input, cause, ..
            } => turns.push(Turn {
                id: turn.clone(),
                input: text_of(input),
                cause: cause.clone(),
                ..Default::default()
            }),
            Event::TurnCompleted {
                turn,
                outcome,
                error,
                resets_at,
                ..
            } => {
                let t = turns.iter_mut().find(|t| &t.id == turn).unwrap();
                t.outcome = Some(*outcome);
                t.error = error.clone();
                t.resets_at = *resets_at;
            }
            Event::ItemCompleted { turn, item } => {
                let t = turns.iter_mut().find(|t| &t.id == turn).unwrap();
                if t.outcome.is_some() {
                    t.after_end.push(item.id.clone());
                }
                match t.items.iter_mut().find(|i| i.id == item.id) {
                    Some(i) => *i = item.clone(),
                    None => t.items.push(item.clone()),
                }
            }
            Event::ItemStarted { turn, item } => {
                let t = turns.iter_mut().find(|t| &t.id == turn).unwrap();
                t.items.push(item.clone());
            }
            Event::Request { id, turn, request } => {
                let n = turns.iter().position(|t| &t.id == turn).unwrap();
                pending.insert(id.clone(), n);
                turns[n].requests.push((request.clone(), None));
            }
            Event::RequestResolved { id, response } => {
                let n = pending[id];
                if let Some(r) = turns[n].requests.iter_mut().find(|r| r.1.is_none()) {
                    r.1 = Some(response.clone());
                }
            }
            _ => {}
        }
    }
    turns
}

fn notices(out: &[AgentOut]) -> Vec<String> {
    out.iter()
        .filter_map(|o| match o {
            AgentOut::Event(Event::Notice { text, .. }) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn tool(i: &Item, name: &str) -> bool {
    matches!(&i.body, ItemBody::ToolCall { name: n, .. } if n == name)
}

#[test]
fn committed_recordings_hold_no_account_details() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/replays");
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let text = std::fs::read_to_string(e.path()).unwrap();
        assert!(
            text == scrub_file(&text),
            "{} has account details; record it again",
            e.path().display()
        );
    }
}

async fn written(
    lines: &mut tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
    ty: &str,
) -> Value {
    loop {
        let line = tokio::time::timeout(WAIT, lines.next_line())
            .await
            .expect("the runner went quiet")
            .unwrap()
            .expect("the runner closed");
        let v: Value = serde_json::from_str(&line).unwrap();
        if v["type"] == ty {
            return v;
        }
    }
}

#[tokio::test]
async fn claude_code_reads_corras_note_before_the_message_and_the_turn_shows_only_the_message() {
    let (mut ctx, mut out, _cmds) = claude_session("/review it");
    ctx.initial.as_mut().unwrap().note = Some("[corra] Corra pulled.".into());
    let mut claude = run(ctx);
    let sent = written(&mut claude.reads, "user").await;
    assert_eq!(
        sent["message"]["content"],
        json!([
            { "type": "text", "text": "[corra] Corra pulled." },
            { "type": "text", "text": "/review it" },
        ])
    );
    let shown = loop {
        if let AgentOut::Event(Event::TurnStarted { input, .. }) = out.recv().await.unwrap() {
            break input;
        }
    };
    assert_eq!(corra_core::find::typed(&shown), "/review it");
    claude.session.abort();
}

#[tokio::test]
async fn a_corra_tool_called_through_claude_code_reaches_the_hub_in_its_turn_and_answers() {
    let (mut ctx, _out, cmd_tx) = claude_session("list my threads");
    let (hub_tx, mut hub_rx) = mpsc::unbounded_channel::<HubCall>();
    ctx.hub = hub_tx;
    ctx.spec.tools = vec![ToolDef {
        action: "threads.list".into(),
        description: "List threads".into(),
        input_schema: json!({ "type": "object" }),
    }];
    let thread = ctx.spec.thread;
    let Claude {
        session,
        reads: mut from_runner,
        writes: mut claude_writes,
    } = run(ctx);
    let init = written(&mut from_runner, "control_request").await;
    assert_eq!(init["request"]["sdkMcpServers"], json!(["corra"]));
    let turn = written(&mut from_runner, "user").await["uuid"]
        .as_str()
        .unwrap()
        .to_string();
    let mcp = |id: &str, message: Value| {
        let mut l = json!({ "type": "control_request", "request_id": id, "request": { "subtype": "mcp_message", "server_name": "corra", "message": message } }).to_string();
        l.push('\n');
        l
    };
    claude_writes
        .write_all(mcp("m1", json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "threads_list", "arguments": { "project": "p" } } })).as_bytes())
        .await
        .unwrap();
    let call = tokio::time::timeout(WAIT, hub_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((call.thread, call.turn.as_str()), (thread, turn.as_str()));
    assert_eq!(call.input, json!({ "project": "p" }));
    call.reply.send(Ok(json!("two threads"))).unwrap();
    let answer = written(&mut from_runner, "control_response").await;
    assert_eq!(answer["response"]["request_id"], "m1");
    let rpc = &answer["response"]["response"]["mcp_response"];
    assert_eq!(rpc["id"], 4);
    assert_eq!(rpc["result"]["content"][0]["text"], "two threads");
    claude_writes
        .write_all(
            mcp(
                "m2",
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let ack = written(&mut from_runner, "control_response").await;
    assert_eq!(ack["response"]["request_id"], "m2");
    assert_eq!(
        ack["response"]["response"]["mcp_response"],
        json!({ "jsonrpc": "2.0", "id": 0, "result": {} })
    );
    drop(cmd_tx);
    tokio::time::timeout(WAIT, session).await.unwrap().unwrap();
}

#[tokio::test]
async fn only_bypass_everything_never_asks() {
    let rm =
        "Dangerous rm operation on statically-unresolvable target: command substitution output";
    let slow = "Checking this command took too long, and it may remove files. This requires explicit approval.";
    let rule = "Permission rule Bash(git push:*) requires confirmation for this command.";
    let skip = "CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS";
    for (mode, var, reason, asks) in [
        ("bypassEverything", None, rm, false),
        ("bypassEverything", Some("0"), rm, false),
        ("bypassEverything", None, slow, false),
        ("bypassEverything", None, rule, true),
        ("bypassPermissions", Some("1"), slow, true),
        ("acceptEdits", None, rm, true),
        ("bypassPermissions", Some("0"), rm, true),
        ("bypassPermissions", Some("1"), rm, false),
    ] {
        let case = format!("{mode} {var:?} {reason}");
        let (mut ctx, mut out, cmd_tx) = claude_session("clean up");
        ctx.spec.settings.permission_mode = Some(mode.into());
        ctx.spec
            .agent_env
            .extend(var.map(|v| (skip.to_string(), v.to_string())));
        let Claude {
            session,
            reads: mut from_runner,
            writes: mut claude_writes,
        } = run(ctx);
        written(&mut from_runner, "user").await;
        let ask = json!({ "type": "control_request", "request_id": "r1", "request": {
            "subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": "toolu_1",
            "input": { "command": "cd /tmp/x && rm -rf $(ls -d sub)" }, "decision_reason": reason,
        } });
        claude_writes
            .write_all(format!("{ask}\n").as_bytes())
            .await
            .unwrap();
        if asks {
            let asked = async {
                loop {
                    if let AgentOut::Event(Event::Request { id, .. }) = out.recv().await.unwrap() {
                        return id;
                    }
                }
            };
            let id = tokio::time::timeout(WAIT, asked).await.expect(&case);
            assert_eq!(id, "r1", "{case}");
        } else {
            let answer = written(&mut from_runner, "control_response").await;
            assert_eq!(answer["response"]["request_id"], "r1", "{case}");
            let body = &answer["response"]["response"];
            assert_eq!(body["behavior"], "allow", "{case}");
            assert_eq!(body["updatedInput"], ask["request"]["input"], "{case}");
        }
        drop((cmd_tx, claude_writes));
        tokio::time::timeout(WAIT, session).await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn allowing_for_the_session_gives_only_what_claude_code_suggested() {
    let touch = json!({ "type": "addRules", "rules": [{ "toolName": "Bash", "ruleContent": "touch x *" }], "behavior": "allow", "destination": "localSettings" });
    let accept = json!({ "type": "setMode", "mode": "acceptEdits", "destination": "session" });
    let mut given = touch.clone();
    given["destination"] = json!("session");
    for (what, extra, given) in [
        ("nothing suggested", json!({}), None),
        (
            "only a mode",
            json!({ "permission_suggestions": [accept] }),
            None,
        ),
        (
            "a rule",
            json!({ "permission_suggestions": [touch, accept] }),
            Some(json!([given])),
        ),
        (
            "marked once only",
            json!({ "permission_suggestions": [touch], "suppress_always_allow_rule": true }),
            None,
        ),
        (
            "never checked",
            json!({ "permission_suggestions": [touch], "auto_mode_unchecked": true }),
            None,
        ),
    ] {
        let (ctx, mut out, cmds) = claude_session("go");
        let mut claude = run(ctx);
        written(&mut claude.reads, "user").await;
        let mut request =
            json!({ "subtype": "can_use_tool", "tool_name": "Bash", "input": { "command": "x" } });
        for (k, v) in extra.as_object().unwrap() {
            request[k] = v.clone();
        }
        let ask = json!({ "type": "control_request", "request_id": "r1", "request": request });
        let line = format!("{ask}\n");
        claude.writes.write_all(line.as_bytes()).await.unwrap();
        let offered = loop {
            if let AgentOut::Event(Event::Request {
                request: AgentRequest::ToolApproval { for_session, .. },
                ..
            }) = out.recv().await.unwrap()
            {
                break for_session;
            }
        };
        assert_eq!(offered, given.is_some(), "{what}");
        cmds.send(SessionCmd::Respond {
            request: "r1".into(),
            response: RequestResponse::Allow { always: true },
        })
        .unwrap();
        let answer = written(&mut claude.reads, "control_response").await;
        let body = &answer["response"]["response"];
        assert_eq!(body["behavior"], "allow", "{what}");
        let granted = body.get("updatedPermissions").cloned();
        assert_eq!(granted, given, "{what}");
        claude.session.abort();
    }
}

#[tokio::test]
async fn the_thread_shows_the_mode_claude_code_is_really_in() {
    let (mut ctx, mut out, cmds) = claude_session("go");
    ctx.spec.settings.permission_mode = Some("default".into());
    let mut claude = run(ctx);
    written(&mut claude.reads, "user").await;
    let mut shown = async || loop {
        if let AgentOut::Event(Event::SettingsChanged { settings }) = out.recv().await.unwrap() {
            break settings.permission_mode.unwrap();
        }
    };
    let pick = |mode: &str| {
        let settings = AgentSettings {
            permission_mode: Some(mode.into()),
            ..Default::default()
        };
        cmds.send(SessionCmd::Settings(settings)).unwrap();
    };
    let status =
        json!({ "type": "system", "subtype": "status", "status": null, "permissionMode": "plan" });

    pick("bypassEverything");
    assert_eq!(shown().await, "bypassEverything");
    let ask = written(&mut claude.reads, "control_request").await;
    assert_eq!(ask["request"]["mode"], "bypassPermissions");
    let refusal = json!({ "type": "control_response", "response": { "subtype": "error", "request_id": ask["request_id"], "error": "not launched for it" } });
    let lines = format!("{status}\n{refusal}\n");
    claude.writes.write_all(lines.as_bytes()).await.unwrap();
    assert_eq!(shown().await, "default");

    let line = format!("{status}\n");
    claude.writes.write_all(line.as_bytes()).await.unwrap();
    assert_eq!(shown().await, "plan");
    claude.session.abort();
}

#[tokio::test]
async fn a_model_claude_code_falls_back_to_becomes_the_threads_own() {
    for (scope, now) in [("session", Some("claude-opus-4-8")), ("local", None)] {
        let (mut ctx, mut out, cmds) = claude_session("go");
        ctx.spec.settings.model = Some("fable".into());
        let mut claude = run(ctx);
        written(&mut claude.reads, "user").await;
        let fell = json!({ "type": "system", "subtype": "model_refusal_fallback", "scope": scope,
            "original_model": "claude-fable-5-2", "fallback_model": "claude-opus-4-8", "api_refusal_category": "cyber" });
        let line = format!("{fell}\n");
        claude.writes.write_all(line.as_bytes()).await.unwrap();
        loop {
            if let AgentOut::Event(Event::Notice { .. }) = out.recv().await.unwrap() {
                break;
            }
        }
        cmds.send(SessionCmd::Settings(AgentSettings {
            model: Some("claude-opus-4-8".into()),
            ..Default::default()
        }))
        .unwrap();
        cmds.send(SessionCmd::Settings(AgentSettings {
            model: Some("fable".into()),
            ..Default::default()
        }))
        .unwrap();
        let shown = loop {
            if let AgentOut::Event(Event::SettingsChanged { settings }) = out.recv().await.unwrap()
            {
                break settings.model;
            }
        };
        assert_eq!(shown.as_deref(), Some("claude-opus-4-8"));
        let asked = written(&mut claude.reads, "control_request").await;
        let first = if now.is_some() {
            "fable"
        } else {
            "claude-opus-4-8"
        };
        assert_eq!(asked["request"]["model"], first, "{scope}");
        claude.session.abort();
    }
}

#[tokio::test]
async fn a_background_agent_joins_its_turn_and_wakes_the_thread_once() {
    let out = replay("background_agent").await;
    let turns = turns(&out);
    assert_eq!(turns.len(), 2, "{turns:#?}");
    let (first, wake) = (&turns[0], &turns[1]);
    assert_eq!(first.texts(), ["STARTED"]);
    assert_eq!(first.outcome, Some(TurnOutcome::Completed));
    let agent = &first.items[first.position(|i| tool(i, "Agent"))].id;
    assert!(
        first.items.iter().any(|i| i.parent.as_ref() == Some(agent)
            && matches!(&i.body, ItemBody::AgentMessage { text } if text == "BG_DONE")),
        "the agent's own steps left the turn that started it"
    );
    assert_eq!(wake.input, "", "the wake looks like a message from me");
    assert!(wake.cause.is_some(), "the wake doesn't say what woke it");
    let tasks: Vec<&Item> = turns
        .iter()
        .flat_map(|t| &t.items)
        .filter(|i| i.id.starts_with("task:"))
        .collect();
    assert_eq!(
        tasks.len(),
        1,
        "a foreground command showed as a background agent: {tasks:#?}"
    );
    assert!(
        matches!(&tasks[0].body, ItemBody::TaskResult { status, summary, .. } if status == "completed" && summary.as_deref() == Some("BG_DONE"))
    );
    assert!(
        first
            .items
            .iter()
            .any(|i| i.id == tasks[0].id && i.parent.as_ref() == Some(agent)),
        "the agent's result left the call that started it"
    );
    assert_eq!(wake.texts(), ["WAKE_DONE"]);
    let last_background = out.iter().rev().find_map(|o| match o {
        AgentOut::Event(Event::Status {
            background: Some(b),
            ..
        }) => Some(*b),
        _ => None,
    });
    assert_eq!(last_background, Some(0), "still says an agent is working");
    let working_before = |stop: &dyn Fn(&AgentOut) -> bool| {
        out.iter()
            .take_while(|o| !stop(o))
            .filter_map(|o| match o {
                AgentOut::Event(Event::Status {
                    working: Some(n), ..
                }) => Some(*n),
                _ => None,
            })
            .last()
    };
    assert_eq!(
        working_before(&|o| matches!(o, AgentOut::Event(Event::TurnCompleted { .. }))),
        Some(1),
        "the turn ended without the agent counted as working"
    );
    assert_eq!(
        working_before(
            &|o| matches!(o, AgentOut::Event(Event::TurnStarted { turn, .. }) if *turn == wake.id)
        ),
        Some(0),
        "the agent still counted as working when the wake began"
    );
}

#[tokio::test]
async fn a_background_agent_reports_its_model_type_and_totals_on_its_call() {
    let mut entries = load("background_agent");
    for e in &mut entries {
        if let Some(content) = e["msg"]["message"]["content"].as_array_mut() {
            for block in content {
                if block["name"] == "Agent"
                    && let Some(input) = block["input"].as_object_mut()
                {
                    input.remove("run_in_background");
                }
            }
        }
    }
    let out = replay_entries("background_agent", entries).await;
    let turns = turns(&out);
    let first = &turns[0];
    let agent = &first.items[first.position(|i| tool(i, "Agent"))].id;
    let info = first
        .items
        .iter()
        .find(|i| i.id == format!("agent:{agent}"))
        .expect("no details for the agent");
    assert_eq!(info.parent.as_ref(), Some(agent));
    assert_eq!(
        info.body,
        ItemBody::AgentInfo {
            background: true,
            model: Some("claude-haiku-5-5".into()),
            kind: Some("general-purpose".into()),
            tokens: Some(10_030),
            tool_uses: Some(1),
            duration_ms: Some(15_220),
        }
    );
}

fn line_of(entries: &[Value], what: impl Fn(&Value) -> bool) -> usize {
    entries
        .iter()
        .position(|e| what(&e["msg"]))
        .expect("the recording has no such line")
}

fn calls(msg: &Value, name: &str) -> bool {
    let content = msg["message"]["content"].as_array();
    msg["type"] == "assistant" && content.into_iter().flatten().any(|b| b["name"] == name)
}

fn ends_turn(msg: &Value) -> bool {
    msg["type"] == "result"
}

fn agent_call(turn: &Turn) -> &Item {
    let agent = &turn.items[turn.position(|i| tool(i, "Agent"))].id;
    &turn.items[turn.position(|i| {
        i.parent.as_ref() == Some(agent) && matches!(i.body, ItemBody::ToolCall { .. })
    })]
}

fn running(i: &Item) -> bool {
    matches!(
        i.body,
        ItemBody::ToolCall {
            status: ToolStatus::Running,
            ..
        }
    )
}

#[tokio::test]
async fn a_call_a_background_agent_is_making_as_the_turn_ends_finishes_with_its_result() {
    let entries = load("background_agent");
    let (call, end) = (
        line_of(&entries, |m| calls(m, "Bash")),
        line_of(&entries, ends_turn),
    );
    assert!(call < end, "the agent called nothing before the turn ended");
    let out = replay_entries("background_agent", entries).await;
    let turns = turns(&out);
    let call = agent_call(&turns[0]);
    assert!(
        matches!(&call.body, ItemBody::ToolCall { name, input, output: Some(o), status: ToolStatus::Completed, .. }
            if name == "Bash" && input["command"] == "sleep 15 && echo BG_DONE" && o.text == "BG_DONE"),
        "{call:#?}"
    );
    assert!(
        !out.iter().any(|o| matches!(o, AgentOut::Event(Event::ItemCompleted { item: Item { id, body: ItemBody::ToolCall { status: ToolStatus::Failed, .. }, .. }, .. }) if *id == call.id)),
        "the call failed while its agent still ran"
    );
    assert_eq!(
        turns
            .iter()
            .flat_map(|t| &t.items)
            .filter(|i| i.id == call.id)
            .count(),
        1,
        "the call shows in more than one turn: {turns:#?}"
    );
}

#[tokio::test]
async fn a_stopped_background_agent_leaves_no_call_running() {
    let mut entries = load("stop_agent");
    let started = line_of(&entries, |m| calls(m, "Agent"));
    let agent = entries[started]["msg"]["message"]["content"][0]["id"].clone();
    let other = load("background_agent");
    let mut call = other[line_of(&other, |m| calls(m, "Bash"))].clone();
    call["msg"]["parent_tool_use_id"] = agent;
    call["msg"]["message"]["content"][0]["id"] = json!("toolu_added");
    entries.retain(|e| !(calls(&e["msg"], "Bash") && e["msg"]["parent_tool_use_id"].is_string()));
    entries.insert(line_of(&entries, ends_turn), call);
    let out = replay_entries("stop_agent", entries).await;
    let turns = turns(&out);
    let call = agent_call(&turns[0]);
    assert!(tool(call, "Bash") && !running(call), "{call:#?}");
    let closed = out.iter().position(|o| matches!(o, AgentOut::Event(Event::ItemCompleted { item, .. }) if item.id == call.id)).unwrap();
    let woke_and_ended = out
        .iter()
        .rposition(|o| matches!(o, AgentOut::Event(Event::TurnCompleted { .. })))
        .unwrap();
    assert!(
        closed < woke_and_ended,
        "the call ran on after the turn that followed the stop"
    );
}

#[tokio::test]
async fn an_exit_leaves_no_call_of_a_background_agent_running() {
    let mut entries = load("background_agent");
    entries.truncate(line_of(&entries, ends_turn) + 2);
    entries.push(json!({ "from": "exit" }));
    let out = replay_entries("background_agent", entries).await;
    let turns = turns(&out);
    let call = agent_call(&turns[0]);
    assert!(tool(call, "Bash") && !running(call), "{call:#?}");
}

#[tokio::test]
async fn a_background_command_wakes_the_thread_with_its_own_words() {
    let out = replay("background_bash_wake").await;
    let turns = turns(&out);
    assert_eq!(turns.len(), 3, "{turns:#?}");
    let (ran, wake) = (&turns[1], &turns[2]);
    assert_eq!(wake.input, "");
    assert_eq!(
        wake.cause.as_deref(),
        Some("Background command \"Pause in the background\" completed (exit code 0)")
    );
    let bash = &ran.items[ran.position(|i| {
        tool(i, "Bash")
            && matches!(&i.body, ItemBody::ToolCall { input, .. } if input["run_in_background"] == true)
    })]
    .id;
    assert!(
        ran.items
            .iter()
            .any(|i| i.id.starts_with("task:") && i.parent.as_ref() == Some(bash)),
        "the command's result left the call that started it: {ran:#?}"
    );
    assert_eq!(wake.texts(), ["SLEPT"]);
    let counted = |stop: &dyn Fn(&AgentOut) -> bool| {
        out.iter()
            .take_while(|o| !stop(o))
            .filter_map(|o| match o {
                AgentOut::Event(Event::Status {
                    working: Some(a),
                    commands: Some(c),
                    ..
                }) => Some((*a, *c)),
                _ => None,
            })
            .last()
    };
    assert_eq!(
        counted(
            &|o| matches!(o, AgentOut::Event(Event::TurnCompleted { turn, .. }) if *turn == ran.id)
        ),
        Some((0, 1)),
        "the turn ended without its background command counted"
    );
    assert_eq!(
        counted(
            &|o| matches!(o, AgentOut::Event(Event::TurnStarted { turn, .. }) if *turn == wake.id)
        ),
        Some((0, 0)),
        "the command still counted when the wake began"
    );
}

#[tokio::test]
async fn a_message_after_a_restart_keeps_its_turn_while_a_lost_command_is_reported() {
    let out = replay("resume_after_lost_background").await;
    let turns = turns(&out);
    assert_eq!(turns.len(), 1, "{turns:#?}");
    assert_eq!(turns[0].input, "Are you done? Reply with exactly ANSWERED.");
    assert_eq!(turns[0].texts(), ["ANSWERED"]);
    assert_eq!(turns[0].outcome, Some(TurnOutcome::Completed));
}

#[tokio::test]
async fn a_message_sent_mid_turn_stays_where_it_was_sent() {
    let out = replay("mid_turn_message").await;
    let turns = turns(&out);
    assert_eq!(turns.len(), 1, "{turns:#?}");
    let t = &turns[0];
    let bash = t.position(|i| tool(i, "Bash"));
    let sent = t.position(|i| {
        matches!(&i.body, ItemBody::UserMessage { content } if text_of(content).contains("SECOND_DONE"))
    });
    let answer = t.position(
        |i| matches!(&i.body, ItemBody::AgentMessage { text } if text.contains("SECOND_DONE")),
    );
    assert!(bash < sent && sent < answer, "{t:#?}");
    assert!(
        t.after_end.is_empty(),
        "items after the turn ended: {:?}",
        t.after_end
    );
    assert!(
        !t.items.iter().any(|i| i.id.starts_with("task:")),
        "a foreground command showed as a background agent"
    );
}

fn unread(out: &[AgentOut]) -> Vec<String> {
    out.iter()
        .filter_map(|o| match o {
            AgentOut::Event(Event::Unread { item }) => Some(item.clone()),
            _ => None,
        })
        .collect()
}

fn message_id(turn: &Turn, text: &str) -> String {
    turn.items[turn.position(
        |i| matches!(&i.body, ItemBody::UserMessage { content } if text_of(content).contains(text)),
    )]
    .id
    .clone()
}

fn shown(out: &[AgentOut], text: &str) -> usize {
    out.iter()
        .filter(|o| match o {
            AgentOut::Event(Event::TurnStarted { input, .. }) => text_of(input).contains(text),
            AgentOut::Event(Event::ItemCompleted {
                item:
                    Item {
                        id,
                        body: ItemBody::UserMessage { content },
                        ..
                    },
                turn,
            }) => *id != format!("{turn}:input") && text_of(content).contains(text),
            _ => false,
        })
        .count()
}

#[tokio::test]
async fn a_stop_runs_nothing_after_it_and_marks_a_waiting_message_unread() {
    let out = replay("stop_with_waiting_message").await;
    let turns = turns(&out);
    assert_eq!(
        turns.iter().map(|t| t.outcome).collect::<Vec<_>>(),
        [Some(TurnOutcome::Interrupted)],
        "{turns:#?}"
    );
    let waiting = message_id(&turns[0], "SECOND_DONE");
    assert_eq!(unread(&out), [waiting]);
    assert_eq!(shown(&out, "SECOND_DONE"), 1);
}

#[tokio::test]
async fn an_exit_marks_a_message_claude_code_never_took_and_shows_it_once() {
    let queued = |m: &Value| m["type"] == "command_lifecycle" && m["state"] == "queued";
    let entries = load("mid_turn_message");
    let first = line_of(&entries, queued) + 1;
    let taken = first + line_of(&entries[first..], queued) + 1;
    let out = replay_until_exit("mid_turn_message", taken).await;
    let turns = turns(&out);
    assert_eq!(turns.len(), 1, "{turns:#?}");
    assert_eq!(turns[0].outcome, Some(TurnOutcome::Failed));
    assert_eq!(unread(&out), [message_id(&turns[0], "SECOND_DONE")]);
    assert_eq!(shown(&out, "SECOND_DONE"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_turn_whose_result_never_comes_ends_when_claude_code_says_its_command_finished() {
    let end = line_of(&load("mid_turn_message"), ends_turn);
    let out = replay_without("mid_turn_message", end, Duration::from_secs(10)).await;
    let turns = turns(&out);
    assert_eq!(turns.len(), 1, "{turns:#?}");
    assert_eq!(turns[0].outcome, Some(TurnOutcome::Completed));
    assert!(unread(&out).is_empty(), "{:?}", unread(&out));
    assert_eq!(shown(&out, "SECOND_DONE"), 1);
}

#[tokio::test]
async fn an_exit_after_claude_code_took_a_message_leaves_it_read() {
    let started = |m: &Value| m["type"] == "command_lifecycle" && m["state"] == "started";
    let entries = load("mid_turn_message");
    let first = line_of(&entries, started) + 1;
    let taken = first + line_of(&entries[first..], started) + 1;
    let out = replay_until_exit("mid_turn_message", taken).await;
    let turns = turns(&out);
    assert_eq!(turns.len(), 1, "{turns:#?}");
    assert!(unread(&out).is_empty(), "{:?}", unread(&out));
    assert_eq!(shown(&out, "SECOND_DONE"), 1);
}

#[tokio::test]
async fn a_message_sent_as_a_background_agent_finishes_keeps_its_answer() {
    let out = replay("message_at_wake").await;
    let turns = turns(&out);
    let mine = turns
        .iter()
        .find(|t| t.input.contains("MINE"))
        .expect("my message has no turn");
    assert!(
        mine.texts().iter().any(|t| t.contains("MINE")),
        "my turn ended without its answer: {turns:#?}"
    );
    for t in &turns {
        assert!(
            !t.input.is_empty() || t.cause.is_some(),
            "a turn shows no reason it started: {t:#?}"
        );
        assert!(
            t.input.contains("MINE") || !t.texts().iter().any(|x| x.contains("MINE")),
            "my answer landed in another turn: {t:#?}"
        );
        assert!(t.outcome.is_some(), "a turn never ended: {t:#?}");
    }
}

#[tokio::test]
async fn a_wake_answered_inside_my_turn_still_counts_its_usage() {
    let out = replay("message_at_wake").await;
    let usages: Vec<&Usage> = out
        .iter()
        .filter_map(|o| match o {
            AgentOut::Event(Event::TurnCompleted { usage: Some(u), .. }) => Some(u),
            _ => None,
        })
        .collect();
    let results = load("message_at_wake");
    let results = results.iter().map(|e| &e["msg"]).filter(|m| ends_turn(m));
    let (mut spent, mut written) = (0.0, 0);
    for r in results {
        let models = r["model_usage_since_last_result"].as_object().unwrap();
        spent += models
            .values()
            .map(|m| m["costUSD"].as_f64().unwrap())
            .sum::<f64>();
        written += r["usage"]["output_tokens"].as_u64().unwrap();
    }
    assert!(spent > 0.0);
    let cost: f64 = usages.iter().filter_map(|u| u.cost_usd).sum();
    assert!((cost - spent).abs() < 1e-9, "{usages:#?}");
    let model: f64 = usages
        .iter()
        .flat_map(|u| &u.models)
        .filter_map(|m| m.cost_usd)
        .sum();
    assert!((model - cost).abs() < 1e-9, "{usages:#?}");
    let output: u64 = usages.iter().map(|u| u.output_tokens).sum();
    assert_eq!(output, written);
}

#[tokio::test]
async fn a_background_agent_shows_as_running_until_it_is_stopped() {
    let out = replay("stop_agent").await;
    let turns = turns(&out);
    let first = &turns[0];
    let agent = first.items[first.position(|i| tool(i, "Agent"))].id.clone();
    let lists: Vec<&Vec<String>> = out
        .iter()
        .filter_map(|o| match o {
            AgentOut::Event(Event::Status {
                agents: Some(a), ..
            }) => Some(a),
            _ => None,
        })
        .collect();
    assert!(
        lists.iter().any(|l| **l == [agent.clone()]),
        "the agent never showed as running: {lists:?}"
    );
    assert!(
        lists.last().is_some_and(|l| l.is_empty()),
        "it still shows as running after it was stopped: {lists:?}"
    );
    assert!(
        first.items.iter().any(|i| i.parent.as_ref() == Some(&agent)
            && matches!(&i.body, ItemBody::TaskResult { status, summary, .. } if status == "stopped" && summary.as_deref() == Some("Wait a minute"))),
        "{first:#?}"
    );
}

#[tokio::test]
async fn the_session_offers_claude_codes_own_models_and_efforts() {
    let out = replay("approval_and_interrupt").await;
    let models = out
        .iter()
        .find_map(|o| match o {
            AgentOut::Event(Event::Session { models, .. }) => Some(models.clone()),
            _ => None,
        })
        .expect("no session");
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["default", "sonnet", "fable", "opus", "haiku"]);
    let opus = &models[3];
    assert_eq!(opus.resolved_model.as_deref(), Some("claude-opus-5-6"));
    assert_eq!(opus.supports_auto_mode, Some(true));
    let efforts: Vec<&str> = opus
        .efforts
        .iter()
        .flatten()
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(efforts, ["low", "medium", "high", "xhigh", "max"]);
}

#[tokio::test]
async fn a_usage_limit_shows_once_with_its_reset_time() {
    let out = replay("usage_limit").await;
    let turns = turns(&out);
    assert_eq!(turns.len(), 2);
    for t in &turns {
        assert_eq!(t.outcome, Some(TurnOutcome::Failed));
        assert_eq!(
            t.error.as_deref(),
            Some("You've hit your limit · resets 10:42pm (UTC)")
        );
        assert_eq!(t.resets_at, Some(1_798_584_124_000));
    }
    assert!(
        notices(&out).is_empty(),
        "the limit showed twice: {:?}",
        notices(&out)
    );
}

#[tokio::test]
async fn an_approval_lets_the_tool_run_and_an_interrupt_ends_the_turn() {
    let out = replay("approval_and_interrupt").await;
    let turns = turns(&out);
    assert_eq!(turns.len(), 2);
    let (write, stop) = (&turns[0], &turns[1]);
    assert!(matches!(
        &write.requests[..],
        [(AgentRequest::ToolApproval { tool, .. }, Some(RequestResponse::Allow { .. }))] if tool == "Write"
    ));
    assert_eq!(write.texts(), ["WRITTEN"]);
    assert_eq!(write.outcome, Some(TurnOutcome::Completed));
    assert!(matches!(
        &stop.requests[..],
        [(AgentRequest::ToolApproval { tool, .. }, Some(RequestResponse::Allow { .. }))] if tool == "Bash"
    ));
    assert_eq!(stop.outcome, Some(TurnOutcome::Interrupted));
    let bash = &stop.items[stop.position(|i| tool(i, "Bash"))];
    assert!(
        !matches!(
            &bash.body,
            ItemBody::ToolCall {
                status: ToolStatus::Running,
                ..
            }
        ),
        "the interrupted command still runs"
    );
}

enum Then {
    StopAgent,
    Send(&'static str),
    SendIn(&'static str, &'static str),
    Allow,
    InterruptIn(u64),
}

struct Step {
    when: fn(&AgentOut) -> bool,
    then: Then,
}

fn tool_started(o: &AgentOut, tool: &str) -> bool {
    matches!(o, AgentOut::Event(Event::ItemStarted { item: Item { body: ItemBody::ToolCall { name, .. }, .. }, .. }) if name == tool)
}

fn idle(o: &AgentOut) -> bool {
    matches!(
        o,
        AgentOut::Status(ThreadStatus::Idle | ThreadStatus::Error)
    )
}

async fn record(name: &str, prompt: &str, settings: AgentSettings, steps: Vec<Step>, quiet: u64) {
    let token = std::fs::read_to_string(std::env::var("CORRA_RECORD_TOKEN_FILE").unwrap())
        .unwrap()
        .trim()
        .to_string();
    record_with(
        name,
        prompt,
        settings,
        steps,
        quiet,
        vec![("CLAUDE_CODE_OAUTH_TOKEN".into(), token)],
        None,
    )
    .await
}

async fn record_with(
    name: &str,
    prompt: &str,
    settings: AgentSettings,
    steps: Vec<Step>,
    quiet: u64,
    agent_env: Vec<(String, String)>,
    resume_session: Option<String>,
) {
    let home = crate::paths::home();
    let dir = super::record::dir();
    std::fs::create_dir_all(&dir).unwrap();
    let cwd = std::path::PathBuf::from(format!("/tmp/corra-replay/{name}"));
    if resume_session.is_none() {
        let _ = std::fs::remove_dir_all(&cwd);
    }
    std::fs::create_dir_all(&cwd).unwrap();
    let before: HashSet<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    let (mut ctx, mut out_rx, cmd_tx) = claude_session(prompt);
    ctx.hub = agreeing_hub();
    ctx.spec.cwd = cwd.to_string_lossy().into();
    ctx.cwd = cwd;
    ctx.spec.resume_session = resume_session;
    ctx.spec.settings = settings;
    ctx.spec.agent_env = agent_env;
    let session = tokio::spawn(super::claude::Claude.run(ctx));
    let mut steps = steps.into_iter();
    let mut step = steps.next();
    let mut last_request = None;
    let mut last_agent: Option<String> = None;
    let mut done_at: Option<tokio::time::Instant> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    loop {
        let wait = match done_at {
            Some(at) => at + Duration::from_secs(quiet),
            None => deadline,
        };
        let o = match tokio::time::timeout_at(wait, out_rx.recv()).await {
            Ok(Some(o)) => o,
            Ok(None) => break,
            Err(_) if done_at.is_some() => break,
            Err(_) => panic!("{name}: timed out on a step"),
        };
        match &o {
            AgentOut::Delta { .. } => {}
            other => eprintln!("{name}: {other:?}"),
        }
        if let AgentOut::Exited { error: Some(e) } = &o {
            panic!("{name}: Claude Code failed: {e}");
        }
        if let AgentOut::Event(Event::Request { id, .. }) = &o {
            last_request = Some(id.clone());
        }
        if let AgentOut::Event(Event::ItemCompleted { item, .. }) = &o
            && tool(item, "Agent")
        {
            last_agent = Some(item.id.clone());
        }
        if let Some(s) = &step {
            if (s.when)(&o) {
                let cmd = match &s.then {
                    Then::StopAgent => SessionCmd::StopTask {
                        tool: last_agent.clone().unwrap(),
                    },
                    Then::Send(t) => SessionCmd::Send {
                        id: corra_proto::message_id(None),
                        input: vec![InputPart::Text { text: (*t).into() }],
                        settings: None,
                        note: None,
                    },
                    Then::SendIn(mode, t) => SessionCmd::Send {
                        id: corra_proto::message_id(None),
                        input: vec![InputPart::Text { text: (*t).into() }],
                        settings: Some(AgentSettings {
                            permission_mode: Some((*mode).into()),
                            ..Default::default()
                        }),
                        note: None,
                    },
                    Then::Allow => SessionCmd::Respond {
                        request: last_request.clone().unwrap(),
                        response: RequestResponse::Allow { always: false },
                    },
                    Then::InterruptIn(ms) => {
                        let tx = cmd_tx.clone();
                        let ms = *ms;
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(ms)).await;
                            let _ = tx.send(SessionCmd::Interrupt);
                        });
                        step = steps.next();
                        continue;
                    }
                };
                cmd_tx.send(cmd).unwrap();
                step = steps.next();
            }
        } else if idle(&o) || done_at.is_some() {
            done_at = Some(tokio::time::Instant::now());
        }
    }
    drop(cmd_tx);
    let _ = tokio::time::timeout(Duration::from_secs(10), session).await;
    let made: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| !before.contains(p))
        .collect();
    assert_eq!(
        made.len(),
        1,
        "{name}: expected one recording in {}",
        home.display()
    );
    let to = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/replays")
        .join(format!("{name}.ndjson"));
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    let text = std::fs::read_to_string(&made[0]).unwrap();
    std::fs::write(&to, scrub_file(&text)).unwrap();
    eprintln!("{name}: wrote {}", to.display());
}

async fn session_left_with_a_background_command(
    name: &str,
    agent_env: Vec<(String, String)>,
) -> String {
    let cwd = std::path::PathBuf::from(format!("/tmp/corra-replay/{name}"));
    let _ = std::fs::remove_dir_all(&cwd);
    std::fs::create_dir_all(&cwd).unwrap();
    let (mut ctx, mut out_rx, cmd_tx) = claude_session(
        "Use the Bash tool with run_in_background set to true to run `sleep 300 && echo SLEPT`. Don't wait for it: as soon as it has started, reply with exactly STARTED and end your turn.",
    );
    ctx.spec.cwd = cwd.to_string_lossy().into();
    ctx.cwd = cwd;
    ctx.spec.settings = haiku();
    ctx.spec.agent_env = agent_env;
    let run = tokio::spawn(super::claude::Claude.run(ctx));
    let mut session = None;
    while let Ok(Some(o)) = tokio::time::timeout(Duration::from_secs(120), out_rx.recv()).await {
        if let AgentOut::Event(Event::Session { session_id, .. }) = &o {
            session = Some(session_id.clone());
        }
        if idle(&o) {
            break;
        }
    }
    cmd_tx.send(SessionCmd::Stop).unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(10), run).await;
    session.expect("Claude Code never said its session")
}

fn haiku() -> AgentSettings {
    AgentSettings {
        model: Some("haiku".into()),
        permission_mode: Some("bypassPermissions".into()),
        ..Default::default()
    }
}

#[tokio::test]
#[ignore]
async fn record_background_agent() {
    record(
        "background_agent",
        "Use the Agent tool with run_in_background set to true to start one background agent whose only job is to run `sleep 15 && echo BG_DONE` with Bash and reply BG_DONE. Don't wait for it: as soon as it has started, reply with exactly STARTED and end your turn. When you're told it finished, reply with exactly WAKE_DONE.",
        haiku(),
        vec![],
        40,
    )
    .await;
}

#[tokio::test]
#[ignore]
async fn record_background_bash_wake() {
    record(
        "background_bash_wake",
        "Reply with exactly READY.",
        haiku(),
        vec![Step {
            when: idle,
            then: Then::Send("Use the Bash tool with run_in_background set to true and the description \"Pause in the background\" to run `sleep 10`. Don't wait for it: as soon as it has started, reply with exactly STARTED and end your turn. When you're told it finished, reply with exactly SLEPT."),
        }],
        20,
    )
    .await;
}

#[tokio::test]
#[ignore]
async fn record_stop_agent() {
    record(
        "stop_agent",
        "Use the Agent tool with run_in_background set to true to start one background agent, described as \"Wait a minute\", whose only job is to run `sleep 60 && echo BG_DONE` with Bash and reply BG_DONE. Don't wait for it: as soon as it has started, reply with exactly STARTED and end your turn. If you're told it stopped, reply with exactly STOPPED.",
        haiku(),
        vec![Step {
            when: idle,
            then: Then::StopAgent,
        }],
        25,
    )
    .await;
}

#[tokio::test]
#[ignore]
async fn record_message_at_wake() {
    record(
        "message_at_wake",
        "Use the Agent tool with run_in_background set to true to start one background agent whose only job is to run `sleep 10 && echo BG_DONE` with Bash and reply BG_DONE. Don't wait for it: as soon as it has started, reply with exactly STARTED and end your turn. When you're told it finished, reply with exactly WAKE_DONE.",
        haiku(),
        vec![Step {
            when: |o| matches!(o, AgentOut::Event(Event::ItemCompleted { item, .. }) if item.id.starts_with("task:")),
            then: Then::Send("Reply with exactly MINE."),
        }],
        30,
    )
    .await;
}

#[tokio::test]
#[ignore]
async fn record_mid_turn_message() {
    record(
        "mid_turn_message",
        "Run `sleep 8` with Bash. When it's done, reply with exactly FIRST_DONE.",
        haiku(),
        vec![Step {
            when: |o| tool_started(o, "Bash"),
            then: Then::Send("Also reply with exactly SECOND_DONE after that."),
        }],
        5,
    )
    .await;
}

#[tokio::test]
#[ignore]
async fn record_stop_with_waiting_message() {
    record(
        "stop_with_waiting_message",
        "Run this exact command with Bash in the foreground, not in the background: python3 -c \"import time; time.sleep(30)\". Then reply with exactly FIRST_DONE.",
        haiku(),
        vec![
            Step {
                when: |o| tool_started(o, "Bash"),
                then: Then::Send("Also reply with exactly SECOND_DONE after that."),
            },
            Step {
                when: |o| matches!(o, AgentOut::Event(Event::ItemCompleted { item, .. }) if item.id.ends_with(":input")),
                then: Then::InterruptIn(3000),
            },
        ],
        20,
    )
    .await;
}

#[tokio::test]
#[ignore]
async fn record_approval_and_interrupt() {
    record(
        "approval_and_interrupt",
        "Use the Write tool to create hello.txt containing hi, then reply with exactly WRITTEN.",
        AgentSettings { model: Some("haiku".into()), permission_mode: Some("default".into()), ..Default::default() },
        vec![
            Step { when: |o| matches!(o, AgentOut::Event(Event::Request { .. })), then: Then::Allow },
            Step { when: idle, then: Then::Send("Run this exact command with Bash in the foreground, not in the background: python3 -c \"import time; time.sleep(45)\". Then reply with exactly SLEPT.") },
            Step { when: |o| matches!(o, AgentOut::Event(Event::Request { .. })), then: Then::Allow },
            Step { when: |o| matches!(o, AgentOut::Event(Event::RequestResolved { .. })), then: Then::InterruptIn(3000) },
        ],
        5,
    )
    .await;
}

#[tokio::test]
#[ignore]
async fn record_auto_mode() {
    record(
        "auto_mode",
        "Reply with exactly READY.",
        AgentSettings {
            model: Some("haiku".into()),
            permission_mode: Some("default".into()),
            ..Default::default()
        },
        vec![Step {
            when: idle,
            then: Then::SendIn(
                "auto",
                "Use the Write tool to create hello.txt containing hi, then run `cat hello.txt` with Bash, then reply with exactly AUTO_DONE.",
            ),
        }],
        5,
    )
    .await;
}

#[tokio::test]
async fn switching_a_thread_to_auto_lets_it_edit_and_run_without_asking() {
    let out = replay("auto_mode").await;
    let turns = turns(&out);
    assert_eq!(turns.len(), 2, "{turns:#?}");
    assert!(out.iter().any(|o| matches!(o,
        AgentOut::Event(Event::SettingsChanged { settings }) if settings.permission_mode.as_deref() == Some("auto"))));
    let t = &turns[1];
    assert!(t.requests.is_empty(), "auto mode asked: {:?}", t.requests);
    for name in ["Write", "Bash"] {
        assert!(
            t.items.iter().any(|i| matches!(&i.body,
                ItemBody::ToolCall { name: n, status: ToolStatus::Completed, .. } if n == name)),
            "{name} didn't run: {t:#?}"
        );
    }
    assert_eq!(t.texts(), ["AUTO_DONE"]);
    assert_eq!(t.outcome, Some(TurnOutcome::Completed));
}

async fn limited_api() -> String {
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![];
                let mut chunk = [0u8; 8192];
                let head_end = loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_lowercase();
                let length: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                while buf.len() < head_end + length {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let reset = now_ms() / 1000 + 2 * 3600;
                let response = if head.starts_with("post /v1/messages")
                    && !head.contains("count_tokens")
                {
                    let body = r#"{"type":"error","error":{"type":"rate_limit_error","message":"This request would exceed your account's rate limit. Please try again later."}}"#;
                    format!(
                        "HTTP/1.1 429 Too Many Requests\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\
                         anthropic-ratelimit-unified-status: rejected\r\nanthropic-ratelimit-unified-reset: {reset}\r\n\
                         anthropic-ratelimit-unified-representative-claim: five_hour\r\n\
                         anthropic-ratelimit-unified-5h-status: rejected\r\nanthropic-ratelimit-unified-5h-utilization: 1.0\r\nanthropic-ratelimit-unified-5h-reset: {reset}\r\n\
                         anthropic-ratelimit-unified-7d-status: allowed\r\nanthropic-ratelimit-unified-7d-utilization: 0.14\r\nanthropic-ratelimit-unified-7d-reset: {}\r\n\
                         anthropic-ratelimit-unified-overage-status: rejected\r\nretry-after: 7200\r\n\r\n{body}",
                        body.len(),
                        reset + 4 * 86400
                    )
                } else {
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}".to_string()
                };
                let _ = sock.write_all(response.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
#[ignore]
async fn record_usage_limit() {
    let api = limited_api().await;
    record_with(
        "usage_limit",
        "Reply with exactly HI.",
        haiku(),
        vec![Step {
            when: idle,
            then: Then::Send("Reply with exactly AGAIN."),
        }],
        3,
        vec![
            ("CLAUDE_CODE_OAUTH_TOKEN".into(), "not-a-real-token".into()),
            ("ANTHROPIC_BASE_URL".into(), api),
        ],
        None,
    )
    .await;
}

#[tokio::test]
#[ignore]
async fn record_resume_after_lost_background() {
    let token = std::fs::read_to_string(std::env::var("CORRA_RECORD_TOKEN_FILE").unwrap())
        .unwrap()
        .trim()
        .to_string();
    let env = vec![("CLAUDE_CODE_OAUTH_TOKEN".to_string(), token)];
    let name = "resume_after_lost_background";
    let session = session_left_with_a_background_command(name, env.clone()).await;
    record_with(
        name,
        "Are you done? Reply with exactly ANSWERED.",
        haiku(),
        vec![],
        10,
        env,
        Some(session),
    )
    .await;
}

#[tokio::test]
#[ignore]
async fn record_compact() {
    record(
        "compact",
        "Reply with exactly READY.",
        haiku(),
        vec![
            Step {
                when: idle,
                then: Then::Send("/compact"),
            },
            Step {
                when: |o| {
                    matches!(o, AgentOut::Event(Event::ItemCompleted { item, .. }) if matches!(item.body, ItemBody::Compaction { .. }))
                },
                then: Then::Send("Reply with exactly AFTER."),
            },
        ],
        5,
    )
    .await;
}

#[tokio::test]
async fn a_compaction_shows_in_its_turn_with_its_size_before_and_after() {
    let out = replay("compact").await;
    let turns = turns(&out);
    assert_eq!(turns.len(), 3, "{turns:#?}");
    assert_eq!(turns[1].input, "/compact");
    assert_eq!(turns[1].outcome, Some(TurnOutcome::Completed));
    assert_eq!(turns[2].input, "Reply with exactly AFTER.");
    assert_eq!(turns[2].texts(), ["AFTER"]);
    let item = turns[1]
        .items
        .iter()
        .find(|i| matches!(i.body, ItemBody::Compaction { .. }))
        .expect("no compaction in the /compact turn");
    assert!(
        out.iter().any(
            |o| matches!(o, AgentOut::Event(Event::ItemStarted { item: i, .. }) if i.id == item.id)
        ),
        "nothing showed while it compacted"
    );
    let next_turn = out
        .iter()
        .position(|o| matches!(o, AgentOut::Event(Event::TurnStarted { turn, .. }) if *turn == turns[2].id))
        .unwrap();
    let meter = out[..next_turn].iter().rev().find_map(|o| match o {
        AgentOut::Event(Event::Status {
            context: Some(c), ..
        }) => Some(c.used_tokens),
        _ => None,
    });
    assert_eq!(
        meter,
        Some(2672),
        "the context still shows its size before the summary"
    );
    let next = out
        .iter()
        .skip_while(|o| !matches!(o, AgentOut::Event(Event::TurnStarted { turn, .. }) if *turn == turns[2].id))
        .find_map(|o| match o {
            AgentOut::Event(Event::Status {
                context: Some(c), ..
            }) => Some(c.used_tokens),
            _ => None,
        })
        .unwrap();
    assert!(next > 2672, "{next}");
    assert_eq!(
        item.body,
        ItemBody::Compaction {
            trigger: Some("manual".into()),
            pre_tokens: Some(10_031),
            post_tokens: Some(next),
            duration_ms: Some(57),
            error: None,
        }
    );
    let usage = out
        .iter()
        .find_map(|o| match o {
            AgentOut::Event(Event::TurnCompleted { turn, usage, .. }) if *turn == turns[1].id => {
                usage.clone()
            }
            _ => None,
        })
        .expect("the /compact turn has no usage");
    assert_eq!(usage.input_tokens + usage.output_tokens, 0);
    assert_eq!(
        usage.models,
        [ModelUsage {
            model: "claude-haiku-5-5".into(),
            input_tokens: 10,
            output_tokens: 20,
            cache_read_tokens: 9_000,
            cache_write_tokens: 1_000,
            cost_usd: Some(0.000226),
            reasoning_tokens: None,
        }],
        "the summary's tokens are only in the per-model breakdown"
    );
}

#[tokio::test]
async fn a_stop_pressed_while_idle_doesnt_hide_the_next_compactions_failure() {
    let mut entries = load("compact");
    let done = line_of(&entries, |m| m["compact_result"] == "success");
    entries[done]["msg"]["compact_result"] = json!("failed");
    entries[done]["msg"]["compact_error"] = json!("Conversation too long to summarize.");
    entries.drain(done + 1..done + 5);
    let asked = entries
        .iter()
        .rposition(|e| e["from"] == "app" && e["cmd"].to_string().contains("/compact"))
        .unwrap();
    entries.splice(
        asked..asked,
        [
            json!({ "from": "idle" }),
            json!({ "from": "app", "cmd": "interrupt" }),
        ],
    );
    let out = replay_entries("compact", entries).await;
    let turns = turns(&out);
    assert_eq!(turns[1].input, "/compact");
    let item = turns[1]
        .items
        .iter()
        .find(|i| matches!(i.body, ItemBody::Compaction { .. }))
        .expect("no compaction in the /compact turn");
    assert!(
        matches!(&item.body, ItemBody::Compaction { error: Some(e), .. } if e == "Conversation too long to summarize."),
        "the failure was taken for the earlier stop: {item:#?}"
    );
}

#[tokio::test]
async fn a_compaction_stopped_by_the_user_ends_its_turn_without_an_error() {
    let mut entries = load("compact");
    let compacting = line_of(&entries, |m| m["status"] == "compacting");
    let session = entries[compacting]["msg"]["session_id"].clone();
    let compact = entries[compacting - 1]["msg"]["command_uuid"].clone();
    assert!(compact.is_string(), "{:?}", entries[compacting - 1]);
    entries.truncate(compacting + 1);
    entries.extend([
        json!({ "from": "app", "cmd": "interrupt" }),
        json!({ "from": "runner", "msg": { "type": "control_request", "request_id": "corra-2", "request": { "subtype": "interrupt", "cancel_queued": true } } }),
        json!({ "from": "claude", "msg": { "type": "control_response", "response": { "subtype": "success", "request_id": "corra-2", "response": { "cancelled": [], "still_queued": [] } } } }),
        json!({ "from": "claude", "msg": { "type": "system", "subtype": "status", "status": null, "compact_result": "failed", "compact_error": "API Error: Request was aborted.", "session_id": session, "uuid": "5d0c1f7e-2b8a-4c3d-9e61-0a7b3c2d4e5f" } }),
        json!({ "from": "claude", "msg": { "type": "result", "subtype": "error_during_execution", "is_error": true, "errors": ["API Error: Request was aborted."], "terminal_reason": "aborted_streaming", "duration_ms": 1890, "duration_api_ms": 0, "num_turns": 0, "session_id": session, "user_message_uuid": compact, "user_message_uuids": [compact], "uuid": "8a4e2f61-7c3b-4d95-a0e8-1b6c9d2f3a47" } }),
        json!({ "from": "claude", "msg": { "type": "command_lifecycle", "command_uuid": compact, "state": "cancelled", "session_id": session, "uuid": "c2f9a8d1-4e6b-4f30-8b7a-5d1e3c9f0a26" } }),
    ]);
    let out = replay_entries("compact", entries).await;
    let turns = turns(&out);
    assert_eq!(turns.len(), 2, "{turns:#?}");
    assert_eq!(turns[1].input, "/compact");
    assert_eq!(turns[1].outcome, Some(TurnOutcome::Interrupted));
    assert_eq!(turns[1].error, None);
    let item = turns[1]
        .items
        .iter()
        .find(|i| matches!(i.body, ItemBody::Compaction { .. }))
        .expect("no compaction in the /compact turn");
    assert!(
        !out.iter().any(
            |o| matches!(o, AgentOut::Event(Event::ItemCompleted { item: i, .. }) if i.id == item.id)
        ),
        "the stopped compaction showed as finished: {item:#?}"
    );
}

#[tokio::test]
async fn a_conversation_claude_no_longer_has_is_marked_lost() {
    let entries = vec![
        json!({ "from": "start", "session": "resume", "settings": {}, "tools": [] }),
        json!({ "from": "app", "initial": true, "cmd": { "send": { "input": [{ "type": "text", "text": "hi" }], "settings": null } } }),
        json!({ "from": "claude", "msg": { "type": "result", "subtype": "error_during_execution", "duration_ms": 0, "duration_api_ms": 0, "is_error": true, "num_turns": 0, "session_id": "replayed", "total_cost_usd": 0, "usage": { "input_tokens": 0, "output_tokens": 0 }, "modelUsage": {}, "errors": ["No conversation found with session ID: replayed"], "startup_failure_reason": "resume_target_not_found" } }),
        json!({ "from": "exit" }),
    ];
    let out = replay_entries("lost_conversation", entries).await;
    let ended: Vec<_> = out
        .iter()
        .filter_map(|o| {
            let AgentOut::Event(Event::TurnCompleted {
                outcome,
                session_lost,
                ..
            }) = o
            else {
                return None;
            };
            Some((*outcome, *session_lost))
        })
        .collect();
    assert_eq!(ended, [(TurnOutcome::Failed, true)], "{out:?}");
}
