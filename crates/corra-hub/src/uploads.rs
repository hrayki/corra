use std::collections::HashMap;
use std::io;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::bail;
use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use corra_proto::files::{hub_copy_path, safe_upload_name};
use corra_proto::runner::RunnerRequest;
use corra_proto::{InputPart, MachineId, ThreadId};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::auth::{AppState, request_authorized};
use crate::hub::new_token;
use crate::hub::threads::UploadTarget;

const UPLOAD_TIMEOUT: Duration = Duration::from_secs(1800);
const HUB_COPY_BYTES: u64 = 64 << 20;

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

#[derive(Serialize, Deserialize)]
pub(crate) struct Landed {
    pub name: String,
    pub path: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_copy: Option<String>,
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
    let landed = match s.hub.upload_target(thread).await {
        Ok(UploadTarget::Machine(machine)) => {
            s.hub.pass_upload(machine, thread, q.name, body).await
        }
        Ok(UploadTarget::Hub(machine)) => hold(&s.hub, thread, q.name, &machine, body).await,
        Err(e) => Err(e),
    };
    match landed {
        Ok(l) => Json(l).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": format!("{e:#}") })),
        )
            .into_response(),
    }
}

async fn hold(
    hub: &crate::hub::Hub,
    thread: ThreadId,
    name: String,
    machine: &str,
    body: Body,
) -> anyhow::Result<Landed> {
    let name = safe_upload_name(&name);
    let mut stream = body.into_data_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        bytes.extend_from_slice(&chunk?);
        if bytes.len() as u64 > HUB_COPY_BYTES {
            bail!(
                "{name} is over {} MiB, the most the hub keeps while {machine} is offline; send it when {machine} is back",
                HUB_COPY_BYTES >> 20
            );
        }
    }
    let size = bytes.len() as u64;
    let sha = hub.put_blob(bytes).await?;
    Ok(Landed {
        path: hub_copy_path(thread, &name, &sha),
        name,
        size,
        hub_copy: Some(sha),
    })
}

impl crate::hub::Hub {
    pub(crate) async fn pass_upload(
        &self,
        machine: MachineId,
        thread: ThreadId,
        name: String,
        body: Body,
    ) -> anyhow::Result<Landed> {
        let (transfer, chunk_tx) = self.uploads().open(machine);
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
        let res = self
            .runner_request_timeout(
                machine,
                RunnerRequest::ReceiveUpload {
                    transfer: transfer.clone(),
                    thread,
                    name,
                },
                UPLOAD_TIMEOUT,
            )
            .await;
        self.uploads().cancel(&transfer);
        pump.abort();
        Ok(serde_json::from_value(res?)?)
    }

    pub(crate) async fn hand_over_copies(
        &self,
        machine: MachineId,
        thread: ThreadId,
        input: Vec<InputPart>,
    ) -> anyhow::Result<Vec<InputPart>> {
        let mut out = Vec::with_capacity(input.len());
        for part in input {
            let InputPart::File {
                name,
                size,
                media_type,
                hub_copy: Some(sha256),
                ..
            } = part
            else {
                out.push(part);
                continue;
            };
            if !self.have_blob(&sha256, size).await? {
                tracing::warn!(%thread, "the hub's copy of {name} is gone");
                out.push(InputPart::Text {
                    text: format!(
                        "[{name} didn't reach the machine: the hub's copy of it is gone]"
                    ),
                });
                continue;
            }
            let bytes = self.blob(&sha256).await?;
            let landed = self
                .pass_upload(machine, thread, name, Body::from(bytes))
                .await?;
            out.push(InputPart::File {
                name: landed.name,
                path: landed.path,
                size: landed.size,
                media_type,
                hub_copy: None,
            });
        }
        Ok(out)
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
