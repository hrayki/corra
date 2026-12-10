use corra_hub::hub::{HubRef, Outbound};
use corra_proto::app::HubToApp;
use corra_proto::*;

fn open(dir: &std::path::Path) -> HubRef {
    corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        checkpoints: corra_hub::db::Checkpoints::Sqlite,
    })
    .unwrap()
    .state
    .hub
}

fn new_thread(hub: &HubRef) -> ThreadId {
    let p = hub
        .create_project(corra_hub::hub::NewProject {
            name: "p".into(),
            provider: Some("existing".into()),
            ..Default::default()
        })
        .unwrap();
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: None,
        session_id: None,
        cwd: "~".into(),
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
        worker: None,
    };
    hub.db.insert_thread(&t).unwrap();
    t.id
}

fn add(hub: &HubRef, thread: ThreadId, event: Event) -> i64 {
    hub.append(thread, None, now_ms(), event).unwrap();
    hub.db.thread(thread).unwrap().unwrap().last_seq
}

fn started(turn: &str, text: &str) -> Event {
    Event::TurnStarted {
        turn: turn.into(),
        input: vec![InputPart::Text { text: text.into() }],
        settings: AgentSettings::default(),
        cause: None,
    }
}

fn ended(turn: &str, outcome: TurnOutcome) -> Event {
    Event::TurnCompleted {
        turn: turn.into(),
        outcome,
        usage: None,
        error: None,
        anchor: None,
        resets_at: None,
    }
}

fn read_state(hub: &HubRef, thread: ThreadId) -> (i64, i64) {
    let t = hub.db.thread(thread).unwrap().unwrap();
    (t.last_reply_seq, t.seen_seq)
}

fn published(
    rx: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<Outbound>>,
) -> Vec<(i64, i64)> {
    let mut out = vec![];
    while let Ok(m) = rx.try_recv() {
        if let Outbound::All(HubToApp::Thread { thread }) = &*m {
            out.push((thread.last_reply_seq, thread.seen_seq));
        }
    }
    out
}

#[tokio::test]
async fn only_a_finished_reply_counts_and_what_was_seen_sticks() {
    let dir = tempfile::tempdir().unwrap();
    let hub = open(dir.path());
    let thread = new_thread(&hub);

    add(&hub, thread, started("t1", "fix the login"));
    let reply = add(&hub, thread, ended("t1", TurnOutcome::Completed));
    assert_eq!(read_state(&hub, thread), (reply, 0));

    add(
        &hub,
        thread,
        Event::Checkpoint {
            turn: "t1".into(),
            repos: vec![],
        },
    );
    add(
        &hub,
        thread,
        Event::Notice {
            level: NoticeLevel::Info,
            text: "Machine went to sleep".into(),
        },
    );
    add(
        &hub,
        thread,
        Event::SettingsChanged {
            settings: AgentSettings::default(),
        },
    );
    add(&hub, thread, started("t2", "and the logout"));
    add(&hub, thread, ended("t2", TurnOutcome::Interrupted));
    add(&hub, thread, started("t3", "again"));
    add(&hub, thread, ended("t3", TurnOutcome::Failed));
    corra_hub::schedule::quiet_turn(&hub, thread);
    add(&hub, thread, started("t4", corra_hub::schedule::COMPACT));
    let last = add(&hub, thread, ended("t4", TurnOutcome::Completed));
    assert!(last > reply + 8);
    assert_eq!(read_state(&hub, thread), (reply, 0));

    let mut rx = hub.apps.subscribe();
    hub.mark_seen(thread, reply).unwrap();
    assert_eq!(read_state(&hub, thread), (reply, reply));
    assert_eq!(published(&mut rx), [(reply, reply)]);

    hub.mark_seen(thread, reply - 1).unwrap();
    hub.mark_seen(thread, reply).unwrap();
    assert_eq!(read_state(&hub, thread), (reply, reply));
    assert_eq!(published(&mut rx), []);

    hub.mark_seen(thread, last + 50).unwrap();
    assert_eq!(read_state(&hub, thread), (reply, last));

    hub.mark_unread(thread).unwrap();
    assert_eq!(read_state(&hub, thread), (reply, reply - 1));
    assert_eq!(published(&mut rx), [(reply, last), (reply, reply - 1)]);

    add(&hub, thread, started("t5", "one more"));
    let next = add(&hub, thread, ended("t5", TurnOutcome::Completed));
    assert_eq!(read_state(&hub, thread), (next, reply - 1));
    hub.mark_seen(thread, next).unwrap();

    drop(rx);
    drop(hub);
    let hub = open(dir.path());
    assert_eq!(read_state(&hub, thread), (next, next));
}
