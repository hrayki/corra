use std::sync::{Arc, RwLock};

use anyhow::Result;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use axum::routing::any;
use tokio::sync::oneshot;

pub struct GitProxy {
    url: String,
    token: Arc<RwLock<String>>,
    stop: Option<oneshot::Sender<()>>,
}

impl GitProxy {
    pub async fn start(hub_url: String, initial_token: String) -> Result<Self> {
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(crate::tls::hub_tls_config(&[b"http/1.1"]))
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .build()?;
        let secret = format!(
            "{}{}",
            uuid::Uuid::now_v7().simple(),
            uuid::Uuid::now_v7().simple()
        );
        let token = Arc::new(RwLock::new(initial_token));
        let state = Arc::new(ProxyState {
            hub: hub_url.trim_end_matches('/').to_string(),
            secret: secret.clone(),
            token: token.clone(),
            client,
        });
        let app = Router::new()
            .route("/{secret}/git/{*rest}", any(forward))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (tx, rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let server = axum::serve(listener, app).with_graceful_shutdown(async {
                let _ = rx.await;
            });
            let _ = server.await;
        });
        Ok(Self {
            url: format!("http://127.0.0.1:{}/{}", addr.port(), secret),
            token,
            stop: Some(tx),
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn set_token(&self, token: String) {
        *self.token.write().unwrap() = token;
    }
}

impl Drop for GitProxy {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}

struct ProxyState {
    hub: String,
    secret: String,
    token: Arc<RwLock<String>>,
    client: reqwest::Client,
}

fn secret_matches(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter()
        .zip(b.iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

fn is_hop_by_hop(name: &str) -> bool {
    matches!(
        name,
        "host"
            | "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
            | "expect"
    )
}

async fn forward(
    State(st): State<Arc<ProxyState>>,
    Path((secret, rest)): Path<(String, String)>,
    req: Request,
) -> Response {
    if !secret_matches(secret.as_bytes(), st.secret.as_bytes()) {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::empty())
            .unwrap();
    }
    let (parts, body) = req.into_parts();
    if parts.method != Method::GET && parts.method != Method::POST {
        return Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .body(Body::empty())
            .unwrap();
    }
    let query = parts
        .uri
        .query()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    let target = format!("{}/git/{rest}{query}", st.hub);
    let method = match reqwest::Method::from_bytes(parts.method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => {
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(Body::empty())
                .unwrap();
        }
    };
    let token = st.token.read().unwrap().clone();
    let mut builder = st.client.request(method.clone(), &target);
    for (name, value) in &parts.headers {
        let lower = name.as_str();
        if is_hop_by_hop(lower) || lower == "authorization" {
            continue;
        }
        builder = builder.header(lower, value.as_bytes());
    }
    if !token.is_empty() {
        builder = builder.bearer_auth(token);
    }
    if method != reqwest::Method::GET {
        builder = builder.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }
    let resp = match builder.send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("git proxy request failed: {e}");
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Body::from(format!("corra git proxy: {e}\n")))
                .unwrap();
        }
    };
    let status =
        StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut out = Response::builder().status(status);
    for (name, value) in resp.headers() {
        if is_hop_by_hop(name.as_str()) {
            continue;
        }
        out = out.header(name.as_str(), value.as_bytes());
    }
    out.body(Body::from_stream(resp.bytes_stream()))
        .unwrap_or_else(|_| {
            Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Body::empty())
                .unwrap()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;
    use tokio::sync::Mutex;

    struct SeenReq {
        rest: String,
        query: Option<String>,
        auth: Option<String>,
        thread: Option<String>,
        body: Vec<u8>,
    }

    #[tokio::test]
    async fn forwards_git_requests_with_live_token_and_thread_header() {
        let seen: Arc<Mutex<Vec<SeenReq>>> = Default::default();
        let seen_srv = seen.clone();
        let hub = Router::new().route(
            "/git/{*rest}",
            any(move |Path(rest): Path<String>, req: Request| {
                let seen_srv = seen_srv.clone();
                async move {
                    let query = req.uri().query().map(str::to_string);
                    let headers: HeaderMap = req.headers().clone();
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let thread = headers
                        .get("x-corra-thread")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let body = axum::body::to_bytes(req.into_body(), 1 << 20)
                        .await
                        .unwrap()
                        .to_vec();
                    seen_srv.lock().await.push(SeenReq {
                        rest,
                        query,
                        auth,
                        thread,
                        body,
                    });
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(
                            "content-type",
                            "application/x-git-upload-pack-advertisement",
                        )
                        .body(Body::from("001e# service=git-upload-pack\n0000"))
                        .unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hub_addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, hub).await;
        });

        let proxy = GitProxy::start(format!("http://{hub_addr}"), "tok-1".into())
            .await
            .unwrap();

        let resp = reqwest::Client::new()
            .get(format!(
                "{}/git/acme/app.git/info/refs?service=git-upload-pack",
                proxy.url()
            ))
            .header("authorization", "Bearer wrong-client-token")
            .header("x-corra-thread", "thread-abc")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(
            resp.text().await.unwrap(),
            "001e# service=git-upload-pack\n0000"
        );

        proxy.set_token("tok-2".into());
        let resp = reqwest::Client::new()
            .post(format!("{}/git/acme/app.git/git-receive-pack", proxy.url()))
            .header("content-type", "application/x-git-receive-pack-request")
            .body(b"pack-payload".to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);

        let wrong_secret_base = proxy.url().rsplit_once('/').unwrap().0;
        let bad = reqwest::Client::new()
            .get(format!(
                "{wrong_secret_base}/not-the-secret/git/acme/app.git/info/refs?service=git-upload-pack"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), 404);

        let got = seen.lock().await;
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].rest, "acme/app.git/info/refs");
        assert_eq!(got[0].query.as_deref(), Some("service=git-upload-pack"));
        assert_eq!(got[0].auth.as_deref(), Some("Bearer tok-1"));
        assert_eq!(got[0].thread.as_deref(), Some("thread-abc"));
        assert_eq!(got[1].rest, "acme/app.git/git-receive-pack");
        assert_eq!(got[1].auth.as_deref(), Some("Bearer tok-2"));
        assert_eq!(got[1].body, b"pack-payload");
    }
}
