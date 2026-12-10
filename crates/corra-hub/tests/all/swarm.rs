use std::time::Duration;

use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, hash_token, new_token};
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

struct Setup {
    hub: HubRef,
    machine: MachineId,
    coordinator: Thread,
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
            provider: "existing".into(),
            project: None,
            size: "existing".into(),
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
            provider: Some("existing".into()),
            machine: Some(m.id),
            ..Default::default()
        })
        .await
        .unwrap();
    hub.mark_prepared(m.id, p.id);
    let coordinator = Thread {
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
        worker: None,
    };
    hub.db().insert_thread(&coordinator).await.unwrap();
    Setup {
        hub,
        machine: m.id,
        coordinator,
        rx,
        _dir: dir,
    }
}

async fn tool(s: &Setup, action: &str, input: Value) -> anyhow::Result<Value> {
    corra_hub::tools::call(&s.hub, s.machine, s.coordinator.id, "", action, input).await
}

fn text_of(input: Vec<InputPart>) -> Option<String> {
    input.into_iter().find_map(|p| match p {
        InputPart::Text { text } => Some(text),
        _ => None,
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
        match msg {
            HubMsg::Prompt { spec, input, .. } if spec.thread == thread => return text_of(input),
            _ => {}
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
    hub.append(
        thread,
        None,
        now_ms(),
        Event::TurnStarted {
            turn: turn.into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
    )
    .await
    .unwrap();
    hub.append(
        thread,
        None,
        now_ms(),
        Event::ItemCompleted {
            turn: turn.into(),
            item: Item {
                id: format!("{turn}-msg"),
                parent: None,
                body: ItemBody::AgentMessage { text: reply.into() },
            },
        },
    )
    .await
    .unwrap();
    hub.append(
        thread,
        None,
        now_ms(),
        Event::TurnCompleted {
            turn: turn.into(),
            outcome,
            error: (outcome == TurnOutcome::Failed).then(|| "API Error: overloaded".into()),
            usage: None,
            anchor: None,
            resets_at: None,
        },
    )
    .await
    .unwrap();
}

async fn worker_of(s: &Setup, thread: ThreadId) -> SwarmWorker {
    s.hub
        .db()
        .thread(thread)
        .await
        .unwrap()
        .unwrap()
        .worker
        .unwrap()
}

fn thread_of(v: &Value, role: &str) -> ThreadId {
    v["workers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["role"] == role)
        .and_then(|w| w["thread"].as_str())
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn a_batch_wakes_the_coordinator_once_with_every_workers_reply() {
    let mut s = setup().await;
    let out = tool(
        &s,
        "swarm.spawn",
        json!({ "workers": [
            { "role": "review", "prompt": "Review the parser", "workspace": "inherit" },
            { "role": "docs", "prompt": "Check the docs", "workspace": "inherit", "agent": "antigravity", "effort": "low" }
        ]}),
    )
    .await
    .unwrap();
    assert_eq!(out["wake"], "batch");
    let review = thread_of(&out, "review");
    let docs = thread_of(&out, "docs");

    let r = s.hub.db().thread(review).await.unwrap().unwrap();
    assert_eq!(r.started_by, Some(s.coordinator.id));
    assert_eq!(r.cwd, "~/projects/app");
    assert_eq!(r.settings.model.as_deref(), Some("opus"));
    let w = r.worker.unwrap();
    assert_eq!(
        (w.role.as_str(), w.workspace, w.finished),
        ("review", Workspace::Inherit, false)
    );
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
        next_for(&mut s.rx, s.coordinator.id, Duration::from_millis(300)).await,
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
    let woke = next_for(&mut s.rx, s.coordinator.id, Duration::from_secs(3))
        .await
        .unwrap();
    assert!(
        woke.starts_with("[corra] All 2 workers in the batch have ended:"),
        "{woke}"
    );
    assert!(woke.contains("\"review\""), "{woke}");
    assert!(woke.contains("The parser looks right."), "{woke}");
    assert!(woke.contains("Two docs pages are stale."), "{woke}");
    assert_eq!(
        next_for(&mut s.rx, s.coordinator.id, Duration::from_millis(300)).await,
        None
    );

    let status = tool(&s, "swarm.status", json!({})).await.unwrap();
    assert_eq!(status["workers"][0]["outcome"], "done");
    assert_eq!(status["workers"][1]["summary"], "Two docs pages are stale.");

    tool(
        &s,
        "swarm.send",
        json!({ "worker": "docs", "message": "Fix them" }),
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
    let again = next_for(&mut s.rx, s.coordinator.id, Duration::from_secs(3))
        .await
        .unwrap();
    assert!(
        again.starts_with(&format!(
            "[corra] Swarm worker \"docs\" ({docs}) finished its turn."
        )),
        "{again}"
    );
    assert!(again.contains("Fixed both pages."));

    let done = tool(&s, "swarm.finish", json!({})).await.unwrap();
    assert_eq!(done["finished"], true);
    let d = s.hub.db().thread(docs).await.unwrap().unwrap();
    assert!(d.settled_at.is_some());
    assert!(d.worker.unwrap().finished);
    finish_turn(&s.hub, review, "t2", "late", TurnOutcome::Completed).await;
    assert_eq!(
        next_for(&mut s.rx, s.coordinator.id, Duration::from_millis(300)).await,
        None
    );
    assert!(
        tool(&s, "swarm.status", json!({}))
            .await
            .unwrap_err()
            .to_string()
            .contains("no open swarm")
    );
}

#[tokio::test]
async fn a_failing_worker_wakes_a_batch_early_and_each_wakes_per_worker() {
    let mut s = setup().await;
    let out = tool(
        &s,
        "swarm.spawn",
        json!({ "workers": [
            { "role": "a", "prompt": "one", "workspace": "inherit" },
            { "role": "b", "prompt": "two", "workspace": "inherit" },
            { "role": "c", "prompt": "three", "workspace": "inherit" }
        ]}),
    )
    .await
    .unwrap();
    let (a, b, c) = (
        thread_of(&out, "a"),
        thread_of(&out, "b"),
        thread_of(&out, "c"),
    );
    finish_turn(&s.hub, b, "t1", "", TurnOutcome::Failed).await;
    let early = next_for(&mut s.rx, s.coordinator.id, Duration::from_secs(3))
        .await
        .unwrap();
    assert!(
        early.contains("\"b\"") && early.contains("API Error: overloaded"),
        "{early}"
    );
    assert!(early.contains("still working"), "{early}");
    s.hub
        .tell_follower_text(a, "couldn't start: the machine is offline")
        .await;
    let second = next_for(&mut s.rx, s.coordinator.id, Duration::from_secs(3))
        .await
        .unwrap();
    assert!(second.contains("couldn't start"), "{second}");
    finish_turn(&s.hub, c, "t1", "done", TurnOutcome::Completed).await;
    let all = next_for(&mut s.rx, s.coordinator.id, Duration::from_secs(3))
        .await
        .unwrap();
    assert!(all.starts_with("[corra] All 3 workers"), "{all}");

    let each = tool(
        &s,
        "swarm.spawn",
        json!({ "wake": "each", "workers": [
            { "role": "d", "prompt": "four", "workspace": "inherit" },
            { "role": "e", "prompt": "five", "workspace": "inherit" }
        ]}),
    )
    .await
    .unwrap();
    assert_eq!(each["swarm"], out["swarm"]);
    finish_turn(
        &s.hub,
        thread_of(&each, "d"),
        "t1",
        "d done",
        TurnOutcome::Completed,
    )
    .await;
    let first = next_for(&mut s.rx, s.coordinator.id, Duration::from_secs(3))
        .await
        .unwrap();
    assert!(
        first.contains("\"d\"") && first.contains("d done"),
        "{first}"
    );
    finish_turn(
        &s.hub,
        thread_of(&each, "e"),
        "t1",
        "e done",
        TurnOutcome::Completed,
    )
    .await;
    let second = next_for(&mut s.rx, s.coordinator.id, Duration::from_secs(3))
        .await
        .unwrap();
    assert!(
        second.contains("\"e\"") && second.contains("e done"),
        "{second}"
    );

    let taken = tool(
        &s,
        "swarm.spawn",
        json!({ "workers": [{ "role": "a", "prompt": "again", "workspace": "inherit" }] }),
    )
    .await
    .unwrap_err();
    assert!(taken.to_string().contains("already has a worker called a"));
}

#[tokio::test]
async fn worktree_workers_get_their_own_folder_and_finish_waits_for_uncommitted_work() {
    let mut s = setup().await;
    let hub = s.hub.clone();
    let machine = s.machine;
    let (seen_tx, mut seen) = mpsc::unbounded_channel::<RunnerRequest>();
    let (other_tx, mut other) = mpsc::unbounded_channel::<HubMsg>();
    let kept_once = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut rx = std::mem::replace(&mut s.rx, mpsc::unbounded_channel().1);
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let HubMsg::Request { id, body } = msg else {
                let _ = other_tx.send(msg);
                continue;
            };
            let reply = match &body {
                RunnerRequest::WorktreeAdd { dest, .. } => json!({ "path": dest, "repos": [] }),
                RunnerRequest::WorktreeRemove { .. }
                    if !kept_once.swap(true, std::sync::atomic::Ordering::SeqCst) =>
                {
                    json!({ "removed": [], "kept": [{ "repo": "app", "reason": "contains modified or untracked files" }], "branches_deleted": [] })
                }
                RunnerRequest::WorktreeRemove { .. } => {
                    json!({ "removed": ["app"], "kept": [], "branches_deleted": [] })
                }
                _ => json!(null),
            };
            if matches!(
                body,
                RunnerRequest::WorktreeAdd { .. } | RunnerRequest::WorktreeRemove { .. }
            ) {
                let _ = seen_tx.send(body);
            }
            hub.resolve_pending(machine, id, Ok(reply));
        }
    });

    let out = tool(
        &s,
        "swarm.spawn",
        json!({ "workers": [{ "role": "api", "prompt": "Add the endpoint" }] }),
    )
    .await
    .unwrap();
    let swarm = out["swarm"].as_str().unwrap().to_string();
    let api = thread_of(&out, "api");
    let Some(RunnerRequest::WorktreeAdd { cwd, dest, branch }) = seen.recv().await else {
        panic!("no worktree was made")
    };
    assert_eq!(cwd, "~/projects/app");
    assert_eq!(dest, format!("~/.corra/worktrees/{swarm}/api"));
    assert_eq!(branch, format!("swarm/{swarm}/api"));
    let t = s.hub.db().thread(api).await.unwrap().unwrap();
    assert_eq!(t.cwd, dest);
    assert_eq!(
        t.worker.as_ref().unwrap().branch.as_deref(),
        Some(branch.as_str())
    );
    let started = loop {
        match other.recv().await.unwrap() {
            HubMsg::Prompt { spec, .. } if spec.thread == api => break spec,
            _ => {}
        }
    };
    assert_eq!(started.cwd, dest);

    let first = tool(&s, "swarm.finish", json!({})).await.unwrap();
    assert_eq!(first["finished"], false);
    assert_eq!(first["kept"][0]["role"], "api");
    assert!(worker_of(&s, api).await.worktree.is_some());
    let Some(RunnerRequest::WorktreeRemove {
        delete_branch,
        force,
        ..
    }) = seen.recv().await
    else {
        panic!("no removal was asked for")
    };
    assert!(!delete_branch && !force);

    let second = tool(&s, "swarm.finish", json!({ "force": true }))
        .await
        .unwrap();
    assert_eq!(second["finished"], true);
    assert_eq!(second["removed"][0]["branch"], branch);
    let Some(RunnerRequest::WorktreeRemove { force, .. }) = seen.recv().await else {
        panic!("no removal was asked for")
    };
    assert!(force);
    let w = worker_of(&s, api).await;
    assert_eq!(w.worktree, None);
    assert_eq!(w.branch.as_deref(), Some(branch.as_str()));
    assert!(w.finished);
}

#[tokio::test]
async fn a_worker_cant_start_a_swarm_of_its_own() {
    let s = setup().await;
    let out = tool(
        &s,
        "swarm.spawn",
        json!({ "workers": [{ "role": "a", "prompt": "x", "workspace": "inherit" }] }),
    )
    .await
    .unwrap();
    let a = thread_of(&out, "a");
    let err = corra_hub::tools::call(
        &s.hub,
        s.machine,
        a,
        "",
        "swarm.spawn",
        json!({ "workers": [{ "role": "b", "prompt": "y", "workspace": "inherit" }] }),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("can't start a swarm"));
}

#[tokio::test]
async fn the_hubs_compaction_of_an_idle_worker_doesnt_wake_the_coordinator() {
    let mut s = setup().await;
    let out = tool(
        &s,
        "swarm.spawn",
        json!({ "workers": [
            { "role": "a", "prompt": "One", "workspace": "inherit" },
            { "role": "b", "prompt": "Two", "workspace": "inherit" }
        ]}),
    )
    .await
    .unwrap();
    let a = thread_of(&out, "a");
    let b = thread_of(&out, "b");
    finish_turn(&s.hub, a, "t1", "A is done.", TurnOutcome::Completed).await;
    finish_turn(&s.hub, b, "t1", "B is done.", TurnOutcome::Completed).await;
    let woke = next_for(&mut s.rx, s.coordinator.id, Duration::from_secs(3))
        .await
        .unwrap();
    assert!(woke.starts_with("[corra] All 2 workers"), "{woke}");

    corra_hub::schedule::quiet_turn(&s.hub, a);
    s.hub
        .append(
            a,
            None,
            now_ms(),
            Event::TurnStarted {
                turn: "c1".into(),
                input: vec![InputPart::Text {
                    text: corra_hub::schedule::COMPACT.into(),
                }],
                settings: AgentSettings::default(),
                cause: None,
            },
        )
        .await
        .unwrap();
    s.hub
        .append(
            a,
            None,
            now_ms(),
            Event::ItemCompleted {
                turn: "c1".into(),
                item: Item {
                    id: "c1-msg".into(),
                    parent: None,
                    body: ItemBody::AgentMessage {
                        text: "Compacted summary".into(),
                    },
                },
            },
        )
        .await
        .unwrap();
    s.hub
        .append(
            a,
            None,
            now_ms(),
            Event::TurnCompleted {
                turn: "c1".into(),
                outcome: TurnOutcome::Completed,
                error: None,
                usage: None,
                anchor: None,
                resets_at: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        next_for(&mut s.rx, s.coordinator.id, Duration::from_millis(400)).await,
        None
    );
    let status = tool(&s, "swarm.status", json!({})).await.unwrap();
    let a_now = status["workers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["role"] == "a")
        .unwrap()
        .clone();
    assert_eq!(a_now["summary"], "A is done.", "{status}");
}

#[tokio::test]
async fn a_worker_that_ends_while_its_batch_is_still_spawning_wakes_the_coordinator_once() {
    let mut s = setup().await;
    let hub = s.hub.clone();
    let machine = s.machine;
    let coordinator = s.coordinator.id;
    let (lead_tx, mut lead) = mpsc::unbounded_channel::<String>();
    let mut rx = std::mem::replace(&mut s.rx, mpsc::unbounded_channel().1);
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            match msg {
                HubMsg::Request {
                    id,
                    body: RunnerRequest::WorktreeAdd { dest, .. },
                } => {
                    let hub = hub.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        hub.resolve_pending(machine, id, Ok(json!({ "path": dest, "repos": [] })));
                    });
                }
                HubMsg::Request { id, .. } => hub.resolve_pending(machine, id, Ok(json!(null))),
                HubMsg::Prompt { spec, input, .. } if spec.thread == coordinator => {
                    let _ = lead_tx.send(text_of(input).unwrap_or_default());
                }
                HubMsg::Prompt { spec, .. } => {
                    finish_turn(
                        &hub,
                        spec.thread,
                        "t1",
                        "Done fast.",
                        TurnOutcome::Completed,
                    )
                    .await;
                }
                _ => {}
            }
        }
    });

    tool(
        &s,
        "swarm.spawn",
        json!({ "workers": [
            { "role": "a", "prompt": "One" },
            { "role": "b", "prompt": "Two" }
        ]}),
    )
    .await
    .unwrap();
    let mut said = vec![];
    while let Ok(Some(m)) = tokio::time::timeout(Duration::from_millis(1500), lead.recv()).await {
        said.push(m);
    }
    assert_eq!(said.len(), 1, "{said:#?}");
    assert!(said[0].starts_with("[corra] All 2 workers"), "{said:#?}");
}

#[tokio::test]
async fn deleting_a_coordinator_stops_its_workers_and_deletes_their_threads() {
    let mut s = setup().await;
    let hub = s.hub.clone();
    let machine = s.machine;
    let (seen_tx, mut seen) = mpsc::unbounded_channel::<HubMsg>();
    let mut rx = std::mem::replace(&mut s.rx, mpsc::unbounded_channel().1);
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let HubMsg::Request { id, body } = &msg {
                let reply = match body {
                    RunnerRequest::WorktreeAdd { dest, .. } => json!({ "path": dest, "repos": [] }),
                    RunnerRequest::WorktreeRemove { .. } => {
                        json!({ "removed": ["app"], "kept": [], "branches_deleted": [] })
                    }
                    _ => json!(null),
                };
                hub.resolve_pending(machine, *id, Ok(reply));
            }
            let _ = seen_tx.send(msg);
        }
    });
    let out = tool(
        &s,
        "swarm.spawn",
        json!({ "workers": [
            { "role": "api", "prompt": "Add the endpoint" },
            { "role": "docs", "prompt": "Check the docs", "workspace": "inherit" }
        ]}),
    )
    .await
    .unwrap();
    let swarm = out["swarm"].as_str().unwrap().to_string();
    let api = thread_of(&out, "api");
    let docs = thread_of(&out, "docs");
    let mut prompted = std::collections::HashSet::new();
    while prompted.len() < 2 {
        match tokio::time::timeout(Duration::from_secs(3), seen.recv()).await {
            Ok(Some(HubMsg::Prompt { spec, .. })) => {
                prompted.insert(spec.thread);
            }
            Ok(Some(_)) => {}
            _ => panic!("the workers never started"),
        }
    }
    finish_turn(&s.hub, docs, "t1", "Docs are fine.", TurnOutcome::Completed).await;
    s.hub
        .append(
            api,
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

    let mut lead = s.hub.db().thread(s.coordinator.id).await.unwrap().unwrap();
    lead.hidden_at = Some(now_ms());
    let row = lead.clone();
    s.hub
        .db()
        .modify_thread(lead.id, move |t| {
            *t = row;
            true
        })
        .await
        .unwrap();
    let mut apps = s.hub.subscribe();
    corra_hub::calls::exec_call(
        &s.hub,
        corra_proto::app::AppCall::DeleteThread {
            thread: s.coordinator.id,
        },
    )
    .await
    .unwrap();

    let mut stopped = vec![];
    let mut cleaned = std::collections::HashSet::new();
    let mut removed_trees = vec![];
    while let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(300), seen.recv()).await {
        match msg {
            HubMsg::Stop { thread } => stopped.push(thread),
            HubMsg::CleanupUploads { thread } => {
                cleaned.insert(thread);
            }
            HubMsg::Request {
                body:
                    RunnerRequest::WorktreeRemove {
                        dest,
                        delete_branch,
                        force,
                        ..
                    },
                ..
            } => removed_trees.push((dest, delete_branch, force)),
            _ => {}
        }
    }
    assert!(stopped.contains(&api), "{stopped:?}");
    assert!(stopped.contains(&docs), "{stopped:?}");
    assert_eq!(
        removed_trees,
        [(format!("~/.corra/worktrees/{swarm}/api"), false, false)]
    );
    assert_eq!(
        cleaned,
        [api, docs, s.coordinator.id].into_iter().collect(),
        "not every thread's uploads were cleaned up"
    );
    for t in [api, docs, s.coordinator.id] {
        assert!(
            s.hub.db().thread(t).await.unwrap().is_none(),
            "{t} is still there"
        );
    }
    assert!(s.hub.db().worker(api).await.unwrap().is_none());
    assert!(s.hub.db().threads().await.unwrap().is_empty());
    let mut gone = std::collections::HashSet::new();
    while let Ok(m) = apps.try_recv() {
        if let corra_hub::hub::Outbound::All(corra_proto::app::HubToApp::ThreadRemoved { thread }) =
            &*m
        {
            gone.insert(*thread);
        }
    }
    assert_eq!(
        gone,
        [api, docs, s.coordinator.id].into_iter().collect(),
        "not every removal reached the apps"
    );
}

#[tokio::test]
async fn a_coordinator_on_an_offline_machine_still_deletes_with_its_workers() {
    let mut s = setup().await;
    let hub = s.hub.clone();
    let machine = s.machine;
    let mut rx = std::mem::replace(&mut s.rx, mpsc::unbounded_channel().1);
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let HubMsg::Request {
                id,
                body: RunnerRequest::WorktreeAdd { dest, .. },
            } = msg
            {
                hub.resolve_pending(machine, id, Ok(json!({ "path": dest, "repos": [] })));
            }
        }
    });
    let out = tool(
        &s,
        "swarm.spawn",
        json!({ "workers": [{ "role": "api", "prompt": "Add the endpoint" }] }),
    )
    .await
    .unwrap();
    let api = thread_of(&out, "api");
    s.hub.detach_runner(s.machine);
    let mut lead = s.hub.db().thread(s.coordinator.id).await.unwrap().unwrap();
    lead.hidden_at = Some(now_ms());
    let row = lead.clone();
    s.hub
        .db()
        .modify_thread(lead.id, move |t| {
            *t = row;
            true
        })
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(2),
        s.hub.delete_thread(s.coordinator.id),
    )
    .await
    .expect("deleting waited on the offline machine")
    .unwrap();
    assert!(s.hub.db().thread(api).await.unwrap().is_none());
    assert!(s.hub.db().thread(s.coordinator.id).await.unwrap().is_none());
}

#[tokio::test]
async fn deleting_a_project_removes_its_swarm_worktrees_reminders_and_fresh_machines() {
    let mut s = setup().await;
    let hub = s.hub.clone();
    let machine = s.machine;
    let (seen_tx, mut seen) = mpsc::unbounded_channel::<HubMsg>();
    let mut rx = std::mem::replace(&mut s.rx, mpsc::unbounded_channel().1);
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let HubMsg::Request { id, body } = &msg {
                let reply = match body {
                    RunnerRequest::WorktreeAdd { dest, .. } => json!({ "path": dest, "repos": [] }),
                    RunnerRequest::WorktreeRemove { .. } => {
                        json!({ "removed": ["app"], "kept": [], "branches_deleted": [] })
                    }
                    _ => json!(null),
                };
                hub.resolve_pending(machine, *id, Ok(reply));
            }
            let _ = seen_tx.send(msg);
        }
    });
    let out = tool(
        &s,
        "swarm.spawn",
        json!({ "workers": [{ "role": "api", "prompt": "Add the endpoint" }] }),
    )
    .await
    .unwrap();
    let swarm = out["swarm"].as_str().unwrap().to_string();
    let api = thread_of(&out, "api");
    corra_hub::reminders::schedule(
        &s.hub,
        s.coordinator.id,
        now_ms() + 60 * 60 * 1000,
        "Check on the workers",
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
            project: Some(s.coordinator.project),
            size: "4x8".into(),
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
        ..s.coordinator.clone()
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
            project: s.coordinator.project,
        },
    )
    .await
    .unwrap();

    let mut removed_trees = vec![];
    while let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(300), seen.recv()).await {
        if let HubMsg::Request {
            body: RunnerRequest::WorktreeRemove { dest, .. },
            ..
        } = msg
        {
            removed_trees.push(dest);
        }
    }
    assert_eq!(
        removed_trees,
        [format!("~/.corra/worktrees/{swarm}/api")],
        "the worker's worktree was left behind"
    );
    assert!(
        corra_hub::reminders::all(&s.hub).await.unwrap().is_empty(),
        "the coordinator's reminder outlived its project"
    );
    assert!(
        !s.hub.is_ephemeral(fresh).await,
        "the fresh machine is still held"
    );
    assert_eq!(
        s.hub.db().machine(fresh).await.unwrap().unwrap().status,
        MachineStatus::Destroyed
    );
    for t in [api, solo.id, s.coordinator.id] {
        assert!(
            s.hub.db().thread(t).await.unwrap().is_none(),
            "{t} is still there"
        );
    }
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
        "swarm.spawn",
        json!({ "workers": [{ "role": "a", "prompt": "One", "workspace": "inherit" }] }),
    )
    .await
    .unwrap();
    let a = thread_of(&out, "a");
    s.hub.set_live_status(a, json!({ "working": 1 })).await;
    finish_turn(&s.hub, a, "t1", "A is done.", TurnOutcome::Completed).await;
    assert_eq!(
        next_for(&mut s.rx, s.coordinator.id, Duration::from_secs(30)).await,
        None,
        "woke while a subagent still ran"
    );
    s.hub.begin_shutdown();

    let (hub, mut rx) = reopen(s._dir.path(), s.machine).await;
    let woke = next_for(&mut rx, s.coordinator.id, Duration::from_secs(300))
        .await
        .expect("the held finish was lost in the restart");
    assert!(
        woke.starts_with(&format!(
            "[corra] Swarm worker \"a\" ({a}) finished its turn."
        )),
        "{woke}"
    );
    assert!(woke.contains("A is done."), "{woke}");
    let status = corra_hub::tools::call(
        &hub,
        s.machine,
        s.coordinator.id,
        "",
        "swarm.status",
        json!({}),
    )
    .await
    .unwrap();
    assert_eq!(status["workers"][0]["outcome"], "done");
    assert_eq!(
        next_for(&mut rx, s.coordinator.id, Duration::from_secs(300)).await,
        None,
        "woke twice"
    );
}

#[tokio::test(start_paused = true)]
async fn a_finish_held_across_a_restart_waits_for_subagents_the_runner_still_reports() {
    let s = setup().await;
    let out = tool(
        &s,
        "swarm.spawn",
        json!({ "workers": [{ "role": "a", "prompt": "One", "workspace": "inherit" }] }),
    )
    .await
    .unwrap();
    let a = thread_of(&out, "a");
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
        next_for(&mut rx, s.coordinator.id, Duration::from_secs(300)).await,
        None,
        "woke while the runner said a subagent still ran"
    );
    hub.set_live_status(a, json!({ "working": 0 })).await;
    let woke = next_for(&mut rx, s.coordinator.id, Duration::from_secs(60))
        .await
        .expect("never woke once the subagent finished");
    assert!(woke.contains("A is done."), "{woke}");
}

#[tokio::test]
async fn only_the_coordinator_tells_the_user_a_swarm_has_finished() {
    let s = setup().await;
    let mut apps = s.hub.subscribe();
    let out = tool(
        &s,
        "swarm.spawn",
        json!({ "workers": [{ "role": "a", "prompt": "One", "workspace": "inherit" }] }),
    )
    .await
    .unwrap();
    let a = thread_of(&out, "a");
    finish_turn(&s.hub, a, "t1", "A is done.", TurnOutcome::Completed).await;
    finish_turn(
        &s.hub,
        s.coordinator.id,
        "t1",
        "All done.",
        TurnOutcome::Completed,
    )
    .await;
    let mut done = vec![];
    while let Ok(m) = apps.try_recv() {
        if let corra_hub::hub::Outbound::Notice(corra_proto::app::HubToApp::Notify { notice }) = &*m
        {
            done.push(notice["thread"].as_str().unwrap_or_default().to_string());
        }
    }
    assert_eq!(done, [s.coordinator.id.to_string()]);
}
