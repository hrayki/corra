use std::sync::Arc;

use corra_mcp::{AppReply, Auth, Error, app_of, for_agents, for_apps};
use serde_json::{Value, json};

use crate::fake::{Fake, modern, nothing, text};

async fn with_an_app() -> Fake {
    Fake::start(|seen| async move {
        modern(&seen, |method, params| match method {
            "tools/list" => seen.answer(&json!({
                "resultType": "complete",
                "ttlMs": 0,
                "cacheScope": "private",
                "tools": [
                    {
                        "name": "show",
                        "inputSchema": {"type": "object"},
                        "_meta": {"ui": {"resourceUri": "ui://fake/page"}},
                    },
                    {
                        "name": "tick",
                        "inputSchema": {"type": "object"},
                        "_meta": {"ui": {"resourceUri": "ui://fake/page", "visibility": ["app"]}},
                    },
                    {
                        "name": "wipe",
                        "inputSchema": {"type": "object"},
                        "_meta": {"ui": {"visibility": ["model"]}},
                    },
                ],
            })),
            "resources/list" => seen.answer(&json!({
                "resultType": "complete",
                "ttlMs": 0,
                "cacheScope": "private",
                "resources": [{
                    "uri": "ui://fake/page",
                    "name": "page",
                    "mimeType": "text/html;profile=mcp-app",
                    "_meta": {"ui": {"csp": {"connectDomains": ["https://api.example.com"]}}},
                }],
            })),
            "resources/read" => seen.answer(&json!({
                "resultType": "complete",
                "ttlMs": 0,
                "cacheScope": "private",
                "contents": [{
                    "uri": params["uri"],
                    "mimeType": "text/html;profile=mcp-app",
                    "text": "<p>hi</p>",
                }],
            })),
            "tools/call" => seen.answer(&text("ticked")),
            _ => nothing(axum::http::StatusCode::NOT_FOUND),
        })
    })
    .await
}

fn reply(reply: AppReply) -> Value {
    let AppReply::Send(message) = reply else {
        panic!("{reply:?}");
    };
    message
}

#[tokio::test]
async fn a_page_comes_with_the_settings_that_only_the_list_names() {
    let client = with_an_app().await.client(Auth::None);
    let tools = client.tools().await.unwrap().items;
    let seen: Vec<_> = tools
        .iter()
        .map(|tool| (app_of(tool), for_agents(tool), for_apps(tool)))
        .collect();
    let page = Some("ui://fake/page".to_string());
    assert_eq!(
        seen,
        [
            (page.clone(), true, true),
            (page, false, true),
            (None, true, false)
        ]
    );
    let app = client.app("ui://fake/page").await.unwrap();
    assert_eq!(app.html, "<p>hi</p>");
    assert_eq!(
        app.settings.csp.connect_domains,
        ["https://api.example.com"]
    );
    let elsewhere = client.app("https://fake/page").await;
    assert!(matches!(elsewhere, Err(Error::Protocol(_))));
}

#[tokio::test]
async fn a_page_can_use_its_tools_and_nothing_kept_for_agents() {
    let server = with_an_app().await;
    let client = server.client(Auth::None);
    let says = async |message: Value| client.from_app(&message, Arc::new(())).await;
    let call = |name: &str| json!({"jsonrpc": "2.0", "id": "a", "method": "tools/call", "params": {"name": name}});

    let ticked = reply(says(call("tick")).await);
    assert_eq!(ticked["id"], "a");
    assert_eq!(ticked["result"]["content"][0]["text"], "ticked");
    for hidden in ["wipe", "unheard-of"] {
        assert_eq!(reply(says(call(hidden)).await)["error"]["code"], -32602);
    }
    let called = server.seen(|seen| seen.asks() == "tools/call");
    assert_eq!(called.len(), 1);

    let odd = json!({"jsonrpc": "2.0", "id": 1, "method": "sampling/createMessage"});
    assert_eq!(reply(says(odd).await)["error"]["code"], -32601);
    let shown = json!({"jsonrpc": "2.0", "id": 2, "method": "ui/initialize"});
    assert_eq!(says(shown).await, AppReply::ForTheHost);
    let told = json!({"jsonrpc": "2.0", "method": "notifications/message"});
    assert_eq!(says(told).await, AppReply::Nothing);
}
