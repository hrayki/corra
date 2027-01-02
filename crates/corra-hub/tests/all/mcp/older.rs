use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};

#[derive(Clone)]
pub struct Older {
    pub url: String,
    pub tools: Arc<Mutex<Vec<&'static str>>>,
    pub answers: Arc<Mutex<Vec<Value>>>,
    says: Option<broadcast::Sender<Value>>,
    calls: watch::Sender<usize>,
    done: watch::Sender<usize>,
}

impl Older {
    pub async fn open(streams: bool) -> Older {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let older = Older {
            url: format!("http://{}/mcp", listener.local_addr().unwrap()),
            tools: Arc::new(Mutex::new(vec!["wait"])),
            answers: Arc::default(),
            says: streams.then(|| broadcast::Sender::new(16)),
            calls: watch::Sender::new(0),
            done: watch::Sender::new(0),
        };
        let at = older.clone();
        let hear = move |method: Method, body: Bytes| {
            let at = at.clone();
            async move { at.answer(&method, &body).await }
        };
        let app = Router::new().fallback(hear);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        older
    }

    pub async fn asks_during(&self, calls: usize) {
        let says = self.says.as_ref().unwrap();
        self.calls
            .subscribe()
            .wait_for(|n| *n >= calls)
            .await
            .unwrap();
        while says.receiver_count() == 0 {
            tokio::task::yield_now().await;
        }
        let question = json!({
            "jsonrpc": "2.0", "id": "question", "method": "elicitation/create",
            "params": {
                "message": "Whose is this?",
                "requestedSchema": { "type": "object", "properties": {} },
            },
        });
        says.send(question).unwrap();
    }

    pub fn finish(&self, calls: usize) {
        self.done.send_replace(calls);
    }

    async fn answer(&self, method: &Method, body: &[u8]) -> Response {
        if *method == Method::GET {
            let Some(says) = &self.says else {
                return StatusCode::METHOD_NOT_ALLOWED.into_response();
            };
            let said = futures_util::stream::unfold(says.subscribe(), |mut said| async move {
                let message = said.recv().await.ok()?;
                Some((format!("data: {message}\n\n"), said))
            });
            let body = Body::from_stream(said.map(Ok::<_, Infallible>));
            return ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response();
        }
        let said: Value = serde_json::from_slice(body).unwrap_or_default();
        if said["id"] == "question" {
            self.answers.lock().unwrap().push(said);
            return StatusCode::ACCEPTED.into_response();
        }
        let result = match said["method"].as_str() {
            Some("initialize") => json!({
                "protocolVersion": "2025-11-25",
                "capabilities": { "tools": { "listChanged": true } },
                "serverInfo": { "name": "older", "version": "1" },
            }),
            Some("tools/list") => {
                let names = self.tools.lock().unwrap().clone();
                let tools = names
                    .iter()
                    .map(|n| json!({ "name": n, "inputSchema": { "type": "object" } }));
                json!({ "tools": tools.collect::<Vec<_>>() })
            }
            Some("tools/call") => {
                self.calls.send_modify(|n| *n += 1);
                let mine = *self.calls.borrow();
                let mut done = self.done.subscribe();
                done.wait_for(|done| *done >= mine).await.unwrap();
                json!({ "content": [{ "type": "text", "text": "waited" }] })
            }
            Some("server/discover") => return StatusCode::BAD_REQUEST.into_response(),
            _ => return StatusCode::ACCEPTED.into_response(),
        };
        let answer = axum::Json(json!({ "jsonrpc": "2.0", "id": said["id"], "result": result }));
        ([("mcp-session-id", "the-session")], answer).into_response()
    }
}
