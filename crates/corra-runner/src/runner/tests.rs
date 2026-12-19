use std::collections::HashMap;
use std::time::Duration;

use corra_proto::app::HubToApp;
use tokio::sync::mpsc;

use super::log::EventLog;
use super::upgrade::{AgentWatch, Upgrade};
use super::*;
use crate::agents::SessionCmd;

#[test]
fn a_session_with_background_work_never_counts_as_settled() {
    let long_ago = std::time::Instant::now() - Duration::from_secs(3600);
    let wait = Duration::from_secs(120);
    assert!(settled((0, 0), Some(long_ago), wait));
    assert!(
        !settled((0, 1), Some(long_ago), wait),
        "a background command"
    );
    assert!(!settled((1, 0), Some(long_ago), wait), "a background agent");
    assert!(!settled((0, 0), Some(std::time::Instant::now()), wait));
    assert!(!settled((0, 0), None, wait));
}

fn test_runner(dir: &std::path::Path) -> Runner {
    runner_with(EventLog::open(Some(dir), true).unwrap())
}

fn runner_with(log: EventLog) -> Runner {
    let (agent_tx, _) = mpsc::unbounded_channel();
    let (hub_tx, _) = mpsc::unbounded_channel();
    let (bg_tx, _) = mpsc::unbounded_channel();
    let (phone_tx, _) = mpsc::unbounded_channel();
    let tunnels = crate::tunnel::Tunnels::new(phone_tx.clone());
    let phone = crate::phone::Phone::new(phone_tx, tunnels.clone());
    let (link_tx, _) = mpsc::unbounded_channel();
    Runner {
        sessions: HashMap::new(),
        ended_while_offline: ended_before_start(&log),
        stop_waiters: HashMap::new(),
        agent_tx,
        hub_tx,
        calls: calls::Calls::default(),
        tokens: crate::agent_token::Pending::default(),
        sync: None,
        hub_url: String::new(),
        hub_token: String::new(),
        git_token: None,
        git_proxy: None,
        git_cred: Default::default(),
        agents: AgentWatch::new(false),
        terms: term::Terms::default(),
        phone,
        tunnels,
        bg_tx,
        parked: HashMap::new(),
        upgrade: Upgrade::new(false),
        took: Default::default(),
        hub_up: false,
        log,
        copy: None,
        local_terms: HashMap::new(),
        linked: HashMap::new(),
        link_tx,
        unsaved: Default::default(),
        hub_counts_saves: Default::default(),
        fresh: true,
        outgoing: outgoing::Outgoing::new(None, mpsc::unbounded_channel().0),
    }
}

fn closing_session(thread: ThreadId, cmds: mpsc::UnboundedSender<SessionCmd>) -> Session {
    let spec = StartSpec {
        thread,
        agent: AgentKind::Claude,
        cwd: "~".into(),
        extra_dirs: vec![],
        resume_session: None,
        settings: AgentSettings::default(),
        next_seq: 1,
        tools: vec![],
        repos: vec![],
        agent_env: vec![],
        fork_of: None,
        resume_at: None,
        context: None,
        shared: None,
        rules: String::new(),
        github_sign_in: false,
        images: Default::default(),
        project: None,
    };
    Session {
        cmds,
        status: ThreadStatus::Idle,
        next_seq: 1,
        agent: AgentKind::Claude,
        cwd: PathBuf::from("/"),
        session_id: Some("s1".into()),
        baseline: Default::default(),
        spec,
        idle_since: None,
        background: (0, 0),
        parking: true,
        stopping: false,
        interrupting: false,
        held: vec![],
        restart: None,
    }
}

#[tokio::test]
async fn a_desktop_message_for_a_session_being_parked_waits_for_its_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, mut sent) = mpsc::unbounded_channel();
    r.sessions.insert(thread, closing_session(thread, cmds));
    r.upgrade.switch_at = Some(tokio::time::Instant::now() + Duration::from_secs(2));
    let (client_tx, mut replies) = mpsc::unbounded_channel();
    let client = super::desktop::Client {
        id: 7,
        tx: client_tx,
    };
    r.local_send(
        &client,
        thread,
        vec![InputPart::Text {
            text: "hello".into(),
        }],
        None,
        None,
    );
    assert!(
        sent.try_recv().is_err(),
        "the message went to a session that is shutting down"
    );
    assert_eq!(
        r.sessions[&thread].held.len(),
        1,
        "the message wasn't kept for the restart"
    );
    assert!(
        !r.upgrade.switching(),
        "a runner update would still drop the kept message"
    );
    let reply: HubToApp = serde_json::from_str(&replies.try_recv().unwrap()).unwrap();
    assert!(matches!(
        reply,
        HubToApp::Reply {
            id: 7,
            err: None,
            ..
        }
    ));
}

#[tokio::test]
async fn an_event_the_hub_never_acked_outlives_a_restart_and_goes_once_it_is_acked() {
    let dir = tempfile::tempdir().unwrap();
    let thread = new_id();
    {
        let mut r = runner_with(EventLog::open(Some(dir.path()), false).unwrap());
        let (cmds, _sent) = mpsc::unbounded_channel();
        r.sessions.insert(thread, closing_session(thread, cmds));
        for text in ["first", "second"] {
            let event = Event::Notice {
                level: NoticeLevel::Info,
                text: text.into(),
            };
            r.on_agent(thread, crate::agents::AgentOut::Event(event), None);
        }
        r.log.acked(thread, 1);
    }
    let r = runner_with(EventLog::open(Some(dir.path()), false).unwrap());
    let unsent: Vec<(ThreadId, i64)> = r.log.unsent().iter().map(|(t, s, _, _)| (*t, *s)).collect();
    assert_eq!(unsent, [(thread, 2)]);
    assert!(
        r.hello_threads()
            .iter()
            .any(|t| t.thread == thread && t.last_seq == 2),
        "the hub must hear the restarted runner still has this thread's events"
    );
    r.log.acked(thread, 2);
    assert!(r.log.unsent().is_empty());
    let c = rusqlite::Connection::open(dir.path().join("events.db")).unwrap();
    let rows: i64 = c
        .query_row("SELECT COUNT(*) FROM event_queue", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn a_thread_a_restart_cut_off_ends_once_its_events_reach_the_hub() {
    let dir = tempfile::tempdir().unwrap();
    let thread = new_id();
    {
        let mut r = runner_with(EventLog::open(Some(dir.path()), false).unwrap());
        let (cmds, _sent) = mpsc::unbounded_channel();
        r.sessions.insert(thread, closing_session(thread, cmds));
        let event = Event::Notice {
            level: NoticeLevel::Info,
            text: "mid-turn".into(),
        };
        r.on_agent(thread, crate::agents::AgentOut::Event(event), None);
    }
    let mut r = runner_with(EventLog::open(Some(dir.path()), false).unwrap());
    let (tx, mut out) = mpsc::unbounded_channel();
    let welcome = corra_proto::runner::HubMsg::Welcome {
        machine: new_id(),
        acks: vec![(thread, 0)],
        runner: None,
        git_token: None,
        managed: false,
        api: None,
        github: None,
    };
    r.on_welcome(welcome, &OutTx(tx));
    let sent: Vec<RunnerMsg> = std::iter::from_fn(|| out.try_recv().ok().map(|(m, _)| m)).collect();
    let event = sent
        .iter()
        .position(|m| matches!(m, RunnerMsg::Event { thread: t, seq: 1, .. } if *t == thread));
    let ended = sent.iter().position(
        |m| matches!(m, RunnerMsg::ThreadEnded { thread: t, error: None } if *t == thread),
    );
    assert!(
        event.is_some(),
        "the event from before the restart goes again"
    );
    assert!(
        ended > event,
        "the hub must hear the thread ended, after its events, or it stays running"
    );
}

#[tokio::test]
async fn the_desktop_keeps_events_the_hub_acked() {
    let dir = tempfile::tempdir().unwrap();
    let r = test_runner(dir.path());
    let thread = new_id();
    let event = Event::Notice {
        level: NoticeLevel::Info,
        text: "kept".into(),
    };
    r.log.append(thread, 1, now_ms(), &event);
    r.log.acked(thread, 1);
    assert!(r.log.unsent().is_empty());
    let copy = crate::copy::Copy::open(&dir.path().join("copy.db")).unwrap();
    let conn = rusqlite::Connection::open(dir.path().join("copy.db")).unwrap();
    let queued: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM event_queue WHERE thread = ?1",
            [thread.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(queued, 1);
    assert!(copy.events_after(thread, 0).unwrap().is_empty());
}

#[test]
fn a_session_started_while_the_hub_lacks_some_events_numbers_its_own_after_them() {
    let dir = tempfile::tempdir().unwrap();
    let log = EventLog::open(Some(dir.path()), false).unwrap();
    let thread = new_id();
    assert_eq!(log.next_seq(thread, 3), 3);
    let event = Event::Notice {
        level: NoticeLevel::Info,
        text: "from before the restart".into(),
    };
    log.append(thread, 5, now_ms(), &event);
    assert_eq!(
        log.next_seq(thread, 3),
        6,
        "the hub drops an event whose number it has already seen"
    );
    log.acked(thread, 5);
    assert_eq!(log.next_seq(thread, 6), 6);
}

fn huge_tool_output() -> Event {
    Event::ItemCompleted {
        turn: "t1".into(),
        item: Item {
            id: "tool".into(),
            parent: None,
            body: ItemBody::ToolCall {
                name: "Bash".into(),
                input: serde_json::json!({ "command": "cat big.log" }),
                output: Some(ToolOutput {
                    text: "x".repeat(corra_proto::runner::MAX_MESSAGE + 1),
                    is_error: false,
                    images: vec![],
                    deferred: None,
                }),
                status: ToolStatus::Completed,
                subagent: None,
            },
        },
    }
}

#[tokio::test]
async fn an_event_over_the_hubs_limit_goes_without_its_largest_part_and_the_next_one_follows() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, _sent) = mpsc::unbounded_channel();
    r.sessions.insert(thread, closing_session(thread, cmds));
    let (tx, mut out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    r.on_agent(thread, AgentOut::Event(huge_tool_output()), Some(&tx));
    let after = Event::Notice {
        level: NoticeLevel::Info,
        text: "after".into(),
    };
    r.on_agent(thread, AgentOut::Event(after), Some(&tx));
    let sent: Vec<String> = std::iter::from_fn(|| out.try_recv().ok())
        .filter(|(m, _)| matches!(m, RunnerMsg::Event { .. }))
        .filter_map(|(m, _)| fit::fitting(m))
        .collect();
    assert_eq!(sent.len(), 2, "both events go to the hub");
    assert!(
        sent.iter()
            .all(|t| t.len() <= corra_proto::runner::MAX_MESSAGE)
    );
    assert!(sent[0].contains("Corra left out") && sent[0].contains("cat big.log"));
    assert!(sent[1].contains("after"));
    let kept = serde_json::to_vec(&r.log.unsent()[0].3).unwrap();
    assert!(
        kept.len() <= corra_proto::runner::MAX_MESSAGE,
        "a replay after a reconnect would carry the oversized event again"
    );
}

#[test]
fn an_oversized_event_left_by_an_older_runner_goes_fitted_and_an_oversized_answer_turns_into_an_error()
 {
    let thread = new_id();
    let event = fit::fitting(RunnerMsg::Event {
        thread,
        seq: 4,
        ts: 1,
        event: huge_tool_output(),
    })
    .unwrap();
    assert!(event.len() <= corra_proto::runner::MAX_MESSAGE);
    assert!(matches!(
        serde_json::from_str(&event).unwrap(),
        RunnerMsg::Event { seq: 4, .. }
    ));
    let answer = fit::fitting(RunnerMsg::Reply {
        id: 3,
        ok: Some(serde_json::Value::String(
            "y".repeat(corra_proto::runner::MAX_MESSAGE),
        )),
        err: None,
    })
    .unwrap();
    assert!(matches!(
        serde_json::from_str(&answer).unwrap(),
        RunnerMsg::Reply {
            id: 3,
            ok: None,
            err: Some(_)
        }
    ));
}

fn naming(sha256: &str) -> Event {
    Event::ItemCompleted {
        turn: "t1".into(),
        item: Item {
            id: "t1:input".into(),
            parent: None,
            body: ItemBody::UserMessage {
                content: vec![InputPart::StoredImage(corra_proto::images::ImageRef {
                    media_type: "image/png".into(),
                    sha256: sha256.into(),
                    size: 10,
                    name: None,
                    width: None,
                    height: None,
                    path: None,
                    thumb: None,
                })],
            },
        },
    }
}

#[tokio::test]
async fn an_event_naming_an_image_waits_for_it_to_reach_the_hub_and_later_ones_wait_behind_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let (done_tx, mut done) = mpsc::unbounded_channel();
    r.outgoing = outgoing::Outgoing::new(None, done_tx);
    let thread = new_id();
    let (cmds, _sent) = mpsc::unbounded_channel();
    r.sessions.insert(thread, closing_session(thread, cmds));
    let (tx, mut out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    let sha = "a".repeat(64);
    r.on_agent(thread, AgentOut::Event(naming(&sha)), Some(&tx));
    let after = Event::Notice {
        level: NoticeLevel::Info,
        text: "after".into(),
    };
    r.on_agent(thread, AgentOut::Event(after), Some(&tx));
    let events = |out: &mut mpsc::UnboundedReceiver<term::OutItem>| -> Vec<i64> {
        std::iter::from_fn(|| out.try_recv().ok())
            .filter_map(|(m, _)| {
                if let RunnerMsg::Event { seq, .. } = m {
                    Some(seq)
                } else {
                    None
                }
            })
            .collect()
    };
    assert_eq!(
        events(&mut out),
        Vec::<i64>::new(),
        "an event went before its image"
    );
    let (t, sent) = done.try_recv().unwrap();
    r.on_sent(t, sent, Some(&tx));
    assert_eq!(events(&mut out), [1, 2], "the events went out of order");
    r.on_agent(thread, AgentOut::Event(naming(&sha)), Some(&tx));
    assert_eq!(
        events(&mut out),
        [3],
        "an image the hub has held its event back"
    );
}

fn tools_named(names: &[&str]) -> Vec<ToolDef> {
    names
        .iter()
        .map(|n| ToolDef {
            action: (*n).into(),
            description: String::new(),
            input_schema: serde_json::json!({ "type": "object" }),
        })
        .collect()
}

#[test]
fn an_idle_thread_restarts_with_the_hubs_new_tools_and_a_running_turn_keeps_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, mut sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.parking = false;
    s.spec.tools = tools_named(&["github.pr.list"]);
    let mut next = s.spec.clone();
    next.tools = tools_named(&["github.list"]);
    r.sessions.insert(thread, s);
    let say = |text: &str| vec![InputPart::Text { text: text.into() }];
    let send = |spec: &StartSpec, text: &str| commands::Send {
        thread,
        spec: Some(spec.clone()),
        input: say(text),
        settings: None,
        delivery: None,
    };

    r.sessions.get_mut(&thread).unwrap().status = ThreadStatus::Running;
    assert!(r.send(send(&next, "mid-turn"), None));
    assert!(matches!(sent.try_recv(), Ok(SessionCmd::Send { .. })));
    assert!(r.sessions[&thread].restart.is_none());

    r.sessions.get_mut(&thread).unwrap().status = ThreadStatus::Idle;
    assert!(r.send(send(&next, "next turn"), None));
    assert!(matches!(sent.try_recv(), Ok(SessionCmd::Stop)));
    let s = &r.sessions[&thread];
    assert_eq!(
        s.restart.as_ref().map(|n| n.tools.clone()),
        Some(tools_named(&["github.list"]))
    );
    assert_eq!(s.held.len(), 1);
}

fn local_thread(id: ThreadId) -> Thread {
    Thread {
        id,
        project: new_id(),
        title: "Local".into(),
        agent: AgentKind::Claude,
        machine: Some(new_id()),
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
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    }
}

#[tokio::test]
async fn a_replayed_local_thread_carries_its_own_state_session_id() {
    let dir = tempfile::tempdir().unwrap();
    let thread = new_id();
    {
        let copy = crate::copy::Copy::open(&dir.path().join("copy.db")).unwrap();
        copy.seed_thread(&local_thread(thread)).unwrap();
    }
    let mut r = test_runner(dir.path());
    r.log.session(thread, "own-session");
    let (tx, mut out) = mpsc::unbounded_channel();
    let welcome = corra_proto::runner::HubMsg::Welcome {
        machine: new_id(),
        acks: vec![],
        runner: None,
        git_token: None,
        managed: false,
        api: None,
        github: None,
    };
    r.on_welcome(welcome, &OutTx(tx));
    let sent: Vec<RunnerMsg> = std::iter::from_fn(|| out.try_recv().ok().map(|(m, _)| m)).collect();
    let session = sent.iter().find_map(|m| {
        if let RunnerMsg::SyncLocalThread {
            thread: t,
            session_id,
            ..
        } = m
            && *t == thread
        {
            Some(session_id.clone())
        } else {
            None
        }
    });
    assert_eq!(session, Some(Some("own-session".into())));
}

#[test]
fn a_seeded_thread_without_events_is_still_pending() {
    let dir = tempfile::tempdir().unwrap();
    let thread = new_id();
    {
        let copy = crate::copy::Copy::open(&dir.path().join("copy.db")).unwrap();
        copy.seed_thread(&local_thread(thread)).unwrap();
    }
    let r = test_runner(dir.path());
    assert!(
        r.hello_threads().iter().any(|t| t.thread == thread),
        "a seeded thread with no events must be listed in Hello"
    );
    assert!(
        r.ended_while_offline.contains_key(&thread),
        "a seeded thread with no events must be settled after reconnect"
    );
}

#[test]
fn newest_runner_seq_reads_the_whole_thread() {
    let dir = tempfile::tempdir().unwrap();
    let thread = new_id();
    {
        let copy = crate::copy::Copy::open(&dir.path().join("copy.db")).unwrap();
        copy.seed_thread(&local_thread(thread)).unwrap();
    }
    let conn = rusqlite::Connection::open(dir.path().join("copy.db")).unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    for seq in 1..=201 {
        let runner_seq = (seq == 1).then_some(50);
        tx.execute(
            "INSERT INTO events(thread, seq, ts, kind, data, runner_seq) VALUES (?1, ?2, ?3, 'notice', ?4, ?5)",
            rusqlite::params![
                thread.to_string(),
                seq,
                seq,
                serde_json::to_string(&Event::Notice {
                    level: NoticeLevel::Info,
                    text: format!("e{seq}"),
                })
                .unwrap(),
                runner_seq
            ],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    let r = test_runner(dir.path());
    assert_eq!(
        r.log.copy().unwrap().newest_runner_seq(thread).unwrap(),
        Some(50)
    );
    assert_eq!(r.log.next_seq(thread, 1), 51);
}

#[test]
fn a_gapped_ack_stays_visible_to_the_client_until_the_copy_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let thread = new_id();
    {
        let copy = crate::copy::Copy::open(&dir.path().join("copy.db")).unwrap();
        copy.seed_thread(&local_thread(thread)).unwrap();
    }
    let conn = rusqlite::Connection::open(dir.path().join("copy.db")).unwrap();
    conn.execute(
        "INSERT INTO events(thread, seq, ts, kind, data, runner_seq) VALUES (?1, 1, 1, 'notice', ?2, 1)",
        rusqlite::params![
            thread.to_string(),
            serde_json::to_string(&Event::Notice {
                level: NoticeLevel::Info,
                text: "already in copy".into(),
            })
            .unwrap()
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO event_queue(thread, seq, ts, event, acked) VALUES (?1, 2, 2, ?2, 0)",
        rusqlite::params![
            thread.to_string(),
            serde_json::to_string(&Event::Notice {
                level: NoticeLevel::Info,
                text: "gapped".into(),
            })
            .unwrap()
        ],
    )
    .unwrap();
    drop(conn);
    let mut r = test_runner(dir.path());
    let copy = r.log.copy().unwrap().clone();
    r.copy = Some(crate::copy::Sync::with_copy(copy));
    r.copy
        .as_ref()
        .unwrap()
        .place_ack(thread, 2, Some(3))
        .unwrap();
    assert_eq!(r.copy.as_ref().unwrap().events(thread).unwrap().len(), 1);
    let unacked = r.unacked(thread).unwrap();
    assert_eq!(unacked.local_seqs, vec![2]);
    assert_eq!(unacked.events.len(), 1);
    assert_eq!(unacked.events[0].seq, 2);
    assert_eq!(
        unacked.events[0].event,
        Event::Notice {
            level: NoticeLevel::Info,
            text: "gapped".into(),
        }
    );
}

fn say(text: &str) -> Vec<InputPart> {
    vec![InputPart::Text { text: text.into() }]
}

#[tokio::test]
async fn a_message_sent_after_a_stop_waits_for_the_stopped_turn_for_every_harness() {
    use corra_proto::runner::{HubMsg, RunnerMsg};
    for agent in AgentKind::ALL {
        let dir = tempfile::tempdir().unwrap();
        let mut r = test_runner(dir.path());
        let thread = new_id();
        let (cmds, mut sent) = mpsc::unbounded_channel();
        let mut s = closing_session(thread, cmds);
        s.agent = agent;
        s.status = ThreadStatus::Running;
        s.parking = false;
        r.sessions.insert(thread, s);
        let (tx, mut out) = mpsc::unbounded_channel();
        let tx = OutTx(tx);

        r.on_hub(HubMsg::Interrupt { thread }, &tx);
        assert!(
            matches!(sent.try_recv(), Ok(SessionCmd::Interrupt)),
            "{agent:?} wasn't interrupted"
        );
        let send = |text: &str, delivery: &str| commands::Send {
            thread,
            spec: None,
            input: say(text),
            settings: None,
            delivery: Some(delivery.into()),
        };
        assert!(r.send(send("first", "d1"), Some(&tx)));
        assert!(r.send(send("second", "d2"), Some(&tx)));
        assert!(
            sent.try_recv().is_err(),
            "a message went into the stopping {agent:?} turn"
        );
        assert_eq!(r.sessions[&thread].held.len(), 2);

        r.on_agent(thread, AgentOut::Status(ThreadStatus::Idle), Some(&tx));
        assert!(
            matches!(sent.try_recv(), Ok(SessionCmd::Send { input, .. }) if input == say("first")),
            "{agent:?} didn't start the first kept message after the stop"
        );
        assert_eq!(r.sessions[&thread].held.len(), 1);
        r.on_agent(thread, AgentOut::Status(ThreadStatus::Idle), Some(&tx));
        assert!(
            matches!(sent.try_recv(), Ok(SessionCmd::Send { input, .. }) if input == say("second")),
            "{agent:?} didn't start the second kept message"
        );
        assert!(r.sessions[&thread].held.is_empty());
        let took: Vec<String> = std::iter::from_fn(|| out.try_recv().ok())
            .filter_map(|(m, _)| {
                if let RunnerMsg::Took { delivery } = m {
                    Some(delivery)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            took,
            ["d1", "d2"],
            "{agent:?} acknowledged a held message too soon"
        );
    }
}

#[tokio::test]
async fn a_message_sent_while_a_session_starts_waits_for_its_first_turn_for_every_harness() {
    use corra_proto::runner::RunnerMsg;
    for agent in AgentKind::ALL {
        let dir = tempfile::tempdir().unwrap();
        let mut r = test_runner(dir.path());
        let thread = new_id();
        let (cmds, mut sent) = mpsc::unbounded_channel();
        let mut s = closing_session(thread, cmds);
        s.agent = agent;
        s.status = ThreadStatus::Starting;
        s.parking = false;
        r.sessions.insert(thread, s);
        let (tx, mut out) = mpsc::unbounded_channel();
        let tx = OutTx(tx);

        assert!(r.send(
            commands::Send {
                thread,
                spec: None,
                input: say("sent while starting"),
                settings: None,
                delivery: Some("d1".into()),
            },
            Some(&tx)
        ));
        assert!(
            sent.try_recv().is_err(),
            "a message went into the starting {agent:?} session"
        );
        r.on_agent(thread, AgentOut::Status(ThreadStatus::Running), Some(&tx));
        assert!(sent.try_recv().is_err());
        r.on_agent(thread, AgentOut::Status(ThreadStatus::Idle), Some(&tx));
        assert!(
            matches!(sent.try_recv(), Ok(SessionCmd::Send { input, .. }) if input == say("sent while starting")),
            "{agent:?} didn't start the message kept for its next turn"
        );
        assert!(
            std::iter::from_fn(|| out.try_recv().ok()).any(|(m, _)| matches!(
                m,
                RunnerMsg::Took { delivery } if delivery == "d1"
            ))
        );
    }
}
