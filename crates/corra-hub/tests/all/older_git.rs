use std::path::Path;
use std::process::{Command, Stdio};

use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use corra_hub::hub::HubRef;
use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;

use super::access::machine;

const LOGIN: &str = "ghu_hubs-login";

async fn stand_in_for_github(repos: &Path) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let repos = repos.to_path_buf();
    let app = axum::Router::new().fallback(move |method, uri, headers, body| {
        git_backend(repos.clone(), method, uri, headers, body)
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

async fn git_backend(
    repos: std::path::PathBuf,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let login = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{LOGIN}"));
    let text = move |name: &str| {
        let value = headers.get(name).and_then(|v| v.to_str().ok());
        value.unwrap_or_default().to_string()
    };
    if text("authorization") != format!("Basic {login}") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    tokio::task::spawn_blocking(move || {
        let mut backend = Command::new("git")
            .arg("http-backend")
            .env("GIT_PROJECT_ROOT", repos)
            .env("GIT_HTTP_EXPORT_ALL", "1")
            .env("REMOTE_USER", "octocat")
            .env("REQUEST_METHOD", method.as_str())
            .env("PATH_INFO", uri.path())
            .env("QUERY_STRING", uri.query().unwrap_or_default())
            .env("CONTENT_TYPE", text("content-type"))
            .env("CONTENT_LENGTH", body.len().to_string())
            .env("HTTP_CONTENT_ENCODING", text("content-encoding"))
            .env("GIT_PROTOCOL", text("git-protocol"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut backend.stdin.take().unwrap(), &body).unwrap();
        let out = backend.wait_with_output().unwrap().stdout;
        let end = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&out[..end]).to_string();
        let kind = head
            .lines()
            .find_map(|l| l.strip_prefix("Content-Type: "))
            .unwrap_or_default();
        (
            [(header::CONTENT_TYPE, kind.to_string())],
            out[end + 4..].to_vec(),
        )
            .into_response()
    })
    .await
    .unwrap()
}

async fn git(at: &Path, token: &str, args: &[&str]) -> Result<String, String> {
    let out = tokio::process::Command::new("git")
        .arg("-c")
        .arg(format!("http.extraHeader=Authorization: Bearer {token}"))
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(at)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env_remove("GIT_CONFIG_COUNT")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await
        .unwrap();
    match out.status.success() {
        true => Ok(String::from_utf8_lossy(&out.stdout).trim().to_string()),
        false => Err(String::from_utf8_lossy(&out.stderr).to_string()),
    }
}

async fn welcomed_with(hub: &HubRef, machine: MachineId, api: u32) -> Option<String> {
    let (tx, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let mut hello = super::access::hello();
    if let RunnerMsg::Hello { info, .. } = &mut hello {
        info.runner_api = Some(api);
    }
    let connection = hub.next_id();
    hub.runner_hello(machine, connection, &tx, hello)
        .await
        .unwrap();
    hub.detach_runner(machine);
    loop {
        if let HubMsg::Welcome { git_token, .. } = heard.try_recv().unwrap() {
            return git_token;
        }
    }
}

#[tokio::test]
async fn a_machine_whose_runner_waits_for_its_update_clones_and_pushes_through_the_hub() {
    let dir = tempfile::tempdir().unwrap();
    let (repos, at) = (dir.path().join("github"), dir.path().join("machine"));
    std::fs::create_dir_all(&repos).unwrap();
    std::fs::create_dir_all(&at).unwrap();
    git(
        &repos,
        "",
        &["init", "-q", "--bare", "-b", "main", "acme/app.git"],
    )
    .await
    .unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().join("hub"),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, built.router).await.unwrap() });
    *hub.github_auth.web.lock().unwrap() = stand_in_for_github(&repos).await;
    crate::sign_in_to_github(&hub, LOGIN).await;
    let box_ = machine(&hub, "box", "modal", None).await;
    assert!(welcomed_with(&hub, box_.id, REACHES_GITHUB).await.is_none());
    let token = welcomed_with(&hub, box_.id, REACHES_GITHUB - 1).await;
    let token = token.unwrap();
    let url = format!("{url}/git/acme/app.git");

    git(&at, &token, &["clone", "-q", &url, "app"])
        .await
        .unwrap();
    let app = at.join("app");
    std::fs::write(app.join("big"), vec![7u8; 3 << 20]).unwrap();
    git(&app, &token, &["add", "."]).await.unwrap();
    git(&app, &token, &["commit", "-qm", "One"]).await.unwrap();
    git(&app, &token, &["push", "-q", "origin", "HEAD:main"])
        .await
        .unwrap();
    let pushed = git(&repos.join("acme/app.git"), "", &["rev-parse", "main"]).await;
    assert_eq!(pushed, git(&app, &token, &["rev-parse", "HEAD"]).await);

    for wrong in [
        "",
        "cg_",
        &format!("{token}0"),
        &token.replace("cg_", "cm_"),
    ] {
        assert!(git(&app, wrong, &["fetch", "-q"]).await.is_err(), "{wrong}");
    }
    let elsewhere = reqwest::Client::new()
        .get(url.replace("/git/acme/app.git", "/git/acme/app.git/settings"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(elsewhere.status(), StatusCode::FORBIDDEN);

    let gone = MachineStatus::Destroyed;
    hub.db().move_machine(box_.id, gone).await.unwrap();
    assert!(git(&app, &token, &["fetch", "-q"]).await.is_err());
}
