use std::sync::{Arc, RwLock};

use anyhow::Result;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use axum::routing::any;
use tokio::sync::oneshot;

pub type Token = Arc<RwLock<String>>;

pub struct GitProxy {
    url: String,
    stop: Option<oneshot::Sender<()>>,
}

impl GitProxy {
    pub async fn start(hub_url: String, token: Token) -> Result<Self> {
        let client = crate::tls::hub_http_builder()
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .build()?;
        let secret = format!(
            "{}{}",
            uuid::Uuid::now_v7().simple(),
            uuid::Uuid::now_v7().simple()
        );
        let state = Arc::new(ProxyState {
            hub: hub_url.trim_end_matches('/').to_string(),
            secret: secret.clone(),
            token,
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
            stop: Some(tx),
        })
    }

    pub fn url(&self) -> &str {
        &self.url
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
                .body(Body::from(format!("Corra git proxy: {e}\n")))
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
    use tokio::sync::Mutex;

    type Seen = Vec<(String, Option<String>)>;

    #[tokio::test]
    async fn only_a_caller_with_the_proxys_secret_gets_the_hubs_token() {
        let seen: Arc<Mutex<Seen>> = Default::default();
        let seen_srv = seen.clone();
        let hub = Router::new().fallback(move |req: Request| {
            let auth = req.headers().get("authorization");
            let auth = auth.and_then(|v| v.to_str().ok()).map(str::to_string);
            let asked = (req.uri().to_string(), auth);
            let seen_srv = seen_srv.clone();
            async move {
                seen_srv.lock().await.push(asked);
                StatusCode::OK
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hub_addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, hub).await;
        });
        let proxy = GitProxy::start(
            format!("http://{hub_addr}"),
            Token::new(RwLock::new("tok-1".into())),
        )
        .await
        .unwrap();
        let ask = async |base: &str| {
            crate::tls::hub_http_client(None)
                .get(format!(
                    "{base}/git/acme/app.git/info/refs?service=git-upload-pack"
                ))
                .header("authorization", "Bearer wrong-client-token")
                .send()
                .await
                .unwrap()
                .status()
        };
        let without_secret = proxy.url().rsplit_once('/').unwrap().0;
        assert_eq!(ask(&format!("{without_secret}/not-the-secret")).await, 404);
        assert!(seen.lock().await.is_empty());
        assert_eq!(ask(proxy.url()).await, 200);
        assert_eq!(
            *seen.lock().await,
            [(
                "/git/acme/app.git/info/refs?service=git-upload-pack".to_string(),
                Some("Bearer tok-1".to_string())
            )]
        );
    }
}
