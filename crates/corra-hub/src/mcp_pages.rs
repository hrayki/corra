use axum::extract::{RawQuery, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use base64::Engine;
use sha2::{Digest, Sha256};

use crate::auth::AppState;
use crate::hub::mcp::CameBack;

const STYLE: &str = include_str!("mcp_pages.css");

pub async fn client_document(State(st): State<AppState>) -> Response {
    match st.hub.mcp_client_document() {
        Some(document) => {
            ([(header::CACHE_CONTROL, "max-age=3600")], Json(document)).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

struct Said {
    status: StatusCode,
    title: String,
    text: String,
}

pub async fn signed_in(State(st): State<AppState>, RawQuery(query): RawQuery) -> Response {
    let came = st.hub.mcp_came_back(&query.unwrap_or_default()).await;
    page(said(came))
}

fn said(came: anyhow::Result<CameBack>) -> Said {
    match came {
        Ok(CameBack::SignedIn(server)) => Said {
            status: StatusCode::OK,
            title: format!("Signed in to {server}"),
            text: "Your agents can use it now. You can close this page.".into(),
        },
        Ok(CameBack::Failed { server, why }) => Said {
            status: StatusCode::BAD_REQUEST,
            title: format!("Couldn’t sign in to {server}"),
            text: format!(
                "{}. Close this page and try again in Corra.",
                sentence(&why)
            ),
        },
        Ok(CameBack::Unknown) => Said {
            status: StatusCode::BAD_REQUEST,
            title: "This sign-in is over".into(),
            text: "It was used already, or took longer than ten minutes. Close this page and start again in Corra.".into(),
        },
        Err(e) => {
            tracing::warn!("finishing a sign-in to an MCP server failed: {e:#}");
            Said {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                title: "Couldn’t finish the sign-in".into(),
                text: "Something broke in Corra, and its log says what. Close this page and try again in Corra.".into(),
            }
        }
    }
}

fn sentence(why: &str) -> String {
    let mut rest = why.chars();
    let first = rest.next().into_iter().flat_map(char::to_uppercase);
    first.chain(rest.as_str().chars()).collect()
}

fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn page(said: Said) -> Response {
    let style = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(STYLE));
    let policy = format!(
        "default-src 'none'; style-src 'sha256-{style}'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    );
    let (title, text) = (plain(&said.title), plain(&said.text));
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta name=\"color-scheme\" content=\"light dark\">\
         <link rel=\"icon\" href=\"/favicon.svg\"><title>{title}</title><style>{STYLE}</style></head>\
         <body><main><img src=\"/favicon.svg\" alt=\"Corra\" width=\"40\" height=\"40\">\
         <h1>{title}</h1><p>{text}</p></main></body></html>"
    );
    (
        said.status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
            (header::CONTENT_SECURITY_POLICY, policy),
        ],
        html,
    )
        .into_response()
}
