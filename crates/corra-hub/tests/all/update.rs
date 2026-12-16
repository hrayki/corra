use std::net::SocketAddr;
use std::time::Duration;

use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const NEXT: &str = "2999.01.01-000000-abc1234";

async fn listen(app: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    addr
}

async fn next_text(ws: &mut Ws) -> Value {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("the hub went quiet")
            .expect("the hub hung up")
            .unwrap();
        if let Message::Text(t) = m {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

async fn update_told(ws: &mut Ws) -> Value {
    loop {
        let v = next_text(ws).await;
        if v["t"] == "hub_update" {
            return v;
        }
    }
}

#[tokio::test]
async fn apps_hear_about_a_new_release_when_its_found_and_when_they_connect() {
    let releases = listen(axum::Router::new().route(
        "/releases/latest/download/VERSION",
        get(|| async { format!("{NEXT}\n") }),
    ))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut env = crate::EnvGuard::lock().await;
    env.set("CORRA_RELEASES", format!("http://{releases}/releases"));
    env.set("CORRA_LAUNCHER", dir.path().join("no-launcher.sock"));
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().join("data"),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let addr = listen(corra_hub::finish(built.router)).await;

    let (mut first, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/app"))
        .await
        .unwrap();
    let unknown = update_told(&mut first).await;
    assert!(unknown.get("version").is_none(), "{unknown}");
    first
        .send(Message::Text(
            json!({ "id": 1, "op": "hub_version", "check": true })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let pushed = update_told(&mut first).await;
    assert_eq!(pushed["version"], NEXT);

    let (mut later, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/app"))
        .await
        .unwrap();
    let on_connect = update_told(&mut later).await;
    assert_eq!(on_connect["version"], NEXT);
}

#[tokio::test]
async fn the_hub_version_answers_at_once_while_the_release_server_hangs() {
    let held = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let releases = held.local_addr().unwrap();
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((s, _)) = held.accept().await {
            open.push(s);
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let mut env = crate::EnvGuard::lock().await;
    env.set("CORRA_RELEASES", format!("http://{releases}/releases"));
    env.set("CORRA_LAUNCHER", dir.path().join("no-launcher.sock"));
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().join("data"),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let addr = listen(corra_hub::finish(built.router)).await;
    let (mut app, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/app"))
        .await
        .unwrap();
    app.send(Message::Text(
        json!({ "id": 1, "op": "hub_version", "check": false })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let answered = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let v = next_text(&mut app).await;
            if v["id"] == 1 {
                return v;
            }
        }
    })
    .await
    .expect("the version waited on the release server");
    assert_eq!(answered["ok"]["managed"], true, "{answered}");
}
