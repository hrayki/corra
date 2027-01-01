use std::sync::LazyLock;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use corra_proto::{MachineId, MachineStatus};

use crate::auth::AppState;
use crate::github::path_part;
use crate::hub::{Hub, hash_token};

const SENT: [&str; 4] = ["content-type", "content-encoding", "accept", "git-protocol"];
const ANSWERED: [&str; 4] = ["content-type", "cache-control", "expires", "pragma"];

static GITHUB: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .connect_timeout(crate::providers::http::CONNECTS_WITHIN)
        .tcp_keepalive(Duration::from_secs(30))
        .build()
        .expect("git http client")
});

pub(crate) async fn token_of(hub: &Hub, machine: MachineId) -> Option<String> {
    let (status, token_hash) = hub.db().machine_auth(machine).await.ok()??;
    if matches!(status, MachineStatus::Destroyed | MachineStatus::Destroying) {
        return None;
    }
    let of = format!("{machine}:{token_hash}");
    let sig = hub
        .secrets()
        .derive_hex("corra-git-token-v1", of.as_bytes());
    Some(format!("cg_{machine}_{sig}"))
}

async fn is_a_machines(hub: &Hub, sent: &str) -> bool {
    let machine = sent
        .strip_prefix("cg_")
        .and_then(|t| t.split_once('_'))
        .and_then(|(machine, _)| machine.parse().ok());
    let Some(machine) = machine else {
        return false;
    };
    let token = token_of(hub, machine).await;
    token.is_some_and(|t| hash_token(&t) == hash_token(sent))
}

fn on_github(path: &str) -> Option<String> {
    let mut parts = path.splitn(3, '/');
    let (owner, repo, rest) = (parts.next()?, parts.next()?, parts.next()?);
    let asked = ["info/refs", "git-upload-pack", "git-receive-pack"].contains(&rest);
    let repo = repo.trim_end_matches(".git");
    asked.then(|| format!("{}/{}.git/{rest}", path_part(owner), path_part(repo)))
}

fn says(status: StatusCode, why: &str) -> Response {
    (status, format!("corra: {why}\n")).into_response()
}

pub async fn relay(
    State(s): State<AppState>,
    method: Method,
    headers: HeaderMap,
    Path(path): Path<String>,
    RawQuery(query): RawQuery,
    body: Body,
) -> Response {
    let sent = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok()?.strip_prefix("Bearer "));
    if !is_a_machines(&s.hub, sent.unwrap_or_default()).await {
        return says(StatusCode::UNAUTHORIZED, "sign in with the machine's token");
    }
    let Some(path) = on_github(&path) else {
        return says(
            StatusCode::FORBIDDEN,
            "only git's smart HTTP protocol is served here",
        );
    };
    let token = match crate::github_auth::token(&s.hub).await {
        Ok(token) => token,
        Err(e) => return says(StatusCode::FORBIDDEN, &format!("{e:#}")),
    };
    let query = query.map(|q| format!("?{q}")).unwrap_or_default();
    let url = format!("{}/{path}{query}", crate::github_auth::web(&s.hub));
    let mut asked = GITHUB
        .request(method.clone(), url)
        .basic_auth("x-access-token", Some(token))
        .header(header::USER_AGENT, "git/2 corra");
    for name in SENT {
        if let Some(v) = headers.get(name) {
            asked = asked.header(name, v);
        }
    }
    if method == Method::POST {
        asked = asked.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }
    let answer = match asked.send().await {
        Ok(answer) => answer,
        Err(e) => {
            return says(
                StatusCode::BAD_GATEWAY,
                &format!("GitHub didn't answer: {e}"),
            );
        }
    };
    let status = answer.status();
    let kept: HeaderMap = ANSWERED
        .iter()
        .filter_map(|name| {
            let value = answer.headers().get(*name)?;
            Some((header::HeaderName::from_static(name), value.clone()))
        })
        .collect();
    (status, kept, Body::from_stream(answer.bytes_stream())).into_response()
}
