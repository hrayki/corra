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
