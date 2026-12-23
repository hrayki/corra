use super::*;
use crate::agents::Wanted;
use crate::agents::acp::found::load_in;

fn said(e: &Event) -> Option<String> {
    if let Event::TurnStarted { input, .. } = e {
        return Some(format!("turn: {}", text_of(input)));
    }
    if let Event::TurnCompleted { usage, .. } = e {
        return Some(format!("end, usage {}", usage.is_some()));
    }
    let Event::ItemCompleted { item, .. } = e else {
        return None;
    };
    if let ItemBody::UserMessage { content } = &item.body {
        return Some(format!("user: {}", text_of(content)));
    }
    if let ItemBody::AgentMessage { text } = &item.body {
        return Some(format!("agent: {text}"));
    }
    if let ItemBody::ToolCall { name, status, .. } = &item.body {
        return Some(format!("tool: {name} {status:?}"));
    }
    None
}

fn text_of(input: &[InputPart]) -> String {
    input
        .iter()
        .filter_map(|p| {
            if let InputPart::Text { text } = p {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test]
async fn a_loaded_session_comes_back_as_turns_that_start_with_the_users_words() {
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    let (our_r, our_w) = tokio::io::split(ours);
    let (their_r, their_w) = tokio::io::split(theirs);
    let mut agy = Agy {
        lines: BufReader::new(their_r).lines(),
        out: their_w,
    };
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_string_lossy().to_string();
    let there = cwd.clone();
    let fake = tokio::spawn(async move {
        let first = agy.expect("session/list").await;
        agy.answer(&first, json!({
            "sessions": [{ "sessionId": "other", "cwd": there, "updatedAt": "2026-12-02T10:00:00Z" }],
            "nextCursor": "page-2"
        }))
        .await;
        let second = agy.expect("session/list").await;
        assert_eq!(second["params"]["cursor"], "page-2");
        agy.answer(&second, json!({
            "sessions": [{ "sessionId": "s1", "cwd": there, "updatedAt": "2026-12-01T10:00:00Z" }]
        }))
        .await;
        let load = agy.expect("session/load").await;
        assert_eq!(load["params"]["sessionId"], "s1");
        assert_eq!(load["params"]["cwd"], there.as_str());
        for u in [
            json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "[corra] Corra pulled.", "annotations": { "audience": ["assistant"] } } }),
            json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "Fix the " } }),
            json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "build" } }),
            json!({ "sessionUpdate": "available_commands_update", "availableCommands": [] }),
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Looking." } }),
            json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "cargo build", "kind": "execute", "status": "in_progress", "rawInput": { "command": "cargo build" } }),
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" }),
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Fixed." } }),
            json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "thanks" } }),
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Any time." } }),
        ] {
            agy.update(u).await;
        }
        agy.answer(&load, json!({})).await;
    });
    let mut acp = Acp::piped(Box::new(our_r), Box::new(our_w));
    let b = load_in(
        &mut acp,
        &Antigravity,
        Wanted {
            session: "s1".into(),
            cwd: None,
            launch: Default::default(),
            tokens: None,
        },
    )
    .await
    .unwrap();
    fake.await.unwrap();
    assert_eq!(
        (b.cwd.as_str(), b.title.as_str(), b.updated_at),
        (cwd.as_str(), "Fix the build", 1_796_119_200_000)
    );
    assert!(b.history.iter().all(|(ts, _)| *ts == b.updated_at));
    let shown: Vec<String> = b.history.iter().filter_map(|(_, e)| said(e)).collect();
    assert_eq!(
        shown,
        [
            "turn: Fix the build",
            "user: Fix the build",
            "agent: Looking.",
            "tool: Bash Completed",
            "agent: Fixed.",
            "end, usage false",
            "turn: thanks",
            "user: thanks",
            "agent: Any time.",
            "end, usage false",
        ]
    );
}
