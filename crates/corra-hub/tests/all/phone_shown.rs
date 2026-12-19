use std::time::Duration;

use corra_proto::app::AppCall;
use corra_proto::*;
use serde_json::json;

use super::phone::{Fixture, TUNNELS, end_turn, fixture, machine_status, start_as};

type AppWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect_app(f: &Fixture, name: &str) -> (String, AppWs) {
    let token = corra_hub::auth::create_device_session(f.hub.db(), name)
        .await
        .unwrap();
    let addr = f.base.strip_prefix("http://").unwrap();
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/app?token={token}"))
        .await
        .unwrap();
    (token, ws)
}

async fn reconnect_app(f: &Fixture, token: &str) -> AppWs {
    let addr = f.base.strip_prefix("http://").unwrap();
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/app?token={token}"))
        .await
        .unwrap();
    ws
}

async fn app_phone_call(ws: &mut AppWs, id: u64, op: &str) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    ws.send(Message::Text(
        json!({ "id": id, "op": op }).to_string().into(),
    ))
    .await
    .unwrap();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .unwrap_or_else(|_| panic!("the hub didn't answer {op}"))
            .expect("the hub hung up")
            .unwrap();
        let Message::Text(t) = msg else { continue };
        let v: serde_json::Value = serde_json::from_str(&t).unwrap();
        if v["t"] == "reply" && v["id"] == id {
            assert!(v["err"].is_null(), "{v}");
            return;
        }
    }
}

async fn idle_out(f: &Fixture, phone_id: MachineId) {
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
}

#[tokio::test]
async fn a_shown_phone_panel_keeps_the_phone_awake_until_it_closes_and_idles_out() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    corra_hub::calls::exec_call(&f.hub, AppCall::PhoneOpen)
        .await
        .unwrap();
    idle_out(&f, phone_id).await;
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the phone slept while its panel was shown with no input"
    );
    corra_hub::calls::exec_call(&f.hub, AppCall::PhoneClose)
        .await
        .unwrap();
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the idle clock didn't start when the panel closed"
    );
    idle_out(&f, phone_id).await;
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
}

#[tokio::test]
async fn two_apps_showing_the_phone_keep_it_awake_through_a_socket_drop_and_reconnect() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    let (_token_a, mut app_a) = connect_app(&f, "first").await;
    let (token_b, mut app_b) = connect_app(&f, "second").await;
    app_phone_call(&mut app_a, 1, "phone_open").await;
    app_phone_call(&mut app_b, 1, "phone_open").await;
    app_phone_call(&mut app_a, 2, "phone_close").await;
    idle_out(&f, phone_id).await;
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the phone slept while the second app still showed it"
    );
    app_b.close(None).await.ok();
    drop(app_b);
    let mut asleep = false;
    for _ in 0..1000 {
        idle_out(&f, phone_id).await;
        if machine_status(&f, phone_id).await == MachineStatus::Asleep {
            asleep = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(asleep, "dropping the app's socket kept the phone awake");
    let mut app_b = reconnect_app(&f, &token_b).await;
    app_phone_call(&mut app_b, 1, "phone_open").await;
    let hub = f.hub.clone();
    crate::until(
        &f.hub,
        "the phone waking for the reconnected app",
        move || {
            let hub = hub.clone();
            async move {
                hub.db()
                    .machine(phone_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|m| {
                        m.status == MachineStatus::Connected && hub.runner_connected(phone_id)
                    })
            }
        },
    )
    .await;
    idle_out(&f, phone_id).await;
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the phone slept while the reconnected app showed it"
    );
    app_phone_call(&mut app_b, 2, "phone_open").await;
    app_phone_call(&mut app_b, 3, "phone_close").await;
    idle_out(&f, phone_id).await;
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Asleep,
        "a reopened stream left a viewer behind on the reconnected socket"
    );
}
