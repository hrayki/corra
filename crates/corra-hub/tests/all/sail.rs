use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, ProjectChange};
use corra_hub::providers::sail::{Sail, Waits, dockerfile};
use corra_hub::providers::{CreateRequest, Provider, ProviderStatus, Size, hub_tag};
use corra_proto::*;
use serde_json::{Value, json};

use crate::all::sandboxes::{Log, Req, fake, hub, lines, ok, status, take};
use crate::all::wake::{notices, text, thread};

fn recorded(name: &str) -> Value {
    let all: Value = serde_json::from_str(include_str!("sail_answers.json")).unwrap();
    all[name].clone()
}

fn answer(name: &str) -> Response {
    let r = recorded(name);
    status(r["status"].as_u64().unwrap() as u16, r["body"].clone())
}

fn answer_for(name: &str, sailbox: &Value) -> Response {
    let mut body = recorded(name)["body"].clone();
    for field in [
        "sailbox_id",
        "name",
        "status",
        "vcpu_count",
        "memory_mib",
        "state_disk_size_gib",
    ] {
        if body.get(field).is_some() {
            body[field] = sailbox[field].clone();
        }
    }
    ok(body)
}

struct Cloud {
    built: bool,
    has_app: bool,
    boxes: BTreeMap<String, Value>,
    script_fails: Option<&'static str>,
    first: VecDeque<(&'static str, Response)>,
}

impl Default for Cloud {
    fn default() -> Self {
        Cloud {
            built: true,
            has_app: false,
            boxes: BTreeMap::new(),
            script_fails: None,
            first: VecDeque::new(),
        }
    }
}

impl Cloud {
    fn create(&mut self, asked: &Value) -> Response {
        let ready = asked["image"]["base"].is_string() || self.built;
        if !ready {
            return answer("not_built");
        }
        let id = format!("sb_{}", self.boxes.len() + 1);
        let mut sailbox = recorded("sailbox")["body"].clone();
        sailbox["sailbox_id"] = json!(id);
        sailbox["name"] = asked["name"].clone();
        sailbox["external_id"] = asked["external_id"].clone();
        sailbox["status"] = json!("running");
        sailbox["vcpu_count"] = asked["vcpu_count"].clone();
        sailbox["memory_mib"] = json!(asked["memory_limit_gib"].as_u64().unwrap() * 1024);
        sailbox["state_disk_size_gib"] = asked["state_disk_limit_gib"].clone();
        let reply = answer_for("created", &sailbox);
        self.boxes.insert(id, sailbox);
        reply
    }

    fn exec(&mut self, asked: &Value) -> Response {
        let line = |text: &str| {
            let data = base64::engine::general_purpose::STANDARD.encode(text);
            json!({ "type": "stderr", "data": data, "seq": 1 }).to_string()
        };
        let mut events = vec![json!({ "type": "started", "exec_request_id": "e1" }).to_string()];
        match self.script_fails {
            Some(why) => {
                events.push(line(&format!("Traceback\n{why}\n")));
                events.push(
                    json!({ "type": "exit", "status": "failed", "return_code": 1 }).to_string(),
                );
            }
            None => {
                self.built |= asked["env"]["DOCKERFILE"].is_string();
                events.push(
                    json!({ "type": "exit", "status": "succeeded", "return_code": 0 }).to_string(),
                );
            }
        }
        (StatusCode::OK, events.join("\n") + "\n").into_response()
    }

    fn answer(&mut self, r: &Req) -> Response {
        assert_eq!(r.header("authorization"), "Bearer sk_test");
        if let Some((path, _)) = self.first.front()
            && r.path.ends_with(path)
        {
            return self.first.pop_front().unwrap().1;
        }
        let parts: Vec<&str> = r.path.split('/').skip(1).collect();
        match (&r.method, parts.as_slice()) {
            (&Method::POST, ["apps", "find"]) => {
                self.has_app |= r.json()["mint_if_missing"] == true;
                answer(if self.has_app { "app" } else { "app_missing" })
            }
            (&Method::POST, ["sailboxes"]) => self.create(&r.json()),
            (&Method::GET, ["sailboxes", id]) => match self.boxes.get(*id) {
                Some(b) => ok(b.clone()),
                None => answer("missing"),
            },
            (&Method::POST, ["sailboxes", _, "exec"]) => self.exec(&r.json()),
            (&Method::POST, ["sailboxes", id, action]) => {
                let Some(b) = self.boxes.get_mut(*id) else {
                    return answer("missing");
                };
                match *action {
                    "pause" => {
                        b["status"] = json!("paused");
                        answer_for("paused", b)
                    }
                    "resume" => {
                        b["status"] = json!("running");
                        answer_for("resumed", b)
                    }
                    "terminate" => {
                        b["status"] = json!("terminated");
                        answer_for("terminated", b)
                    }
                    "set-limits" => {
                        let asked = r.json();
                        if b["status"] != "running" && asked["memory_limit_gib"].is_u64() {
                            return answer("lower_while_paused");
                        }
                        for (from, to, unit) in [
                            ("vcpu_count", "vcpu_count", 1),
                            ("memory_limit_gib", "memory_mib", 1024),
                            ("state_disk_limit_gib", "state_disk_size_gib", 1),
                        ] {
                            if let Some(n) = asked[from].as_u64() {
                                b[to] = json!(n * unit);
                            }
                        }
                        answer_for("limits", b)
                    }
                    other => panic!("Sail has no action {other}"),
                }
            }
            _ => panic!("Sail has no {}", r.line()),
        }
    }
}

struct Try {
    hub: HubRef,
    sail: Arc<Sail>,
    cloud: Arc<Mutex<Cloud>>,
    log: Log,
    _dir: tempfile::TempDir,
}

async fn try_with(cloud: Cloud) -> Try {
    try_waiting(cloud, Waits::default()).await
}

async fn try_waiting(cloud: Cloud, waits: Waits) -> Try {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[("sail.api_key", "sk_test")]).await;
    let cloud = Arc::new(Mutex::new(cloud));
    let state = cloud.clone();
    let (url, log) = fake(move |r| state.lock().unwrap().answer(r)).await;
    let ms = Duration::from_millis(1);
    let sail = Arc::new(Sail::with_urls(
        &url,
        &url,
        Waits {
            poll: ms,
            retry: ms,
            ..waits
        },
    ));
    Try {
        hub,
        sail,
        cloud,
        log,
        _dir: dir,
    }
}

fn req(size: &str, disk_gb: Option<u32>) -> CreateRequest {
    CreateRequest {
        name: "corra-web-a1b2c3".into(),
        machine: new_id(),
        kind: "vm".into(),
        size: Size::parse(size),
        disk_gb,
        env: vec![
            ("CORRA_HUB".into(), "https://hub.example".into()),
            ("CORRA_TOKEN".into(), "cm_secret".into()),
        ],
    }
}

fn asked<'a>(reqs: &'a [Req], path: &str) -> &'a Req {
    reqs.iter()
        .find(|r| r.path.ends_with(path))
        .unwrap_or_else(|| panic!("nothing asked for {path}: {:?}", lines(reqs)))
}

#[tokio::test]
async fn a_machine_is_made_paused_woken_at_its_new_size_and_deleted() {
    let t = try_with(Cloud::default()).await;
    let first = req("8x16", None);
    let machine = first.machine;
    let id = t.sail.create(&t.hub, first).await.unwrap();
    let reqs = take(&t.log);
    assert_eq!(
        lines(&reqs),
        [
            "POST /apps/find",
            "POST /sailboxes",
            "POST /sailboxes/sb_1/exec"
        ]
    );
    let tag = hub_tag(&t.hub).await.unwrap();
    assert_eq!(reqs[0].json()["name"], format!("corra-{tag}"));
    let made = reqs[1].json();
    assert_eq!(made["region"], "us-east");
    assert_eq!(made["auto_sleep"], json!({ "automatic": false }));
    assert_eq!(made["external_id"], machine.to_string());
    assert_eq!(made["state_disk_limit_gib"], 128);
    assert!(
        !made.to_string().contains("cm_secret"),
        "the machine's token would be readable in the Sail account"
    );
    let start = reqs[2].json();
    assert_eq!(start["env"]["CORRA_TOKEN"], "cm_secret");
    assert!(
        !start["command"].to_string().contains("cm_secret"),
        "Sail lists the commands a machine ran"
    );

    assert_eq!(t.sail.sleep(&t.hub, &id).await.unwrap(), id);
    assert_eq!(
        t.sail.status(&t.hub, &id).await.unwrap(),
        ProviderStatus::Stopped
    );
    take(&t.log);

    t.sail
        .wake(&t.hub, &id, req("4x8", Some(200)))
        .await
        .unwrap();
    let reqs = take(&t.log);
    assert_eq!(
        lines(&reqs),
        [
            "POST /sailboxes/sb_1/resume",
            "GET /sailboxes/sb_1",
            "POST /sailboxes/sb_1/set-limits",
            "POST /sailboxes/sb_1/exec"
        ]
    );
    assert_eq!(
        reqs[2].json(),
        json!({ "vcpu_count": 4, "memory_limit_gib": 8, "state_disk_limit_gib": 200 })
    );

    t.sail.sleep(&t.hub, &id).await.unwrap();
    take(&t.log);
    t.sail
        .wake(&t.hub, &id, req("4x8", Some(100)))
        .await
        .unwrap();
    assert!(
        !lines(&take(&t.log)).contains(&"POST /sailboxes/sb_1/set-limits".to_string()),
        "a disk can't shrink, and nothing else changed"
    );

    t.sail.destroy(&t.hub, &id).await.unwrap();
    assert_eq!(
        t.sail.status(&t.hub, &id).await.unwrap(),
        ProviderStatus::Gone
    );
    t.sail.destroy(&t.hub, "sb_unknown").await.unwrap();
}

#[tokio::test]
async fn an_image_sail_doesnt_have_is_built_once_and_its_builder_deleted() {
    let t = try_with(Cloud {
        built: false,
        ..Cloud::default()
    })
    .await;
    let (one, two) = tokio::join!(
        t.sail.create(&t.hub, req("8x16", None)),
        t.sail.create(&t.hub, req("8x16", None))
    );
    assert_ne!(one.unwrap(), two.unwrap());
    let reqs = take(&t.log);
    let builds: Vec<&Req> = reqs
        .iter()
        .filter(|r| r.path.ends_with("/exec") && r.json()["env"]["DOCKERFILE"].is_string())
        .collect();
    assert_eq!(builds.len(), 1, "{:?}", lines(&reqs));
    let build = builds[0].json();
    assert_eq!(build["env"]["DOCKERFILE"], dockerfile());
    assert!(!build["command"].to_string().contains("sk_test"));
    let cloud = t.cloud.lock().unwrap();
    let builder = cloud
        .boxes
        .values()
        .find(|b| b["external_id"] == "image-builder")
        .unwrap();
    assert_eq!(builder["status"], "terminated");
}

#[tokio::test]
async fn a_build_that_fails_passes_on_sails_reason_and_leaves_no_builder() {
    let t = try_with(Cloud {
        built: false,
        script_fails: Some("sail.errors.ImageBuildError: apt-get failed"),
        ..Cloud::default()
    })
    .await;
    let e = t
        .sail
        .create(&t.hub, req("8x16", None))
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("apt-get failed"), "{e}");
    let cloud = t.cloud.lock().unwrap();
    assert!(cloud.boxes.values().all(|b| b["status"] == "terminated"));
}

#[tokio::test]
async fn a_machine_whose_runner_cant_start_is_deleted() {
    let t = try_with(Cloud {
        script_fails: Some("Failed to connect to bus"),
        ..Cloud::default()
    })
    .await;
    let e = t
        .sail
        .create(&t.hub, req("8x16", None))
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("Failed to connect to bus"), "{e}");
    assert_eq!(
        t.cloud.lock().unwrap().boxes["sb_1"]["status"],
        "terminated"
    );
}

async fn asleep_with_a_thread(t: &Try) -> (MachineId, ThreadId) {
    t.hub.providers().add(t.sail.clone());
    let p = t
        .hub
        .create_project(NewProject {
            name: "web".into(),
            provider: Some("sail".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let id = t.sail.create(&t.hub, req("8x16", None)).await.unwrap();
    t.sail.sleep(&t.hub, &id).await.unwrap();
    let m = t
        .hub
        .db()
        .insert_machine(NewMachine {
            name: "corra-web-a1b2c3".into(),
            provider: "sail".into(),
            project: Some(p.id),
            size: p.size.clone(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: Some(id.clone()),
            status: MachineStatus::Asleep,
            kind: p.kind.clone(),
        })
        .await
        .unwrap()
        .id;
    t.hub
        .db()
        .set_machine_sleep_ref(m, Some(&id))
        .await
        .unwrap();
    take(&t.log);
    (m, thread(&t.hub, &p, m).await)
}

fn down() -> Response {
    status(500, json!({ "error": { "message": "internal error" } }))
}

async fn fails_to_send_and_stays(t: &Try, m: MachineId, on: ThreadId, tries: usize) {
    t.hub.send(on, text("carry on"), None, false).await.unwrap();
    crate::until(&t.hub, "the message is reported as not sent", || async {
        notices(&t.hub, on).await.len() == tries
    })
    .await;
    assert_eq!(
        t.hub.db().thread(on).await.unwrap().unwrap().machine,
        Some(m)
    );
    assert_eq!(t.hub.db().machines().await.unwrap().len(), 1);
    assert_eq!(t.cloud.lock().unwrap().boxes.len(), 1);
}

async fn is_put_to_sleep_by_the_sweep(t: &Try, m: MachineId) {
    corra_hub::lifecycle::sweep(&t.hub).await.unwrap();
    assert_eq!(t.cloud.lock().unwrap().boxes["sb_1"]["status"], "paused");
    let row = t.hub.db().machine(m).await.unwrap().unwrap();
    assert_eq!(row.status, MachineStatus::Asleep);
}

#[tokio::test]
async fn a_wake_that_fails_and_cant_be_undone_keeps_the_thread_on_its_machine() {
    let t = try_with(Cloud::default()).await;
    let (m, on) = asleep_with_a_thread(&t).await;
    for tries in 1..=2 {
        t.cloud.lock().unwrap().first = VecDeque::from([("/exec", down()), ("/pause", down())]);
        fails_to_send_and_stays(&t, m, on, tries).await;
        assert_eq!(t.cloud.lock().unwrap().boxes["sb_1"]["status"], "running");
    }
    is_put_to_sleep_by_the_sweep(&t, m).await;
}

#[tokio::test]
async fn a_wake_that_never_finishes_keeps_the_thread_on_its_machine() {
    let t = try_waiting(
        Cloud::default(),
        Waits {
            settle: Duration::ZERO,
            ..Waits::default()
        },
    )
    .await;
    let (m, on) = asleep_with_a_thread(&t).await;
    {
        let mut cloud = t.cloud.lock().unwrap();
        let sailbox = cloud.boxes.get_mut("sb_1").unwrap();
        sailbox["status"] = json!("resuming");
        let resuming = sailbox.clone();
        let refused =
            json!({ "error": { "message": "sailbox is resuming", "code": "failed_precondition" } });
        cloud.first = VecDeque::from([("/resume", ok(resuming)), ("/pause", status(409, refused))]);
    }
    fails_to_send_and_stays(&t, m, on, 1).await;
    is_put_to_sleep_by_the_sweep(&t, m).await;
}

#[tokio::test]
async fn a_machine_that_can_never_resume_is_gone_whatever_its_status_says() {
    let t = try_with(Cloud::default()).await;
    let (m, on) = asleep_with_a_thread(&t).await;
    let mut never = recorded("cannot_resume")["body"].clone();
    never["sailbox_id"] = json!("sb_1");
    never["status"] = json!("paused");
    t.cloud.lock().unwrap().first = VecDeque::from([("/resume", ok(never))]);
    t.hub.send(on, text("carry on"), None, false).await.unwrap();
    crate::until(&t.hub, "the thread is told", || async {
        !notices(&t.hub, on).await.is_empty()
    })
    .await;
    let row = t.hub.db().machine(m).await.unwrap().unwrap();
    assert_eq!(row.status, MachineStatus::Failed);
    assert_eq!(t.hub.db().machine_sleep_ref(m).await.unwrap(), None);
}

#[tokio::test]
async fn an_account_without_credit_keeps_its_machines_and_says_where_to_add_some() {
    let t = try_with(Cloud::default()).await;
    let id = t.sail.create(&t.hub, req("8x16", None)).await.unwrap();
    t.sail.sleep(&t.hub, &id).await.unwrap();
    let broke = || {
        status(
            402,
            json!({ "error": { "message": "out of credits", "type": "billing_error", "param": null, "code": null, "billing_url": "https://app.sailresearch.com/billing" } }),
        )
    };
    t.cloud.lock().unwrap().first = VecDeque::from([("/resume", broke()), ("/sb_1", broke())]);
    let e = t
        .sail
        .wake(&t.hub, &id, req("8x16", None))
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("https://app.sailresearch.com/billing"), "{e}");
    assert_eq!(
        t.sail.status(&t.hub, &id).await.unwrap(),
        ProviderStatus::Stopped
    );
}

#[tokio::test]
async fn a_machine_sail_has_no_room_for_is_deleted() {
    let t = try_with(Cloud::default()).await;
    let mut full = recorded("created")["body"].clone();
    full["sailbox_id"] = json!("sb_1");
    full["status"] = json!("failed");
    full["reason"] = json!("capacity_unavailable");
    t.cloud
        .lock()
        .unwrap()
        .first
        .push_back(("/sailboxes", ok(full)));
    assert!(t.sail.create(&t.hub, req("64x256", None)).await.is_err());
    let reqs = take(&t.log);
    asked(&reqs, "/sb_1/terminate");
}

#[tokio::test]
async fn a_smaller_disk_chosen_later_is_priced_as_the_one_the_machine_has() {
    let t = try_with(Cloud::default()).await;
    let (m, _on) = asleep_with_a_thread(&t).await;
    let project = t.hub.db().machine(m).await.unwrap().unwrap().project;
    let mut p = t.hub.db().project(project.unwrap()).await.unwrap().unwrap();
    p.disk_gb = Some(64);
    let waking = t.hub.providers().start_for_project(&t.hub, &p);
    let resized = crate::until(&t.hub, "the wake", || async {
        t.hub.db().machine(m).await.unwrap().unwrap().status == MachineStatus::Creating
    });
    tokio::select! {
        woke = waking => { woke.unwrap(); }
        () = resized => {}
    }
    let row = t.hub.db().machine(m).await.unwrap().unwrap();
    assert_eq!(row.disk_gb, Some(128));
}

#[tokio::test]
async fn a_bill_is_read_by_the_hour_for_this_hubs_app_only() {
    let cloud = Cloud {
        has_app: true,
        first: VecDeque::from([(
            "/sailboxes/spend",
            ok(json!({
                "cost_usd_nanos": 81_500_000, "pricing_configured": true, "has_more": false, "group_by": "hour",
                "groups": [
                    { "key": "2026-12-29T10", "cost_usd_nanos": 56_100_000, "start_at": "2026-12-29T10:00:00Z", "end_at": "2026-12-29T11:00:00Z" },
                    { "key": "2026-12-29T12", "cost_usd_nanos": 25_400_000, "start_at": "2026-12-29T12:00:00Z", "end_at": "2026-12-29T13:00:00Z" },
                ],
            })),
        )]),
        ..Default::default()
    };
    let t = try_with(cloud).await;
    let ten = 1_798_538_400;
    assert_eq!(
        t.sail.bill(&t.hub, ten, ten + 3 * 3600).await.unwrap(),
        [(ten, 0.0561), (ten + 2 * 3600, 0.0254)]
    );
    let app = recorded("app")["body"]["id"].as_str().unwrap().to_string();
    let reqs = take(&t.log);
    let query = &asked(&reqs, "/sailboxes/spend").query;
    for (name, want) in [
        ("app_id", app.as_str()),
        ("group_by", "hour"),
        ("from", "2026-12-29T10:00:00Z"),
        ("to", "2026-12-29T13:00:00Z"),
    ] {
        assert_eq!(query[name], want);
    }
}

#[tokio::test]
async fn a_slow_pause_is_asked_again_and_waited_for() {
    let t = try_with(Cloud::default()).await;
    let id = t.sail.create(&t.hub, req("8x16", None)).await.unwrap();
    take(&t.log);
    let mut pausing = recorded("sailbox")["body"].clone();
    pausing["sailbox_id"] = json!(id);
    pausing["status"] = json!("pausing");
    {
        let mut cloud = t.cloud.lock().unwrap();
        cloud.first = VecDeque::from([
            (
                "/pause",
                status(504, json!({ "error": { "message": "deadline" } })),
            ),
            ("/pause", ok(pausing.clone())),
            ("/sb_1", ok(pausing)),
        ]);
        cloud.boxes.get_mut(&id).unwrap()["status"] = json!("paused");
    }
    t.sail.sleep(&t.hub, &id).await.unwrap();
    assert_eq!(
        lines(&take(&t.log)),
        [
            "POST /sailboxes/sb_1/pause",
            "POST /sailboxes/sb_1/pause",
            "GET /sailboxes/sb_1",
            "GET /sailboxes/sb_1"
        ]
    );
}

#[tokio::test]
async fn only_this_hubs_machines_are_listed_page_by_page() {
    let t = try_with(Cloud::default()).await;
    assert_eq!(
        t.sail.running(&t.hub).await.unwrap(),
        Vec::<String>::new(),
        "a hub that never made a machine has none"
    );
    take(&t.log);
    let page = |id: &str, more: bool| {
        let mut p = recorded("list")["body"].clone();
        p["data"][0]["sailbox_id"] = json!(id);
        p["has_more"] = json!(more);
        ok(p)
    };
    {
        let mut cloud = t.cloud.lock().unwrap();
        cloud.has_app = true;
        cloud.first = VecDeque::from([
            ("/sailboxes", page("sb_7", true)),
            ("/sailboxes", page("sb_8", false)),
        ]);
    }
    assert_eq!(t.sail.running(&t.hub).await.unwrap(), ["sb_7", "sb_8"]);
    let reqs = take(&t.log);
    let app = recorded("app")["body"]["id"].clone();
    assert_eq!(reqs[1].query["app"], app.as_str().unwrap());
    assert_eq!(reqs[1].query["offset"], "0");
    assert_eq!(reqs[2].query["offset"], "1");
}

#[tokio::test]
async fn a_key_sail_refuses_or_cant_check_is_not_saved() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[]).await;
    let (url, _) = fake(|r| match r.header("authorization") {
        "Bearer sk_good" => ok(json!({ "org_id": "org_1", "user_id": "user_1" })),
        "Bearer sk_down" => status(500, json!({ "error": { "message": "try later" } })),
        _ => answer("bad_key"),
    })
    .await;
    hub.providers()
        .add(Arc::new(Sail::with_urls(&url, &url, Waits::default())));
    let set = |key: &'static str| hub.set_credential("sail.api_key", key);
    assert!(set("sk_bad").await.is_err());
    assert!(set("sk_down").await.is_err());
    assert_eq!(hub.secrets().get("sail.api_key").await.unwrap(), None);
    set(" sk_good ").await.unwrap();
    assert_eq!(
        hub.secrets().get("sail.api_key").await.unwrap().as_deref(),
        Some("sk_good")
    );
}

#[tokio::test]
async fn a_size_someone_chose_survives_a_change_of_provider() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path(), &[]).await;
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some("sail".into()),
            size: Some("8x16".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let to_modal = ProjectChange {
        provider: Some("modal".into()),
        ..Default::default()
    };
    let changed = hub.change_project(p.id, to_modal).await.unwrap();
    assert_eq!(changed.size, "8x16");
}
