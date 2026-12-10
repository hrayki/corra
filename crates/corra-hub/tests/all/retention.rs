use corra_hub::hub::HubRef;
use corra_proto::*;

const DAY: i64 = 86_400_000;

fn hub(dir: &std::path::Path) -> HubRef {
    corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .unwrap()
    .state
    .hub
}

fn project(hub: &HubRef) -> ProjectId {
    project_named(hub, "p")
}

fn thread(hub: &HubRef, project: ProjectId, hidden_days_ago: Option<i64>, now: i64) -> ThreadId {
    let t = Thread {
        id: new_id(),
        project,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: None,
        session_id: Some("s".into()),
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
        hidden_at: hidden_days_ago.map(|d| now - d * DAY),
        started_by: None,
        worker: None,
    };
    hub.db().insert_thread(&t).unwrap();
    hub.db().update_thread(&t).unwrap();
    hub.append(
        t.id,
        None,
        now,
        Event::Notice {
            level: NoticeLevel::Info,
            text: "x".into(),
        },
    )
    .unwrap();
    hub.db().file_replace(t.id, "session.jsonl", b"{}").unwrap();
    hub.enqueue(t.id, vec![], None).unwrap();
    corra_hub::reminders::schedule(hub, t.id, now + 60_000, "look again", now).unwrap();
    t.id
}

fn gone(hub: &HubRef, t: ThreadId) -> bool {
    hub.db().thread(t).unwrap().is_none()
        && hub.db().events_after(t, 0, 10).unwrap().is_empty()
        && hub.db().file_sizes(t).unwrap().is_empty()
        && hub.queued(t).is_empty()
        && corra_hub::reminders::list(hub, t).unwrap().is_empty()
}

#[tokio::test]
async fn old_hidden_threads_go_with_their_files_and_the_rest_stay() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path());
    let p = project(&hub);
    let now = now_ms();
    let old = thread(&hub, p, Some(40), now);
    let recent = thread(&hub, p, Some(5), now);
    let visible = thread(&hub, p, None, now);
    let parent = thread(&hub, p, Some(40), now);
    for event in [
        Event::TurnStarted {
            turn: "t1".into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
        Event::TurnCompleted {
            turn: "t1".into(),
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
        },
    ] {
        hub.append(parent, None, now, event).unwrap();
    }
    let fork = hub.fork_thread(parent, None).await.unwrap().id;

    hub.change_setting(corra_proto::app::SettingChange::RetentionDays(Some(30)))
        .unwrap();
    assert_eq!(hub.sweep_hidden(now).await.unwrap(), 1);
    assert!(gone(&hub, old));
    for t in [recent, visible, parent] {
        assert!(hub.db().thread(t).unwrap().is_some());
        assert!(!hub.db().file_sizes(t).unwrap().is_empty());
    }
    assert!(hub.db().thread(fork).unwrap().is_some());

    let mut f = hub.db().thread(fork).unwrap().unwrap();
    f.session_id = Some("forked".into());
    hub.db().update_thread(&f).unwrap();
    assert_eq!(hub.sweep_hidden(now).await.unwrap(), 1);
    assert!(gone(&hub, parent));
}

#[tokio::test]
async fn the_trash_empties_after_30_days_unless_a_thread_is_pinned() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path());
    let p = project(&hub);
    let now = now_ms();
    let old = thread(&hub, p, Some(31), now);
    let recent = thread(&hub, p, Some(29), now);
    let visible = thread(&hub, p, None, now);
    let pinned = thread(&hub, p, Some(40), now);
    let mut t = hub.db().thread(pinned).unwrap().unwrap();
    t.pinned_at = Some(now - 50 * DAY);
    hub.db().update_thread(&t).unwrap();

    assert_eq!(hub.sweep_hidden(now).await.unwrap(), 1);
    assert!(gone(&hub, old));
    for t in [recent, visible, pinned] {
        assert!(hub.db().thread(t).unwrap().is_some());
        assert!(!hub.db().file_sizes(t).unwrap().is_empty());
    }
    assert!(hub.delete_thread(visible).await.is_err());
    assert!(hub.db().thread(visible).unwrap().is_some());
}

#[tokio::test]
async fn a_trash_set_to_never_keeps_everything() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path());
    let p = project(&hub);
    let now = now_ms();
    let old = thread(&hub, p, Some(400), now);

    hub.change_setting(corra_proto::app::SettingChange::RetentionDays(None))
        .unwrap();
    assert_eq!(hub.sweep_hidden(now).await.unwrap(), 0);
    assert!(hub.db().thread(old).unwrap().is_some());

    hub.change_setting(corra_proto::app::SettingChange::RetentionDays(Some(500)))
        .unwrap();
    assert_eq!(hub.sweep_hidden(now).await.unwrap(), 0);
    hub.change_setting(corra_proto::app::SettingChange::RetentionDays(Some(30)))
        .unwrap();
    assert_eq!(hub.sweep_hidden(now).await.unwrap(), 1);
    assert!(gone(&hub, old));
}

#[tokio::test]
async fn a_project_row_takes_its_threads_and_all_they_kept_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path());
    let p = project(&hub);
    let now = now_ms();
    let t = thread(&hub, p, None, now);
    let other = project_named(&hub, "q");
    let kept = thread(&hub, other, None, now);
    hub.db().delete_project(p).unwrap();
    assert!(gone(&hub, t));
    assert!(hub.db().thread(kept).unwrap().is_some());
    assert_eq!(hub.queued(kept).len(), 1);
}

fn project_named(hub: &HubRef, name: &str) -> ProjectId {
    hub.create_project(corra_hub::hub::NewProject {
        name: name.into(),
        provider: Some(EXISTING_PROVIDER.into()),
        ..Default::default()
    })
    .unwrap()
    .id
}
