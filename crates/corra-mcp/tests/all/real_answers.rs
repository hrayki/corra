use std::sync::Arc;

use axum::http::{Method, StatusCode};
use corra_mcp::{Auth, Protocol};
use serde_json::Value;

use crate::fake::{Fake, no_arguments, nothing};

async fn replay(recorded: Value) -> Fake {
    let recorded = Arc::new(recorded);
    Fake::start(move |seen| {
        let recorded = recorded.clone();
        async move {
            if seen.method != Method::POST {
                return nothing(StatusCode::METHOD_NOT_ALLOWED);
            }
            match recorded.get(seen.asks()) {
                Some(result) => seen.answer(result),
                None if seen.asks().starts_with("notifications/") => nothing(StatusCode::ACCEPTED),
                None => nothing(StatusCode::BAD_REQUEST),
            }
        }
    })
    .await
}

fn lost(before: &Value, after: &Value, place: &str, found: &mut Vec<String>) {
    match (before, after) {
        (Value::Object(before), Value::Object(after)) => {
            for (name, value) in before {
                let place = format!("{place}.{name}");
                match after.get(name) {
                    Some(after) => lost(value, after, &place, found),
                    None => found.push(place),
                }
            }
        }
        (Value::Array(before), Value::Array(after)) if before.len() == after.len() => {
            for (i, (before, after)) in before.iter().zip(after).enumerate() {
                lost(before, after, &format!("{place}[{i}]"), found);
            }
        }
        (before, after) if before == after => {}
        _ => found.push(place.to_string()),
    }
}

#[tokio::test]
async fn nothing_that_public_servers_say_about_their_tools_is_lost() {
    let modern = Protocol::Modern;
    let older = |version: &str| Protocol::Handshake(version.to_string());
    for (name, recorded, protocol) in [
        (
            "context7",
            include_str!("recorded/context7.json"),
            modern.clone(),
        ),
        (
            "deepwiki",
            include_str!("recorded/deepwiki.json"),
            modern.clone(),
        ),
        (
            "microsoft",
            include_str!("recorded/microsoft-learn.json"),
            modern.clone(),
        ),
        (
            "cloudflare",
            include_str!("recorded/cloudflare-docs.json"),
            modern.clone(),
        ),
        (
            "hugging face",
            include_str!("recorded/hugging-face.json"),
            modern.clone(),
        ),
        (
            "everything",
            include_str!("recorded/everything.json"),
            modern,
        ),
        (
            "exa",
            include_str!("recorded/exa.json"),
            older("2025-11-25"),
        ),
        (
            "grep.app",
            include_str!("recorded/grep-app.json"),
            older("2025-06-18"),
        ),
        (
            "aws",
            include_str!("recorded/aws-knowledge.json"),
            older("2025-03-26"),
        ),
    ] {
        let recorded: Value = serde_json::from_str(recorded).unwrap();
        let client = replay(recorded.clone()).await.client(Auth::None);
        assert_eq!(client.server().await.unwrap().protocol, protocol, "{name}");
        let mut found = Vec::new();
        let tools = client.tools().await.unwrap().items;
        let tools = serde_json::to_value(tools).unwrap();
        lost(&recorded["tools/list"]["tools"], &tools, name, &mut found);
        if let Some(said) = recorded.get("tools/call") {
            let answer = client.call_tool("any", no_arguments(), Arc::new(())).await;
            let answer = serde_json::to_value(answer.unwrap()).unwrap();
            lost(said, &answer, name, &mut found);
        }
        assert_eq!(found, Vec::<String>::new());
    }
}
