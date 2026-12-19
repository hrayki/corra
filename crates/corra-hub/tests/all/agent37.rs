use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post, put};
use corra_hub::hub::HubRef;
use corra_hub::providers::agent37::{Agent37, Waits, disk_gb};
use corra_hub::providers::{CreateRequest, Provider, ProviderStatus, Size, hub_tag};
use corra_proto::*;
use serde_json::{Value, json};

#[derive(Default)]
struct Cloud {
    note: String,
    next: u64,
    builds: HashMap<String, Value>,
    instances: HashMap<String, Value>,
    idempotency: HashMap<String, String>,
    wake_reason: Value,
    create_initial: Option<String>,
    polls_until_running: u32,
    get_count: u32,
    poll_failure: bool,
    exec_response: Value,
    leak: Option<String>,
    log: Vec<String>,
}

type S = State<Arc<Mutex<Cloud>>>;

fn auth_api(headers: &HeaderMap) -> bool {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == "Bearer sk_live_test")
        && headers.get("x-agent37-key").is_none()
}

fn auth_sandbox(headers: &HeaderMap) -> bool {
    headers
        .get("x-agent37-key")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == "sk_live_test")
        && headers.get("authorization").is_none()
}

async fn real_build(
    State(c): S,
    headers: HeaderMap,
    axum::Json(b): axum::Json<Value>,
) -> (StatusCode, axum::Json<Value>) {
    assert!(auth_api(&headers));
    let mut c = c.lock().unwrap();
    let id = format!("tb_{}", c.next);
    c.next += 1;
    c.log.push(format!(
        "build {} {}",
        b["name"].as_str().unwrap(),
        b["size_bytes"]
    ));
    let upload = format!("{}/upload/{id}", c.note);
    c.builds.insert(
        id.clone(),
        json!({ "id": id, "name": b["name"], "status": "created" }),
    );
    (
        StatusCode::CREATED,
        axum::Json(
            json!({ "id": id, "name": b["name"], "status": "created", "upload_url": upload }),
        ),
    )
}

async fn upload(State(c): S, Path(id): Path<String>, body: Bytes) -> StatusCode {
    let mut c = c.lock().unwrap();
    c.log.push(format!(
        "upload {id} {} {}",
        body.len(),
        body.starts_with(&[0x1f, 0x8b])
    ));
    StatusCode::OK
}

async fn start_build(
    State(c): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    axum::Json(_): axum::Json<Value>,
) -> StatusCode {
    assert!(auth_api(&headers));
    let mut c = c.lock().unwrap();
    c.log.push(format!("start build {id}"));
    if let Some(b) = c.builds.get_mut(&id) {
        b["status"] = json!("succeeded");
        b["template"] = json!({ "name": "corra-base-test" });
    }
    StatusCode::OK
}

async fn build_status(
    State(c): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<axum::Json<Value>, StatusCode> {
    assert!(auth_api(&headers));
    let c = c.lock().unwrap();
    c.builds
        .get(&id)
        .cloned()
        .map(axum::Json)
        .ok_or(StatusCode::NOT_FOUND)
}

async fn create_instance(
    State(c): S,
    headers: HeaderMap,
    axum::Json(b): axum::Json<Value>,
) -> (StatusCode, axum::Json<Value>) {
    assert!(auth_api(&headers));
    let mut c = c.lock().unwrap();
    let key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .expect("create needs an Idempotency-Key")
        .to_string();
    if let Some(existing) = c.idempotency.get(&key).cloned() {
        let inst = c
            .instances
            .get(&existing)
            .cloned()
            .expect("idempotent instance");
        return (StatusCode::OK, axum::Json(inst));
    }
    let id = format!("inst{}", c.next);
    c.next += 1;
    c.log.push(format!(
        "create {} {} {}x{} disk={} name={} env={}",
        b["template"].as_str().unwrap(),
        b["type"].as_str().unwrap(),
        b["resources"]["cpu"],
        b["resources"]["memory"],
        b["resources"]["disk"],
        b["name"].as_str().unwrap(),
        b["env"]["CORRA_TOKEN"]
    ));
    let status = c.create_initial.clone().unwrap_or_else(|| "running".into());
    let inst = json!({
        "id": id,
        "status": status,
        "template": b["template"],
        "resources": b["resources"],
        "name": b["name"]
    });
    c.instances.insert(id.clone(), inst.clone());
    c.idempotency.insert(key, id);
    (StatusCode::CREATED, axum::Json(inst))
}

async fn get_instance(
    State(c): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<axum::Json<Value>, StatusCode> {
    assert!(auth_api(&headers));
    let mut c = c.lock().unwrap();
    let status = c.instances.get(&id).ok_or(StatusCode::NOT_FOUND)?["status"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let mut next = None;
    if status == "provisioning" {
        c.get_count += 1;
        if c.poll_failure {
            next = Some("failed");
        } else if c.get_count >= c.polls_until_running {
            next = Some("running");
        }
    }
    let inst = c.instances.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    if let Some(status) = next {
        inst["status"] = json!(status);
    }
    Ok(axum::Json(inst.clone()))
}

async fn list_instances(State(c): S, headers: HeaderMap) -> axum::Json<Value> {
    assert!(auth_api(&headers));
    let c = c.lock().unwrap();
    let list: Vec<Value> = c
        .instances
        .values()
        .filter(|i| i["status"] != "deleted")
        .cloned()
        .collect();
    axum::Json(json!({ "data": list }))
}

async fn sleep_instance(
    State(c): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<axum::Json<Value>, StatusCode> {
    assert!(auth_api(&headers));
    assert!(body.is_empty(), "sleep must send no body");
    let mut c = c.lock().unwrap();
    c.log.push(format!("sleep {id}"));
    let inst = c.instances.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    inst["status"] = json!("sleeping");
    Ok(axum::Json(json!({ "id": id, "status": "sleeping" })))
}

async fn start_instance(
    State(c): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<axum::Json<Value>, StatusCode> {
    assert!(auth_api(&headers));
    assert!(body.is_empty(), "start must send no body");
    let mut c = c.lock().unwrap();
    c.log.push(format!("start {id}"));
    let reason = c.wake_reason.clone();
    let inst = c.instances.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    inst["status"] = json!("running");
    inst["status_reason"] = reason;
    Ok(axum::Json(json!({ "id": id, "status": "running" })))
}

async fn restart_instance(
    State(c): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<axum::Json<Value>, StatusCode> {
    assert!(auth_api(&headers));
    assert!(body.is_empty(), "restart must send no body");
    let mut c = c.lock().unwrap();
    c.log.push(format!("restart {id}"));
    let inst = c.instances.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    inst["status"] = json!("running");
    inst["status_reason"] = Value::Null;
    Ok(axum::Json(json!({ "id": id, "status": "running" })))
}

async fn edit_instance(
    State(c): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    axum::Json(b): axum::Json<Value>,
) -> Result<axum::Json<Value>, StatusCode> {
    assert!(auth_api(&headers));
    let mut c = c.lock().unwrap();
    c.log.push(format!(
        "edit {id} {} {}",
        b["env"]["CORRA_HUB"].as_str().unwrap_or(""),
        b["env"]["CORRA_TOKEN"].as_str().unwrap_or("")
    ));
    let inst = c.instances.get(&id).cloned().ok_or(StatusCode::NOT_FOUND)?;
    Ok(axum::Json(inst))
}

async fn resize_instance(
    State(c): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    axum::Json(b): axum::Json<Value>,
) -> Result<axum::Json<Value>, StatusCode> {
    assert!(auth_api(&headers));
    let mut c = c.lock().unwrap();
    if !c.instances.contains_key(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let disk = b["disk"].as_u64().unwrap_or(0);
    c.log.push(format!(
        "resize {id} {}x{} disk={disk}",
        b["cpu"].as_u64().unwrap_or(0),
        b["memory"].as_u64().unwrap_or(0)
    ));
    let resources = json!({
        "cpu": b["cpu"],
        "memory": b["memory"],
        "disk": disk
    });
    let inst = c.instances.get_mut(&id).unwrap();
    inst["resources"] = resources.clone();
    inst["status"] = json!("running");
    Ok(axum::Json(
        json!({ "id": id, "status": "running", "resources": resources }),
    ))
}

async fn delete_instance(
    State(c): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<axum::Json<Value>, StatusCode> {
    assert!(auth_api(&headers));
    let mut c = c.lock().unwrap();
    c.log.push(format!("delete {id}"));
    c.instances.remove(&id).ok_or(StatusCode::NOT_FOUND)?;
    Ok(axum::Json(json!({ "id": id, "deleted": true })))
}

async fn exec_instance(
    State(c): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    axum::Json(b): axum::Json<Value>,
) -> axum::response::Response {
    assert!(auth_sandbox(&headers));
    let mut c = c.lock().unwrap();
    if !c.instances.contains_key(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(url) = c.leak.clone() {
        return (StatusCode::FOUND, [(header::LOCATION, url)]).into_response();
    }
    let background = b["background"].as_bool().unwrap_or(false);
    c.log.push(format!(
        "exec {id} background={background} command={}",
        b["command"].as_str().unwrap_or("")
    ));
    axum::Json(if background {
        json!({ "pid": 42 })
    } else if c.exec_response.is_null() {
        json!({ "exit_code": 0, "stdout": "", "stderr": "", "truncated": false })
    } else {
        c.exec_response.clone()
    })
    .into_response()
}

async fn fake() -> (String, Arc<Mutex<Cloud>>) {
    let cloud = Arc::new(Mutex::new(Cloud::default()));
    let base = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    cloud.lock().unwrap().note = base;
    let app = axum::Router::new()
        .route("/template-builds", post(real_build))
        .route("/template-builds/{id}", get(build_status))
        .route("/template-builds/{id}/start", post(start_build))
        .route("/upload/{id}", put(upload))
        .route("/instances", post(create_instance).get(list_instances))
        .route(
            "/instances/{id}",
            get(get_instance)
                .delete(delete_instance)
                .patch(edit_instance),
        )
        .route("/instances/{id}/sleep", post(sleep_instance))
        .route("/instances/{id}/start", post(start_instance))
        .route("/instances/{id}/restart", post(restart_instance))
        .route("/instances/{id}/resize", post(resize_instance))
        .route("/instances/{id}/exec", post(exec_instance))
        .with_state(cloud.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    cloud.lock().unwrap().note = url.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, cloud)
}

async fn hub(dir: &std::path::Path) -> HubRef {
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub;
    hub.secrets()
        .set("agent37.key", "sk_live_test")
        .await
        .unwrap();
    hub
}

fn req(kind: &str, size: &str) -> CreateRequest {
    CreateRequest {
        name: "corra-p-abc".into(),
        machine: new_id(),
        kind: kind.into(),
        size: Size::parse(size),
        disk_gb: disk_gb(kind, Size::parse(size).memory_gb),
        env: vec![
            ("CORRA_HUB".into(), "https://hub.example".into()),
            ("CORRA_TOKEN".into(), "it's-secret".into()),
        ],
    }
}

fn take(cloud: &Arc<Mutex<Cloud>>) -> Vec<String> {
    std::mem::take(&mut cloud.lock().unwrap().log)
}

#[tokio::test]
async fn a_cloud_machine_is_made_from_the_base_slept_woken_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (url, cloud) = fake().await;
    let waits = Waits {
        poll: Duration::from_millis(5),
        build: Duration::from_secs(5),
    };
    let p = Agent37::with_urls(&url, &url, waits);

    let first = p.create(&hub, req("vm", "4x8")).await.unwrap();
    let log = take(&cloud);
    assert!(log[0].starts_with("build corra-base-"), "{log:?}");
    assert!(
        log[1].starts_with("upload tb_0 ") && log[1].ends_with(" true"),
        "{log:?}"
    );
    assert!(log[2].starts_with("start build tb_0"), "{log:?}");
    assert!(
        log[3].starts_with("create corra-base-test vm 4x8 disk=40 name=corra-p-abc-"),
        "{log:?}"
    );
    assert!(log[3].ends_with(r#"env="it's-secret""#), "{log:?}");
    assert_eq!(log.len(), 4, "{log:?}");

    p.create(&hub, req("container", "2x4")).await.unwrap();
    let log = take(&cloud);
    assert_eq!(log.len(), 1, "the base was built again: {log:?}");
    assert!(
        log[0].starts_with("create corra-base-test default 2x4 disk=12 name=corra-p-abc-"),
        "{log:?}"
    );

    let mut running = p.running(&hub).await.unwrap();
    running.sort();
    assert_eq!(running.len(), 2);
    assert!(running.contains(&first));
    assert_eq!(
        p.status(&hub, &first).await.unwrap(),
        ProviderStatus::Running
    );

    let slept = p.sleep(&hub, &first).await.unwrap();
    assert_eq!(slept, first);
    assert_eq!(
        p.status(&hub, &first).await.unwrap(),
        ProviderStatus::Stopped
    );
    assert_eq!(take(&cloud), [format!("sleep {first}")]);

    let woke = p.wake(&hub, &slept, req("vm", "4x8")).await.unwrap();
    assert_eq!(woke, first);
    assert_eq!(
        p.status(&hub, &woke).await.unwrap(),
        ProviderStatus::Running
    );
    assert_eq!(take(&cloud), [format!("start {first}")]);

    p.destroy(&hub, &woke).await.unwrap();
    p.destroy(&hub, &woke).await.unwrap();
    assert_eq!(p.status(&hub, &woke).await.unwrap(), ProviderStatus::Gone);
}

#[tokio::test]
async fn agent37_performance_creates_with_its_type_and_chosen_disk() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (url, cloud) = fake().await;
    let p = Agent37::with_api(&url, Duration::from_millis(5));
    let mut performance = req("performance", "8x64");
    performance.disk_gb = 100;
    p.create(&hub, performance).await.unwrap();
    let log = take(&cloud);
    assert!(
        log[3].starts_with("create corra-base-test performance 8x64 disk=100 name="),
        "{log:?}"
    );
    let mut container = req("container", "4x32");
    container.disk_gb = 80;
    p.create(&hub, container).await.unwrap();
    let log = take(&cloud);
    assert!(
        log[0].starts_with("create corra-base-test default 4x32 disk=80 name="),
        "{log:?}"
    );
}

#[tokio::test]
async fn raising_disk_resizes_up_and_lowering_never_shrinks_it() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (url, cloud) = fake().await;
    let p = Agent37::with_api(&url, Duration::from_millis(5));
    let id = p.create(&hub, req("vm", "4x8")).await.unwrap();
    p.sleep(&hub, &id).await.unwrap();
    let _ = take(&cloud);
    let mut raised = req("vm", "4x8");
    raised.disk_gb = 100;
    p.wake(&hub, &id, raised).await.unwrap();
    let log = take(&cloud);
    assert_eq!(
        &log[..2],
        [format!("restart {id}"), format!("resize {id} 4x8 disk=100")],
        "{log:?}"
    );
    assert_eq!(
        cloud.lock().unwrap().instances[&id]["resources"]["disk"],
        100
    );
    p.sleep(&hub, &id).await.unwrap();
    let _ = take(&cloud);
    let mut lowered = req("vm", "4x8");
    lowered.disk_gb = 40;
    p.wake(&hub, &id, lowered).await.unwrap();
    assert_eq!(
        take(&cloud),
        [format!("start {id}")],
        "a lower disk must not shrink the machine"
    );
    assert_eq!(
        cloud.lock().unwrap().instances[&id]["resources"]["disk"],
        100
    );
    p.sleep(&hub, &id).await.unwrap();
    let _ = take(&cloud);
    let mut bigger = req("vm", "8x32");
    bigger.disk_gb = 30;
    p.wake(&hub, &id, bigger).await.unwrap();
    let log = take(&cloud);
    assert_eq!(
        &log[..2],
        [
            format!("restart {id}"),
            format!("resize {id} 8x32 disk=100")
        ],
        "{log:?}"
    );
    assert_eq!(
        cloud.lock().unwrap().instances[&id]["resources"]["disk"],
        100
    );
}

#[tokio::test]
async fn an_android_machine_is_made_from_the_phone_template_and_runs_the_runner() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (url, cloud) = fake().await;
    let p = Agent37::with_api(&url, Duration::from_millis(5));
    let id = p.create(&hub, req("android", "4x8")).await.unwrap();
    let log = take(&cloud);
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(
        log[0].starts_with("create agent37-android vm 4x8 disk=20 name=corra-p-abc-"),
        "{log:?}"
    );
    assert!(
        log[1].starts_with(&format!("exec {id} background=false command=")),
        "{log:?}"
    );
    assert!(log[1].contains("/dist/runner"), "{log:?}");

    p.sleep(&hub, &id).await.unwrap();
    p.wake(&hub, &id, req("android", "4x8")).await.unwrap();
    let log = take(&cloud);
    assert_eq!(log[0], format!("sleep {id}"));
    assert_eq!(log[1], format!("start {id}"));
    assert!(
        log[2].starts_with(&format!("exec {id} background=false")),
        "{log:?}"
    );

    p.destroy(&hub, &id).await.unwrap();
    assert_eq!(take(&cloud), [format!("delete {id}")]);
}

fn with_env(mut req: CreateRequest, hub: &str, token: &str) -> CreateRequest {
    req.env = vec![
        ("CORRA_HUB".into(), hub.into()),
        ("CORRA_TOKEN".into(), token.into()),
    ];
    req
}

#[tokio::test]
async fn waking_restarts_only_when_the_environment_or_size_changes() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (url, cloud) = fake().await;
    let p = Agent37::with_api(&url, Duration::from_millis(5));
    let id = p.create(&hub, req("vm", "4x8")).await.unwrap();
    p.sleep(&hub, &id).await.unwrap();
    let _ = take(&cloud);

    p.wake(&hub, &id, req("vm", "4x8")).await.unwrap();
    assert_eq!(
        take(&cloud),
        [format!("start {id}")],
        "an unchanged wake should resume instead of restarting"
    );

    p.sleep(&hub, &id).await.unwrap();
    let _ = take(&cloud);
    let changed_env = || with_env(req("vm", "4x8"), "https://new.example", "new-token");
    p.wake(&hub, &id, changed_env()).await.unwrap();
    let log = take(&cloud);
    assert_eq!(
        &log[..2],
        [
            format!("edit {id} https://new.example new-token"),
            format!("restart {id}")
        ],
        "{log:?}"
    );
    assert!(
        log[2].starts_with(&format!("exec {id} background=false")),
        "{log:?}"
    );
    assert_eq!(log.len(), 3, "{log:?}");

    p.sleep(&hub, &id).await.unwrap();
    let _ = take(&cloud);
    p.wake(&hub, &id, changed_env()).await.unwrap();
    assert_eq!(
        take(&cloud),
        [format!("start {id}")],
        "a wake with the same new environment should not edit or restart"
    );

    p.sleep(&hub, &id).await.unwrap();
    let _ = take(&cloud);
    let bigger = with_env(req("vm", "8x32"), "https://new.example", "new-token");
    p.wake(&hub, &id, bigger).await.unwrap();
    let log = take(&cloud);
    assert_eq!(
        &log[..2],
        [format!("restart {id}"), format!("resize {id} 8x32 disk=40")],
        "{log:?}"
    );
    assert!(
        log[2].starts_with(&format!("exec {id} background=false")),
        "{log:?}"
    );
    assert_eq!(log.len(), 3, "{log:?}");
    assert_eq!(cloud.lock().unwrap().instances[&id]["resources"]["cpu"], 8);
    assert_eq!(
        cloud.lock().unwrap().instances[&id]["resources"]["memory"],
        32
    );
    assert_eq!(
        cloud.lock().unwrap().instances[&id]["resources"]["disk"],
        40
    );
}

#[tokio::test]
async fn a_woken_machine_whose_memory_was_not_restored_gets_a_runner() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (url, cloud) = fake().await;
    let p = Agent37::with_api(&url, Duration::from_millis(5));
    let id = p.create(&hub, req("vm", "4x8")).await.unwrap();
    let _ = take(&cloud);
    p.sleep(&hub, &id).await.unwrap();
    let _ = take(&cloud);
    cloud.lock().unwrap().wake_reason = json!({
        "code": "memory_not_restored",
        "operation": "wake",
        "message": "the wake booted fresh"
    });
    p.wake(&hub, &id, req("vm", "4x8")).await.unwrap();
    let log = take(&cloud);
    assert_eq!(log.len(), 2, "{log:?}");
    assert_eq!(log[0], format!("start {id}"));
    assert!(
        log[1].starts_with(&format!("exec {id} background=false command=")),
        "{log:?}"
    );
    assert!(log[1].contains("/dist/runner"), "{log:?}");
}

#[tokio::test]
async fn creating_with_the_same_machine_twice_uses_one_instance() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (url, cloud) = fake().await;
    let p = Agent37::with_api(&url, Duration::from_millis(5));
    let first_req = req("vm", "4x8");
    let machine = first_req.machine;
    let first = p.create(&hub, first_req).await.unwrap();
    let second_req = CreateRequest {
        machine,
        ..req("vm", "4x8")
    };
    let second = p.create(&hub, second_req).await.unwrap();
    assert_eq!(first, second);
    assert_eq!(cloud.lock().unwrap().idempotency.len(), 1);
    assert_eq!(
        take(&cloud)
            .iter()
            .filter(|l| l.starts_with("create "))
            .count(),
        1
    );
}

#[tokio::test]
async fn a_create_waits_for_provisioning_to_finish() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (url, cloud) = fake().await;
    {
        let mut c = cloud.lock().unwrap();
        c.create_initial = Some("provisioning".into());
        c.polls_until_running = 2;
    }
    let p = Agent37::with_api(&url, Duration::from_millis(5));
    let id = p.create(&hub, req("vm", "4x8")).await.unwrap();
    let c = cloud.lock().unwrap();
    assert_eq!(c.get_count, 2);
    assert_eq!(c.instances[&id]["status"], "running");
}

#[tokio::test]
async fn a_create_that_fails_while_waiting_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (url, cloud) = fake().await;
    {
        let mut c = cloud.lock().unwrap();
        c.create_initial = Some("provisioning".into());
        c.poll_failure = true;
    }
    let p = Agent37::with_api(&url, Duration::from_millis(5));
    let err = p
        .create(&hub, req("vm", "4x8"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("failed"), "{err}");
    let c = cloud.lock().unwrap();
    assert!(c.instances.is_empty());
    assert!(
        c.log.iter().any(|l| l.starts_with("delete ")),
        "{:?}",
        c.log
    );
}

#[tokio::test]
async fn an_android_runner_start_that_fails_is_refused_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (url, cloud) = fake().await;
    cloud.lock().unwrap().exec_response = json!({
        "exit_code": 1,
        "stderr": "couldn't fetch the runner",
        "stdout": "",
        "truncated": false
    });
    let p = Agent37::with_api(&url, Duration::from_millis(5));
    let err = p
        .create(&hub, req("android", "4x8"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("couldn't fetch the runner"), "{err}");
    let c = cloud.lock().unwrap();
    assert!(c.instances.is_empty());
    assert!(
        c.log.iter().any(|l| l.starts_with("delete ")),
        "{:?}",
        c.log
    );
}

#[tokio::test]
async fn a_failed_wake_puts_the_android_instance_back_to_sleep() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (url, cloud) = fake().await;
    let p = Agent37::with_api(&url, Duration::from_millis(5));
    let id = p.create(&hub, req("android", "4x8")).await.unwrap();
    p.sleep(&hub, &id).await.unwrap();
    let _ = take(&cloud);
    cloud.lock().unwrap().exec_response = json!({
        "exit_code": 1,
        "stderr": "couldn't fetch the runner",
        "stdout": "",
        "truncated": false
    });
    let err = p
        .wake(&hub, &id, req("android", "4x8"))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("couldn't fetch the runner"), "{err}");
    let log = take(&cloud);
    let want = format!("sleep {id}");
    assert_eq!(
        log.last().map(String::as_str),
        Some(want.as_str()),
        "{log:?}"
    );
    assert_eq!(cloud.lock().unwrap().instances[&id]["status"], "sleeping");
}

#[tokio::test]
async fn long_machine_names_keep_the_hub_tag_and_are_listed_as_ours() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (url, cloud) = fake().await;
    let p = Agent37::with_api(&url, Duration::from_millis(5));
    let mut r = req("vm", "4x8");
    r.name = format!("corra-{}-abc", "p".repeat(80));
    let id = p.create(&hub, r).await.unwrap();
    let log = take(&cloud);
    let create = log
        .iter()
        .find(|l| l.starts_with("create "))
        .expect("the instance was created");
    let name = create
        .split(" name=")
        .nth(1)
        .and_then(|s| s.split(" env=").next())
        .unwrap();
    assert!(
        name.ends_with(&format!("-{}", hub_tag(&hub).await)),
        "{name}"
    );
    assert!(name.len() <= 60, "{name}");
    assert!(p.running(&hub).await.unwrap().contains(&id));
}

async fn leak_target(
    axum::extract::State(found): axum::extract::State<Arc<AtomicBool>>,
    headers: HeaderMap,
) -> &'static str {
    if headers.contains_key("x-agent37-key") {
        found.store(true, Ordering::SeqCst);
    }
    "ok"
}

#[tokio::test]
async fn a_cross_host_redirect_does_not_receive_the_sandbox_key() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let (url, cloud) = fake().await;
    let found = Arc::new(AtomicBool::new(false));
    let app = axum::Router::new()
        .route("/leak", get(leak_target))
        .with_state(found.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = format!("http://{}/leak", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    cloud.lock().unwrap().leak = Some(target);
    let p = Agent37::with_api(&url, Duration::from_millis(5));
    let err = p.create(&hub, req("android", "4x8")).await.unwrap_err();
    assert!(err.to_string().contains("302"), "{err}");
    assert!(
        !found.load(Ordering::SeqCst),
        "the sandbox key followed a cross-host redirect"
    );
}
