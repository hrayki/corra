use std::collections::HashSet;
use std::time::Duration;

use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, hash_token, new_token};
use corra_proto::app::AppCall;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

struct Setup {
    hub: HubRef,
    machine: MachineId,
    lead: Thread,
    rx: mpsc::UnboundedReceiver<HubMsg>,
    _dir: tempfile::TempDir,
}

async fn setup() -> Setup {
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
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            disk_gb: None,
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(m.id, tx, Default::default()).await;
    let p = hub
        .create_project(NewProject {
            name: "app".into(),
            provider: Some(EXISTING_PROVIDER.into()),
            machine: Some(m.id),
            ..Default::default()
        })
        .await
        .unwrap();
    hub.mark_prepared(m.id, p.id);
    let lead = Thread {
        id: new_id(),
        project: p.id,
        title: "lead".into(),
        agent: AgentKind::Claude,
        machine: Some(m.id),
        session_id: None,
        cwd: "~/projects/app".into(),
        settings: AgentSettings {
            model: Some("opus".into()),
            effort: Some("high".into()),
            permission_mode: None,
            account: None,
        },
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
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
    };
    hub.db().insert_thread(&lead).await.unwrap();
    Setup {
        hub,
        machine: m.id,
        lead,
        rx,
        _dir: dir,
    }
}

async fn tool(s: &Setup, action: &str, input: Value) -> anyhow::Result<Value> {
    corra_hub::tools::call(&s.hub, s.machine, s.lead.id, "", action, input).await
}

fn text_of(input: Vec<InputPart>) -> Option<String> {
    input.into_iter().find_map(|p| {
        if let InputPart::Text { text } = p {
            Some(text)
        } else {
            None
        }
    })
}

async fn next_for(
    rx: &mut mpsc::UnboundedReceiver<HubMsg>,
    thread: ThreadId,
    wait: Duration,
) -> Option<String> {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let msg = tokio::time::timeout(left, rx.recv()).await.ok()??;
        if let HubMsg::Prompt { spec, input, .. } = msg
            && spec.thread == thread
        {
            return text_of(input);
        }
    }
}

async fn finish_turn(
    hub: &HubRef,
    thread: ThreadId,
    turn: &str,
    reply: &str,
    outcome: TurnOutcome,
) {
    for (message, d) in hub.deliveries().await {
        if d.thread == thread {
            hub.took(&message).await;
        }
    }
    for event in [
        Event::TurnStarted {
            turn: turn.into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
        Event::ItemCompleted {
            turn: turn.into(),
            item: Item {
                id: format!("{turn}-msg"),
                parent: None,
                body: ItemBody::AgentMessage { text: reply.into() },
            },
        },
        Event::TurnCompleted {
            turn: turn.into(),
            outcome,
            error: (outcome == TurnOutcome::Failed).then(|| {
                r#"API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#.into()
            }),
            usage: None,
            anchor: None,
            resets_at: None,
            summary: None, session_lost: false,
        },
    ] {
        hub.append(thread, None, now_ms(), event).await.unwrap();
    }
}

fn started(v: &Value) -> Vec<ThreadId> {
    v["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["thread"].as_str().unwrap().parse().unwrap())
        .collect()
}

fn answer(body: &RunnerRequest) -> Value {
    if let RunnerRequest::WorktreeAdd { name, .. } = body {
        return json!({ "path": format!("/home/me/worktrees/{name}"), "repos": [] });
    }
    if let RunnerRequest::WorktreeRemove { .. } = body {
        return json!({ "removed": ["app"], "kept": [], "branches_deleted": [] });
    }
    json!(null)
}

fn fake_runner(s: &mut Setup) -> mpsc::UnboundedReceiver<HubMsg> {
    let (seen_tx, seen) = mpsc::unbounded_channel::<HubMsg>();
    let (hub, machine) = (s.hub.clone(), s.machine);
    let mut rx = std::mem::replace(&mut s.rx, mpsc::unbounded_channel().1);
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let HubMsg::Request { id, body } = &msg {
                hub.resolve_pending(machine, *id, Ok(answer(body)));
            }
            if seen_tx.send(msg).is_err() {
                return;
            }
        }
    });
    seen
}

#[tokio::test(start_paused = true)]
async fn threads_started_together_wake_their_starter_once_with_every_reply() {
    let mut s = setup().await;
    let out = tool(
        &s,
        "threads.start",
        json!({ "under_me": true, "threads": [
            { "prompt": "Review the parser" },
            { "prompt": "Check the docs", "agent": "antigravity", "effort": "low" }
        ]}),
    )
    .await
    .unwrap();
    assert_eq!(
        (out["wake"].as_str(), out["under_me"].as_bool()),
        (Some("all"), Some(true))
    );
    let [review, docs] = started(&out)[..] else {
        panic!("{out}")
    };

    let r = s.hub.db().thread(review).await.unwrap().unwrap();
    assert_eq!((r.started_by, r.nested), (Some(s.lead.id), true));
    assert_eq!(r.cwd, "~/projects/app", "it shares the starter's folder");
    assert_eq!(r.settings.model.as_deref(), Some("opus"));
    let d = s.hub.db().thread(docs).await.unwrap().unwrap();
    assert_eq!(d.agent, AgentKind::Antigravity);
    assert_eq!(d.settings.model, None);
    assert_eq!(d.settings.effort.as_deref(), Some("low"));
    assert_eq!(
        next_for(&mut s.rx, review, Duration::from_secs(3))
            .await
            .as_deref(),
        Some("Review the parser")
    );

    finish_turn(
        &s.hub,
        review,
        "t1",
        "The parser looks right.",
        TurnOutcome::Completed,
    )
    .await;
    assert_eq!(
        next_for(&mut s.rx, s.lead.id, Duration::from_millis(300)).await,
        None
    );
    finish_turn(
        &s.hub,
        docs,
        "t1",
        "Two docs pages are stale.",
        TurnOutcome::Completed,
    )
    .await;
    let woke = next_for(&mut s.rx, s.lead.id, Duration::from_secs(3))
        .await
        .unwrap();
    for part in [
        r.title.as_str(),
        "The parser looks right.",
        "Two docs pages are stale.",
    ] {
        assert!(woke.contains(part), "{part} missing from {woke}");
    }
    assert_eq!(
        next_for(&mut s.rx, s.lead.id, Duration::from_millis(300)).await,
        None
    );
    after_the_batch(&mut s, review, docs).await;
}

async fn after_the_batch(s: &mut Setup, review: ThreadId, docs: ThreadId) {
    tool(
        s,
        "threads.send",
        json!({ "thread": docs.to_string(), "message": "Fix them" }),
    )
    .await
    .unwrap();
    assert_eq!(
        next_for(&mut s.rx, docs, Duration::from_secs(3))
            .await
            .as_deref(),
        Some("Fix them")
    );
    finish_turn(
        &s.hub,
        docs,
        "t2",
        "Fixed both pages.",
        TurnOutcome::Completed,
    )
    .await;
    let again = next_for(&mut s.rx, s.lead.id, Duration::from_secs(3))
        .await
        .unwrap();
    assert!(
        again.contains(&docs.to_string()) && again.contains("Fixed both pages."),
        "{again}"
    );

    tool(
        s,
        "threads.change",
        json!({ "threads": [review.to_string()], "settled": true }),
    )
    .await
    .unwrap();
    finish_turn(&s.hub, review, "t2", "late", TurnOutcome::Completed).await;
    assert_eq!(
        next_for(&mut s.rx, s.lead.id, Duration::from_millis(300)).await,
        None,
        "a settled thread still woke its starter"
    );
}

#[tokio::test(start_paused = true)]
async fn an_error_wakes_a_batch_early_and_each_wakes_per_thread() {
    let mut s = setup().await;
    let out = tool(
        &s,
        "threads.start",
        json!({ "threads": [{ "prompt": "one" }, { "prompt": "two" }, { "prompt": "three" }] }),
    )
    .await
    .unwrap();
    let [a, b, c] = started(&out)[..] else {
        panic!("{out}")
    };
    finish_turn(&s.hub, b, "t1", "", TurnOutcome::Failed).await;
    let early = next_for(&mut s.rx, s.lead.id, Duration::from_secs(3))
        .await
        .unwrap();
    assert!(
        early.contains(&b.to_string()) && early.contains("overloaded_error"),
        "{early}"
    );
    let lost = "couldn't start: the machine is offline";
    s.hub.tell_follower_text(a, lost).await;
    let second = next_for(&mut s.rx, s.lead.id, Duration::from_secs(3))
        .await
        .unwrap();
    assert!(second.contains(lost), "{second}");
    finish_turn(&s.hub, c, "t1", "done", TurnOutcome::Completed).await;
    let all = next_for(&mut s.rx, s.lead.id, Duration::from_secs(3))
        .await
        .unwrap();
    assert!(
        [a, b, c].iter().all(|t| all.contains(&t.to_string())),
        "{all}"
    );

    let each = tool(
        &s,
        "threads.start",
        json!({ "wake": "each", "threads": [{ "prompt": "four" }, { "prompt": "five" }] }),
    )
    .await
    .unwrap();
    for (n, t) in started(&each).into_iter().enumerate() {
        let reply = format!("reply {n}");
        finish_turn(&s.hub, t, "t1", &reply, TurnOutcome::Completed).await;
        let heard = next_for(&mut s.rx, s.lead.id, Duration::from_secs(3))
            .await
            .unwrap();
        assert!(
            heard.contains(&t.to_string()) && heard.contains(&reply),
            "{heard}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_worktree_thread_gets_its_own_folder_and_branch_and_deleting_removes_it() {
    let mut s = setup().await;
    let mut seen = fake_runner(&mut s);
    let out = tool(
        &s,
        "threads.start",
        json!({ "prompt": "Add the endpoint", "workspace": "worktree", "under_me": true }),
    )
    .await
    .unwrap();
    let [api] = started(&out)[..] else {
        panic!("{out}")
    };
    let short = &api.simple().to_string()[24..];
    let mut asked = None;
    let mut spec = None;
    while asked.is_none() || spec.is_none() {
        match tokio::time::timeout(Duration::from_secs(3), seen.recv()).await {
            Ok(Some(HubMsg::Request {
                body:
                    RunnerRequest::WorktreeAdd {
                        cwd, name, branch, ..
                    },
                ..
            })) => asked = Some((cwd, name, branch)),
            Ok(Some(HubMsg::Prompt { spec: s, .. })) if s.thread == api => spec = Some(s),
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => panic!("the worktree thread never started"),
        }
    }
    let (cwd, name, branch) = asked.unwrap();
    assert_eq!((cwd.as_str(), name.as_str()), ("~/projects/app", short));
    assert_eq!(branch, format!("corra/{short}"));
    let path = format!("/home/me/worktrees/{short}");
    let t = s.hub.db().thread(api).await.unwrap().unwrap();
    assert_eq!(t.cwd, path);
    assert_eq!(
        t.worktree,
        Some(Worktree {
            path: path.clone(),
            branch: branch.clone()
        })
    );
    assert_eq!(spec.unwrap().cwd, path);
    assert_eq!(out["threads"][0]["branch"], branch.as_str());

    tool(
        &s,
        "threads.start",
        json!({ "prompt": "x", "workspace": "worktree", "on": "nowhere" }),
    )
    .await
    .unwrap_err();

    s.hub
        .change_thread(
            api,
            corra_hub::hub::ThreadChange {
                hidden: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    s.hub.delete_thread(api).await.unwrap();
    let mut removed = vec![];
    while let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(300), seen.recv()).await {
        if let HubMsg::Request {
            body:
                RunnerRequest::WorktreeRemove {
                    cwd,
                    dest,
                    delete_branch,
                    force,
                    ..
                },
            ..
        } = msg
        {
            removed.push((cwd, dest, delete_branch, force));
        }
    }
    assert_eq!(
        removed,
        [("~/projects/app".to_string(), path, false, false)]
    );
}

#[tokio::test(start_paused = true)]
async fn deleting_a_thread_waits_for_no_worktree_and_asks_a_silent_machine_once() {
    let s = setup().await;
    let silent = s
        .hub
        .db()
        .insert_machine(NewMachine {
            name: "silent".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            disk_gb: None,
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let (tx, mut asked) = tokio::sync::mpsc::unbounded_channel();
    s.hub.attach_runner(silent, tx, Default::default()).await;
    for path in ["/w/a", "/w/b"] {
        let t = Thread {
            id: new_id(),
            machine: Some(silent),
            cwd: path.into(),
            hidden_at: Some(1),
            status: ThreadStatus::Idle,
            worktree: Some(Worktree {
                path: path.into(),
                branch: "b".into(),
            }),
            ..s.lead.clone()
        };
        s.hub.db().insert_thread(&t).await.unwrap();
        tokio::time::timeout(Duration::from_secs(30), s.hub.delete_thread(t.id))
            .await
            .expect("deleting waited for the machine")
            .unwrap();
    }
    let mut removed = vec![];
    while let Ok(Some(msg)) = tokio::time::timeout(Duration::from_secs(5), asked.recv()).await {
        if let HubMsg::Request {
            body: RunnerRequest::WorktreeRemove { dest, .. },
            ..
        } = msg
        {
            removed.push(dest);
        }
    }
    removed.sort();
    assert_eq!(removed, ["/w/a", "/w/b"]);
}

async fn turn_starts(hub: &HubRef, thread: ThreadId, turn: &str) {
    let started = Event::TurnStarted {
        turn: turn.into(),
        input: vec![],
        settings: AgentSettings::default(),
        cause: None,
    };
    hub.append(thread, None, now_ms(), started).await.unwrap();
}

#[tokio::test]
async fn a_thread_remembers_the_turn_that_started_it_and_apps_get_the_start_of_its_answer() {
    let s = setup().await;
    let start = async |prompt: &str| {
        let input = json!({ "under_me": true, "prompt": prompt });
        started(&tool(&s, "threads.start", input).await.unwrap())[0]
    };
    turn_starts(&s.hub, s.lead.id, "t1").await;
    let one = start("Review the parser").await;
    let two = start("Check the docs").await;
    turn_starts(&s.hub, s.lead.id, "t2").await;
    let three = start("Fix what they found").await;
    let mut turns = vec![];
    for id in [one, two, three] {
        turns.push(s.hub.db().thread(id).await.unwrap().unwrap().started_in);
    }
    assert_eq!(turns, ["t1", "t1", "t2"].map(|t| Some(t.to_string())));

    finish_turn(&s.hub, one, "a", "First try.", TurnOutcome::Completed).await;
    let long = format!(
        "## Done\n\nThe **parser** is `right`.\n\n{}",
        "x".repeat(900)
    );
    finish_turn(&s.hub, one, "b", &long, TurnOutcome::Completed).await;
    finish_turn(&s.hub, two, "a", "Half way", TurnOutcome::Failed).await;
    let call = AppCall::LastReplies {
        threads: vec![one, two, new_id()],
    };
    let replies = corra_hub::calls::exec_call(&s.hub, call).await.unwrap();
    let [reply] = &replies.as_array().unwrap()[..] else {
        panic!("{replies}")
    };
    assert_eq!(reply["thread"], json!(one));
    assert_eq!(
        reply["seq"],
        json!(
            s.hub
                .db()
                .thread(one)
                .await
                .unwrap()
                .unwrap()
                .last_reply_seq
        )
    );
    let text = reply["text"].as_str().unwrap();
    assert!(text.starts_with("Done The parser is right. xxx"), "{text}");
    assert_eq!(text.chars().count(), 240);
}

#[tokio::test]
async fn a_nested_thread_cant_nest_threads_under_itself() {
    let s = setup().await;
    let out = tool(
        &s,
        "threads.start",
        json!({ "prompt": "x", "under_me": true }),
    )
    .await
    .unwrap();
    let [a] = started(&out)[..] else {
        panic!("{out}")
    };
    let call =
        |input: Value| corra_hub::tools::call(&s.hub, s.machine, a, "", "threads.start", input);
    call(json!({ "prompt": "y", "under_me": true }))
        .await
        .unwrap_err();
    let plain = call(json!({ "prompt": "y" })).await.unwrap();
    let [b] = started(&plain)[..] else {
        panic!("{plain}")
    };
    let b = s.hub.db().thread(b).await.unwrap().unwrap();
    assert_eq!((b.started_by, b.nested), (Some(a), false));
}

#[tokio::test(start_paused = true)]
async fn threads_that_end_before_the_last_one_has_started_wake_their_starter_once() {
    let mut s = setup().await;
    let (hub, machine, lead_id) = (s.hub.clone(), s.machine, s.lead.id);
    let (lead_tx, mut lead) = mpsc::unbounded_channel::<String>();
    let mut rx = std::mem::replace(&mut s.rx, mpsc::unbounded_channel().1);
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let HubMsg::Request { id, body } = &msg {
                hub.resolve_pending(machine, *id, Ok(answer(body)));
            }
            let HubMsg::Prompt { spec, input, .. } = msg else {
                continue;
            };
            if spec.thread == lead_id {
                if lead_tx.send(text_of(input).unwrap_or_default()).is_err() {
                    return;
                }
            } else {
                finish_turn(
                    &hub,
                    spec.thread,
                    "t1",
                    "Done fast.",
                    TurnOutcome::Completed,
                )
                .await;
            }
        }
    });

    tool(
        &s,
        "threads.start",
        json!({ "workspace": "worktree", "threads": [{ "prompt": "One" }, { "prompt": "Two" }] }),
    )
    .await
    .unwrap();
    let mut said = vec![];
    while let Ok(Some(m)) = tokio::time::timeout(Duration::from_millis(1500), lead.recv()).await {
        said.push(m);
    }
    assert_eq!(said.len(), 1, "{said:#?}");
}

async fn trash(hub: &HubRef, thread: ThreadId) {
    hub.change_thread(
        thread,
        corra_hub::hub::ThreadChange {
            hidden: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn settling_a_thread_stops_and_settles_what_is_nested_under_it() {
    let mut s = setup().await;
    let mut seen = fake_runner(&mut s);
    let nested = tool(
        &s,
        "threads.start",
        json!({ "under_me": true, "threads": [
            { "prompt": "Add the endpoint" },
            { "prompt": "Check the docs" }
        ] }),
    )
    .await
    .unwrap();
    let [api, docs] = started(&nested)[..] else {
        panic!("{nested}")
    };
    let plain = tool(&s, "threads.start", json!({ "prompt": "Ship it" }))
        .await
        .unwrap();
    let [own] = started(&plain)[..] else {
        panic!("{plain}")
    };
    let mut prompted = HashSet::new();
    while prompted.len() < 3 {
        match tokio::time::timeout(Duration::from_secs(3), seen.recv()).await {
            Ok(Some(HubMsg::Prompt { spec, .. })) => {
                prompted.insert(spec.thread);
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => panic!("the threads never started"),
        }
    }
    finish_turn(&s.hub, docs, "t1", "Docs are fine.", TurnOutcome::Completed).await;

    corra_hub::calls::exec_call(
        &s.hub,
        corra_proto::app::AppCall::UpdateThread {
            thread: s.lead.id,
            title: None,
            pinned: None,
            settled: Some(true),
            hidden: None,
            settings: None,
        },
    )
    .await
    .unwrap();

    let mut interrupted = vec![];
    while let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(300), seen.recv()).await {
        if let HubMsg::Interrupt { thread, .. } = msg {
            interrupted.push(thread);
        }
    }
    assert_eq!(interrupted, vec![api], "only the working one is stopped");
    let mut settled = vec![];
    for t in [s.lead.id, api, docs, own] {
        settled.push(
            s.hub
                .db()
                .thread(t)
                .await
                .unwrap()
                .unwrap()
                .settled_at
                .is_some(),
        );
    }
    assert_eq!(settled, [true, true, true, false]);
}

#[tokio::test(start_paused = true)]
async fn settling_a_thread_settles_a_nested_one_its_lost_machine_cant_stop() {
    let s = setup().await;
    let now = now_ms();
    let stuck = Thread {
        id: new_id(),
        title: "On a machine that's gone".into(),
        status: ThreadStatus::Running,
        started_by: Some(s.lead.id),
        started_in: Some("t1".into()),
        nested: true,
        machine: None,
        created_at: now,
        ..s.lead.clone()
    };
    s.hub.db().insert_thread(&stuck).await.unwrap();
    corra_hub::calls::exec_call(
        &s.hub,
        corra_proto::app::AppCall::UpdateThread {
            thread: s.lead.id,
            title: None,
            pinned: None,
            settled: Some(true),
            hidden: None,
            settings: None,
        },
    )
    .await
    .unwrap();
    let kept = s.hub.db().thread(stuck.id).await.unwrap().unwrap();
    assert!(kept.settled_at.is_some());
}

#[tokio::test(start_paused = true)]
async fn deleting_a_thread_stops_and_deletes_the_threads_nested_under_it() {
    let mut s = setup().await;
    let mut seen = fake_runner(&mut s);
    let nested = tool(
        &s,
        "threads.start",
        json!({ "under_me": true, "threads": [
            { "prompt": "Add the endpoint" },
            { "prompt": "Check the docs" }
        ], "workspace": "worktree" }),
    )
    .await
    .unwrap();
    let [api, docs] = started(&nested)[..] else {
        panic!("{nested}")
    };
    let plain = tool(&s, "threads.start", json!({ "prompt": "Ship it" }))
        .await
        .unwrap();
    let [own] = started(&plain)[..] else {
        panic!("{plain}")
    };
    let mut prompted = HashSet::new();
    while prompted.len() < 3 {
        match tokio::time::timeout(Duration::from_secs(3), seen.recv()).await {
            Ok(Some(HubMsg::Prompt { spec, .. })) => {
                prompted.insert(spec.thread);
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => panic!("the threads never started"),
        }
    }
    finish_turn(&s.hub, docs, "t1", "Docs are fine.", TurnOutcome::Completed).await;

    trash(&s.hub, s.lead.id).await;
    let mut apps = s.hub.subscribe();
    corra_hub::calls::exec_call(
        &s.hub,
        corra_proto::app::AppCall::DeleteThread { thread: s.lead.id },
    )
    .await
    .unwrap();

    let mut stopped = vec![];
    let mut cleaned = HashSet::new();
    let mut removed = 0;
    while let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(300), seen.recv()).await {
        if let HubMsg::Stop { thread } = msg {
            stopped.push(thread);
        } else if let HubMsg::CleanupUploads { thread } = msg {
            cleaned.insert(thread);
        } else if let HubMsg::Request {
            body:
                RunnerRequest::WorktreeRemove {
                    force: false,
                    delete_branch: false,
                    ..
                },
            ..
        } = msg
        {
            removed += 1;
        }
    }
    assert!(
        stopped.contains(&api) && stopped.contains(&docs),
        "{stopped:?}"
    );
    assert_eq!(removed, 2, "a nested thread's worktree was left behind");
    assert_eq!(
        cleaned,
        [api, docs, s.lead.id].into_iter().collect::<HashSet<_>>()
    );
    for t in [api, docs, s.lead.id] {
        assert!(
            s.hub.db().thread(t).await.unwrap().is_none(),
            "{t} is still there"
        );
    }
    assert!(
        s.hub.db().thread(own).await.unwrap().is_some(),
        "a thread it started but didn't nest was deleted with it"
    );
    let mut gone = HashSet::new();
    while let Ok(m) = apps.try_recv() {
        if let corra_hub::hub::Outbound::All(corra_proto::app::HubToApp::ThreadRemoved { thread }) =
            &*m
        {
            gone.insert(*thread);
        }
    }
    assert_eq!(
        gone,
        [api, docs, s.lead.id].into_iter().collect::<HashSet<_>>()
    );
}

#[tokio::test]
async fn a_thread_on_an_offline_machine_still_deletes_with_its_nested_threads() {
    let mut s = setup().await;
    let _seen = fake_runner(&mut s);
    let out = tool(
        &s,
        "threads.start",
        json!({ "prompt": "Add the endpoint", "workspace": "worktree", "under_me": true }),
    )
    .await
    .unwrap();
    let [api] = started(&out)[..] else {
        panic!("{out}")
    };
    s.hub.detach_runner(s.machine);
    trash(&s.hub, s.lead.id).await;
    tokio::time::timeout(Duration::from_secs(2), s.hub.delete_thread(s.lead.id))
        .await
        .expect("deleting waited on the offline machine")
        .unwrap();
    assert!(s.hub.db().thread(api).await.unwrap().is_none());
    assert!(s.hub.db().thread(s.lead.id).await.unwrap().is_none());

    let mut seen = back(&mut s).await;
    corra_hub::worktrees::tidy(&s.hub, now_ms()).await.unwrap();
    assert_eq!(tidied(&mut seen).await, ["remove"]);
    corra_hub::worktrees::tidy(&s.hub, now_ms() + 24 * 3600 * 1000)
        .await
        .unwrap();
    assert!(tidied(&mut seen).await.is_empty(), "it was removed twice");
}

async fn back(s: &mut Setup) -> mpsc::UnboundedReceiver<HubMsg> {
    let (tx, rx) = mpsc::unbounded_channel();
    s.hub.attach_runner(s.machine, tx, Default::default()).await;
    s.rx = rx;
    fake_runner(s)
}

async fn tidied(seen: &mut mpsc::UnboundedReceiver<HubMsg>) -> Vec<&'static str> {
    let mut asked = vec![];
    while let Ok(msg) = seen.try_recv() {
        if let HubMsg::Request { body, .. } = msg {
            if matches!(body, RunnerRequest::WorktreeRemove { .. }) {
                asked.push("remove");
            } else if matches!(body, RunnerRequest::WorktreeClean { .. }) {
                asked.push("clean");
            }
        }
    }
    asked
}

#[tokio::test]
async fn a_settled_threads_worktree_is_cleaned_once_its_machine_is_there_unless_reopened() {
    let mut s = setup().await;
    let mut seen = fake_runner(&mut s);
    let out = tool(
        &s,
        "threads.start",
        json!({ "prompt": "Add the endpoint", "workspace": "worktree" }),
    )
    .await
    .unwrap();
    let [api] = started(&out)[..] else {
        panic!("{out}")
    };
    let settle = |settled: bool| {
        let hub = s.hub.clone();
        async move {
            let change = corra_hub::hub::ThreadChange {
                settled: Some(settled),
                ..Default::default()
            };
            hub.change_thread(api, change).await.unwrap();
        }
    };
    let hub = s.hub.clone();
    let later = |hours: i64| {
        let hub = hub.clone();
        async move {
            corra_hub::worktrees::tidy(&hub, now_ms() + hours * 3600 * 1000)
                .await
                .unwrap();
        }
    };
    finish_turn(&s.hub, api, "t1", "Done", TurnOutcome::Completed).await;
    s.hub
        .change_status_from(api, ThreadStatus::Running, ThreadStatus::Idle)
        .await
        .unwrap();
    s.hub
        .change_status_from(api, ThreadStatus::Starting, ThreadStatus::Idle)
        .await
        .unwrap();

    settle(true).await;
    later(0).await;
    assert!(tidied(&mut seen).await.is_empty(), "no time to undo it");
    settle(false).await;
    later(1).await;
    assert!(tidied(&mut seen).await.is_empty(), "it was in use again");

    settle(true).await;
    s.hub.detach_runner(s.machine);
    later(3).await;
    let mut seen = back(&mut s).await;
    later(3).await;
    assert_eq!(tidied(&mut seen).await, ["clean"]);
    later(9).await;
    assert!(tidied(&mut seen).await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn deleting_a_project_drops_its_reminders_and_fresh_machines_but_no_work() {
    let mut s = setup().await;
    let mut seen = fake_runner(&mut s);
    let out = tool(
        &s,
        "threads.start",
        json!({ "prompt": "Add the endpoint", "workspace": "worktree", "under_me": true }),
    )
    .await
    .unwrap();
    let [api] = started(&out)[..] else {
        panic!("{out}")
    };
    let path = s.hub.db().thread(api).await.unwrap().unwrap().cwd;
    corra_hub::reminders::schedule(
        &s.hub,
        s.lead.id,
        now_ms() + 60 * 60 * 1000,
        "Check on the others",
        now_ms(),
    )
    .await
    .unwrap();
    let fresh = s
        .hub
        .db()
        .insert_machine(NewMachine {
            name: "fresh".into(),
            provider: "retiredcloud".into(),
            project: Some(s.lead.project),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: hash_token(&new_token("cm")),
            provider_ref: Some("box-9".into()),
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let solo = Thread {
        id: new_id(),
        title: "solo".into(),
        machine: Some(fresh),
        status: ThreadStatus::Idle,
        ..s.lead.clone()
    };
    s.hub.db().insert_thread(&solo).await.unwrap();
    s.hub
        .set_ephemeral(
            fresh,
            &corra_hub::hub::EphemeralMachine {
                thread: solo.id,
                expires_at: now_ms() + 60 * 60 * 1000,
            },
        )
        .await
        .unwrap();

    corra_hub::calls::exec_call(
        &s.hub,
        corra_proto::app::AppCall::DeleteProject {
            project: s.lead.project,
        },
    )
    .await
    .unwrap();

    while let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(300), seen.recv()).await {
        if let HubMsg::Request {
            body: RunnerRequest::WorktreeRemove { dest, .. },
            ..
        } = msg
        {
            panic!("{dest} went with its project, and with it what wasn't pushed");
        }
    }
    assert!(
        corra_hub::reminders::all(&s.hub).await.unwrap().is_empty(),
        "the lead's reminder outlived its project"
    );
    assert!(
        !s.hub.is_ephemeral(fresh).await,
        "the fresh machine is still held"
    );
    assert_eq!(
        s.hub.db().machine(fresh).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    for t in [api, solo.id, s.lead.id] {
        let t = s.hub.db().thread(t).await.unwrap().unwrap();
        assert!(t.settled_at.is_some(), "{} is still open", t.title);
    }
    let api = s.hub.db().thread(api).await.unwrap().unwrap();
    assert_eq!(api.worktree.map(|w| w.path), Some(path));
}

async fn reopen(
    dir: &std::path::Path,
    machine: MachineId,
) -> (HubRef, mpsc::UnboundedReceiver<HubMsg>) {
    let hub = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub;
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, Default::default()).await;
    for p in hub.db().projects().await.unwrap() {
        hub.mark_prepared(machine, p.id);
    }
    (hub, rx)
}

#[tokio::test(start_paused = true)]
async fn a_finish_held_for_subagents_wakes_the_batch_after_a_hub_restart() {
    let mut s = setup().await;
    let out = tool(
        &s,
        "threads.start",
        json!({ "wake": "all", "threads": [{ "prompt": "One" }] }),
    )
    .await
    .unwrap();
    let [a] = started(&out)[..] else {
        panic!("{out}")
    };
    s.hub.set_live_status(a, json!({ "working": 1 })).await;
    finish_turn(&s.hub, a, "t1", "A is done.", TurnOutcome::Completed).await;
    assert_eq!(
        next_for(&mut s.rx, s.lead.id, Duration::from_secs(30)).await,
        None,
        "woke while a subagent still ran"
    );
    s.hub.begin_shutdown();

    let (_hub, mut rx) = reopen(s._dir.path(), s.machine).await;
    let woke = next_for(&mut rx, s.lead.id, Duration::from_secs(300))
        .await
        .expect("the held finish was lost in the restart");
    assert!(woke.contains("A is done."), "{woke}");
    assert_eq!(
        next_for(&mut rx, s.lead.id, Duration::from_secs(300)).await,
        None,
        "woke twice"
    );
}

#[tokio::test(start_paused = true)]
async fn a_finish_held_across_a_restart_waits_for_subagents_the_runner_still_reports() {
    let s = setup().await;
    let out = tool(&s, "threads.start", json!({ "prompt": "One" }))
        .await
        .unwrap();
    let [a] = started(&out)[..] else {
        panic!("{out}")
    };
    s.hub.set_live_status(a, json!({ "working": 1 })).await;
    finish_turn(&s.hub, a, "t1", "A is done.", TurnOutcome::Completed).await;
    s.hub.begin_shutdown();

    let (hub, mut rx) = reopen(s._dir.path(), s.machine).await;
    hub.restore_background(&[corra_proto::runner::RunningThread {
        thread: a,
        last_seq: 0,
        status: ThreadStatus::Idle,
        agents: Some(1),
        commands: None,
    }])
    .await;
    assert_eq!(
        next_for(&mut rx, s.lead.id, Duration::from_secs(300)).await,
        None,
        "woke while the runner said a subagent still ran"
    );
    hub.set_live_status(a, json!({ "working": 0 })).await;
    let woke = next_for(&mut rx, s.lead.id, Duration::from_secs(60))
        .await
        .expect("never woke once the subagent finished");
    assert!(woke.contains("A is done."), "{woke}");
}

#[tokio::test]
async fn only_the_starter_tells_the_user_its_threads_have_finished() {
    let s = setup().await;
    let mut apps = s.hub.subscribe();
    let mut quiet = vec![];
    for wake in ["each", "all"] {
        let out = tool(
            &s,
            "threads.start",
            json!({ "prompt": "One", "wake": wake }),
        )
        .await
        .unwrap();
        quiet.extend(started(&out));
    }
    let loud = tool(
        &s,
        "threads.start",
        json!({ "prompt": "One", "wake": "never" }),
    )
    .await
    .unwrap();
    let [loud] = started(&loud)[..] else {
        panic!("{loud}")
    };
    for t in quiet.iter().chain([&loud, &s.lead.id]) {
        finish_turn(&s.hub, *t, "t1", "Done.", TurnOutcome::Completed).await;
    }
    let mut told = HashSet::new();
    while let Ok(m) = apps.try_recv() {
        if let corra_hub::hub::Outbound::Notice(corra_proto::app::HubToApp::Notify { notice }) = &*m
        {
            told.insert(notice["thread"].as_str().unwrap_or_default().to_string());
        }
    }
    assert_eq!(
        told,
        [loud.to_string(), s.lead.id.to_string()]
            .into_iter()
            .collect::<HashSet<_>>()
    );
}

async fn two_started(s: &mut Setup) -> (ThreadId, ThreadId) {
    let out = tool(
        s,
        "threads.start",
        json!({ "threads": [{ "prompt": "Review the parser" }, { "prompt": "Check the docs" }] }),
    )
    .await
    .unwrap();
    assert_eq!(out["wake"].as_str(), Some("all"));
    let [review, docs] = started(&out)[..] else {
        panic!("{out}")
    };
    finish_turn(&s.hub, review, "t1", "Looks right.", TurnOutcome::Completed).await;
    (review, docs)
}

#[tokio::test]
async fn deleting_the_last_working_thread_of_a_batch_still_wakes_its_starter() {
    let mut s = setup().await;
    let (_, docs) = two_started(&mut s).await;
    trash(&s.hub, docs).await;
    s.hub.delete_thread(docs).await.unwrap();
    let woke = next_for(&mut s.rx, s.lead.id, Duration::from_secs(3))
        .await
        .expect("the starter never heard");
    assert!(woke.contains("Looks right."), "{woke}");
}

#[tokio::test]
async fn stopping_the_last_working_thread_of_a_batch_still_brings_the_others_results() {
    let mut s = setup().await;
    let (_, docs) = two_started(&mut s).await;
    let running = Event::TurnStarted {
        turn: "t1".into(),
        input: vec![],
        settings: AgentSettings::default(),
        cause: None,
    };
    s.hub.append(docs, None, now_ms(), running).await.unwrap();
    tool(&s, "threads.stop", json!({ "thread": docs.to_string() }))
        .await
        .unwrap();
    let woke = next_for(&mut s.rx, s.lead.id, Duration::from_secs(3))
        .await
        .expect("the starter never heard");
    assert!(woke.contains("Looks right."), "{woke}");
}

#[tokio::test]
async fn a_stop_that_fails_leaves_the_thread_counted_until_it_ends() {
    let mut s = setup().await;
    let (_, docs) = two_started(&mut s).await;
    next_for(&mut s.rx, docs, Duration::from_secs(3))
        .await
        .expect("the thread never got its first message");
    s.hub
        .append(
            docs,
            None,
            now_ms(),
            Event::TurnStarted {
                turn: "t1".into(),
                input: vec![],
                settings: AgentSettings::default(),
                cause: None,
            },
        )
        .await
        .unwrap();
    let place = |machine: Option<MachineId>| {
        s.hub.db().modify_thread(docs, move |t| {
            t.machine = machine;
            true
        })
    };
    place(None).await.unwrap();
    tool(&s, "threads.stop", json!({ "thread": docs.to_string() }))
        .await
        .unwrap_err();
    place(Some(s.machine)).await.unwrap();
    for event in [
        Event::ItemCompleted {
            turn: "t1".into(),
            item: Item {
                id: "t1-msg".into(),
                parent: None,
                body: ItemBody::AgentMessage {
                    text: "Two pages are stale.".into(),
                },
            },
        },
        Event::TurnCompleted {
            turn: "t1".into(),
            outcome: TurnOutcome::Completed,
            error: None,
            usage: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        },
    ] {
        s.hub.append(docs, None, now_ms(), event).await.unwrap();
    }
    let woke = next_for(&mut s.rx, s.lead.id, Duration::from_secs(3))
        .await
        .expect("the starter never heard");
    assert!(
        woke.contains("Looks right.") && woke.contains("Two pages are stale."),
        "{woke}"
    );
}
