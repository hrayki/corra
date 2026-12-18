use super::*;
use crate::agents::opencode::Opencode;

const OPENCODE_INIT: &str = r#"{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"mcpCapabilities":{"http":true,"sse":false},"promptCapabilities":{"embeddedContext":true,"image":true},"sessionCapabilities":{"additionalDirectories":{},"close":{},"delete":{},"fork":{},"list":{},"resume":{}},"_meta":{"opencode/child-session-updates":true}},"authMethods":[{"description":"Run `opencode auth login` in the terminal","name":"Login with opencode","id":"opencode-login"}],"_meta":{"steering":{"supported":true}},"agentInfo":{"name":"OpenCode","version":"2.4.5"}}"#;

fn opencode_session() -> Value {
    json!({ "sessionId": "ses_root", "configOptions": [
        { "id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": "opencode/big-pickle", "options": [
            { "value": "opencode/big-pickle", "name": "OpenCode / Big Pickle" },
            { "value": "opencode/deepseek-v4.1-flash-free", "name": "OpenCode / DeepSeek V4.1 Flash Free" } ] },
        { "id": "effort", "name": "Effort", "description": "Available effort levels for this model", "category": "thought_level", "type": "select", "currentValue": "high", "options": [
            { "value": "low", "name": "low" }, { "value": "high", "name": "high" } ] },
        { "id": "mode", "name": "Session Mode", "category": "mode", "type": "select", "currentValue": "build", "options": [
            { "value": "build", "name": "Build", "description": "The default agent. Executes tools based on configured permissions." },
            { "value": "plan", "name": "Plan", "description": "Read-only agent for exploring the codebase and planning work before implementation." } ] }
    ] })
}

fn corra_server() -> Vec<Value> {
    vec![json!({ "name": "corra", "command": "corra-runner", "args": [], "env": [] })]
}

fn up(u: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "ses_root", "update": u } })
}

fn kid(more: Value) -> Value {
    let mut params = json!({ "rootSessionId": "ses_root", "childSessionId": "ses_kid", "parentSessionId": "ses_root", "depth": 1, "title": "Run sleep 20 then cat a.txt" });
    for (k, v) in more.as_object().unwrap() {
        params[k] = v.clone();
    }
    json!({ "jsonrpc": "2.0", "method": "opencode/session/child_update", "params": params })
}

async fn open_opencode(oc: &mut Agy, session: Value) -> (Value, Value) {
    let init = oc.expect("initialize").await;
    oc.answer(&init, serde_json::from_str(OPENCODE_INIT).unwrap())
        .await;
    let new = oc.next().await;
    oc.answer(&new, session).await;
    (init, new)
}

#[tokio::test]
async fn opencode_asks_for_child_updates_and_offers_its_models_and_modes() {
    let (mut oc, mut rx, _cmd) = launch(&Opencode, corra_server(), |_| {});
    let (init, new) = open_opencode(&mut oc, opencode_session()).await;
    assert_eq!(
        init["params"]["clientCapabilities"]["_meta"]["opencode/child-session-updates"],
        true
    );
    assert_eq!(new["method"], "session/new");
    assert!(new["params"].get("systemPrompt").is_none());
    assert!(new["params"].get("_meta").is_none());
    assert_eq!(new["params"]["mcpServers"][0]["name"], "corra");
    let p = oc.expect("session/prompt").await;
    oc.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let out = drain(&mut rx, ended).await;
    let evs = events(&out);
    let Some(Event::Session {
        model,
        modes,
        efforts,
        harness,
        ..
    }) = session(&evs)
    else {
        panic!("no session")
    };
    assert_eq!(model.as_deref(), Some("opencode/big-pickle"));
    assert_eq!(efforts.len(), 2);
    let ids: Vec<&str> = modes.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["build", "plan", BYPASS]);
    assert!(
        harness
            .as_ref()
            .is_some_and(|h| h.supports_fork && h.kind == AgentKind::Opencode)
    );
}

#[tokio::test]
async fn a_corra_tool_opencode_calls_is_approved_under_its_corra_name() {
    let (mut oc, mut rx, cmd) = launch(&Opencode, corra_server(), |_| {});
    open_opencode(&mut oc, opencode_session()).await;
    let p = oc.expect("session/prompt").await;
    oc.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"call_mcp","name":"corra_threads_list","kind":"other","title":"corra_threads_list","status":"pending","rawInput":{"project":"demo"}}))).await;
    oc.send(
        json!({ "jsonrpc": "2.0", "id": 90, "method": "session/request_permission", "params": {
        "sessionId": "ses_root",
        "toolCall": { "toolCallId": "call_mcp" },
        "options": [
            { "optionId": "once", "kind": "allow_once", "name": "Allow once" },
            { "optionId": "always", "kind": "allow_always", "name": "Always allow" },
            { "optionId": "reject", "kind": "reject_once", "name": "Reject" }
        ]
    } }),
    )
    .await;
    let out = drain(&mut rx, asked).await;
    let (id, request) = request_of(&out);
    assert!(
        matches!(&request, AgentRequest::ToolApproval { tool, input, .. } if tool == "corra.threads_list" && input["project"] == "demo")
    );
    cmd.send(SessionCmd::Respond {
        request: id,
        response: RequestResponse::Allow { always: false },
    })
    .unwrap();
    let reply = oc.next().await;
    assert_eq!(reply["id"], 90);
    assert_eq!(reply["result"]["outcome"]["optionId"], "once");
    oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_mcp","status":"completed","rawOutput":"[]"}))).await;
    oc.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let out = drain(&mut rx, ended).await;
    let evs = events(&out);
    assert!(tool_items(&evs, true).iter().any(|i| i.id == "call_mcp"
        && matches!(&i.body, ItemBody::ToolCall { name, .. } if name == "corra.threads_list")));
}

#[tokio::test(start_paused = true)]
async fn opencode_backgrounds_its_subagent_and_reports_the_child_when_it_finishes() {
    let (mut oc, mut rx, _cmd) = launch(&Opencode, vec![], |_| {});
    open_opencode(&mut oc, opencode_session()).await;
    let p = oc.expect("session/prompt").await;
    let meta = json!({ "opencode/child-session": { "id": "ses_kid", "parentID": "ses_root", "depth": 1, "title": "Run sleep 20 then cat a.txt" } });
    oc.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"call_sub","name":"subagent","title":"subagent","kind":"think","status":"pending","locations":[],"rawInput":{}}))).await;
    oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_sub","status":"in_progress","kind":"think","title":"subagent","locations":[],"rawInput":{"agent":"general","description":"Run sleep 20 then cat a.txt","prompt":"Run sleep 20 then cat a.txt with your shell tool and report its contents"}}))).await;
    oc.send(kid(json!({"type":"status","status":"created"})))
        .await;
    oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_sub","status":"completed","locations":[],"content":[{"type":"content","content":{"type":"text","text":"The subagent is working in the background (sessionID: ses_kid)."}}],"rawOutput":{"metadata":{"sessionID":"ses_kid","status":"running","truncated":false}}}))).await;
    oc.send(kid(json!({"type":"status","status":"running"})))
        .await;
    oc.send(up(json!({"sessionUpdate":"usage_update","used":5211,"size":200000,"cost":{"amount":0,"currency":"USD"}}))).await;
    oc.answer(&p, json!({"stopReason":"end_turn","usage":{"inputTokens":3961,"outputTokens":127,"totalTokens":10259,"thoughtTokens":27,"cachedReadTokens":6144},"_meta":{}})).await;
    let first = drain(&mut rx, ended).await;

    oc.send(kid(json!({"type":"update","update":{"sessionUpdate":"tool_call","toolCallId":"ses_kid:call_sh","name":"shell","title":"Run sleep 20 then cat a.txt: shell","kind":"execute","status":"pending","locations":[{"path":"/tmp"}],"rawInput":{"cwd":"/tmp"},"_meta":meta}}))).await;
    oc.send(kid(json!({"type":"update","update":{"sessionUpdate":"tool_call_update","toolCallId":"ses_kid:call_sh","status":"in_progress","kind":"execute","title":"Run sleep 20 then cat a.txt: sleep 20; cat a.txt","locations":[{"path":"/tmp"}],"rawInput":{"command":"sleep 20; cat a.txt","timeout":30000,"cwd":"/tmp"},"_meta":meta}}))).await;
    oc.send(kid(json!({"type":"update","update":{"sessionUpdate":"tool_call_update","toolCallId":"ses_kid:call_sh","status":"completed","locations":[{"path":"/tmp"}],"content":[{"type":"content","content":{"type":"text","text":"hello\n"}}],"rawOutput":{"metadata":{"status":"completed","truncated":false,"exit":0}},"_meta":meta}}))).await;
    oc.send(kid(json!({"type":"update","update":{"sessionUpdate":"agent_message_chunk","messageId":"msg_kid","content":{"type":"text","text":"Contents of `a.txt`: hello"},"_meta":meta}}))).await;
    oc.send(kid(json!({"type":"status","status":"completed"})))
        .await;
    oc.send(up(json!({"sessionUpdate":"agent_message_chunk","messageId":"msg_after","content":{"type":"text","text":"The subagent finished: hello"}}))).await;
    let after = drain(&mut rx, ended).await;

    let mut evs = events(&first);
    evs.extend(events(&after));
    let started = tool_items(&evs, false);
    let sub = started.iter().rev().find(|i| i.id == "call_sub").unwrap();
    assert!(
        matches!(&sub.body, ItemBody::ToolCall { name, subagent: Some(s), .. }
        if name == "Agent" && s.description == "Run sleep 20 then cat a.txt" && s.kind.as_deref() == Some("general") && s.prompt.starts_with("Run sleep 20"))
    );
    let done = tool_items(&evs, true);
    assert!(done.iter().any(|i| i.id == "call_sub"
        && matches!(&i.body, ItemBody::ToolCall { status: ToolStatus::Completed, subagent: Some(s), .. }
            if s.background && s.session.as_deref() == Some("ses_kid"))));
    let first_sh = started.iter().find(|i| i.id == "ses_kid:call_sh").unwrap();
    assert!(
        matches!(&first_sh.body, ItemBody::ToolCall { input, .. } if input.get("command").is_none()),
        "the tool's name isn't its command"
    );
    let sh = done.iter().find(|i| i.id == "ses_kid:call_sh").unwrap();
    assert_eq!(sh.parent.as_deref(), Some("call_sub"));
    let ItemBody::ToolCall {
        name,
        input,
        output,
        ..
    } = &sh.body
    else {
        unreachable!()
    };
    assert_eq!(name, "Bash");
    assert_eq!(input["command"], "sleep 20; cat a.txt");
    assert!(input.get("description").is_none(), "{input}");
    assert_eq!(output.as_ref().unwrap().text, "hello\n");
    assert_eq!(
        last_work(&events(&first)),
        Some(vec![("call_sub".to_string(), WorkKind::Agent)])
    );
    let result = evs.iter().find_map(|e| {
        if let Event::ItemCompleted { item, .. } = e
            && item.id == "task:call_sub"
        {
            Some(item)
        } else {
            None
        }
    });
    let result = result.unwrap();
    assert_eq!(result.parent.as_deref(), Some("call_sub"));
    assert!(
        matches!(&result.body, ItemBody::TaskResult { status, text, .. } if status == "completed" && text == "Contents of `a.txt`: hello")
    );
    assert_eq!(last_work(&events(&after)), Some(vec![]));
    assert!(
        !evs.iter().any(
            |e| matches!(e, Event::ItemStarted { item, .. } if item.id.starts_with("subagent:"))
        )
    );
    let woke = evs.iter().any(
        |e| matches!(e, Event::TurnStarted { cause: Some(c), .. } if c == "Continued on its own."),
    );
    assert!(woke);
}

#[tokio::test]
async fn opencode_without_the_child_opt_in_still_nests_inline_child_updates() {
    let (mut oc, mut rx, _cmd) = launch(&Opencode, vec![], |_| {});
    open_opencode(
        &mut oc,
        json!({ "sessionId": "ses_root", "configOptions": [] }),
    )
    .await;
    let p = oc.expect("session/prompt").await;
    let meta = json!({ "opencode/child-session": { "id": "ses_kid", "parentID": "ses_root", "depth": 1, "title": "Read a.txt file" } });
    oc.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"call_sub","name":"subagent","title":"subagent","kind":"think","status":"pending","locations":[],"rawInput":{}}))).await;
    oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_sub","status":"in_progress","kind":"think","title":"subagent","locations":[],"rawInput":{"agent":"general","description":"Read a.txt file","prompt":"Run cat a.txt with your shell tool and report its contents"}}))).await;
    oc.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"ses_kid:call_1","name":"shell","title":"Read a.txt file: shell","kind":"execute","status":"pending","locations":[{"path":"/tmp"}],"rawInput":{"cwd":"/tmp"},"_meta":meta}))).await;
    oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"ses_kid:call_1","status":"completed","locations":[{"path":"/tmp"}],"content":[{"type":"content","content":{"type":"text","text":"hello\n"}}],"rawInput":{"command":"cat a.txt"},"_meta":meta}))).await;
    oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_sub","status":"completed","content":[{"type":"content","content":{"type":"text","text":"hello"}}],"rawOutput":{"metadata":{"status":"completed"}}}))).await;
    oc.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let out = drain(&mut rx, ended).await;
    let evs = events(&out);
    let kids: Vec<&str> = evs
        .iter()
        .filter_map(|e| {
            if let Event::ItemCompleted { item, .. } = e
                && item.parent.as_deref() == Some("call_sub")
            {
                Some(item.id.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(kids, ["ses_kid:call_1"]);
    assert!(tool_items(&evs, true).iter().any(|i| i.id == "call_sub"
        && matches!(&i.body, ItemBody::ToolCall { subagent: Some(s), .. } if !s.background && s.description == "Read a.txt file")));
}

#[tokio::test]
async fn opencode_names_its_thread_and_its_placeholder_name_is_not_passed_on() {
    let (mut oc, mut rx, _cmd) = launch(&Opencode, corra_server(), |_| {});
    open_opencode(&mut oc, opencode_session()).await;
    let p = oc.expect("session/prompt").await;
    for title in ["New session - 2026-12-11T09:04:57.587Z", "Fix the build"] {
        oc.send(up(
            json!({ "sessionUpdate": "session_info_update", "title": title }),
        ))
        .await;
    }
    oc.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let out = drain(&mut rx, ended).await;
    let titles: Vec<&str> = out
        .iter()
        .filter_map(|o| {
            if let AgentOut::Title(t) = o {
                Some(t.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(titles, ["Fix the build"]);
}

#[tokio::test]
async fn a_stale_tool_update_after_a_failed_turn_does_not_start_an_empty_turn() {
    let (mut oc, mut rx, cmd) = launch(&Opencode, corra_server(), |_| {});
    open_opencode(&mut oc, opencode_session()).await;
    let first = oc.expect("session/prompt").await;
    oc.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"old_tool","name":"shell","title":"shell","kind":"execute","status":"pending","rawInput":{"command":"echo hi"}}))).await;
    oc.send(json!({
        "jsonrpc": "2.0",
        "id": first["id"],
        "error": { "code": -32603, "message": "Internal error: Failed to execute statement" }
    }))
    .await;
    let done = drain(&mut rx, ended).await;
    let first_events = events(&done);
    assert!(first_events.iter().any(|e| matches!(
        e,
        Event::TurnCompleted {
            outcome: TurnOutcome::Failed,
            ..
        }
    )));

    for status in ["in_progress", "completed", "completed"] {
        oc.send(up(
            json!({"sessionUpdate":"tool_call_update","toolCallId":"old_tool","status":status}),
        ))
        .await;
    }
    oc.send(up(
        json!({"sessionUpdate":"session_info_update","title":"still here"}),
    ))
    .await;
    let stray = drain(&mut rx, |o| matches!(o, AgentOut::Title(_))).await;
    assert!(
        events(&stray)
            .iter()
            .all(|e| !matches!(e, Event::TurnStarted { .. })),
        "a stale tool update started a turn: {stray:#?}"
    );
    cmd.send(SessionCmd::Send {
        input: vec![InputPart::Text {
            text: "again".into(),
        }],
        settings: None,
    })
    .unwrap();
    let second = oc.expect("session/prompt").await;
    assert_eq!(second["params"]["prompt"][0]["text"], "again");
    oc.answer(&second, json!({ "stopReason": "end_turn" }))
        .await;
    let out = drain(&mut rx, ended).await;
    let evs = events(&out);
    let turns: Vec<&Event> = evs
        .iter()
        .copied()
        .filter(|e| matches!(e, Event::TurnStarted { .. }))
        .collect();
    assert_eq!(turns.len(), 1, "{turns:#?}");
    assert!(matches!(
        turns[0],
        Event::TurnStarted { input, cause: None, .. }
            if matches!(&input[..], [InputPart::Text { text }] if text == "again")
    ));
}

fn turn_cost(out: &[AgentOut]) -> (Option<f64>, Option<u64>) {
    events(out)
        .into_iter()
        .find_map(|e| {
            if let Event::TurnCompleted { usage: Some(u), .. } = e {
                Some((u.cost_usd, u.models[0].reasoning_tokens))
            } else {
                None
            }
        })
        .expect("no turn usage")
}

async fn spend(
    oc: &mut Agy,
    rx: &mut mpsc::UnboundedReceiver<AgentOut>,
    total: f64,
) -> Vec<AgentOut> {
    let p = oc.expect("session/prompt").await;
    oc.send(up(json!({ "sessionUpdate": "usage_update", "used": 7800, "size": 200000, "cost": { "amount": total, "currency": "USD" } })))
        .await;
    oc.answer(&p, json!({ "stopReason": "end_turn", "usage": { "inputTokens": 100, "outputTokens": 20, "thoughtTokens": 12, "totalTokens": 120 } }))
        .await;
    drain(rx, ended).await
}

#[tokio::test]
async fn each_turn_costs_what_opencode_says_the_session_spent_since_the_last() {
    let (mut oc, mut rx, cmd) = launch(&Opencode, corra_server(), |_| {});
    open_opencode(&mut oc, opencode_session()).await;
    let first = spend(&mut oc, &mut rx, 0.25).await;
    assert_eq!(turn_cost(&first), (Some(0.25), Some(12)));
    cmd.send(SessionCmd::Send {
        input: vec![InputPart::Text {
            text: "again".into(),
        }],
        settings: None,
    })
    .unwrap();
    let second = spend(&mut oc, &mut rx, 0.4).await;
    let (cost, _) = turn_cost(&second);
    assert!((cost.unwrap() - 0.15).abs() < 1e-9, "{cost:?}");

    let (mut oc, mut rx, cmd) = launch(&Opencode, corra_server(), |spec| {
        spec.resume_session = Some("ses_root".into());
    });
    let init = oc.expect("initialize").await;
    oc.answer(&init, serde_json::from_str(OPENCODE_INIT).unwrap())
        .await;
    let resume = oc.expect("session/resume").await;
    oc.answer(&resume, opencode_session()).await;
    let unknown = spend(&mut oc, &mut rx, 3.0).await;
    assert_eq!(
        turn_cost(&unknown).0,
        None,
        "the resumed session's earlier spend isn't this turn's"
    );
    cmd.send(SessionCmd::Send {
        input: vec![InputPart::Text {
            text: "again".into(),
        }],
        settings: None,
    })
    .unwrap();
    let known = spend(&mut oc, &mut rx, 3.5).await;
    assert_eq!(turn_cost(&known).0, Some(0.5));
}

#[tokio::test]
async fn a_turn_opencode_reports_as_free_is_left_for_the_hub_to_price() {
    let (mut oc, mut rx, _cmd) = launch(&Opencode, corra_server(), |_| {});
    open_opencode(&mut oc, opencode_session()).await;
    let go = spend(&mut oc, &mut rx, 0.0).await;
    assert_eq!(
        turn_cost(&go),
        (None, Some(12)),
        "a plan that bills nothing per turn reports $0, which isn't the turn's cost"
    );
}

#[tokio::test]
async fn an_agent_offering_quota_reports_its_limits_and_a_quota_error_names_the_reset() {
    let (mut oc, mut rx, _cmd) = launch(&Opencode, corra_server(), |_| {});
    let init = oc.expect("initialize").await;
    let mut offered: Value = serde_json::from_str(OPENCODE_INIT).unwrap();
    offered["agentCapabilities"]["quota"] = json!({});
    oc.answer(&init, offered).await;
    let new = oc.next().await;
    oc.answer(&new, opencode_session()).await;
    let asked = oc.expect("quota/status").await;
    oc.answer(&asked, json!({ "pools": [{ "poolId": "go", "label": "Go", "meters": [
        { "meterId": "rolling", "label": "5-hour", "usedPercent": 30, "resetsAt": "2026-12-11T18:00:00Z" } ] }] }))
        .await;
    let p = oc.expect("session/prompt").await;
    oc.send(json!({ "jsonrpc": "2.0", "method": "quota/status_update", "params": { "pools": [{ "poolId": "go", "label": "Go", "state": "exhausted", "meters": [
        { "meterId": "rolling", "label": "5-hour", "usedPercent": 100, "resetsAt": "2026-12-11T18:00:00Z", "status": "exceeded" } ] }] } }))
        .await;
    oc.send(json!({ "jsonrpc": "2.0", "id": p["id"], "error": { "code": -32003, "message": "Quota exceeded", "data": { "poolId": "go", "meterId": "rolling", "resetsAt": "2026-12-11T18:00:00Z" } } }))
        .await;
    let out = drain(&mut rx, ended).await;
    let readings: Vec<(String, Option<f64>, bool, bool)> = out
        .iter()
        .filter_map(|o| {
            if let AgentOut::Usage(u) = o {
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
            ("go.rolling".into(), Some(30.0), false, true),
            ("go.rolling".into(), Some(100.0), true, true)
        ]
    );
    let failed = events(&out).into_iter().find_map(|e| {
        if let Event::TurnCompleted {
            outcome, resets_at, ..
        } = e
        {
            Some((*outcome, *resets_at))
        } else {
            None
        }
    });
    assert_eq!(failed, Some((TurnOutcome::Failed, Some(1_797_012_000_000))));
}
