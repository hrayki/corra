use std::time::Duration;

use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

use super::phone::{Fixture, end_turn, fixture, machine_status, start_as};

type AppWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn app_socket(f: &Fixture) -> AppWs {
    let token = corra_hub::auth::create_device_session(f.hub.db(), "panel-test")
        .await
        .unwrap();
    let url = format!("{}/app?token={token}", f.base.replace("http://", "ws://"));
    let (ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    ws
}

async fn app_call(ws: &mut AppWs, id: u64, op: &str) -> serde_json::Value {
    ws.send(Message::Text(
        json!({ "id": id, "op": op }).to_string().into(),
    ))
    .await
    .unwrap();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("the hub went quiet")
            .expect("the hub hung up")
            .unwrap();
        let Message::Text(text) = msg else { continue };
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        if value["t"] == "reply" && value["id"] == id {
            assert!(value["err"].is_null(), "{}", value["err"]);
            return value["ok"].clone();
        }
    }
}

async fn close_app(ws: &mut AppWs) {
    ws.close(None).await.unwrap();
    while let Some(Ok(_)) = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("the app socket didn't close")
    {}
}

#[tokio::test]
async fn an_open_phone_panel_keeps_the_phone_awake_until_it_closes() {
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    corra_hub::phone::panel_open(&f.hub).await;
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the phone slept while its panel was open"
    );
    corra_hub::phone::panel_close(&f.hub).await;
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
    assert_eq!(f.stops(), 1);
}

#[tokio::test]
async fn reconnecting_the_phone_stream_on_one_app_does_not_keep_the_panel_watched() {
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    let mut app = app_socket(&f).await;
    app_call(&mut app, 1, "phone_open").await;
    app_call(&mut app, 2, "phone_open").await;
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the phone slept while its panel was open"
    );
    app_call(&mut app, 3, "phone_close").await;
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Asleep,
        "reopening the screen stream left an extra panel watcher behind"
    );
    close_app(&mut app).await;
}

#[tokio::test]
async fn two_apps_showing_the_phone_panel_keep_it_awake_until_both_close() {
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    let mut first = app_socket(&f).await;
    let mut second = app_socket(&f).await;
    app_call(&mut first, 1, "phone_open").await;
    app_call(&mut second, 1, "phone_open").await;
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Connected);
    app_call(&mut first, 2, "phone_close").await;
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "closing one app let the phone sleep while another app showed its panel"
    );
    assert_eq!(
        f.stops(),
        0,
        "closing one app stopped the screen stream the other app was showing"
    );
    app_call(&mut second, 2, "phone_close").await;
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
    assert_eq!(f.stops(), 1);
    close_app(&mut first).await;
    close_app(&mut second).await;
}

#[tokio::test]
async fn an_app_socket_dropping_releases_its_phone_panel_watch() {
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    let mut app = app_socket(&f).await;
    app_call(&mut app, 1, "phone_open").await;
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Connected);
    close_app(&mut app).await;
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Asleep,
        "a dropped app socket left the phone panel watched"
    );
    assert_eq!(
        f.stops(),
        1,
        "a dropped app socket left the screen stream running"
    );
    let mut again = app_socket(&f).await;
    app_call(&mut again, 1, "phone_open").await;
    let hub = f.hub.clone();
    crate::until(
        &f.hub,
        "the phone waking for its reconnected panel",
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
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the reconnected app's open panel didn't keep the phone awake"
    );
    close_app(&mut again).await;
}
