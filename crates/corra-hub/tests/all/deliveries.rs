use std::time::Duration;

use corra_hub::hub::HubRef;
use corra_proto::runner::HubMsg;
use corra_proto::*;
use tokio::sync::mpsc;

async fn setup(dir: &std::path::Path) -> (HubRef, ThreadId, MachineId) {
    let hub = open(dir).await;
    let p = hub
        .create_project(corra_hub::hub::NewProject {
            name: "p".into(),
            provider: Some("existing".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let machine = hub
        .db()
        .insert_machine(corra_hub::db::NewMachine {
            name: "box".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: String::new(),
            token_hash: "box-hash".into(),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: None,
        cwd: "~".into(),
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
    hub.db().insert_thread(&t).await.unwrap();
    (hub, t.id, machine)
}

async fn open(dir: &std::path::Path) -> HubRef {
    corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub
}

async fn connect(
    hub: &HubRef,
    machine: MachineId,
    live: &[ThreadId],
) -> mpsc::UnboundedReceiver<HubMsg> {
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, live.iter().copied().collect())
        .await;
    for t in live {
        hub.mark_prepared(machine, hub.db().thread(*t).await.unwrap().unwrap().project);
    }
    rx
}

async fn got(rx: &mut mpsc::UnboundedReceiver<HubMsg>) -> HubMsg {
    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("nothing reached the runner")
        .unwrap()
}

fn delivery_of(m: &HubMsg) -> Option<String> {
    match m {
        HubMsg::Prompt { delivery, .. } => delivery.clone(),
        _ => None,
    }
}

fn text(s: &str) -> Vec<InputPart> {
    vec![InputPart::Text { text: s.into() }]
}

#[tokio::test]
async fn a_message_the_runner_hasnt_taken_goes_again_when_it_reconnects() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    let mut rx = connect(&hub, machine, &[thread]).await;
    hub.send(thread, text("hello"), None, false).await.unwrap();
    let first = got(&mut rx).await;
    assert!(matches!(first, HubMsg::Prompt { .. }), "{first:?}");
    let id = delivery_of(&first).expect("no delivery id");
    assert!(hub.delivering(thread).await);

    let mut rx = connect(&hub, machine, &[thread]).await;
    hub.redeliver_to(machine).await;
    let again = got(&mut rx).await;
    assert_eq!(delivery_of(&again).as_deref(), Some(id.as_str()));

    hub.took(&id).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(hub.deliveries().await.is_empty());
    assert!(!hub.delivering(thread).await);
}

#[tokio::test]
async fn a_message_waiting_for_its_runner_survives_a_hub_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (thread, machine, id) = {
        let (hub, thread, machine) = setup(dir.path()).await;
        let mut rx = connect(&hub, machine, &[thread]).await;
        hub.send(thread, text("hello"), None, false).await.unwrap();
        let id = delivery_of(&got(&mut rx).await).unwrap();
        (thread, machine, id)
    };
    let hub = open(dir.path()).await;
    assert!(hub.delivering(thread).await);
    let mut rx = connect(&hub, machine, &[thread]).await;
    hub.redeliver_to(machine).await;
    let again = got(&mut rx).await;
    assert_eq!(delivery_of(&again), Some(id));
    assert!(matches!(again, HubMsg::Prompt { input, .. } if input == text("hello")));
}

#[tokio::test]
async fn a_prompt_keeps_resume_at_until_the_runner_takes_it() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    hub.set_resume_at(thread, "msg-1").await.unwrap();
    let mut rx = connect(&hub, machine, &[thread]).await;
    let notes = |m: &HubMsg| match m {
        HubMsg::Prompt { spec, delivery, .. } => (
            spec.resume_at.clone(),
            delivery.clone().expect("delivery id"),
        ),
        other => panic!("expected HubMsg::Prompt, got {other:?}"),
    };
    hub.send(thread, text("hello"), None, false).await.unwrap();
    let (resume_at, _) = notes(&got(&mut rx).await);
    assert_eq!(resume_at.as_deref(), Some("msg-1"));

    hub.send(thread, text("again"), None, false).await.unwrap();
    let (resume_at, id) = notes(&got(&mut rx).await);
    assert_eq!(
        resume_at.as_deref(),
        Some("msg-1"),
        "a prompt the runner hasn't taken yet leaves it for the next"
    );

    hub.took(&id).await;
    hub.send(thread, text("third"), None, false).await.unwrap();
    let (resume_at, _) = notes(&got(&mut rx).await);
    assert_eq!(resume_at, None);
}

#[tokio::test]
async fn stop_session_awaits_runner_stop_request_without_sleeping() {
    use corra_proto::runner::RunnerRequest;
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, machine) = setup(dir.path()).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, [thread].into_iter().collect())
        .await;
    let hub2 = hub.clone();
    let responder = tokio::spawn(async move {
        if let Some(HubMsg::Request {
            id,
            body: RunnerRequest::Stop { thread: t },
        }) = rx.recv().await
        {
            assert_eq!(t, thread);
            hub2.resolve_pending(machine, id, Ok(serde_json::json!({})));
        }
    });
    let began = std::time::Instant::now();
    hub.stop_session(machine, thread).await;
    responder.await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn an_unreadable_message_on_its_way_leaves_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, _) = setup(dir.path()).await;
    let c = crate::db_file(dir.path());
    for (id, input) in [("good", r#"[{"type":"text","text":"hi"}]"#), ("bad", "{}")] {
        c.execute(
            "INSERT INTO deliveries (id, thread, input, at) VALUES (?1, ?2, ?3, 1)",
            rusqlite::params![id, thread.to_string(), input],
        )
        .unwrap();
    }
    let ids: Vec<String> = hub
        .deliveries()
        .await
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids, ["good"]);
}

#[tokio::test]
async fn messages_waiting_with_an_old_inline_image_read_back_after_the_update() {
    use base64::Engine;
    let dir = tempfile::tempdir().unwrap();
    let (_, thread, _) = setup(dir.path()).await;
    let picture = b"\xff\xd8\xffan old picture".to_vec();
    let old = serde_json::json!([
        { "type": "text", "text": "look" },
        {
            "type": "image",
            "media_type": "image/jpeg",
            "data": base64::engine::general_purpose::STANDARD.encode(&picture),
        },
    ])
    .to_string();
    let c = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
    c.execute(
        "INSERT INTO queue (thread, id, input, at) VALUES (?1, 'q1', ?2, 1)",
        rusqlite::params![thread.to_string(), old],
    )
    .unwrap();
    c.execute(
        "INSERT INTO deliveries (id, thread, input, at) VALUES ('d1', ?1, ?2, 1)",
        rusqlite::params![thread.to_string(), old],
    )
    .unwrap();
    drop(c);

    let hub = open(dir.path()).await;
    let sha = corra_hub::blobs::sha256_hex(&picture);
    let kept = InputPart::File {
        name: "image-1.jpg".into(),
        path: corra_proto::files::hub_copy_path("image-1.jpg", &sha),
        size: picture.len() as u64,
        media_type: Some("image/jpeg".into()),
        hub_copy: Some(sha.clone()),
    };
    let queued = hub.queued(thread).await;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].input[1], kept);
    let waiting = hub.deliveries().await;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].1.input[1], kept);
    assert_eq!(hub.blob(&sha).await.unwrap(), picture);
}

#[tokio::test]
async fn an_older_apps_new_thread_with_an_inline_image_keeps_it_on_the_hub() {
    use base64::Engine;
    let dir = tempfile::tempdir().unwrap();
    let (hub, thread, _) = setup(dir.path()).await;
    let project = hub.db().thread(thread).await.unwrap().unwrap().project;
    let picture = b"an old picture".to_vec();
    let mut create = serde_json::to_value(corra_proto::app::AppRequest {
        id: 1,
        body: corra_proto::app::AppCall::CreateThread {
            project,
            agent: AgentKind::Claude,
            machine: None,
            cwd: None,
            settings: AgentSettings::default(),
            input: text("look"),
            fresh: None,
            max_hours: None,
            client_id: None,
        },
    })
    .unwrap();
    create["input"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "type": "image",
            "media_type": "image/png",
            "data": base64::engine::general_purpose::STANDARD.encode(&picture),
        }));
    let read: corra_proto::app::AppRequest = hub.read_sent(&create.to_string()).await.unwrap();
    let corra_proto::app::AppCall::CreateThread { input, .. } = read.body else {
        panic!("{:?}", read.body);
    };
    let sha = corra_hub::blobs::sha256_hex(&picture);
    assert!(
        matches!(&input[1], InputPart::File { hub_copy: Some(s), media_type: Some(m), .. } if *s == sha && m == "image/png"),
        "{input:?}"
    );
    assert_eq!(hub.blob(&sha).await.unwrap(), picture);
}
