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
use futures_util::{StreamExt, TryStreamExt};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::auth::{AppState, request_authorized};
use crate::hub::new_token;
use crate::hub::threads::UploadTarget;

const UPLOAD_STALL: Duration = Duration::from_secs(120);
const HUB_COPY_BYTES: u64 = 64 << 20;
const HANDED_AT_ONCE: usize = 3;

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
}

struct Passing<'a> {
    uploads: &'a Uploads,
    transfer: String,
    pump: tokio::task::AbortHandle,
}

impl Drop for Passing<'_> {
    fn drop(&mut self) {
        self.uploads.inflight.lock().unwrap().remove(&self.transfer);
        self.pump.abort();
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
        Ok(UploadTarget::Hub(machine)) => hold(&s.hub, q.name, &machine, body).await,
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
    name: String,
    machine: &str,
    body: Body,
) -> anyhow::Result<Landed> {
    let name = safe_upload_name(&name);
    let Some(spooled) = hub.spool(body, HUB_COPY_BYTES).await? else {
        bail!(
            "{name} is over {} MiB, the most the hub keeps while {machine} is offline; send it when {machine} is back",
            HUB_COPY_BYTES >> 20
        );
    };
    let size = spooled.size;
    let sha = hub.put_spooled(spooled).await?;
    Ok(Landed {
        path: hub_copy_path(&name, &sha),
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
        let moved = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let counted = moved.clone();
        let pump = tokio::spawn(async move {
            let mut stream = body.into_data_stream();
            while let Some(next) = stream.next().await {
                match next {
                    Ok(chunk) if !chunk.is_empty() => {
                        let n = chunk.len() as u64;
                        if chunk_tx.send(Ok(chunk)).await.is_err() {
                            break;
                        }
                        counted.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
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
        let _passing = Passing {
            uploads: self.uploads(),
            transfer: transfer.clone(),
            pump: pump.abort_handle(),
        };
        let landed = self
            .runner_request_until(
                machine,
                RunnerRequest::ReceiveUpload {
                    transfer,
                    thread,
                    name,
                },
                stalled(
                    move || moved.load(std::sync::atomic::Ordering::Relaxed),
                    UPLOAD_STALL,
                ),
            )
            .await?;
        Ok(serde_json::from_value(landed)?)
    }

    pub(crate) async fn hand_over_copies(
        &self,
        machine: MachineId,
        thread: ThreadId,
        input: Vec<InputPart>,
    ) -> anyhow::Result<Vec<InputPart>> {
        futures_util::stream::iter(input)
            .map(|part| self.hand_over(machine, thread, part))
            .buffered(HANDED_AT_ONCE)
            .try_collect()
            .await
    }

    async fn hand_over(
        &self,
        machine: MachineId,
        thread: ThreadId,
        part: InputPart,
    ) -> anyhow::Result<InputPart> {
        let InputPart::File {
            name,
            size,
            media_type,
            hub_copy: Some(sha256),
            ..
        } = part
        else {
            return Ok(part);
        };
        if !self.have_blob(&sha256, size).await? {
            tracing::warn!(%thread, "the hub's copy of {name} is gone");
            return Ok(InputPart::Text {
                text: format!("[{name} didn't reach the machine: the hub's copy of it is gone]"),
            });
        }
        let reading = self.open_blob(&sha256).await?;
        let landed = self
            .pass_upload(machine, thread, name, Body::from_stream(reading))
            .await?;
        Ok(InputPart::File {
            name: landed.name,
            path: landed.path,
            size: landed.size,
            media_type,
            hub_copy: None,
        })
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

async fn stalled(moved: impl Fn() -> u64, limit: Duration) {
    let mut seen = moved();
    let mut since = tokio::time::Instant::now();
    let mut tick = tokio::time::interval(limit / 8);
    loop {
        tick.tick().await;
        let now = moved();
        if now != seen {
            seen = now;
            since = tokio::time::Instant::now();
        } else if since.elapsed() >= limit {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[tokio::test(start_paused = true)]
    async fn an_upload_gives_up_only_once_its_bytes_stop_moving() {
        let moved = Arc::new(AtomicU64::new(0));
        let reading = moved.clone();
        let limit = Duration::from_secs(120);
        let watching = tokio::spawn(stalled(move || reading.load(Ordering::Relaxed), limit));
        let began = tokio::time::Instant::now();
        for _ in 0..70 {
            tokio::time::advance(Duration::from_secs(30)).await;
            moved.fetch_add(1 << 20, Ordering::Relaxed);
            assert!(!watching.is_finished());
        }
        let last = tokio::time::Instant::now();
        assert!(last - began > Duration::from_secs(1800));
        tokio::time::advance(limit - Duration::from_secs(16)).await;
        tokio::task::yield_now().await;
        assert!(!watching.is_finished());
        tokio::time::advance(Duration::from_secs(32)).await;
        watching.await.unwrap();
    }

    #[tokio::test]
    async fn an_upload_dropped_before_the_machine_took_it_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let hub = crate::hub::tests::hub_with(1 << 30, dir.path()).await;
        let machine = corra_proto::new_id();
        let (tx, mut asked) = mpsc::unbounded_channel();
        hub.attach_runner(machine, tx, Default::default()).await;
        let (body, sent) = mpsc::unbounded_channel::<ChunkItem>();
        body.send(Ok(Bytes::from_static(b"half"))).unwrap();
        let sent = futures_util::stream::unfold(sent, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let body_of = Body::from_stream(sent);
        let upload = hub.pass_upload(machine, corra_proto::new_id(), "a.png".into(), body_of);
        tokio::select! {
            _ = upload => panic!("nobody took the upload"),
            _ = asked.recv() => {}
        }
        body.closed().await;
        assert!(hub.uploads().inflight.lock().unwrap().is_empty());
    }
}
