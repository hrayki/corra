use std::io::Read;
use std::net::SocketAddr;

use corra_hub::hub::{HubRef, NewProject};
use corra_proto::app::{AppCall, HubToApp};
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
    let plain = client
        .get(format!("http://{addr}/"))
        .header("accept-encoding", "identity")
        .send()
        .await
        .unwrap();
    assert_eq!(plain.status(), reqwest::StatusCode::OK);
    assert!(plain.headers().get("content-encoding").is_none());
    let plain_etag = plain
        .headers()
        .get("etag")
        .expect("missing etag on plain /")
        .to_str()
        .unwrap()
        .to_string();
    assert!(plain_etag.starts_with('"') && plain_etag.ends_with('"'));

    let gzipped = client
        .get(format!("http://{addr}/"))
        .header("accept-encoding", "gzip")
        .send()
        .await
        .unwrap();
    assert_eq!(gzipped.status(), reqwest::StatusCode::OK);
    assert_eq!(
        gzipped
            .headers()
            .get("content-encoding")
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    let gzip_etag = gzipped
        .headers()
        .get("etag")
        .expect("missing etag on gzip /")
        .to_str()
        .unwrap()
        .to_string();
    assert_ne!(plain_etag, gzip_etag);

    let cached_plain = client
        .get(format!("http://{addr}/"))
        .header("accept-encoding", "identity")
        .header("if-none-match", &plain_etag)
        .send()
        .await
        .unwrap();
    assert_eq!(cached_plain.status(), reqwest::StatusCode::NOT_MODIFIED);
    assert!(cached_plain.bytes().await.unwrap().is_empty());

    let cached_gzip = client
        .get(format!("http://{addr}/"))
        .header("accept-encoding", "gzip")
        .header("if-none-match", &gzip_etag)
        .send()
        .await
        .unwrap();
    assert_eq!(cached_gzip.status(), reqwest::StatusCode::NOT_MODIFIED);
    assert!(cached_gzip.bytes().await.unwrap().is_empty());

    let wrong_variant = client
        .get(format!("http://{addr}/"))
        .header("accept-encoding", "identity")
        .header("if-none-match", &gzip_etag)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_variant.status(), reqwest::StatusCode::OK);
}

#[tokio::test]
async fn the_app_and_a_themes_scene_are_served_under_their_own_policies() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, _hub) = start_hub(dir.path()).await;
    let app = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/csp.json");
    let scene = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/csp-scene.json");
    for (page, file) in [("", app), ("scene.html", scene)] {
        let got = reqwest::Client::new()
            .get(format!("http://{addr}/{page}"))
            .send()
            .await
            .unwrap();
        let file = std::fs::read_to_string(file).unwrap();
        let directives: Vec<String> = serde_json::from_str(&file).unwrap();
        assert_eq!(
            got.headers()["content-security-policy"],
            directives.join("; ").as_str()
        );
    }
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
        events.iter().all(|e| match &e.event {
            Event::ItemStarted { item, .. } => match &item.body {
                ItemBody::ToolCall {
                    input,
                    output,
                    subagent,
                    ..
                } => input.is_null() && output.is_none() && subagent.is_none(),
                ItemBody::UserMessage { .. }
                | ItemBody::AgentMessage { .. }
                | ItemBody::Reasoning { .. }
                | ItemBody::Todos { .. }
                | ItemBody::TaskResult { .. }
                | ItemBody::AgentInfo { .. }
                | ItemBody::Compaction { .. }
                | ItemBody::Download { .. }
                | ItemBody::Shown { .. } => true,
            },
            Event::Session { .. }
            | Event::TurnStarted { .. }
            | Event::ItemCompleted { .. }
            | Event::Request { .. }
            | Event::RequestResolved { .. }
            | Event::TurnCompleted { .. }
            | Event::SettingsChanged { .. }
            | Event::Checkpoint { .. }
            | Event::Status { .. }
            | Event::Compacted { .. }
            | Event::Notice { .. }
            | Event::Unread { .. } => true,
        }),
        "superseded tool_call item_started should be stubbed"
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

async fn read_sub_frames(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    req_id: u64,
    tid: ThreadId,
) -> (bool, Vec<StoredEvent>, i64) {
    let mut saw_reset = false;
    let mut got = Vec::new();
    loop {
        let (_, _, msg) = next_app_msg(ws).await;
        match msg {
            HubToApp::Reset { thread } if thread == tid => saw_reset = true,
            HubToApp::Window { thread, events, .. } if thread == tid => got = events,
            HubToApp::Events { thread, events } if thread == tid => got.extend(events),
            HubToApp::Reply { id, ok, err } if id == req_id => {
                assert!(err.is_none(), "subscribe failed: {err:?}");
                return (saw_reset, got, ok.unwrap()["last_seq"].as_i64().unwrap());
            }
            HubToApp::Snapshot { .. }
            | HubToApp::Project { .. }
            | HubToApp::ProjectRemoved { .. }
            | HubToApp::ProjectStatus { .. }
            | HubToApp::Machine { .. }
            | HubToApp::Thread { .. }
            | HubToApp::ThreadRemoved { .. }
            | HubToApp::Reset { .. }
            | HubToApp::Window { .. }
            | HubToApp::Events { .. }
            | HubToApp::Delta { .. }
            | HubToApp::Status { .. }
            | HubToApp::Queue { .. }
            | HubToApp::Usage { .. }
            | HubToApp::AsksAccess { .. }
            | HubToApp::Working { .. }
            | HubToApp::Sent { .. }
            | HubToApp::NotSent { .. }
            | HubToApp::TakenBack { .. }
            | HubToApp::HubUpdate { .. }
            | HubToApp::GithubAuth { .. }
            | HubToApp::ChatgptAuth { .. }
            | HubToApp::Settings { .. }
            | HubToApp::Picks { .. }
            | HubToApp::Logins { .. }
            | HubToApp::Accounts { .. }
            | HubToApp::Servers { .. }
            | HubToApp::Choices { .. }
            | HubToApp::Notify { .. }
            | HubToApp::SignedOut
            | HubToApp::TermOutput { .. }
            | HubToApp::TermExit { .. }
            | HubToApp::PhoneStatus { .. }
            | HubToApp::PhoneVideo { .. }
            | HubToApp::PhoneFrame { .. }
            | HubToApp::Reply { .. } => {}
        }
    }
}

async fn empty_thread(hub: &HubRef, name: &str) -> ThreadId {
    let p = hub
        .create_project(NewProject {
            name: name.into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let tid = new_id();
    let t = Thread {
        id: tid,
        project: p.id,
        title: name.into(),
        agent: AgentKind::Claude,
        machine: None,
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 0,
        updated_at: 0,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    tid
}

#[tokio::test]
async fn subscribe_after_ts_resets_on_rewind_and_restored_database() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = start_hub(dir.path()).await;
    let tid = empty_thread(&hub, "ts-check").await;
    let add = async |ts: i64, v: Value| {
        let e: Event = serde_json::from_value(v).unwrap();
        hub.append(tid, None, ts, e).await.unwrap();
    };
    for (turn, ts) in [("t1", 100), ("t2", 200)] {
        add(ts, json!({ "kind": "turn_started", "turn": turn, "settings": {}, "input": [{ "type": "text", "text": turn }] })).await;
        add(ts + 1, json!({ "kind": "item_completed", "turn": turn, "item": { "id": format!("{turn}-m"), "type": "agent_message", "text": turn } })).await;
        add(
            ts + 2,
            json!({ "kind": "turn_completed", "turn": turn, "outcome": "completed" }),
        )
        .await;
    }
    let old_ts = hub.db().event_at(tid, 6).await.unwrap().unwrap().ts;

    let (mut ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/app?client=web&mobile=0&enc=deflate"
    ))
    .await
    .unwrap();
    let _ = next_app_msg(&mut ws).await;

    ws.send(Message::Text(
        json!({ "id": 1, "op": "subscribe", "thread": tid, "after_seq": 6, "after_ts": old_ts, "tail": 4 })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let (reset1, evs1, last1) = read_sub_frames(&mut ws, 1, tid).await;
    assert!(!reset1 && evs1.is_empty() && last1 == 6);

    hub.db().delete_events_after(tid, 3).await.unwrap();
    for (turn, ts) in [("t2-new", 300), ("t3-new", 400)] {
        add(ts, json!({ "kind": "turn_started", "turn": turn, "settings": {}, "input": [{ "type": "text", "text": turn }] })).await;
        add(ts + 1, json!({ "kind": "item_completed", "turn": turn, "item": { "id": format!("{turn}-m"), "type": "agent_message", "text": turn } })).await;
        add(
            ts + 2,
            json!({ "kind": "turn_completed", "turn": turn, "outcome": "completed" }),
        )
        .await;
    }
    ws.send(Message::Text(
        json!({ "id": 2, "op": "subscribe", "thread": tid, "after_seq": 6, "after_ts": old_ts, "tail": 4 })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let (reset2, evs2, last2) = read_sub_frames(&mut ws, 2, tid).await;
    assert!(reset2, "rewind reusing seqs should trigger reset");
    assert_eq!(last2, 9);
    assert!(
        evs2.iter()
            .any(|e| matches!(&e.event, Event::TurnStarted { turn, .. } if turn == "t2-new")),
        "new turn after rewind should be sent"
    );

    let cur_ts = hub.db().event_at(tid, 6).await.unwrap().unwrap().ts;
    let conn = crate::db_file(dir.path());
    conn.execute(
        "UPDATE events SET ts = 999 WHERE thread = ?1 AND seq = 6",
        [tid.to_string()],
    )
    .unwrap();
    ws.send(Message::Text(
        json!({ "id": 3, "op": "subscribe", "thread": tid, "after_seq": 6, "after_ts": cur_ts, "tail": 4 })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let (reset3, evs3, _) = read_sub_frames(&mut ws, 3, tid).await;
    assert!(
        reset3 && !evs3.is_empty(),
        "restored DB with different ts at after_seq should trigger reset"
    );
}

#[tokio::test]
async fn subscribe_catches_live_events_committed_during_window() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, hub) = start_hub(dir.path()).await;
    let heavy = seed_realistic(&hub).await;

    let (mut ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/app?client=web&mobile=0&enc=deflate"
    ))
    .await
    .unwrap();
    let _ = next_app_msg(&mut ws).await;

    let writer_hub = hub.clone();
    let writer = tokio::spawn(async move {
        for i in 0..20 {
            let e: Event = serde_json::from_value(json!({
                "kind": "item_completed",
                "turn": "t5",
                "item": { "id": format!("live-{i}"), "type": "agent_message", "text": "live" }
            }))
            .unwrap();
            writer_hub.append(heavy, None, 2000 + i, e).await.unwrap();
        }
    });

    ws.send(Message::Text(
        json!({ "id": 1, "op": "subscribe", "thread": heavy, "after_seq": 5, "tail": 4 })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let mut got: std::collections::BTreeSet<i64> = std::collections::BTreeSet::new();
    let mut blocks: Vec<corra_proto::FoldBlock> = vec![];
    let mut from_seq = 0_i64;
    let sub_last = loop {
        let (_, _, msg) = next_app_msg(&mut ws).await;
        if let HubToApp::Window {
            events,
            from_seq: f,
            folds,
            ..
        } = msg
        {
            from_seq = f;
            blocks.extend(folds.unwrap_or_default());
            for e in events {
                got.insert(e.seq);
            }
        } else if let HubToApp::Events { events, .. } = msg {
            for e in events {
                got.insert(e.seq);
            }
        } else if let HubToApp::Reply { id: 1, ok, err } = msg {
            assert!(err.is_none());
            break ok.unwrap()["last_seq"].as_i64().unwrap();
        }
    };
    writer.await.unwrap();
    let db_last = hub.db().thread(heavy).await.unwrap().unwrap().last_seq;
    while got.last().copied().unwrap_or(0) < db_last {
        let (_, _, msg) = next_app_msg(&mut ws).await;
        if let HubToApp::Events { events, .. } = msg {
            for e in events {
                got.insert(e.seq);
            }
        }
    }
    assert!(sub_last >= from_seq && from_seq > 0);
    assert!(
        !blocks.is_empty(),
        "a huge folded turn should come back folded"
    );
    let folded = folded_seqs(&blocks);
    assert!(
        got.is_disjoint(&folded),
        "the window sent folded events it also marked folded"
    );
    for seq in from_seq..=db_last {
        assert!(
            got.contains(&seq) || folded.contains(&seq),
            "lost seq {seq} in [{from_seq}..={db_last}]"
        );
    }
    let ranges: Vec<corra_proto::FoldRange> = blocks
        .iter()
        .flat_map(|b| b.ranges.iter().cloned())
        .collect();
    let fetched = corra_hub::calls::exec_call(
        &hub,
        AppCall::FoldEvents {
            thread: heavy,
            ranges,
        },
    )
    .await
    .unwrap();
    let fetched: Vec<StoredEvent> = serde_json::from_value(fetched).unwrap();
    let fetched: std::collections::BTreeSet<i64> = fetched.into_iter().map(|e| e.seq).collect();
    assert_eq!(fetched, folded, "folding lost or duplicated events");
}

fn folded_seqs(blocks: &[corra_proto::FoldBlock]) -> std::collections::BTreeSet<i64> {
    let mut folded = std::collections::BTreeSet::new();
    for b in blocks {
        for r in &b.ranges {
            for seq in r.from_seq..=r.to_seq {
                folded.insert(seq);
            }
        }
    }
    folded
}

#[tokio::test]
async fn create_thread_with_client_id_deduplicates_concurrent_and_sequential_calls() {
    let dir = tempfile::tempdir().unwrap();
    let (_addr, hub) = start_hub(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "dedup".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let make = |cid: String| {
        let hub = hub.clone();
        async move {
            hub.create_thread_once(
                corra_hub::hub::NewThread::new(p.id, AgentKind::Claude),
                vec![],
                Some(cid),
            )
            .await
        }
    };
    let cid1 = new_id();
    let (a, b) = tokio::join!(make(cid1.to_string()), make(cid1.to_string()));
    let (a, b) = (a.unwrap(), b.unwrap());
    let c = make(cid1.to_string()).await.unwrap();
    assert_eq!(a.id, cid1);
    assert_eq!(a.id, b.id);
    assert_eq!(a.id, c.id);
    assert_eq!(a.id.get_version(), Some(uuid::Version::SortRand));

    let cid2 = new_id();
    let d = make(cid2.to_string()).await.unwrap();
    assert_eq!(d.id, cid2);
    assert_eq!(hub.db().threads().await.unwrap().len(), 2);

    hub.change_thread(
        cid1,
        corra_hub::hub::ThreadChange {
            hidden: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    hub.delete_thread(cid1).await.unwrap();
    assert!(make(cid1.to_string()).await.is_err());

    for bad in [
        String::new(),
        "not-a-uuid".into(),
        "550e8400-e29b-41d4-a716-446655440000".into(),
        "886313e1-3b8a-5372-9b90-0c9aee199e5d".into(),
    ] {
        assert!(make(bad).await.is_err());
    }
    assert_eq!(hub.db().threads().await.unwrap().len(), 1);
}
