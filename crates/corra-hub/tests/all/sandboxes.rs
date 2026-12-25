use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use corra_hub::hub::HubRef;
use corra_hub::providers::daytona::{Daytona, Waits};
use corra_hub::providers::e2b::E2b;
use corra_hub::providers::sprites::Sprites;
use corra_hub::providers::{CreateRequest, Provider, ProviderStatus, Size, hub_tag};
use corra_proto::*;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub(crate) struct Req {
    pub(crate) method: Method,
    pub(crate) path: String,
    pub(crate) query: HashMap<String, String>,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Bytes,
}

impl Req {
    pub(crate) fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
    pub(crate) fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("")
    }
    pub(crate) fn line(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

pub(crate) type Log = Arc<Mutex<Vec<Req>>>;

pub(crate) async fn fake<F>(answer: F) -> (String, Log)
where
    F: Fn(&Req) -> Response + Send + Sync + 'static,
{
    let log: Log = Arc::default();
    let answer = Arc::new(answer);
    let seen = log.clone();
    let app = axum::Router::new().fallback(
        move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
            let answer = answer.clone();
            let seen = seen.clone();
            async move {
                let query = uri
                    .query()
                    .map(|q| {
                        url::form_urlencoded::parse(q.as_bytes())
                            .into_owned()
                            .collect()
                    })
                    .unwrap_or_default();
                let req = Req {
                    method,
                    path: uri.path().to_string(),
                    query,
                    headers,
                    body,
                };
                seen.lock().unwrap().push(req.clone());
                answer(&req)
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, log)
}

pub(crate) fn take(log: &Log) -> Vec<Req> {
    std::mem::take(&mut *log.lock().unwrap())
}

pub(crate) fn lines(reqs: &[Req]) -> Vec<String> {
    reqs.iter().map(Req::line).collect()
}

pub(crate) fn ok(v: Value) -> Response {
    (StatusCode::OK, axum::Json(v)).into_response()
}

pub(crate) fn status(code: u16, v: Value) -> Response {
    (StatusCode::from_u16(code).unwrap(), axum::Json(v)).into_response()
}

pub(crate) async fn hub(dir: &std::path::Path, secrets: &[(&str, &str)]) -> HubRef {
    let hub = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub;
    for (k, v) in secrets {
        hub.secrets().set(k, v).await.unwrap();
    }
    hub
}

fn req(name: &str, size: &str) -> CreateRequest {
    CreateRequest {
        name: name.into(),
        machine: new_id(),
        kind: "sandbox".into(),
        size: Size::parse(size),
        disk_gb: None,
        env: vec![
            ("CORRA_HUB".into(), "https://hub.example".into()),
            ("CORRA_TOKEN".into(), "cm_secret".into()),
        ],
    }
}

#[tokio::test]
async fn a_sprite_is_made_runs_the_runner_as_a_service_sleeps_and_wakes() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("sprites.token", "fm2_abc")]).await;
    let sprites: Arc<Mutex<HashMap<String, &'static str>>> = Arc::default();
    let state = sprites.clone();
    let (url, log) = fake(move |r| {
        let mut s = state.lock().unwrap();
        let parts: Vec<&str> = r.path.trim_start_matches('/').split('/').collect();
        match (r.method.as_str(), parts.as_slice()) {
            ("POST", ["v1", "sprites"]) => {
                let name = r.json()["name"].as_str().unwrap().to_string();
                s.insert(name.clone(), "running");
                status(
                    201,
                    json!({ "id": "sprite-1", "name": name, "status": "running", "backend": "sprites_2", "organization": "o",
                        "url": "https://x.sprites.app", "url_settings": { "auth": "sprite" },
                        "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z" }),
                )
            }
            ("PUT", ["v1", "sprites", _, "services", "corra-runner"]) => {
                ok(json!({ "name": "x", "service_manifest": { "generation": "16L09E" } }))
            }
            ("GET", ["v1", "sprites", _, "services", "corra-runner"]) => {
                ok(json!({ "data": { "restart": "always", "runtime": {
                    "last_exit_status": null, "restart_count": 1, "running": true, "status": "running" } } }))
            }
            ("POST", ["v1", "sprites", name, "suspend"]) => {
                s.insert(name.to_string(), "suspended");
                (
                    StatusCode::OK,
                    "{\"accepted\":\"suspend\",\"status\":\"suspending\",\"type\":\"sprite_status\"}\n{\"mode\":\"suspend\",\"status\":\"suspended\",\"type\":\"sprite_stopped\"}\n",
                )
                    .into_response()
            }
            ("POST", ["v1", "sprites", name, "start"]) => {
                s.insert(name.to_string(), "running");
                (
                    StatusCode::OK,
                    "{\"accepted\":\"start\",\"status\":\"resuming\",\"type\":\"sprite_status\"}\n{\"from\":\"suspended\",\"status\":\"running\",\"type\":\"sprite_resumed\"}\n",
                )
                    .into_response()
            }
            ("GET", ["v1", "sprites", name]) => match s.get(*name) {
                Some(st) => ok(json!({ "id": "sprite-1", "name": name, "status": st })),
                None => status(404, json!({ "error": "sprite not found" })),
            },
            ("DELETE", ["v1", "sprites", name]) => match s.remove(*name) {
                Some(_) => StatusCode::NO_CONTENT.into_response(),
                None => status(404, json!({ "error": "sprite not found" })),
            },
            _ => status(500, json!({ "error": format!("unexpected {}", r.line()) })),
        }
    })
    .await;
    let p = Sprites::with_api(&url, Duration::from_millis(5));

    let name = p
        .create(&hub, req("corra-My_App.web-a1b2c3", "4x8"))
        .await
        .unwrap();
    assert_eq!(name, "corra-my-app-web-a1b2c3");
    let reqs = take(&log);
    assert_eq!(
        lines(&reqs)[..3],
        [
            "POST /v1/sprites",
            "PUT /v1/sprites/corra-my-app-web-a1b2c3/services/corra-runner",
            "GET /v1/sprites/corra-my-app-web-a1b2c3/services/corra-runner",
        ]
    );
    assert!(
        reqs.iter()
            .all(|r| r.header("authorization") == "Bearer fm2_abc"
                && r.header("sprites-api-version") == "2026-12-01")
    );
    assert_eq!(
        reqs[0].json(),
        json!({ "name": name, "labels": [format!("corra-hub-{}", hub_tag(&hub).await)],
            "config": { "auto_idle": false, "max_cpus": 8, "max_ram_gb": 8 } })
    );
    let service = reqs[1].json();
    assert_eq!(service["restart"], "always");
    let service = &service["process"];
    assert_eq!(service["argv"][0], "bash");
    assert_eq!(service["argv"][1], "-c");
    assert!(
        service["argv"][2]
            .as_str()
            .unwrap()
            .contains("\"$CORRA_HUB/dist/runner\"")
    );
    assert_eq!(service["env"]["CORRA_TOKEN"], "cm_secret");
    assert_eq!(service["env"]["CORRA_HUB"], "https://hub.example");
    assert_eq!(service["env"]["IS_SANDBOX"], "1");
    assert_eq!(
        p.status(&hub, &name).await.unwrap(),
        ProviderStatus::Running
    );

    let slept = p.sleep(&hub, &name).await.unwrap();
    assert_eq!(slept, name);
    assert_eq!(
        p.status(&hub, &name).await.unwrap(),
        ProviderStatus::Stopped
    );
    take(&log);

    let woke = p.wake(&hub, &slept, req("ignored", "2x4")).await.unwrap();
    assert_eq!(woke, name);
    assert_eq!(
        lines(&take(&log)),
        [
            format!("POST /v1/sprites/{name}/start"),
            format!("PUT /v1/sprites/{name}/services/corra-runner"),
        ]
    );
    assert_eq!(
        p.status(&hub, &name).await.unwrap(),
        ProviderStatus::Running
    );

    p.forget(&hub, &name).await.unwrap();
    assert_eq!(p.status(&hub, &name).await.unwrap(), ProviderStatus::Gone);
    p.destroy(&hub, &name).await.unwrap();
}

#[tokio::test]
async fn a_sprite_whose_runner_dies_at_once_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("sprites.token", "fm2_abc")]).await;
    let (url, log) = fake(|r| match (r.method.as_str(), r.path.as_str()) {
        ("POST", "/v1/sprites") => {
            status(201, json!({ "name": r.json()["name"], "status": "running", "backend": "sprites_2" }))
        }
        ("PUT", _) => ok(json!({ "name": "x" })),
        ("GET", path) if path.ends_with("/logs") => (
            StatusCode::OK,
            "{\"data\":\"curl: (6) Could not resolve host: hub.example\\n\",\"stream\":\"stderr\",\"type\":\"log\"}\n{\"follow\":false,\"status\":\"complete\",\"type\":\"logs_status\"}\n",
        )
            .into_response(),
        ("GET", _) => ok(json!({ "data": { "runtime": {
            "last_exit_status": 6, "last_stop_reason": "exited", "running": false, "status": "failed" } } })),
        ("DELETE", _) => StatusCode::NO_CONTENT.into_response(),
        _ => status(500, json!({})),
    })
    .await;
    let p = Sprites::with_api(&url, Duration::from_millis(5));
    let err = p
        .create(&hub, req("corra-p-abc123", "4x8"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("exited with code 6"), "{err}");
    assert!(err.contains("Could not resolve host"), "{err}");
    assert_eq!(
        lines(&take(&log)).last().unwrap(),
        "DELETE /v1/sprites/corra-p-abc123"
    );
}

#[tokio::test]
async fn a_sprite_on_the_old_version_is_deleted_and_says_what_to_turn_on() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("sprites.token", "fm2_abc")]).await;
    let (url, log) = fake(|r| match r.method.as_str() {
        "POST" => status(201, json!({ "name": r.json()["name"], "status": "cold" })),
        "DELETE" => StatusCode::NO_CONTENT.into_response(),
        _ => status(500, json!({})),
    })
    .await;
    let p = Sprites::with_api(&url, Duration::from_millis(5));
    let err = p
        .create(&hub, req("corra-p-abc123", "4x8"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("turn on Sprites 2"), "{err}");
    assert_eq!(
        lines(&take(&log)),
        ["POST /v1/sprites", "DELETE /v1/sprites/corra-p-abc123"]
    );
}

#[tokio::test]
async fn a_sprite_that_didnt_suspend_or_start_is_an_error_though_the_answer_was_200() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("sprites.token", "fm2_abc")]).await;
    let (url, _log) = fake(|r| {
        let body = if r.path.ends_with("/suspend") {
            "{\"status\":\"suspending\",\"type\":\"sprite_status\"}\n"
        } else {
            "{\"status\":\"resuming\",\"type\":\"sprite_status\"}\n{\"type\":\"error\",\"error\":\"no capacity\",\"code\":\"unavailable\"}\n"
        };
        (StatusCode::OK, body).into_response()
    })
    .await;
    let p = Sprites::with_api(&url, Duration::from_millis(5));
    let slept = p.sleep(&hub, "s1").await.unwrap_err().to_string();
    assert!(slept.contains("stopped before it was done"), "{slept}");
    let woke = p
        .wake(&hub, "s1", req("s1", "4x8"))
        .await
        .unwrap_err()
        .to_string();
    assert!(woke.contains("no capacity"), "{woke}");
}

#[tokio::test]
async fn only_a_missing_or_deleting_sprite_counts_as_gone() {
    use corra_hub::providers::sprites::status_from;
    for (s, want) in [
        ("running", ProviderStatus::Running),
        ("starting", ProviderStatus::Running),
        ("provisioning", ProviderStatus::Running),
        ("waking", ProviderStatus::Running),
        ("warm", ProviderStatus::Stopped),
        ("cold", ProviderStatus::Stopped),
        ("suspended", ProviderStatus::Stopped),
        ("error", ProviderStatus::Stopped),
        ("something_new", ProviderStatus::Stopped),
        ("", ProviderStatus::Stopped),
        ("deleting", ProviderStatus::Gone),
        ("deleted", ProviderStatus::Gone),
        ("destroyed", ProviderStatus::Gone),
    ] {
        assert_eq!(status_from(s), want, "{s:?}");
    }

    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("sprites.token", "fm2_abc")]).await;
    let (url, _log) = fake(|r| match r.path.as_str() {
        "/v1/sprites/broken" => ok(json!({ "name": "broken", "status": "error" })),
        "/v1/sprites/going" => ok(json!({ "name": "going", "status": "deleting" })),
        _ => status(404, json!({ "error": "sprite not found" })),
    })
    .await;
    let p = Sprites::with_api(&url, Duration::from_millis(5));
    assert_eq!(
        p.status(&hub, "broken").await.unwrap(),
        ProviderStatus::Stopped
    );
    assert_eq!(p.status(&hub, "going").await.unwrap(), ProviderStatus::Gone);
    assert_eq!(
        p.status(&hub, "missing").await.unwrap(),
        ProviderStatus::Gone
    );
}

fn sandbox_reply(r: &Req, field: &str) -> Response {
    match r.path.rsplit('/').next().unwrap_or_default() {
        "page" => (StatusCode::OK, "<html>down for maintenance</html>").into_response(),
        "missing" => status(404, json!({ "message": "not found" })),
        id => ok(json!({ "id": id, field: id })),
    }
}

#[tokio::test]
async fn only_a_missing_or_ended_sandbox_counts_as_gone() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(
        dir.path(),
        &[("daytona.api_key", "dtn_key"), ("e2b.api_key", "e2b_key")],
    )
    .await;
    let (daytona, _) = fake(|r| sandbox_reply(r, "status")).await;
    let daytona = Daytona::with_api(&daytona, quick_waits());
    let (e2b, _) = fake(|r| sandbox_reply(r, "state")).await;
    let e2b = E2b::with_api(&e2b, &e2b);
    for (provider, id, want) in [
        (
            &daytona as &dyn Provider,
            "running",
            Some(ProviderStatus::Running),
        ),
        (&daytona, "booting", Some(ProviderStatus::Running)),
        (&daytona, "paused", Some(ProviderStatus::Stopped)),
        (&daytona, "stopped", Some(ProviderStatus::Stopped)),
        (&daytona, "deleting", Some(ProviderStatus::Gone)),
        (&daytona, "deleted", Some(ProviderStatus::Gone)),
        (&daytona, "failed", Some(ProviderStatus::Gone)),
        (&daytona, "lost", Some(ProviderStatus::Gone)),
        (&daytona, "missing", Some(ProviderStatus::Gone)),
        (&daytona, "migrating", None),
        (&daytona, "page", None),
        (&e2b, "running", Some(ProviderStatus::Running)),
        (&e2b, "paused", Some(ProviderStatus::Stopped)),
        (&e2b, "missing", Some(ProviderStatus::Gone)),
        (&e2b, "snapshotting", None),
        (&e2b, "page", None),
    ] {
        let got = provider.status(&hub, id).await;
        assert_eq!(got.as_ref().ok(), want.as_ref(), "{id}: {got:?}");
    }
}

#[tokio::test]
async fn sprites_retries_while_a_sprite_is_waking_and_lists_only_this_hubs() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("sprites.token", "fm2_abc")]).await;
    let ours = format!("corra-hub-{}", hub_tag(&hub).await);
    let tries = Arc::new(Mutex::new(0));
    let t = tries.clone();
    let label = ours.clone();
    let (url, log) = fake(move |r| match r.path.as_str() {
        "/v1/sprites/s1" => {
            let mut n = t.lock().unwrap();
            *n += 1;
            if *n == 1 {
                status(
                    503,
                    json!({ "error": "sprite_starting", "sprite_id": "s1", "message": "starting", "retry_after_seconds": 1 }),
                )
            } else {
                ok(json!({ "name": "s1", "status": "running" }))
            }
        }
        "/v1/sprites" if !r.query.contains_key("continuation_token") => ok(json!({
            "sprites": [
                { "name": "corra-a", "status": "running", "labels": [label] },
                { "name": "corra-b", "status": "cold", "labels": ["corra-hub-someoneelse"] },
                { "name": "corra-c", "status": "warm" }
            ],
            "has_more": true,
            "next_continuation_token": "page2"
        })),
        "/v1/sprites" => ok(json!({
            "sprites": [{ "name": "corra-d", "status": "cold", "labels": ["x", label] }],
            "has_more": false,
            "next_continuation_token": null
        })),
        _ => status(500, json!({})),
    })
    .await;
    let p = Sprites::with_api(&url, Duration::from_millis(5));
    assert_eq!(p.status(&hub, "s1").await.unwrap(), ProviderStatus::Running);
    assert_eq!(*tries.lock().unwrap(), 2);
    take(&log);
    assert_eq!(p.running(&hub).await.unwrap(), ["corra-a", "corra-d"]);
    let reqs = take(&log);
    assert_eq!(reqs[0].query["prefix"], "corra-");
    assert_eq!(reqs[1].query["continuation_token"], "page2");
}

fn quick_waits() -> Waits {
    Waits {
        poll: Duration::from_millis(5),
        image: Duration::from_secs(10),
        sandbox: Duration::from_secs(10),
    }
}

const DAYTONA_CREATE_FIELDS: &[&str] = &[
    "cores_max",
    "cpu",
    "cpu_arch",
    "cpu_type",
    "create_timeout_seconds",
    "desktop",
    "disk_max_mib",
    "disk_mib",
    "env",
    "idempotency_key",
    "identity",
    "identity_tokens",
    "image",
    "kvm",
    "labels",
    "lifecycle_policy",
    "memory_max_mib",
    "memory_mib",
    "name",
    "network_policy",
    "persistent",
    "ports",
    "region_id",
    "secrets",
    "spot",
    "user",
    "volumes",
    "wait_seconds",
];

fn daytona_cloud(
    builds: Arc<Mutex<u32>>,
    base: Arc<Mutex<String>>,
    tag: String,
) -> impl Fn(&Req) -> Response + Send + Sync + 'static {
    let sandboxes: Arc<Mutex<HashMap<String, &'static str>>> = Arc::default();
    let images: Arc<Mutex<u32>> = Arc::default();
    move |r: &Req| {
        let mut s = sandboxes.lock().unwrap();
        let parts: Vec<&str> = r.path.trim_start_matches('/').split('/').collect();
        match (r.method.as_str(), parts.as_slice()) {
            ("POST", ["images"]) => {
                *builds.lock().unwrap() += 1;
                status(202, json!({ "id": "img_1", "status": "pending" }))
            }
            ("GET", ["images", "img_1"]) => {
                let mut polls = images.lock().unwrap();
                *polls += 1;
                ok(
                    json!({ "id": "img_1", "status": if *polls < 2 { "building" } else { "ready" } }),
                )
            }
            ("POST", ["sandboxes"]) => {
                let sent = r.json();
                let unknown: Vec<&String> = sent
                    .as_object()
                    .unwrap()
                    .keys()
                    .filter(|k| !DAYTONA_CREATE_FIELDS.contains(&k.as_str()))
                    .collect();
                if !unknown.is_empty() {
                    return status(
                        422,
                        json!({ "code": "INVALID_REQUEST", "message": format!("unknown field {unknown:?}") }),
                    );
                }
                s.insert("sb-1".into(), "pending");
                status(
                    202,
                    json!({ "id": "sb-1", "name": r.json()["name"], "status": "pending",
                        "toolbox_proxy_url": format!("{}/toolbox", base.lock().unwrap()),
                        "access_token": null, "wait_cap_seconds": 3 }),
                )
            }
            ("GET", ["sandboxes", "search"]) => status(
                501,
                json!({ "code": "SEARCH_NOT_CONFIGURED", "message": "Sandbox search is not enabled" }),
            ),
            ("GET", ["sandboxes"]) => ok(json!({
                "next_cursor": null,
                "sandboxes": [
                    { "id": "sb-1", "status": "running", "labels": { "corra-hub": tag } },
                    { "id": "sb-other", "status": "running", "labels": { "corra-hub": "another-hub" } },
                ]
            })),
            ("GET", ["sandboxes", id]) => match s.get(*id).copied() {
                None => status(
                    404,
                    json!({ "code": "NOT_FOUND", "message": "Sandbox not found", "source": "api" }),
                ),
                Some(st) => {
                    let next = match (st, r.query.get("wait").map(String::as_str)) {
                        ("pending", Some("running")) => "running",
                        ("starting", Some("running")) => "running",
                        ("stopping", Some("stopped")) => "stopped",
                        (st, _) => st,
                    };
                    s.insert(id.to_string(), next);
                    ok(json!({ "id": id, "status": next, "class": "linux",
                        "toolbox_proxy_url": format!("{}/toolbox", base.lock().unwrap()) }))
                }
            },
            ("POST", ["sandboxes", id, "stop"]) => {
                s.insert(id.to_string(), "stopping");
                status(202, json!({ "id": id, "status": "stopping" }))
            }
            ("POST", ["sandboxes", id, "start"]) => {
                s.insert(id.to_string(), "starting");
                status(202, json!({ "id": id, "status": "starting" }))
            }
            ("DELETE", ["sandboxes", id]) => match s.remove(*id) {
                Some(_) => status(202, json!({ "id": id, "status": "deleting" })),
                None => status(
                    404,
                    json!({ "code": "NOT_FOUND", "message": "Sandbox not found" }),
                ),
            },
            ("POST", ["toolbox", id, "processes"]) => status(
                201,
                json!({ "id": "p1", "kind": "exec", "state": "running", "pid": 42, "tag": "corra-runner",
                    "createdAt": "2026-12-01T00:00:00Z", "cwd": "/root", "keepLogs": "until_cleanup", "name": null, "sandbox": id }),
            ),
            _ => status(500, json!({ "code": "UNEXPECTED", "message": r.line() })),
        }
    }
}

#[tokio::test]
async fn a_daytona_sandbox_is_built_from_the_base_image_stopped_and_started() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("daytona.api_key", "dtn_key")]).await;
    let builds = Arc::new(Mutex::new(0));
    let base = Arc::new(Mutex::new(String::new()));
    let (url, log) = fake(daytona_cloud(
        builds.clone(),
        base.clone(),
        hub_tag(&hub).await,
    ))
    .await;
    *base.lock().unwrap() = url.clone();
    hub.secrets().set("daytona.api_url", &url).await.unwrap();
    let p = Daytona::with_api("http://127.0.0.1:1", quick_waits());

    let r = req("corra-web-a1b2c3", "4x8");
    let machine = r.machine;
    let id = p.create(&hub, r).await.unwrap();
    assert_eq!(id, "sb-1");
    let reqs = take(&log);
    assert_eq!(
        lines(&reqs),
        [
            "POST /images",
            "GET /images/img_1",
            "GET /images/img_1",
            "POST /sandboxes",
            "GET /sandboxes/sb-1",
            "POST /toolbox/sb-1/processes",
        ]
    );
    assert!(
        reqs.iter()
            .all(|r| r.header("authorization") == "Bearer dtn_key")
    );
    let image = reqs[0].json();
    assert_eq!(image["dockerfile"], corra_hub::providers::BASE_DOCKERFILE);
    assert!(image["name"].as_str().unwrap().starts_with("corra-base-"));
    assert_eq!(reqs[1].query["wait"], "ready");
    let made = reqs[3].json();
    assert_eq!(made["image"], "img_1");
    assert_eq!(made["persistent"], true);
    assert_eq!(made["cores_max"], 2.0);
    assert_eq!(made["memory_max_mib"], 8192);
    assert_eq!(
        made["labels"],
        json!({ "corra-hub": hub_tag(&hub).await, "corra-machine": machine.to_string() })
    );
    assert_eq!(
        made["lifecycle_policy"],
        json!({ "timeout_seconds": 86400, "on_timeout": "stop", "idle_expiry_seconds": -1 })
    );
    assert!(made.get("env").is_none());
    assert_eq!(reqs[4].query["wait"], "running");
    let process = reqs[5].json();
    assert_eq!(process["kind"], "exec");
    assert_eq!(process["argv"][0], "bash");
    assert_eq!(process["env"]["CORRA_TOKEN"], "cm_secret");
    assert_eq!(p.status(&hub, &id).await.unwrap(), ProviderStatus::Running);

    p.create(&hub, req("corra-web-d4e5f6", "1x2"))
        .await
        .unwrap();
    let reqs = take(&log);
    assert_eq!(*builds.lock().unwrap(), 1, "{:?}", lines(&reqs));
    assert_eq!(reqs[1].line(), "POST /sandboxes");
    assert_eq!(reqs[1].json()["cores_max"], 0.5);
    assert_eq!(reqs[1].json()["memory_max_mib"], 2048);

    let slept = p.sleep(&hub, &id).await.unwrap();
    assert_eq!(slept, id);
    assert_eq!(
        lines(&take(&log)),
        ["POST /sandboxes/sb-1/stop", "GET /sandboxes/sb-1"]
    );
    assert_eq!(p.status(&hub, &id).await.unwrap(), ProviderStatus::Stopped);
    take(&log);

    assert_eq!(p.wake(&hub, &slept, req("x", "4x8")).await.unwrap(), id);
    assert_eq!(
        lines(&take(&log)),
        [
            "POST /sandboxes/sb-1/start",
            "GET /sandboxes/sb-1",
            "POST /toolbox/sb-1/processes"
        ]
    );

    assert_eq!(p.running(&hub).await.unwrap(), ["sb-1"]);
    assert_eq!(
        lines(&take(&log)),
        ["GET /sandboxes/search", "GET /sandboxes"]
    );

    p.forget(&hub, &id).await.unwrap();
    assert_eq!(p.status(&hub, &id).await.unwrap(), ProviderStatus::Gone);
    p.destroy(&hub, &id).await.unwrap();
}

#[tokio::test]
async fn a_daytona_sandbox_that_fails_to_boot_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("daytona.api_key", "dtn_key")]).await;
    let (url, log) = fake(|r| match (r.method.as_str(), r.path.as_str()) {
        ("POST", "/images") => status(202, json!({ "id": "img_1", "status": "ready" })),
        ("GET", "/images/img_1") => ok(json!({ "id": "img_1", "status": "ready" })),
        ("POST", "/sandboxes") => status(202, json!({ "id": "sb-9", "status": "pending" })),
        ("GET", "/sandboxes/sb-9") => {
            ok(json!({ "id": "sb-9", "status": "failed", "error": "no capacity in us-east" }))
        }
        ("DELETE", "/sandboxes/sb-9") => status(202, json!({ "id": "sb-9", "status": "deleting" })),
        _ => status(500, json!({})),
    })
    .await;
    let p = Daytona::with_api(&url, quick_waits());
    let err = p
        .create(&hub, req("corra-p-abc123", "4x8"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("failed: no capacity in us-east"), "{err}");
    assert_eq!(lines(&take(&log)).last().unwrap(), "DELETE /sandboxes/sb-9");
}

#[tokio::test]
async fn daytona_waits_long_for_an_image_build_and_briefly_for_a_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("daytona.api_key", "dtn_key")]).await;
    let polls = Arc::new(Mutex::new(0u32));
    let seen = polls.clone();
    let (url, log) = fake(move |r| match (r.method.as_str(), r.path.as_str()) {
        ("POST", "/images") => status(202, json!({ "id": "img_1", "status": "pending" })),
        ("GET", "/images/img_1") => {
            let mut n = seen.lock().unwrap();
            *n += 1;
            ok(json!({ "id": "img_1", "status": if *n < 40 { "building" } else { "ready" } }))
        }
        ("POST", "/sandboxes/sb-1/start") => {
            status(202, json!({ "id": "sb-1", "status": "starting" }))
        }
        ("GET", "/sandboxes/sb-1") => ok(json!({ "id": "sb-1", "status": "starting" })),
        _ => status(500, json!({})),
    })
    .await;
    let p = Daytona::with_api(
        &url,
        Waits {
            poll: Duration::from_millis(1),
            image: Duration::from_secs(30),
            sandbox: Duration::from_millis(20),
        },
    );

    assert_eq!(p.base_image(&hub).await.unwrap(), "img_1");
    assert_eq!(*polls.lock().unwrap(), 40);

    let err = tokio::time::timeout(
        Duration::from_secs(5),
        p.wake(&hub, "sb-1", req("corra-p-abc123", "4x8")),
    )
    .await
    .expect("the sandbox wait is the short one")
    .unwrap_err()
    .to_string();
    assert!(err.contains("didn't become running in time"), "{err}");
    let waits: Vec<String> = take(&log)
        .iter()
        .filter(|r| r.line() == "GET /sandboxes/sb-1")
        .map(|r| r.query["timeout_ms"].clone())
        .collect();
    assert!(!waits.is_empty());
    assert!(waits.iter().all(|t| t == "1000"), "{waits:?}");
}

#[tokio::test]
async fn daytona_lists_this_hubs_sandboxes_through_search() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("daytona.api_key", "dtn_key")]).await;
    let tag = hub_tag(&hub).await;
    let t = tag.clone();
    let (url, log) = fake(move |r| match r.query.get("cursor") {
        None => ok(json!({
            "next_cursor": "c2",
            "sandboxes": [
                { "id": "a", "status": "running", "labels": { "corra-hub": t } },
                { "id": "b", "status": "deleted", "labels": { "corra-hub": t } },
            ],
            "total": 3, "total_relation": "eq"
        })),
        Some(_) => ok(json!({
            "next_cursor": null,
            "sandboxes": [{ "id": "c", "status": "stopped", "labels": { "corra-hub": t, "x": "y" } }],
            "total": 3, "total_relation": "eq"
        })),
    })
    .await;
    let p = Daytona::with_api(&url, quick_waits());
    assert_eq!(p.running(&hub).await.unwrap(), ["a", "c"]);
    let reqs = take(&log);
    assert_eq!(reqs[0].path, "/sandboxes/search");
    assert_eq!(
        serde_json::from_str::<Value>(&reqs[0].query["labels"]).unwrap(),
        json!({ "corra-hub": tag })
    );
    assert_eq!(reqs[1].query["cursor"], "c2");
}

fn connect_frames(frames: &[(u8, Value)]) -> Vec<u8> {
    let mut out = vec![];
    for (flags, v) in frames {
        let body = serde_json::to_vec(v).unwrap();
        out.push(*flags);
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
    }
    out
}

fn e2b_cloud(
    start: Vec<u8>,
    unresponsive_once: bool,
) -> impl Fn(&Req) -> Response + Send + Sync + 'static {
    let sandboxes: Arc<Mutex<HashMap<String, &'static str>>> = Arc::default();
    let refused = Arc::new(Mutex::new(!unresponsive_once));
    move |r: &Req| {
        let mut s = sandboxes.lock().unwrap();
        let parts: Vec<&str> = r.path.trim_start_matches('/').split('/').collect();
        let sandbox = |id: &str, token: &str| {
            json!({ "templateID": "rki5dems9wqfm4r03t7g", "sandboxID": id, "clientID": "6532622b",
                "envdVersion": "0.2.0", "envdAccessToken": token, "domain": null })
        };
        match (r.method.as_str(), parts.as_slice()) {
            ("POST", ["v2", "sandboxes"]) => {
                s.insert("isb1".into(), "running");
                status(201, sandbox("isb1", "tok-1"))
            }
            ("POST", ["process.Process", "Start"]) => (
                StatusCode::OK,
                [("content-type", "application/connect+json")],
                start.clone(),
            )
                .into_response(),
            ("POST", ["sandboxes", id, "pause"]) => match s.get(*id).copied() {
                Some("paused") => status(
                    409,
                    json!({ "code": 409, "message": "Sandbox is already paused" }),
                ),
                Some(_) => {
                    s.insert(id.to_string(), "paused");
                    StatusCode::NO_CONTENT.into_response()
                }
                None => status(404, json!({ "code": 404, "message": "not found" })),
            },
            ("POST", ["v2", "sandboxes", id, "connect"]) => {
                let mut refused = refused.lock().unwrap();
                if !*refused {
                    *refused = true;
                    return status(
                        409,
                        json!({ "code": 409, "message": "the guest agent didn't answer",
                            "error_code": "sandbox_snapshot_guest_agent_unresponsive" }),
                    );
                }
                s.insert(id.to_string(), "running");
                status(201, sandbox(id, "tok-2"))
            }
            ("GET", ["sandboxes", id]) => match s.get(*id) {
                Some(st) => ok(json!({ "sandboxID": id, "templateID": "base", "state": st,
                    "startedAt": "2026-12-01T00:00:00Z", "endAt": "2026-12-02T00:00:00Z",
                    "cpuCount": 2, "memoryMB": 512, "diskSizeMB": 10240, "envdVersion": "0.2.0" })),
                None => status(404, json!({ "code": 404, "message": "sandbox not found" })),
            },
            ("DELETE", ["sandboxes", id]) => match s.remove(*id) {
                Some(_) => StatusCode::NO_CONTENT.into_response(),
                None => status(404, json!({ "code": 404, "message": "sandbox not found" })),
            },
            _ => status(500, json!({ "code": 500, "message": r.line() })),
        }
    }
}

#[tokio::test]
async fn an_e2b_sandbox_starts_the_runner_through_envd_pauses_and_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("e2b.api_key", "e2b_key")]).await;
    let started = connect_frames(&[
        (0, json!({ "event": { "keepalive": {} } })),
        (0, json!({ "event": { "start": { "pid": 7 } } })),
    ]);
    let (url, log) = fake(e2b_cloud(started, true)).await;
    let p = E2b::with_api(&url, &url);

    let r = req("corra-web-a1b2c3", "4x8");
    let machine = r.machine;
    let id = p.create(&hub, r).await.unwrap();
    assert_eq!(id, "isb1");
    let reqs = take(&log);
    assert_eq!(
        lines(&reqs),
        ["POST /v2/sandboxes", "POST /process.Process/Start"]
    );
    assert_eq!(reqs[0].header("x-api-key"), "e2b_key");
    let made = reqs[0].json();
    assert_eq!(made["templateID"], "base");
    assert_eq!(made["timeout"], 86400);
    assert_eq!(made["autoPause"], true);
    assert_eq!(
        made["metadata"],
        json!({ "corra-hub": hub_tag(&hub).await, "corra-machine": machine.to_string() })
    );
    assert_eq!(made["envVars"]["CORRA_TOKEN"], "cm_secret");
    assert_eq!(made["envVars"]["IS_SANDBOX"], "1");
    assert!(made.get("cpuCount").is_none());

    let start = &reqs[1];
    assert_eq!(start.header("content-type"), "application/connect+json");
    assert_eq!(start.header("connect-protocol-version"), "1");
    assert_eq!(start.header("x-access-token"), "tok-1");
    assert_eq!(start.header("e2b-sandbox-id"), "isb1");
    assert_eq!(start.header("e2b-sandbox-port"), "49983");
    assert_eq!(start.header("authorization"), "Basic cm9vdDo=");
    assert!(start.header("connect-timeout-ms").is_empty());
    assert_eq!(start.body[0], 0);
    let len = u32::from_be_bytes(start.body[1..5].try_into().unwrap()) as usize;
    assert_eq!(start.body.len(), 5 + len);
    let msg: Value = serde_json::from_slice(&start.body[5..]).unwrap();
    assert_eq!(msg["process"]["cmd"], "/bin/bash");
    assert_eq!(msg["process"]["args"][0], "-c");
    assert_eq!(msg["tag"], "corra-runner");
    assert_eq!(p.status(&hub, &id).await.unwrap(), ProviderStatus::Running);

    assert_eq!(p.sleep(&hub, &id).await.unwrap(), id);
    assert_eq!(p.sleep(&hub, &id).await.unwrap(), id);
    assert_eq!(p.status(&hub, &id).await.unwrap(), ProviderStatus::Stopped);
    take(&log);

    assert_eq!(p.wake(&hub, &id, req("x", "4x8")).await.unwrap(), id);
    let reqs = take(&log);
    assert_eq!(
        lines(&reqs),
        [
            "POST /v2/sandboxes/isb1/connect",
            "POST /v2/sandboxes/isb1/connect",
            "POST /process.Process/Start"
        ]
    );
    assert_eq!(reqs[0].json(), json!({ "timeout": 86400 }));
    assert_eq!(reqs[1].json(), json!({ "timeout": 86400, "memory": false }));
    assert_eq!(reqs[2].header("x-access-token"), "tok-2");

    p.forget(&hub, &id).await.unwrap();
    assert_eq!(p.status(&hub, &id).await.unwrap(), ProviderStatus::Gone);
    p.destroy(&hub, &id).await.unwrap();
}

#[tokio::test]
async fn an_e2b_team_on_a_shorter_plan_gets_its_longest_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("e2b.api_key", "e2b_key")]).await;
    let started = connect_frames(&[(0, json!({ "event": { "start": { "pid": 7 } } }))]);
    let cloud = e2b_cloud(started, false);
    let (url, log) = fake(move |r: &Req| {
        let asks =
            r.method == Method::POST && (r.path == "/v2/sandboxes" || r.path.ends_with("/connect"));
        if asks && r.json()["timeout"].as_u64() > Some(3600) {
            return status(
                400,
                json!({ "code": 400, "message": "Timeout cannot be greater than 1 hours" }),
            );
        }
        cloud(r)
    })
    .await;
    let p = E2b::with_api(&url, &url);
    assert_eq!(p.max_lifetime(), Some(Duration::from_secs(86400)));

    let id = p
        .create(&hub, req("corra-web-a1b2c3", "4x8"))
        .await
        .unwrap();
    assert_eq!(p.max_lifetime(), Some(Duration::from_secs(3600)));
    let reqs = take(&log);
    assert_eq!(
        lines(&reqs),
        [
            "POST /v2/sandboxes",
            "POST /v2/sandboxes",
            "POST /process.Process/Start"
        ]
    );
    assert_eq!(reqs[1].json()["timeout"], 3600);
    assert_eq!(reqs[1].json()["autoPause"], true);

    p.sleep(&hub, &id).await.unwrap();
    take(&log);
    assert_eq!(p.wake(&hub, &id, req("x", "4x8")).await.unwrap(), id);
    let reqs = take(&log);
    assert_eq!(
        lines(&reqs),
        [
            "POST /v2/sandboxes/isb1/connect",
            "POST /v2/sandboxes/isb1/connect",
            "POST /process.Process/Start"
        ]
    );
    assert_eq!(reqs[1].json(), json!({ "timeout": 3600 }));
}

#[tokio::test]
async fn an_e2b_sandbox_that_refuses_to_pause_is_not_taken_as_asleep() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("e2b.api_key", "e2b_key")]).await;
    let (url, log) = fake(|r: &Req| match (r.method.as_str(), r.path.as_str()) {
        ("POST", "/sandboxes/isb1/pause") => status(
            409,
            json!({ "code": 409, "message": "Sandbox 'isb1' was resumed while it was being paused, please retry" }),
        ),
        ("GET", "/sandboxes/isb1") => ok(json!({ "sandboxID": "isb1", "state": "running" })),
        _ => status(500, json!({ "code": 500, "message": r.line() })),
    })
    .await;
    let p = E2b::with_api(&url, &url);
    let err = p.sleep(&hub, "isb1").await.unwrap_err().to_string();
    assert!(err.contains("resumed while it was being paused"), "{err}");
    assert_eq!(
        lines(&take(&log)),
        ["POST /sandboxes/isb1/pause", "GET /sandboxes/isb1"]
    );
}

#[tokio::test]
async fn an_e2b_runner_that_fails_to_start_takes_its_sandbox_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(
        dir.path(),
        &[
            ("e2b.api_key", "e2b_key"),
            ("e2b.template", "my-big-template"),
        ],
    )
    .await;
    let failed = connect_frames(&[(
        2,
        json!({ "error": { "code": "permission_denied", "message": "user root not allowed" } }),
    )]);
    let (url, log) = fake(e2b_cloud(failed, false)).await;
    let p = E2b::with_api(&url, &url);
    let err = p
        .create(&hub, req("corra-p-abc123", "4x8"))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("user root not allowed (permission_denied)"),
        "{err}"
    );
    let reqs = take(&log);
    assert_eq!(reqs[0].json()["templateID"], "my-big-template");
    assert_eq!(reqs.last().unwrap().line(), "DELETE /sandboxes/isb1");
}

#[tokio::test]
async fn e2b_reaches_its_api_and_sandboxes_on_a_saved_domain() {
    use corra_hub::providers::e2b::{domain_of, envd_host};
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("e2b.api_key", "e2b_key")]).await;
    let save = |value: &str| {
        corra_hub::calls::exec_call(
            &hub,
            corra_proto::app::AppCall::SetSecret {
                name: "e2b.domain".into(),
                value: value.into(),
            },
        )
    };
    for bad in [
        "http://e2b.corra.test",
        "ftp://e2b.corra.test",
        "e2b.corra.test/api",
        "https://e2b.corra.test/api/",
        "e2b.corra.test:8443",
        "localhost",
        "-e2b.corra.test",
        "e2b corra.test",
        "e2b..corra.test",
    ] {
        let err = save(bad).await.unwrap_err().to_string();
        assert!(
            err.contains("give a domain like e2b.example.com"),
            "{bad}: {err}"
        );
    }
    assert!(hub.secrets().get("e2b.domain").await.unwrap().is_none());
    assert_eq!(
        domain_of(" https://E2B.Corra.test/ ").as_deref(),
        Ok("e2b.corra.test")
    );
    assert_eq!(envd_host("e2b.app", "isb1"), "sandbox.e2b.app");
    assert_eq!(
        envd_host("e2b.corra.test", "isb1"),
        "49983-isb1.e2b.corra.test"
    );
    save("https://E2B.Corra.test/").await.unwrap();

    let started = connect_frames(&[(0, json!({ "event": { "start": { "pid": 7 } } }))]);
    let (url, log) = fake(e2b_cloud(started.clone(), false)).await;
    let addr: std::net::SocketAddr = url.trim_start_matches("http://").parse().unwrap();
    let client = reqwest::Client::builder()
        .resolve("api.e2b.corra.test", addr)
        .resolve("49983-isb1.e2b.corra.test", addr)
        .build()
        .unwrap();
    let p = E2b::with_client(client, "http");
    assert_eq!(
        p.create(&hub, req("corra-web-a1b2c3", "4x8"))
            .await
            .unwrap(),
        "isb1"
    );
    assert_eq!(
        p.status(&hub, "isb1").await.unwrap(),
        ProviderStatus::Running
    );
    let hosts: Vec<(String, String)> = take(&log)
        .iter()
        .map(|r| (r.line(), r.header("host").to_string()))
        .collect();
    assert_eq!(
        hosts,
        [
            ("POST /v2/sandboxes".into(), "api.e2b.corra.test".into()),
            (
                "POST /process.Process/Start".into(),
                "49983-isb1.e2b.corra.test".into()
            ),
            ("GET /sandboxes/isb1".into(), "api.e2b.corra.test".into()),
        ]
    );

    let (url, log) = fake(move |r| match (r.method.as_str(), r.path.as_str()) {
        ("POST", "/v2/sandboxes") => status(
            201,
            json!({ "sandboxID": "isb2", "envdAccessToken": "tok", "domain": "sbx.elsewhere.test" }),
        ),
        ("POST", "/process.Process/Start") => (
            StatusCode::OK,
            [("content-type", "application/connect+json")],
            started.clone(),
        )
            .into_response(),
        _ => status(500, json!({ "message": r.line() })),
    })
    .await;
    let addr: std::net::SocketAddr = url.trim_start_matches("http://").parse().unwrap();
    let client = reqwest::Client::builder()
        .resolve("api.e2b.corra.test", addr)
        .resolve("49983-isb2.sbx.elsewhere.test", addr)
        .build()
        .unwrap();
    let p = E2b::with_client(client, "http");
    assert_eq!(
        p.create(&hub, req("corra-web-d4e5f6", "4x8"))
            .await
            .unwrap(),
        "isb2"
    );
    let start = take(&log).pop().unwrap();
    assert_eq!(start.line(), "POST /process.Process/Start");
    assert_eq!(start.header("host"), "49983-isb2.sbx.elsewhere.test");
}

#[tokio::test]
async fn e2b_lists_this_hubs_sandboxes_page_by_page() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("e2b.api_key", "e2b_key")]).await;
    let (url, log) = fake(|r| match r.query.get("nextToken") {
        None => (
            StatusCode::OK,
            [("X-Next-Token", "n2")],
            axum::Json(json!([{ "sandboxID": "a", "state": "running" }, { "sandboxID": "b", "state": "paused" }])),
        )
            .into_response(),
        Some(_) => ok(json!([{ "sandboxID": "c", "state": "running" }])),
    })
    .await;
    let p = E2b::with_api(&url, &url);
    assert_eq!(p.running(&hub).await.unwrap(), ["a", "b", "c"]);
    let reqs = take(&log);
    assert_eq!(reqs[0].path, "/v2/sandboxes");
    assert_eq!(
        reqs[0].query["metadata"],
        format!("corra-hub={}", hub_tag(&hub).await)
    );
    assert_eq!(reqs[1].query["nextToken"], "n2");
}

#[tokio::test]
async fn the_boot_script_fetches_the_runner_with_the_machine_token_and_runs_it() {
    let home = tempfile::tempdir().unwrap();
    let (url, log) = fake(|r| {
        if r.path == "/dist/runner" && r.header("authorization") == "Bearer cm_secret" {
            (
                StatusCode::OK,
                "#!/bin/sh\necho \"$CORRA_TOKEN $0\" > \"$HOME/ran\"\n",
            )
                .into_response()
        } else {
            StatusCode::UNAUTHORIZED.into_response()
        }
    })
    .await;
    let script = corra_hub::providers::RUNNER_ONCE_SCRIPT;
    let out = tokio::process::Command::new("bash")
        .arg("-c")
        .arg(script)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", home.path())
        .env("CORRA_HUB", &url)
        .env("CORRA_TOKEN", "cm_secret")
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ran = std::fs::read_to_string(home.path().join("ran")).unwrap();
    assert_eq!(
        ran.trim(),
        format!(
            "cm_secret {}",
            home.path().join(".local/bin/corra-runner").display()
        )
    );
    assert_eq!(lines(&take(&log)), ["GET /dist/runner"]);
}

#[tokio::test]
async fn two_boot_scripts_at_once_leave_one_runner() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let home = tempfile::tempdir().unwrap();
    let at = |name: &str| home.path().join(name);
    let path = std::env::var("PATH").unwrap();
    std::fs::create_dir(at("bin")).unwrap();
    for (name, script) in [
        (
            "curl",
            "#!/bin/sh\necho curl >\"$HOME/events\"\nread go <\"$HOME/gate\"\nwhile [ \"$1\" != -o ]; do shift; done\ncp \"$(command -v bash)\" \"$2\"\n",
        ),
        (
            "flock",
            "#!/bin/sh\necho flock >\"$HOME/events\"\nPATH=\"$REAL_PATH\" exec flock \"$@\"\n",
        ),
    ] {
        std::fs::write(at("bin").join(name), script).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(at("bin").join(name), mode).unwrap();
    }
    let made = std::process::Command::new("mkfifo")
        .args([at("events"), at("gate")])
        .status()
        .unwrap();
    assert!(made.success());
    let open = || {
        let mut o = tokio::net::unix::pipe::OpenOptions::new();
        o.read_write(true);
        o
    };
    let events = open().open_receiver(at("events")).unwrap();
    let mut events = tokio::io::BufReader::new(events).lines();
    let mut gate = open().open_sender(at("gate")).unwrap();
    let start = || {
        tokio::process::Command::new("bash")
            .args(["-c", corra_hub::providers::RUNNER_ONCE_SCRIPT])
            .env_clear()
            .env("PATH", format!("{}:{path}", at("bin").display()))
            .env("REAL_PATH", &path)
            .env("HOME", home.path())
            .env("CORRA_HUB", "http://127.0.0.1:1")
            .env("CORRA_TOKEN", "cm_secret")
            .stdin(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    };
    let mut first = start();
    while events.next_line().await.unwrap().as_deref() != Some("curl") {}
    let mut second = start();
    events.next_line().await.unwrap();
    gate.write_all(b"go\ngo\n").await.unwrap();
    let _stdin = second.stdin.take();
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), second.wait())
        .await
        .expect("the second script started a runner too");
    assert!(ended.unwrap().success());
    assert!(first.try_wait().unwrap().is_none());
}

#[tokio::test]
async fn provider_keys_are_checked_before_they_are_saved() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[]).await;
    let check = |n: &str, v: &str| hub.providers().check_credential(n, v);
    assert!(check("e2b.api_key", "e2b_53ae1fed82754c17ad8077fbc8bcdd90").is_ok());
    let err = check("e2b.api_key", "53ae1fed-8275-4c17-ad80-77fbc8bcdd90")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("starts with e2b_") && !err.contains("e2b.api_key"),
        "{err}"
    );
    assert!(check("sprites.token", "fm2_lJPECAAAAAAAAMN").is_ok());
    assert!(check("sprites.token", "my-org/1234/tok-id/secret").is_ok());
    assert!(check("sprites.token", "just-a-word").is_err());
    assert!(check("daytona.api_url", "https://daytona.internal:3000/api").is_ok());
    assert!(check("daytona.api_url", "api.daytona.com").is_err());
    assert!(check("daytona.api_key", "anything").is_ok());
    assert!(check("modal.token_id", "ak-anything").is_ok());
}

#[tokio::test]
async fn optional_keys_dont_hold_a_provider_back() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[]).await;
    let connected = async |name: &str| {
        hub.providers()
            .info(&hub)
            .await
            .into_iter()
            .find(|p| p.name == name)
            .unwrap()
            .connected
    };
    assert!(!connected("daytona").await);
    assert_eq!(hub.default_provider().await, "existing");
    hub.secrets().set("daytona.api_key", "k").await.unwrap();
    assert!(connected("daytona").await);
    assert_eq!(hub.default_provider().await, "daytona");
    let info = hub.providers().info(&hub).await;
    let daytona = info.iter().find(|p| p.name == "daytona").unwrap();
    let url = daytona
        .credentials
        .iter()
        .find(|c| c.name == "daytona.api_url")
        .unwrap();
    assert!(url.optional && !url.set);
    assert_eq!(
        daytona.keys_url.as_deref(),
        Some("https://app.daytona.com/dashboard/keys")
    );
}

#[tokio::test]
async fn every_cloud_tries_again_when_its_gateway_is_down_and_stops_after_a_few_tries() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("daytona.api_key", "dtn_key")]).await;
    let calls = Arc::new(Mutex::new(0u32));
    let seen = calls.clone();
    let (url, _) = fake(move |_| {
        let mut n = seen.lock().unwrap();
        *n += 1;
        match *n {
            1 => status(502, json!({ "message": "bad gateway" })),
            2 => status(503, json!({ "message": "unavailable" })),
            _ => ok(json!({ "id": "sb1", "status": "running" })),
        }
    })
    .await;
    let p = Daytona::with_api(&url, quick_waits());
    assert_eq!(
        p.status(&hub, "sb1").await.unwrap(),
        ProviderStatus::Running
    );
    assert_eq!(*calls.lock().unwrap(), 3);

    let (url, log) = fake(|_| status(503, json!({ "message": "down for maintenance" }))).await;
    let p = Daytona::with_api(&url, quick_waits());
    let err = p.status(&hub, "sb1").await.unwrap_err();
    assert!(
        format!("{err:#}").contains("down for maintenance"),
        "{err:#}"
    );
    assert_eq!(take(&log).len(), 6);
}

#[tokio::test]
async fn a_cloud_create_that_meets_a_gateway_error_is_not_sent_again() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("e2b.api_key", "e2b_key")]).await;
    let (url, log) = fake(|_| status(502, json!({ "message": "bad gateway" }))).await;
    let p = E2b::with_api(&url, &url);
    let err = p
        .create(&hub, req("corra-web-a1b2c3", "4x8"))
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("bad gateway"), "{err:#}");
    assert_eq!(lines(&take(&log)), ["POST /v2/sandboxes"]);
}
