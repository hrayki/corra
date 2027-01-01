use std::collections::HashMap;

use super::*;
use crate::agents::grok::Grok;
use crate::agents::opencode::Opencode;

fn recorded(name: &str) -> Vec<Value> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/replays")
        .join(format!("{name}.ndjson"));
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

async fn replay(agent: &'static dyn AcpAgent, name: &str) -> Vec<AgentOut> {
    let entries = recorded(name);
    let settings: AgentSettings =
        serde_json::from_value(entries[0]["settings"].clone()).unwrap_or_default();
    let (mut fake, mut rx, cmd) = launch(agent, corra_server(), |spec| {
        spec.settings = settings;
        if let Some(cwd) = entries[0]["cwd"].as_str() {
            spec.cwd = cwd.into();
            spec.agent_env = serde_json::from_value(entries[0]["env"].clone()).unwrap();
        }
    });
    let mut ids: HashMap<u64, Value> = HashMap::new();
    let mut out = vec![];
    for e in &entries[1..] {
        match e["from"].as_str().unwrap() {
            "runner" => {
                let got = fake.next().await;
                assert_eq!(got["method"], e["msg"]["method"], "{name}: {got}");
                if let (Some(was), false) = (e["msg"]["id"].as_u64(), got["method"].is_null()) {
                    ids.insert(was, got["id"].clone());
                }
            }
            "agent" => {
                let mut msg = e["msg"].clone();
                if msg.get("method").is_none()
                    && let Some(id) = msg["id"].as_u64().and_then(|id| ids.get(&id))
                {
                    msg["id"] = id.clone();
                }
                fake.send(msg).await;
            }
            _ => {
                let mut body = e["cmd"].clone();
                if let Some(answer) = body.get_mut("respond") {
                    out.extend(drain(&mut rx, asked).await);
                    answer["request"] = json!(request_of(&out).0);
                }
                cmd.send(serde_json::from_value(body).unwrap()).unwrap();
            }
        }
    }
    drop(fake);
    while let Some(o) = rx.recv().await {
        out.push(o);
    }
    out
}

fn corra_server() -> Vec<Value> {
    vec![json!({ "name": "corra", "command": "corra-runner", "args": [], "env": [] })]
}

fn finished(out: &[AgentOut]) -> Vec<(String, Value, Option<String>, ToolStatus)> {
    tool_items(&events(out), true)
        .into_iter()
        .filter_map(|i| {
            let ItemBody::ToolCall {
                name,
                input,
                status,
                ..
            } = &i.body
            else {
                return None;
            };
            Some((name.clone(), input.clone(), i.parent.clone(), *status))
        })
        .collect()
}

fn names(out: &[AgentOut]) -> Vec<String> {
    finished(out).into_iter().map(|t| t.0).collect()
}

fn said(out: &[AgentOut]) -> Vec<String> {
    events(out)
        .iter()
        .filter_map(|e| {
            let Event::ItemCompleted { item, .. } = e else {
                return None;
            };
            let ItemBody::AgentMessage { text } = &item.body else {
                return None;
            };
            Some(text.clone())
        })
        .collect()
}

fn asked_and_diffs(out: &[AgentOut]) -> (Vec<Question>, Vec<String>) {
    let asked = events(out)
        .iter()
        .filter_map(|e| {
            let Event::Request { request, .. } = e else {
                return None;
            };
            let AgentRequest::Question { questions } = request else {
                return None;
            };
            Some(questions.clone())
        })
        .flatten()
        .collect();
    let diffs = finished(out)
        .iter()
        .filter_map(|t| t.1["changes"][0]["diff"].as_str().map(String::from))
        .collect();
    (asked, diffs)
}

#[tokio::test]
async fn opencode_2_scripts_edits_questions_steers_and_compacts() {
    let out = replay(&Opencode, "opencode").await;
    assert_eq!(
        names(&out),
        [
            "Script",
            "corra.threads_list",
            "Bash",
            "Read",
            "Edit",
            "AskUserQuestion",
            "Bash"
        ]
    );
    let tools = finished(&out);
    assert_eq!(tools[1].1, json!({ "project": "demo" }));
    assert!(tools[1].2.is_none() && tools[2].2.is_some());
    let (asked, diffs) = asked_and_diffs(&out);
    assert_eq!(asked[0].question, "Which database should the app use?");
    assert!(!asked[0].options_only);
    assert_eq!(
        diffs,
        [
            "@@ -1,3 +1,3 @@\n # app\n \n-A demo app for the dev hub. The UI is in `web/src/ui/`, the server in `src/main.rs`.\n+The demo app for the dev hub. The UI is in `web/src/ui/`, the server in `src/main.rs`.\n"
        ]
    );
    assert_eq!(said(&out), ["I read what you sent mid-turn."]);
    let evs = events(&out);
    assert!(!evs.iter().any(|e| matches!(e, Event::Unread { .. })));
    let compacted = completed(&evs).into_iter().find_map(|i| {
        let ItemBody::Compaction {
            trigger,
            pre_tokens,
            error,
            ..
        } = &i.body
        else {
            return None;
        };
        Some((trigger.clone(), *pre_tokens, error.clone()))
    });
    assert_eq!(compacted, Some((Some("manual".into()), Some(1020), None)));
}

#[tokio::test]
async fn opencode_1_names_corras_tools_shows_diffs_and_steers_by_a_second_prompt() {
    let out = replay(&Opencode, "opencode_1").await;
    assert_eq!(names(&out), ["corra.threads_list", "Read", "Edit", "Bash"]);
    assert_eq!(
        asked_and_diffs(&out).1,
        ["@@ -1,1 +1,1 @@\n-// filler line 25\n+// line 25, v1\n"]
    );
    assert_eq!(said(&out), ["I read what you sent mid-turn."]);
}

#[tokio::test]
async fn antigravity_asks_to_use_corras_tool_by_name_edits_twice_and_asks_a_question() {
    let out = replay(&Antigravity, "antigravity").await;
    let approved = events(&out).iter().find_map(|e| {
        let Event::Request { request, .. } = e else {
            return None;
        };
        let AgentRequest::ToolApproval { tool, input, .. } = request else {
            return None;
        };
        Some((tool.clone(), input.clone()))
    });
    assert_eq!(
        approved,
        Some(("corra.threads_list".into(), json!({ "project": "demo" })))
    );
    assert_eq!(
        names(&out),
        ["corra.threads_list", "Edit", "AskUserQuestion"]
    );
    let (asked, diffs) = asked_and_diffs(&out);
    assert_eq!(asked[0].options.len(), 2);
    assert_eq!(diffs[0].matches("@@ -").count(), 2);
    assert!(diffs[0].contains("-// filler line 12\n+// line 12, edited\n"));
    assert_eq!(said(&out), ["Going with that."]);
}

#[tokio::test]
async fn grok_build_edits_asks_compacts_and_leaves_a_command_and_a_subagent_behind() {
    let out = replay(&Grok, "grok").await;
    assert_eq!(
        names(&out),
        [
            "Write",
            "Edit",
            "Read",
            "Bash",
            "AskUserQuestion",
            "Bash",
            "Agent",
            "Bash"
        ]
    );
    let (asked, diffs) = asked_and_diffs(&out);
    assert_eq!(asked[0].question, "Which colour?");
    assert_eq!(diffs, ["one", "@@ -1,1 +1,1 @@\n-one\n+two\n"]);
    let evs = events(&out);
    let approvals: Vec<&str> = evs
        .iter()
        .filter_map(|e| {
            let Event::Request { request, .. } = e else {
                return None;
            };
            let AgentRequest::ToolApproval { tool, .. } = request else {
                return None;
            };
            Some(tool.as_str())
        })
        .collect();
    assert_eq!(approvals, ["Bash", "Agent"]);
    let tools = finished(&out);
    assert_eq!(tools[7].2, Some(tools_id(&evs, "Agent")));
    let compactions: Vec<_> = completed(&evs)
        .into_iter()
        .filter_map(|i| {
            let ItemBody::Compaction { trigger, error, .. } = &i.body else {
                return None;
            };
            Some((i.id.clone(), trigger.clone(), error.clone()))
        })
        .collect();
    assert!(!compactions.is_empty());
    assert!(
        compactions
            .iter()
            .all(|c| c.0 == compactions[0].0 && c.1.as_deref() == Some("manual") && c.2.is_none())
    );
    let spent: Vec<u64> = evs
        .iter()
        .filter_map(|e| {
            let Event::TurnCompleted { usage, .. } = e else {
                return None;
            };
            usage.as_ref().map(|u| u.input_tokens)
        })
        .collect();
    assert_eq!(spent[0], 5400);
    let result = completed(&evs).into_iter().find_map(|i| {
        let ItemBody::TaskResult { status, text, .. } = &i.body else {
            return None;
        };
        Some((status.clone(), text.clone()))
    });
    assert_eq!(result, Some(("completed".into(), "Kid looked.".into())));
}

#[tokio::test]
async fn a_plan_you_approve_in_grok_build_goes_on_with_edits_allowed() {
    let out = replay(&Grok, "grok_plan").await;
    let evs = events(&out);
    let requests: Vec<&AgentRequest> = evs
        .iter()
        .filter_map(|e| {
            let Event::Request { request, .. } = e else {
                return None;
            };
            Some(request)
        })
        .collect();
    assert_eq!(requests.len(), 1);
    let AgentRequest::PlanApproval { plan } = requests[0] else {
        panic!("{requests:?}");
    };
    assert_eq!(plan, "# Hats\n\n1. Wear one.");
    assert_eq!(names(&out), ["ExitPlanMode", "Write"]);
    let modes: Vec<&str> = evs
        .iter()
        .filter_map(|e| {
            let Event::SettingsChanged { settings } = e else {
                return None;
            };
            settings.permission_mode.as_deref()
        })
        .collect();
    assert_eq!(modes, ["acceptEdits"]);
    assert_eq!(said(&out).last().map(String::as_str), Some("Built."));
}

#[tokio::test]
async fn grok_says_what_it_does_before_each_step_and_nothing_is_told_twice() {
    let out = replay(&Grok, "grok_steps").await;
    let evs = events(&out);
    let order: Vec<&str> = completed(&evs)
        .into_iter()
        .filter(|i| i.parent.is_none())
        .filter_map(|i| match &i.body {
            ItemBody::AgentMessage { text } => text.split(' ').next(),
            ItemBody::ToolCall { name, .. } => Some(name),
            _ => None,
        })
        .collect();
    assert_eq!(
        order,
        [
            "I'll", "Read", "Next", "Bash", "I'll", "Agent", "I'll", "Write", "Read"
        ]
    );
    for (i, e) in evs.iter().enumerate() {
        let again = match e {
            Event::Session { .. } => evs[..i]
                .iter()
                .rfind(|b| matches!(b, Event::Session { .. })),
            Event::ItemStarted { item, .. } => evs[..i]
                .iter()
                .rfind(|b| matches!(b, Event::ItemStarted { item: was, .. } if was.id == item.id)),
            _ => None,
        };
        assert_ne!(again, Some(e));
    }
}

fn tools_id(evs: &[&Event], name: &str) -> String {
    completed(evs)
        .into_iter()
        .find(|i| matches!(&i.body, ItemBody::ToolCall { name: n, .. } if n == name))
        .map(|i| i.id.clone())
        .unwrap()
}
