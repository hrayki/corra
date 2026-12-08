use corra_proto::*;

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/old");
    for f in ["corra-v12.db", "master.key"] {
        let to = if f == "corra-v12.db" { "corra.db" } else { f };
        std::fs::copy(from.join(f), dir.path().join(to)).unwrap();
    }
    dir
}

fn open(dir: &std::path::Path) -> anyhow::Result<corra_hub::hub::HubRef> {
    Ok(corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
    })?
    .state
    .hub)
}

#[tokio::test]
async fn a_database_made_by_the_old_hub_opens_and_keeps_working() {
    let dir = fixture();
    let hub = open(dir.path()).unwrap();

    let p = hub.db.project_by_name("old").unwrap().unwrap();
    assert_eq!(p.repos[0].github.as_deref(), Some("o/r"));
    assert_eq!(p.setup.as_deref(), Some("corra"));
    assert_eq!(p.env, ["FOO"]);
    assert!(p.allow_main && p.trusted);
    assert_eq!(p.settings.permission_mode.as_deref(), Some("acceptEdits"));

    let threads = hub.db.threads().unwrap();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].title, "hello from the old hub");
    assert_eq!(threads[0].status, ThreadStatus::Error);
    let events = hub.db.events_after(threads[0].id, 0, 10).unwrap();
    assert!(matches!(
        &events[0].event,
        Event::Notice { text, .. } if text == "Couldn't start: laptop is offline"
    ));

    assert_eq!(
        hub.secrets.get("github.token").unwrap().as_deref(),
        Some("old-token")
    );
    assert_eq!(hub.secrets.get("env.FOO").unwrap().as_deref(), Some("bar"));
    assert_eq!(hub.db.machines().unwrap()[0].name, "laptop");

    let mut q = hub
        .create_project(corra_hub::hub::NewProject {
            name: "new".into(),
            provider: Some("existing".into()),
            ..Default::default()
        })
        .unwrap();
    q.allow_main = true;
    q.kind = Some("vm".into());
    hub.db.update_project(&q).unwrap();
    assert_eq!(p.kind, None);
    assert_eq!(hub.db.machines().unwrap()[0].kind, None);
    hub.db.file_replace(threads[0].id, "s.jsonl", b"x").unwrap();
    hub.remove_thread(threads[0].id).unwrap();
    assert!(hub.db.project_by_name("new").unwrap().unwrap().allow_main);
    drop(hub);
    let hub = open(dir.path()).unwrap();
    assert_eq!(
        hub.db
            .project_by_name("new")
            .unwrap()
            .unwrap()
            .kind
            .as_deref(),
        Some("vm")
    );
}

#[tokio::test]
async fn a_new_database_gets_the_whole_schema_and_opens_again() {
    let dir = tempfile::tempdir().unwrap();
    drop(open(dir.path()).unwrap());
    let hub = open(dir.path()).unwrap();
    hub.create_project(corra_hub::hub::NewProject {
        name: "p".into(),
        provider: Some("existing".into()),
        ..Default::default()
    })
    .unwrap();
    let v: i64 = rusqlite::Connection::open(dir.path().join("corra.db"))
        .unwrap()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(v, 15);
}

#[tokio::test]
async fn v13_started_by_and_follower_kv_migrate_into_thread_columns() {
    let dir = fixture();
    let parent = new_id();
    let follower = new_id();
    {
        let c = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
        let tid: String = c
            .query_row("SELECT id FROM threads LIMIT 1", [], |r| r.get(0))
            .unwrap();
        c.execute(
            "INSERT INTO kv(key, value) VALUES (?1, ?2)",
            rusqlite::params![format!("thread:{tid}:started_by"), parent.to_string()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO kv(key, value) VALUES (?1, ?2)",
            rusqlite::params![format!("thread:{tid}:follower"), follower.to_string()],
        )
        .unwrap();
    }
    let hub = open(dir.path()).unwrap();
    let t = hub.db.threads().unwrap().pop().unwrap();
    assert_eq!(t.started_by, Some(parent));
    assert_eq!(hub.follower(t.id), Some(follower));
    assert_eq!(hub.thread_kv(t.id, "started_by"), None);
    assert_eq!(hub.thread_kv(t.id, "follower"), None);
}

#[tokio::test]
async fn per_project_picks_become_one_pick_per_agent_from_the_project_used_last() {
    let dir = fixture();
    let recent = new_id();
    let stale = new_id();
    {
        let c = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
        let tid: String = c
            .query_row("SELECT id FROM threads LIMIT 1", [], |r| r.get(0))
            .unwrap();
        for (project, agent, updated_at) in [
            (recent, "claude", 3_000),
            (stale, "claude", 1_000),
            (stale, "antigravity", 2_000),
        ] {
            c.execute(
                "INSERT INTO threads(id, project, title, agent, machine, session_id, cwd, settings, status, last_seq, created_at, updated_at)
                 SELECT ?1, ?2, title, ?3, machine, NULL, cwd, settings, status, 0, created_at, ?4 FROM threads WHERE id = ?5",
                rusqlite::params![new_id().to_string(), project.to_string(), agent, updated_at, tid],
            )
            .unwrap();
        }
        for (project, agent, pick) in [
            (
                stale,
                "claude",
                r#"{"agent":"claude","model":"haiku","effort":"low"}"#,
            ),
            (
                recent,
                "claude",
                r#"{"agent":"claude","model":"opus","effort":"xhigh"}"#,
            ),
            (
                recent,
                "antigravity",
                r#"{"agent":"antigravity","model":"gemini-2.5-flash"}"#,
            ),
            (
                stale,
                "antigravity",
                r#"{"agent":"antigravity","model":"gemini-3-pro","effort":"high"}"#,
            ),
        ] {
            c.execute(
                "INSERT INTO kv(key, value) VALUES (?1, ?2)",
                rusqlite::params![format!("pick:{project}:{agent}"), pick],
            )
            .unwrap();
        }
    }
    let want = [
        AgentPick {
            agent: AgentKind::Claude,
            settings: AgentSettings {
                model: Some("opus".into()),
                effort: Some("xhigh".into()),
                permission_mode: None,
            },
        },
        AgentPick {
            agent: AgentKind::Antigravity,
            settings: AgentSettings {
                model: Some("gemini-3-pro".into()),
                effort: Some("high".into()),
                permission_mode: None,
            },
        },
    ];
    let hub = open(dir.path()).unwrap();
    assert_eq!(hub.picks(), want);
    assert_eq!(
        hub.db.kv_keys("pick:").unwrap(),
        ["pick:antigravity", "pick:claude"]
    );
    drop(hub);
    let hub = open(dir.path()).unwrap();
    assert_eq!(hub.picks(), want);
}

#[tokio::test]
async fn a_database_from_before_the_folded_schema_is_refused() {
    let dir = fixture();
    let c = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
    c.pragma_update(None, "user_version", 5).unwrap();
    drop(c);
    let err = open(dir.path()).err().unwrap().to_string();
    assert!(err.contains("schema version"), "{err}");
}

#[tokio::test]
async fn the_wrong_master_key_is_caught_at_start() {
    let dir = fixture();
    std::fs::write(
        dir.path().join("master.key"),
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
    )
    .unwrap();
    assert!(open(dir.path()).is_err());
}
