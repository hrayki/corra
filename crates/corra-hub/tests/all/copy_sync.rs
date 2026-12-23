use std::collections::HashSet;
use std::time::Duration;

use corra_core::clock::Hlc;
use corra_hub::db::NewMachine;
use corra_hub::hub::Hub;
use corra_hub::hub::{HubRef, NewProject, ThreadChange, hash_token, new_token};
use corra_proto::runner::{CopiedEvent, CopyChange, CopyItem, HubMsg, RunnerMsg};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn serve() -> (tempfile::TempDir, HubRef, String) {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: format!("http://{addr}"),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, built.router).await {
            eprintln!("the test hub stopped: {e}");
        }
    });
    (dir, hub, format!("ws://{addr}"))
}

async fn machine(hub: &Hub, name: &str, provider: &str) -> (Machine, String) {
    let token = new_token("cm");
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: name.into(),
            provider: provider.into(),
            kind: None,
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
        })
        .await
        .unwrap();
    (m, token)
}

async fn project(hub: &Hub, name: &str) -> Project {
    hub.create_project(NewProject {
        name: name.into(),
        provider: Some(EXISTING_PROVIDER.into()),
        ..Default::default()
    })
    .await
    .unwrap()
}

fn thread_row(
    project: ProjectId,
    machine: Option<MachineId>,
    title: &str,
    settled_at: Option<i64>,
    hidden_at: Option<i64>,
) -> Thread {
    Thread {
        id: new_id(),
        project,
        title: title.into(),
        agent: AgentKind::Claude,
        machine,
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 1,
        updated_at: 1,
        pinned_at: None,
        settled_at,
        hidden_at,
        started_by: None,
        nested: false,
        worktree: None,
    }
}

async fn add_thread(
    hub: &Hub,
    project: ProjectId,
    machine: Option<MachineId>,
    title: &str,
) -> Thread {
    let t = thread_row(project, machine, title, None, None);
    hub.db().insert_thread(&t).await.unwrap();
    t
}

async fn send(ws: &mut Ws, msg: &RunnerMsg) {
    ws.send(Message::Text(serde_json::to_string(msg).unwrap().into()))
        .await
        .unwrap();
}

async fn recv(ws: &mut Ws) -> HubMsg {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("the hub went quiet")
            .expect("the hub hung up")
            .unwrap();
        if let Message::Text(t) = msg {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

async fn wait_for<T>(ws: &mut Ws, mut find: impl FnMut(&HubMsg) -> Option<T>) -> T {
    loop {
        let msg = recv(ws).await;
        if let Some(found) = find(&msg) {
            return found;
        }
    }
}

async fn connect(base_ws: &str, token: &str, copy: bool) -> Ws {
    let mut req = format!("{base_ws}/runner").into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let hello = RunnerMsg::Hello {
        protocol: PROTOCOL_VERSION,
        info: MachineInfo {
            runner_api: Some(RUNNER_API),
            ..Default::default()
        },
        threads: vec![],
        waiting: vec![],
        unsaved: vec![],
        fresh: false,
        copy,
        terms: vec![],
    };
    send(&mut ws, &hello).await;
    wait_for(&mut ws, |m| {
        if let HubMsg::Welcome { .. } = m {
            Some(())
        } else {
            None
        }
    })
    .await;
    ws
}

async fn pull(ws: &mut Ws, after: i64) -> (Vec<CopyItem>, i64, bool) {
    send(ws, &RunnerMsg::Pull { after }).await;
    wait_for(ws, |m| {
        if let HubMsg::Pulled { items, last, more } = m {
            Some((items.clone(), *last, *more))
        } else {
            None
        }
    })
    .await
}

async fn fetch(ws: &mut Ws, thread: ThreadId, after: i64) -> (i64, Vec<CopiedEvent>, i64, bool) {
    send(
        ws,
        &RunnerMsg::Fetch {
            thread,
            after,
            after_ts: None,
        },
    )
    .await;
    wait_for(ws, |m| {
        if let HubMsg::Fetched {
            start,
            events,
            last_seq,
            more,
            ..
        } = m
        {
            Some((*start, events.clone(), *last_seq, *more))
        } else {
            None
        }
    })
    .await
}

async fn change(ws: &mut Ws, id: &str, at: String, change: CopyChange) -> Option<String> {
    send(
        ws,
        &RunnerMsg::Change {
            id: id.into(),
            at,
            change,
        },
    )
    .await;
    wait_for(ws, |m| {
        if let HubMsg::ChangeDone { id: rid, error } = m
            && rid == id
        {
            Some(error.clone())
        } else {
            None
        }
    })
    .await
}

fn title_change(thread: ThreadId, title: &str) -> CopyChange {
    CopyChange::Update {
        thread,
        title: Some(title.into()),
        pinned: None,
        settled: None,
        hidden: None,
        settings: None,
    }
}

#[tokio::test]
async fn a_copy_runner_pulls_its_own_threads_open_cloud_threads_and_every_project_and_machine() {
    let (_dir, hub, base) = serve().await;
    let (laptop, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let (cloud, _) = machine(&hub, "cloud", "modal").await;
    let p1 = project(&hub, "one").await;
    let p2 = project(&hub, "two").await;
    let own_open = add_thread(&hub, p1.id, Some(laptop.id), "own open").await;
    let own_settled = thread_row(p1.id, Some(laptop.id), "own settled", Some(100), None);
    hub.db().insert_thread(&own_settled).await.unwrap();
    let cloud_open = add_thread(&hub, p2.id, Some(cloud.id), "cloud open").await;
    let cloud_settled = thread_row(p2.id, Some(cloud.id), "cloud settled", Some(100), None);
    hub.db().insert_thread(&cloud_settled).await.unwrap();
    let cloud_hidden = thread_row(p2.id, Some(cloud.id), "cloud hidden", None, Some(100));
    hub.db().insert_thread(&cloud_hidden).await.unwrap();
    let mut ws = connect(&base, &token, true).await;
    let (items, _last, more) = pull(&mut ws, 0).await;
    assert!(!more);

    let copied: HashSet<ThreadId> = items
        .iter()
        .filter_map(|item| {
            if let CopyItem::Thread { thread, .. } = item {
                Some(thread.id)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        copied,
        HashSet::from([own_open.id, own_settled.id, cloud_open.id])
    );
    assert!(!copied.contains(&cloud_settled.id));
    assert!(!copied.contains(&cloud_hidden.id));

    let projects: HashSet<ProjectId> = items
        .iter()
        .filter_map(|item| {
            if let CopyItem::Project { project, .. } = item {
                Some(project.id)
            } else {
                None
            }
        })
        .collect();
    let all_projects: HashSet<ProjectId> = hub
        .db()
        .projects()
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(projects, all_projects);

    let machines: HashSet<MachineId> = items
        .iter()
        .filter_map(|item| {
            if let CopyItem::Machine { machine, .. } = item {
                Some(machine.id)
            } else {
                None
            }
        })
        .collect();
    let all_machines: HashSet<MachineId> = hub
        .db()
        .machines()
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(machines, all_machines);
    assert!(machines.contains(&laptop.id) && machines.contains(&cloud.id));
}

#[tokio::test]
async fn a_rename_sends_changed_and_an_incremental_pull_returns_only_that_thread() {
    let (_dir, hub, base) = serve().await;
    let (laptop, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let p = project(&hub, "p").await;
    let t = add_thread(&hub, p.id, Some(laptop.id), "before").await;
    let mut ws = connect(&base, &token, true).await;
    wait_for(&mut ws, |m| {
        if let HubMsg::Changed { n } = m {
            Some(*n)
        } else {
            None
        }
    })
    .await;
    let (_, last, more) = pull(&mut ws, 0).await;
    assert!(!more);
    hub.change_thread(
        t.id,
        ThreadChange {
            title: Some("after".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let changed = wait_for(&mut ws, |m| {
        if let HubMsg::Changed { n } = m
            && *n > last
        {
            Some(*n)
        } else {
            None
        }
    })
    .await;
    let (items, pulled_last, more) = pull(&mut ws, last).await;
    assert!(!more);
    assert_eq!(pulled_last, changed);
    assert_eq!(items.len(), 1, "{items:?}");
    let CopyItem::Thread { n, thread, .. } = &items[0] else {
        panic!("expected a thread, got {:?}", items[0]);
    };
    assert_eq!(*n, changed);
    assert_eq!(thread.id, t.id);
    assert_eq!(thread.title, "after");
}

#[tokio::test]
async fn deleting_a_thread_gives_thread_gone_and_settling_a_cloud_thread_gives_thread_out() {
    let (_dir, hub, base) = serve().await;
    let (laptop, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let (cloud, _) = machine(&hub, "cloud", "modal").await;
    let p = project(&hub, "p").await;
    let own = add_thread(&hub, p.id, Some(laptop.id), "own").await;
    let other = add_thread(&hub, p.id, Some(cloud.id), "cloud").await;
    let mut ws = connect(&base, &token, true).await;
    let (_, base_n, _) = pull(&mut ws, 0).await;
    hub.change_thread(
        own.id,
        ThreadChange {
            hidden: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    hub.delete_thread(own.id).await.unwrap();
    let (items, last, _) = pull(&mut ws, base_n).await;
    assert!(
        items
            .iter()
            .any(|item| matches!(item, CopyItem::ThreadGone { thread, .. } if *thread == own.id))
    );
    assert!(last > base_n);
    hub.change_thread(
        other.id,
        ThreadChange {
            settled: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let (items, _, _) = pull(&mut ws, last).await;
    assert!(
        items
            .iter()
            .any(|item| matches!(item, CopyItem::ThreadOut { thread, .. } if *thread == other.id))
    );
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, CopyItem::Thread { thread, .. } if thread.id == other.id))
    );
}

#[tokio::test]
async fn fetching_an_own_thread_returns_runner_seq_on_copied_events() {
    let (_dir, hub, base) = serve().await;
    let (laptop, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let p = project(&hub, "p").await;
    let own = add_thread(&hub, p.id, Some(laptop.id), "own").await;
    let notice = |text: &str| Event::Notice {
        level: NoticeLevel::Info,
        text: text.into(),
    };
    hub.append(own.id, Some(1), 1, notice("one")).await.unwrap();
    hub.append(own.id, Some(2), 2, notice("two")).await.unwrap();
    hub.append(own.id, None, 3, notice("three")).await.unwrap();
    let mut ws = connect(&base, &token, true).await;
    let (start, events, last_seq, more) = fetch(&mut ws, own.id, 0).await;
    assert_eq!((start, last_seq, more), (1, 3, false));
    let seqs: Vec<i64> = events.iter().map(|e| e.seq).collect();
    let runner_seqs: Vec<Option<i64>> = events.iter().map(|e| e.runner_seq).collect();
    assert_eq!(seqs, [1, 2, 3]);
    assert_eq!(runner_seqs, [Some(1), Some(2), None]);
}

async fn append_turn(hub: &Hub, thread: ThreadId, turn: &str, ts: i64) {
    hub.append(
        thread,
        None,
        ts,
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
        ts + 1,
        Event::TurnCompleted {
            turn: turn.into(),
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn fetching_a_cloud_thread_with_five_turns_starts_at_the_third_last_turn() {
    let (_dir, hub, base) = serve().await;
    let (_, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let (cloud, _) = machine(&hub, "cloud", "modal").await;
    let p = project(&hub, "p").await;
    let thread = add_thread(&hub, p.id, Some(cloud.id), "cloud").await;
    let mut ws = connect(&base, &token, true).await;
    for i in 1..=5 {
        append_turn(&hub, thread.id, &format!("t{i}"), i * 10).await;
    }
    let (start, events, last_seq, more) = fetch(&mut ws, thread.id, 0).await;
    assert_eq!((start, last_seq, more), (5, 10, false));
    assert_eq!(events.first().unwrap().seq, 5);
    assert!(events.iter().all(|e| e.seq >= 5));
}

#[tokio::test]
async fn copy_updates_follow_field_clocks_and_clamp_future_times() {
    let (_dir, hub, base) = serve().await;
    let (laptop, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let p = project(&hub, "p").await;
    let t = add_thread(&hub, p.id, Some(laptop.id), "start").await;
    let mut ws = connect(&base, &token, true).await;
    hub.change_thread(
        t.id,
        ThreadChange {
            title: Some("app".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let old = Hlc {
        wall: now_ms() - 5_000,
        count: 0,
        node: "laptop".into(),
    }
    .to_string();
    assert_eq!(
        change(&mut ws, "old", old, title_change(t.id, "stale")).await,
        None
    );
    assert_eq!(hub.db().thread(t.id).await.unwrap().unwrap().title, "app");
    let newer = Hlc {
        wall: now_ms() + 1_000,
        count: 0,
        node: "laptop".into(),
    }
    .to_string();
    assert_eq!(
        change(&mut ws, "new", newer, title_change(t.id, "newer")).await,
        None
    );
    assert_eq!(hub.db().thread(t.id).await.unwrap().unwrap().title, "newer");
    let future = Hlc {
        wall: now_ms() + 600_000,
        count: 0,
        node: "laptop".into(),
    }
    .to_string();
    assert_eq!(
        change(&mut ws, "future", future, title_change(t.id, "future")).await,
        None
    );
    assert_eq!(
        hub.db().thread(t.id).await.unwrap().unwrap().title,
        "future"
    );
    hub.change_thread(
        t.id,
        ThreadChange {
            title: Some("app wins".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        hub.db().thread(t.id).await.unwrap().unwrap().title,
        "app wins"
    );
}

#[tokio::test]
async fn a_change_on_another_machines_thread_is_refused_and_changes_nothing() {
    let (_dir, hub, base) = serve().await;
    let (_, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let (other, _) = machine(&hub, "other", EXISTING_PROVIDER).await;
    let p = project(&hub, "p").await;
    let t = add_thread(&hub, p.id, Some(other.id), "theirs").await;
    let mut ws = connect(&base, &token, true).await;
    let at = Hlc {
        wall: now_ms(),
        count: 0,
        node: "laptop".into(),
    }
    .to_string();
    let error = change(&mut ws, "x", at, title_change(t.id, "hijack")).await;
    assert!(error.is_some());
    let unchanged = hub.db().thread(t.id).await.unwrap().unwrap();
    assert_eq!(unchanged.title, "theirs");
    assert_eq!(unchanged.machine, Some(other.id));
}

#[tokio::test]
async fn a_refused_delete_sends_the_thread_back_to_the_copy() {
    let (_dir, hub, base) = serve().await;
    let (laptop, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let p = project(&hub, "p").await;
    let t = add_thread(&hub, p.id, Some(laptop.id), "kept").await;
    let mut ws = connect(&base, &token, true).await;
    let (_, last, _) = pull(&mut ws, 0).await;
    let at = Hlc {
        wall: now_ms(),
        count: 0,
        node: "laptop".into(),
    }
    .to_string();
    let error = change(&mut ws, "d", at, CopyChange::Delete { thread: t.id }).await;
    assert!(error.is_some());
    assert!(hub.db().thread(t.id).await.unwrap().is_some());
    let (items, _, _) = pull(&mut ws, last).await;
    assert!(
        items
            .iter()
            .any(|i| matches!(i, CopyItem::Thread { thread, .. } if thread.id == t.id)),
        "{items:?}"
    );
}

#[tokio::test]
async fn acks_carry_the_hubs_seq_for_a_new_event_and_its_replay() {
    let (_dir, hub, base) = serve().await;
    let (laptop, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let p = project(&hub, "p").await;
    let t = add_thread(&hub, p.id, Some(laptop.id), "own").await;
    let mut ws = connect(&base, &token, false).await;
    let event = Event::Notice {
        level: NoticeLevel::Info,
        text: "once".into(),
    };
    let msg = RunnerMsg::Event {
        thread: t.id,
        seq: 1,
        ts: now_ms(),
        event,
    };
    send(&mut ws, &msg).await;
    let first = wait_for(&mut ws, |m| {
        if let HubMsg::Ack {
            thread,
            seq,
            hub_seq,
        } = m
            && *thread == t.id
            && *seq == 1
        {
            Some(*hub_seq)
        } else {
            None
        }
    })
    .await;
    assert_eq!(first, Some(1));
    send(&mut ws, &msg).await;
    let replay = wait_for(&mut ws, |m| {
        if let HubMsg::Ack {
            thread,
            seq,
            hub_seq,
        } = m
            && *thread == t.id
            && *seq == 1
        {
            Some(*hub_seq)
        } else {
            None
        }
    })
    .await;
    assert_eq!(replay, Some(1));
    assert_eq!(hub.db().events_after(t.id, 0, 10).await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_runner_without_copy_gets_no_changed_and_pulls_nothing() {
    let (_dir, hub, base) = serve().await;
    let (laptop, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let p = project(&hub, "p").await;
    let t = add_thread(&hub, p.id, Some(laptop.id), "own").await;
    let mut ws = connect(&base, &token, false).await;
    let (_, copying) = machine(&hub, "desk", EXISTING_PROVIDER).await;
    let mut copying = connect(&base, &copying, true).await;
    send(&mut ws, &RunnerMsg::Pull { after: 7 }).await;
    let pulled = loop {
        let msg = recv(&mut ws).await;
        if let HubMsg::Changed { .. } = msg {
            panic!("a non-copy runner got Changed: {msg:?}");
        }
        if let HubMsg::Pulled { items, last, more } = msg {
            break (items, last, more);
        }
    };
    assert_eq!(pulled, (vec![], 7, false));
    hub.change_thread(
        t.id,
        ThreadChange {
            title: Some("changed".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    wait_for(&mut copying, |m| {
        matches!(m, HubMsg::Changed { .. }).then_some(())
    })
    .await;
    assert_eq!(crate::heard_once_quiet(&mut ws).await, Vec::<String>::new());
}

#[tokio::test]
async fn forged_session_ids_are_refused_by_local_sync_and_session_events() {
    let (_dir, hub, _base) = serve().await;
    let (laptop, _token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let p = project(&hub, "p").await;
    let now = now_ms();
    let forged = corra_hub::hub::LocalThreadSync {
        thread: new_id(),
        project: None,
        title: "Forged".into(),
        agent: AgentKind::Claude,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        session_id: Some("../../../../etc/passwd".into()),
        created_at: now,
        updated_at: now,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
    };
    assert!(hub.sync_local_thread(laptop.id, forged).await.is_err());
    let t = add_thread(&hub, p.id, Some(laptop.id), "session").await;
    let session = |id: &str| Event::Session {
        session_id: id.into(),
        model: None,
        cwd: "~".into(),
        tools: vec![],
        slash_commands: vec![],
        permission_mode: None,
        models: vec![],
        efforts: vec![],
        modes: vec![],
        harness: None,
        version: None,
    };
    hub.append(t.id, None, now, session("../../secret"))
        .await
        .unwrap();
    assert_eq!(
        hub.db().thread(t.id).await.unwrap().unwrap().session_id,
        None
    );
    hub.append(t.id, None, now + 1, session("safe-session"))
        .await
        .unwrap();
    assert_eq!(
        hub.db()
            .thread(t.id)
            .await
            .unwrap()
            .unwrap()
            .session_id
            .as_deref(),
        Some("safe-session")
    );
}

#[tokio::test]
async fn a_stale_copy_does_not_unsettle_an_auto_settled_thread() {
    let (_dir, hub, base) = serve().await;
    let (laptop, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let p = project(&hub, "p").await;
    let t = add_thread(&hub, p.id, Some(laptop.id), "stay").await;
    let mut ws = connect(&base, &token, true).await;
    let stale_at = Hlc {
        wall: now_ms() - 5_000,
        count: 0,
        node: "laptop".into(),
    }
    .to_string();
    hub.db()
        .modify_thread(t.id, |row| {
            row.updated_at = now_ms() - 5 * 86_400_000;
            true
        })
        .await
        .unwrap();
    assert!(hub.auto_settle(now_ms()).await.unwrap() >= 1);
    assert!(
        hub.db()
            .thread(t.id)
            .await
            .unwrap()
            .unwrap()
            .settled_at
            .is_some()
    );
    assert_eq!(
        change(
            &mut ws,
            "unsettle",
            stale_at,
            CopyChange::Update {
                thread: t.id,
                title: None,
                pinned: None,
                settled: Some(false),
                hidden: None,
                settings: None,
            },
        )
        .await,
        None
    );
    assert!(
        hub.db()
            .thread(t.id)
            .await
            .unwrap()
            .unwrap()
            .settled_at
            .is_some(),
        "a stale copy unsettled a thread the hub auto-settled"
    );
}

#[tokio::test]
async fn a_stale_copy_does_not_replace_a_turn_title() {
    let (_dir, hub, base) = serve().await;
    let (laptop, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let p = project(&hub, "p").await;
    let named = add_thread(&hub, p.id, Some(laptop.id), "hello").await;
    let mut ws = connect(&base, &token, true).await;
    let stale_at = Hlc {
        wall: now_ms() - 5_000,
        count: 0,
        node: "laptop".into(),
    }
    .to_string();
    hub.append(
        named.id,
        None,
        now_ms(),
        Event::TurnStarted {
            turn: "t1".into(),
            input: vec![InputPart::Text {
                text: "hello".into(),
            }],
            settings: AgentSettings::default(),
            cause: None,
        },
    )
    .await
    .unwrap();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    corra_hub::calls::from_runner(
        &hub,
        laptop.id,
        &tx,
        RunnerMsg::Titled {
            thread: named.id,
            title: "new hub title".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        hub.db().thread(named.id).await.unwrap().unwrap().title,
        "new hub title"
    );
    assert_eq!(
        change(&mut ws, "title", stale_at, title_change(named.id, "stale")).await,
        None
    );
    assert_eq!(
        hub.db().thread(named.id).await.unwrap().unwrap().title,
        "new hub title"
    );
}

#[tokio::test]
async fn a_stale_copy_does_not_replace_settings_changed_by_a_turn() {
    let (_dir, hub, base) = serve().await;
    let (laptop, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let p = project(&hub, "p").await;
    let t = add_thread(&hub, p.id, Some(laptop.id), "stay").await;
    let mut ws = connect(&base, &token, true).await;
    let stale_at = Hlc {
        wall: now_ms() - 5_000,
        count: 0,
        node: "laptop".into(),
    }
    .to_string();
    let settings = AgentSettings {
        model: Some("opus".into()),
        ..Default::default()
    };
    hub.append(t.id, None, now_ms(), Event::SettingsChanged { settings })
        .await
        .unwrap();
    assert_eq!(
        change(
            &mut ws,
            "settings",
            stale_at,
            CopyChange::Update {
                thread: t.id,
                title: None,
                pinned: None,
                settled: None,
                hidden: None,
                settings: Some(AgentSettings {
                    model: Some("stale".into()),
                    ..Default::default()
                }),
            },
        )
        .await,
        None
    );
    assert_eq!(
        hub.db()
            .thread(t.id)
            .await
            .unwrap()
            .unwrap()
            .settings
            .model
            .as_deref(),
        Some("opus")
    );
}

#[tokio::test]
async fn a_copy_runner_hears_the_shared_agent_settings_and_each_change_to_them() {
    let (_dir, hub, base) = serve().await;
    let (_, token) = machine(&hub, "laptop", EXISTING_PROVIDER).await;
    let rules = |m: &HubMsg| {
        if let HubMsg::Shared { shared } = m {
            Some(shared.rules.clone())
        } else {
            None
        }
    };
    let mut ws = connect(&base, &token, true).await;
    assert_eq!(wait_for(&mut ws, rules).await, "");
    hub.change_setting(corra_proto::app::SettingChange::AgentRules(
        "Keep it short.".into(),
    ))
    .await
    .unwrap();
    assert_eq!(wait_for(&mut ws, rules).await, "Keep it short.");
}
