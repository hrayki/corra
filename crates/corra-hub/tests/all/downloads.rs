use corra_hub::db::NewMachine;
use corra_hub::hub::{NewProject, hash_token, new_token};
use corra_proto::app::AppCall;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use tokio::sync::mpsc;

#[tokio::test]
async fn streaming_download_requires_auth_and_streams_large_files_from_runner() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let app = corra_hub::finish(built.router);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let machine_token = new_token("cm");
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: "existing".into(),
            project: None,
            size: "existing".into(),
            disk_gb: None,
            token_hash: hash_token(&machine_token),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    let p = hub
        .create_project(NewProject {
            name: "proj".into(),
            provider: Some("existing".into()),
            machine: Some(machine.id),
            ..Default::default()
        })
        .await
        .unwrap();
    let thread = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(machine.id),
        session_id: None,
        cwd: "/work".into(),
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
    hub.db().insert_thread(&thread).await.unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine.id, tx, Default::default()).await;

    let payload: Vec<u8> = (0..(6 << 20)).map(|i| (i % 251) as u8).collect();
    let payload_send = payload.clone();
    let hub_bg = hub.clone();
    let base_bg = base.clone();
    let runner_task = tokio::spawn(async move {
        let Some(HubMsg::Request {
            id,
            body: RunnerRequest::StreamFile { path, .. },
        }) = rx.recv().await
        else {
            panic!("expected StreamFile request");
        };
        assert_eq!(path, "/work/missing.txt");
        hub_bg.resolve_pending(
            machine.id,
            id,
            Err("reading /work/missing.txt: No such file or directory (os error 2)".into()),
        );
        for _ in 0..2 {
            let Some(HubMsg::Request {
                id,
                body: RunnerRequest::StreamFile { transfer, path },
            }) = rx.recv().await
            else {
                panic!("expected StreamFile request");
            };
            assert_eq!(path, "/work/artifacts/big.bin");
            hub_bg.resolve_pending(machine.id, id, Ok(serde_json::json!({ "ok": true })));
            let put = reqwest::Client::new()
                .put(format!("{base_bg}/runner/download/{transfer}"))
                .bearer_auth(&machine_token)
                .header("content-type", "application/octet-stream")
                .header("content-length", payload_send.len())
                .header("x-corra-filename", "big.bin")
                .body(payload_send.clone())
                .send()
                .await
                .unwrap();
            assert_eq!(put.status(), 204);
        }
    });

    let missing = corra_hub::calls::exec_call(
        &hub,
        AppCall::PrepareDownload {
            thread: thread.id,
            path: "missing.txt".into(),
        },
    )
    .await
    .unwrap_err();
    assert!(missing.to_string().contains("No such file"), "{missing:#}");

    let prepared = corra_hub::calls::exec_call(
        &hub,
        AppCall::PrepareDownload {
            thread: thread.id,
            path: "artifacts/big.bin".into(),
        },
    )
    .await
    .unwrap();
    let dl_path = prepared["url"].as_str().unwrap().to_string();
    let dl_url = format!("{base}{dl_path}");

    let client = reqwest::Client::new();
    let unauth = client.get(&dl_url).send().await.unwrap();
    assert_eq!(unauth.status(), 401);

    let session_tok = corra_hub::auth::create_device_session(hub.db(), "test")
        .await
        .unwrap();

    let resp = client
        .get(&dl_url)
        .header("cookie", format!("corra_session={session_tok}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"big.bin\"; filename*=UTF-8''big.bin")
    );
    assert_eq!(
        resp.headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok()),
        Some("6291456")
    );
    let got = resp.bytes().await.unwrap();
    assert_eq!(got.len(), payload.len());
    assert_eq!(got.as_ref(), payload.as_slice());

    let again = client
        .get(&dl_url)
        .header("cookie", format!("corra_session={session_tok}"))
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), 200);
    assert_eq!(again.bytes().await.unwrap().as_ref(), payload.as_slice());
    runner_task.await.unwrap();
}

#[tokio::test]
async fn files_download_tool_stats_path_and_emits_download_card_event() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();

    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: "existing".into(),
            project: None,
            size: "existing".into(),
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
            name: "proj".into(),
            provider: Some("existing".into()),
            machine: Some(machine.id),
            ..Default::default()
        })
        .await
        .unwrap();
    let thread = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(machine.id),
        session_id: None,
        cwd: "/work".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Running,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 0,
        updated_at: now_ms(),
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&thread).await.unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine.id, tx, Default::default()).await;

    let hub_bg = hub.clone();
    let runner_task = tokio::spawn(async move {
        let Some(HubMsg::Request {
            id,
            body: RunnerRequest::StatFile { path },
        }) = rx.recv().await
        else {
            panic!("expected StatFile");
        };
        assert_eq!(path, "/tmp/out/report.csv");
        hub_bg.resolve_pending(
            machine.id,
            id,
            Ok(serde_json::json!({
                "path": "/tmp/out/report.csv",
                "name": "report.csv",
                "dir": false,
                "size": 4096,
            })),
        );
    });

    let out = corra_hub::tools::call(
        &hub,
        machine.id,
        thread.id,
        "turn-1",
        "files.download",
        serde_json::json!({ "path": "/tmp/out/report.csv", "label": "Monthly report" }),
    )
    .await
    .unwrap();
    assert_eq!(out["shared"], true);
    assert_eq!(out["name"], "report.csv");
    assert_eq!(out["size"], 4096);
    runner_task.await.unwrap();

    let events = hub.db().events_after(thread.id, 0, 50).await.unwrap();
    assert!(events.iter().any(|e| matches!(
        &e.event,
        Event::ItemCompleted {
            turn,
            item: Item {
                body: ItemBody::Download {
                    path,
                    name,
                    dir: false,
                    size: Some(4096),
                    label: Some(label),
                },
                ..
            },
        } if turn == "turn-1" && path == "/tmp/out/report.csv" && name == "report.csv" && label == "Monthly report"
    )));
}

type Runner = (Thread, MachineId, String, mpsc::UnboundedReceiver<HubMsg>);

async fn served() -> (tempfile::TempDir, corra_hub::hub::HubRef, String) {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let app = corra_hub::finish(built.router);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            panic!("the test hub stopped: {e}");
        }
    });
    (dir, hub, base)
}

async fn runner_with_thread(hub: &corra_hub::hub::HubRef, name: &str, trusted: bool) -> Runner {
    let token = new_token("cm");
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: format!("m-{name}"),
            provider: "modal".into(),
            project: None,
            size: "4x8".into(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: Some("vm".into()),
        })
        .await
        .unwrap();
    let p = hub
        .create_project(NewProject {
            name: name.into(),
            provider: Some("modal".into()),
            trusted,
            ..Default::default()
        })
        .await
        .unwrap();
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: format!("{name} thread"),
        agent: AgentKind::Claude,
        machine: Some(m.id),
        session_id: None,
        cwd: "/work".into(),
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
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(m.id, tx, Default::default()).await;
    (t, m.id, token, rx)
}

fn send_file(
    hub: &corra_hub::hub::HubRef,
    base: &str,
    from: Runner,
    bytes: Vec<u8>,
) -> tokio::task::JoinHandle<()> {
    let (hub, base) = (hub.clone(), base.to_string());
    let (_, machine, token, mut rx) = from;
    tokio::spawn(async move {
        let Some(HubMsg::Request {
            id,
            body: RunnerRequest::StreamFile { transfer, path },
        }) = rx.recv().await
        else {
            panic!("expected StreamFile");
        };
        assert_eq!(path, "/work/shots/home.png");
        hub.resolve_pending(machine, id, Ok(serde_json::json!({ "ok": true })));
        let put = reqwest::Client::new()
            .put(format!("{base}/runner/download/{transfer}"))
            .bearer_auth(&token)
            .header("content-type", "image/png")
            .header("content-length", bytes.len())
            .header("x-corra-filename", "home.png")
            .body(bytes)
            .send()
            .await
            .unwrap();
        assert_eq!(put.status(), 204);
    })
}

fn take_file(
    hub: &corra_hub::hub::HubRef,
    base: &str,
    to: Runner,
) -> tokio::task::JoinHandle<Vec<u8>> {
    let (hub, base) = (hub.clone(), base.to_string());
    let (t, machine, token, mut rx) = to;
    tokio::spawn(async move {
        let Some(HubMsg::Request {
            id,
            body:
                RunnerRequest::ReceiveUpload {
                    transfer,
                    thread,
                    name,
                },
        }) = rx.recv().await
        else {
            panic!("expected ReceiveUpload");
        };
        assert_eq!((thread, name.as_str()), (t.id, "home.png"));
        let got = reqwest::Client::new()
            .get(format!("{base}/runner/upload/{transfer}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        hub.resolve_pending(
            machine,
            id,
            Ok(serde_json::json!({ "name": "home.png", "path": "/landed/home.png", "size": got.len() })),
        );
        got.to_vec()
    })
}

#[tokio::test]
async fn fetching_a_file_streams_it_from_one_machine_to_another_within_the_access_rules() {
    let (_dir, hub, base) = served().await;
    let worker = runner_with_thread(&hub, "worker", false).await;
    let caller = runner_with_thread(&hub, "caller", false).await;
    let (ops, ..) = runner_with_thread(&hub, "ops", true).await;
    let (worker_id, caller_id, caller_m) = (worker.0.id, caller.0.id, caller.1);

    let shot: Vec<u8> = (0..(3 << 20)).map(|i| (i % 253) as u8).collect();
    let source = send_file(&hub, &base, worker, shot.clone());
    let target = take_file(&hub, &base, caller);
    let call = |action: &'static str, thread: ThreadId| {
        let hub = hub.clone();
        let input = serde_json::json!({ "thread": thread.to_string(), "path": "shots/home.png" });
        async move { corra_hub::tools::call(&hub, caller_m, caller_id, "t1", action, input).await }
    };

    let fetched = call("files.fetch", worker_id).await.unwrap();
    source.await.unwrap();
    assert_eq!(target.await.unwrap(), shot);
    assert_eq!(fetched["path"], "/landed/home.png");
    assert_eq!(fetched["image"]["path"], "/landed/home.png");
    assert_eq!(fetched["size"], shot.len());

    for action in ["files.fetch", "files.list"] {
        let refused = call(action, ops.id).await.unwrap_err();
        assert!(refused.to_string().contains("manager"), "{refused}");
    }
}

#[tokio::test]
async fn listing_a_huge_folder_shows_the_first_500_entries_and_counts_the_rest() {
    let (_dir, hub, _base) = served().await;
    let worker = runner_with_thread(&hub, "worker", false).await;
    let caller = runner_with_thread(&hub, "caller", false).await;
    let (worker_id, worker_m, mut rx) = (worker.0.id, worker.1, worker.3);
    let answer = {
        let hub = hub.clone();
        tokio::spawn(async move {
            let Some(HubMsg::Request {
                id,
                body: RunnerRequest::ListDir { path },
            }) = rx.recv().await
            else {
                panic!("expected ListDir");
            };
            let entries: Vec<_> = (0..1200)
                .map(|i| serde_json::json!({ "name": format!("pkg-{i:04}"), "dir": true, "link": false, "size": 0 }))
                .collect();
            hub.resolve_pending(
                worker_m,
                id,
                Ok(serde_json::json!({ "path": path, "entries": entries })),
            );
        })
    };
    let listed = corra_hub::tools::call(
        &hub,
        caller.1,
        caller.0.id,
        "t1",
        "files.list",
        serde_json::json!({ "thread": worker_id.to_string(), "path": "node_modules/.pnpm" }),
    )
    .await
    .unwrap();
    answer.await.unwrap();
    assert_eq!(listed["path"], "/work/node_modules/.pnpm");
    assert_eq!(listed["entries"].as_array().unwrap().len(), 500);
    assert_eq!(listed["entries"][499]["name"], "pkg-0499");
    assert_eq!(listed["more_entries"], 700);
}

#[tokio::test]
async fn a_page_an_agent_shows_stays_readable_after_its_machine_and_file_are_gone() {
    let (_dir, hub, base) = served().await;
    let (t, machine, _token, mut rx) = runner_with_thread(&hub, "pages", false).await;
    let html = "<h1>Two layouts</h1>";
    let runner = hub.clone();
    let reads = tokio::spawn(async move {
        for path in ["/work/a.html", "/work/huge.html"] {
            let Some(HubMsg::Request { id, body }) = rx.recv().await else {
                panic!("the hub hung up");
            };
            let RunnerRequest::ReadFile { path: asked, .. } = body else {
                panic!("asked for something else: {body:?}");
            };
            assert_eq!(asked, path);
            let huge = path.contains("huge");
            let read = serde_json::json!({ "text": html, "truncated": huge });
            runner.resolve_pending(machine, id, Ok(read));
        }
    });
    let show = |path: &str| {
        let input = serde_json::json!({ "path": path, "title": "Layouts" });
        corra_hub::tools::call(&hub, machine, t.id, "turn-1", "files.show", input)
    };
    show("a.html").await.unwrap();
    let huge = show("huge.html").await.unwrap_err().to_string();
    assert!(huge.contains("over 8 MB"), "{huge}");
    let other = show("notes.txt").await.unwrap_err().to_string();
    assert!(other.contains("files.download"), "{other}");
    reads.await.unwrap();

    let events = hub.db().events_after(t.id, 0, 50).await.unwrap();
    let shown: Vec<_> = events
        .iter()
        .filter_map(|e| {
            if let Event::ItemCompleted { item, .. } = &e.event
                && let ItemBody::Shown { file, title } = &item.body
            {
                Some((file.clone(), title.clone()))
            } else {
                None
            }
        })
        .collect();
    let [(file, title)] = &shown[..] else {
        panic!("{shown:?}");
    };
    assert_eq!(title.as_deref(), Some("Layouts"));
    let url = format!("{base}/blob/{}?type=text/html", file.sha256);
    let stranger = reqwest::get(&url).await.unwrap();
    assert_eq!(stranger.status(), 401);
    let kept = hub.event_image(&file.sha256).await.unwrap();
    assert!(kept.is_some(), "the hub kept no copy");
    assert_eq!(hub.blob(&file.sha256).await.unwrap(), html.as_bytes());

    hub.db().delete_thread(t.id).await.unwrap();
    let gone = hub.event_image(&file.sha256).await.unwrap();
    assert!(gone.is_none(), "a deleted thread's page can still be read");
}
