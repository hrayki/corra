use super::auth::jwt_claims;
use super::spend::Meter;
use super::stream::{models_of, tool_view, windows_of};
use super::*;
use serde_json::json;

#[test]
fn the_shared_settings_join_any_codex_config_already_given() {
    let off = corra_proto::SharedSession::default();
    let theirs = r#"{"model":"gpt-5.5","features":{"web_search":true}}"#;
    let (merged, ignored) = with_config(
        Some(theirs),
        &Made {
            shared: Some(&off),
            ..Made::default()
        },
    );
    assert!(!ignored);
    assert_eq!(merged["model"], "gpt-5.5");
    assert_eq!(
        merged["features"],
        json!({ "web_search": true, "memories": false })
    );
    let on = corra_proto::SharedSession {
        memory: true,
        ..off
    };
    let (mine, _) = with_config(
        None,
        &Made {
            shared: Some(&on),
            ..Made::default()
        },
    );
    assert_eq!(mine, json!({ "features": { "memories": true } }));
    let (kept, ignored) = with_config(
        Some("[1]"),
        &Made {
            shared: Some(&on),
            ..Made::default()
        },
    );
    assert!(ignored);
    assert_eq!(kept, json!({ "features": { "memories": true } }));
    let (_, ignored) = with_config(
        Some("not json"),
        &Made {
            shared: Some(&on),
            ..Made::default()
        },
    );
    assert!(ignored);
}

#[test]
fn compaction_settings_follow_the_window_rules() {
    let config = |given: Option<&str>, compact_at: u64| {
        with_config(
            given,
            &Made {
                compact_at: Some(compact_at),
                ..Made::default()
            },
        )
        .0
    };
    let c = config(Some(r#"{"model":"gpt-6"}"#), 300_000);
    assert_eq!(c["model_auto_compact_token_limit"], 300_000);
    assert_eq!(c["model_context_window"], 333_334);
    assert!(c.get("model_provider").is_none());
    assert!(c.get("model_providers").is_none());
    assert_eq!(c["features"]["multi_agent"], serde_json::Value::Null);
    let wide = config(Some(r#"{"model_context_window":272000}"#), 600_000);
    assert_eq!(wide["model_context_window"], 272_000);
    assert_eq!(wide["model_auto_compact_token_limit"], 600_000);
    let raised = config(None, 600_000);
    assert_eq!(raised["model_context_window"], 666_667);
    let capped = config(None, 1_000_000);
    assert_eq!(capped["model_context_window"], 872_000);
    assert_eq!(capped["model_auto_compact_token_limit"], 784_800);
    let huge = config(None, u64::MAX);
    assert_eq!(huge["model_context_window"], 872_000);
    assert_eq!(huge["model_auto_compact_token_limit"], 784_800);
    let small = config(None, 100_000);
    assert_eq!(small["model_auto_compact_token_limit"], 100_000);
    assert!(small.get("model_context_window").is_none());
}

#[test]
fn mcp_servers_join_the_config() {
    let (config, _) = with_config(
        Some(r#"{"mcp_servers":{"other":{"command":"x"}}}"#),
        &Made {
            mcp_servers: Some(
                json!({ "corra": { "command": "/runner", "args": ["mcp-bridge", "/s.sock"] } }),
            ),
            ..Made::default()
        },
    );
    assert_eq!(config["mcp_servers"]["corra"]["command"], "/runner");
    assert_eq!(config["mcp_servers"]["corra"]["args"][0], "mcp-bridge");
    assert_eq!(config["mcp_servers"]["other"]["command"], "x");
}

#[test]
fn every_codex_mode_names_its_reviewer_and_no_mode_means_auto_review() {
    let of = |m: Option<&str>| mode_policy(m).map(|p| (p.approval, p.sandbox, p.reviewer));
    assert_eq!(
        of(Some("bypassPermissions")),
        Some(("never", "danger-full-access", "user"))
    );
    assert_eq!(
        of(Some("agent")),
        Some(("on-request", "workspace-write", "auto_review"))
    );
    assert_eq!(
        of(Some("workspace-write")),
        Some(("on-request", "workspace-write", "user"))
    );
    assert_eq!(
        of(Some("read-only")),
        Some(("on-request", "read-only", "user"))
    );
    assert_eq!(of(Some("plan")), Some(("on-request", "read-only", "user")));
    assert_eq!(of(None), of(Some("agent")));
    for foreign in ["acceptEdits", "default", "auto", "build", "docs"] {
        assert!(of(Some(foreign)).is_none(), "{foreign}");
        assert!(refused_mode(Some(foreign)).is_some(), "{foreign}");
    }
    for h in corra_proto::HarnessInfo::of(corra_proto::AgentKind::Codex).modes {
        assert!(of(Some(&h.id)).is_some(), "{}", h.id);
    }
}

fn jwt(payload: &str) -> String {
    use base64::Engine;
    let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    format!("h.{}.s", enc.encode(payload))
}

#[test]
fn jwt_claims_read_the_openai_auth_object_without_verifying() {
    let token = jwt(
        r#"{"https://api.openai.com/auth":{"chatgpt_account_id":"acct-9","chatgpt_plan_type":"pro"},"sub":"u1"}"#,
    );
    let (account, plan) = jwt_claims(&token);
    assert_eq!(account.as_deref(), Some("acct-9"));
    assert_eq!(plan.as_deref(), Some("pro"));
    let plain = jwt(r#"{"sub":"u1"}"#);
    assert_eq!(jwt_claims(&plain), (None, None));
    assert_eq!(jwt_claims("not-a-jwt"), (None, None));
}

#[test]
fn output_tokens_include_reasoning_and_input_tokens_leave_out_the_cache() {
    let b = json!({
        "totalTokens": 1000,
        "inputTokens": 800,
        "cachedInputTokens": 200,
        "cacheWriteInputTokens": 0,
        "outputTokens": 200,
        "reasoningOutputTokens": 50,
    });
    let mut meter = Meter::default();
    meter.read("thread-1", &json!({ "total": b, "last": b }), "gpt-6", true);
    let m = meter.take().models.remove(0);
    assert_eq!(m.input_tokens, 600);
    assert_eq!(m.cache_read_tokens, 200);
    assert_eq!(m.output_tokens, 200);
    assert_eq!(m.reasoning_tokens, Some(50));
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
    assert_eq!(models[0].id, "gpt-6");
    assert_eq!(models[0].name, "GPT-6");
    let efforts = models[0].efforts.clone().unwrap();
    assert_eq!(
        efforts
            .iter()
            .map(|e| (e.id.as_str(), e.name.as_str()))
            .collect::<Vec<_>>(),
        [("low", "Low"), ("xhigh", "xHigh")]
    );
}

#[test]
fn rate_limit_snapshots_become_usage_windows() {
    let snapshot = json!({ "rateLimits": {
        "limitId": "codex", "limitName": null, "planType": "plus", "rateLimitReachedType": null,
        "primary": { "usedPercent": 42.0, "windowDurationMins": 300, "resetsAt": 1_800_000_000 },
        "secondary": { "usedPercent": 100.0, "windowDurationMins": 10080, "resetsAt": 1_800_100_000 },
    }});
    let usage = windows_of(&snapshot, true).unwrap();
    assert_eq!(usage.agent, corra_proto::AgentKind::Codex);
    assert_eq!(usage.windows.len(), 2);
    assert_eq!(usage.windows[0].key, "codex.primary");
    assert_eq!(usage.windows[0].label, "5-hour");
    assert_eq!(usage.windows[0].used_pct, Some(42.0));
    assert_eq!(usage.windows[0].resets_at, Some(1_800_000_000_000));
    assert!(!usage.windows[0].blocked);
    assert_eq!(usage.windows[1].key, "codex.secondary");
    assert_eq!(usage.windows[1].label, "Weekly");
    assert!(usage.windows[1].blocked);
    assert!(windows_of(&json!({ "rateLimits": null }), true).is_none());
    let by_id = json!({ "rateLimitsByLimitId": {
        "codex": { "limitId": "codex", "limitName": null, "rateLimitReachedType": null,
            "primary": { "usedPercent": 1.0, "windowDurationMins": 300, "resetsAt": 1_800_000_000 },
            "secondary": { "usedPercent": 2.0, "windowDurationMins": 10080, "resetsAt": 1_800_100_000 } },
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
            "codex.secondary",
            "codex.gpt-5-4-mini",
            "codex.gpt-5-4-mini.secondary"
        ]
    );
}

#[test]
fn collab_calls_become_subagent_tool_calls() {
    let item = json!({
        "type": "collabAgentToolCall", "id": "c1", "tool": "spawnAgent",
        "status": "completed", "senderThreadId": "t0",
        "receiverThreadIds": ["t1"], "prompt": "Fix the build\nplease",
        "model": "gpt-6-luna", "reasoningEffort": "low",
        "agentsStates": { "t1": { "status": "completed", "message": "done" } },
    });
    let view = tool_view(&item).unwrap();
    assert_eq!(view.name, "Agent");
    assert!(!view.failed);
    assert_eq!(view.output, "done");
    let sub = view.subagent.unwrap();
    assert_eq!(sub.description, "Fix the build");
    assert_eq!(sub.prompt, "Fix the build\nplease");
    assert_eq!(sub.session.as_deref(), Some("t1"));
    assert_eq!(sub.model.as_deref(), Some("gpt-6-luna"));
}

#[test]
fn command_and_file_items_name_their_tools() {
    let cmd = tool_view(&json!({
        "type": "commandExecution", "id": "i1", "command": "ls -la", "cwd": "/tmp",
        "status": "failed", "exitCode": 2, "aggregatedOutput": "boom",
    }))
    .unwrap();
    assert_eq!(cmd.name, "Bash");
    assert!(cmd.failed);
    assert_eq!(cmd.output, "boom");
    assert_eq!(cmd.input["command"], "ls -la");
    let edit = tool_view(&json!({
        "type": "fileChange", "id": "i2", "status": "completed",
        "changes": [{ "path": "/tmp/a.rs", "kind": "update", "diff": "@@" }],
    }))
    .unwrap();
    assert_eq!(edit.name, "Edit");
    assert!(!edit.failed);
    assert_eq!(edit.output, "Changed /tmp/a.rs");
}

#[test]
fn compact_is_only_a_lone_slash_compact() {
    use corra_proto::InputPart;
    let text = |s: &str| vec![InputPart::Text { text: s.into() }];
    assert!(is_compact(&text("/compact")));
    assert!(is_compact(&text("  /compact\n")));
    assert!(!is_compact(&text("/compact now")));
    assert!(!is_compact(&[]));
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
    let ctx = crate::agents::SessionCtx {
        baseline: Default::default(),
        pulls: Default::default(),
        tokens,
        hub_url: String::new(),
        git_token: String::new(),
        git_proxy: None,
        managed: false,
        hub: hub_tx,
        sync: None,
        spec,
        cwd: std::path::PathBuf::from("/tmp"),
        extra_dirs: vec![],
        out: out.clone(),
        cmds: cmd_rx,
        initial: Some(crate::agents::Message {
            id: corra_proto::message_id(None),
            input: initial,
            note: None,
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
async fn access_token_claims_sign_in_and_a_refresh_is_refused_with_guidance() {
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
    let message = refused[0]["error"]["message"].as_str().unwrap_or("");
    assert!(message.contains("CODEX_ACCESS_TOKEN"), "{message}");
    assert!(message.contains("Settings"), "{message}");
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
        events.iter().any(
            |o| matches!(o, AgentOut::Usage(u) if u.windows.iter().any(|w| w.label == "5-hour"))
        ),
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
    let error = events.iter().find_map(|o| {
        if let AgentOut::Event(Event::TurnCompleted { error, .. }) = o {
            error.clone()
        } else {
            None
        }
    });
    let error = error.expect("failed turn");
    assert!(error.contains("Codex needs a sign-in"), "{error}");
}

#[tokio::test]
async fn a_failed_resume_never_falls_back_to_a_new_thread() {
    let mut rig = start(
        "resume_fail",
        vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        |s| s.resume_session = Some("thread-1".into()),
        say("again"),
    );
    rig.until(|events| events.iter().any(|o| matches!(o, AgentOut::Exited { .. })))
        .await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(logged(&log, "thread/resume").len(), 1);
    assert_eq!(
        logged(&log, "thread/resume")[0]["params"]["excludeTurns"],
        true
    );
    assert!(logged(&log, "thread/start").is_empty(), "{log:?}");
    let all = format!("{events:?}");
    assert!(all.contains("saved conversation was kept"), "{all}");
    assert!(all.contains("session_lost: true"), "{all}");
}

#[tokio::test]
async fn a_failed_fork_never_falls_back_to_a_new_thread() {
    let mut rig = start(
        "fork_fail",
        vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        |s| {
            s.fork_of = Some(corra_proto::ForkSource {
                session: "thread-1".into(),
                at_message: None,
                thread: None,
            })
        },
        say("again"),
    );
    rig.until(|events| events.iter().any(|o| matches!(o, AgentOut::Exited { .. })))
        .await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(logged(&log, "thread/fork").len(), 1);
    assert_eq!(
        logged(&log, "thread/fork")[0]["params"]["excludeTurns"],
        true
    );
    assert!(logged(&log, "thread/start").is_empty(), "{log:?}");
    assert!(format!("{events:?}").contains("session_lost: true"));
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
async fn a_send_while_running_steers_and_interrupt_stops_the_turn() {
    let mut rig = start(
        "hold_open",
        vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        |_| {},
        say("first"),
    );
    rig.until(|events| texts(events).join("").contains("working"))
        .await;
    rig.cmds
        .send(SessionCmd::Send {
            id: corra_proto::message_id(None),
            input: say("second"),
            settings: None,
            note: None,
        })
        .unwrap();
    rig.until(|events| {
        matches!(events.last(), Some(AgentOut::Event(Event::ItemCompleted { item, .. })) if matches!(item.body, ItemBody::UserMessage { .. }))
            && events.len() > 3
    })
    .await;
    rig.cmds.send(SessionCmd::Interrupt).unwrap();
    rig.until(|events| {
        events.iter().any(|o| {
            matches!(
                o,
                AgentOut::Event(Event::TurnCompleted {
                    outcome: TurnOutcome::Interrupted,
                    ..
                })
            )
        })
    })
    .await;
    let (_events, log, _) = rig.finish().await;
    let steers = logged(&log, "turn/steer");
    assert_eq!(steers.len(), 1, "{log:?}");
    assert_eq!(steers[0]["params"]["expectedTurnId"], "turn-1");
    assert_eq!(logged(&log, "turn/start").len(), 1);
    assert_eq!(logged(&log, "turn/interrupt").len(), 1);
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
    rig.out
        .park_tool_image("corra.threads_list".into(), json!({}), image.clone());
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
async fn codex_reads_corras_note_before_the_message_and_the_turn_shows_only_the_message() {
    let mut rig = start(
        "basic",
        vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        |_| {},
        say("/compact"),
    );
    rig.until(turn_completed).await;
    rig.cmds
        .send(SessionCmd::Send {
            id: corra_proto::message_id(None),
            input: say("second"),
            settings: None,
            note: Some("[corra] Corra pulled.".into()),
        })
        .unwrap();
    rig.until(|events| events.iter().filter(|e| is_end(e)).count() == 2)
        .await;
    let (events, log, _) = rig.finish().await;
    let input = &logged(&log, "turn/start")[0]["params"]["input"];
    assert_eq!(input[0]["text"], "[corra] Corra pulled.");
    assert_eq!(input[1]["text"], "second");
    let shown = events.iter().filter_map(|e| {
        let AgentOut::Event(Event::TurnStarted { input, .. }) = e else {
            return None;
        };
        Some(corra_core::find::typed(input))
    });
    assert_eq!(shown.collect::<Vec<_>>(), ["/compact", "second"]);
}

#[tokio::test]
async fn slash_compact_starts_codex_compaction() {
    let mut rig = start(
        "basic",
        vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        |_| {},
        say("/compact"),
    );
    rig.until(turn_completed).await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(logged(&log, "thread/compact/start").len(), 1, "{log:?}");
    assert!(logged(&log, "turn/start").is_empty(), "{log:?}");
    assert!(
        events.iter().any(|o| matches!(o, AgentOut::Event(Event::ItemCompleted { item, .. }) if matches!(item.body, ItemBody::Compaction { .. }))),
        "compaction item missing: {events:?}"
    );
    let compaction_items = events
        .iter()
        .filter(|o| {
            matches!(o, AgentOut::Event(Event::ItemCompleted { item, .. }) if matches!(item.body, ItemBody::Compaction { .. }))
        })
        .count();
    assert_eq!(compaction_items, 1, "{events:?}");
    assert!(
        !events
            .iter()
            .any(|o| matches!(o, AgentOut::Event(Event::Compacted { .. }))),
        "duplicate compacted event: {events:?}"
    );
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
            response: RequestResponse::CANCELLED,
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
            note: None,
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
async fn a_failed_compaction_start_clears_the_compacting_flag() {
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
            note: None,
        })
        .unwrap();
    rig.until(|events| {
        events
            .iter()
            .filter(|o| matches!(o, AgentOut::Event(Event::TurnCompleted { .. })))
            .count()
            >= 2
    })
    .await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(logged(&log, "thread/compact/start").len(), 1, "{log:?}");
    let trigger = events.iter().find_map(|o| {
        if let AgentOut::Event(Event::ItemCompleted { item, .. }) = o
            && let ItemBody::Compaction { trigger, .. } = &item.body
        {
            trigger.clone()
        } else {
            None
        }
    });
    assert_eq!(
        trigger.as_deref(),
        Some("auto"),
        "a later auto compaction isn't manual: {events:?}"
    );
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
        session: "thread-1".into(),
        cwd: Some("/tmp".into()),
        launch,
        tokens,
    })
    .await
    .unwrap();
    assert_eq!(brought.title, "First thread");
    assert!(
        brought.history.iter().any(|(_, e)| matches!(e, Event::ItemCompleted { item, .. } if matches!(item.body, ItemBody::AgentMessage { ref text } if text == "Done building"))),
        "history missing agent message: {:?}",
        brought.history
    );
    let logged_lines = std::fs::read_to_string(&log).unwrap();
    assert!(logged_lines.contains("thread/read"), "{logged_lines}");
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
    let _ = ThreadStatus::Idle;
}

mod login;
mod modes;
mod spend;
mod turns;

#[test]
fn codex_gets_an_images_name_and_original_and_never_a_path_to_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let shelf = crate::images::Shelf::at(dir.path().to_path_buf());
    let sha256 = shelf.put(b"picture").unwrap();
    let image = |sha256: String| {
        corra_proto::InputPart::StoredImage(corra_proto::images::ImageRef {
            sha256,
            media_type: "image/png".into(),
            name: Some("shot.png".into()),
            path: Some("/uploads/t/shot.png".into()),
            width: None,
            height: None,
            size: 7,
            thumb: None,
        })
    };
    let blob = shelf.path(&sha256).unwrap();
    assert_eq!(
        user_input(None, &[image(sha256)], &shelf),
        [
            json!({
                "type": "text",
                "text": "Attached image shot.png, its original at /uploads/t/shot.png:",
                "text_elements": []
            }),
            json!({ "type": "localImage", "path": blob }),
        ]
    );
    let gone = user_input(None, &[image("0".repeat(64))], &shelf);
    assert_eq!(gone.len(), 1);
    assert!(
        gone[0]["text"]
            .as_str()
            .unwrap()
            .contains("doesn't have it"),
        "{gone:?}"
    );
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
