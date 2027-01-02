use corra_hub::db::NewMachine;
use corra_hub::hub::{NewProject, hash_token, new_token};
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use tokio::sync::mpsc;

#[tokio::test]
async fn streaming_upload_requires_auth_and_pipes_file_to_runner() {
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
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
    };
    hub.db().insert_thread(&thread).await.unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine.id, tx, Default::default()).await;
    hub.mark_prepared(machine.id, thread.project);

    let client = reqwest::Client::new();
    let up_url = format!("{base}/upload/{}?name=report.pdf", thread.id);
    let unauth = client.post(&up_url).body("secret").send().await.unwrap();
    assert_eq!(unauth.status(), 401);

    let session_tok = corra_hub::auth::create_device_session(hub.db(), "test")
        .await
        .unwrap();
    let payload: Vec<u8> = (0..(5 << 20)).map(|i| (i % 241) as u8).collect();
    let expected = payload.clone();
    let hub_bg = hub.clone();
    let base_bg = base.clone();
    let tid = thread.id;
    let runner_task = tokio::spawn(async move {
        let Some(HubMsg::Request {
            id,
            body:
                RunnerRequest::ReceiveUpload {
                    transfer,
                    thread: got_tid,
                    name,
                },
        }) = rx.recv().await
        else {
            panic!("expected ReceiveUpload request");
        };
        assert_eq!(got_tid, tid);
        assert_eq!(name, "report.pdf");
        let got = reqwest::Client::new()
            .get(format!("{base_bg}/runner/upload/{transfer}"))
            .bearer_auth(&machine_token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(got.as_ref(), expected.as_slice());
        hub_bg.resolve_pending(
            machine.id,
            id,
            Ok(serde_json::json!({
                "name": "report.pdf",
                "path": format!("/root/.corra/uploads/{tid}/abc-report.pdf"),
                "size": got.len(),
            })),
        );
    });

    let resp = client
        .post(&up_url)
        .header("cookie", format!("corra_session={session_tok}"))
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["name"].as_str(), Some("report.pdf"));
    assert_eq!(body["size"].as_u64(), Some(5 << 20));
    assert!(body["path"].as_str().unwrap().contains(".corra/uploads/"));
    runner_task.await.unwrap();
}

pub(crate) struct Offline {
    _dir: tempfile::TempDir,
    pub(crate) hub: corra_hub::hub::HubRef,
    pub(crate) base: String,
    pub(crate) machine: MachineId,
    pub(crate) token: String,
    project: ProjectId,
    pub(crate) thread: ThreadId,
}

pub(crate) async fn offline_computer() -> Offline {
    offline_computer_with(None).await
}

async fn offline_computer_with(
    storage: Option<std::sync::Arc<corra_hub::storage::Storage>>,
) -> Offline {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let app = corra_hub::finish(built.router);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the hub serves") });
    let token = new_token("cm");
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let project = hub
        .create_project(NewProject {
            name: "proj".into(),
            provider: Some(EXISTING_PROVIDER.into()),
            machine: Some(machine),
            ..Default::default()
        })
        .await
        .unwrap()
        .id;
    let thread = Thread {
        id: new_id(),
        project,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: None,
        cwd: "/work".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Running,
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
    hub.db().insert_thread(&thread).await.unwrap();
    Offline {
        _dir: dir,
        hub,
        base,
        machine,
        token,
        project,
        thread: thread.id,
    }
}

async fn computer_takes_it(
    o: &Offline,
    rx: &mut mpsc::UnboundedReceiver<HubMsg>,
    picture: &[u8],
    lands_at: &str,
) -> Vec<InputPart> {
    loop {
        let msg = rx.recv().await.expect("the hub stays attached");
        if let HubMsg::Prompt { input, .. } = msg {
            return input;
        }
        let HubMsg::Request {
            id,
            body: RunnerRequest::ReceiveUpload { transfer, name, .. },
        } = msg
        else {
            continue;
        };
        assert_eq!(name, "shot.png");
        let got = reqwest::Client::new()
            .get(format!("{}/runner/upload/{transfer}", o.base))
            .bearer_auth(&o.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(got.as_ref(), picture);
        let landed = serde_json::json!({ "name": name, "path": lands_at, "size": got.len() });
        o.hub.resolve_pending(o.machine, id, Ok(landed));
    }
}

#[tokio::test]
async fn a_file_for_an_offline_computer_waits_on_the_hub_and_lands_when_it_is_back() {
    a_held_file_lands_when_the_computer_is_back(offline_computer().await).await;
}

#[tokio::test]
async fn a_file_held_in_the_bucket_for_an_offline_computer_lands_when_it_is_back() {
    use super::bucket::{FakeBucket, serve};
    let storage = serve(FakeBucket::new(true)).await;
    a_held_file_lands_when_the_computer_is_back(offline_computer_with(Some(storage)).await).await;
}

async fn a_held_file_lands_when_the_computer_is_back(o: Offline) {
    use corra_hub::blobs::{GRACE_MS, sha256_hex};
    let picture: Vec<u8> = (0..3_000_000).map(|i| (i % 251) as u8).collect();
    let sha = sha256_hex(&picture);
    let landed: serde_json::Value = reqwest::Client::new()
        .post(format!("{}/upload/{}?name=shot.png", o.base, o.thread))
        .body(picture.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(landed["hub_copy"].as_str(), Some(sha.as_str()), "{landed}");
    let held = InputPart::File {
        name: landed["name"].as_str().unwrap().into(),
        path: landed["path"].as_str().unwrap().into(),
        size: landed["size"].as_u64().unwrap(),
        media_type: Some("image/png".into()),
        hub_copy: Some(sha.clone()),
    };
    let look = InputPart::Text {
        text: "look".into(),
    };
    o.hub
        .enqueue(o.thread, vec![look, held], None)
        .await
        .unwrap();
    let now = now_ms();
    o.hub.sweep_blobs(now).await.unwrap();
    assert_eq!(
        o.hub.sweep_blobs(now + 2 * GRACE_MS).await.unwrap(),
        0,
        "the queued message still needs the hub's copy"
    );

    let (tx, mut rx) = mpsc::unbounded_channel();
    o.hub.attach_runner(o.machine, tx, Default::default()).await;
    o.hub.mark_prepared(o.machine, o.project);
    let ended = Event::TurnCompleted {
        turn: "t0".into(),
        outcome: TurnOutcome::Completed,
        usage: None,
        error: None,
        resets_at: None,
        summary: None,
        anchor: None,
        session_lost: false,
    };
    o.hub.append(o.thread, None, now, ended).await.unwrap();
    let lands_at = format!("/home/me/uploads/{}/0a1b2c3d-shot.png", o.thread);
    let prompt = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        computer_takes_it(&o, &mut rx, &picture, &lands_at),
    )
    .await
    .expect("the queued message reached the computer");
    let handed = InputPart::File {
        name: "shot.png".into(),
        path: lands_at,
        size: picture.len() as u64,
        media_type: Some("image/png".into()),
        hub_copy: None,
    };
    assert_eq!(prompt[1], handed);
}

async fn hold(o: &Offline, name: &str) -> InputPart {
    let landed: serde_json::Value = reqwest::Client::new()
        .post(format!("{}/upload/{}?name={name}", o.base, o.thread))
        .body(name.to_string())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    InputPart::File {
        name: name.into(),
        path: landed["path"].as_str().unwrap().into(),
        size: name.len() as u64,
        media_type: None,
        hub_copy: Some(landed["hub_copy"].as_str().unwrap().into()),
    }
}

#[tokio::test]
async fn the_files_of_one_message_reach_a_computer_side_by_side_and_in_order() {
    let o = offline_computer().await;
    let files = vec![hold(&o, "one.txt").await, hold(&o, "two.txt").await];
    o.hub.enqueue(o.thread, files, None).await.unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    o.hub.attach_runner(o.machine, tx, Default::default()).await;
    o.hub.mark_prepared(o.machine, o.project);
    let ended = Event::TurnCompleted {
        turn: "t0".into(),
        outcome: TurnOutcome::Completed,
        usage: None,
        error: None,
        resets_at: None,
        summary: None,
        anchor: None,
        session_lost: false,
    };
    o.hub.append(o.thread, None, now_ms(), ended).await.unwrap();
    let names = async {
        let mut asked = vec![];
        loop {
            let msg = rx.recv().await.expect("the hub stays attached");
            if let HubMsg::Prompt { input, .. } = msg {
                let names = input.into_iter().filter_map(|part| {
                    if let InputPart::File { name, .. } = part {
                        Some(name)
                    } else {
                        None
                    }
                });
                return names.collect::<Vec<String>>();
            }
            if let HubMsg::Request {
                id,
                body: RunnerRequest::ReceiveUpload { name, .. },
            } = msg
            {
                asked.push((id, name));
            }
            if asked.len() == 2 {
                for (id, name) in asked.drain(..).rev() {
                    let landed = serde_json::json!({ "name": name, "path": name, "size": 7 });
                    o.hub.resolve_pending(o.machine, id, Ok(landed));
                }
            }
        }
    };
    let names = tokio::time::timeout(std::time::Duration::from_secs(10), names)
        .await
        .expect("the second file waited for the first");
    assert_eq!(names, ["one.txt", "two.txt"]);
}

#[tokio::test]
async fn a_message_waits_for_the_files_of_the_one_before_it() {
    let o = offline_computer().await;
    let file = hold(&o, "one.txt").await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let live = std::collections::HashSet::from([o.thread]);
    o.hub.attach_runner(o.machine, tx, live).await;
    o.hub.mark_prepared(o.machine, o.project);
    let say = |text: &str| InputPart::Text { text: text.into() };
    let first = vec![say("first"), file];
    o.hub.send(o.thread, first, None, false).await.unwrap();
    let upload = loop {
        if let HubMsg::Request {
            id,
            body: RunnerRequest::ReceiveUpload { .. },
        } = rx.recv().await.unwrap()
        {
            break id;
        }
    };
    o.hub
        .send(o.thread, vec![say("second")], None, false)
        .await
        .unwrap();
    crate::all_quiet().await;
    let landed = serde_json::json!({ "name": "one.txt", "path": "one.txt", "size": 7 });
    o.hub.resolve_pending(o.machine, upload, Ok(landed));
    let mut said = vec![];
    while said.len() < 2 {
        let msg = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv());
        if let HubMsg::Prompt { input, .. } = msg.await.unwrap().unwrap() {
            said.push(input[0].clone());
        }
    }
    assert_eq!(said, [say("first"), say("second")]);
}

#[tokio::test]
async fn a_machine_cant_name_a_hub_copy_in_what_it_records() {
    let o = offline_computer().await;
    let sha = o.hub.put_blob(b"someone else's".to_vec()).await.unwrap();
    let claimed = Event::TurnStarted {
        turn: "t1".into(),
        input: vec![InputPart::File {
            name: "other.png".into(),
            path: "/elsewhere/other.png".into(),
            size: 14,
            media_type: None,
            hub_copy: Some(sha),
        }],
        settings: AgentSettings::default(),
        cause: None,
    };
    o.hub
        .append(o.thread, Some(1), now_ms(), claimed)
        .await
        .unwrap();
    let kept = o.hub.db().events_after(o.thread, 0, 10).await.unwrap();
    let Event::TurnStarted { input, .. } = &kept[0].event else {
        panic!("{kept:?}");
    };
    assert!(
        matches!(&input[0], InputPart::File { hub_copy: None, .. }),
        "a resend of this message would hand the machine that blob: {input:?}"
    );
}
