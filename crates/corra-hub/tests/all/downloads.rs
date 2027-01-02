use corra_hub::db::NewMachine;
use corra_hub::hub::{NewProject, hash_token, new_token};
use corra_proto::app::AppCall;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use tokio::sync::mpsc;

#[tokio::test]
async fn streaming_download_requires_auth_and_streams_large_files_from_runner() {
    let (_dir, hub, base) = served().await;
    let (thread, machine, token, mut rx) = runner_with_thread(&hub, "proj", false).await;
    let payload: Vec<u8> = (0..(6 << 20)).map(|i| (i % 251) as u8).collect();
    let sent = payload.clone();
    let (runner, runner_base) = (hub.clone(), base.clone());
    let runner_task = tokio::spawn(async move {
        for wanted in ["missing.txt", "big.bin", "big.bin"] {
            let Some(HubMsg::Request {
                id,
                body: RunnerRequest::StreamFile { transfer, path },
            }) = rx.recv().await
            else {
                panic!("expected StreamFile request");
            };
            assert_eq!(path, format!("/work/artifacts/{wanted}"));
            if wanted == "missing.txt" {
                let why = "No such file or directory (os error 2)".to_string();
                runner.resolve_pending(machine, id, Err(why));
                continue;
            }
            runner.resolve_pending(machine, id, Ok(serde_json::json!({ "ok": true })));
            let put = reqwest::Client::new()
                .put(format!("{runner_base}/runner/download/{transfer}"))
                .bearer_auth(&token)
                .header("content-type", "application/octet-stream")
                .header("content-length", sent.len())
                .header("x-corra-filename", "big.bin")
                .body(sent.clone())
                .send()
                .await
                .unwrap();
            assert_eq!(put.status(), 204);
        }
    });

    let prepare = |path: &str| {
        let call = AppCall::PrepareDownload {
            thread: thread.id,
            path: path.into(),
        };
        corra_hub::calls::exec_call(&hub, call)
    };
    assert!(prepare("artifacts/missing.txt").await.is_err());
    let prepared = prepare("artifacts/big.bin").await.unwrap();
    let url = format!("{base}{}", prepared["url"].as_str().unwrap());

    let client = reqwest::Client::new();
    assert_eq!(client.get(&url).send().await.unwrap().status(), 401);
    let session = corra_hub::auth::create_device_session(hub.db(), "test")
        .await
        .unwrap();
    for _ in 0..2 {
        let resp = client
            .get(&url)
            .header("cookie", format!("corra_session={session}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let named = resp.headers()["content-disposition"].to_str().unwrap();
        assert!(named.starts_with("attachment;") && named.contains("big.bin"));
        assert!(resp.bytes().await.unwrap() == payload);
    }
    runner_task.await.unwrap();
}

#[tokio::test]
async fn files_download_tool_stats_path_and_emits_download_card_event() {
    let (_dir, hub, _base) = served().await;
    let (thread, machine, _token, mut rx) = runner_with_thread(&hub, "proj", false).await;
    let runner = hub.clone();
    let runner_task = tokio::spawn(async move {
        let Some(HubMsg::Request {
            id,
            body: RunnerRequest::StatFile { path },
        }) = rx.recv().await
        else {
            panic!("expected StatFile");
        };
        let stat =
            serde_json::json!({ "path": path, "name": "report.csv", "dir": false, "size": 4096 });
        runner.resolve_pending(machine, id, Ok(stat));
    });
    corra_hub::tools::call(
        &hub,
        machine,
        thread.id,
        "turn-1",
        "files.download",
        serde_json::json!({ "path": "/tmp/out/report.csv", "label": "Monthly report" }),
    )
    .await
    .unwrap();
    runner_task.await.unwrap();

    let events = hub.db().events_after(thread.id, 0, 50).await.unwrap();
    assert!(events.iter().any(|e| matches!(
        &e.event,
        Event::ItemCompleted {
            item: Item {
                body: ItemBody::Download { path, size: Some(4096), .. },
                ..
            },
            ..
        } if path == "/tmp/out/report.csv"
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
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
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
    let caller = runner_with_thread(&hub, "caller", true).await;
    let (worker_id, worker_m) = (worker.0.id, worker.1);
    let (caller_id, caller_m) = (caller.0.id, caller.1);

    let shot: Vec<u8> = (0..(3 << 20)).map(|i| (i % 253) as u8).collect();
    let source = send_file(&hub, &base, worker, shot.clone());
    let target = take_file(&hub, &base, caller);
    let call = |(from, at): (ThreadId, MachineId), action: &'static str, thread: ThreadId| {
        let hub = hub.clone();
        let input = serde_json::json!({ "thread": thread.to_string(), "path": "shots/home.png" });
        async move { corra_hub::tools::call(&hub, at, from, "t1", action, input).await }
    };
    let (manager, normal) = ((caller_id, caller_m), (worker_id, worker_m));

    let fetched = call(manager, "files.fetch", worker_id).await.unwrap();
    source.await.unwrap();
    assert_eq!(target.await.unwrap(), shot);
    assert_eq!(fetched["path"], "/landed/home.png");
    assert_eq!(fetched["image"]["path"], "/landed/home.png");
    assert_eq!(fetched["size"], shot.len());

    for action in ["files.fetch", "files.list"] {
        let refused = call(normal, action, caller_id).await;
        assert!(refused.is_err(), "{action}");
    }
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
    assert!(show("huge.html").await.is_err());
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
