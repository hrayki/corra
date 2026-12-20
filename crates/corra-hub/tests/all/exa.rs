use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use corra_hub::db::NewMachine;
use corra_hub::hub::{NewProject, hash_token, new_token};
use corra_proto::*;
use serde_json::{Value, json};

#[derive(Clone, Default)]
struct MockState {
    list_calls: Arc<AtomicUsize>,
    call_calls: Arc<AtomicUsize>,
}

async fn mock_exa(
    State(st): State<MockState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let key = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if key != "exa-secret-1" && key != "exa-secret-2" {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "jsonrpc": "2.0",
                "error": { "code": -32000, "message": "Authentication required." },
                "id": null
            })),
        )
            .into_response();
    }
    let id = body["id"].clone();
    match body["method"].as_str().unwrap_or("") {
        "tools/list" => {
            st.list_calls.fetch_add(1, Ordering::SeqCst);
            let payload = json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [
                        {
                            "name": "web_search_exa",
                            "description": "Search the web via Exa",
                            "inputSchema": {
                                "type": "object",
                                "properties": { "query": { "type": "string" } },
                                "required": ["query"]
                            }
                        },
                        {
                            "name": "web_fetch_exa",
                            "description": "Fetch web pages via Exa",
                            "inputSchema": {
                                "type": "object",
                                "properties": { "urls": { "type": "array", "items": { "type": "string" } } },
                                "required": ["urls"]
                            }
                        },
                        {
                            "name": "web_search_advanced_exa",
                            "description": "Advanced Exa web search",
                            "inputSchema": {
                                "$schema": "http://json-schema.org/draft-07/schema#",
                                "type": "object",
                                "properties": {
                                    "query": { "type": "string" },
                                    "highlightsPerUrl": { "type": "number", "description": "Deprecated and ignored. Use highlightsMaxCharacters instead." }
                                },
                                "required": ["query"]
                            }
                        },
                        {
                            "name": "agent_run",
                            "description": "Run an Exa research agent",
                            "inputSchema": {
                                "type": "object",
                                "properties": { "instructions": { "type": "string" } },
                                "required": ["instructions"]
                            }
                        }
                    ]
                }
            });
            let sse = format!(
                "event: message\ndata: {}\n\nevent: message\ndata: {}\n\n",
                json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": { "progress": 1 } }),
                payload
            );
            Response::builder()
                .status(StatusCode::OK)
                .header(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/event-stream"),
                )
                .body(axum::body::Body::from(sse))
                .unwrap()
        }
        "tools/call" => {
            st.call_calls.fetch_add(1, Ordering::SeqCst);
            let name = body["params"]["name"].as_str().unwrap_or("");
            let args = &body["params"]["arguments"];
            match name {
                "web_search_exa" => {
                    let q = args["query"].as_str().unwrap_or("");
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": format!("results for {q} with {key}") }]
                        }
                    }))
                    .into_response()
                }
                "agent_run" => {
                    let instr = args["instructions"].as_str().unwrap_or("");
                    let progress = json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/progress",
                        "params": { "progress": 50, "total": 100 }
                    });
                    let done = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [
                                { "type": "text", "text": format!("agent report: {instr}") },
                                { "type": "text", "text": "sources: https://example.com" }
                            ],
                            "structuredContent": {
                                "costDollars": { "total": 0.42 }
                            }
                        }
                    });
                    let sse = format!(
                        "event: message\ndata: {progress}\n\nevent: message\ndata: {done}\n\n"
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("text/event-stream"),
                        )
                        .body(axum::body::Body::from(sse))
                        .unwrap()
                }
                "web_fetch_exa" => Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "isError": true,
                        "content": [{ "type": "text", "text": "blocked url" }]
                    }
                }))
                .into_response(),
                other => Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("no tool {other}") }
                }))
                .into_response(),
            }
        }
        other => Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("no method {other}") }
        }))
        .into_response(),
    }
}

#[tokio::test]
async fn exa_mcp_exposes_all_tools_caches_list_and_routes_calls() {
    let mock_state = MockState::default();
    let app = Router::new()
        .route("/mcp", post(mock_exa))
        .with_state(mock_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    hub.set_exa_url(format!("http://{addr}/mcp"));

    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: "existing".into(),
            project: None,
            size: "existing".into(),
            disk_gb: None,
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    let project = hub
        .create_project(NewProject {
            name: "demo".into(),
            provider: Some("existing".into()),
            machine: Some(machine.id),
            ..Default::default()
        })
        .await
        .unwrap();
    let thread = Thread {
        id: new_id(),
        project: project.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(machine.id),
        session_id: None,
        cwd: "/work".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 0,
        updated_at: 0,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&thread).await.unwrap();

    let defs_without_key = corra_hub::tools::defs_for_async(&hub, &project).await;
    assert!(
        !defs_without_key
            .iter()
            .any(|d| d.action.starts_with("exa."))
    );
    assert_eq!(mock_state.list_calls.load(Ordering::SeqCst), 0);

    let err_no_key = corra_hub::tools::call(
        &hub,
        machine.id,
        thread.id,
        "turn-1",
        "exa.web_search_exa",
        json!({ "query": "rust" }),
    )
    .await
    .unwrap_err();
    assert!(err_no_key.to_string().contains("exa.api_key"));

    hub.secrets()
        .set(corra_hub::keys::EXA, "exa-secret-1")
        .await
        .unwrap();

    let defs = corra_hub::tools::defs_for_async(&hub, &project).await;
    let exa_actions: Vec<String> = defs
        .iter()
        .filter(|d| d.action.starts_with("exa."))
        .map(|d| d.action.clone())
        .collect();
    assert_eq!(
        exa_actions,
        vec![
            "exa.web_search_exa",
            "exa.web_fetch_exa",
            "exa.web_search_advanced_exa",
            "exa.agent_run",
        ]
    );
    let search_def = defs
        .iter()
        .find(|d| d.action == "exa.web_search_exa")
        .unwrap();
    assert_eq!(search_def.mcp_name(), "exa_web_search_exa");
    assert_eq!(search_def.description, "Search the web via Exa");
    assert_eq!(search_def.input_schema["required"], json!(["query"]));
    let advanced = defs
        .iter()
        .find(|d| d.action == "exa.web_search_advanced_exa")
        .unwrap();
    assert_eq!(
        advanced.input_schema,
        json!({ "type": "object", "properties": { "query": { "type": "string" } }, "required": ["query"] })
    );
    assert_eq!(mock_state.list_calls.load(Ordering::SeqCst), 1);

    let _cached = corra_hub::tools::defs_for_async(&hub, &project).await;
    assert_eq!(mock_state.list_calls.load(Ordering::SeqCst), 1);

    let search_out = corra_hub::tools::call(
        &hub,
        machine.id,
        thread.id,
        "turn-1",
        "exa.web_search_exa",
        json!({ "query": "post quantum tls" }),
    )
    .await
    .unwrap();
    assert_eq!(
        search_out,
        Value::String("results for post quantum tls with exa-secret-1".into())
    );
    {
        let c = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
        let (calls, usd): (i64, f64) = c
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(usd), 0) FROM exa_calls WHERE thread = ?1 AND project = ?2 AND tool = 'web_search_exa'",
                rusqlite::params![thread.id.to_string(), project.id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((calls, usd), (1, 0.007));
    }

    let agent_out = corra_hub::tools::call(
        &hub,
        machine.id,
        thread.id,
        "turn-1",
        "exa.agent_run",
        json!({ "instructions": "compare crates" }),
    )
    .await
    .unwrap();
    assert_eq!(
        agent_out,
        Value::String("agent report: compare crates\n\nsources: https://example.com".into())
    );
    {
        let c = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
        let (calls, usd): (i64, f64) = c
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(usd), 0) FROM exa_calls WHERE thread = ?1 AND project = ?2 AND tool = 'agent_run'",
                rusqlite::params![thread.id.to_string(), project.id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((calls, usd), (1, 0.42));
    }

    let tool_err = corra_hub::tools::call(
        &hub,
        machine.id,
        thread.id,
        "turn-1",
        "exa.web_fetch_exa",
        json!({ "urls": ["https://blocked.test"] }),
    )
    .await
    .unwrap_err();
    assert!(tool_err.to_string().contains("blocked url"));
    {
        let c = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
        let total: i64 = c
            .query_row("SELECT COUNT(*) FROM exa_calls", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, 2);
    }

    let bad_name = corra_hub::tools::call(
        &hub,
        machine.id,
        thread.id,
        "turn-1",
        "exa.bad/tool",
        json!({}),
    )
    .await
    .unwrap_err();
    assert!(bad_name.to_string().contains("unknown Exa tool"));

    hub.secrets()
        .set(corra_hub::keys::EXA, "exa-secret-2")
        .await
        .unwrap();
    let _refetched = corra_hub::tools::defs_for_async(&hub, &project).await;
    assert_eq!(mock_state.list_calls.load(Ordering::SeqCst), 2);

    hub.delete_credential(corra_hub::keys::EXA).await.unwrap();
    let defs_after_delete = corra_hub::tools::defs_for_async(&hub, &project).await;
    assert!(
        !defs_after_delete
            .iter()
            .any(|d| d.action.starts_with("exa."))
    );
}
