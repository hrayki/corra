use std::path::{Component, Path, PathBuf};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use corra_proto::ThreadId;
use corra_proto::files::{Missing, Needed, SessionFile};
use corra_proto::runner::RunnerRequest;
use serde::Deserialize;
use serde_json::json;

use crate::auth::{AppState, request_authorized};

async fn machine_of(s: &AppState, headers: &HeaderMap) -> Option<corra_proto::MachineId> {
    s.hub.auth_machine_bearer(headers).await
}

async fn allowed(s: &AppState, headers: &HeaderMap, thread: ThreadId) -> bool {
    let Some(m) = machine_of(s, headers).await else {
        return false;
    };
    matches!(s.hub.db().thread(thread).await, Ok(Some(t)) if t.machine == Some(m))
}

async fn may_read(s: &AppState, headers: &HeaderMap, thread: ThreadId) -> bool {
    let Some(m) = machine_of(s, headers).await else {
        return false;
    };
    let Ok(Some(t)) = s.hub.db().thread(thread).await else {
        return false;
    };
    if t.machine == Some(m) {
        return true;
    }
    matches!(s.hub.db().machine(m).await, Ok(Some(mm)) if mm.project == Some(t.project))
}

fn safe_rel(p: &str) -> Option<PathBuf> {
    let path = Path::new(p);
    if p.is_empty() || path.is_absolute() {
        return None;
    }
    for c in path.components() {
        if !matches!(c, Component::Normal(_)) {
            return None;
        }
    }
    Some(path.to_path_buf())
}

pub async fn list(
    State(s): State<AppState>,
    headers: HeaderMap,
    UrlPath(thread): UrlPath<ThreadId>,
) -> Response {
    if !may_read(&s, &headers, thread).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match s.hub.session_files(thread).await {
        Ok(files) => Json(files).into_response(),
        Err(e) => failed("list a thread's files", &e),
    }
}

pub async fn save(
    State(s): State<AppState>,
    headers: HeaderMap,
    UrlPath(thread): UrlPath<ThreadId>,
    Json(files): Json<Vec<SessionFile>>,
) -> Response {
    if !allowed(&s, &headers, thread).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if files.iter().any(|f| safe_rel(&f.path).is_none()) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match s.hub.save_session_files(thread, files).await {
        Ok(Ok(())) => Json(json!({})).into_response(),
        Ok(Err(missing)) => (
            StatusCode::CONFLICT,
            Json(Missing {
                missing,
                uploads: Default::default(),
            }),
        )
            .into_response(),
        Err(e) => {
            tracing::warn!(%thread, "refused a thread's files: {e:#}");
            (StatusCode::BAD_REQUEST, e.to_string()).into_response()
        }
    }
}

pub async fn missing(
    State(s): State<AppState>,
    headers: HeaderMap,
    UrlPath(thread): UrlPath<ThreadId>,
    Json(needed): Json<Needed>,
) -> Response {
    if !allowed(&s, &headers, thread).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match s.hub.missing_chunks(needed.chunks).await {
        Ok(m) => Json(m).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

pub async fn links(
    State(s): State<AppState>,
    headers: HeaderMap,
    UrlPath(thread): UrlPath<ThreadId>,
    Json(needed): Json<Needed>,
) -> Response {
    if !may_read(&s, &headers, thread).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match s.hub.chunk_links(thread, needed.chunks).await {
        Ok(l) => Json(l).into_response(),
        Err(e) => failed("link a thread's chunks", &e),
    }
}

pub async fn put_chunk(
    State(s): State<AppState>,
    headers: HeaderMap,
    UrlPath((thread, sha256)): UrlPath<(ThreadId, String)>,
    body: Bytes,
) -> Response {
    if !allowed(&s, &headers, thread).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match s.hub.put_chunk(&sha256, body.to_vec()).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

pub async fn get_chunk(
    State(s): State<AppState>,
    headers: HeaderMap,
    UrlPath((thread, sha256)): UrlPath<(ThreadId, String)>,
) -> Response {
    if !may_read(&s, &headers, thread).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match s.hub.session_chunk(thread, &sha256).await {
        Ok(Some(b)) => b.into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => failed("read a chunk", &e),
    }
}

fn failed(what: &str, e: &anyhow::Error) -> Response {
    tracing::warn!("couldn't {what}: {e:#}");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

pub async fn skill_file(
    State(s): State<AppState>,
    headers: HeaderMap,
    UrlPath(sha256): UrlPath<String>,
) -> Response {
    let Some(machine) = machine_of(&s, &headers).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if !s.hub.machine_prefs(machine).await.apply_setup {
        return StatusCode::FORBIDDEN.into_response();
    }
    match s.hub.db().skill_file_data(&sha256).await {
        Ok(Some(data)) => {
            ([(header::CONTENT_TYPE, "application/octet-stream")], data).into_response()
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            tracing::warn!("couldn't read a skill file: {e:#}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct FileQuery {
    path: String,
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    replace: bool,
}

pub async fn put(
    State(s): State<AppState>,
    headers: HeaderMap,
    UrlPath(thread): UrlPath<ThreadId>,
    Query(q): Query<FileQuery>,
    body: Bytes,
) -> Response {
    if !allowed(&s, &headers, thread).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(rel) = safe_rel(&q.path) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let rel = rel.to_string_lossy().to_string();
    if q.replace {
        return match s.hub.write_session_file(thread, &rel, &body).await {
            Ok(size) => Json(json!({ "size": size })).into_response(),
            Err(e) => failed("save a thread's file", &e),
        };
    }
    match s
        .hub
        .append_session_file(thread, &rel, q.offset, &body)
        .await
    {
        Ok(Ok(size)) => Json(json!({ "size": size })).into_response(),
        Ok(Err(size)) => (StatusCode::CONFLICT, Json(json!({ "size": size }))).into_response(),
        Err(e) => failed("add to a thread's file", &e),
    }
}

pub async fn get(
    State(s): State<AppState>,
    headers: HeaderMap,
    UrlPath(thread): UrlPath<ThreadId>,
    Query(q): Query<FileQuery>,
) -> Response {
    if !may_read(&s, &headers, thread).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(rel) = safe_rel(&q.path) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match s
        .hub
        .read_session_file(thread, &rel.to_string_lossy())
        .await
    {
        Ok(Some(b)) => b.into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => failed("read a thread's file", &e),
    }
}

fn runner_path() -> Option<PathBuf> {
    std::env::var_os("CORRA_RUNNER_BIN")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|d| d.join("corra-runner")))
        })
}

pub fn runner_build() -> Option<String> {
    use sha2::{Digest, Sha256};
    static BUILD: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    BUILD
        .get_or_init(|| {
            let bytes = std::fs::read(runner_path()?).ok()?;
            Some(
                Sha256::digest(&bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            )
        })
        .clone()
}

pub async fn runner_binary(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if machine_of(&s, &headers).await.is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(p) = runner_path() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(file) = tokio::fs::File::open(&p).await else {
        return (StatusCode::NOT_FOUND, "the hub has no runner binary").into_response();
    };
    let len = file.metadata().await.ok().map(|m| m.len());
    let stream = tokio_util::io::ReaderStream::new(file);
    let mut builder = Response::builder().header("content-type", "application/octet-stream");
    if let Some(len) = len {
        builder = builder.header("content-length", len);
    }
    builder
        .body(axum::body::Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn runner_sibling(s: AppState, headers: HeaderMap, name: &str) -> Response {
    if machine_of(&s, &headers).await.is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(path) = runner_path().and_then(|p| p.parent().map(|d| d.join(name))) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => ([(axum::http::header::CONTENT_TYPE, "text/plain")], bytes).into_response(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn runner_sums(State(s): State<AppState>, headers: HeaderMap) -> Response {
    runner_sibling(s, headers, corra_sign::release::SUMS).await
}

pub async fn runner_sig(State(s): State<AppState>, headers: HeaderMap) -> Response {
    runner_sibling(s, headers, corra_sign::release::SUMS_SIG).await
}

#[derive(Deserialize)]
pub struct MediaQuery {
    path: String,
}

fn image_mime(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "avif" => Some("image/avif"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

fn resolve_thread_path(cwd: &str, path: &str) -> String {
    if path.starts_with('/') || path.starts_with('~') {
        path.to_string()
    } else if path.is_empty() || path == "." {
        cwd.to_string()
    } else {
        format!("{}/{}", cwd.trim_end_matches('/'), path)
    }
}

pub async fn media(
    State(s): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    UrlPath(thread): UrlPath<ThreadId>,
    Query(q): Query<MediaQuery>,
) -> Response {
    if !request_authorized(&s.hub, &s.auth, &jar, &headers, None).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(mime) = image_mime(&q.path) else {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    };
    let Ok(Some(t)) = s.hub.db().thread(thread).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let machine = match t.machine {
        Some(m) => Some(m),
        None => s
            .hub
            .db()
            .machines()
            .await
            .ok()
            .and_then(|ms| {
                ms.into_iter()
                    .find(|m| m.project == Some(t.project) && s.hub.runner_connected(m.id))
            })
            .map(|m| m.id),
    };
    let Some(machine) = machine else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if !s.hub.runner_connected(machine) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let full = resolve_thread_path(&t.cwd, &q.path);
    let val = match s
        .hub
        .runner_request_timeout(
            machine,
            RunnerRequest::ReadFile {
                path: full,
                max_bytes: 16 << 20,
            },
            std::time::Duration::from_secs(20),
        )
        .await
    {
        Ok(v) => v,
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    if val["truncated"].as_bool() == Some(true) {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let bytes = if let Some(b64) = val["base64"].as_str() {
        use base64::Engine;
        match base64::engine::general_purpose::STANDARD.decode(b64) {
            Ok(b) => b,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    } else if let Some(text) = val["text"].as_str() {
        text.as_bytes().to_vec()
    } else {
        return StatusCode::NOT_FOUND.into_response();
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, HeaderValue::from_static(mime))
        .header(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'; sandbox"),
        )
        .header(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        )
        .header(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=300"),
        )
        .body(axum::body::Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[derive(Deserialize)]
pub struct BlobQuery {
    #[serde(default, rename = "type")]
    media_type: String,
}

fn shown_type(media_type: &str) -> HeaderValue {
    let image = media_type.strip_prefix("image/").is_some_and(|sub| {
        !sub.is_empty()
            && sub
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
    });
    match HeaderValue::from_str(media_type) {
        Ok(v) if image => v,
        _ => HeaderValue::from_static("application/octet-stream"),
    }
}

pub async fn blob(
    State(s): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    UrlPath(sha256): UrlPath<String>,
    Query(q): Query<BlobQuery>,
) -> Response {
    if !request_authorized(&s.hub, &s.auth, &jar, &headers, None).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if !crate::blobs::is_sha256(&sha256) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let bytes = match s.hub.event_image(&sha256).await {
        Ok(Some(b)) => b,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            tracing::warn!("couldn't read blob {sha256}: {e:#}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, shown_type(&q.media_type))
        .header(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'; sandbox"),
        )
        .header(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=31536000, immutable"),
        )
        .body(axum::body::Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
