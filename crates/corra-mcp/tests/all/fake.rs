use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use corra_mcp::{Auth, Client, Login, LoginStore, Offers, Options};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub(crate) method: Method,
    pub(crate) uri: Uri,
    pub(crate) headers: HeaderMap,
    pub(crate) body: String,
}

impl Seen {
    pub(crate) fn path(&self) -> &str {
        self.uri.path()
    }

    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    pub(crate) fn origin(&self) -> String {
        format!("http://{}", self.header("host").unwrap())
    }

    pub(crate) fn said(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_default()
    }

    pub(crate) fn asks(&self) -> String {
        self.said()["method"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    pub(crate) fn field(&self, name: &str) -> Option<String> {
        url::form_urlencoded::parse(self.body.as_bytes())
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.into_owned())
    }

    pub(crate) fn answer(&self, result: &Value) -> Response {
        axum::Json(json!({"jsonrpc": "2.0", "id": self.said()["id"], "result": result}))
            .into_response()
    }

    pub(crate) fn refuse(&self, code: i32, message: &str, data: &Value) -> Response {
        let error = json!({"code": code, "message": message, "data": data});
        axum::Json(json!({"jsonrpc": "2.0", "id": self.said()["id"], "error": error}))
            .into_response()
    }
}

#[derive(Clone)]
pub(crate) struct Fake {
    pub(crate) origin: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Fake {
    pub(crate) async fn start<F>(answer: impl Fn(Seen) -> F + Send + Sync + 'static) -> Fake
    where
        F: Future<Output = Response> + Send + 'static,
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (log, answer) = (seen.clone(), Arc::new(answer));
        let hear = move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
            let seen = Seen {
                method,
                uri,
                headers,
                body: String::from_utf8(body.to_vec()).unwrap(),
            };
            log.lock().unwrap().push(seen.clone());
            answer(seen)
        };
        let app = Router::new().fallback(hear);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Fake { origin, seen }
    }

    pub(crate) fn mcp(&self) -> String {
        format!("{}/mcp", self.origin)
    }

    pub(crate) fn seen(&self, which: impl Fn(&Seen) -> bool) -> Vec<Seen> {
        let all = self.seen.lock().unwrap();
        all.iter().filter(|seen| which(seen)).cloned().collect()
    }

    pub(crate) fn client(&self, auth: Auth) -> Client {
        Client::new(asking(self.mcp(), auth)).unwrap()
    }
}

pub(crate) fn asking(url: String, auth: Auth) -> Options {
    Options {
        offers: Offers {
            questions: true,
            apps: true,
        },
        ..Options::new(url, auth)
    }
}

pub(crate) fn events(messages: &[Value]) -> Response {
    let body: String = messages
        .iter()
        .map(|message| format!("event: message\ndata: {message}\n\n"))
        .collect();
    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
}

pub(crate) fn nothing(status: StatusCode) -> Response {
    status.into_response()
}

pub(crate) fn modern(seen: &Seen, rest: impl FnOnce(&str, &Value) -> Response) -> Response {
    if seen.method != Method::POST {
        return nothing(StatusCode::METHOD_NOT_ALLOWED);
    }
    let said = seen.said();
    match seen.asks().as_str() {
        "server/discover" => seen.answer(&json!({
            "resultType": "complete",
            "ttlMs": 0,
            "cacheScope": "private",
            "supportedVersions": ["2026-07-28"],
            "capabilities": {
                "tools": {"listChanged": true},
                "resources": {"subscribe": true, "listChanged": true},
                "prompts": {},
            },
        })),
        method => rest(method, &said["params"]),
    }
}

pub(crate) fn handshake(seen: &Seen, rest: impl FnOnce(&str, &Value) -> Response) -> Response {
    let said = seen.said();
    match (&seen.method, seen.asks().as_str()) {
        (&Method::GET, _) => nothing(StatusCode::METHOD_NOT_ALLOWED),
        (&Method::DELETE, _) => nothing(StatusCode::OK),
        (_, "server/discover") => nothing(StatusCode::BAD_REQUEST),
        (_, "initialize") => seen.answer(&json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "fake", "version": "1"},
        })),
        (_, method) if method.starts_with("notifications/") => nothing(StatusCode::ACCEPTED),
        (_, method) => rest(method, &said["params"]),
    }
}

pub(crate) fn tool(name: &str) -> Value {
    json!({"name": name, "inputSchema": {"type": "object"}})
}

pub(crate) fn tools(names: &[&str]) -> Value {
    let all: Vec<Value> = names.iter().map(|name| tool(name)).collect();
    json!({"resultType": "complete", "ttlMs": 0, "cacheScope": "private", "tools": all})
}

pub(crate) fn text(text: &str) -> Value {
    json!({"resultType": "complete", "content": [{"type": "text", "text": text}]})
}

pub(crate) fn no_arguments() -> Map<String, Value> {
    Map::new()
}

#[derive(Default)]
pub(crate) struct Shelf {
    saved: Mutex<Vec<Login>>,
    full: Mutex<usize>,
}

impl Shelf {
    pub(crate) fn full_for(&self, saves: usize) {
        *self.full.lock().unwrap() = saves;
    }

    pub(crate) fn last(&self) -> Option<Value> {
        let saved = self.saved.lock().unwrap();
        saved
            .last()
            .map(|login| serde_json::to_value(login).unwrap())
    }
}

#[async_trait]
impl LoginStore for Shelf {
    async fn load(&self) -> Result<Option<Login>, String> {
        Ok(self.saved.lock().unwrap().last().cloned())
    }

    async fn save(&self, login: &Login) -> Result<(), String> {
        let mut full = self.full.lock().unwrap();
        if *full > 0 {
            *full -= 1;
            return Err("the disk is full".to_string());
        }
        self.saved.lock().unwrap().push(login.clone());
        Ok(())
    }
}
