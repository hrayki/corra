use std::sync::{Arc, Mutex, MutexGuard};

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

#[derive(Default)]
pub struct State {
    pub token: Option<String>,
    pub sign_in: bool,
    pub lifetime: u64,
    pub made: usize,
    pub refresh: String,
    pub renewed: Vec<String>,
    pub registered: usize,
    pub done: bool,
    pub heard: Vec<(String, String, Value)>,
    pub names: Vec<&'static str>,
    pub query: Option<String>,
    pub lacks: Option<&'static str>,
    pub fresh_ms: u64,
}

#[derive(Clone)]
pub struct Desk {
    pub origin: String,
    state: Arc<Mutex<State>>,
}

impl Desk {
    pub async fn open() -> Desk {
        Desk::with(State::default()).await
    }

    pub async fn with_token(token: &str) -> Desk {
        let token = Some(token.to_string());
        Desk::with(State {
            token,
            ..State::default()
        })
        .await
    }

    pub async fn with_sign_in(lifetime: u64) -> Desk {
        Desk::with(State {
            token: Some("nobody has it yet".into()),
            sign_in: true,
            lifetime,
            ..State::default()
        })
        .await
    }

    async fn with(state: State) -> Desk {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let desk = Desk {
            origin: format!("http://{}", listener.local_addr().unwrap()),
            state: Arc::new(Mutex::new(State {
                names: vec!["greet", "wipe", "turn", "slow"],
                ..state
            })),
        };
        let at = desk.clone();
        let hear = move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
            let answer = at.answer(&method, &uri, &headers, &body);
            async move { answer }
        };
        let app = Router::new().fallback(hear);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        desk
    }

    pub fn url(&self) -> String {
        format!("{}/mcp", self.origin)
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub fn calls(&self, method: &str) -> Vec<Value> {
        let state = self.state();
        let of_it = state.heard.iter().filter(|(m, _, _)| m == method);
        of_it.map(|(_, _, params)| params.clone()).collect()
    }

    fn pair(&self) -> Response {
        let mut state = self.state();
        state.made += 1;
        let (access, refresh) = (
            format!("access-key-{}", state.made),
            format!("refresh-key-{}", state.made),
        );
        state.token = Some(access.clone());
        state.refresh = refresh.clone();
        axum::Json(json!({
            "access_token": access,
            "refresh_token": refresh,
            "token_type": "Bearer",
            "expires_in": state.lifetime,
        }))
        .into_response()
    }

    fn answer(&self, method: &Method, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Response {
        let origin = &self.origin;
        let field = |name: &str| {
            url::form_urlencoded::parse(body)
                .find(|(field, _)| field == name)
                .map(|(_, value)| value.into_owned())
                .unwrap_or_default()
        };
        let query = self.state().query.clone();
        if query.is_some() && uri.path() == "/mcp" && uri.query() != query.as_deref() {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        match uri.path() {
            "/mcp" => self.inside(method, headers, body),
            "/authorize" if self.state().sign_in || self.state().token.is_none() => {
                StatusCode::BAD_REQUEST.into_response()
            }
            _ if !self.state().sign_in => StatusCode::NOT_FOUND.into_response(),
            "/.well-known/oauth-protected-resource/mcp" => axum::Json(json!({
                "resource": format!("{origin}/mcp"),
                "authorization_servers": [origin],
            }))
            .into_response(),
            "/.well-known/oauth-authorization-server" => axum::Json(json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/authorize"),
                "token_endpoint": format!("{origin}/token"),
                "registration_endpoint": format!("{origin}/register"),
                "code_challenge_methods_supported": ["S256"],
            }))
            .into_response(),
            "/register" => {
                self.state().registered += 1;
                let client = json!({ "client_id": "registered" });
                (StatusCode::CREATED, axum::Json(client)).into_response()
            }
            "/token" if field("grant_type") == "authorization_code" => self.pair(),
            "/token" => {
                let used = field("refresh_token");
                let good = {
                    let mut state = self.state();
                    state.renewed.push(used.clone());
                    state.lifetime = 3600;
                    state.refresh == used
                };
                if good {
                    return self.pair();
                }
                self.end_sign_in();
                let error = json!({ "error": "invalid_grant" });
                (StatusCode::BAD_REQUEST, axum::Json(error)).into_response()
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }

    pub fn end_sign_in(&self) {
        let mut state = self.state();
        state.token = Some("nobody has it any more".into());
        state.refresh = "nobody has it any more".into();
    }

    fn inside(&self, method: &Method, headers: &HeaderMap, body: &[u8]) -> Response {
        if *method != Method::POST {
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        let key = headers.get(header::AUTHORIZATION);
        let key = key.and_then(|k| k.to_str().ok()).unwrap_or_default();
        let said: Value = serde_json::from_slice(body).unwrap();
        let asks = said["method"].as_str().unwrap_or_default().to_string();
        let params = said["params"].clone();
        let (wanted, done, names, lacks, fresh_ms) = {
            let mut state = self.state();
            state
                .heard
                .push((asks.clone(), key.to_string(), params.clone()));
            (
                state.token.clone(),
                state.done,
                state.names.clone(),
                state.lacks,
                state.fresh_ms,
            )
        };
        if wanted.is_some_and(|token| key != format!("Bearer {token}")) {
            let place = format!("{}/.well-known/oauth-protected-resource/mcp", self.origin);
            let named = format!("Bearer resource_metadata=\"{place}\"");
            return (
                StatusCode::UNAUTHORIZED,
                [(header::WWW_AUTHENTICATE, named)],
            )
                .into_response();
        }
        if lacks.is_some() && (params["name"] == "deep" || asks == "resources/list") {
            let named = format!(
                "Bearer error=\"insufficient_scope\", scope=\"{}\"",
                lacks.unwrap_or_default()
            );
            return (StatusCode::FORBIDDEN, [(header::WWW_AUTHENTICATE, named)]).into_response();
        }
        let result = match asks.as_str() {
            "server/discover" => json!({
                "resultType": "complete", "ttlMs": 0, "cacheScope": "private",
                "supportedVersions": ["2026-07-28"],
                "capabilities": if lacks.is_some() {
                    json!({ "tools": {}, "resources": {} })
                } else {
                    json!({ "tools": {} })
                },
            }),
            "tools/list" => json!({
                "resultType": "complete", "ttlMs": fresh_ms, "cacheScope": "private",
                "tools": names.iter().map(|n| tool(n)).collect::<Vec<_>>(),
            }),
            "resources/templates/list" => json!({
                "resultType": "complete", "ttlMs": 0, "cacheScope": "private",
                "resourceTemplates": [],
            }),
            "resources/list" => json!({
                "resultType": "complete", "ttlMs": 0, "cacheScope": "private", "resources": [],
            }),
            "tools/call" => called(&params, key),
            "tasks/get" if done => {
                task("complete", "completed", json!({ "result": text("built") }))
            }
            "tasks/get" => task("complete", "working", json!({})),
            _ => json!({ "resultType": "complete" }),
        };
        axum::Json(json!({ "jsonrpc": "2.0", "id": said["id"], "result": result })).into_response()
    }
}

fn tool(name: &str) -> Value {
    let (reads, seen_by) = match name {
        "greet" => (true, json!(["model", "app"])),
        "turn" => (false, json!(["app"])),
        _ => (false, json!(["model"])),
    };
    json!({
        "name": name,
        "description": format!("Does {name}. And more."),
        "inputSchema": { "type": "object" },
        "annotations": { "readOnlyHint": reads },
        "_meta": { "ui": { "visibility": seen_by } },
    })
}

fn called(params: &Value, key: &str) -> Value {
    match params["name"].as_str() {
        Some("wipe") if params.get("inputResponses").is_none() => json!({
            "resultType": "input_required",
            "inputRequests": { "sure": {
                "method": "elicitation/create",
                "params": {
                    "message": "Sure?",
                    "requestedSchema": { "type": "object", "properties": {} },
                },
            } },
        }),
        Some("slow") => task("task", "working", json!({})),
        _ => {
            let mut said = text("hello");
            said["_meta"] = json!({ "example.com/you": key.len() });
            said
        }
    }
}

fn text(text: &str) -> Value {
    json!({ "resultType": "complete", "content": [{ "type": "text", "text": text }] })
}

fn task(kind: &str, status: &str, more: Value) -> Value {
    let mut task = json!({
        "resultType": kind, "taskId": "t1", "status": status,
        "createdAt": "2026-07-28T00:00:00Z", "lastUpdatedAt": "2026-07-28T00:00:00Z",
        "ttlMs": 600_000, "pollIntervalMs": 20,
    });
    let fields = task.as_object_mut().unwrap();
    fields.extend(more.as_object().unwrap().clone());
    task
}
