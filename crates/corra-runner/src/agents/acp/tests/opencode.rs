use super::*;
use crate::agents::opencode::Opencode;

const OPENCODE_INIT: &str = r#"{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"mcpCapabilities":{"http":true,"sse":false},"promptCapabilities":{"embeddedContext":true,"image":true},"sessionCapabilities":{"additionalDirectories":{},"close":{},"delete":{},"fork":{},"list":{},"resume":{}},"_meta":{"opencode/child-session-updates":true}},"authMethods":[{"description":"Run `opencode auth login` in the terminal","name":"Login with opencode","id":"opencode-login"}],"_meta":{"steering":{"supported":true}},"agentInfo":{"name":"OpenCode","version":"2.4.5"}}"#;

const OTHER_FOLDER: &str = "/tmp/corra-another-folder";

static HOME_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct SavedVar(&'static str, Option<std::ffi::OsString>);

impl SavedVar {
    fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        let old = std::env::var_os(key);
        unsafe { std::env::set_var(key, value) };
        Self(key, old)
    }
}

impl Drop for SavedVar {
    fn drop(&mut self) {
        match self.1.take() {
            Some(v) => unsafe { std::env::set_var(self.0, v) },
            None => unsafe { std::env::remove_var(self.0) },
        }
    }
}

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

#[tokio::test]
async fn a_running_step_says_what_it_runs_once_opencode_does() {
    let (mut oc, mut rx, _cmd) = launch(&Opencode, vec![], |_| {});
    open_opencode(&mut oc, opencode_session()).await;
    let p = oc.expect("session/prompt").await;
    oc.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"call_sh","name":"shell","title":"shell","kind":"execute","status":"pending","locations":[{"path":"/w"}],"rawInput":{"cwd":"/w"}}))).await;
    oc.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"call_rd","name":"read","title":"read","kind":"read","status":"pending","locations":[],"rawInput":{}}))).await;
    oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_sh","kind":"execute","title":"cargo test","status":"in_progress","locations":[{"path":"/w"}],"rawInput":{"command":"cargo test","cwd":"/w"}}))).await;
    oc.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let out = drain(&mut rx, ended).await;
    let said: Vec<(String, Value)> = tool_items(&events(&out), false)
        .into_iter()
        .filter_map(|i| {
            let ItemBody::ToolCall { input, .. } = &i.body else {
                return None;
            };
            Some((i.id.clone(), input.clone()))
        })
        .collect();
    let of = |id: &str| -> Vec<&Value> {
        said.iter()
            .filter(|(i, _)| i == id)
            .map(|(_, v)| v)
            .collect()
    };
    let ran = of("call_sh");
    assert!(ran[0]["command"].is_null());
    assert_eq!(ran.last().unwrap()["command"], "cargo test");
    assert!(of("call_rd").iter().all(|v| v["file_path"].is_null()));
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
    assert!(
        evs.iter()
            .any(|e| matches!(e, Event::TurnStarted { cause: Some(_), .. }))
    );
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
        id: corra_proto::message_id(None),
        input: vec![InputPart::Text {
            text: "again".into(),
        }],
        settings: None,
        note: None,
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

fn go_session() -> Value {
    let mut v = opencode_session();
    v["configOptions"][0]["currentValue"] = json!("opencode-go/deepseek-v4.1-flash");
    v["configOptions"][0]["options"] = json!([
        { "value": "opencode-go/deepseek-v4.1-flash", "name": "OpenCode Go / DeepSeek V4.1 Flash 1214" },
        { "value": "opencode/big-pickle", "name": "OpenCode / Big Pickle" }
    ]);
    v
}

#[tokio::test]
async fn opencode_go_turns_are_left_for_the_hub_to_price_from_their_tokens() {
    let (mut oc, mut rx, cmd) = launch(&Opencode, corra_server(), |_| {});
    open_opencode(&mut oc, go_session()).await;
    for session_so_far in [json!(0), json!(3.5)] {
        let p = oc.expect("session/prompt").await;
        oc.send(up(json!({ "sessionUpdate": "usage_update", "used": 7190, "size": 1000000, "cost": { "amount": session_so_far, "currency": "USD" } })))
            .await;
        oc.answer(&p, json!({ "stopReason": "end_turn", "usage": { "inputTokens": 4616, "outputTokens": 3, "thoughtTokens": 11, "cachedReadTokens": 2560, "totalTokens": 7190 } }))
            .await;
        let out = drain(&mut rx, ended).await;
        let usage = events(&out)
            .into_iter()
            .find_map(|e| {
                if let Event::TurnCompleted { usage, .. } = e {
                    usage.clone()
                } else {
                    None
                }
            })
            .expect("no turn usage");
        assert_eq!(
            (usage.cost_usd, usage.models[0].cost_usd),
            (None, None),
            "the session's cost was taken for the turn's"
        );
        assert_eq!(usage.models[0].model, "opencode-go/deepseek-v4.1-flash");
        assert_eq!(
            (
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_read_tokens,
                usage.reasoning_tokens
            ),
            (4616, 14, 2560, Some(11))
        );
        cmd.send(SessionCmd::Send {
            id: corra_proto::message_id(None),
            input: vec![InputPart::Text {
                text: "again".into(),
            }],
            settings: None,
            note: None,
        })
        .unwrap();
    }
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

fn session_with(session: &str) -> Value {
    let mut v = opencode_session();
    v["sessionId"] = json!(session);
    v
}

fn agent_texts(out: &[AgentOut]) -> Vec<String> {
    events(out)
        .iter()
        .filter_map(|e| {
            if let Event::ItemCompleted {
                item:
                    Item {
                        body: ItemBody::AgentMessage { text },
                        ..
                    },
                ..
            } = e
            {
                Some(text.clone())
            } else {
                None
            }
        })
        .collect()
}

fn session_id_in(out: &[AgentOut]) -> String {
    events(out)
        .iter()
        .find_map(|e| {
            if let Event::Session { session_id, .. } = e {
                Some(session_id.clone())
            } else {
                None
            }
        })
        .expect("the session was never announced")
}

async fn init_shared(server: &mut Agy) {
    let init = server.expect("initialize").await;
    server
        .answer(&init, serde_json::from_str(OPENCODE_INIT).unwrap())
        .await;
}

async fn two_sessions_ready(
    server: &mut Agy,
    rx1: &mut mpsc::UnboundedReceiver<AgentOut>,
    rx2: &mut mpsc::UnboundedReceiver<AgentOut>,
) -> (String, String, Vec<Value>) {
    let mut early = vec![];
    let mut count = 0;
    while count < 2 {
        let m = server.next().await;
        match m["method"].as_str() {
            Some("session/new") => {
                count += 1;
                server
                    .answer(&m, session_with(&format!("ses_{count}")))
                    .await;
            }
            Some("session/prompt") => early.push(m),
            Some(other) => panic!("unexpected {other}: {m}"),
            None => panic!("unexpected response {m}"),
        }
    }
    let one = drain(rx1, |o| matches!(o, AgentOut::Event(Event::Session { .. }))).await;
    let two = drain(rx2, |o| matches!(o, AgentOut::Event(Event::Session { .. }))).await;
    let mut prompts = early;
    while prompts.len() < 2 {
        let m = server.next().await;
        match m["method"].as_str() {
            Some("session/prompt") => prompts.push(m),
            Some(other) => panic!("unexpected {other}: {m}"),
            None => panic!("unexpected response {m}"),
        }
    }
    (session_id_in(&one), session_id_in(&two), prompts)
}

async fn serve_single(server: &mut Agy, session: &str) -> String {
    init_shared(server).await;
    let new = server.next().await;
    assert_eq!(new["method"], "session/new");
    server
        .answer(&new, json!({ "sessionId": session, "configOptions": [] }))
        .await;
    let p = server.expect("session/prompt").await;
    let text = p["params"]["prompt"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let said = format!("done {text}");
    server
        .update_for(
            session,
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": said } }),
        )
        .await;
    server.answer(&p, json!({ "stopReason": "end_turn" })).await;
    text
}

#[tokio::test]
async fn an_export_runs_while_another_threads_turn_is_still_open() {
    let _home_guard = HOME_LOCK.lock().await;
    let project = new_id();
    let (fakes, mut spawns) = SharedFakes::new();
    let (_rx, cmd, task) =
        launch_shared(&Opencode, &fakes, corra_server(), "a long turn", |spec| {
            spec.project = Some(project)
        });
    let mut server = spawns.recv().await.unwrap();
    init_shared(&mut server).await;
    let new = server.next().await;
    assert_eq!(new["method"], "session/new");
    server.answer(&new, session_with("ses_open")).await;
    let prompt = server.expect("session/prompt").await;
    assert_eq!(prompt["params"]["sessionId"], "ses_open");

    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("opencode");
    std::fs::write(
        &bin,
        "#!/bin/sh\nprintf '{\"info\":{\"id\":\"%s\"},\"messages\":[]}' \"$4\"\n",
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _home = SavedVar::set("HOME", home.path());
    let _bin = SavedVar::set("CORRA_OPENCODE_BIN", &bin);
    let session = "ses_saved";
    let exported = tokio::time::timeout(
        WAKE_QUIET,
        crate::agents::harness(AgentKind::Opencode).export_session(
            home.path().to_path_buf(),
            session.into(),
            vec![],
        ),
    )
    .await
    .expect("an export waited for another thread's whole turn")
    .unwrap();
    assert_eq!(
        exported,
        [home
            .path()
            .join(".local/share/opencode/corra")
            .join(session)
            .join(format!("{session}.json"))]
    );
    assert_eq!(fakes.spawned(), 1);
    drop(cmd);
    task.await.unwrap();
}

async fn serve_settings_sessions(
    server: &mut Agy,
) -> (
    std::collections::HashMap<String, String>,
    Vec<(String, String, String)>,
    Vec<Value>,
) {
    let mut new_seen = std::collections::HashMap::new();
    let mut configs = vec![];
    let mut prompts = vec![];
    while new_seen.len() < 2 || configs.len() < 2 || prompts.len() < 2 {
        let m = server.next().await;
        match m["method"].as_str() {
            Some("session/new") => {
                let cwd = m["params"]["cwd"].as_str().unwrap().to_string();
                let dirs: Vec<String> = m["params"]["additionalDirectories"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect();
                let servers: Vec<String> = m["params"]["mcpServers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v["name"].as_str().unwrap().to_string())
                    .collect();
                let expected = if cwd.ends_with('a') {
                    (
                        vec!["/tmp/corra-shared-up-a".to_string()],
                        vec!["one".to_string()],
                    )
                } else {
                    (
                        vec!["/tmp/corra-shared-up-b".to_string()],
                        vec!["two".to_string()],
                    )
                };
                assert_eq!((dirs, servers), expected);
                let sid = if cwd.ends_with('a') { "ses_a" } else { "ses_b" };
                new_seen.insert(cwd, sid.to_string());
                server.answer(&m, session_with(sid)).await;
            }
            Some("session/set_config_option") => {
                let sid = m["params"]["sessionId"].as_str().unwrap().to_string();
                let config = m["params"]["configId"].as_str().unwrap().to_string();
                let value = m["params"]["value"].as_str().unwrap().to_string();
                configs.push((sid, config, value));
                server
                    .answer(
                        &m,
                        json!({ "configOptions": [
                            { "id": "model", "name": "Model", "category": "model", "currentValue": "opencode/deepseek-v4.1-flash-free", "options": [
                                { "value": "opencode/big-pickle", "name": "Big Pickle" },
                                { "value": "opencode/deepseek-v4.1-flash-free", "name": "DeepSeek" } ] },
                            { "id": "mode", "name": "Mode", "category": "mode", "currentValue": "plan", "options": [
                                { "value": "build", "name": "Build" }, { "value": "plan", "name": "Plan" } ] }
                        ] }),
                    )
                    .await;
            }
            Some("session/prompt") => prompts.push(m),
            Some(other) => panic!("unexpected {other}: {m}"),
            None => panic!("unexpected response {m}"),
        }
    }
    configs.sort();
    (new_seen, configs, prompts)
}

#[tokio::test]
async fn each_shared_thread_gets_its_own_cwd_mcp_servers_and_session_settings() {
    let project = new_id();
    let (fakes, mut spawns) = SharedFakes::new();
    let (mut rx1, cmd1, task1) = launch_shared(
        &Opencode,
        &fakes,
        vec![json!({ "name": "one", "command": "corra-runner", "args": [], "env": [] })],
        "first",
        |spec| {
            spec.project = Some(project);
            spec.cwd = "/tmp/corra-shared-a".into();
            spec.extra_dirs = vec!["/tmp/corra-shared-up-a".into()];
            spec.settings.model = Some("opencode/deepseek-v4.1-flash-free".into());
        },
    );
    let (mut rx2, cmd2, task2) = launch_shared(
        &Opencode,
        &fakes,
        vec![json!({ "name": "two", "command": "corra-runner", "args": [], "env": [] })],
        "second",
        |spec| {
            spec.project = Some(project);
            spec.cwd = "/tmp/corra-shared-b".into();
            spec.extra_dirs = vec!["/tmp/corra-shared-up-b".into()];
            spec.settings.permission_mode = Some("plan".into());
        },
    );
    let mut server = spawns.recv().await.unwrap();
    init_shared(&mut server).await;
    let (new_seen, configs, prompts) = serve_settings_sessions(&mut server).await;
    assert_eq!(fakes.spawned(), 1);
    assert_eq!(
        new_seen.get("/tmp/corra-shared-a").map(String::as_str),
        Some("ses_a")
    );
    assert_eq!(
        new_seen.get("/tmp/corra-shared-b").map(String::as_str),
        Some("ses_b")
    );
    assert_eq!(
        configs,
        [
            (
                "ses_a".to_string(),
                "model".to_string(),
                "opencode/deepseek-v4.1-flash-free".to_string()
            ),
            ("ses_b".to_string(), "mode".to_string(), "plan".to_string())
        ]
    );
    for p in &prompts {
        let sid = p["params"]["sessionId"].as_str().unwrap();
        let text = p["params"]["prompt"][0]["text"].as_str().unwrap();
        let said = format!("reply {text}");
        server
            .update_for(
                sid,
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": said } }),
            )
            .await;
        server.answer(p, json!({ "stopReason": "end_turn" })).await;
    }
    let out1 = drain(&mut rx1, ended).await;
    let out2 = drain(&mut rx2, ended).await;
    assert!(agent_texts(&out1).contains(&"reply first".to_string()));
    assert!(agent_texts(&out2).contains(&"reply second".to_string()));
    drop(cmd1);
    drop(cmd2);
    task1.await.unwrap();
    task2.await.unwrap();
}

#[tokio::test]
async fn cancelling_or_stopping_one_thread_leaves_another_threads_turn_running() {
    for stop in [false, true] {
        let project = new_id();
        let (fakes, mut spawns) = SharedFakes::new();
        let (mut rx1, cmd1, task1) =
            launch_shared(&Opencode, &fakes, corra_server(), "one", |spec| {
                spec.project = Some(project)
            });
        let (mut rx2, cmd2, task2) =
            launch_shared(&Opencode, &fakes, corra_server(), "two", |spec| {
                spec.project = Some(project);
                spec.cwd = OTHER_FOLDER.into();
            });
        let mut server = spawns.recv().await.unwrap();
        init_shared(&mut server).await;
        let (sid1, sid2, prompts) = two_sessions_ready(&mut server, &mut rx1, &mut rx2).await;
        let p1 = prompts
            .iter()
            .find(|p| p["params"]["sessionId"] == sid1.as_str())
            .unwrap()
            .clone();
        let p2 = prompts
            .iter()
            .find(|p| p["params"]["sessionId"] == sid2.as_str())
            .unwrap()
            .clone();
        if stop {
            cmd1.send(SessionCmd::Stop).unwrap();
        } else {
            cmd1.send(SessionCmd::Interrupt).unwrap();
        }
        let cancel = server.expect("session/cancel").await;
        assert_eq!(cancel["params"]["sessionId"], sid1.as_str());
        if !stop {
            server
                .answer(&p1, json!({ "stopReason": "cancelled" }))
                .await;
        }
        server
            .update_for(
                &sid2,
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "second still running" } }),
            )
            .await;
        server
            .answer(&p2, json!({ "stopReason": "end_turn" }))
            .await;
        let out1 = drain(&mut rx1, ended).await;
        let out2 = drain(&mut rx2, ended).await;
        assert_eq!(fakes.spawned(), 1);
        assert!(events(&out1).iter().any(|e| matches!(
            e,
            Event::TurnCompleted {
                outcome: TurnOutcome::Interrupted,
                ..
            }
        )));
        assert!(events(&out2).iter().any(|e| matches!(
            e,
            Event::TurnCompleted {
                outcome: TurnOutcome::Completed,
                ..
            }
        )));
        assert_eq!(agent_texts(&out2), ["second still running"]);
        drop(cmd1);
        drop(cmd2);
        if stop {
            task1.await.unwrap();
        }
        task2.await.unwrap();
        if stop {
            break;
        }
    }
}

#[tokio::test]
async fn a_dying_shared_process_fails_both_threads_and_each_next_turn_loads_its_session_again() {
    let project = new_id();
    let (fakes, mut spawns) = SharedFakes::new();
    let (mut rx1, _cmd1, task1) =
        launch_shared(&Opencode, &fakes, corra_server(), "first", |spec| {
            spec.project = Some(project)
        });
    let (mut rx2, _cmd2, task2) =
        launch_shared(&Opencode, &fakes, corra_server(), "second", |spec| {
            spec.project = Some(project);
            spec.cwd = OTHER_FOLDER.into();
        });
    let mut server = spawns.recv().await.unwrap();
    init_shared(&mut server).await;
    let (_, _, _prompts) = two_sessions_ready(&mut server, &mut rx1, &mut rx2).await;
    drop(server);
    let out1 = drain(&mut rx1, |o| matches!(o, AgentOut::Exited { .. })).await;
    let out2 = drain(&mut rx2, |o| matches!(o, AgentOut::Exited { .. })).await;
    for out in [&out1, &out2] {
        assert!(events(out).iter().any(|e| matches!(
            e,
            Event::TurnCompleted {
                outcome: TurnOutcome::Failed,
                ..
            }
        )));
        assert!(matches!(
            out.last(),
            Some(AgentOut::Exited { error: Some(_) })
        ));
    }
    task1.await.unwrap();
    task2.await.unwrap();
    assert_eq!(fakes.spawned(), 1);

    let (mut rx3, cmd3, task3) =
        launch_shared(&Opencode, &fakes, corra_server(), "first again", |spec| {
            spec.project = Some(project);
            spec.resume_session = Some("ses_1".into());
        });
    let (mut rx4, cmd4, task4) =
        launch_shared(&Opencode, &fakes, corra_server(), "second again", |spec| {
            spec.project = Some(project);
            spec.cwd = OTHER_FOLDER.into();
            spec.resume_session = Some("ses_2".into());
        });
    let mut fresh = spawns.recv().await.unwrap();
    assert_eq!(fakes.spawned(), 2);
    init_shared(&mut fresh).await;
    let mut loaded = vec![];
    let mut prompts = vec![];
    while loaded.len() < 2 || prompts.len() < 2 {
        let m = fresh.next().await;
        match m["method"].as_str() {
            Some("session/resume") => {
                fresh
                    .send(json!({ "jsonrpc": "2.0", "id": m["id"], "error": { "code": -32603, "message": "resume failed" } }))
                    .await;
            }
            Some("session/load") => {
                loaded.push(m["params"]["sessionId"].as_str().unwrap().to_string());
                fresh.answer(&m, json!({ "configOptions": [] })).await;
            }
            Some("session/prompt") => prompts.push(m),
            Some(other) => panic!("unexpected {other}: {m}"),
            None => panic!("unexpected response {m}"),
        }
    }
    assert_eq!(loaded.len(), 2);
    assert!(loaded.contains(&"ses_1".to_string()));
    assert!(loaded.contains(&"ses_2".to_string()));
    assert_eq!(fakes.spawned(), 2);
    for p in &prompts {
        let sid = p["params"]["sessionId"].as_str().unwrap();
        let text = p["params"]["prompt"][0]["text"].as_str().unwrap();
        let said = format!("fresh {text}");
        fresh
            .update_for(
                sid,
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": said } }),
            )
            .await;
        fresh.answer(p, json!({ "stopReason": "end_turn" })).await;
    }
    let out3 = drain(&mut rx3, ended).await;
    let out4 = drain(&mut rx4, ended).await;
    assert!(agent_texts(&out3).contains(&"fresh first again".to_string()));
    assert!(agent_texts(&out4).contains(&"fresh second again".to_string()));
    drop(cmd3);
    drop(cmd4);
    task3.await.unwrap();
    task4.await.unwrap();
}

#[tokio::test]
async fn threads_in_one_folder_get_a_process_each_so_neither_calls_corra_as_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("app");
    let link = dir.path().join("link");
    std::fs::create_dir(&folder).unwrap();
    std::os::unix::fs::symlink(&folder, &link).unwrap();
    let project = new_id();
    two_processes([(project, &folder), (project, &link)]).await;
}

#[tokio::test]
async fn threads_of_two_projects_get_two_processes() {
    let dir = tempfile::tempdir().unwrap();
    let folders = ["a", "b"].map(|f| dir.path().join(f));
    two_processes([(new_id(), &folders[0]), (new_id(), &folders[1])]).await;
}

async fn two_processes([a, b]: [(ProjectId, &PathBuf); 2]) {
    let (fakes, mut spawns) = SharedFakes::new();
    let (mut rx1, cmd1, task1) =
        launch_shared(&Opencode, &fakes, corra_server(), "project a", |spec| {
            spec.project = Some(a.0);
            spec.cwd = a.1.to_string_lossy().into_owned();
        });
    let (mut rx2, cmd2, task2) =
        launch_shared(&Opencode, &fakes, corra_server(), "project b", |spec| {
            spec.project = Some(b.0);
            spec.cwd = b.1.to_string_lossy().into_owned();
        });
    let mut one = spawns.recv().await.unwrap();
    let mut two = spawns.recv().await.unwrap();
    assert_eq!(fakes.spawned(), 2);
    let said1 = serve_single(&mut one, "ses_a").await;
    let said2 = serve_single(&mut two, "ses_b").await;
    assert_ne!(said1, said2);
    let out1 = drain(&mut rx1, ended).await;
    let out2 = drain(&mut rx2, ended).await;
    let mut got = agent_texts(&out1);
    got.extend(agent_texts(&out2));
    got.sort();
    assert_eq!(got, ["done project a", "done project b"]);
    assert_eq!(fakes.spawned(), 2);
    drop(cmd1);
    drop(cmd2);
    task1.await.unwrap();
    task2.await.unwrap();
}

const DETACHED_SCRIPT: &str = r#"#!/usr/bin/env python3
import sys, json, os
with open(os.environ["CORRA_DETACHED_MARK"], "a") as f:
    f.write("started\n")
for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    if msg.get("method") == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":msg.get("id"),"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"OpenCode","version":"test"}}}), flush=True)
"#;

#[tokio::test]
async fn detached_opencode_runs_in_its_own_process_not_another_projects() {
    let _home_guard = HOME_LOCK.lock().await;
    let project = new_id();
    let (fakes, mut spawns) = SharedFakes::new();
    let (_rx1, _cmd1, task1) = launch_shared(&Opencode, &fakes, corra_server(), "first", |spec| {
        spec.project = Some(project)
    });
    let mut one = spawns.recv().await.unwrap();
    init_shared(&mut one).await;
    let new = one.expect("session/new").await;
    one.answer(&new, session_with("ses_live")).await;
    let _prompt = one.expect("session/prompt").await;
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("opencode");
    std::fs::write(&bin, DETACHED_SCRIPT).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mark = dir.path().join("detached-marker");
    let _home = SavedVar::set("HOME", dir.path());
    let _mark = SavedVar::set("CORRA_DETACHED_MARK", &mark);
    let (ctx, _seen) = crate::agents::acp::found::detached(
        &Opencode,
        dir.path().to_path_buf(),
        Default::default(),
    );
    let mut acp = Acp::detached(&Opencode, &bin, &ctx).await.unwrap();
    let init = acp
        .initialize(json!({ "protocolVersion": 1 }))
        .await
        .unwrap();
    assert_eq!(init["agentInfo"]["version"], "test");
    assert!(
        mark.exists(),
        "the detached operation ran in another project's process"
    );
    acp.kill().await;
    task1.abort();
    assert!(task1.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn loading_a_live_session_does_not_steal_its_notifications() {
    let project = new_id();
    let (fakes, mut spawns) = SharedFakes::new();
    let (mut rx1, cmd1, task1) =
        launch_shared(&Opencode, &fakes, corra_server(), "first", |spec| {
            spec.project = Some(project)
        });
    let mut one = spawns.recv().await.unwrap();
    init_shared(&mut one).await;
    let new = one.expect("session/new").await;
    one.answer(&new, session_with("ses_live")).await;
    let prompt = one.expect("session/prompt").await;

    let (ctx2, _rx2, _cmd2) = session_of(&Opencode, "", |spec| {
        spec.project = Some(project);
        spec.cwd = OTHER_FOLDER.into();
    });
    let mut acp2 = Acp::open_with(&Opencode, &ctx2, false, || unreachable!())
        .await
        .unwrap();
    let loading = tokio::spawn(async move {
        let result = acp2
            .call("session/resume", json!({ "sessionId": "ses_live" }))
            .await;
        (acp2, result)
    });
    let resume = one.expect("session/resume").await;
    assert_eq!(resume["params"]["sessionId"], "ses_live");
    one.answer(&resume, json!({ "configOptions": [] })).await;
    let (mut acp2, loaded) = loading.await.unwrap();
    loaded.unwrap().unwrap();
    acp2.kill().await;

    one.update_for(
        "ses_live",
        json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "still mine" } }),
    )
    .await;
    let seen = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            match rx1.recv().await {
                Some(AgentOut::Delta {
                    delta: Delta::Text { text },
                    ..
                }) if text == "still mine" => return true,
                Some(_) => {}
                None => return false,
            }
        }
    })
    .await
    .expect("the live thread stopped receiving its session's updates");
    assert!(seen);
    one.answer(&prompt, json!({ "stopReason": "end_turn" }))
        .await;
    drain(&mut rx1, ended).await;
    drop(cmd1);
    task1.await.unwrap();
}

fn mid_turn(text: &str) -> SessionCmd {
    SessionCmd::Send {
        id: corra_proto::message_id(None),
        input: vec![InputPart::Text { text: text.into() }],
        settings: None,
        note: None,
    }
}

fn started_with(out: &[AgentOut]) -> Vec<String> {
    out.iter()
        .filter_map(|o| {
            let AgentOut::Event(Event::TurnStarted { input, .. }) = o else {
                return None;
            };
            Some(corra_core::find::typed(input))
        })
        .collect()
}

#[tokio::test]
async fn a_message_opencode_queued_as_its_turn_ended_gets_a_turn_and_isnt_sent_twice() {
    let (mut oc, mut rx, cmd) = launch(&Opencode, vec![], |_| {});
    open_opencode(&mut oc, opencode_session()).await;
    let p = oc.expect("session/prompt").await;
    oc.send(up(json!({"sessionUpdate":"agent_message_chunk","messageId":"msg_1","content":{"type":"text","text":"Done."}}))).await;
    drain(&mut rx, |o| matches!(o, AgentOut::Delta { .. })).await;
    cmd.send(mid_turn("and the docs")).unwrap();
    let steer = oc.next().await;
    assert_eq!(steer["method"], "_session/steering");
    assert_eq!(steer["params"]["prompt"][0]["text"], "and the docs");
    oc.answer(&steer, json!({ "outcome": "injected" })).await;
    oc.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let nudge = oc.next().await;
    assert_eq!(nudge["method"], "session/prompt");
    let block = &nudge["params"]["prompt"][0];
    assert_eq!(block["annotations"]["audience"], json!(["assistant"]));
    assert!(!nudge.to_string().contains("and the docs"));
    oc.send(up(json!({"sessionUpdate":"agent_message_chunk","messageId":"msg_2","content":{"type":"text","text":"Docs too."}}))).await;
    oc.answer(&nudge, json!({ "stopReason": "end_turn" })).await;
    let mut out = drain(&mut rx, ended).await;
    out.extend(drain(&mut rx, ended).await);
    assert_eq!(agent_texts(&out), ["Done.", "Docs too."]);
    assert!(
        !out.iter()
            .any(|o| matches!(o, AgentOut::Event(Event::Unread { .. })))
    );
}

#[tokio::test]
async fn a_message_opencode_was_too_late_to_take_runs_as_the_next_turn() {
    let (mut oc, mut rx, cmd) = launch(&Opencode, vec![], |_| {});
    open_opencode(&mut oc, opencode_session()).await;
    let p = oc.expect("session/prompt").await;
    cmd.send(mid_turn("and the docs")).unwrap();
    let steer = oc.expect("_session/steering").await;
    oc.answer(
        &steer,
        json!({ "outcome": "promptRequired", "reason": "noRunningTurn" }),
    )
    .await;
    oc.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let next = oc.expect("session/prompt").await;
    assert_eq!(next["params"]["prompt"][0]["text"], "and the docs");
    oc.answer(&next, json!({ "stopReason": "end_turn" })).await;
    let mut out = drain(&mut rx, ended).await;
    out.extend(drain(&mut rx, ended).await);
    assert_eq!(started_with(&out), ["fix the build", "and the docs"]);
}

#[tokio::test]
async fn a_command_left_in_the_background_shows_until_its_process_ends() {
    let (mut oc, mut rx, _cmd) = launch(&Opencode, vec![], |_| {});
    open_opencode(&mut oc, opencode_session()).await;
    let p = oc.expect("session/prompt").await;
    let mut shell = std::process::Command::new("sh")
        .args(["-c", "echo up; read end"])
        .env("OPENCODE_SESSION_ID", "ses_root")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut up_line = String::new();
    let stdout = shell.stdout.take().unwrap();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(stdout), &mut up_line).unwrap();
    oc.send(up(json!({"sessionUpdate":"tool_call","toolCallId":"call_sh","name":"shell","title":"shell","kind":"execute","status":"pending","locations":[],"rawInput":{"command":"make"}}))).await;
    oc.send(up(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_sh","status":"completed","locations":[],"content":[{"type":"content","content":{"type":"text","text":"Command moved to the background"}}],"rawOutput":{"metadata":{"status":"running","truncated":false,"shellID":"sh_1","pid":shell.id()}}}))).await;
    oc.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let out = drain(&mut rx, ended).await;
    assert_eq!(
        last_work(&events(&out)),
        Some(vec![("call_sh".to_string(), WorkKind::Command)])
    );
    drop(shell.stdin.take());
    shell.wait().unwrap();
    let over = |o: &AgentOut| matches!(o, AgentOut::Event(Event::Status { work: Some(w), .. }) if w.is_empty());
    drain(&mut rx, over).await;
}

#[tokio::test]
async fn a_quota_error_with_only_a_wait_still_says_when_it_resets() {
    let (mut oc, mut rx, _cmd) = launch(&Opencode, vec![], |_| {});
    open_opencode(&mut oc, opencode_session()).await;
    let p = oc.expect("session/prompt").await;
    let asked = now_ms();
    oc.send(json!({ "jsonrpc": "2.0", "id": p["id"], "error": {"code":-32003,"message":"You exceeded your current quota.","data":{"service":"session","errorName":"provider.quota","status":429,"retryAfterMs":3_600_000}} })).await;
    let out = drain(&mut rx, ended).await;
    let Some(AgentOut::Event(Event::TurnCompleted { resets_at, .. })) = out.last() else {
        panic!()
    };
    assert!(resets_at.is_some_and(|at| at - asked >= 3_600_000));
}
