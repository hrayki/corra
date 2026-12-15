use std::io::Read;
use std::net::SocketAddr;

use corra_hub::hub::{HubRef, NewProject};
use corra_proto::app::HubToApp;
use corra_proto::*;
use flate2::read::ZlibDecoder;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

const MAX_SNAPSHOT_WIRE_BYTES: usize = 24 * 1024;
const MAX_THREAD_OPEN_WIRE_BYTES: usize = 32 * 1024;
const MAX_CACHED_REOPEN_WIRE_BYTES: usize = 512;

fn decode_frame(msg: Message) -> (usize, bool, HubToApp) {
    if let Message::Binary(bytes) = msg {
        let len = bytes.len();
        let mut out = String::new();
        ZlibDecoder::new(bytes.as_ref())
            .read_to_string(&mut out)
            .unwrap();
        let parsed: HubToApp = serde_json::from_str(&out).unwrap();
        return (len, true, parsed);
    }
    if let Message::Text(text) = msg {
        let len = text.len();
        let parsed: HubToApp = serde_json::from_str(&text).unwrap();
        return (len, false, parsed);
    }
    panic!("unexpected websocket frame {msg:?}");
}

async fn start_hub(dir: &std::path::Path) -> (String, HubRef) {
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let app = corra_hub::finish(built.router);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    (format!("127.0.0.1:{}", addr.port()), hub)
}

async fn seed_realistic(hub: &HubRef) -> ThreadId {
    let mut projects = Vec::new();
    for i in 0..4 {
        let p = hub
            .create_project(NewProject {
                name: format!("project-{i}"),
                ..Default::default()
            })
            .await
            .unwrap();
        projects.push(p.id);
    }
    let mut heavy = new_id();
    for i in 0..60 {
        let id = new_id();
        if i == 0 {
            heavy = id;
        }
        let t = Thread {
            id,
            project: projects[i % projects.len()],
            title: format!("Realistic thread title number {i} covering work"),
            agent: AgentKind::Claude,
            machine: None,
            session_id: Some(format!("sess-{i}")),
            cwd: format!("/root/projects/project-{}", i % projects.len()),
            settings: AgentSettings::default(),
            status: ThreadStatus::Idle,
            last_seq: 0,
            last_reply_seq: 0,
            seen_seq: 0,
            created_at: 1_700_000_000_000 + i as i64 * 1000,
            updated_at: 1_700_000_000_000 + i as i64 * 1000,
            pinned_at: None,
            settled_at: (i > 10).then_some(1_700_000_100_000),
            hidden_at: None,
            started_by: None,
            nested: false,
            worktree: None,
        };
        hub.db().insert_thread(&t).await.unwrap();
    }
    let add = async |v: Value| {
        let e: Event = serde_json::from_value(v).unwrap();
        hub.append(heavy, None, 1, e).await.unwrap();
    };
    let big_cmd = format!("cargo test -- {}", "arg ".repeat(300));
    let big_out = "stdout line with realistic output\n".repeat(120);
    for (turn, pairs) in [
        ("t1", 10_usize),
        ("t2", 10),
        ("t3", 500),
        ("t4", 30),
        ("t5", 30),
    ] {
        add(json!({ "kind": "turn_started", "turn": turn, "settings": {}, "input": [{ "type": "text", "text": format!("Work on {turn}") }] })).await;
        for j in 0..pairs {
            let item_id = format!("{turn}-tool-{j}");
            add(json!({
                "kind": "item_started",
                "turn": turn,
                "item": { "id": item_id, "type": "tool_call", "name": "Bash", "input": { "command": big_cmd }, "status": "running" }
            }))
            .await;
            add(json!({
                "kind": "item_completed",
                "turn": turn,
                "item": {
                    "id": item_id,
                    "type": "tool_call",
                    "name": "Bash",
                    "input": { "command": big_cmd },
                    "output": { "text": big_out, "is_error": false, "images": [] },
                    "status": "completed"
                }
            }))
            .await;
        }
        add(json!({ "kind": "item_completed", "turn": turn, "item": { "id": format!("{turn}-msg"), "type": "agent_message", "text": "Finished the step cleanly." } })).await;
        add(json!({ "kind": "turn_completed", "turn": turn, "outcome": "completed" })).await;
    }
    heavy
}

#[tokio::test]
async fn static_index_sends_etag_and_answers_304() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, _hub) = start_hub(dir.path()).await;
    let client = reqwest::Client::new();
    let first = client.get(format!("http://{addr}/")).send().await.unwrap();
    assert_eq!(first.status(), reqwest::StatusCode::OK);
    let etag = first
        .headers()
        .get("etag")
        .expect("missing etag on /")
        .to_str()
        .unwrap()
        .to_string();
    assert!(etag.starts_with('"') && etag.ends_with('"'));

    let cached = client
        .get(format!("http://{addr}/"))
        .header("if-none-match", &etag)
        .send()
        .await
        .unwrap();
    assert_eq!(cached.status(), reqwest::StatusCode::NOT_MODIFIED);
    assert!(cached.bytes().await.unwrap().is_empty());
}

async fn next_app_msg(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> (usize, bool, HubToApp) {
    loop {
        let msg = ws.next().await.unwrap().unwrap();
        if matches!(msg, Message::Ping(_) | Message::Pong(_)) {
            continue;
        }
        return decode_frame(msg);
    }
}

async fn read_subscribe(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    req_id: u64,
) -> (usize, usize, usize, i64, Option<(bool, Vec<StoredEvent>)>) {
    let mut total_bytes = 0_usize;
    let mut windows = 0_usize;
    let mut event_frames = 0_usize;
    let mut window = None;
    loop {
        let (bytes, _compressed, msg) = next_app_msg(ws).await;
        if let HubToApp::Window {
            events, earlier, ..
        } = msg
        {
            total_bytes += bytes;
            windows += 1;
            window = Some((earlier, events));
        } else if matches!(msg, HubToApp::Events { .. }) {
            total_bytes += bytes;
            event_frames += 1;
        } else if let HubToApp::Reply { id, ok, err } = msg {
            if id != req_id {
                continue;
            }
            total_bytes += bytes;
            assert!(err.is_none(), "subscribe failed: {err:?}");
            let last = ok.unwrap()["last_seq"].as_i64().unwrap();
            return (total_bytes, windows, event_frames, last, window);
        } else if matches!(msg, HubToApp::Queue { .. } | HubToApp::Status { .. }) {
            total_bytes += bytes;
        }
    }
}

#[tokio::test]
async fn ws_deflate_and_tail_cap_keep_open_and_reopen_within_wire_budgets() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = start_hub(dir.path()).await;
    let heavy = seed_realistic(&hub).await;

    let (mut ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/app?client=web&mobile=0&enc=deflate"
    ))
    .await
    .unwrap();

    let (snap_bytes, snap_compressed, snap_msg) = next_app_msg(&mut ws).await;
    assert!(snap_compressed, "snapshot should arrive deflated");
    assert!(
        snap_bytes <= MAX_SNAPSHOT_WIRE_BYTES,
        "snapshot wire bytes {snap_bytes} exceeded budget {MAX_SNAPSHOT_WIRE_BYTES}"
    );
    assert!(
        matches!(snap_msg, HubToApp::Snapshot { threads, .. } if threads.len() == 60),
        "snapshot should carry all 60 fixture threads"
    );

    ws.send(Message::Text(
        json!({ "id": 1, "op": "subscribe", "thread": heavy, "after_seq": 0, "tail": 4 })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let (open_bytes, windows, _, last_seq, window) = read_subscribe(&mut ws, 1).await;
    let (earlier, events) = window.expect("expected a tail window");
    assert_eq!(windows, 1);
    assert!(earlier, "giant turn should be deferred behind earlier");
    assert!(events.len() <= corra_hub::hub::threads::TAIL_MAX_EVENTS as usize);
    assert!(
        events.iter().all(|e| !matches!(
            &e.event,
            Event::ItemStarted { item, .. } if matches!(item.body, ItemBody::ToolCall { .. })
        )),
        "superseded tool_call item_started should be stripped"
    );
    assert!(last_seq > 1000);
    assert!(
        open_bytes <= MAX_THREAD_OPEN_WIRE_BYTES,
        "thread open wire bytes {open_bytes} exceeded budget {MAX_THREAD_OPEN_WIRE_BYTES}"
    );

    ws.send(Message::Text(
        json!({ "id": 2, "op": "subscribe", "thread": heavy, "after_seq": last_seq, "tail": 4 })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let (reopen_bytes, reopen_windows, reopen_events, reopen_last, _) =
        read_subscribe(&mut ws, 2).await;
    assert_eq!(
        (reopen_windows, reopen_events, reopen_last),
        (0, 0, last_seq)
    );
    assert!(
        reopen_bytes <= MAX_CACHED_REOPEN_WIRE_BYTES,
        "cached reopen wire bytes {reopen_bytes} exceeded budget {MAX_CACHED_REOPEN_WIRE_BYTES}"
    );

    ws.send(Message::Text(
        json!({ "id": 3, "op": "ping" }).to_string().into(),
    ))
    .await
    .unwrap();
    loop {
        let (_, _, msg) = next_app_msg(&mut ws).await;
        if let HubToApp::Reply { id: 3, err, .. } = msg {
            assert!(err.is_none());
            break;
        }
    }
}

#[tokio::test]
async fn event_queries_use_indexes_without_scanning_events() {
    let dir = tempfile::tempdir().unwrap();
    let (_addr, hub) = start_hub(dir.path()).await;
    let heavy = seed_realistic(&hub).await;
    let conn = crate::db_file(dir.path());
    let queries = [
        "EXPLAIN QUERY PLAN SELECT seq FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' AND seq < 9999 ORDER BY seq DESC LIMIT 5",
        "EXPLAIN QUERY PLAN SELECT seq, ts, data FROM events WHERE thread = ?1 AND seq >= 100 AND seq < 500 ORDER BY seq",
        "EXPLAIN QUERY PLAN SELECT seq, ts, data FROM events WHERE thread = ?1 AND seq > 100 ORDER BY seq LIMIT 500",
        "EXPLAIN QUERY PLAN SELECT seq, ts, data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'session' AND seq < 500 ORDER BY seq DESC LIMIT 1",
    ];
    for sql in queries {
        let mut st = conn.prepare(sql).unwrap();
        let details: Vec<String> = st
            .query_map([heavy.to_string()], |r| r.get::<_, String>(3))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        let joined = details.join(" | ");
        assert!(
            !joined.contains("SCAN events"),
            "query scanned events table: {sql} => {joined}"
        );
        assert!(
            joined.contains("SEARCH events"),
            "query did not use index search: {sql} => {joined}"
        );
    }
}
