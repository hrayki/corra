use corra_proto::*;
use corra_runner::local::store::{LocalStore, LocalThread};

fn thread(id: ThreadId, status: ThreadStatus) -> LocalThread {
    LocalThread {
        id,
        title: "Offline work".into(),
        agent: AgentKind::Claude,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        session_id: None,
        status,
        created_at: 1,
        updated_at: 1,
        last_seq: 0,
        synced_thread: false,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
    }
}

#[test]
fn turns_cut_off_by_a_runner_restart_are_closed_at_startup() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalStore::open(&dir.path().join("local.db")).unwrap();
    let cut = new_id();
    let done = new_id();
    store
        .upsert_thread(&thread(cut, ThreadStatus::Waiting))
        .unwrap();
    store
        .upsert_thread(&thread(done, ThreadStatus::Idle))
        .unwrap();
    let started = |turn: &str| Event::TurnStarted {
        turn: turn.into(),
        input: vec![],
        settings: AgentSettings::default(),
        cause: None,
    };
    store.append_event(cut, 1, 1, &started("t1")).unwrap();
    store
        .append_event(
            cut,
            2,
            2,
            &Event::Request {
                id: "r1".into(),
                turn: "t1".into(),
                request: AgentRequest::Question { questions: vec![] },
            },
        )
        .unwrap();
    store.append_event(done, 1, 1, &started("t9")).unwrap();

    let settled = store.settle_interrupted().unwrap();
    assert_eq!(settled, vec![cut]);

    let t = store.get_thread(cut).unwrap().unwrap();
    assert_eq!(t.status, ThreadStatus::Idle);
    assert_eq!(t.last_seq, 5);
    let closing: Vec<Event> = store
        .events_after(cut, 2)
        .unwrap()
        .into_iter()
        .map(|e| e.event)
        .collect();
    assert!(matches!(
        &closing[0],
        Event::RequestResolved { id, response: RequestResponse::Cancelled } if id == "r1"
    ));
    assert!(matches!(&closing[1], Event::Notice { .. }));
    assert!(matches!(
        &closing[2],
        Event::TurnCompleted { turn, outcome: TurnOutcome::Interrupted, .. } if turn == "t1"
    ));
    assert!(store.events_after(done, 1).unwrap().is_empty());

    assert!(store.settle_interrupted().unwrap().is_empty());
    assert_eq!(store.get_thread(cut).unwrap().unwrap().last_seq, 5);
}

#[test]
fn a_store_from_before_versions_keeps_its_threads_and_gets_canonical_tool_names() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.db");
    let id = new_id();
    {
        let store = LocalStore::open(&path).unwrap();
        store
            .upsert_thread(&thread(id, ThreadStatus::Idle))
            .unwrap();
        let call = |name: &str| Event::ItemCompleted {
            turn: "t1".into(),
            item: Item {
                id: format!("i-{name}"),
                parent: None,
                body: ItemBody::ToolCall {
                    name: name.into(),
                    input: serde_json::json!({ "description": "Count files" }),
                    output: None,
                    status: ToolStatus::Completed,
                    subagent: None,
                },
            },
        };
        store
            .append_event(id, 1, 1, &call("mcp__corra__threads_list"))
            .unwrap();
        store
            .append_event(id, 2, 2, &call("Run mcp_corra_github_checks"))
            .unwrap();
        store.append_event(id, 3, 3, &call("Bash")).unwrap();
        store.append_event(id, 5, 5, &call("Agent")).unwrap();
        store
            .append_event(
                id,
                4,
                4,
                &Event::Request {
                    id: "r1".into(),
                    turn: "t1".into(),
                    request: AgentRequest::ToolApproval {
                        tool: "mcp__browser__browser_click".into(),
                        input: serde_json::json!({}),
                        reason: None,
                        tool_call: None,
                    },
                },
            )
            .unwrap();
    }
    let c = rusqlite::Connection::open(&path).unwrap();
    c.pragma_update(None, "user_version", 0).unwrap();
    drop(c);

    let store = LocalStore::open(&path).unwrap();
    assert_eq!(store.get_thread(id).unwrap().unwrap().title, "Offline work");
    let names: Vec<String> = store
        .events_after(id, 0)
        .unwrap()
        .into_iter()
        .map(|e| {
            if let Event::ItemCompleted {
                item:
                    Item {
                        body: ItemBody::ToolCall { name, subagent, .. },
                        ..
                    },
                ..
            } = e.event
            {
                subagent.map_or(name.clone(), |s| format!("{name}: {}", s.description))
            } else if let Event::Request {
                request: AgentRequest::ToolApproval { tool, .. },
                ..
            } = e.event
            {
                tool
            } else {
                panic!("{:?}", e.event)
            }
        })
        .collect();
    assert_eq!(
        names,
        [
            "corra.threads_list",
            "corra.github_checks",
            "Bash",
            "browser.browser_click",
            "Agent: Count files"
        ]
    );
}

#[tokio::test]
async fn a_local_thread_with_old_inline_images_keeps_them_on_the_shelf() {
    use base64::Engine;
    let home = tempfile::tempdir().unwrap();
    let mut env = crate::EnvGuard::lock().await;
    env.set("HOME", home.path());
    let path = home.path().join("local.db");
    let id = new_id();
    {
        let store = LocalStore::open(&path).unwrap();
        store
            .upsert_thread(&thread(id, ThreadStatus::Idle))
            .unwrap();
        let said = Event::TurnStarted {
            turn: "t1".into(),
            input: vec![InputPart::Text {
                text: "look".into(),
            }],
            settings: AgentSettings::default(),
            cause: None,
        };
        store.append_event(id, 1, 1, &said).unwrap();
    }
    let picture = b"an old picture".to_vec();
    let mut photo = Vec::new();
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        800,
        400,
        image::Rgb([200, 40, 40]),
    ))
    .write_to(
        &mut std::io::Cursor::new(&mut photo),
        image::ImageFormat::Png,
    )
    .unwrap();
    let c = rusqlite::Connection::open(&path).unwrap();
    let row: String = c
        .query_row("SELECT event FROM events WHERE seq = 1", [], |r| r.get(0))
        .unwrap();
    let mut event: serde_json::Value = serde_json::from_str(&row).unwrap();
    event["input"].as_array_mut().unwrap().extend([
        serde_json::json!({
            "type": "image",
            "media_type": "image/png",
            "data": base64::engine::general_purpose::STANDARD.encode(&picture),
        }),
        serde_json::json!({
            "type": "image",
            "media_type": "image/png",
            "data": base64::engine::general_purpose::STANDARD.encode(&photo),
        }),
    ]);
    c.execute(
        "UPDATE events SET event = ?1 WHERE seq = 1",
        [event.to_string()],
    )
    .unwrap();
    c.pragma_update(None, "user_version", 1).unwrap();
    drop(c);

    let store = LocalStore::open(&path).unwrap();
    let events = store.events_after(id, 0).unwrap();
    let Event::TurnStarted { input, .. } = &events[0].event else {
        panic!("{:?}", events[0].event);
    };
    let InputPart::StoredImage(image) = &input[1] else {
        panic!("{:?}", input[1]);
    };
    assert_eq!(
        (image.media_type.as_str(), image.size),
        ("image/png", picture.len() as u64)
    );
    let shelf = corra_runner::images::Shelf::here();
    let kept = std::fs::read(shelf.path(&image.sha256).unwrap()).unwrap();
    assert_eq!(kept, picture);
    assert_eq!((image.width, image.thumb.as_ref()), (None, None));
    let InputPart::StoredImage(photo_ref) = &input[2] else {
        panic!("{:?}", input[2]);
    };
    assert_eq!(
        (photo_ref.width, photo_ref.height, photo_ref.size),
        (Some(800), Some(400), photo.len() as u64)
    );
    assert_eq!(
        std::fs::read(shelf.path(&photo_ref.sha256).unwrap()).unwrap(),
        photo
    );
    let thumb = photo_ref.thumb.as_ref().unwrap();
    let small =
        image::load_from_memory(&std::fs::read(shelf.path(&thumb.sha256).unwrap()).unwrap())
            .unwrap();
    assert_eq!(
        (thumb.media_type.as_str(), small.width(), small.height()),
        ("image/jpeg", 384, 192)
    );
}

#[test]
fn the_shelf_keeps_old_images_that_unsent_events_still_name() {
    use corra_proto::images::{ImageRef, Thumb};
    use corra_runner::images::{KEPT_FOR, Shelf};
    let dir = tempfile::tempdir().unwrap();
    let shelf = Shelf::at(dir.path().join("blobs"));
    let store = LocalStore::open(&dir.path().join("local.db")).unwrap();
    let (unsent, unsent_thumb, sent, unnamed) = (
        shelf.put(b"unsent").unwrap(),
        shelf.put(b"unsent thumb").unwrap(),
        shelf.put(b"sent").unwrap(),
        shelf.put(b"unnamed").unwrap(),
    );
    let month_ago = std::time::SystemTime::now() - KEPT_FOR - std::time::Duration::from_secs(60);
    for sha in [&unsent, &unsent_thumb, &sent, &unnamed] {
        std::fs::File::options()
            .write(true)
            .open(shelf.path(sha).unwrap())
            .unwrap()
            .set_modified(month_ago)
            .unwrap();
    }
    let image = |sha: &str, thumb: Option<&str>| {
        InputPart::StoredImage(ImageRef {
            media_type: "image/png".into(),
            sha256: sha.into(),
            size: 6,
            name: None,
            width: None,
            height: None,
            path: None,
            thumb: thumb.map(|t| Thumb {
                media_type: "image/jpeg".into(),
                sha256: t.into(),
                size: 12,
            }),
        })
    };
    let said = |part: InputPart| Event::TurnStarted {
        turn: "t".into(),
        input: vec![part],
        settings: AgentSettings::default(),
        cause: None,
    };
    let (local, hubs) = (new_id(), new_id());
    store
        .append_event(hubs, 1, 1, &said(image(&sent, None)))
        .unwrap();
    store.mark_acked(hubs, 1).unwrap();
    store
        .append_event(local, 1, 1, &said(image(&unsent, Some(&unsent_thumb))))
        .unwrap();

    shelf.sweep(KEPT_FOR, &store.unsent_images().unwrap());

    let kept = |sha: &str| shelf.has(sha);
    assert_eq!(
        [
            kept(&unsent),
            kept(&unsent_thumb),
            kept(&sent),
            kept(&unnamed)
        ],
        [true, true, false, false]
    );
}
