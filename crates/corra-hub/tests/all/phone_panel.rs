use std::time::Duration;

use corra_proto::app::{AppCall, HubToApp, SettingChange};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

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

async fn app_call(ws: &mut AppWs, id: u64, op: &str) -> serde_json::Value {
    ws.send(Message::Text(
        json!({ "id": id, "op": op }).to_string().into(),
    ))
    .await
    .unwrap();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap_or_else(|_| panic!("the hub didn't answer {op}"))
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

async fn idle_out(f: &Fixture, phone_id: MachineId) {
    f.hub.touch_machine_at(phone_id, now_ms() - 2 * 3600 * 1000);
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
}

async fn flush_phone(f: &Fixture) {
    corra_hub::phone::panel_action(&f.hub, PhoneOp::Ui)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_direct_phone_panel_keeps_the_phone_awake_and_restarts_idle_on_close() {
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
        "the phone slept while its panel was open"
    );
    corra_hub::calls::exec_call(&f.hub, AppCall::PhoneClose)
        .await
        .unwrap();
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the idle clock didn't restart when the panel closed"
    );
    flush_phone(&f).await;
    assert_eq!(f.stops(), 1);
    idle_out(&f, phone_id).await;
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
}

#[tokio::test]
async fn reopening_the_phone_stream_on_one_app_does_not_keep_the_panel_watched() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    let (_token, mut app) = connect_app(&f, "one").await;
    app_call(&mut app, 1, "phone_open").await;
    app_call(&mut app, 2, "phone_open").await;
    idle_out(&f, phone_id).await;
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the phone slept while its panel was open"
    );
    app_call(&mut app, 3, "phone_close").await;
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the idle clock didn't restart when the panel closed"
    );
    flush_phone(&f).await;
    assert_eq!(f.stops(), 1);
    close_app(&mut app).await;
    flush_phone(&f).await;
    assert_eq!(f.stops(), 1, "closing the socket stopped the stream again");
    idle_out(&f, phone_id).await;
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Asleep,
        "reopening the screen stream left an extra panel watcher behind"
    );
}

#[tokio::test]
async fn two_apps_keep_the_phone_awake_until_both_close() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    let (_token_a, mut app_a) = connect_app(&f, "first").await;
    let (_token_b, mut app_b) = connect_app(&f, "second").await;
    app_call(&mut app_a, 1, "phone_open").await;
    app_call(&mut app_b, 1, "phone_open").await;
    idle_out(&f, phone_id).await;
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Connected);
    app_call(&mut app_a, 2, "phone_close").await;
    flush_phone(&f).await;
    assert_eq!(
        f.stops(),
        0,
        "closing one app stopped the screen stream the other app was showing"
    );
    idle_out(&f, phone_id).await;
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "closing one app let the phone sleep while another app showed its panel"
    );
    close_app(&mut app_a).await;
    app_call(&mut app_b, 2, "phone_close").await;
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the idle clock didn't restart when the last panel closed"
    );
    flush_phone(&f).await;
    assert_eq!(f.stops(), 1);
    idle_out(&f, phone_id).await;
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
    close_app(&mut app_b).await;
    assert_eq!(
        f.stops(),
        1,
        "closing already-closed sockets stopped it again"
    );
}

#[tokio::test]
async fn two_apps_keep_the_phone_awake_until_both_sockets_drop() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    let (_token_a, mut app_a) = connect_app(&f, "first").await;
    let (_token_b, mut app_b) = connect_app(&f, "second").await;
    app_call(&mut app_a, 1, "phone_open").await;
    app_call(&mut app_b, 1, "phone_open").await;
    close_app(&mut app_a).await;
    flush_phone(&f).await;
    assert_eq!(
        f.stops(),
        0,
        "dropping one app's socket stopped the other app's screen stream"
    );
    idle_out(&f, phone_id).await;
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "dropping one app's socket let the phone sleep while the other watched"
    );
    close_app(&mut app_b).await;
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the idle clock didn't restart when the last socket dropped"
    );
    flush_phone(&f).await;
    assert_eq!(
        f.stops(),
        1,
        "dropping the last app's socket left the screen stream running"
    );
    idle_out(&f, phone_id).await;
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Asleep,
        "a dropped last app socket kept the phone panel watched"
    );
}

#[tokio::test]
async fn an_app_socket_dropping_releases_its_watch_and_a_reconnected_app_watches_again() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    let (token, mut app) = connect_app(&f, "panel").await;
    app_call(&mut app, 1, "phone_open").await;
    idle_out(&f, phone_id).await;
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Connected);
    close_app(&mut app).await;
    corra_hub::lifecycle::sweep(&f.hub).await.unwrap();
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the idle clock didn't restart when the socket dropped"
    );
    flush_phone(&f).await;
    assert_eq!(
        f.stops(),
        1,
        "a dropped app socket left the screen stream running"
    );
    idle_out(&f, phone_id).await;
    assert_eq!(machine_status(&f, phone_id).await, MachineStatus::Asleep);
    let mut again = reconnect_app(&f, &token).await;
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
    idle_out(&f, phone_id).await;
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Connected,
        "the reconnected app's open panel didn't keep the phone awake"
    );
    close_app(&mut again).await;
}

#[tokio::test]
async fn down_clears_phone_panel_viewers() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    let (_token, mut app) = connect_app(&f, "panel").await;
    app_call(&mut app, 1, "phone_open").await;
    corra_hub::phone::down(&f.hub).await.unwrap();
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    idle_out(&f, phone_id).await;
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Asleep,
        "stopping the phone left a stale panel viewer keeping it awake"
    );
    close_app(&mut app).await;
}

#[tokio::test]
async fn disabling_the_phone_clears_phone_panel_viewers() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    let (_token, mut app) = connect_app(&f, "panel").await;
    app_call(&mut app, 1, "phone_open").await;
    f.hub
        .change_setting(SettingChange::Phone(false))
        .await
        .unwrap();
    f.hub
        .change_setting(SettingChange::Phone(true))
        .await
        .unwrap();
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    end_turn(&f.hub, f.thread_a).await;
    idle_out(&f, phone_id).await;
    assert_eq!(
        machine_status(&f, phone_id).await,
        MachineStatus::Asleep,
        "turning the phone off left a stale panel viewer keeping it awake"
    );
    close_app(&mut app).await;
}

#[tokio::test]
async fn the_live_screen_reaches_only_the_apps_showing_it() {
    let _lock = TUNNELS.lock().await;
    let f = fixture().await;
    let phone_id = start_as(&f, f.machine_a, f.thread_a).await;
    let (_token_a, mut watching) = connect_app(&f, "watching").await;
    let (_token_b, mut elsewhere) = connect_app(&f, "elsewhere").await;
    app_call(&mut watching, 1, "phone_open").await;
    corra_hub::phone::frame(&f.hub, phone_id, "Z29vZA==".into(), false, true);
    f.hub
        .publish(corra_hub::hub::Outbound::All(HubToApp::Picks {
            picks: vec![],
        }));
    let heard = async |app: &mut AppWs| {
        let mut kinds = vec![];
        while kinds.last().is_none_or(|k| k != "picks") {
            let msg = tokio::time::timeout(Duration::from_secs(5), app.next())
                .await
                .expect("the hub went quiet")
                .unwrap()
                .unwrap();
            if let Message::Text(text) = msg {
                let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                kinds.push(value["t"].as_str().unwrap().to_string());
            }
        }
        kinds.contains(&"phone_frame".to_string())
    };
    assert!(heard(&mut watching).await);
    assert!(!heard(&mut elsewhere).await);
}
