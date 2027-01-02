use super::stream::{models_of, tool_view, windows_of};
use super::*;
use serde_json::json;

#[test]
fn corras_settings_join_any_codex_config_already_given() {
    let on = corra_proto::SharedSession {
        memory: true,
        ..Default::default()
    };
    let made = || Made {
        shared: Some(&on),
        mcp_servers: Some(json!({ "corra": { "command": "/runner" } })),
        ..Made::default()
    };
    let theirs = r#"{"model":"gpt-5.5","features":{"web_search":true},"mcp_servers":{"other":{"command":"x"}}}"#;
    let (merged, ignored) = with_config(Some(theirs), &made());
    assert!(!ignored);
    assert_eq!(
        merged,
        json!({
            "model": "gpt-5.5",
            "features": { "web_search": true, "memories": true },
            "mcp_servers": { "other": { "command": "x" }, "corra": { "command": "/runner" } }
        })
    );
    let (mine, _) = with_config(None, &made());
    for unreadable in ["[1]", "not json"] {
        assert_eq!(with_config(Some(unreadable), &made()), (mine.clone(), true));
    }
}

#[test]
fn codex_compacts_before_its_window_is_full() {
    for compact_at in [300_000, 600_000, u64::MAX] {
        let made = Made {
            compact_at: Some(compact_at),
            ..Made::default()
        };
        let (config, _) = with_config(None, &made);
        let at = |key: &str| config[key].as_u64().unwrap();
        assert!(
            at("model_auto_compact_token_limit") < at("model_context_window"),
            "{config}"
        );
    }
}

#[test]
fn only_bypass_leaves_the_sandbox_and_reading_and_planning_never_write() {
    for mode in corra_proto::HarnessInfo::of(corra_proto::AgentKind::Codex).modes {
        let policy = mode_policy(Some(&mode.id)).unwrap();
        let bypass = ["bypassPermissions", "bypassEverything"].contains(&mode.id.as_str());
        assert_eq!(
            policy.sandbox == "danger-full-access",
            bypass,
            "{}",
            mode.id
        );
        let refuses = mode.id == "bypassPermissions";
        assert_eq!(policy.approval == "never", refuses, "{}", mode.id);
        let reads = ["read-only", "plan", "acceptEdits"].contains(&mode.id.as_str());
        assert_eq!(policy.sandbox == "read-only", reads, "{}", mode.id);
    }
}

#[test]
fn models_carry_their_reasoning_efforts() {
    let reply = json!({ "data": [
        { "model": "gpt-6", "displayName": "GPT-6", "description": "Big", "hidden": false,
          "supportedReasoningEfforts": [{ "reasoningEffort": "low", "description": "Fast" }, { "reasoningEffort": "xhigh", "description": "Deep" }] },
        { "model": "old", "displayName": "Old", "hidden": true, "supportedReasoningEfforts": [] }
    ]});
    let models = models_of(&reply);
    assert_eq!(models.len(), 1);
    assert_eq!(
        (models[0].id.as_str(), models[0].name.as_str()),
        ("gpt-6", "GPT-6")
    );
    let efforts = models[0].efforts.iter().flatten().map(|e| e.id.as_str());
    assert_eq!(efforts.collect::<Vec<_>>(), ["low", "xhigh"]);
}

#[test]
fn rate_limit_snapshots_become_usage_windows() {
    let snapshot = json!({ "rateLimits": {
        "limitId": "codex", "limitName": null, "planType": "plus", "rateLimitReachedType": null,
        "primary": { "usedPercent": 42.0, "windowDurationMins": 300, "resetsAt": 1_800_000_000 },
        "secondary": { "usedPercent": 100.0, "windowDurationMins": 10080, "resetsAt": 1_800_100_000 },
    }});
    let usage = windows_of(&snapshot, true).unwrap();
    let read = usage.windows.iter();
    assert_eq!(
        read.map(|w| (w.key.as_str(), w.used_pct, w.resets_at, w.blocked))
            .collect::<Vec<_>>(),
        [
            ("codex.primary", Some(42.0), Some(1_800_000_000_000), false),
            (
                "codex.secondary",
                Some(100.0),
                Some(1_800_100_000_000),
                true
            )
        ]
    );
    assert!(windows_of(&json!({ "rateLimits": null }), true).is_none());
    let by_id = json!({ "rateLimitsByLimitId": {
        "codex": { "limitId": "codex", "limitName": null, "rateLimitReachedType": null,
            "primary": { "usedPercent": 1.0, "windowDurationMins": 300, "resetsAt": 1_800_000_000 } },
        "mini": { "limitId": "gpt-mini", "limitName": "GPT-5.4 mini", "rateLimitReachedType": null,
            "primary": { "usedPercent": 3.0, "windowDurationMins": 300, "resetsAt": 1_800_000_000 },
            "secondary": { "usedPercent": 4.0, "windowDurationMins": 10080, "resetsAt": 1_800_100_000 } },
    }});
    let usage = windows_of(&by_id, true).unwrap();
    let keys: Vec<&str> = usage.windows.iter().map(|w| w.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "codex.primary",
            "codex.gpt-5-4-mini",
            "codex.gpt-5-4-mini.secondary"
        ]
    );
}

#[test]
fn codex_items_become_tool_calls() {
    let cmd = tool_view(&json!({
        "type": "commandExecution", "id": "i1", "command": "ls -la", "cwd": "/tmp",
        "status": "failed", "exitCode": 2, "aggregatedOutput": "boom",
    }))
    .unwrap();
    assert_eq!((cmd.name.as_str(), cmd.failed()), ("Bash", true));
    assert_eq!(cmd.output, "boom\nExit code: 2");
    assert_eq!(cmd.input["command"], "ls -la");
    let edit = tool_view(&json!({
        "type": "fileChange", "id": "i2", "status": "completed",
        "changes": [{ "path": "/tmp/a.rs", "kind": "update", "diff": "@@" }],
    }))
    .unwrap();
    assert_eq!((edit.name.as_str(), edit.failed()), ("Edit", false));
    let spawned = tool_view(&json!({
        "type": "collabAgentToolCall", "id": "c1", "tool": "spawnAgent",
        "status": "completed", "senderThreadId": "t0",
        "receiverThreadIds": ["t1"], "prompt": "Fix the build\nplease",
        "model": "gpt-6-luna", "reasoningEffort": "low",
        "agentsStates": { "t1": { "status": "completed", "message": "done" } },
    }))
    .unwrap();
    assert_eq!((spawned.name.as_str(), spawned.failed()), ("Agent", false));
    assert_eq!(spawned.output, "done");
    let sub = spawned.subagent.unwrap();
    assert_eq!(sub.prompt, "Fix the build\nplease");
    assert_eq!(sub.session.as_deref(), Some("t1"));
    assert_eq!(sub.model.as_deref(), Some("gpt-6-luna"));
}

#[test]
fn what_codex_did_shows_as_what_it_was() {
    let view = |item: Value| tool_view(&item).unwrap();
    let refused = view(json!({
        "type": "commandExecution", "id": "i1", "command": "rm a", "cwd": "/w",
        "status": "declined", "exitCode": null, "aggregatedOutput": null,
    }));
    assert_eq!(refused.status, ToolStatus::Denied);
    let refused = view(json!({
        "type": "mcpToolCall", "id": "exec-1", "server": "desk", "tool": "wipe",
        "arguments": { "drawer": "a" }, "status": "failed", "result": null,
        "error": { "message": "user rejected MCP tool call" },
    }));
    assert_eq!(refused.status, ToolStatus::Denied);
    let page = view(json!({
        "type": "webSearch", "id": "i2", "query": "https://example.com/a",
        "action": { "type": "openPage", "url": "https://example.com/a" },
    }));
    assert_eq!(page.name, "WebFetch");
    assert_eq!(page.input["url"], "https://example.com/a");
    let wrote = view(json!({
        "type": "fileChange", "id": "i3", "status": "completed",
        "changes": [{ "path": "/w/a", "kind": { "type": "add" }, "diff": "one\n" }],
    }));
    assert_eq!(wrote.name, "Write");
    let drew = view(json!({
        "type": "imageGeneration", "id": "i4", "status": "completed", "result": "",
        "revisedPrompt": "A fox", "savedPath": "/w/fox.png", "failure": null,
    }));
    assert!(matches!(&drew.images[..], [InputPart::File { path, .. }] if path == "/w/fox.png"));
    let limited = view(json!({
        "type": "imageGeneration", "id": "i5", "status": "failed", "result": "",
        "revisedPrompt": null, "savedPath": null,
        "failure": { "type": "usageLimitExceeded", "limitId": "images" },
    }));
    assert_eq!(limited.status, ToolStatus::Failed);
    assert!(!limited.output.is_empty());
}

use std::sync::{Arc, Mutex};

use corra_proto::{
    AgentKind, AgentSettings, Event, InputPart, ItemBody, RequestResponse, StartSpec, ThreadStatus,
    ToolStatus, TurnOutcome,
};
use serde_json::Value;

use crate::agents::AgentOut;
use tokio::sync::mpsc;

use crate::agent_token::{AgentCredentials, Ask, Client};
use crate::agents::SessionCmd;

fn fake_codex() {
    static SET: std::sync::Once = std::sync::Once::new();
    let bin = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/agents/codex/fake_codex.txt"
    );
    SET.call_once(|| unsafe { std::env::set_var("CORRA_CODEX_BIN", bin) });
}

fn hub_tokens() -> (
    Option<Client>,
    Arc<Mutex<Vec<bool>>>,
    tokio::task::JoinHandle<()>,
) {
    let (tx, mut asks) = mpsc::unbounded_channel::<Ask>();
    let calls = Arc::new(Mutex::new(vec![]));
    let seen = calls.clone();
    let handle = tokio::spawn(async move {
        while let Some(ask) = asks.recv().await {
            seen.lock().unwrap().push(ask.force_refresh);
            if ask
                .reply
                .send(Ok(AgentCredentials {
                    token: if ask.force_refresh { "at-2" } else { "at-1" }.into(),
                    account_id: Some("acct-1".into()),
                    plan_type: Some("plus".into()),
                    expires_at: None,
                }))
                .is_err()
            {
                break;
            }
        }
    });
    (Some(Client::new(tx)), calls, handle)
}

struct Rig {
    events: Vec<AgentOut>,
    rx: mpsc::UnboundedReceiver<AgentOut>,
    cmds: mpsc::UnboundedSender<SessionCmd>,
    handle: tokio::task::JoinHandle<()>,
    log: std::path::PathBuf,
    hub_calls: Arc<Mutex<Vec<bool>>>,
    answered: Vec<String>,
    auto_answer: bool,
    out: crate::agents::session::Out,
    _dir: tempfile::TempDir,
}

fn start(
    scenario: &str,
    auth_env: Vec<(String, String)>,
    mutate: impl FnOnce(&mut StartSpec),
    initial: Vec<InputPart>,
) -> Rig {
    fake_codex();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("fake-codex.jsonl");
    let mut env = vec![
        ("FAKE_CODEX_LOG".into(), log.to_string_lossy().into_owned()),
        ("FAKE_CODEX_SCENARIO".into(), scenario.into()),
        ("CORRA_CHATGPT_AUTH".into(), String::new()),
        ("CODEX_ACCESS_TOKEN".into(), String::new()),
        ("OPENAI_API_KEY".into(), String::new()),
    ];
    env.extend(auth_env);
    let (tokens, hub_calls, _hub) = hub_tokens();
    std::mem::forget(_hub);
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let (hub_tx, _) = mpsc::unbounded_channel();
    let (mcp_tx, _) = mpsc::unbounded_channel();
    let out = crate::agents::session::Out::new(out_tx);
    let mut spec = StartSpec {
        thread: corra_proto::new_id(),
        project: None,
        agent: AgentKind::Codex,
        cwd: "/tmp".into(),
        extra_dirs: vec![],
        resume_session: None,
        settings: AgentSettings {
            model: Some("gpt-test".into()),
            effort: Some("low".into()),
            permission_mode: Some("workspace-write".into()),
            account: None,
        },
        next_seq: 1,
        tools: vec![],
        mcp: vec![],
        repos: vec![],
        agent_env: env,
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
    };
    mutate(&mut spec);
    let note = spec.handoff.take();
    let ctx = crate::agents::SessionCtx {
        baseline: Default::default(),
        tokens,
        managed: false,
        hub: hub_tx,
        mcp: mcp_tx,
        sync: None,
        spec,
        cwd: std::path::PathBuf::from("/tmp"),
        extra_dirs: vec![],
        out: out.clone(),
        cmds: cmd_rx,
        initial: Some(crate::agents::Message {
            id: corra_proto::message_id(None),
            input: initial,
            note,
        }),
    };
    let handle = tokio::spawn(super::session::run(ctx));
    Rig {
        events: vec![],
        rx: out_rx,
        cmds: cmd_tx,
        handle,
        log,
        hub_calls,
        answered: vec![],
        auto_answer: false,
        out,
        _dir: dir,
    }
}

impl Rig {
    async fn until(&mut self, done: impl Fn(&[AgentOut]) -> bool) {
        while !done(&self.events) {
            let out = tokio::time::timeout(std::time::Duration::from_secs(20), self.rx.recv())
                .await
                .expect("timed out waiting for Codex events")
                .expect("Codex session ended early");
            self.events.push(out);
            if self.auto_answer {
                self.answer_requests();
            }
        }
    }

    fn answer_requests(&mut self) {
        let mut reply = None;
        for out in &self.events {
            if let AgentOut::Event(Event::Request { id, request, .. }) = out
                && !self.answered.contains(id)
            {
                reply = Some((
                    id.clone(),
                    match request {
                        corra_proto::AgentRequest::Question { .. } => RequestResponse::Answers {
                            answers: vec![vec!["Yes".into()]],
                        },
                        corra_proto::AgentRequest::ToolApproval { tool, .. } if tool == "Edit" => {
                            RequestResponse::Allow { always: true }
                        }
                        corra_proto::AgentRequest::ToolApproval { .. }
                        | corra_proto::AgentRequest::PlanApproval { .. }
                        | corra_proto::AgentRequest::HubAction { .. } => {
                            RequestResponse::Allow { always: false }
                        }
                    },
                ));
                break;
            }
        }
        if let Some((id, response)) = reply {
            self.answered.push(id.clone());
            self.cmds
                .send(SessionCmd::Respond {
                    request: id,
                    response,
                })
                .expect("the session's command channel is open");
        }
    }

    async fn finish(mut self) -> (Vec<AgentOut>, Vec<Value>, Arc<Mutex<Vec<bool>>>) {
        if !self.handle.is_finished() {
            self.cmds
                .send(SessionCmd::Stop)
                .expect("the session's command channel is open");
        }
        if tokio::time::timeout(std::time::Duration::from_secs(20), &mut self.handle)
            .await
            .is_err()
        {
            self.handle.abort();
        }
        while let Ok(out) = self.rx.try_recv() {
            self.events.push(out);
        }
        let log = std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        (self.events, log, self.hub_calls)
    }
}

fn requests(log: &[Value]) -> Vec<&Value> {
    log.iter().filter(|m| m["method"].is_string()).collect()
}

fn logged(log: &[Value], method: &str) -> Vec<Value> {
    requests(log)
        .into_iter()
        .filter(|m| m["method"] == method)
        .cloned()
        .collect()
}

fn replies(log: &[Value], id: u64) -> Vec<Value> {
    log.iter()
        .filter(|m| m.get("method").is_none() && m["id"].as_u64() == Some(id))
        .cloned()
        .collect()
}

fn say(text: &str) -> Vec<InputPart> {
    vec![InputPart::Text { text: text.into() }]
}

fn is_end(event: &AgentOut) -> bool {
    matches!(event, AgentOut::Event(Event::TurnCompleted { .. }))
}

fn turn_completed(events: &[AgentOut]) -> bool {
    events
        .iter()
        .any(|o| matches!(o, AgentOut::Event(Event::TurnCompleted { .. })))
}

fn texts(events: &[AgentOut]) -> Vec<String> {
    let mut out = vec![];
    for o in events {
        if let AgentOut::Event(Event::ItemCompleted { item, .. }) = o
            && let ItemBody::AgentMessage { text } = &item.body
        {
            out.push(text.clone());
        }
        if let AgentOut::Delta {
            delta: corra_proto::Delta::Text { text },
            ..
        } = o
        {
            out.push(text.clone());
        }
    }
    out
}

#[tokio::test]
async fn chatgpt_tokens_login_and_the_mid_turn_refresh_round_trip_through_the_hub() {
    let mut rig = start(
        "refresh",
        vec![("CORRA_CHATGPT_AUTH".into(), "1".into())],
        |_| {},
        say("hello"),
    );
    rig.until(turn_completed).await;
    let (events, log, hub_calls) = rig.finish().await;
    let logins = logged(&log, "account/login/start");
    assert_eq!(logins.len(), 1);
    assert_eq!(logins[0]["params"]["type"], "chatgptAuthTokens");
    assert_eq!(logins[0]["params"]["accessToken"], "at-1");
    assert_eq!(logins[0]["params"]["chatgptAccountId"], "acct-1");
    assert_eq!(logins[0]["params"]["chatgptPlanType"], "plus");
    assert_eq!(*hub_calls.lock().unwrap(), [false, true]);
    let refreshed = replies(&log, 9001);
    assert_eq!(refreshed.len(), 1, "{log:?}");
    assert_eq!(refreshed[0]["result"]["accessToken"], "at-2");
    assert_eq!(refreshed[0]["result"]["chatgptAccountId"], "acct-1");
    let joined = texts(&events).join("");
    assert!(joined.contains("Hello world"), "{joined}");
    assert!(
        events.iter().any(|o| matches!(o, AgentOut::Event(Event::ItemCompleted { item, .. }) if matches!(item.body, ItemBody::Reasoning { .. }))),
        "reasoning item missing"
    );
    assert!(
        events
            .iter()
            .any(|o| matches!(o, AgentOut::Title(t) if t == "Renamed thread")),
        "thread name update missing: {events:?}"
    );
    let usage = events.iter().find_map(|o| {
        if let AgentOut::Event(Event::TurnCompleted { usage, .. }) = o {
            usage.clone()
        } else {
            None
        }
    });
    let usage = usage.expect("turn usage");
    assert_eq!(usage.input_tokens, 600);
    assert_eq!(usage.cache_read_tokens, 200);
    assert_eq!(usage.output_tokens, 200);
    assert_eq!(usage.reasoning_tokens, Some(50));
}

#[tokio::test]
async fn access_token_claims_sign_in_and_a_refresh_is_refused() {
    use base64::Engine;
    let payload = r#"{"https://api.openai.com/auth":{"chatgpt_account_id":"acct-9","chatgpt_plan_type":"pro"}}"#;
    let token = format!(
        "h.{}.s",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload)
    );
    let mut rig = start(
        "refresh",
        vec![("CODEX_ACCESS_TOKEN".into(), token)],
        |_| {},
        say("hello"),
    );
    rig.until(turn_completed).await;
    let (_events, log, _calls) = rig.finish().await;
    let logins = logged(&log, "account/login/start");
    assert_eq!(logins[0]["params"]["chatgptAccountId"], "acct-9");
    assert_eq!(logins[0]["params"]["chatgptPlanType"], "pro");
    let refused = replies(&log, 9001);
    assert_eq!(refused.len(), 1, "{log:?}");
    assert!(refused[0]["error"].is_object(), "{log:?}");
}

#[tokio::test]
async fn an_openai_api_key_signs_in_by_key() {
    let mut rig = start(
        "basic",
        vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        |_| {},
        say("hello"),
    );
    rig.until(turn_completed).await;
    let (events, log, _) = rig.finish().await;
    let logins = logged(&log, "account/login/start");
    assert_eq!(logins.len(), 1);
    assert_eq!(
        logins[0]["params"],
        json!({ "type": "apiKey", "apiKey": "sk-test" })
    );
    assert!(texts(&events).join("").contains("Hello world"));
    assert!(
        events
            .iter()
            .any(|o| matches!(o, AgentOut::Usage(u) if !u.windows.is_empty())),
        "rate limit usage missing"
    );
}

#[tokio::test]
async fn a_local_machine_without_a_sign_in_fails_the_turn_cleanly() {
    let mut rig = start("local_none", vec![], |_| {}, say("hello"));
    rig.until(|events| events.iter().any(|o| matches!(o, AgentOut::Exited { .. })))
        .await;
    let (events, log, _) = rig.finish().await;
    assert!(logged(&log, "thread/start").is_empty(), "{log:?}");
    assert!(
        events.iter().any(|o| matches!(
            o,
            AgentOut::Event(Event::TurnCompleted {
                outcome: TurnOutcome::Failed,
                error: Some(_),
                ..
            })
        )),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_failed_resume_or_fork_never_falls_back_to_a_new_thread() {
    for (scenario, method) in [
        ("resume_fail", "thread/resume"),
        ("fork_fail", "thread/fork"),
    ] {
        let mut rig = start(
            scenario,
            vec![("OPENAI_API_KEY".into(), "sk-test".into())],
            |s| {
                if scenario == "resume_fail" {
                    s.resume_session = Some("thread-1".into());
                } else {
                    s.fork_of = Some(corra_proto::ForkSource {
                        session: "thread-1".into(),
                        at_message: None,
                        thread: None,
                    });
                }
            },
            say("again"),
        );
        rig.until(|events| events.iter().any(|o| matches!(o, AgentOut::Exited { .. })))
            .await;
        let (events, log, _) = rig.finish().await;
        assert_eq!(logged(&log, method).len(), 1);
        assert!(logged(&log, "thread/start").is_empty(), "{log:?}");
        assert!(
            events.iter().any(|o| matches!(
                o,
                AgentOut::Event(Event::TurnCompleted {
                    outcome: TurnOutcome::Failed,
                    session_lost: true,
                    ..
                })
            )),
            "{events:?}"
        );
    }
}

#[tokio::test]
async fn approvals_and_questions_round_trip() {
    let mut rig = start(
        "approvals",
        vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        |_| {},
        say("do it"),
    );
    rig.auto_answer = true;
    rig.until(turn_completed).await;
    let (events, log, _) = rig.finish().await;
    let bash = replies(&log, 9101);
    assert_eq!(
        bash[0]["result"],
        json!({ "decision": "accept" }),
        "{log:?}"
    );
    let edit = replies(&log, 9102);
    assert_eq!(
        edit[0]["result"],
        json!({ "decision": "acceptForSession" }),
        "{log:?}"
    );
    let answers = replies(&log, 9103);
    assert_eq!(
        answers[0]["result"],
        json!({ "answers": { "q1": { "answers": ["Yes"] } } }),
        "{log:?}"
    );
    assert!(
        events
            .iter()
            .any(|o| matches!(o, AgentOut::Event(Event::Request { .. }))),
        "corra never asked the user"
    );
}

#[tokio::test]
async fn an_image_a_corra_tool_returned_shows_on_its_call() {
    let mut rig = start(
        "basic",
        vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        |_| {},
        say("hi"),
    );
    let image: corra_proto::images::ImageRef = serde_json::from_value(json!({
        "sha256": "a".repeat(64), "media_type": "image/png", "size": 8,
    }))
    .unwrap();
    rig.out.park_tool_result(
        "corra.threads_list".into(),
        json!({}),
        String::new(),
        Some(image.clone()),
    );
    rig.until(turn_completed).await;
    let (events, _, _) = rig.finish().await;
    let shown = events.iter().find_map(|o| {
        if let AgentOut::Event(Event::ItemCompleted { item, .. }) = o
            && item.id == "mcp-1"
            && let ItemBody::ToolCall {
                output: Some(output),
                ..
            } = &item.body
        {
            return Some(output.images.clone());
        }
        None
    });
    assert_eq!(shown, Some(vec![InputPart::StoredImage(image)]));
}

#[tokio::test]
async fn codex_reads_a_handoff_note_before_the_message_and_the_turn_shows_only_the_message() {
    let mut rig = start(
        "basic",
        vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        |spec| spec.handoff = Some("[corra] Claude worked here before.".into()),
        say("go on"),
    );
    rig.until(turn_completed).await;
    let (events, log, _) = rig.finish().await;
    let input = &logged(&log, "turn/start")[0]["params"]["input"];
    assert_eq!(input[0]["text"], "[corra] Claude worked here before.");
    assert_eq!(input[1]["text"], "go on");
    let shown = events.iter().find_map(|e| {
        let AgentOut::Event(Event::TurnStarted { input, .. }) = e else {
            return None;
        };
        Some(corra_core::find::typed(input))
    });
    assert_eq!(shown.as_deref(), Some("go on"));
}

#[tokio::test]
async fn cancelling_a_question_answers_with_empty_answers() {
    let mut rig = start(
        "question",
        vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        |_| {},
        say("do it"),
    );
    rig.until(|events| {
        events
            .iter()
            .any(|o| matches!(o, AgentOut::Event(Event::Request { .. })))
    })
    .await;
    let request_id = rig.events.iter().find_map(|o| {
        if let AgentOut::Event(Event::Request { id, .. }) = o {
            Some(id.clone())
        } else {
            None
        }
    });
    let request_id = request_id.expect("a question request");
    rig.cmds
        .send(SessionCmd::Respond {
            request: request_id,
            response: RequestResponse::Cancelled,
        })
        .unwrap();
    rig.until(turn_completed).await;
    let (_events, log, _) = rig.finish().await;
    let answers = replies(&log, 9103);
    assert_eq!(answers.len(), 1, "{log:?}");
    assert_eq!(answers[0]["result"], json!({ "answers": {} }));
}

#[tokio::test]
async fn a_mid_turn_slash_compact_is_held_for_after_the_turn() {
    let mut rig = start(
        "slow",
        vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        |_| {},
        say("first"),
    );
    rig.until(|events| texts(events).join("").contains("working"))
        .await;
    rig.cmds
        .send(SessionCmd::Send {
            id: corra_proto::message_id(None),
            input: say("/compact"),
            settings: None,
        })
        .unwrap();
    rig.until(|events| {
        events.iter().any(|o| matches!(o, AgentOut::Event(Event::ItemCompleted { item, .. }) if matches!(item.body, ItemBody::Compaction { .. })))
    })
    .await;
    let (_events, log, _) = rig.finish().await;
    assert!(logged(&log, "turn/steer").is_empty(), "{log:?}");
    assert_eq!(logged(&log, "thread/compact/start").len(), 1, "{log:?}");
    assert_eq!(logged(&log, "turn/start").len(), 1, "{log:?}");
}

#[tokio::test]
async fn a_message_after_a_failed_compaction_still_runs() {
    let mut rig = start(
        "compact_fail_auto",
        vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        |_| {},
        say("/compact"),
    );
    rig.until(turn_completed).await;
    rig.cmds
        .send(SessionCmd::Send {
            id: corra_proto::message_id(None),
            input: say("hello again"),
            settings: None,
        })
        .unwrap();
    rig.until(|events| events.iter().filter(|e| is_end(e)).count() == 2)
        .await;
    let (_, log, _) = rig.finish().await;
    assert_eq!(logged(&log, "thread/compact/start").len(), 1, "{log:?}");
    assert_eq!(logged(&log, "turn/start").len(), 1, "{log:?}");
}

#[tokio::test]
async fn sessions_are_listed_and_brought_in_from_thread_read() {
    fake_codex();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("found.jsonl");
    let launch = corra_proto::runner::AgentLaunch {
        env: vec![
            ("OPENAI_API_KEY".into(), "sk-test".into()),
            ("FAKE_CODEX_LOG".into(), log.to_string_lossy().into_owned()),
            ("FAKE_CODEX_SCENARIO".into(), "basic".into()),
        ],
        telemetry: false,
    };
    let (tokens, _calls, _hub) = hub_tokens();
    let found = super::found::list(launch.clone(), tokens.clone())
        .await
        .unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].title, "First thread");
    assert_eq!(found[0].updated_at, 1_700_000_100_000);
    let brought = super::found::load(super::super::Wanted {
        session: found[0].clone(),
        dir: "/tmp".into(),
        stays: true,
        launch,
        tokens,
    })
    .await
    .unwrap();
    assert_eq!(brought.title, "First thread");
    let said: Vec<&str> = brought
        .history
        .iter()
        .filter_map(|(_, e)| {
            if let Event::ItemCompleted { item, .. } = e
                && let ItemBody::AgentMessage { text } = &item.body
            {
                return Some(text.as_str());
            }
            None
        })
        .collect();
    assert_eq!(said, ["Done building", "All green"]);
}

#[tokio::test]
async fn titles_come_from_an_ephemeral_thread() {
    fake_codex();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("title.jsonl");
    let launch = corra_proto::runner::AgentLaunch {
        env: vec![
            ("OPENAI_API_KEY".into(), "sk-test".into()),
            ("FAKE_CODEX_LOG".into(), log.to_string_lossy().into_owned()),
            ("FAKE_CODEX_SCENARIO".into(), "basic".into()),
        ],
        telemetry: false,
    };
    let (tokens, _calls, _hub) = hub_tokens();
    let titled = super::titled::title("Give this a title: build the thing".into(), launch, tokens)
        .await
        .unwrap();
    assert_eq!(titled.title, "Fix the build");
    assert_eq!(titled.models[0].model, "gpt-6-luna");
    assert_eq!(titled.models[0].input_tokens, 600);
    let logged_lines = std::fs::read_to_string(&log).unwrap();
    assert!(
        logged_lines.contains("\"ephemeral\": true"),
        "{logged_lines}"
    );
}

mod login;
mod modes;
mod spend;
mod turns;

#[test]
fn codex_gets_an_image_by_its_path_and_never_a_path_to_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let shelf = crate::images::Shelf::at(dir.path().to_path_buf());
    let sha256 = shelf.put(b"picture").unwrap();
    let blob = shelf.path(&sha256).unwrap();
    let sent = |sha256: String| {
        let image = corra_proto::InputPart::StoredImage(corra_proto::images::ImageRef {
            sha256,
            media_type: "image/png".into(),
            name: Some("shot.png".into()),
            path: Some("/uploads/t/shot.png".into()),
            width: None,
            height: None,
            size: 7,
            thumb: None,
        });
        let mut parts = user_input(None, &[image], &shelf, &[]);
        parts.retain(|p| p["type"] == "localImage");
        parts
    };
    assert_eq!(
        sent(sha256),
        [json!({ "type": "localImage", "path": blob })]
    );
    assert!(sent("0".repeat(64)).is_empty());
}

#[test]
fn codex_may_write_to_its_threads_other_folders() {
    let policy = sandbox_policy(
        "workspace-write",
        Path::new("/work"),
        &[PathBuf::from("/uploads/t")],
    );
    assert_eq!(policy["writableRoots"], json!(["/work", "/uploads/t"]));
}

#[test]
fn a_codex_sessions_files_include_its_subagents_and_theirs_but_no_other_session() {
    let dir = tempfile::tempdir().unwrap();
    let day = dir.path().join("2026/12/21");
    std::fs::create_dir_all(&day).unwrap();
    let id = |n: u8| format!("01a298e2-800f-70d1-9298-8c78e1e0a9{n:02}");
    let rollout = |n: u8, parent: Option<u8>| {
        let mut meta = json!({ "id": id(n), "cwd": "/work", "originator": "corra" });
        if let Some(p) = parent {
            meta["parent_thread_id"] = json!(id(p));
        }
        let name = format!("rollout-2026-12-21T13-55-{n:02}-{}.jsonl", id(n));
        let line = json!({ "type": "session_meta", "payload": meta }).to_string();
        std::fs::write(day.join(&name), line).unwrap();
        name
    };
    let mut ours = [rollout(1, None), rollout(3, Some(1)), rollout(4, Some(3))];
    rollout(2, None);
    rollout(5, Some(2));
    let mut found: Vec<String> = session_files_in(dir.path(), &id(1))
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    found.sort();
    ours.sort();
    assert_eq!(found, ours);
}

#[test]
fn a_command_that_never_stops_printing_keeps_its_end() {
    let mut output = String::new();
    for _ in 0..5 {
        super::session::keep_end(&mut output, &"é".repeat(1 << 19));
        assert!(output.len() <= 2 << 20);
    }
    super::session::keep_end(&mut output, "done");
    assert!(output.ends_with("édone"));
}

#[test]
fn a_command_shows_as_it_was_written_without_the_shell_around_it() {
    for (given, shown) in [
        ("/bin/bash -lc 'sleep 60'", "sleep 60"),
        ("/bin/bash -lc ls", "ls"),
        (r#"bash -lc "echo \"hi\" $HOME""#, r#"echo "hi" $HOME"#),
        (r"/bin/zsh -c 'it'\''s'", "it's"),
        ("sh -c 'a\nb'", "a\nb"),
        ("python -c 'print(1)'", "python -c 'print(1)'"),
        ("bash -lc 'a' b", "bash -lc 'a' b"),
        ("bash -lc 'open", "bash -lc 'open"),
        ("rm x", "rm x"),
    ] {
        assert_eq!(super::stream::typed(&json!(given)), json!(shown), "{given}");
    }
}
