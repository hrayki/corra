use std::collections::HashMap;
use std::io;
use std::sync::Mutex;
use std::time::Duration;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use corra_proto::runner::RunnerRequest;
use corra_proto::{MachineId, ThreadId};
use futures_util::StreamExt;
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::auth::{AppState, request_authorized};
use crate::hub::new_token;

const UPLOAD_TIMEOUT: Duration = Duration::from_secs(1800);

type ChunkItem = std::result::Result<Bytes, io::Error>;

struct UploadSlot {
    machine: MachineId,
    chunk_rx: mpsc::Receiver<ChunkItem>,
}

#[derive(Default)]
pub struct Uploads {
    inflight: Mutex<HashMap<String, UploadSlot>>,
}

impl Uploads {
    fn open(&self, machine: MachineId) -> (String, mpsc::Sender<ChunkItem>) {
        let transfer = new_token("up");
        let (chunk_tx, chunk_rx) = mpsc::channel(16);
        self.inflight
            .lock()
            .unwrap()
            .insert(transfer.clone(), UploadSlot { machine, chunk_rx });
        (transfer, chunk_tx)
    }

    fn take(&self, transfer: &str, machine: MachineId) -> Option<UploadSlot> {
        let mut map = self.inflight.lock().unwrap();
        if map.get(transfer).is_some_and(|s| s.machine == machine) {
            map.remove(transfer)
        } else {
            None
        }
    }

    fn cancel(&self, transfer: &str) {
        self.inflight.lock().unwrap().remove(transfer);
    }
}

#[derive(Deserialize)]
pub struct UploadQuery {
    #[serde(default)]
    pub name: String,
}

pub async fn upload(
    State(s): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(thread): Path<ThreadId>,
    Query(q): Query<UploadQuery>,
    body: Body,
) -> Response {
    if !request_authorized(&s.hub, &s.auth, &jar, &headers, None).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let machine = match s.hub.machine_for_upload(thread).await {
        Ok(m) => m,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": format!("{e:#}") })),
            )
                .into_response();
        }
    };
    let (transfer, chunk_tx) = s.hub.uploads().open(machine);
    let pump = tokio::spawn(async move {
        let mut stream = body.into_data_stream();
        while let Some(next) = stream.next().await {
            match next {
                Ok(chunk) if !chunk.is_empty() => {
                    if chunk_tx.send(Ok(chunk)).await.is_err() {
                        break;
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    let _ = chunk_tx
                        .send(Err(io::Error::other(format!("upload interrupted: {e}"))))
                        .await;
                    break;
                }
            }
        }
    });

    let res = s
        .hub
        .runner_request_timeout(
            machine,
            RunnerRequest::ReceiveUpload {
                transfer: transfer.clone(),
                thread,
                name: q.name,
            },
            UPLOAD_TIMEOUT,
        )
        .await;
    s.hub.uploads().cancel(&transfer);
    pump.abort();

    match res {
        Ok(val) => Json(val).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": format!("{e:#}") })),
        )
            .into_response(),
    }
}

pub async fn serve_to_runner(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(transfer): Path<String>,
) -> Response {
    let Some(machine) = s.hub.auth_machine_bearer(&headers).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Some(slot) = s.hub.uploads().take(&transfer, machine) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let body = Body::from_stream(futures_util::stream::unfold(
        slot.chunk_rx,
        |mut rx| async move { rx.recv().await.map(|item| (item, rx)) },
    ));
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/octet-stream")
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
