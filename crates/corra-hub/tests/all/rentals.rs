use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, NewThread, hash_token, new_token};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::servers::{answer, cloud, code_in, dial, join, serve, until, work};

struct Desk {
    hub: HubRef,
    machine: MachineId,
    thread: ThreadId,
    dir: std::path::PathBuf,
}

async fn desk(hub: &HubRef, dir: &std::path::Path) -> Desk {
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            disk_gb: None,
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    let p = hub
        .create_project(NewProject {
            name: "demo".into(),
            trusted: true,
            provider: Some(EXISTING_PROVIDER.into()),
            machine: Some(machine.id),
            ..Default::default()
        })
        .await
        .unwrap();
    hub.create_project(NewProject {
        name: "site".into(),
        machine: Some(machine.id),
        ..Default::default()
    })
    .await
    .unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine.id, tx, Default::default()).await;
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let t = NewThread {
        machine: Some(machine.id),
        ..NewThread::new(p.id, AgentKind::Claude)
    };
    let t = hub.add_thread(t, &[]).await.unwrap();
    Desk {
        hub: hub.clone(),
        machine: machine.id,
        thread: t.id,
        dir: dir.to_path_buf(),
    }
}

impl Desk {
    async fn call(&self, action: &str, input: Value) -> anyhow::Result<Value> {
        corra_hub::tools::call(&self.hub, self.machine, self.thread, "t1", action, input).await
    }

    async fn told(&self) -> usize {
        corra_hub::reminders::list(&self.hub, self.thread)
            .await
            .unwrap()
            .len()
    }

    fn set(&self, sql: &'static str, at: i64) {
        let c = corra_core::packed::open(self.dir.join("corra.db")).unwrap();
        c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        c.execute(sql, [at]).unwrap();
    }
}

#[tokio::test]
async fn an_agent_rents_a_server_runs_threads_on_it_and_it_ends_by_itself() {
    let (api, orders, deleted) = cloud().await;
    let mut env = crate::EnvGuard::lock().await;
    env.set("CORRA_DIGITALOCEAN_API", &api);
    let dir = tempfile::tempdir().unwrap();
    let (hub, base) = serve(dir.path()).await;
    let desk = desk(&hub, dir.path()).await;
    let want = json!({ "name": "swarm", "cpus": 4, "memory_gb": 8, "hours": 10 });
    assert!(desk.call("servers.rent", want.clone()).await.is_err());
    hub.set_credential("digitalocean.token", "dop")
        .await
        .unwrap();

    let month = json!({ "name": "swarm", "cpus": 4, "memory_gb": 8, "hours": 300 });
    let costly = hub
        .change_setting(corra_proto::app::SettingChange::MaxRentalCost(20))
        .await;
    costly.unwrap();
    assert!(desk.call("servers.rent", month).await.is_err());
    assert!(orders.lock().unwrap().is_empty());

    let rented = desk.call("servers.rent", want).await.unwrap();
    assert_eq!(rented["price"], "$0.071 an hour");
    assert_eq!(rented["cost_at_most"], "$0.71");
    assert_eq!(orders.lock().unwrap()[0]["size"], "s-4vcpu-8gb");
    let start = json!({ "project": "site", "prompt": "build it", "workspace": "fresh", "on": "swarm", "wake": "never" });
    assert!(desk.call("threads.start", start.clone()).await.is_err());

    let code = code_in(orders.lock().unwrap()[0]["user_data"].as_str().unwrap());
    let body: Value = join(&base, &code).await.json().await.unwrap();
    let mut ws = dial(&base, body["token"].as_str().unwrap()).await;
    until(|| async { hub.servers().await[0].connected }).await;
    hub.tend_servers().await.unwrap();
    assert_eq!(desk.told().await, 1);

    let server = hub.servers().await[0].id;
    let ends = hub.servers().await[0].by_agent.as_ref().unwrap().ends_at;
    let started = desk.call("threads.start", start).await.unwrap();
    let one: ThreadId = started["threads"][0]["thread"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let (id, made) = work(&mut ws).await;
    assert!(matches!(made, ServerWork::Make { .. }), "{made:?}");
    answer(&mut ws, id, Ok("")).await;
    let t = hub.db().thread(one).await.unwrap().unwrap();
    let m = hub.db().machine(t.machine.unwrap()).await.unwrap().unwrap();
    assert_eq!(m.kind, Some(server.to_string()));
    assert_eq!((m.ephemeral, m.expires_at), (true, Some(ends)));
    assert_eq!(hub.threads_on_server(server).await.unwrap().len(), 1);

    desk.set(
        "UPDATE agent_rentals SET ends_at = ?1, ordered_at = ?1 - 36000000",
        now_ms() + 60_000,
    );
    hub.tend_servers().await.unwrap();
    assert_eq!(desk.told().await, 2);
    hub.tend_servers().await.unwrap();
    assert_eq!(desk.told().await, 2);

    desk.set("UPDATE agent_rentals SET ends_at = ?1", now_ms() - 1);
    hub.tend_servers().await.unwrap();
    assert!(deleted.lock().unwrap().contains(&"4242".to_string()));
    assert!(hub.servers().await.is_empty());
    let m = hub.db().machine(m.id).await.unwrap().unwrap();
    assert_eq!(m.status, MachineStatus::Destroyed);
}

#[tokio::test]
async fn a_server_nothing_uses_is_given_back_after_an_hour() {
    let (api, orders, deleted) = cloud().await;
    let mut env = crate::EnvGuard::lock().await;
    env.set("CORRA_DIGITALOCEAN_API", &api);
    let dir = tempfile::tempdir().unwrap();
    let (hub, base) = serve(dir.path()).await;
    let desk = desk(&hub, dir.path()).await;
    hub.set_credential("digitalocean.token", "dop")
        .await
        .unwrap();
    let want = json!({ "name": "swarm", "cpus": 2, "memory_gb": 4, "hours": 48 });
    desk.call("servers.rent", want).await.unwrap();
    let code = code_in(orders.lock().unwrap()[0]["user_data"].as_str().unwrap());
    let body: Value = join(&base, &code).await.json().await.unwrap();
    let _ws = dial(&base, body["token"].as_str().unwrap()).await;
    until(|| async { hub.servers().await[0].connected }).await;
    hub.tend_servers().await.unwrap();
    hub.tend_servers().await.unwrap();
    assert_eq!(hub.servers().await.len(), 1);
    let quiet = "UPDATE agent_rentals SET quiet_since = ?1 WHERE quiet_since IS NOT NULL";
    desk.set(quiet, now_ms() - 59 * 60_000);
    hub.tend_servers().await.unwrap();
    assert_eq!(hub.servers().await.len(), 1);
    desk.set(quiet, now_ms() - 60 * 60_000);
    hub.tend_servers().await.unwrap();
    assert!(hub.servers().await.is_empty());
    assert!(deleted.lock().unwrap().contains(&"4242".to_string()));
}

const ORDER: &str = "0d0d0d0d-1111-4222-8333-444444444444";
const SCRIPT: &str = "5c5c5c5c-1111-4222-8333-444444444444";
const OTHERS: &str = "0e0e0e0e-1111-4222-8333-444444444444";

#[derive(Default)]
struct Advin {
    status: Mutex<Option<&'static str>>,
    delivered: Mutex<bool>,
    stuck: Mutex<bool>,
    cancelled: Mutex<Vec<String>>,
    scripts_deleted: Mutex<Vec<String>>,
    ordered: Mutex<Vec<Value>>,
}

async fn advin() -> (String, Arc<Advin>) {
    let state = Arc::new(Advin::default());
    let app = Router::new()
        .route("/servers/catalog", get(|| async { Json(json!({ "enabled": true, "currency": "USD", "groups": [
            { "id": "2", "name": "KVM Standard VPS", "locations": [{ "id": "2-16", "location_id": 16, "display_name": "Nuremberg, DE", "plans": [
                { "key": "cheap", "name": "KVM Standard 2", "vcpu_cores": 4, "memory": 16000, "primary_disk": 128, "hdd": false, "price": "16.00", "available": true } ] }] }] })) }))
        .route("/servers/quote", post(|Json(b): Json<Value>| async move {
            assert_eq!(b, json!({ "plan_key": "cheap", "billing_cycle": "monthly" }));
            Json(json!({ "quote_token": "quoted", "postpaid": true, "amount": "16.00" }))
        }))
        .route("/user-scripts", post(|| async { Json(json!({ "id": SCRIPT })) }))
        .route("/user-scripts/{id}", delete(|State(s): State<Arc<Advin>>, Path(id): Path<String>| async move {
            s.scripts_deleted.lock().unwrap().push(id);
        }))
        .route("/servers/orders", get(|State(s): State<Arc<Advin>>| async move {
            let status = *s.status.lock().unwrap();
            let items: Vec<Value> = status
                .map(|status| json!({ "uuid": ORDER, "status": status, "purchase_status": "paid", "progress_message": "Server setup failed.", "can_cancel": false }))
                .into_iter()
                .collect();
            Json(json!({ "enabled": true, "items": items }))
        }))
        .route("/servers", get(|State(s): State<Arc<Advin>>| async move {
            let mut all = vec![json!({ "id": "0e0e0e0e", "uuid": OTHERS })];
            if *s.delivered.lock().unwrap() {
                all.push(json!({ "id": "0d0d0d0d", "uuid": ORDER }));
            }
            Json(json!(all))
        }).post(|State(s): State<Arc<Advin>>, Json(b): Json<Value>| async move {
            s.ordered.lock().unwrap().push(b);
            *s.status.lock().unwrap() = Some("provisioning");
            Json(json!({ "status": "pending", "orders": [{ "uuid": ORDER, "status": "pending_payment" }] }))
        }))
        .route("/billing/managed-services", get(|| async { Json(json!({ "items": [
            { "service_id": 1001, "server_id": "0e0e0e0e" }, { "service_id": 1002, "server_id": "0d0d0d0d" } ] })) }))
        .route("/billing/managed-services/{id}/cancel", post(|State(s): State<Arc<Advin>>, Path(id): Path<String>, Json(b): Json<Value>| async move {
            assert_eq!(b, json!({ "type": "immediate" }));
            s.cancelled.lock().unwrap().push(id);
            if !*s.stuck.lock().unwrap() {
                *s.delivered.lock().unwrap() = false;
            }
            (axum::http::StatusCode::BAD_REQUEST, Json(json!({ "message": "automatic payments could not be stopped" })))
        }))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("the test Advin stopped: {e}");
        }
    });
    (base, state)
}

#[tokio::test]
async fn a_failed_order_is_left_to_the_agent_and_cancelled_when_it_still_arrives() {
    let (ocean, orders, _) = cloud().await;
    let (api, advin) = advin().await;
    let mut env = crate::EnvGuard::lock().await;
    env.set("CORRA_DIGITALOCEAN_API", &ocean);
    env.set("CORRA_ADVIN_API", &api);
    let dir = tempfile::tempdir().unwrap();
    let (hub, _) = serve(dir.path()).await;
    let desk = desk(&hub, dir.path()).await;
    for key in ["advin.token", "digitalocean.token"] {
        hub.set_credential(key, "secret").await.unwrap();
    }
    let want = json!({ "name": "swarm", "cpus": 4, "memory_gb": 8, "hours": 10 });
    let rented = desk.call("servers.rent", want).await.unwrap();
    assert_eq!(rented["from"], "Advin Servers");
    let ordered = advin.ordered.lock().unwrap()[0].clone();
    assert_eq!(
        (&ordered["quote_token"], &ordered["user_script"]),
        (&json!("quoted"), &json!(SCRIPT))
    );
    hub.tend_servers().await.unwrap();
    assert!(orders.lock().unwrap().is_empty());

    *advin.status.lock().unwrap() = Some("failed");
    hub.tend_servers().await.unwrap();
    assert!(orders.lock().unwrap().is_empty());
    assert_eq!(desk.told().await, 1);
    assert!(hub.rentals().await.unwrap().is_empty());
    let now = hub.servers().await;
    assert_eq!(now.len(), 1);
    assert!(now[0].leaving && now[0].problem.is_some());

    let again =
        json!({ "name": "swarm", "cpus": 4, "memory_gb": 8, "hours": 10, "from": "digitalocean" });
    let rented = desk.call("servers.rent", again).await.unwrap();
    assert_eq!(rented["from"], "DigitalOcean");
    assert_eq!(orders.lock().unwrap()[0]["size"], "s-4vcpu-8gb");

    *advin.status.lock().unwrap() = None;
    *advin.delivered.lock().unwrap() = true;
    hub.tend_servers().await.unwrap();
    assert_eq!(*advin.cancelled.lock().unwrap(), ["1002"]);
    assert_eq!(*advin.scripts_deleted.lock().unwrap(), [SCRIPT]);
    assert_eq!(hub.servers().await.len(), 1);
}

#[tokio::test]
async fn a_server_the_company_keeps_is_watched_until_it_is_gone() {
    let (api, advin) = advin().await;
    let mut env = crate::EnvGuard::lock().await;
    env.set("CORRA_ADVIN_API", &api);
    let dir = tempfile::tempdir().unwrap();
    let (hub, _) = serve(dir.path()).await;
    let desk = desk(&hub, dir.path()).await;
    hub.set_credential("advin.token", "secret").await.unwrap();
    let want = json!({ "name": "swarm", "cpus": 4, "memory_gb": 8, "hours": 10 });
    desk.call("servers.rent", want).await.unwrap();
    *advin.status.lock().unwrap() = None;
    *advin.delivered.lock().unwrap() = true;
    *advin.stuck.lock().unwrap() = true;

    let id = hub.servers().await[0].id;
    hub.remove_server(id, false).await.unwrap();
    desk.set(
        "UPDATE servers SET leaving_at = ?1",
        now_ms() - 4 * 86_400_000,
    );
    hub.remove_server(id, false).await.unwrap();
    assert_eq!(advin.cancelled.lock().unwrap().len(), 2);
    assert!(hub.servers().await[0].leaving);

    *advin.delivered.lock().unwrap() = false;
    hub.remove_server(id, false).await.unwrap();
    assert!(hub.servers().await.is_empty());
}

#[tokio::test]
async fn a_server_an_older_hub_lost_track_of_stays_until_someone_forgets_it() {
    let (api, _, deleted) = cloud().await;
    let mut env = crate::EnvGuard::lock().await;
    env.set("CORRA_DIGITALOCEAN_API", &api);
    let dir = tempfile::tempdir().unwrap();
    let (hub, _) = serve(dir.path()).await;
    let desk = desk(&hub, dir.path()).await;
    hub.set_credential("digitalocean.token", "dop")
        .await
        .unwrap();
    let (at, size) = ("ams3".into(), "s-4vcpu-8gb".into());
    let id = hub
        .rent_server("digitalocean", at, size, "Studio")
        .await
        .unwrap()
        .id;
    desk.set(
        "UPDATE servers SET rental = NULL, ordered_as = NULL, created_at = ?1",
        now_ms() - 86_400_000,
    );
    hub.remove_server(id, false).await.unwrap();
    desk.set(
        "UPDATE servers SET leaving_at = ?1",
        now_ms() - 4 * 86_400_000,
    );
    hub.remove_server(id, false).await.unwrap();
    let kept = hub.servers().await;
    assert!(kept[0].problem.as_ref().unwrap().contains("console"));
    assert!(!deleted.lock().unwrap().contains(&"4242".to_string()));
    hub.remove_server(id, true).await.unwrap();
    assert!(hub.servers().await.is_empty());
}

async fn cloud_that_loses_its_answer() -> (String, Arc<Mutex<Vec<Value>>>) {
    let made = Arc::new(Mutex::new(Vec::<Value>::new()));
    let app = Router::new()
        .route("/regions", get(|| async { Json(json!({ "regions": [{ "slug": "ams3", "name": "Amsterdam 3", "available": true }] })) }))
        .route("/sizes", get(|| async { Json(json!({ "sizes": [
            { "slug": "s-4vcpu-8gb", "vcpus": 4, "memory": 8192, "disk": 160, "price_monthly": 48.0, "price_hourly": 0.0714, "available": true, "regions": ["ams3"] },
        ] })) }))
        .route("/account/keys", get(|| async { Json(json!({ "ssh_keys": [{ "id": 1 }] })) }))
        .route("/droplets", get(|State(m): State<Arc<Mutex<Vec<Value>>>>| async move {
            let all = m.lock().unwrap().clone();
            Json(json!({ "droplets": all }))
        }).post(|State(m): State<Arc<Mutex<Vec<Value>>>>, Json(b): Json<Value>| async move {
            m.lock().unwrap().push(json!({ "id": 77, "name": b["name"] }));
            axum::http::StatusCode::GATEWAY_TIMEOUT
        }))
        .route("/droplets/{id}", delete(|State(m): State<Arc<Mutex<Vec<Value>>>>, Path(id): Path<u64>| async move {
            m.lock().unwrap().retain(|d| d["id"] != id);
        }))
        .with_state(made.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("the test cloud stopped: {e}");
        }
    });
    (base, made)
}

#[tokio::test]
async fn a_server_made_by_an_order_whose_answer_was_lost_is_found_and_deleted() {
    let (api, made) = cloud_that_loses_its_answer().await;
    let mut env = crate::EnvGuard::lock().await;
    env.set("CORRA_DIGITALOCEAN_API", &api);
    let dir = tempfile::tempdir().unwrap();
    let (hub, _) = serve(dir.path()).await;
    hub.set_credential("digitalocean.token", "dop")
        .await
        .unwrap();
    let ordered = hub
        .rent_server(
            "digitalocean",
            "ams3".into(),
            "s-4vcpu-8gb".into(),
            "Studio",
        )
        .await;
    assert!(ordered.is_err());
    assert_eq!(made.lock().unwrap().len(), 1);
    assert!(hub.servers().await[0].leaving);
    hub.tend_servers().await.unwrap();
    assert!(made.lock().unwrap().is_empty());
    assert!(hub.servers().await.is_empty());
}

#[tokio::test]
async fn a_rented_server_can_still_join_after_the_hub_restarts() {
    let (api, orders, _) = cloud().await;
    let mut env = crate::EnvGuard::lock().await;
    env.set("CORRA_DIGITALOCEAN_API", &api);
    let dir = tempfile::tempdir().unwrap();
    {
        let (hub, _) = serve(dir.path()).await;
        hub.set_credential("digitalocean.token", "dop")
            .await
            .unwrap();
        hub.rent_server(
            "digitalocean",
            "ams3".into(),
            "s-4vcpu-8gb".into(),
            "Studio",
        )
        .await
        .unwrap();
    }
    let (hub, base) = serve(dir.path()).await;
    let code = code_in(orders.lock().unwrap()[0]["user_data"].as_str().unwrap());
    assert_eq!(join(&base, &code).await.status(), 200);
    assert!(hub.servers().await[0].joined);
    assert_eq!(join(&base, &code).await.status(), 401);
}

#[tokio::test]
async fn a_key_from_an_account_without_the_rented_server_is_refused() {
    let app = Router::new()
        .route("/regions", get(|| async { Json(json!({ "regions": [{ "slug": "ams3", "name": "Amsterdam 3", "available": true }] })) }))
        .route("/sizes", get(|| async { Json(json!({ "sizes": [
            { "slug": "s-4vcpu-8gb", "vcpus": 4, "memory": 8192, "disk": 160, "price_monthly": 48.0, "price_hourly": 0.0714, "available": true, "regions": ["ams3"] },
        ] })) }))
        .route("/account/keys", get(|| async { Json(json!({ "ssh_keys": [{ "id": 1 }] })) }))
        .route("/droplets", post(|| async { Json(json!({ "droplet": { "id": 4242 } })) }))
        .route("/droplets/{id}", get(|headers: axum::http::HeaderMap| async move {
            match headers["authorization"] == "Bearer mine" || headers["authorization"] == "Bearer mine-too" {
                true => Ok(Json(json!({ "droplet": { "id": 4242 } }))),
                false => Err(axum::http::StatusCode::NOT_FOUND),
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("the test cloud stopped: {e}");
        }
    });
    let mut env = crate::EnvGuard::lock().await;
    env.set("CORRA_DIGITALOCEAN_API", &api);
    let dir = tempfile::tempdir().unwrap();
    let (hub, _) = serve(dir.path()).await;
    let save = async |key: &str| hub.set_credential("digitalocean.token", key).await;
    save("mine").await.unwrap();
    let (at, size) = ("ams3".into(), "s-4vcpu-8gb".into());
    hub.rent_server("digitalocean", at, size, "Studio")
        .await
        .unwrap();
    assert!(save("someone-elses").await.is_err());
    save("mine-too").await.unwrap();
}
