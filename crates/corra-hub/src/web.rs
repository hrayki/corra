use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rust_embed::{Embed, EmbeddedFile};

#[derive(Embed)]
#[folder = "../../web/dist"]
#[allow_missing = true]
struct Assets;

fn policy(file: &str) -> String {
    let directives: Vec<String> =
        serde_json::from_str(file).expect("a policy file is a list of directives");
    directives.join("; ")
}

pub fn csp() -> String {
    policy(include_str!("../../../web/csp.json"))
}

fn page_csp() -> String {
    policy(include_str!("../../../web/csp-page.json"))
}

fn app_page_csp() -> String {
    policy(include_str!("../../../web/csp-app.json"))
}

fn scene_csp() -> String {
    policy(include_str!("../../../web/csp-scene.json"))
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

fn etag_matches(raw: &str, etag: &str) -> bool {
    raw.split(',').map(str::trim).any(|tag| {
        tag == "*"
            || tag
                .strip_prefix("W/")
                .or_else(|| tag.strip_prefix("w/"))
                .unwrap_or(tag)
                == etag
    })
}

fn encoded_etag(base: &str, encoding: &str) -> String {
    match base.strip_suffix('"') {
        Some(prefix) => format!("{prefix}-{encoding}\""),
        None => format!("{base}-{encoding}"),
    }
}

pub async fn vary_etag(req: Request, next: Next) -> Response {
    let check_304 = matches!(*req.method(), Method::GET | Method::HEAD);
    let inm = req
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let mut res = next.run(req).await;
    let Some(base_etag) = res
        .headers()
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
    else {
        return res;
    };
    let final_etag = match res
        .headers()
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
    {
        Some(enc) => {
            let varied = encoded_etag(&base_etag, enc);
            if let Ok(val) = HeaderValue::from_str(&varied) {
                res.headers_mut().insert(header::ETAG, val);
            }
            varied
        }
        None => base_etag,
    };
    if check_304
        && res.status() == StatusCode::OK
        && inm
            .as_deref()
            .is_some_and(|raw| etag_matches(raw, &final_etag))
    {
        *res.status_mut() = StatusCode::NOT_MODIFIED;
        *res.body_mut() = Body::empty();
        res.headers_mut().remove(header::CONTENT_LENGTH);
        res.headers_mut().remove(header::CONTENT_TYPE);
        res.headers_mut().remove(header::CONTENT_ENCODING);
    }
    res
}

fn serve_file(file: EmbeddedFile, mime: &str, cache: &str) -> Response {
    (
        [
            (header::CONTENT_TYPE, mime.to_string()),
            (header::CACHE_CONTROL, cache.to_string()),
            (header::ETAG, etag_of(&file)),
        ],
        file.data,
    )
        .into_response()
}

pub async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let mut res = asset(path);
    let own = match path {
        "scene.html" => Some(scene_csp()),
        "page.html" => Some(page_csp()),
        "app.html" => Some(app_page_csp()),
        _ => None,
    };
    if let Some(policy) = own {
        let policy = HeaderValue::from_str(&policy).expect("a valid header");
        res.headers_mut()
            .insert(header::CONTENT_SECURITY_POLICY, policy);
    }
    res
}

fn asset(path: &str) -> Response {
    let path = if path.is_empty() { "index.html" } else { path };
    if let Some(file) = Assets::get(path) {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let cache = if path.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        return serve_file(file, mime.as_ref(), cache);
    }
    let api = ["dist/", "git/", "runner", "auth/", "app", "themes", "mcp/"];
    if path.contains('.') || api.iter().any(|p| path.starts_with(p)) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match Assets::get("index.html") {
        Some(file) => serve_file(file, "text/html; charset=utf-8", "no-cache"),
        None => (
            StatusCode::NOT_FOUND,
            "the web app isn't built: run pnpm build in web/",
        )
            .into_response(),
    }
}
