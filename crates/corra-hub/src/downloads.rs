use std::collections::HashMap;
use std::io;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use corra_proto::runner::RunnerRequest;
use corra_proto::{MachineId, ThreadId};
use futures_util::StreamExt;
use tokio::sync::{mpsc, oneshot};

use crate::auth::{AppState, request_authorized};
use crate::hub::{HubRef, new_token};

const TICKET_TTL: Duration = Duration::from_secs(5 * 60);
const WAIT_META: Duration = Duration::from_secs(30);

struct Ticket {
    thread: ThreadId,
    path: String,
    expires: Instant,
}

pub struct DownloadMeta {
    pub filename: String,
    pub content_type: String,
    pub content_length: Option<u64>,
}

type ChunkItem = std::result::Result<Bytes, io::Error>;

struct Inflight {
    machine: MachineId,
    meta_tx: oneshot::Sender<std::result::Result<DownloadMeta, String>>,
    chunk_tx: mpsc::Sender<ChunkItem>,
}

#[derive(Default)]
pub struct Downloads {
    tickets: Mutex<HashMap<String, Ticket>>,
    inflight: Mutex<HashMap<String, Inflight>>,
}

impl Downloads {
    pub fn prepare(&self, thread: ThreadId, path: String) -> String {
        let now = Instant::now();
        let token = new_token("dl");
        let mut tickets = self.tickets.lock().unwrap();
        tickets.retain(|_, t| t.expires > now);
        tickets.insert(
            token.clone(),
            Ticket {
                thread,
                path,
                expires: now + TICKET_TTL,
            },
        );
        token
    }

    fn lookup(&self, token: &str) -> Option<(ThreadId, String)> {
        let now = Instant::now();
        let mut tickets = self.tickets.lock().unwrap();
        tickets.retain(|_, t| t.expires > now);
        tickets.get(token).map(|t| (t.thread, t.path.clone()))
    }

    fn open(
        &self,
        machine: MachineId,
    ) -> (
        String,
        oneshot::Receiver<std::result::Result<DownloadMeta, String>>,
        mpsc::Receiver<ChunkItem>,
    ) {
        let transfer = new_token("dt");
        let (meta_tx, meta_rx) = oneshot::channel();
        let (chunk_tx, chunk_rx) = mpsc::channel(16);
        self.inflight.lock().unwrap().insert(
            transfer.clone(),
            Inflight {
                machine,
                meta_tx,
                chunk_tx,
            },
        );
        (transfer, meta_rx, chunk_rx)
    }

    fn take(&self, transfer: &str, machine: MachineId) -> Option<Inflight> {
        let mut map = self.inflight.lock().unwrap();
        if map.get(transfer).is_some_and(|i| i.machine == machine) {
            map.remove(transfer)
        } else {
            None
        }
    }

    fn fail(&self, transfer: &str, err: String) {
        if let Some(slot) = self.inflight.lock().unwrap().remove(transfer) {
            let _ = slot.meta_tx.send(Err(err));
        }
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn content_disposition(name: &str) -> String {
    let clean: String = name
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\'))
        .collect();
    let clean = if clean.is_empty() {
        "download".to_string()
    } else {
        clean
    };
    let ascii: String = clean
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && !matches!(c, '"' | '\\' | ';') {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!(
        "attachment; filename=\"{ascii}\"; filename*=UTF-8''{}",
        percent_encode(&clean)
    )
}

pub async fn serve(
    State(s): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(ticket): Path<String>,
) -> Response {
    if !request_authorized(&s.hub, &s.auth, &jar, &headers, None).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let (meta, body) = match open(&s.hub, &ticket).await {
        Ok(opened) => opened,
        Err((status, why)) => return (status, why).into_response(),
    };
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, &meta.content_type)
        .header(
            header::CONTENT_DISPOSITION,
            content_disposition(&meta.filename),
        )
        .header(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Some(len) = meta.content_length {
        resp = resp.header(header::CONTENT_LENGTH, len);
    }
    resp.body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

pub async fn open(
    hub: &HubRef,
    ticket: &str,
) -> std::result::Result<(DownloadMeta, Body), (StatusCode, String)> {
    let Some((thread, path)) = hub.downloads().lookup(ticket) else {
        return Err((
            StatusCode::NOT_FOUND,
            "that download link expired; try again".into(),
        ));
    };
    let (_, machine) = hub
        .machine_for_thread(thread)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    let (transfer, meta_rx, chunk_rx) = hub.downloads().open(machine);
    let bg = hub.clone();
    let transfer_bg = transfer.clone();
    tokio::spawn(async move {
        let req = RunnerRequest::StreamFile {
            transfer: transfer_bg.clone(),
            path,
        };
        if let Err(e) = bg
            .runner_request_timeout(machine, req, Duration::from_secs(30))
            .await
        {
            bg.downloads().fail(&transfer_bg, format!("{e:#}"));
        }
    });

    let meta = match tokio::time::timeout(WAIT_META, meta_rx).await {
        Ok(Ok(Ok(m))) => m,
        Ok(Ok(Err(e))) => return Err((StatusCode::NOT_FOUND, e)),
        Ok(Err(_)) => {
            return Err((
                StatusCode::BAD_GATEWAY,
                "the machine stopped before sending the file".into(),
            ));
        }
        Err(_) => {
            hub.downloads().fail(&transfer, "timed out".into());
            return Err((
                StatusCode::GATEWAY_TIMEOUT,
                "the machine didn't start sending the file in time".into(),
            ));
        }
    };
    let body = Body::from_stream(futures_util::stream::unfold(
        chunk_rx,
        |mut rx| async move { rx.recv().await.map(|item| (item, rx)) },
    ));
    Ok((meta, body))
}

pub async fn receive(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(transfer): Path<String>,
    body: Body,
) -> Response {
    let Some(machine) = s.hub.auth_machine_bearer(&headers).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Some(slot) = s.hub.downloads().take(&transfer, machine) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let filename = headers
        .get("x-corra-filename")
        .and_then(|v| v.to_str().ok())
        .map(percent_decode)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "download".into());
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or("application/octet-stream")
        .to_string();
    let content_length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if slot
        .meta_tx
        .send(Ok(DownloadMeta {
            filename,
            content_type,
            content_length,
        }))
        .is_err()
    {
        return StatusCode::GONE.into_response();
    }
    let mut stream = body.into_data_stream();
    while let Some(next) = stream.next().await {
        match next {
            Ok(chunk) if !chunk.is_empty() => {
                if slot.chunk_tx.send(Ok(chunk)).await.is_err() {
                    return StatusCode::GONE.into_response();
                }
            }
            Ok(_) => {}
            Err(e) => {
                let _ = slot
                    .chunk_tx
                    .send(Err(io::Error::other(format!("transfer interrupted: {e}"))))
                    .await;
                return StatusCode::BAD_REQUEST.into_response();
            }
        }
    }
    StatusCode::NO_CONTENT.into_response()
}
