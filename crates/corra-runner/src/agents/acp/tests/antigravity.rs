use super::*;
use crate::agents::antigravity::Transcript;

#[tokio::test]
async fn steps_show_as_the_todo_list_and_not_as_a_tool() {
    let (mut agy, mut rx, _cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let p = agy.expect("session/prompt").await;
    agy.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "st1", "title": "Run update_steps", "kind": "other", "status": "in_progress",
        "rawInput": { "steps": [{ "title": "Create a.txt", "status": "done" }, { "title": "Create b.txt", "status": "in_progress" }, { "title": "Test", "status": "pending" }] } })).await;
    agy.update(
        json!({ "sessionUpdate": "tool_call_update", "toolCallId": "st1", "status": "completed" }),
    )
    .await;
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let out = drain(&mut rx, ended).await;
    let todos = out
        .iter()
        .rev()
        .find_map(|o| {
            if let AgentOut::Event(Event::ItemCompleted {
                item:
                    Item {
                        body: ItemBody::Todos { todos },
                        ..
                    },
                ..
            }) = o
            {
                Some(
                    todos
                        .iter()
                        .map(|t| (t.content.clone(), t.status.clone()))
                        .collect::<Vec<_>>(),
                )
            } else {
                None
            }
        })
        .expect("no todo list");
    assert_eq!(
        todos,
        [
            ("Create a.txt".to_string(), "completed".to_string()),
            ("Create b.txt".to_string(), "in_progress".to_string()),
            ("Test".to_string(), "pending".to_string())
        ]
    );
    assert!(
        !out.iter().any(|o| matches!(
            o,
            AgentOut::Event(Event::ItemStarted {
                item: Item {
                    body: ItemBody::ToolCall { .. },
                    ..
                },
                ..
            })
        )),
        "the steps showed as a tool call too"
    );
}

#[tokio::test]
async fn a_reply_is_stored_before_its_steps_and_again_whole_when_it_goes_on_after_them() {
    let (mut agy, mut rx, _cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let p = agy.expect("session/prompt").await;
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m1", "content": { "type": "text", "text": "" } })).await;
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m1", "content": { "type": "text", "text": "Let me " } })).await;
    agy.update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Check the tree." } })).await;
    agy.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "ls", "kind": "execute", "status": "in_progress", "rawInput": { "command": "ls" } })).await;
    agy.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "a.txt" } }] })).await;
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m1", "content": { "type": "text", "text": "check it." } })).await;
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let out = drain(&mut rx, ended).await;
    let evs = events(&out);
    let done = completed(&evs);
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
    assert_eq!(texts, ["Let me ", "Let me check it."]);
    let order: Vec<&str> = done
        .iter()
        .filter_map(|i| {
            if matches!(&i.body, ItemBody::Reasoning { .. }) {
                Some("thought")
            } else if matches!(&i.body, ItemBody::ToolCall { .. }) {
                Some("tool")
            } else if matches!(&i.body, ItemBody::AgentMessage { .. }) {
                Some("text")
            } else {
                None
            }
        })
        .collect();
    assert_eq!(order, ["text", "thought", "tool", "text"]);
    assert_eq!(
        done[done.len() - 1].id,
        done.iter()
            .find(|i| matches!(&i.body, ItemBody::AgentMessage { .. }))
            .unwrap()
            .id
    );
    let text_deltas: Vec<(&str, &str)> = out
        .iter()
        .filter_map(|o| {
            if let AgentOut::Delta {
                item,
                delta: Delta::Text { text },
                ..
            } = o
            {
                Some((item.as_str(), text.as_str()))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(text_deltas.len(), 2);
    assert!(text_deltas.iter().all(|(id, _)| *id == text_deltas[0].0));
    assert_eq!(
        text_deltas.iter().map(|(_, t)| *t).collect::<String>(),
        "Let me check it."
    );
    let last = done.last().expect("no completed items");
    assert!(matches!(last.body, ItemBody::AgentMessage { .. }));
}

#[tokio::test]
async fn a_quota_warning_fails_the_turn_with_its_reset_and_the_turn_keeps_its_tokens() {
    let (mut agy, mut rx, _cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let p = agy.expect("session/prompt").await;
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. " } })).await;
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Resets in 4h33m33s.\n" } })).await;
    let asked = now_ms();
    agy.answer(&p, json!({ "stopReason": "end_turn", "usage": { "inputTokens": 600, "outputTokens": 60, "totalTokens": 760, "cachedReadTokens": 100, "cachedWriteTokens": 0, "thoughtTokens": 20 } })).await;
    let out = drain(&mut rx, ended).await;
    let Some(AgentOut::Event(Event::TurnCompleted {
        outcome,
        error,
        resets_at,
        usage,
        ..
    })) = out.last()
    else {
        panic!()
    };
    assert_eq!(*outcome, TurnOutcome::Failed);
    assert!(
        error
            .as_deref()
            .is_some_and(|e| e.starts_with("Individual quota reached")),
        "{error:?}"
    );
    let expected = asked + (4 * 3600 + 33 * 60 + 33) * 1000;
    assert!(
        resets_at.is_some_and(|r| (r - expected).abs() < 5000),
        "{resets_at:?}"
    );
    let usage = usage.clone().expect("no tokens on the turn");
    assert_eq!(
        (
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens
        ),
        (600, 60, 100)
    );
}

#[tokio::test]
async fn only_a_warning_no_model_wrote_fails_the_turn() {
    let (mut agy, mut rx, cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let says = |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
    let spends = json!({ "sessionUpdate": "usage_update", "used": 920, "size": 1_048_576, "_meta": { "antigravity": { "turnUsage": { "inputTokens": 900, "outputTokens": 20, "totalTokens": 920 } } } });
    let p = agy.expect("session/prompt").await;
    agy.update(says("⚠ Mind the gap.")).await;
    agy.update(spends.clone()).await;
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let outcome_of = |out: Vec<AgentOut>| {
        out.into_iter().find_map(|o| {
            if let AgentOut::Event(Event::TurnCompleted { outcome, error, .. }) = o {
                Some((outcome, error))
            } else {
                None
            }
        })
    };
    let fine = outcome_of(drain(&mut rx, ended).await).unwrap();
    assert_eq!(fine, (TurnOutcome::Completed, None));
    cmd.send(SessionCmd::Send {
        id: corra_proto::message_id(None),
        input: vec![InputPart::Text {
            text: "go on".into(),
        }],
        settings: None,
    })
    .unwrap();
    let p = agy.expect("session/prompt").await;
    agy.update(spends.clone()).await;
    agy.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "name": "run_command", "title": "ls", "kind": "execute", "status": "completed", "rawInput": { "CommandLine": "ls" } })).await;
    agy.update(says(
        "\n⚠ agent executor error: generating and executing: Error 503, Message: Try later., Status: UNAVAILABLE, Details: []\n",
    ))
    .await;
    agy.update(spends).await;
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
    let out = drain(&mut rx, |o| {
        matches!(o, AgentOut::Status(ThreadStatus::Error))
    })
    .await;
    assert_eq!(
        outcome_of(out).unwrap(),
        (
            TurnOutcome::Failed,
            Some("Try later. (503 UNAVAILABLE)".into())
        )
    );
}

#[tokio::test]
async fn an_approval_shows_the_warning_of_the_option_it_offers_and_no_other() {
    let warning = json!({ "agy.security.warning": { "severity": "high", "message": "Untrusted files could re-run this action." } });
    for (once, always, shown) in [
        (
            &warning,
            &Value::Null,
            Some("Untrusted files could re-run this action."),
        ),
        (&Value::Null, &warning, None),
    ] {
        let (mut agy, mut rx, _cmd) = start(AgentSettings::default());
        open(&mut agy).await;
        agy.expect("session/prompt").await;
        agy.send(json!({ "jsonrpc": "2.0", "id": 79, "method": "session/request_permission", "params": {
            "sessionId": "s1",
            "toolCall": { "toolCallId": "command-1", "kind": "execute", "title": "Run command" },
            "options": [
                { "optionId": "run-this-time", "name": "Allow", "kind": "allow_once", "_meta": once },
                { "optionId": "remember-this-command", "name": "Allow Always (risky)", "kind": "allow_always", "_meta": always },
                { "optionId": "stop-this-command", "name": "Deny", "kind": "reject_once" }
            ]
        } })).await;
        let out = drain(&mut rx, asked).await;
        let (_, AgentRequest::ToolApproval { reason, .. }) = request_of(&out) else {
            panic!("not an approval")
        };
        assert_eq!(reason.as_deref(), shown);
    }
}

#[tokio::test(start_paused = true)]
async fn a_wake_waits_out_a_long_reply_and_ends_after_its_usage_update() {
    let (mut agy, mut rx, _cmd) = start(AgentSettings::default());
    open(&mut agy).await;
    let p = agy.expect("session/prompt").await;
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "started it" } })).await;
    agy.update(json!({ "sessionUpdate": "usage_update", "used": 9000, "size": 1048576 }))
        .await;
    agy.answer(&p, json!({ "stopReason": "end_turn" })).await;
    drain(&mut rx, ended).await;

    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "The build finished; " } })).await;
    drain(&mut rx, |o| {
        matches!(o, AgentOut::Event(Event::TurnStarted { .. }))
    })
    .await;
    let early = tokio::time::timeout(WAKE_QUIET + Duration::from_millis(200), async {
        while let Some(o) = rx.recv().await {
            if ended(&o) {
                return;
            }
        }
    })
    .await;
    assert!(early.is_err(), "a wake ended mid-reply");
    agy.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "all green." } })).await;
    agy.update(json!({ "sessionUpdate": "usage_update", "used": 9500, "size": 1048576 }))
        .await;
    let mut out = vec![];
    tokio::time::timeout(WAKE_QUIET + Duration::from_secs(1), async {
        while let Some(o) = rx.recv().await {
            let done = ended(&o);
            out.push(o);
            if done {
                return;
            }
        }
    })
    .await
    .expect("the wake didn't end after its usage update");
    assert!(out.iter().any(|o| matches!(o, AgentOut::Event(Event::ItemCompleted { item: Item { body: ItemBody::AgentMessage { text }, .. }, .. }) if text == "The build finished; all green.")));
}

#[tokio::test]
async fn antigravity_subagents_background_commands_and_corra_tools_use_the_shared_model() {
    let (mut agy, mut rx, _cmd) = start(AgentSettings::default());
    let init = agy.expect("initialize").await;
    assert_eq!(init["params"]["clientCapabilities"]["subagents"], json!({}));
    agy.answer(&init, serde_json::from_str(AGY_INIT).unwrap())
        .await;
    let auth = agy.expect("authenticate").await;
    agy.answer(&auth, json!({})).await;
    let new = agy.expect("session/new").await;
    agy.answer(&new, json!({ "sessionId": "s1", "configOptions": [
        { "id": "model", "name": "Model", "category": "model", "currentValue": "gemini-4-neon", "options": [
            { "value": "gemini-4-neon", "name": "Gemini 4 Neon" } ] } ] }))
        .await;
    let p = agy.expect("session/prompt").await;
    agy.update(json!({"sessionUpdate":"tool_call","toolCallId":"call_sub","name":"invoke_subagent","args":{"Prompt":"Run 'ls' and report the file count.","Role":"File Counter","TypeName":"self"},"status":"in_progress","kind":"other","title":"Run invoke_subagent","rawInput":{"Prompt":"Run 'ls' and report the file count.","Role":"File Counter","TypeName":"self"}})).await;
    agy.update(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_sub","name":"invoke_subagent","status":"completed","kind":"other","title":"Run invoke_subagent","rawInput":{"Prompt":"Run 'ls' and report the file count.","Role":"File Counter","TypeName":"self"}})).await;
    agy.update(json!({"sessionUpdate":"tool_call","toolCallId":"call_bg","name":"run_command","args":{"CommandLine":"sleep 25 && echo done","WaitMsBeforeAsync":100,"toolSummary":"Background sleep command"},"status":"in_progress","kind":"execute","title":"sleep 25 && echo done","rawInput":{"CommandLine":"sleep 25 && echo done","WaitMsBeforeAsync":100,"toolSummary":"Background sleep command"}})).await;
    agy.update(json!({"sessionUpdate":"tool_call","toolCallId":"call_mcp","name":"mcp_corra_threads_list","status":"in_progress","kind":"other","title":"Run mcp_corra_threads_list","rawInput":{"project":"demo"}})).await;
    agy.update(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_mcp","status":"completed","rawOutput":"[]"})).await;
    let mut out = drain(&mut rx, |o| {
        matches!(o, AgentOut::Event(Event::Status { work: Some(w), .. }) if w.iter().any(|w| w.id == "call_bg"))
    })
    .await;
    agy.update(json!({"sessionUpdate":"tool_call_update","toolCallId":"call_bg","name":"run_command","status":"completed","kind":"execute","rawOutput":{"output":"done\r\n","exit_code":0},"content":[{"type":"content","content":{"type":"text","text":"Duration: 25s\nCommand exited with code 0.\n\nCommand output:\ndone\r\n"}}]})).await;
    agy.answer(&p, json!({"stopReason":"end_turn","usage":{"inputTokens":19068,"outputTokens":964,"cachedReadTokens":29926,"cachedWriteTokens":0,"thoughtTokens":815,"totalTokens":49958}})).await;
    out.extend(drain(&mut rx, ended).await);
    let evs = events(&out);

    let harness = evs.iter().find_map(|e| {
        if let Event::Session { harness, .. } = e {
            harness.clone()
        } else {
            None
        }
    });
    assert!(harness.is_some_and(|h| h.supports_fork && h.supports_rewind));

    let started = tool_items(&evs, false);
    let sub = started.iter().find(|i| i.id == "call_sub").unwrap();
    let ItemBody::ToolCall { name, subagent, .. } = &sub.body else {
        unreachable!()
    };
    let subagent = subagent.as_deref().unwrap();
    assert_eq!(name, "Agent");
    assert_eq!(subagent.description, "File Counter");
    assert_eq!(subagent.prompt, "Run 'ls' and report the file count.");
    assert!(subagent.background);
    assert!(started.iter().any(|i| i.id == "call_mcp"
        && matches!(&i.body, ItemBody::ToolCall { name, input, .. } if name == "corra.threads_list" && input["project"] == "demo")));

    let works: Vec<Vec<(String, WorkKind)>> = evs
        .iter()
        .filter_map(|e| {
            if let Event::Status { work: Some(w), .. } = e {
                Some(w.iter().map(|w| (w.id.clone(), w.kind)).collect())
            } else {
                None
            }
        })
        .collect();
    assert!(works.contains(&vec![
        ("call_sub".to_string(), WorkKind::Agent),
        ("call_bg".to_string(), WorkKind::Command)
    ]));
    assert_eq!(
        last_work(&evs),
        Some(vec![("call_sub".to_string(), WorkKind::Agent)])
    );

    let usage = evs.iter().find_map(|e| {
        if let Event::TurnCompleted { usage, .. } = e {
            usage.clone()
        } else {
            None
        }
    });
    let usage = usage.unwrap();
    assert_eq!(usage.reasoning_tokens, Some(815));
    assert_eq!(usage.models[0].model, "gemini-4-neon");
    assert_eq!(usage.models[0].input_tokens, 19068);
}

#[tokio::test]
async fn a_watched_subagent_streams_its_steps_under_its_call_and_reports_back() {
    let (ctx, mut rx, _cmd) = session_of(&Antigravity, "", |_| {});
    let mut st = State::new(&ctx, &Antigravity, &[]);
    start_turn(&ctx, &mut st, "t1".into(), vec![]);
    on_update(
        &ctx,
        &mut st,
        &json!({"sessionUpdate":"tool_call","toolCallId":"call_sub","name":"invoke_subagent","status":"completed","kind":"other","rawInput":{"Prompt":"Count files.","Role":"File Counter","TypeName":"self"}}),
    );
    finish_turn(&ctx, &mut st, TurnOutcome::Completed, None);
    let mut log = Transcript::default();
    for line in [
        r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"run_command","args":{"CommandLine":"\"ls\""}}]}"#,
        r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","content":"Created At: 2026-12-07T19:31:52Z\nCompleted At: 2026-12-07T19:31:52Z\nNo output from the command."}"#,
    ] {
        for (item, done) in log.feed("call_sub", line) {
            on_side(
                &ctx,
                &mut st,
                Side::Item {
                    tool: "call_sub".into(),
                    item,
                    done,
                },
            );
        }
    }
    on_side(
        &ctx,
        &mut st,
        Side::Finished {
            tool: "call_sub".into(),
            text: "0 files.".into(),
            failed: false,
        },
    );
    drop(ctx);
    let mut out = vec![];
    while let Ok(o) = rx.try_recv() {
        out.push(o);
    }
    let evs = events(&out);
    let steps: Vec<(&str, &str, &str)> = evs
        .iter()
        .filter_map(|e| {
            if let Event::ItemStarted { turn, item } | Event::ItemCompleted { turn, item } = e
                && item.parent.as_deref() == Some("call_sub")
            {
                Some((turn.as_str(), item.id.as_str(), label(&item.body)))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        steps,
        [
            ("t1", "call_sub:s1:0", "Bash"),
            ("t1", "call_sub:s1:0", "Bash"),
            ("t1", "task:call_sub", "0 files.")
        ]
    );
    assert_eq!(last_work(&evs), Some(vec![]));
}

fn label(body: &ItemBody) -> &str {
    if let ItemBody::ToolCall { name, .. } = body {
        name
    } else if let ItemBody::TaskResult { text, .. } = body {
        text
    } else {
        ""
    }
}
