use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rust_embed::{Embed, EmbeddedFile};

#[derive(Embed)]
#[folder = "../../web/dist"]
#[allow_missing = true]
struct Assets;

pub fn csp() -> String {
    [
        "default-src 'self'".to_string(),
        "script-src 'self' 'wasm-unsafe-eval'".into(),
        "style-src 'self' 'unsafe-inline'".into(),
        "img-src 'self' data: blob:".into(),
        "media-src 'self' blob:".into(),
        "font-src 'self' data:".into(),
        "connect-src 'self' data:".into(),
        "worker-src 'self' blob:".into(),
        "object-src 'none'".into(),
        "base-uri 'none'".into(),
        "form-action 'self'".into(),
        "frame-ancestors 'none'".into(),
    ]
    .join("; ")
}

pub fn build() -> Option<String> {
    static BUILD: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    BUILD
        .get_or_init(|| {
            let page = Assets::get("index.html")?;
            let page = std::str::from_utf8(&page.data).ok()?;
            let assets: Vec<&str> = page
                .split('"')
                .filter(|x| x.starts_with("/assets/"))
                .collect();
            (!assets.is_empty()).then(|| assets.join(" "))
        })
        .clone()
}

fn etag_of(file: &EmbeddedFile) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(66);
    out.push('"');
    for b in file.metadata.sha256_hash() {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out.push('"');
    out
}

fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| {
            raw.split(',').map(str::trim).any(|tag| {
                tag == "*"
                    || tag
                        .strip_prefix("W/")
                        .or_else(|| tag.strip_prefix("w/"))
                        .unwrap_or(tag)
                        == etag
            })
        })
}

fn serve_file(headers: &HeaderMap, file: EmbeddedFile, mime: &str, cache: &str) -> Response {
    let etag = etag_of(&file);
    if etag_matches(headers, &etag) {
        return (
            StatusCode::NOT_MODIFIED,
            [
                (header::CACHE_CONTROL, cache.to_string()),
                (header::ETAG, etag),
            ],
        )
            .into_response();
    }
    (
        [
            (header::CONTENT_TYPE, mime.to_string()),
            (header::CACHE_CONTROL, cache.to_string()),
            (header::ETAG, etag),
        ],
        file.data,
    )
        .into_response()
}

pub async fn static_handler(headers: HeaderMap, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    if let Some(file) = Assets::get(path) {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let cache = if path.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        return serve_file(&headers, file, mime.as_ref(), cache);
    }
    let api = ["dist/", "git/", "runner", "auth/", "app"];
    if path.contains('.') || api.iter().any(|p| path.starts_with(p)) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match Assets::get("index.html") {
        Some(file) => serve_file(&headers, file, "text/html; charset=utf-8", "no-cache"),
        None => (
            StatusCode::NOT_FOUND,
            "the web app isn't built: run pnpm build in web/",
        )
            .into_response(),
    }
}
