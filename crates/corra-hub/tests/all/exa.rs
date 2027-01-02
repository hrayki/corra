use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use corra_hub::db::NewMachine;
use corra_hub::hub::{NewProject, hash_token, new_token};
use corra_proto::*;
use serde_json::{Value, json};

async fn mock_exa(headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let key = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if key != "exa-secret-1" {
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
async fn exa_tools_come_with_the_key_answer_and_are_paid_for() {
    let app = Router::new().route("/mcp", post(mock_exa));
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
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
    };
    hub.db().insert_thread(&thread).await.unwrap();

    let tools = async || -> Vec<String> {
        let defs = corra_hub::tools::defs_for_async(&hub, &project).await;
        let actions = defs.into_iter().map(|d| d.action);
        actions.filter(|a| a.starts_with("exa.")).collect()
    };
    let call = |action: &'static str, input: Value| {
        corra_hub::tools::call(&hub, machine.id, thread.id, "turn-1", action, input)
    };
    let search = json!({ "query": "post quantum tls" });
    assert!(tools().await.is_empty());
    assert!(call("exa.web_search_exa", search.clone()).await.is_err());

    hub.secrets()
        .set(corra_hub::keys::EXA, "exa-secret-1")
        .await
        .unwrap();
    assert_eq!(
        tools().await,
        ["exa.web_search_exa", "exa.web_fetch_exa", "exa.agent_run"]
    );
    assert_eq!(
        call("exa.web_search_exa", search).await.unwrap(),
        "results for post quantum tls with exa-secret-1"
    );
    let report = call("exa.agent_run", json!({ "instructions": "compare crates" })).await;
    assert_eq!(
        report.unwrap(),
        "agent report: compare crates\n\nsources: https://example.com"
    );
    let blocked = json!({ "urls": ["https://blocked.test"] });
    let failed = call("exa.web_fetch_exa", blocked).await.unwrap_err();
    assert!(failed.to_string().contains("blocked url"));

    let paid: Vec<(String, f64)> = crate::db_file(dir.path())
        .prepare("SELECT tool, usd FROM exa_calls WHERE thread = ?1 ORDER BY usd")
        .unwrap()
        .query_map([thread.id.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let paid_for = [("web_search_exa", 0.007), ("agent_run", 0.42)];
    assert_eq!(paid, paid_for.map(|(tool, usd)| (tool.to_string(), usd)));

    hub.delete_credential(corra_hub::keys::EXA).await.unwrap();
    assert!(tools().await.is_empty());
}

#[tokio::test]
async fn an_exa_that_stops_answering_holds_up_no_message() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let hangs = Arc::new(AtomicBool::new(false));
    let (asked, mut asks) = tokio::sync::mpsc::unbounded_channel();
    let stuck = hangs.clone();
    let app = Router::new().route(
        "/mcp",
        post(move |headers: HeaderMap, body: Json<Value>| {
            let (stuck, asked) = (stuck.clone(), asked.clone());
            async move {
                asked.send(()).unwrap();
                if stuck.load(Ordering::SeqCst) {
                    std::future::pending::<()>().await;
                }
                mock_exa(headers, body).await
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let exa = corra_hub::exa::Exa::default();
    exa.set_url(url);
    let http = reqwest::Client::new();
    let tools = async || exa.defs(&http, "exa-secret-1".into()).await.len();
    assert_eq!(tools().await, 3);
    asks.recv().await.unwrap();

    hangs.store(true, Ordering::SeqCst);
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(3601)).await;
    tokio::time::resume();
    assert_eq!(tools().await, 3);
    let renewed = tokio::time::timeout(std::time::Duration::from_secs(5), asks.recv()).await;
    assert_eq!(renewed, Ok(Some(())));
    assert_eq!(tools().await, 3);
    assert!(asks.try_recv().is_err());
}

#[tokio::test]
async fn an_exa_that_refused_its_first_list_isnt_asked_again_by_the_next_message() {
    let (asked, mut asks) = tokio::sync::mpsc::unbounded_channel();
    let app = Router::new().route(
        "/mcp",
        post(move || {
            asked.send(()).unwrap();
            async { StatusCode::BAD_GATEWAY }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let exa = corra_hub::exa::Exa::default();
    exa.set_url(url);
    let http = reqwest::Client::new();
    for _ in 0..3 {
        assert!(exa.defs(&http, "exa-secret-1".into()).await.is_empty());
    }
    asks.recv().await.unwrap();
    assert!(asks.try_recv().is_err());
}
