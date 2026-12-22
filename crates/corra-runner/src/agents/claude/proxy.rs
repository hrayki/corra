use std::sync::Arc;

use anyhow::Result;
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use corra_proto::{AgentKind, AgentUsage, now_ms};
use tokio::sync::oneshot;

use super::limits::in_headers;
use crate::agents::session::Out;

const DEFAULT_UPSTREAM: &str = "https://api.anthropic.com";

pub struct ClaudeProxy {
    url: String,
    _stop: oneshot::Sender<()>,
}

impl ClaudeProxy {
    pub fn url(&self) -> &str {
        &self.url
    }

    pub async fn start_default(out: Out) -> Result<Self> {
        Self::start(DEFAULT_UPSTREAM.to_string(), out).await
    }

    pub async fn start(upstream: String, out: Out) -> Result<Self> {
        let client = crate::tls::third_party_http_builder()
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .build()?;
        let state = Arc::new(ProxyState {
            upstream: upstream.trim_end_matches('/').to_string(),
            client,
            out,
        });
        let app = Router::new().fallback(forward).with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (tx, rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let stopped = async { rx.await.unwrap_or_default() };
            let server = axum::serve(listener, app).with_graceful_shutdown(stopped);
            if let Err(e) = server.await {
                tracing::warn!("the Claude usage proxy stopped: {e}");
            }
        });
        Ok(Self {
            url: format!("http://127.0.0.1:{}", addr.port()),
            _stop: tx,
        })
    }
}

struct ProxyState {
    upstream: String,
    client: reqwest::Client,
    out: Out,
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
    )
}

async fn forward(State(st): State<Arc<ProxyState>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let path_and_query = parts
        .uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("/");
    let target = format!("{}{}", st.upstream, path_and_query);
    let method = match reqwest::Method::from_bytes(parts.method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => {
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(Body::empty())
                .unwrap();
        }
    };
    let mut builder = st.client.request(method, &target);
    for (name, value) in &parts.headers {
        if is_hop_by_hop(name.as_str()) {
            continue;
        }
        builder = builder.header(name.as_str(), value.as_bytes());
    }
    builder = builder.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    let resp = match builder.send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("claude proxy request failed: {e}");
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Body::from(format!("upstream error: {e}")))
                .unwrap();
        }
    };
    let windows = in_headers(resp.headers());
    if !windows.is_empty() {
        st.out.usage(AgentUsage {
            source: None,
            account: None,
            agent: AgentKind::Claude,
            updated_at: now_ms(),
            windows,
            error: None,
            refreshable: false,
            complete: false,
        });
    }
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
    use axum::routing::post;

    #[tokio::test]
    async fn proxy_streams_response_and_extracts_unified_rate_limit_headers() {
        let mock = Router::new().route(
            "/v1/messages",
            post(|| async {
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .header("anthropic-ratelimit-unified-5h-utilization", "0.34")
                    .header("anthropic-ratelimit-unified-5h-reset", "1796000000")
                    .header("anthropic-ratelimit-unified-5h-status", "allowed")
                    .header("anthropic-ratelimit-unified-7d-utilization", "0.77")
                    .header("anthropic-ratelimit-unified-7d-reset", "1796400000")
                    .header("anthropic-ratelimit-unified-7d-status", "allowed_warning")
                    .header("anthropic-ratelimit-unified-7d_sonnet-utilization", "0.45")
                    .header("anthropic-ratelimit-unified-7d_sonnet-reset", "1796400000")
                    .header("anthropic-ratelimit-unified-7d_sonnet-status", "allowed")
                    .body(Body::from("data: hello\n\n"))
                    .unwrap()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, mock).await.unwrap();
        });

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let proxy = ClaudeProxy::start(
            format!("http://127.0.0.1:{}", mock_addr.port()),
            Out::new(tx),
        )
        .await
        .unwrap();

        let resp = crate::tls::third_party_http_builder()
            .build()
            .unwrap()
            .post(format!("{}/v1/messages", proxy.url()))
            .header("x-api-key", "test-key")
            .body(r#"{"model":"claude"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.text().await.unwrap(), "data: hello\n\n");

        let msg = rx.recv().await.unwrap();
        let crate::agents::AgentOut::Usage(u) = &msg else {
            panic!("unexpected AgentOut: {msg:?}")
        };
        assert_eq!(u.agent, AgentKind::Claude);
        assert_eq!(u.windows.len(), 3);
        assert_eq!(u.windows[0].key, "five_hour");
        assert_eq!(u.windows[0].used_pct, Some(34.0));
        assert_eq!(u.windows[0].resets_at, Some(1_796_000_000_000));
        assert!(!u.windows[0].blocked);
        assert_eq!(u.windows[1].key, "seven_day");
        assert_eq!(u.windows[1].used_pct, Some(77.0));
        assert_eq!(u.windows[1].resets_at, Some(1_796_400_000_000));
        assert_eq!(u.windows[2].key, "seven_day_sonnet");
        assert_eq!(u.windows[2].label, "Weekly (Sonnet)");
        assert_eq!(u.windows[2].used_pct, Some(45.0));
    }
}
