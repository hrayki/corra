use std::time::Duration;

use anyhow::{Result, anyhow};
use axum::Json;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use corra_proto::{HubToServer, ServerId, ServerToHub};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;

use crate::auth::AppState;
use crate::hub::HubRef;

const SILENT_FOR: Duration = Duration::from_secs(60);
const PING_EVERY: Duration = Duration::from_secs(20);
const MAX_MESSAGE: usize = 4 << 20;

fn script(text: String) -> Response {
    ([(CONTENT_TYPE, "text/x-shellscript; charset=utf-8")], text).into_response()
}

pub async fn line(
    State(s): State<AppState>,
    Path(code): Path<String>,
    headers: HeaderMap,
    ext: Extensions,
) -> Response {
    let client = s.auth.client(&headers, &ext);
    if s.auth.locked_out(&client) || !s.hub.server_code_works(&code).await {
        s.auth.failed(&client);
        return script(
            "echo \"This line isn't valid any more. Get a new one in Corra under Settings, Machines.\" >&2\nexit 1\n"
                .into(),
        );
    }
    let hub = s.hub.providers().hub_url.trim_end_matches('/').to_string();
    script(
        include_str!("server.sh")
            .replace("@HUB@", &hub)
            .replace("@CODE@", &code),
    )
}

pub async fn runner(
    State(s): State<AppState>,
    Path(code): Path<String>,
    headers: HeaderMap,
    ext: Extensions,
) -> Response {
    let client = s.auth.client(&headers, &ext);
    if s.auth.locked_out(&client) || !s.hub.server_code_works(&code).await {
        s.auth.failed(&client);
        return StatusCode::UNAUTHORIZED.into_response();
    }
    crate::files::send_runner().await
}

#[derive(Deserialize)]
pub struct Joining {
    code: String,
    #[serde(default)]
    name: Option<String>,
}

pub async fn join(
    State(s): State<AppState>,
    headers: HeaderMap,
    ext: Extensions,
    Json(body): Json<Joining>,
) -> Response {
    let client = s.auth.client(&headers, &ext);
    if s.auth.locked_out(&client) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    match s.hub.server_joins(&body.code, body.name.as_deref()).await {
        Ok(Some(token)) => Json(json!({
            "token": token,
            "hub_url": s.hub.providers().hub_url,
        }))
        .into_response(),
        Ok(None) => {
            s.auth.failed(&client);
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "That line isn't valid any more. Get a new one in Corra." })),
            )
                .into_response()
        }
        Err(e) => {
            tracing::warn!("couldn't add a server: {e:#}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "The hub couldn't save this server. Try again." })),
            )
                .into_response()
        }
    }
}

pub async fn socket(
    State(s): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(server) = s.hub.auth_server(&headers).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    ws.max_message_size(MAX_MESSAGE)
        .on_upgrade(move |socket| async move {
            if let Err(e) = serve(s.hub, server, socket).await {
                tracing::warn!(%server, "a server's connection ended: {e:#}");
            }
        })
}

async fn serve(hub: HubRef, server: ServerId, socket: WebSocket) -> Result<()> {
    let (mut sink, mut stream) = socket.split();
    let mut shutdown = hub.subscribe_shutdown();
    let first = tokio::time::timeout(Duration::from_secs(15), stream.next())
        .await
        .map_err(|_| anyhow!("no hello"))?;
    let Some(Ok(Message::Text(text))) = first else {
        return Err(anyhow!("expected hello"));
    };
    let ServerToHub::Hello { facts, .. } = serde_json::from_str(&text)? else {
        return Err(anyhow!("expected hello"));
    };
    let welcome = HubToServer::Welcome {
        runner: crate::files::runner_build(),
    };
    sink.send(Message::Text(serde_json::to_string(&welcome)?.into()))
        .await?;
    let (conn, mut rx) = hub.server_connected(server, facts).await;
    tracing::info!(%server, "server connected");
    let preparing = hub.clone();
    tokio::spawn(async move {
        preparing.find_stopped_machines(server).await;
        preparing.prepare_server(server).await;
    });
    let mut ping = tokio::time::interval(PING_EVERY);
    let mut heard_at = tokio::time::Instant::now();
    let ended: Result<()> = async {
        loop {
            if *shutdown.borrow() {
                return Ok(());
            }
            tokio::select! {
                _ = shutdown.changed() => return Ok(()),
                Some(msg) = rx.recv() => {
                    sink.send(Message::Text(serde_json::to_string(&msg)?.into())).await?;
                }
                _ = ping.tick() => {
                    if !hub.server_link_is(server, conn) {
                        return Ok(());
                    }
                    sink.send(Message::Ping(Default::default())).await?;
                }
                _ = tokio::time::sleep_until(heard_at + SILENT_FOR) => {
                    return Err(anyhow!("the server went silent"));
                }
                next = stream.next() => {
                    heard_at = tokio::time::Instant::now();
                    match next {
                        Some(Ok(Message::Text(text))) => heard(&hub, server, &text).await,
                        Some(Ok(Message::Close(_))) | None => return Ok(()),
                        Some(Ok(_)) => {}
                        Some(Err(e)) => return Err(e.into()),
                    }
                }
            }
        }
    }
    .await;
    hub.server_left(server, conn).await;
    ended
}

async fn heard(hub: &HubRef, server: ServerId, text: &str) {
    match serde_json::from_str::<ServerToHub>(text) {
        Ok(ServerToHub::Hello { facts, .. } | ServerToHub::Facts { facts }) => {
            hub.server_facts(server, facts).await;
        }
        Ok(ServerToHub::Stage { machine, text }) => {
            crate::providers::tell_stage(hub, machine, &text).await;
        }
        Ok(ServerToHub::Done { id, out, err }) => {
            let answer = match err {
                Some(why) => Err(why),
                None => Ok(out.unwrap_or_default()),
            };
            hub.server_answers(server, id, answer);
        }
        Err(e) => tracing::warn!(%server, "couldn't read a server's message: {e}"),
    }
}
