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

#[test]
fn a_machine_that_was_frozen_is_told_from_one_that_was_only_slow() {
    let wall = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
    let steady = std::time::Instant::now();
    let after = |wall_ms: u64, steady_ms: u64| hub::Clocks {
        wall: wall + Duration::from_millis(wall_ms),
        steady: steady + Duration::from_millis(steady_ms),
    };
    let mut clocks = after(0, 0);
    assert!(!clocks.frozen_until(after(1_000, 1_000)));
    assert!(
        !clocks.frozen_until(after(31_000, 31_000)),
        "a busy machine that took 30 seconds to look"
    );
    assert!(
        clocks.frozen_until(after(600_000, 31_500)),
        "ten minutes asleep"
    );
    assert!(!clocks.frozen_until(after(601_000, 32_500)), "only once");
    assert!(
        !clocks.frozen_until(after(500_000, 33_500)),
        "a clock set back"
    );
}

fn test_runner(dir: &std::path::Path) -> Runner {
    runner_with(EventLog::open(Some(dir), true, None).unwrap())
}

fn runner_with(log: EventLog) -> Runner {
    crate::testing::no_home();
    let (agent_tx, _) = mpsc::unbounded_channel();
    let (hub_tx, _) = mpsc::unbounded_channel();
    let (bg_tx, _) = mpsc::unbounded_channel();
    let (phone_tx, _) = mpsc::unbounded_channel();
    let tunnels = crate::tunnel::Tunnels::new(phone_tx.clone());
    let phone = crate::phone::Phone::new(phone_tx, tunnels.clone(), crate::phone::SCREEN_POLL);
    let (link_tx, _) = mpsc::unbounded_channel();
    Runner {
        sessions: HashMap::new(),
        ended_while_offline: ended_before_start(&log),
        stop_waiters: HashMap::new(),
        agent_tx,
        hub_tx,
        calls: calls::Calls::default(),
        tokens: crate::agent_token::Pending::default(),
        token_client: {
            let (tx, _) = mpsc::unbounded_channel();
            crate::agent_token::Client::new(tx)
        },
        sync: None,
        hub_url: String::new(),
        first_retry: FIRST_RETRY,
        hub_token: String::new(),
        git_token: None,
        git_proxy: None,
        git_cred: Default::default(),
        pulls: Default::default(),
        agents: AgentWatch::new(false),
        terms: term::Terms::default(),
        phone,
        tunnels,
        bg_tx,
        parked: HashMap::new(),
        upgrade: Upgrade::new(false),
        hub_up: false,
        log,
        copy: None,
        linked: HashMap::new(),
        link_tx,
        unsaved: Default::default(),
        start_saves: Arc::new(tokio::sync::Semaphore::new(1)),
        hub_counts_saves: Default::default(),
        fresh: true,
        outgoing: outgoing::Outgoing::new(None, mpsc::unbounded_channel().0),
        handed: HashSet::new(),
    }
}

fn unsent_all(log: &EventLog) -> Vec<(ThreadId, i64, i64, Event)> {
    let mut cursor = Default::default();
    let mut out = vec![];
    loop {
        let page = log.unsent_batch(&cursor, 256).unwrap();
        let fetched = page.fetched;
        cursor = page.cursor;
        out.extend(page.rows);
        if fetched < 256 {
            return out;
        }
    }
}

fn queued_all(log: &EventLog, thread: ThreadId) -> Vec<(i64, i64, Event)> {
    let mut after = 0;
    let mut out = vec![];
    loop {
        let page = log.queue_events_after_batch(thread, after, 256).unwrap();
        let fetched = page.fetched;
        after = page.cursor;
        out.extend(page.rows.into_iter().map(|(s, t, _, e)| (s, t, e)));
        if fetched < 256 {
            return out;
        }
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
        account: None,
        resume_at: None,
        context: None,
        shared: None,
        rules: String::new(),
        github_sign_in: false,
        images: Default::default(),
        agent_version: None,
        handoff: None,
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
        ending: Some(Ending::Parking),
        interrupting: false,
        pending: Default::default(),
        persist_attempts: 0,
        held: vec![],
        handed: vec![],
        returning: vec![],
        turn: None,
        restart: None,
        version: None,
    }
}

#[tokio::test]
async fn a_thread_restarts_only_for_a_newer_agent_its_machine_can_have() {
    let (cmds, _sent) = mpsc::unbounded_channel();
    let mut session = closing_session(new_id(), cmds);
    let next = |v: Option<&str>| StartSpec {
        agent_version: v.map(String::from),
        ..session.spec.clone()
    };
    let (none, same, newer) = (next(None), next(Some("2.1.8")), next(Some("2.1.9")));
    let here = |version: &str, update: Option<AgentUpdate>| AgentAvailability {
        kind: AgentKind::Claude,
        version: Some(version.into()),
        update,
        latest: None,
        harness: None,
    };
    let theirs = |version: &str| {
        let latest = "2.1.9".to_string();
        here(version, Some(AgentUpdate::Outdated { latest }))
    };
    assert!(!session.spec_changed(&newer, Some(&here("2.1.8", None))));
    session.version = Some("2.1.8".into());
    assert!(session.spec_changed(&newer, Some(&here("2.1.8", None))));
    assert!(session.spec_changed(&newer, Some(&here("2.1.9", None))));
    assert!(!session.spec_changed(&none, Some(&here("2.1.9", None))));
    assert!(!session.spec_changed(&same, Some(&here("2.1.9", None))));
    assert!(!session.spec_changed(&newer, Some(&theirs("2.1.8"))));
    session.spec.agent_version = Some("2.1.9".into());
    assert!(!session.spec_changed(&newer, Some(&here("2.1.8", None))));
}

#[test]
fn a_thread_switched_to_another_agent_never_resumes_the_old_ones_session() {
    let (cmds, _) = mpsc::unbounded_channel();
    let old = closing_session(new_id(), cmds).spec;
    let next = |agent, handoff: Option<&str>| {
        let spec = StartSpec {
            agent,
            handoff: handoff.map(String::from),
            ..old.clone()
        };
        Runner::next_spec(Some(spec), old.clone(), Some("claude-1".into()), 1).resume_session
    };
    assert_eq!(
        next(AgentKind::Claude, None).as_deref(),
        Some("claude-1"),
        "the same agent lost its session"
    );
    assert_eq!(next(AgentKind::Codex, None), None);
    assert_eq!(next(AgentKind::Claude, Some("[corra] so far")), None);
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
        None,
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
        let mut r = runner_with(EventLog::open(Some(dir.path()), false, None).unwrap());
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
    let r = runner_with(EventLog::open(Some(dir.path()), false, None).unwrap());
    let unsent: Vec<(ThreadId, i64)> = unsent_all(&r.log)
        .iter()
        .map(|(t, s, _, _)| (*t, *s))
        .collect();
    assert_eq!(unsent, [(thread, 2)]);
    assert!(
        r.hello_threads()
            .iter()
            .any(|t| t.thread == thread && t.last_seq == 2),
        "the hub must hear the restarted runner still has this thread's events"
    );
    assert!(
        r.hello_threads()
            .iter()
            .all(|t| (t.agents, t.commands) == (Some(0), Some(0))),
        "nothing works in the background of a thread without a session"
    );
    r.log.acked(thread, 2);
    assert!(unsent_all(&r.log).is_empty());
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
        let mut r = runner_with(EventLog::open(Some(dir.path()), false, None).unwrap());
        let (cmds, _sent) = mpsc::unbounded_channel();
        r.sessions.insert(thread, closing_session(thread, cmds));
        let event = Event::Notice {
            level: NoticeLevel::Info,
            text: "mid-turn".into(),
        };
        r.on_agent(thread, crate::agents::AgentOut::Event(event), None);
    }
    let mut r = runner_with(EventLog::open(Some(dir.path()), false, None).unwrap());
    let (tx, mut out) = mpsc::unbounded_channel();
    let welcome = corra_proto::runner::HubMsg::Welcome {
        machine: new_id(),
        acks: vec![(thread, 0)],
        runner: None,
        git_token: None,
        managed: false,
        api: None,
        github: None,
        access: None,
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
    r.log.append(thread, 1, now_ms(), &event).unwrap();
    r.log.acked(thread, 1);
    assert!(unsent_all(&r.log).is_empty());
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
    let log = EventLog::open(Some(dir.path()), false, None).unwrap();
    let thread = new_id();
    assert_eq!(log.next_seq(thread, 3), 3);
    let event = Event::Notice {
        level: NoticeLevel::Info,
        text: "from before the restart".into(),
    };
    log.append(thread, 5, now_ms(), &event).unwrap();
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
    let kept = serde_json::to_vec(&unsent_all(&r.log)[0].3).unwrap();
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
    s.ending = None;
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
        id: message_id(None),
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
        access: None,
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
        s.ending = None;
        r.sessions.insert(thread, s);
        let (tx, mut out) = mpsc::unbounded_channel();
        let tx = OutTx(tx);

        r.on_hub(HubMsg::Interrupt { thread, turn: None }, &tx);
        assert!(
            matches!(sent.try_recv(), Ok(SessionCmd::Interrupt)),
            "{agent:?} wasn't interrupted"
        );
        let send = |text: &str, id: &str| commands::Send {
            thread,
            spec: None,
            input: say(text),
            settings: None,
            id: id.into(),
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
        let took = |out: &mut mpsc::UnboundedReceiver<_>| {
            std::iter::from_fn(|| out.try_recv().ok())
                .filter_map(|(m, _)| {
                    let RunnerMsg::Took { delivery } = m else {
                        return None;
                    };
                    Some(delivery)
                })
                .collect::<Vec<String>>()
        };
        assert!(r.send(send("first", "d1"), Some(&tx)));
        assert_eq!(
            took(&mut out),
            Vec::<String>::new(),
            "{agent:?} let the hub forget a message nothing has saved yet"
        );
        r.on_agent(
            thread,
            AgentOut::Event(turn_started("d1", &say("first"))),
            Some(&tx),
        );
        assert!(r.send(send("first", "d1"), Some(&tx)));
        assert_eq!(took(&mut out), ["d1"]);
        assert!(
            sent.try_recv().is_err(),
            "{agent:?} got the same message twice"
        );
    }
}

#[tokio::test]
async fn a_message_sent_while_a_session_starts_waits_for_its_first_turn_for_every_harness() {
    for agent in AgentKind::ALL {
        let dir = tempfile::tempdir().unwrap();
        let mut r = test_runner(dir.path());
        let thread = new_id();
        let (cmds, mut sent) = mpsc::unbounded_channel();
        let mut s = closing_session(thread, cmds);
        s.agent = agent;
        s.status = ThreadStatus::Starting;
        s.ending = None;
        r.sessions.insert(thread, s);
        let (tx, _out) = mpsc::unbounded_channel();
        let tx = OutTx(tx);

        assert!(r.send(
            commands::Send {
                thread,
                spec: None,
                input: say("sent while starting"),
                settings: None,
                id: "d1".into(),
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
        assert_eq!(r.sessions[&thread].handed[0].id, "d1");
    }
}

fn turn_started(turn: &str, input: &[InputPart]) -> Event {
    Event::TurnStarted {
        turn: turn.into(),
        input: input.to_vec(),
        settings: AgentSettings::default(),
        cause: None,
    }
}

fn notice_event(text: &str) -> Event {
    Event::Notice {
        level: NoticeLevel::Info,
        text: text.into(),
    }
}

fn notice_text(event: &Event) -> String {
    if let Event::Notice { text, .. } = event {
        text.clone()
    } else {
        String::new()
    }
}

fn fail_seq(db: &std::path::Path, seq: i64, on: bool) {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    if on {
        conn.execute(
            &format!(
                "CREATE TRIGGER corra_fail_test BEFORE INSERT ON event_queue WHEN NEW.seq = {seq} BEGIN SELECT RAISE(ABORT, 'held back for the test'); END"
            ),
            [],
        )
        .unwrap();
    } else {
        conn.execute("DROP TRIGGER IF EXISTS corra_fail_test", [])
            .unwrap();
    }
}

fn hub_events(out: &mut mpsc::UnboundedReceiver<term::OutItem>) -> Vec<(i64, String)> {
    std::iter::from_fn(|| out.try_recv().ok())
        .filter_map(|(m, _)| {
            if let RunnerMsg::Event { seq, event, .. } = m {
                Some((seq, notice_text(&event)))
            } else {
                None
            }
        })
        .collect()
}

fn local_events(replies: &mut mpsc::UnboundedReceiver<String>) -> Vec<(i64, String)> {
    std::iter::from_fn(|| replies.try_recv().ok())
        .filter_map(|line| serde_json::from_str::<HubToApp>(&line).ok())
        .flat_map(|m| {
            if let HubToApp::Events { events, .. } = m {
                events
            } else {
                vec![]
            }
        })
        .map(|e| (e.seq, notice_text(&e.event)))
        .collect()
}

fn unsent_seqs(r: &Runner, thread: ThreadId) -> Vec<i64> {
    unsent_all(&r.log)
        .into_iter()
        .filter(|(t, _, _, _)| *t == thread)
        .map(|(_, seq, _, _)| seq)
        .collect()
}

#[test]
fn append_reports_a_store_error_and_the_same_event_stores_once_it_clears() {
    let dir = tempfile::tempdir().unwrap();
    let log = EventLog::open(Some(dir.path()), false, None).unwrap();
    let thread = new_id();
    fail_seq(&dir.path().join("events.db"), 2, true);
    log.append(thread, 1, 1, &notice_event("one")).unwrap();
    assert!(
        log.append(thread, 2, 2, &notice_event("two")).is_err(),
        "a failed append must be reported, not noted and forgotten"
    );
    fail_seq(&dir.path().join("events.db"), 2, false);
    log.append(thread, 2, 2, &notice_event("two")).unwrap();
    log.append(thread, 3, 3, &notice_event("three")).unwrap();
    let stored: Vec<(i64, String)> = queued_all(&log, thread)
        .into_iter()
        .map(|(seq, _, event)| (seq, notice_text(&event)))
        .collect();
    assert_eq!(
        stored,
        [
            (1, "one".to_string()),
            (2, "two".to_string()),
            (3, "three".to_string())
        ]
    );
}

#[tokio::test]
async fn a_transient_store_error_never_skips_or_delivers_past_the_failed_event() {
    let dir = tempfile::tempdir().unwrap();
    let thread = new_id();
    {
        let mut r = runner_with(EventLog::open(Some(dir.path()), false, None).unwrap());
        let (cmds, _sent) = mpsc::unbounded_channel();
        r.sessions.insert(thread, closing_session(thread, cmds));
        let (tx, mut out) = mpsc::unbounded_channel();
        let tx = OutTx(tx);
        fail_seq(&dir.path().join("events.db"), 2, true);
        r.on_agent(thread, AgentOut::Event(notice_event("one")), Some(&tx));
        assert_eq!(hub_events(&mut out), [(1, "one".to_string())]);
        r.on_agent(thread, AgentOut::Event(notice_event("two")), Some(&tx));
        assert!(
            hub_events(&mut out).is_empty(),
            "an event that isn't stored was delivered"
        );
        assert_eq!(unsent_seqs(&r, thread), [1]);
        assert_eq!(
            r.hello_threads()
                .iter()
                .find(|t| t.thread == thread)
                .map(|t| t.last_seq),
            Some(1),
            "the hub was told about an event that isn't stored"
        );
        r.on_agent(thread, AgentOut::Event(notice_event("three")), Some(&tx));
        assert!(
            hub_events(&mut out).is_empty(),
            "a later event was delivered past the unstored one"
        );
        assert_eq!(unsent_seqs(&r, thread), [1]);
        fail_seq(&dir.path().join("events.db"), 2, false);
        r.on_agent(thread, AgentOut::RetryPersist, Some(&tx));
        assert_eq!(
            hub_events(&mut out),
            [(2, "two".to_string()), (3, "three".to_string())]
        );
        r.on_agent(thread, AgentOut::Event(notice_event("four")), Some(&tx));
        assert_eq!(hub_events(&mut out), [(4, "four".to_string())]);
        assert_eq!(unsent_seqs(&r, thread), [1, 2, 3, 4]);
    }
    let r = runner_with(EventLog::open(Some(dir.path()), false, None).unwrap());
    assert_eq!(unsent_seqs(&r, thread), [1, 2, 3, 4]);
    assert_eq!(r.log.next_seq(thread, 1), 5);
}

#[tokio::test]
async fn a_failed_event_is_not_shown_locally_until_it_is_stored() {
    let dir = tempfile::tempdir().unwrap();
    let thread = new_id();
    let mut r = test_runner(dir.path());
    r.log
        .copy()
        .unwrap()
        .seed_thread(&local_thread(thread))
        .unwrap();
    let copy = r.log.copy().unwrap().clone();
    r.copy = Some(crate::copy::Sync::with_copy(copy));
    let (client_tx, mut replies) = mpsc::unbounded_channel();
    let subs = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::from([
        thread,
    ])));
    r.on_local(
        LocalCommand::Connected {
            client_id: 1,
            client_tx: client_tx.clone(),
            subs: subs.clone(),
        },
        None,
    );
    let _ = local_events(&mut replies);
    let (cmds, _sent) = mpsc::unbounded_channel();
    r.sessions.insert(thread, closing_session(thread, cmds));
    fail_seq(&dir.path().join("copy.db"), 2, true);
    r.on_agent(thread, AgentOut::Event(notice_event("one")), None);
    assert_eq!(local_events(&mut replies), [(1, "one".to_string())]);
    r.on_agent(thread, AgentOut::Event(notice_event("two")), None);
    assert!(
        local_events(&mut replies).is_empty(),
        "an unstored event was shown to the local client"
    );
    r.on_agent(thread, AgentOut::Event(notice_event("three")), None);
    assert!(
        local_events(&mut replies).is_empty(),
        "a later event was shown past the unstored one"
    );
    assert_eq!(unsent_seqs(&r, thread), [1]);
    fail_seq(&dir.path().join("copy.db"), 2, false);
    r.on_agent(thread, AgentOut::RetryPersist, None);
    r.on_agent(thread, AgentOut::Event(notice_event("four")), None);
    assert_eq!(
        local_events(&mut replies),
        [
            (2, "two".to_string()),
            (3, "three".to_string()),
            (4, "four".to_string())
        ]
    );
    assert_eq!(unsent_seqs(&r, thread), [1, 2, 3, 4]);
}

#[tokio::test(start_paused = true)]
async fn the_last_event_retries_without_more_output_before_the_session_ends() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("events.db");
    let thread = new_id();
    let mut r = runner_with(EventLog::open(Some(dir.path()), false, None).unwrap());
    let (cmds, _sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.ending = None;
    r.sessions.insert(thread, s);
    let (agent_tx, mut agent_rx) = mpsc::unbounded_channel();
    r.agent_tx = agent_tx;
    let (tx, mut out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    fail_seq(&db, 1, true);
    r.on_agent(thread, AgentOut::Event(notice_event("last")), Some(&tx));
    r.on_agent(thread, AgentOut::Exited { error: None }, Some(&tx));
    assert!(out.try_recv().is_err());
    fail_seq(&db, 1, false);
    let (id, retry) = tokio::time::timeout(std::time::Duration::from_secs(5), agent_rx.recv())
        .await
        .unwrap()
        .unwrap();
    r.on_agent(id, retry, Some(&tx));
    assert!(
        matches!(out.try_recv().unwrap().0, RunnerMsg::Event {seq: 1, event, ..} if notice_text(&event) == "last")
    );
    assert!(
        matches!(out.try_recv().unwrap().0, RunnerMsg::ThreadEnded {thread: id, error: None} if id == thread)
    );
    assert_eq!(unsent_seqs(&r, thread), [1]);
}

#[tokio::test]
async fn an_agent_that_ends_with_work_in_the_background_says_the_work_ended_too() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, _sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.background = (1, 1);
    s.ending = Some(Ending::Restarting);
    r.sessions.insert(thread, s);
    let (tx, mut out) = mpsc::unbounded_channel();
    let error = Some("killed".to_string());
    r.on_agent(thread, AgentOut::Exited { error }, Some(&OutTx(tx)));
    let RunnerMsg::Status { thread: of, status } = out.try_recv().unwrap().0 else {
        panic!("the hub still counts the work of an agent that's gone");
    };
    assert_eq!(of, thread);
    assert_eq!(
        (&status["working"], &status["commands"], &status["work"]),
        (&0.into(), &0.into(), &serde_json::json!([]))
    );
}

#[tokio::test]
async fn an_idle_session_accepts_a_held_prompt_after_storage_recovers_and_can_be_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("events.db");
    let thread = new_id();
    let mut r = runner_with(EventLog::open(Some(dir.path()), false, None).unwrap());
    let (cmds, mut sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.ending = None;
    r.sessions.insert(thread, s);
    fail_seq(&db, 1, true);
    r.on_agent(thread, AgentOut::Event(notice_event("earlier")), None);
    assert!(r.send(
        commands::Send {
            thread,
            spec: None,
            input: say("next"),
            settings: None,
            id: "d".into(),
        },
        None
    ));
    assert!(sent.try_recv().is_err());
    fail_seq(&db, 1, false);
    r.on_agent(thread, AgentOut::RetryPersist, None);
    r.interrupt(thread, None, None);
    assert!(matches!(sent.try_recv(), Ok(SessionCmd::Send { input, .. }) if input == say("next")));
    assert!(matches!(sent.try_recv(), Ok(SessionCmd::Interrupt)));
}

#[tokio::test]
async fn a_session_stopped_by_persist_failures_restarts_its_held_prompt_instead_of_sending_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("events.db");
    let thread = new_id();
    let mut r = runner_with(EventLog::open(Some(dir.path()), false, None).unwrap());
    let (cmds, mut sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.ending = None;
    s.status = ThreadStatus::Running;
    r.sessions.insert(thread, s);
    let (tx, _out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    fail_seq(&db, 1, true);
    r.on_agent(thread, AgentOut::Event(notice_event("one")), Some(&tx));
    assert!(r.send(
        commands::Send {
            thread,
            spec: None,
            input: say("after recovery"),
            settings: None,
            id: "d1".into(),
        },
        Some(&tx)
    ));
    for _ in 0..3 {
        r.on_agent(thread, AgentOut::RetryPersist, Some(&tx));
    }
    assert!(matches!(sent.try_recv(), Ok(SessionCmd::Stop)));
    r.on_agent(thread, AgentOut::Status(ThreadStatus::Idle), Some(&tx));
    fail_seq(&db, 1, false);
    r.on_agent(thread, AgentOut::RetryPersist, Some(&tx));
    assert!(
        sent.try_recv().is_err(),
        "a held prompt was sent to a session already stopped for persistence failures"
    );
    r.on_agent(thread, AgentOut::Exited { error: None }, Some(&tx));
    assert!(
        r.sessions.contains_key(&thread),
        "the held prompt did not restart a fresh session"
    );
    assert_eq!(r.sessions[&thread].handed[0].id, "d1");
}

#[tokio::test]
async fn a_held_prompt_is_released_when_a_turn_ends_in_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, mut sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.ending = None;
    s.status = ThreadStatus::Starting;
    r.sessions.insert(thread, s);
    let (tx, _out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    assert!(r.send(
        commands::Send {
            thread,
            spec: None,
            input: say("after error"),
            settings: None,
            id: "d1".into(),
        },
        Some(&tx)
    ));
    assert!(sent.try_recv().is_err());
    r.on_agent(thread, AgentOut::Status(ThreadStatus::Error), Some(&tx));
    assert!(
        matches!(sent.try_recv(), Ok(SessionCmd::Send { input, .. }) if input == say("after error")),
        "a held prompt stayed stranded after the turn ended in error"
    );
    assert_eq!(r.sessions[&thread].handed[0].id, "d1");
}

#[tokio::test]
async fn a_new_prompt_waits_behind_already_held_prompts() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, mut sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.ending = None;
    s.status = ThreadStatus::Starting;
    r.sessions.insert(thread, s);
    let (tx, _out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    for (msg, d) in [("m1", "d1"), ("m2", "d2")] {
        assert!(r.send(
            commands::Send {
                thread,
                spec: None,
                input: say(msg),
                settings: None,
                id: d.into(),
            },
            Some(&tx)
        ));
    }
    r.on_agent(thread, AgentOut::Status(ThreadStatus::Idle), Some(&tx));
    assert!(matches!(sent.try_recv(), Ok(SessionCmd::Send { input, .. }) if input == say("m1")));
    r.on_agent(thread, AgentOut::Status(ThreadStatus::Running), Some(&tx));
    assert!(r.send(
        commands::Send {
            thread,
            spec: None,
            input: say("m3"),
            settings: None,
            id: "d3".into(),
        },
        Some(&tx)
    ));
    assert!(
        sent.try_recv().is_err(),
        "a later prompt jumped ahead of an already held prompt"
    );
    r.on_agent(thread, AgentOut::Status(ThreadStatus::Idle), Some(&tx));
    assert!(matches!(sent.try_recv(), Ok(SessionCmd::Send { input, .. }) if input == say("m2")));
    r.on_agent(thread, AgentOut::Status(ThreadStatus::Idle), Some(&tx));
    assert!(matches!(sent.try_recv(), Ok(SessionCmd::Send { input, .. }) if input == say("m3")));
}

#[tokio::test]
async fn a_held_prompt_with_a_changed_spec_restarts_the_session_on_release() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, mut sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.ending = None;
    s.status = ThreadStatus::Running;
    s.interrupting = true;
    s.spec.tools = tools_named(&["github.pr.list"]);
    let mut next = s.spec.clone();
    next.tools = tools_named(&["github.list"]);
    r.sessions.insert(thread, s);
    let (tx, _out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    assert!(r.send(
        commands::Send {
            thread,
            spec: Some(next),
            input: say("with new tools"),
            settings: None,
            id: "d1".into(),
        },
        Some(&tx)
    ));
    assert!(sent.try_recv().is_err());
    r.on_agent(thread, AgentOut::Status(ThreadStatus::Idle), Some(&tx));
    assert!(
        matches!(sent.try_recv(), Ok(SessionCmd::Stop)),
        "a held prompt with a changed spec didn't restart the session"
    );
    assert_eq!(
        r.sessions[&thread]
            .restart
            .as_ref()
            .map(|n| n.tools.clone()),
        Some(tools_named(&["github.list"]))
    );
}

#[tokio::test]
async fn pending_events_hold_off_parking_and_runner_updates() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("events.db");
    let thread = new_id();
    let mut r = runner_with(EventLog::open(Some(dir.path()), false, None).unwrap());
    let (cmds, mut sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.ending = None;
    s.status = ThreadStatus::Idle;
    s.idle_since = Some(std::time::Instant::now() - Duration::from_secs(3600));
    r.sessions.insert(thread, s);
    r.upgrade = Upgrade::new(true);
    r.upgrade.offered(Some("other-build".into()));
    fail_seq(&db, 1, true);
    r.on_agent(thread, AgentOut::Event(notice_event("held")), None);
    r.park_idle(None);
    assert!(
        r.sessions[&thread].ending.is_none() && sent.try_recv().is_err(),
        "park_idle stopped a session with unpersisted events"
    );
    r.update();
    assert!(
        !r.upgrade.fetching() && !r.upgrade.switching(),
        "runner started updating while events were only in memory"
    );
    let (tx, mut out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    r.on_hub(
        corra_proto::runner::HubMsg::Request {
            id: 42,
            body: corra_proto::runner::RunnerRequest::UpdateRunner,
        },
        &tx,
    );
    let reply = out.try_recv().unwrap().0;
    assert!(
        matches!(
            reply,
            RunnerMsg::Reply {
                id: 42,
                ok: Some(ref said),
                ..
            } if *said == serde_json::json!({ "status": "waiting", "on": { "what": "threads" } })
        ),
        "update_on_request accepted an update while events were unpersisted: {reply:?}"
    );
}

struct Shell {
    runner: Runner,
    thread: ThreadId,
    out: mpsc::UnboundedReceiver<term::OutItem>,
    _dir: tempfile::TempDir,
}

impl Shell {
    fn open() -> Shell {
        let dir = tempfile::tempdir().unwrap();
        let mut runner = test_runner(dir.path());
        runner.upgrade = Upgrade::new(true);
        runner.upgrade.offered(Some("other-build".into()));
        let (tx, out) = mpsc::unbounded_channel();
        let thread = new_id();
        let term = terminal_of(thread);
        let args = ["--norc", "--noprofile", "-i"];
        let size = (80, 24);
        runner
            .terms
            .open_command(term, "bash", &args, dir.path(), size, tx)
            .unwrap();
        Shell {
            runner,
            thread,
            out,
            _dir: dir,
        }
    }

    fn types(&self, text: &str) {
        self.runner.terms.input(&terminal_of(self.thread), text);
    }

    async fn prints(&mut self, want: &str) -> String {
        use base64::Engine;
        let mut seen = String::new();
        while !seen.contains(want) {
            let (msg, _) = self.out.recv().await.expect("the terminal ended");
            if let RunnerMsg::TermOutput { data, .. } = msg {
                let bytes = base64::engine::general_purpose::STANDARD.decode(data);
                seen.push_str(&String::from_utf8_lossy(&bytes.unwrap()));
            }
        }
        seen
    }

    fn asked_to_update(&mut self) -> serde_json::Value {
        let (tx, mut out) = mpsc::unbounded_channel();
        let ask = serde_json::json!({ "t": "request", "id": 7, "body": { "op": "update_runner" } });
        self.gets(&ask, &OutTx(tx));
        let said = out.try_recv().unwrap().0;
        let RunnerMsg::Reply { ok: Some(ok), .. } = said else {
            panic!("the runner said {said:?}");
        };
        ok
    }

    fn gets(&mut self, frame: &serde_json::Value, out: &OutTx) {
        let text = tokio_tungstenite::tungstenite::Message::Text(frame.to_string().into());
        self.runner.on_frame(Some(Ok(text)), out);
    }
}

#[tokio::test]
async fn a_terminal_holds_an_update_only_while_its_command_runs() {
    let mut sh = Shell::open();
    sh.types("sh -c 'echo runs-$((1+1)); exec cat'\n");
    sh.prints("runs-2").await;
    let waits = serde_json::json!({
        "status": "waiting",
        "on": { "what": "terminal", "thread": sh.thread },
    });
    assert_eq!(sh.asked_to_update(), waits);
    sh.runner.update();
    assert!(!sh.runner.upgrade.fetching());

    sh.types("\u{4}");
    sh.types("echo idle-$((1+1))\n");
    sh.prints("idle-2").await;
    sh.runner.update();
    assert!(
        !sh.runner.upgrade.fetching(),
        "a terminal someone just typed in was ended without being asked"
    );
    assert_eq!(
        sh.asked_to_update(),
        serde_json::json!({ "status": "updating" })
    );
    assert!(sh.runner.upgrade.fetching());
}

#[tokio::test]
async fn closing_a_terminal_ends_what_it_started() {
    let mut sh = Shell::open();
    sh.types("sh -c 'echo pid-$$-o''k; exec tail -f /dev/null' &\n");
    let seen = sh.prints("-ok").await;
    let (_, pid) = seen.rsplit_once("pid-").unwrap();
    let pid = pid.split_once("-ok").unwrap().0.parse().unwrap();
    sh.runner.terms.close(&terminal_of(sh.thread));
    while !matches!(sh.out.recv().await.unwrap().0, RunnerMsg::TermExit { .. }) {}
    assert!(sh.runner.terms.is_empty());
    assert!(
        crate::testing::exits(pid).await,
        "the terminal's background job outlived it"
    );
}

#[tokio::test]
async fn an_update_that_failed_says_why_once_and_is_tried_again_when_asked() {
    let mut sh = Shell::open();
    let failed = Err(anyhow::anyhow!("no space left"));
    assert!(!sh.runner.upgrade.landed(Ok(failed)));
    assert_eq!(
        sh.asked_to_update(),
        serde_json::json!({ "status": "up_to_date", "failed": "no space left" })
    );
    assert_eq!(
        sh.asked_to_update(),
        serde_json::json!({ "status": "updating" })
    );
}

#[test]
fn a_command_nobody_looked_at_for_a_day_no_longer_holds_an_update() {
    let hour = Duration::from_secs(60 * 60);
    assert!(term::still_wanted(23 * hour));
    assert!(!term::still_wanted(24 * hour));
}

#[tokio::test]
async fn a_request_from_a_newer_hub_is_refused_instead_of_left_unanswered() {
    let mut sh = Shell::open();
    let (tx, mut out) = mpsc::unbounded_channel();
    let ask = serde_json::json!({ "t": "request", "id": 9, "body": { "op": "from_the_future" } });
    sh.gets(&ask, &OutTx(tx));
    let said = out.try_recv().expect("the runner said nothing").0;
    assert!(
        matches!(
            &said,
            RunnerMsg::Reply {
                id: 9,
                err: Some(_),
                ..
            }
        ),
        "{said:?}"
    );
}

fn welcome_msg(acks: Vec<(ThreadId, i64)>) -> corra_proto::runner::HubMsg {
    corra_proto::runner::HubMsg::Welcome {
        machine: new_id(),
        acks,
        runner: None,
        git_token: None,
        managed: false,
        api: None,
        github: None,
        access: None,
    }
}

fn replayed_seqs(out: &mut mpsc::UnboundedReceiver<term::OutItem>) -> Vec<i64> {
    std::iter::from_fn(|| out.try_recv().ok())
        .filter_map(|(m, _)| {
            if let RunnerMsg::Event { seq, .. } = m {
                Some(seq)
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn batched_unsent_reads_small_pages_in_order_for_both_stores() {
    for serving in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let log = EventLog::open(Some(dir.path()), serving, None).unwrap();
        let first = new_id();
        let second = new_id();
        for seq in 1..=150 {
            log.append(first, seq, seq, &notice_event("first")).unwrap();
            log.append(second, seq, seq, &notice_event("second"))
                .unwrap();
        }
        let mut expected: Vec<(ThreadId, i64)> = vec![];
        for thread in [first, second] {
            expected.extend((1..=150).map(|seq| (thread, seq)));
        }
        expected.sort_by_key(|(thread, seq)| (thread.to_string(), *seq));
        let mut cursor = Default::default();
        let mut seen = vec![];
        let mut pages = 0;
        loop {
            let page = log.unsent_batch(&cursor, 7).unwrap();
            pages += 1;
            assert!(page.fetched <= 7, "a page read more than its limit");
            assert!(page.rows.len() <= 7, "a page returned more than its limit");
            cursor = page.cursor;
            seen.extend(page.rows.iter().map(|(t, s, _, _)| (*t, *s)));
            if page.fetched < 7 {
                break;
            }
        }
        assert_eq!(pages, 43, "300 events arrived in one unbounded read");
        assert_eq!(seen, expected);
        let mut after = 0;
        let mut thread_seqs = vec![];
        loop {
            let page = log.queue_events_after_batch(first, after, 7).unwrap();
            assert!(page.fetched <= 7, "a thread page read more than its limit");
            after = page.cursor;
            thread_seqs.extend(page.rows.iter().map(|(s, _, _, _)| *s));
            if page.fetched < 7 {
                break;
            }
        }
        assert_eq!(thread_seqs, (1..=150).collect::<Vec<_>>());
        log.acked(first, 149);
        let mut cursor = Default::default();
        let mut seen = vec![];
        loop {
            let page = log.unsent_batch(&cursor, 7).unwrap();
            cursor = page.cursor;
            seen.extend(page.rows.iter().map(|(t, s, _, _)| (*t, *s)));
            if page.fetched < 7 {
                break;
            }
        }
        let kept: Vec<(ThreadId, i64)> = expected
            .into_iter()
            .filter(|(t, s)| !(*t == first && *s <= 149))
            .collect();
        assert_eq!(seen, kept, "acked events came back after a cursor reset");
    }
}

#[tokio::test]
async fn replay_redelivers_unacked_events_after_a_disconnect_for_both_stores() {
    for serving in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut r = if serving {
            test_runner(dir.path())
        } else {
            runner_with(EventLog::open(Some(dir.path()), false, None).unwrap())
        };
        let thread = new_id();
        if serving {
            r.log
                .copy()
                .unwrap()
                .seed_thread(&local_thread(thread))
                .unwrap();
        }
        for seq in 1..=250 {
            r.log
                .append(thread, seq, seq, &notice_event(&format!("e{seq}")))
                .unwrap();
        }
        let (tx, mut out) = mpsc::unbounded_channel();
        r.on_welcome(welcome_msg(vec![]), &OutTx(tx));
        assert_eq!(replayed_seqs(&mut out), (1..=250).collect::<Vec<_>>());
        r.leave_connection();
        let (tx, mut out) = mpsc::unbounded_channel();
        r.on_welcome(welcome_msg(vec![]), &OutTx(tx));
        assert_eq!(
            replayed_seqs(&mut out),
            (1..=250).collect::<Vec<_>>(),
            "unacked events were skipped or lost after a disconnect"
        );
        r.log.acked(thread, 100);
        r.leave_connection();
        let (tx, mut out) = mpsc::unbounded_channel();
        r.on_welcome(welcome_msg(vec![]), &OutTx(tx));
        assert_eq!(replayed_seqs(&mut out), (101..=250).collect::<Vec<_>>());
        r.log.acked(thread, 250);
        r.leave_connection();
        let (tx, mut out) = mpsc::unbounded_channel();
        r.on_welcome(welcome_msg(vec![]), &OutTx(tx));
        assert!(
            replayed_seqs(&mut out).is_empty(),
            "acked events were replayed again"
        );
    }
}

#[test]
fn an_offline_event_is_numbered_without_reading_the_rest_of_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let thread = new_id();
    let mut r = test_runner(dir.path());
    r.log
        .copy()
        .unwrap()
        .seed_thread(&local_thread(thread))
        .unwrap();
    let copy = r.log.copy().unwrap().clone();
    r.copy = Some(crate::copy::Sync::with_copy(copy));
    for seq in 1..=200 {
        r.log
            .append(thread, seq, seq, &notice_event(&format!("e{seq}")))
            .unwrap();
    }
    r.copy
        .as_ref()
        .unwrap()
        .place_ack(thread, 1, Some(1))
        .unwrap();
    assert!(r.unacked_event(thread, 1).unwrap().is_none());
    assert!(r.unacked_event(thread, 201).unwrap().is_none());
    let first = r.unacked_event(thread, 2).unwrap().unwrap();
    assert_eq!(first.seq, 2);
    assert_eq!(notice_text(&first.event), "e2");
    let last = r.unacked_event(thread, 200).unwrap().unwrap();
    assert_eq!(last.seq, 200);
    assert_eq!(notice_text(&last.event), "e200");
    let unacked = r.unacked(thread).unwrap();
    assert_eq!(unacked.local_seqs, (2..=200).collect::<Vec<_>>());
    assert_eq!(
        unacked.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        (2..=200).collect::<Vec<_>>()
    );
    assert_eq!(unacked.events.last().unwrap(), &last);
}

#[tokio::test]
async fn a_message_held_before_a_stop_goes_back_instead_of_starting_after_it_for_every_harness() {
    use corra_proto::runner::{HubMsg, RunnerMsg};
    for agent in AgentKind::ALL {
        let dir = tempfile::tempdir().unwrap();
        let mut r = test_runner(dir.path());
        let thread = new_id();
        let (cmds, mut sent) = mpsc::unbounded_channel();
        let mut s = closing_session(thread, cmds);
        s.agent = agent;
        s.status = ThreadStatus::Starting;
        s.ending = None;
        r.sessions.insert(thread, s);
        let (tx, mut out) = mpsc::unbounded_channel();
        let tx = OutTx(tx);
        assert!(r.send(
            commands::Send {
                thread,
                spec: None,
                input: say("sent before stop"),
                settings: None,
                id: "d1".into(),
            },
            Some(&tx)
        ));
        r.on_hub(HubMsg::Interrupt { thread, turn: None }, &tx);
        assert!(matches!(sent.try_recv(), Ok(SessionCmd::Interrupt)));
        let started = Event::TurnStarted {
            turn: "t1".into(),
            input: say("first"),
            settings: AgentSettings::default(),
            cause: None,
        };
        r.on_agent(thread, AgentOut::Event(started), Some(&tx));
        r.on_agent(thread, AgentOut::Status(ThreadStatus::Running), Some(&tx));
        let done = Event::TurnCompleted {
            turn: "t1".into(),
            outcome: TurnOutcome::Interrupted,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        };
        r.on_agent(thread, AgentOut::Event(done), Some(&tx));
        r.on_agent(thread, AgentOut::Status(ThreadStatus::Idle), Some(&tx));
        assert!(
            sent.try_recv().is_err(),
            "{agent:?} started a message held before the stop"
        );
        let msgs: Vec<RunnerMsg> = std::iter::from_fn(|| out.try_recv().ok())
            .map(|(m, _)| m)
            .collect();
        let shown = msgs.iter().find_map(|m| {
            if let RunnerMsg::Event {
                event: Event::ItemCompleted { turn, item },
                ..
            } = m
                && matches!(&item.body, ItemBody::UserMessage { content } if *content == say("sent before stop"))
            {
                return Some((turn.clone(), item.id.clone()));
            }
            None
        });
        let (turn, item) = shown.unwrap_or_else(|| panic!("{agent:?}: {msgs:?}"));
        assert_eq!(turn, "t1");
        assert!(msgs.iter().any(
            |m| matches!(m, RunnerMsg::Event { event: Event::Unread { item: unread }, .. } if *unread == item)
        ));
        assert_eq!(item, "d1:input");
    }
}

#[tokio::test]
async fn a_message_held_while_an_agent_stops_starts_nothing_once_its_thread_is_gone() {
    use corra_proto::runner::HubMsg;
    for agent in AgentKind::ALL {
        let dir = tempfile::tempdir().unwrap();
        let mut r = test_runner(dir.path());
        let thread = new_id();
        let (cmds, _sent) = mpsc::unbounded_channel();
        let mut s = closing_session(thread, cmds);
        s.agent = agent;
        s.ending = None;
        let mut spec = s.spec.clone();
        spec.agent = agent;
        spec.cwd = dir.path().display().to_string();
        r.sessions.insert(thread, s);
        let (tx, _out) = mpsc::unbounded_channel();
        let tx = OutTx(tx);
        r.on_hub(HubMsg::Stop { thread }, &tx);
        let prompt = HubMsg::Prompt {
            spec: Box::new(spec),
            input: say("sent as it was deleted"),
            delivery: "d1".into(),
        };
        r.on_hub(prompt, &tx);
        r.on_hub(HubMsg::Stop { thread }, &tx);
        r.on_agent(thread, AgentOut::Exited { error: None }, Some(&tx));
        assert!(!r.sessions.contains_key(&thread), "{agent:?} started again");
        assert!(!r.parked.contains_key(&thread), "{agent:?} waits to start");
    }
}

#[tokio::test]
async fn a_stop_reaches_only_the_turn_it_names_for_every_harness() {
    use corra_proto::runner::HubMsg;
    for agent in AgentKind::ALL {
        let dir = tempfile::tempdir().unwrap();
        let mut r = test_runner(dir.path());
        let thread = new_id();
        let (cmds, mut sent) = mpsc::unbounded_channel();
        let mut s = closing_session(thread, cmds);
        s.agent = agent;
        s.ending = None;
        s.status = ThreadStatus::Running;
        s.turn = Some("now".into());
        r.sessions.insert(thread, s);
        let (tx, _out) = mpsc::unbounded_channel();
        let tx = OutTx(tx);
        let mut stops = |turn: Option<&str>| {
            let turn = turn.map(str::to_owned);
            r.on_hub(HubMsg::Interrupt { thread, turn }, &tx);
            matches!(sent.try_recv(), Ok(SessionCmd::Interrupt))
        };
        assert!(!stops(Some("before")), "{agent:?} stopped another turn");
        assert!(stops(Some("now")), "{agent:?} ignored its own stop");
        assert!(stops(None), "{agent:?} ignored a stop from an older hub");
    }
}

#[tokio::test]
async fn a_stop_with_no_turn_running_tells_the_hub_so_it_stops_waiting() {
    use corra_proto::runner::{HubMsg, RunnerMsg};
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let idle = new_id();
    let (cmds, mut sent) = mpsc::unbounded_channel();
    let mut s = closing_session(idle, cmds);
    s.ending = None;
    r.sessions.insert(idle, s);
    let gone = new_id();
    let (tx, mut out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    r.on_hub(
        HubMsg::Interrupt {
            thread: idle,
            turn: None,
        },
        &tx,
    );
    r.on_hub(
        HubMsg::Interrupt {
            thread: gone,
            turn: None,
        },
        &tx,
    );
    assert!(sent.try_recv().is_err());
    let told: Vec<(ThreadId, ThreadStatus)> = std::iter::from_fn(|| out.try_recv().ok())
        .filter_map(|(m, _)| {
            let RunnerMsg::ThreadStatus { thread, status } = m else {
                return None;
            };
            Some((thread, status))
        })
        .collect();
    assert_eq!(
        told,
        [(idle, ThreadStatus::Idle), (gone, ThreadStatus::Idle)]
    );
}

#[tokio::test]
async fn an_image_held_before_a_stop_comes_back_whole_when_no_turn_ever_started() {
    use corra_proto::runner::{HubMsg, RunnerMsg};
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, mut sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.status = ThreadStatus::Starting;
    s.ending = None;
    r.sessions.insert(thread, s);
    let (tx, mut out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    let picture = vec![InputPart::File {
        name: "shot.png".into(),
        path: "/uploads/shot.png".into(),
        size: 3,
        media_type: Some("image/png".into()),
        hub_copy: None,
    }];
    assert!(r.send(
        commands::Send {
            thread,
            spec: None,
            input: picture.clone(),
            settings: None,
            id: "d1".into(),
        },
        Some(&tx)
    ));
    r.on_hub(HubMsg::Interrupt { thread, turn: None }, &tx);
    assert!(matches!(sent.try_recv(), Ok(SessionCmd::Interrupt)));
    r.on_agent(thread, AgentOut::Exited { error: None }, Some(&tx));
    let events: Vec<Event> = std::iter::from_fn(|| out.try_recv().ok())
        .filter_map(|(m, _)| {
            let RunnerMsg::Event { event, .. } = m else {
                return None;
            };
            Some(event)
        })
        .collect();
    let turn = events.iter().find_map(|e| {
        if let Event::TurnStarted { turn, input, .. } = e
            && *input == picture
        {
            return Some(turn.clone());
        }
        None
    });
    let turn = turn.unwrap_or_else(|| panic!("the picture was lost: {events:?}"));
    let unread = format!("{turn}:input");
    let at = |f: &dyn Fn(&Event) -> bool| events.iter().position(f);
    let read = at(&|e| matches!(e, Event::Unread { item } if *item == unread));
    let shown = at(
        &|e| matches!(e, Event::ItemCompleted { item, .. } if item.id == unread && matches!(&item.body, ItemBody::UserMessage { content } if *content == picture)),
    );
    let ended = at(
        &|e| matches!(e, Event::TurnCompleted { turn: t, outcome: TurnOutcome::Interrupted, .. } if *t == turn),
    );
    assert!(
        shown < read && read < ended && shown.is_some(),
        "{events:?}"
    );
}

fn events_of(out: &mut mpsc::UnboundedReceiver<crate::term::OutItem>) -> Vec<Event> {
    std::iter::from_fn(|| out.try_recv().ok())
        .filter_map(|(m, _)| {
            let corra_proto::runner::RunnerMsg::Event { event, .. } = m else {
                return None;
            };
            Some(event)
        })
        .collect()
}

#[tokio::test]
async fn a_message_its_session_never_took_is_not_lost_when_the_session_ends() {
    let handed = |ends: fn(&mut Session)| {
        let dir = tempfile::tempdir().unwrap();
        let mut r = test_runner(dir.path());
        let thread = new_id();
        let (cmds, sent) = mpsc::unbounded_channel();
        let mut s = closing_session(thread, cmds);
        s.ending = None;
        r.sessions.insert(thread, s);
        assert!(r.send(
            commands::Send {
                thread,
                id: "d1".into(),
                spec: None,
                input: say("hello"),
                settings: None,
            },
            None
        ));
        ends(r.sessions.get_mut(&thread).unwrap());
        (dir, r, thread, sent)
    };
    let (tx, mut out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);

    let (_dir, mut r, thread, _sent) = handed(|_| {});
    r.on_agent(thread, AgentOut::Exited { error: None }, Some(&tx));
    assert_eq!(r.sessions[&thread].handed[0].input, say("hello"));
    assert!(events_of(&mut out).is_empty());

    let (_dir, mut r, thread, _sent) = handed(|_| {});
    let error = Some("no such program".to_string());
    r.on_agent(thread, AgentOut::Exited { error }, Some(&tx));
    let events = events_of(&mut out);
    assert!(
        matches!(&events[0], Event::TurnStarted { turn, input, .. } if turn == "d1" && *input == say("hello")),
        "{events:?}"
    );
    assert!(
        matches!(&events[1], Event::TurnCompleted { outcome: TurnOutcome::Failed, error: Some(e), .. } if e == "no such program"),
        "{events:?}"
    );

    let (_dir, mut r, thread, _sent) = handed(|s| s.ending = Some(Ending::Asked));
    r.on_agent(thread, AgentOut::Exited { error: None }, Some(&tx));
    assert!(
        !r.sessions.contains_key(&thread),
        "a session told to stop started again"
    );
    let events = events_of(&mut out);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Unread { item } if item == "d1:input")),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_message_the_agent_hands_back_unseen_still_shows_its_words() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, _sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.ending = None;
    r.sessions.insert(thread, s);
    let (tx, mut out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    assert!(r.send(
        commands::Send {
            thread,
            id: "d1".into(),
            spec: None,
            input: say("hello"),
            settings: None,
        },
        Some(&tx)
    ));
    let unread = Event::Unread {
        item: "d1:input".into(),
    };
    r.on_agent(thread, AgentOut::Event(unread), Some(&tx));
    let events = events_of(&mut out);
    let at = |f: &dyn Fn(&Event) -> bool| events.iter().position(f);
    let shown = at(
        &|e| matches!(e, Event::ItemCompleted { item, .. } if matches!(&item.body, ItemBody::UserMessage { content } if *content == say("hello"))),
    );
    let unread = at(&|e| matches!(e, Event::Unread { .. }));
    assert!(shown.is_some() && shown < unread, "{events:?}");
    assert!(r.sessions[&thread].handed.is_empty());
}

#[tokio::test]
async fn a_message_that_already_ran_is_not_run_again_after_the_runner_restarts() {
    use corra_proto::runner::RunnerMsg;
    for serving in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let thread = new_id();
        let open = || runner_with(EventLog::open(Some(dir.path()), serving, None).unwrap());
        let mut r = open();
        let (cmds, _sent) = mpsc::unbounded_channel();
        let mut s = closing_session(thread, cmds);
        let spec = s.spec.clone();
        s.ending = None;
        r.sessions.insert(thread, s);
        r.on_agent(
            thread,
            AgentOut::Event(turn_started("d1", &say("hello"))),
            None,
        );
        drop(r);
        let mut r = open();
        let (tx, mut out) = mpsc::unbounded_channel();
        let tx = OutTx(tx);
        assert!(r.send(
            commands::Send {
                thread,
                id: "d1".into(),
                spec: Some(spec),
                input: say("hello"),
                settings: None,
            },
            Some(&tx)
        ));
        assert!(r.sessions.is_empty(), "serving {serving}: it ran twice");
        assert!(
            matches!(out.try_recv(), Ok((RunnerMsg::Took { delivery }, _)) if delivery == "d1")
        );
    }
}

#[tokio::test]
async fn a_message_an_idle_agent_ignores_goes_back_instead_of_holding_the_thread() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, _sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.ending = None;
    r.sessions.insert(thread, s);
    let (tx, mut out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    assert!(r.send(
        commands::Send {
            thread,
            id: "d1".into(),
            spec: None,
            input: say("hello"),
            settings: None,
        },
        Some(&tx)
    ));
    r.on_agent(thread, AgentOut::Status(ThreadStatus::Idle), Some(&tx));
    r.park_idle(Some(&tx));
    assert!(events_of(&mut out).is_empty(), "it went back too soon");
    r.sessions.get_mut(&thread).unwrap().idle_since =
        std::time::Instant::now().checked_sub(std::time::Duration::from_secs(61));
    r.park_idle(Some(&tx));
    let events = events_of(&mut out);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Unread { item } if item == "d1:input")),
        "{events:?}"
    );
}

#[test]
fn a_thread_started_without_the_hub_follows_the_shared_and_project_rules_last_heard() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let copy = r.log.copy().unwrap().clone();
    r.copy = Some(crate::copy::Sync::with_copy(copy));
    let (tx, _out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    let project = Project {
        rules: "Run the tests.".into(),
        ..r.local_project(&r.local_machine())
    };
    let shared = SharedSession {
        rules: "Keep it short.".into(),
        git_name: "Robin".into(),
        ..Default::default()
    };
    r.on_hub(
        corra_proto::runner::HubMsg::Pulled {
            items: vec![corra_proto::runner::CopyItem::Project {
                n: 1,
                project: project.clone(),
            }],
            last: 1,
            more: false,
        },
        &tx,
    );
    r.on_hub(
        corra_proto::runner::HubMsg::Shared {
            shared: shared.clone(),
        },
        &tx,
    );
    drop(r);
    let mut r = test_runner(dir.path());
    let copy = r.log.copy().unwrap().clone();
    r.copy = Some(crate::copy::Sync::with_copy(copy));
    let spec = r.offline_spec(
        new_id(),
        project.id,
        AgentKind::Claude,
        "~".into(),
        AgentSettings::default(),
    );
    assert_eq!(spec.shared, Some(shared));
    assert_eq!(spec.rules, "Run the tests.");
}

fn in_mode(mode: &str) -> AgentSettings {
    AgentSettings {
        permission_mode: Some(mode.into()),
        ..Default::default()
    }
}

fn prompt_in(spec: &StartSpec, mode: &str, text: &str) -> corra_proto::runner::HubMsg {
    corra_proto::runner::HubMsg::Prompt {
        spec: Box::new(StartSpec {
            settings: in_mode(mode),
            ..spec.clone()
        }),
        input: say(text),
        delivery: format!("d-{text}"),
    }
}

fn mode_sent(sent: &mut mpsc::UnboundedReceiver<SessionCmd>) -> Option<String> {
    std::iter::from_fn(|| sent.try_recv().ok())
        .filter_map(|cmd| {
            if let SessionCmd::Send { settings, .. } = cmd {
                settings?.permission_mode
            } else {
                None
            }
        })
        .last()
}

#[tokio::test]
async fn a_mode_chosen_while_the_runner_was_away_holds_for_the_next_message() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, mut sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.ending = None;
    s.spec.settings = in_mode("bypassPermissions");
    let spec = s.spec.clone();
    r.sessions.insert(thread, s);
    let (tx, _out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    r.on_hub(prompt_in(&spec, "plan", "look around"), &tx);
    assert_eq!(mode_sent(&mut sent).as_deref(), Some("plan"));
}

#[tokio::test]
async fn a_message_held_before_a_mode_change_runs_in_the_new_mode() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, mut sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.ending = None;
    s.status = ThreadStatus::Starting;
    let spec = s.spec.clone();
    r.sessions.insert(thread, s);
    let (tx, _out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    r.on_hub(prompt_in(&spec, "bypassPermissions", "held"), &tx);
    r.on_hub(
        corra_proto::runner::HubMsg::Settings {
            thread,
            settings: in_mode("plan"),
        },
        &tx,
    );
    r.on_agent(thread, AgentOut::Status(ThreadStatus::Idle), Some(&tx));
    assert_eq!(mode_sent(&mut sent).as_deref(), Some("plan"));
}

#[tokio::test]
async fn a_parked_thread_comes_back_in_the_mode_chosen_since_it_started() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, _sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.spec.settings = in_mode("bypassPermissions");
    r.sessions.insert(thread, s);
    r.change_settings(thread, in_mode("acceptEdits"));
    let (tx, _out) = mpsc::unbounded_channel();
    r.on_agent(thread, AgentOut::Exited { error: None }, Some(&OutTx(tx)));
    assert_eq!(r.parked[&thread].settings, in_mode("acceptEdits"));
    r.change_settings(thread, in_mode("plan"));
    assert_eq!(r.parked[&thread].settings, in_mode("plan"));
}

#[tokio::test]
async fn a_message_doesnt_pin_the_model_the_agent_picked_for_itself() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = test_runner(dir.path());
    let thread = new_id();
    let (cmds, mut sent) = mpsc::unbounded_channel();
    let mut s = closing_session(thread, cmds);
    s.ending = None;
    let spec = s.spec.clone();
    r.sessions.insert(thread, s);
    let (tx, _out) = mpsc::unbounded_channel();
    let tx = OutTx(tx);
    let model = |m: &str| AgentSettings {
        model: Some(m.into()),
        ..Default::default()
    };
    let session = Event::Session {
        session_id: "s1".into(),
        model: Some("its-default".into()),
        cwd: "/".into(),
        tools: vec![],
        slash_commands: vec![],
        permission_mode: None,
        models: vec![],
        efforts: vec![],
        modes: vec![],
        harness: None,
        version: None,
    };
    r.on_agent(thread, AgentOut::Event(session), Some(&tx));
    let mut asked = |r: &mut Runner, settings: AgentSettings, id: &str| {
        let msg = corra_proto::runner::HubMsg::Prompt {
            spec: Box::new(StartSpec {
                settings,
                ..spec.clone()
            }),
            input: say(id),
            delivery: id.into(),
        };
        r.on_hub(msg, &tx);
        r.on_agent(thread, AgentOut::Status(ThreadStatus::Idle), Some(&tx));
        std::iter::from_fn(|| sent.try_recv().ok())
            .find_map(|cmd| {
                if let SessionCmd::Send { settings, .. } = cmd {
                    settings
                } else {
                    None
                }
            })
            .and_then(|s| s.model)
    };
    assert_eq!(asked(&mut r, model("its-default"), "d1"), None);
    assert_eq!(
        asked(&mut r, model("picked"), "d2").as_deref(),
        Some("picked")
    );
}
