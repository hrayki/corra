use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use corra_hub::hub::{HubRef, NewProject};
use corra_hub::providers::ProviderStatus;
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn serve(dir: &std::path::Path) -> (HubRef, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: base.clone(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, built.router).await {
            eprintln!("the test hub stopped: {e}");
        }
    });
    (hub, base)
}

fn code_in(text: &str) -> String {
    let at = text.find("/server/").unwrap() + "/server/".len();
    text[at..]
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect()
}

async fn join(base: &str, code: &str) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{base}/server/join"))
        .json(&json!({ "code": code, "name": "box" }))
        .send()
        .await
        .unwrap()
}

async fn dial(base: &str, token: &str) -> Ws {
    let mut req = format!("{}/server", base.replace("http://", "ws://"))
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let hello = ServerToHub::Hello {
        build: None,
        facts: ServerFacts {
            os: "Debian".into(),
            cpus: 8,
            memory_mb: 15_900,
            disk_mb: 300 * 1024,
            disk_free_mb: 200 * 1024,
        },
    };
    tell(&mut ws, &hello).await;
    let HubToServer::Welcome { .. } = hear(&mut ws).await else {
        panic!("no welcome");
    };
    ws
}

async fn tell(ws: &mut Ws, msg: &ServerToHub) {
    ws.send(Message::Text(serde_json::to_string(msg).unwrap().into()))
        .await
        .unwrap();
}

async fn hear(ws: &mut Ws) -> HubToServer {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => return serde_json::from_str(&t).unwrap(),
                Some(Ok(_)) => {}
                other => panic!("the hub hung up: {other:?}"),
            }
        }
    })
    .await
    .expect("the hub said nothing")
}

async fn work(ws: &mut Ws) -> (u64, ServerWork) {
    loop {
        match hear(ws).await {
            HubToServer::Work {
                id,
                work: ServerWork::Prepare { .. },
            } => answer(ws, id, Ok("")).await,
            HubToServer::Work { id, work } => return (id, work),
            HubToServer::Welcome { .. } => panic!("welcomed twice"),
        }
    }
}

async fn answer(ws: &mut Ws, id: u64, said: Result<&str, &str>) {
    let msg = ServerToHub::Done {
        id,
        out: said.ok().map(String::from),
        err: said.err().map(String::from),
    };
    tell(ws, &msg).await;
}

async fn joined(hub: &HubRef, base: &str) -> (ServerId, Ws) {
    let line = hub.server_line().line;
    let code = code_in(&line);
    let script = reqwest::get(format!("{base}/server/{code}"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(script.contains(&code) && !script.contains("@CODE@"));
    let body: Value = join(base, &code).await.json().await.unwrap();
    let ws = dial(base, body["token"].as_str().unwrap()).await;
    until(|| async { hub.servers().await.first().is_some_and(|s| s.connected) }).await;
    (hub.servers().await[0].id, ws)
}

async fn until<F: Future<Output = bool>>(ready: impl Fn() -> F) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready().await {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("it never happened");
}

#[tokio::test]
async fn a_line_adds_one_server_and_only_once() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base) = serve(dir.path()).await;
    let code = code_in(&hub.server_line().line);
    assert_eq!(join(&base, &code).await.status(), 200);
    assert_eq!(join(&base, &code).await.status(), 401);
    assert_eq!(hub.servers().await.len(), 1);
    let refused = reqwest::Client::new()
        .get(format!("{base}/dist/runner"))
        .bearer_auth("cs_someone-elses")
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 401);
}

#[tokio::test]
async fn a_machine_on_a_server_is_made_started_paused_and_found_gone() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base) = serve(dir.path()).await;
    let (server, mut ws) = joined(&hub, &base).await;
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some(SERVER_PROVIDER.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(p.kind, Some(server.to_string()));
    let waking = {
        let (hub, id) = (hub.clone(), p.id);
        tokio::spawn(async move {
            corra_hub::calls::exec_call(
                &hub,
                corra_proto::app::AppCall::WakeProject { project: id },
            )
            .await
        })
    };
    let (id, made) = work(&mut ws).await;
    let ServerWork::Make { machine, base, .. } = made else {
        panic!("expected a make, got {made:?}");
    };
    assert!(base.script.contains("corra-runner.service"));
    answer(&mut ws, id, Ok("")).await;
    let (id, started) = work(&mut ws).await;
    let ServerWork::Start { env, .. } = started else {
        panic!("expected a start, got {started:?}");
    };
    assert!(
        env.iter()
            .any(|(k, v)| k == "CORRA_TOKEN" && v.starts_with("cm_"))
    );
    answer(&mut ws, id, Ok("")).await;
    waking.abort();

    let provider = hub.providers().get(SERVER_PROVIDER).unwrap();
    let at = format!("{server}/{machine}");
    for (said, want) in [
        (Ok("RUNNING"), ProviderStatus::Running),
        (Ok("FROZEN"), ProviderStatus::Stopped),
        (Err(MACHINE_UNKNOWN), ProviderStatus::Gone),
    ] {
        let asked = {
            let (hub, provider, at) = (hub.clone(), provider.clone(), at.clone());
            tokio::spawn(async move { provider.status(&hub, &at).await.unwrap() })
        };
        loop {
            let (id, w) = work(&mut ws).await;
            let mine = matches!(w, ServerWork::State { .. });
            answer(&mut ws, id, if mine { said } else { Ok("") }).await;
            if mine {
                break;
            }
        }
        assert_eq!(asked.await.unwrap(), want);
    }
}

#[tokio::test]
async fn work_ends_with_the_connection_it_was_sent_on() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base) = serve(dir.path()).await;
    let (server, mut ws) = joined(&hub, &base).await;
    let machine = new_id();
    let asked = {
        let hub = hub.clone();
        tokio::spawn(async move {
            hub.server_work(
                server,
                ServerWork::Pause { machine },
                Duration::from_secs(60),
            )
            .await
        })
    };
    work(&mut ws).await;
    drop(ws);
    let why = asked.await.unwrap().unwrap_err().to_string();
    assert!(why.contains("connection was lost"), "{why}");
    let why = hub
        .server_work(
            server,
            ServerWork::Pause { machine },
            Duration::from_secs(60),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(why.contains("box isn't connected"), "{why}");
    let provider = hub.providers().get(SERVER_PROVIDER).unwrap();
    let away = provider.status(&hub, &format!("{server}/{machine}")).await;
    assert!(
        away.is_err(),
        "a machine on a server that's away isn't gone"
    );
}

#[tokio::test]
async fn a_server_that_goes_silent_is_let_go_before_its_work_times_out() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, base) = serve(dir.path()).await;
    let (server, mut ws) = joined(&hub, &base).await;
    let asked = {
        let hub = hub.clone();
        tokio::spawn(async move {
            hub.server_work(server, ServerWork::Leave, Duration::from_secs(300))
                .await
        })
    };
    work(&mut ws).await;
    tokio::time::pause();
    let why = asked.await.unwrap().unwrap_err().to_string();
    assert!(why.contains("connection was lost"), "{why}");
}

type Orders = Arc<Mutex<Vec<Value>>>;

async fn cloud() -> (String, Orders, Arc<Mutex<Vec<String>>>) {
    let orders = Orders::default();
    let deleted = Arc::new(Mutex::new(vec![]));
    let (gone, keys) = (deleted.clone(), deleted.clone());
    let app = Router::new()
        .route("/regions", get(|| async { Json(json!({ "regions": [{ "slug": "ams3", "name": "Amsterdam 3", "available": true }] })) }))
        .route("/sizes", get(|| async { Json(json!({ "sizes": [
            { "slug": "s-1vcpu-1gb", "vcpus": 1, "memory": 1024, "disk": 25, "price_monthly": 6.0, "available": true, "regions": ["ams3"] },
            { "slug": "s-4vcpu-8gb", "vcpus": 4, "memory": 8192, "disk": 160, "price_monthly": 48.0, "available": true, "regions": ["ams3"] },
        ] })) }))
        .route("/account/keys", get(|| async { Json(json!({ "ssh_keys": [] })) })
            .post(|Json(k): Json<Value>| async move {
                assert!(k["public_key"].as_str().unwrap().starts_with("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5"));
                Json(json!({ "ssh_key": { "id": 7 } }))
            }))
        .route("/account/keys/{id}", delete(move |Path(id): Path<String>| async move { keys.lock().unwrap().push(format!("key {id}")); }))
        .route("/droplets", post(|State(o): State<Orders>, Json(b): Json<Value>| async move {
            o.lock().unwrap().push(b);
            Json(json!({ "droplet": { "id": 4242 } }))
        }))
        .route("/droplets/{id}", delete(move |Path(id): Path<String>| async move { gone.lock().unwrap().push(id); }))
        .with_state(orders.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("the test cloud stopped: {e}");
        }
    });
    (base, orders, deleted)
}

#[tokio::test]
async fn a_rented_server_joins_by_itself_and_is_given_back_when_removed() {
    let (api, orders, deleted) = cloud().await;
    let mut env = crate::EnvGuard::lock().await;
    env.set("CORRA_DIGITALOCEAN_API", &api);
    let dir = tempfile::tempdir().unwrap();
    let (hub, base) = serve(dir.path()).await;
    hub.set_credential("digitalocean.token", "dop")
        .await
        .unwrap();
    let offers = hub.server_offers("digitalocean").await.unwrap();
    assert_eq!(
        offers.plans.len(),
        1,
        "a plan too small to split was offered"
    );
    let rented = hub
        .rent_server(
            "digitalocean",
            "ams3".into(),
            "s-4vcpu-8gb".into(),
            "My Box",
        )
        .await
        .unwrap();
    let order = orders.lock().unwrap()[0].clone();
    assert_eq!(order["ssh_keys"], json!([7]));
    assert!(order["name"].as_str().unwrap().starts_with("corra-my-box-"));
    let code = code_in(order["user_data"].as_str().unwrap());
    let body: Value = join(&base, &code).await.json().await.unwrap();
    let _ws = dial(&base, body["token"].as_str().unwrap()).await;
    let now = hub.servers().await;
    assert_eq!((now.len(), now[0].id, now[0].joined), (1, rented.id, true));
    assert_eq!(now[0].name, "My Box");

    hub.remove_server(rented.id).await.unwrap();
    assert_eq!(*deleted.lock().unwrap(), ["key 7", "4242"]);
    assert!(hub.servers().await.is_empty());
}
