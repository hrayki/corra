use super::*;
use crate::agents::codex::Codex;

fn codex_session() -> Value {
    json!({
        "sessionId": "cx1",
        "models": { "currentModelId": "gpt-6.2-sol[low]", "availableModels": [
            { "modelId": "gpt-6.2-sol[low]", "name": "6.2 Sol (low)", "description": "Fast, go-to model for coding and everyday work. Fast responses with lighter reasoning" },
            { "modelId": "gpt-6.2-sol[high]", "name": "6.2 Sol (high)", "description": "Fast, go-to model for coding and everyday work. Greater reasoning depth for complex problems" },
            { "modelId": "gpt-6.2-sol[ultra]", "name": "6.2 Sol (ultra)", "description": "Fast, go-to model for coding and everyday work. Maximum reasoning with automatic task delegation" },
            { "modelId": "gpt-6-luna[medium]", "name": "6 Luna (medium)", "description": "Fast and affordable model for easier tasks. Balances speed and reasoning depth for everyday tasks" }
        ]},
        "modes": { "currentModeId": "agent", "availableModes": [
            { "id": "read-only", "name": "Read-only", "description": "Requires approval to edit files and access the internet." },
            { "id": "workspace-write", "name": "Workspace access", "description": "Edit workspace files; ask before writing outside the workspace or accessing the network." },
            { "id": "agent", "name": "Auto review", "description": "Only ask for actions detected as potentially unsafe" },
            { "id": "agent-full-access", "name": "Full access", "description": "Unrestricted access to the internet and any file on your computer" }
        ]},
        "configOptions": [
            { "id": "model", "name": "Model", "description": "Model Codex uses for the session", "category": "model", "type": "select", "currentValue": "gpt-6.2-sol", "options": [
                { "value": "gpt-6.2-sol", "name": "6.2 Sol", "description": "Fast, go-to model for coding and everyday work." },
                { "value": "gpt-6-luna", "name": "6 Luna", "description": "Fast and affordable model for easier tasks." } ] },
            { "id": "reasoning_effort", "name": "Reasoning effort", "description": "How much reasoning effort the model should use", "category": "thought_level", "type": "select", "currentValue": "low", "options": [
                { "value": "low", "name": "Low" }, { "value": "high", "name": "High" }, { "value": "ultra", "name": "Ultra" } ] },
            { "id": "fast-mode", "name": "Fast mode", "description": "1.5x speed, increased usage", "category": "speed", "type": "select", "currentValue": "off", "options": [
                { "value": "off", "name": "Off" }, { "value": "on", "name": "On" } ] },
            { "id": "mode", "name": "Mode", "description": "Approval and sandboxing preset for the session", "category": "mode", "type": "select", "currentValue": "agent", "options": [
                { "value": "read-only", "name": "Read-only" }, { "value": "workspace-write", "name": "Workspace access" },
                { "value": "agent", "name": "Auto review", "description": "Only ask for actions detected as potentially unsafe" },
                { "value": "agent-full-access", "name": "Full access", "description": "Unrestricted access to the internet and any file on your computer" } ] },
            { "id": "collaboration_mode", "name": "Collaboration mode", "description": "How Codex collaborates for subsequent turns", "category": "collaboration_mode", "type": "select", "currentValue": "default", "options": [
                { "value": "default", "name": "Default" }, { "value": "plan", "name": "Plan", "description": "Plan before making changes" } ] }
        ]
    })
}

fn api_key_env() -> Vec<(String, String)> {
    vec![
        ("OPENAI_API_KEY".into(), "sk-test".into()),
        ("CORRA_CHATGPT_API".into(), "".into()),
    ]
}

#[tokio::test]
async fn the_shared_rules_then_the_projects_follow_corras_context_in_the_system_prompt() {
    let (mut cx, _rx, _cmd) = launch(&Codex, vec![], |spec| {
        spec.agent_env = api_key_env();
        spec.context = Some("Corra runtime for this thread:\n- Project: web.\n".into());
        spec.shared = Some(corra_proto::SharedSession {
            rules: "Answer plainly.\n".into(),
            ..Default::default()
        });
        spec.rules = "Run make check before pushing.\n".into();
    });
    let init = cx.expect("initialize").await;
    cx.answer(&init, serde_json::from_str(CODEX_INIT).unwrap())
        .await;
    let auth = cx.expect("authenticate").await;
    cx.answer(&auth, json!({})).await;
    let new = cx.expect("session/new").await;
    assert_eq!(
        new["params"]["systemPrompt"]["content"][0]["text"],
        "You are working in a Corra thread on this machine. The project folder is /tmp.\n\nCorra runtime for this thread:\n- Project: web.\n\nAnswer plainly.\n\nRun make check before pushing."
    );
}

fn codex_turn_cost(out: &[AgentOut]) -> Option<f64> {
    events(out).into_iter().find_map(|e| {
        if let Event::TurnCompleted { usage: Some(u), .. } = e {
            u.cost_usd
        } else {
            None
        }
    })
}

async fn spend_codex(
    cx: &mut Agy,
    rx: &mut mpsc::UnboundedReceiver<AgentOut>,
    total: f64,
    cmd: &mpsc::UnboundedSender<SessionCmd>,
    again: bool,
) -> Option<f64> {
    if again {
        cmd.send(SessionCmd::Send {
            input: vec![InputPart::Text {
                text: "again".into(),
            }],
            settings: None,
        })
        .unwrap();
    }
    let p = cx.expect("session/prompt").await;
    cx.send(json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "cx1", "update": { "sessionUpdate": "usage_update", "used": 30, "size": 200000, "cost": { "amount": total, "currency": "USD" } } } }))
        .await;
    cx.answer(&p, json!({"stopReason":"end_turn","usage":{"totalTokens":30,"inputTokens":20,"cachedReadTokens":0,"cachedWriteTokens":0,"outputTokens":10,"thoughtTokens":4}}))
        .await;
    let out = drain(rx, ended).await;
    codex_turn_cost(&out)
}

#[tokio::test]
async fn codex_turns_cost_what_codex_says_the_session_spent_since_the_last() {
    let (mut cx, mut rx, cmd) = launch(&Codex, vec![], |spec| {
        spec.agent_env = vec![("OPENAI_API_KEY".into(), "sk-test".into())];
    });
    let init = cx.expect("initialize").await;
    cx.answer(&init, serde_json::from_str(CODEX_INIT).unwrap())
        .await;
    let auth = cx.expect("authenticate").await;
    cx.answer(&auth, json!({})).await;
    let new = cx.expect("session/new").await;
    cx.answer(&new, codex_session()).await;
    assert_eq!(
        spend_codex(&mut cx, &mut rx, 0.25, &cmd, false).await,
        Some(0.25)
    );
    let second = spend_codex(&mut cx, &mut rx, 0.4, &cmd, true).await;
    assert!(
        (second.unwrap() - 0.15).abs() < 1e-9,
        "the second turn costs the increase since the first: {second:?}"
    );
}

#[tokio::test]
async fn codex_signs_in_with_its_key_appends_context_and_maps_mcp_calls_and_child_sessions() {
    let (mut cx, mut rx, _cmd) = launch(&Codex, vec![], |spec| {
        spec.agent_env = api_key_env();
        spec.context = Some("Corra runtime for this thread:\n- Project: web.\n".into());
    });
    let init = cx.expect("initialize").await;
    cx.answer(&init, serde_json::from_str(CODEX_INIT).unwrap())
        .await;
    let auth = cx.expect("authenticate").await;
    assert_eq!(auth["params"]["methodId"], "api-key");
    cx.answer(&auth, json!({})).await;
    let new = cx.expect("session/new").await;
    assert_eq!(new["params"]["systemPrompt"]["mode"], "append");
    assert_eq!(
        new["params"]["systemPrompt"]["content"][0]["text"],
        "You are working in a Corra thread on this machine. The project folder is /tmp.\n\nCorra runtime for this thread:\n- Project: web."
    );
    assert!(new["params"].get("_meta").is_none());
    cx.answer(&new, codex_session()).await;
    let p = cx.expect("session/prompt").await;
    let up = |u: Value| json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "cx1", "update": u } });
    let child = |u: Value| json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "child-1", "update": u } });
    cx.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"mcp1","kind":"execute","title":"corra: threads_list","status":"in_progress","rawInput":{"server":"corra","tool":"threads_list","arguments":{"project":"demo"}},"_meta":{"is_mcp_tool_call":true}}))).await;
    cx.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"mcp1","status":"completed","rawOutput":{"result":{"content":[{"type":"text","text":"[]"}]}}}))).await;
    cx.send(up(json!({"sessionUpdate":"subagent_update","sessionId":"child-1","title":"Test investigator","description":"Investigates platform-specific test failures.","state":{"state":"running"}}))).await;
    cx.send(child(json!({"sessionUpdate":"session_message","messageId":"m1","senderSessionId":"cx1","recipientSessionId":"child-1","content":[{"type":"text","text":"Find out why the tests fail on Windows."}]}))).await;
    cx.send(child(json!({"sessionUpdate":"tool_call","toolCallId":"c-read","kind":"read","title":"Read file 'tests/win.rs'","status":"completed","rawInput":{"path":"tests/win.rs"}}))).await;
    cx.send(child(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Path separators."}}))).await;
    cx.send(up(json!({"sessionUpdate":"subagent_update","sessionId":"child-1","state":{"state":"idle","stopReason":"end_turn"}}))).await;
    cx.answer(&p, json!({"stopReason":"end_turn","usage":{"totalTokens":30,"inputTokens":20,"cachedReadTokens":0,"cachedWriteTokens":0,"outputTokens":10,"thoughtTokens":4}})).await;
    let out = drain(&mut rx, ended).await;
    let evs = events(&out);

    let Some(Event::Session {
        models,
        modes,
        harness,
        ..
    }) = session(&evs)
    else {
        panic!("no session")
    };
    let sol = models.iter().find(|m| m.id == "gpt-6.2-sol").unwrap();
    let efforts: Vec<&str> = sol
        .efforts
        .as_ref()
        .unwrap()
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(efforts, ["low", "high", "ultra"]);
    let luna = models.iter().find(|m| m.id == "gpt-6-luna").unwrap();
    assert_eq!(luna.efforts.as_ref().unwrap()[0].id, "medium");
    let named: Vec<(&str, &str)> = modes
        .iter()
        .map(|m| (m.id.as_str(), m.name.as_str()))
        .collect();
    assert_eq!(
        named,
        [
            ("read-only", "Read-only"),
            ("workspace-write", "Workspace access"),
            ("agent", "Auto review"),
            ("plan", "Plan"),
            (BYPASS, "Full access")
        ]
    );
    assert!(
        harness
            .as_ref()
            .is_some_and(|h| h.supports_fork && h.kind == AgentKind::Codex)
    );

    let done = tool_items(&evs, true);
    assert!(done.iter().any(|i| i.id == "mcp1"
        && matches!(&i.body, ItemBody::ToolCall { name, input, status: ToolStatus::Completed, .. }
            if name == "corra.threads_list" && input == &json!({"project": "demo"}))));
    let agent = done.iter().find(|i| i.id == "subagent:child-1").unwrap();
    let ItemBody::ToolCall {
        subagent, output, ..
    } = &agent.body
    else {
        unreachable!()
    };
    let subagent = subagent.as_deref().unwrap();
    assert_eq!(subagent.description, "Test investigator");
    assert_eq!(subagent.prompt, "Find out why the tests fail on Windows.");
    assert_eq!(subagent.session.as_deref(), Some("child-1"));
    assert_eq!(output.as_ref().unwrap().text, "Path separators.");
    let kids: Vec<&str> = evs
        .iter()
        .filter_map(|e| {
            if let Event::ItemCompleted { item, .. } = e
                && item.parent.as_deref() == Some("subagent:child-1")
            {
                Some(item.id.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(kids, ["c-read", "subagent:child-1:m1"]);
    assert_eq!(last_work(&evs), Some(vec![]));
}

#[tokio::test]
async fn codex_without_a_key_skips_authenticate_and_explains_a_missing_sign_in() {
    let (mut cx, mut rx, _cmd) = launch(&Codex, vec![], |spec| {
        spec.agent_env = vec![("CORRA_CHATGPT_API".into(), "".into())];
    });
    let init = cx.expect("initialize").await;
    cx.answer(&init, serde_json::from_str(CODEX_INIT).unwrap())
        .await;
    let new = cx.next().await;
    assert_eq!(new["method"], "session/new");
    cx.send(json!({ "jsonrpc": "2.0", "id": new["id"], "error": { "code": -32000, "message": "Authentication required" } }))
        .await;
    let out = drain(&mut rx, |o| matches!(o, AgentOut::Exited { .. })).await;
    let Some(AgentOut::Exited { error: Some(e) }) = out.last() else {
        panic!("the session should end with an error")
    };
    assert!(e.contains("Settings → Agents"), "{e}");
    assert!(!e.contains("login"), "{e}");
    assert!(events(&out).iter().any(|ev| matches!(ev,
        Event::TurnCompleted { outcome: TurnOutcome::Failed, error: Some(t), .. } if t == e)));
    assert!(
        out.iter()
            .any(|o| matches!(o, AgentOut::Status(ThreadStatus::Error)))
    );
}

#[tokio::test]
async fn codex_plans_through_its_collaboration_mode_and_full_access_is_bypass() {
    let (mut cx, mut rx, cmd) = launch(&Codex, vec![], |spec| {
        spec.agent_env = vec![("CORRA_CHATGPT_API".into(), "".into())];
        spec.settings.permission_mode = Some("plan".into());
    });
    let init = cx.expect("initialize").await;
    cx.answer(&init, serde_json::from_str(CODEX_INIT).unwrap())
        .await;
    let new = cx.next().await;
    assert_eq!(
        new["method"], "session/new",
        "an access token needs no authenticate"
    );
    cx.answer(&new, codex_session()).await;
    let set = cx.expect("session/set_config_option").await;
    assert_eq!(
        (&set["params"]["configId"], &set["params"]["value"]),
        (&json!("collaboration_mode"), &json!("plan"))
    );
    let mut planned = codex_session();
    planned["configOptions"][4]["currentValue"] = json!("plan");
    cx.answer(&set, json!({ "configOptions": planned["configOptions"] }))
        .await;
    let p = cx.expect("session/prompt").await;
    cx.send(json!({ "jsonrpc": "2.0", "id": p["id"], "error": { "code": -32000, "message": "Authentication required" } }))
        .await;
    let out = drain(&mut rx, ended).await;
    let evs = events(&out);
    assert!(
        evs.iter()
            .any(|e| matches!(e, Event::Session { permission_mode: Some(m), .. } if m == "plan"))
    );
    assert!(evs.iter().any(|e| matches!(e, Event::TurnCompleted { error: Some(t), .. }
        if t.starts_with("Codex couldn't sign in to OpenAI") && t.contains("Settings → Agents") && t.contains("Authentication required"))));

    cmd.send(SessionCmd::Settings(AgentSettings {
        permission_mode: Some(BYPASS.into()),
        ..Default::default()
    }))
    .unwrap();
    let mut asked = vec![];
    for _ in 0..2 {
        let set = cx.expect("session/set_config_option").await;
        asked.push((
            set["params"]["configId"].as_str().unwrap().to_string(),
            set["params"]["value"].as_str().unwrap().to_string(),
        ));
        cx.answer(&set, json!({})).await;
    }
    assert_eq!(
        asked,
        [
            ("collaboration_mode".to_string(), "default".to_string()),
            ("mode".to_string(), "agent-full-access".to_string())
        ]
    );
    let out = drain(&mut rx, |o| {
        matches!(o, AgentOut::Event(Event::SettingsChanged { .. }))
    })
    .await;
    assert!(
        events(&out)
            .iter()
            .any(|e| matches!(e, Event::SettingsChanged { settings }
        if settings.permission_mode.as_deref() == Some(BYPASS)))
    );

    cmd.send(SessionCmd::Settings(AgentSettings {
        permission_mode: Some("agent".into()),
        ..Default::default()
    }))
    .unwrap();
    let set = cx.expect("session/set_config_option").await;
    assert_eq!(
        (&set["params"]["configId"], &set["params"]["value"]),
        (&json!("mode"), &json!("agent"))
    );
}

#[tokio::test]
async fn codex_quota_snapshots_and_updates_become_usage_readings() {
    let (mut cx, mut rx, _cmd) = launch(&Codex, vec![], |spec| {
        spec.agent_env = vec![("OPENAI_API_KEY".into(), "sk-test".into())];
    });
    let init = cx.expect("initialize").await;
    let mut offered: Value = serde_json::from_str(CODEX_INIT).unwrap();
    offered["agentCapabilities"]["quota"] = json!({});
    cx.answer(&init, offered).await;
    let auth = cx.expect("authenticate").await;
    cx.answer(&auth, json!({})).await;
    let new = cx.expect("session/new").await;
    cx.answer(&new, codex_session()).await;
    let asked = cx.expect("quota/status").await;
    cx.answer(&asked, json!({ "pools": [] })).await;
    let p = cx.expect("session/prompt").await;
    let snapshot = |used: f64, state: &str, status: &str| {
        json!({ "pools": [{ "poolId": "codex", "state": state, "meters": [
            { "meterId": "primary", "usedPercent": used, "window": "PT5H", "label": "5h limit", "resetsAt": "2026-12-20T18:00:00Z", "status": status },
            { "meterId": "secondary", "usedPercent": 10, "window": "P7D", "label": "Weekly limit", "resetsAt": "2026-12-26T18:00:00Z", "status": "ok" } ] }] })
    };
    cx.send(json!({ "jsonrpc": "2.0", "method": "quota/status_update", "params": snapshot(30.0, "available", "ok") }))
        .await;
    cx.send(json!({ "jsonrpc": "2.0", "method": "quota/status_update", "params": snapshot(100.0, "exhausted", "exceeded") }))
        .await;
    cx.answer(&p, json!({"stopReason":"end_turn"})).await;
    let out = drain(&mut rx, ended).await;
    let readings: Vec<(String, Option<f64>, bool, bool)> = out
        .iter()
        .filter_map(|o| {
            if let AgentOut::Usage(u) = o {
                assert!(
                    u.account.is_some(),
                    "the reading is tagged with its account"
                );
                let w = &u.windows[0];
                Some((w.key.clone(), w.used_pct, w.blocked, u.complete))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        readings,
        [
            ("codex.primary".into(), Some(30.0), false, true),
            ("codex.primary".into(), Some(100.0), true, true),
        ],
        "an empty quota answer reports nothing, then each update shows live"
    );
}

const CODEX_INIT: &str = r#"{"protocolVersion":1,"agentInfo":{"name":"@agentclientprotocol/codex-acp","title":"Codex","version":"2.13.0"},"agentCapabilities":{"auth":{"logout":{},"status":{}},"providers":{},"loadSession":true,"promptCapabilities":{"embeddedContext":true,"image":true},"sessionCapabilities":{"resume":{},"list":{},"close":{},"delete":{},"fork":{},"options":{},"title":{},"additionalDirectories":{},"systemPrompt":{}},"mcpCapabilities":{"acp":true,"http":true,"sse":false},"_meta":{"authStatus":{}}},"authMethods":[{"id":"api-key","name":"API Key","description":"Use an API key to authenticate","_meta":{"api-key":{"provider":"openai"}}},{"id":"chat-gpt","name":"ChatGPT","description":"Use ChatGPT to authenticate"}],"_meta":{"steering":{"supported":true},"sessionRead":{"supported":true}}}"#;

#[tokio::test]
async fn an_image_a_corra_tool_fetched_rides_on_its_tool_call_where_the_hub_counts_it() {
    let (mut cx, mut rx, _cmd, out) = launch_out(&Codex, vec![], |spec| {
        spec.agent_env = api_key_env();
    });
    let init = cx.expect("initialize").await;
    cx.answer(&init, serde_json::from_str(CODEX_INIT).unwrap())
        .await;
    let auth = cx.expect("authenticate").await;
    cx.answer(&auth, json!({})).await;
    let new = cx.expect("session/new").await;
    cx.answer(&new, codex_session()).await;
    let p = cx.expect("session/prompt").await;

    let args = json!({ "thread": "a1b2c3", "path": "shots/home.png" });
    let shot = corra_proto::images::ImageRef {
        media_type: "image/png".into(),
        sha256: "ab".repeat(32),
        size: 48_000,
        name: Some("home.png".into()),
        width: Some(1200),
        height: Some(400),
        path: None,
        thumb: None,
    };
    out.park_tool_image("corra.files_fetch".into(), args.clone(), shot.clone());
    assert_eq!(out.held().all.count, 1);
    let up = |u: Value| json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "cx1", "update": u } });
    cx.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"mcp1","kind":"execute","title":"corra: threads_list","status":"in_progress","rawInput":{"server":"corra","tool":"threads_list","arguments":{}}}))).await;
    cx.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"mcp2","kind":"execute","title":"corra: files_fetch","status":"in_progress","rawInput":{"server":"corra","tool":"files_fetch","arguments":args}}))).await;
    cx.send(up(
        json!({"sessionUpdate":"tool_call_update","toolCallId":"mcp1","status":"completed"}),
    ))
    .await;
    cx.send(up(
        json!({"sessionUpdate":"tool_call_update","toolCallId":"mcp2","status":"completed"}),
    ))
    .await;
    cx.answer(&p, json!({"stopReason":"end_turn"})).await;
    let out_events = drain(&mut rx, ended).await;
    let evs = events(&out_events);

    let done = tool_items(&evs, true);
    let images = |id: &str| {
        done.iter()
            .find(|i| i.id == id)
            .and_then(|i| {
                let ItemBody::ToolCall { output, .. } = &i.body else {
                    return None;
                };
                output.as_ref().map(|o| o.images.clone())
            })
            .unwrap()
    };
    assert!(images("mcp1").is_empty());
    assert_eq!(images("mcp2"), vec![InputPart::StoredImage(shot)]);
    let limits = HarnessInfo::of(AgentKind::Codex).images.limits;
    let mut hub_count = corra_proto::images::HeldImages::default();
    for e in &evs {
        e.hold_images(&mut hub_count, &limits);
    }
    assert_eq!(hub_count.all.count, 1);
    assert_eq!(out.held().all.count, 1);
}
