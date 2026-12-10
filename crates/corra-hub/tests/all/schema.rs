use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use corra_hub::db::{Db, NewMachine, SCHEMA_VERSION, schema_of};
use corra_hub::hub::{Hub, HubRef, NewProject};
use corra_hub::providers::Providers;
use corra_hub::secrets::Secrets;
use corra_hub::swarm::Worker;
use corra_hub::swarm::wake::Wake;
use corra_proto::*;
use serde_json::json;

fn old() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/old")
}

fn fixture_of(db: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(old().join(db), dir.path().join("corra.db")).unwrap();
    std::fs::copy(old().join("master.key"), dir.path().join("master.key")).unwrap();
    dir
}

fn fixture() -> tempfile::TempDir {
    fixture_of("corra-v12.db")
}

fn migrate(dir: &Path) -> HubRef {
    let db = Db::open(&dir.join("corra.db"), corra_hub::db::Checkpoints::Sqlite).unwrap();
    let secrets = Secrets::open(db.clone(), dir).unwrap();
    Hub::new(
        db,
        Providers::new("http://127.0.0.1:1".into()),
        secrets,
        dir.to_path_buf(),
    )
}

fn old_databases() -> Vec<(i64, String)> {
    let mut out: Vec<(i64, String)> = std::fs::read_dir(old())
        .unwrap()
        .filter_map(|e| {
            let name = e.unwrap().file_name().into_string().ok()?;
            let v = name
                .strip_prefix("corra-v")?
                .strip_suffix(".db")?
                .parse()
                .ok()?;
            Some((v, name))
        })
        .collect();
    out.sort();
    out
}

fn row_counts(path: &Path) -> BTreeMap<String, i64> {
    let c = rusqlite::Connection::open(path).unwrap();
    let tables: Vec<String> = c
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name != 'kv'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    tables
        .into_iter()
        .map(|t| {
            let n = c
                .query_row(&format!("SELECT COUNT(*) FROM \"{t}\""), [], |r| r.get(0))
                .unwrap();
            (t, n)
        })
        .collect()
}

fn machine_ids(path: &Path) -> Vec<MachineId> {
    let c = rusqlite::Connection::open(path).unwrap();
    c.prepare("SELECT id FROM machines")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|id| id.unwrap().parse().unwrap())
        .collect()
}

#[test]
fn the_current_schema_version_has_a_database_made_at_it() {
    let name = format!("corra-v{SCHEMA_VERSION}.db");
    let make = "run `cargo test -p corra-hub --test all make_the_schema_fixture -- --ignored` and commit it";
    assert!(
        old().join(&name).exists(),
        "tests/old/{name} is missing. Each schema version keeps a database its hub made, so the next migration is tested on real rows: {make}"
    );
    let dir = fixture_of(&name);
    assert_eq!(
        schema_of(&dir.path().join("corra.db")).unwrap(),
        Some(SCHEMA_VERSION),
        "tests/old/{name} isn't at schema version {SCHEMA_VERSION}: {make}"
    );
}

#[tokio::test]
async fn every_old_database_migrates_to_the_current_schema_and_keeps_its_rows() {
    let olds = old_databases();
    assert!(olds.len() >= 2, "{olds:?}");
    for (version, name) in olds {
        let dir = fixture_of(&name);
        let path = dir.path().join("corra.db");
        assert_eq!(schema_of(&path).unwrap(), Some(version), "{name}");
        let before = row_counts(&path);
        let hub = migrate(dir.path());
        assert_eq!(schema_of(&path).unwrap(), Some(SCHEMA_VERSION), "{name}");
        let after = row_counts(&path);
        for (table, n) in &before {
            assert_eq!(after.get(table), Some(n), "{name}: rows of {table}");
        }
        assert_eq!(
            hub.db.projects().unwrap().len() as i64,
            after["projects"],
            "{name}"
        );
        let threads = hub.db.threads().unwrap();
        assert_eq!(threads.len() as i64, after["threads"], "{name}");
        let events: usize = threads
            .iter()
            .map(|t| hub.db.events_after(t.id, 0, i64::MAX).unwrap().len())
            .sum();
        assert_eq!(events as i64, after["events"], "{name}");
        for id in machine_ids(&path) {
            assert!(
                hub.db.machine(id).unwrap().is_some(),
                "{name}: machine {id}"
            );
        }
        for secret in hub.secrets.names().unwrap() {
            assert!(
                hub.secrets.get(&secret).unwrap().is_some(),
                "{name}: secret {secret}"
            );
        }
    }
}

fn thread(hub: &HubRef, project: ProjectId, machine: Option<MachineId>, title: &str) -> Thread {
    let t = Thread {
        id: new_id(),
        project,
        title: title.into(),
        agent: AgentKind::Claude,
        machine,
        session_id: Some(format!("session-{title}").replace(' ', "-")),
        cwd: "~/projects/fixture".into(),
        settings: AgentSettings {
            model: Some("opus".into()),
            ..Default::default()
        },
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 1_764_000_000_000,
        updated_at: 1_764_000_000_000,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        worker: None,
    };
    hub.db.insert_thread(&t).unwrap();
    t
}

fn fixture_project(hub: &HubRef) -> Project {
    hub.secrets
        .set("github.token", "fixture-github-token")
        .unwrap();
    hub.secrets.set("env.FOO", "bar").unwrap();
    hub.set_pick(
        AgentKind::Claude,
        &AgentSettings {
            model: Some("opus".into()),
            effort: Some("high".into()),
            permission_mode: None,
        },
    )
    .unwrap();
    hub.create_project(NewProject {
        name: "fixture".into(),
        repos: vec!["o/r".into()],
        provider: Some("modal".into()),
        kind: Some("vm".into()),
        size: Some("4x8".into()),
        setup: Some("corra".into()),
        env: vec!["FOO".into()],
        permission_mode: Some("acceptEdits".into()),
        allow_main: true,
        trusted: true,
        ..Default::default()
    })
    .unwrap()
}

fn fixture_machines(hub: &HubRef, project: ProjectId) -> (Machine, Machine) {
    let laptop = hub
        .db
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            token_hash: "fixture-token-hash-1".into(),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .unwrap();
    let sleeper = hub
        .db
        .insert_machine(NewMachine {
            name: "sleeper".into(),
            provider: "modal".into(),
            project: Some(project),
            size: "4x8".into(),
            token_hash: "fixture-token-hash-2".into(),
            provider_ref: Some("sb-fixture".into()),
            status: MachineStatus::Asleep,
            kind: Some("vm".into()),
        })
        .unwrap();
    hub.db
        .set_machine_sleep_ref(sleeper.id, Some("im-fixture"))
        .unwrap();
    (laptop, sleeper)
}

fn fixture_swarm(hub: &HubRef, lead: &Thread, worker: &Thread) {
    hub.db.set_started_by(worker.id, lead.id).unwrap();
    hub.db.set_follower(worker.id, Some(lead.id)).unwrap();
    let swarm = hub
        .db
        .open_or_start_swarm(lead.id, "swarm-fixture", 1_764_000_000_000)
        .unwrap();
    hub.db
        .insert_worker(
            &Worker {
                thread: worker.id,
                info: SwarmWorker {
                    swarm,
                    role: "builder".into(),
                    workspace: Workspace::Worktree,
                    branch: Some("swarm/fixture/builder".into()),
                    worktree: Some("~/worktrees/builder".into()),
                    finished: false,
                },
                batch: "batch-fixture".into(),
                wake: Wake::Batch,
                outcome: None,
                error: None,
                summary: None,
            },
            1_764_000_000_000,
        )
        .unwrap();
}

fn fixture_turns(hub: &HubRef, lead: &Thread, worker: &Thread) {
    let started = |turn: &str, text: &str| Event::TurnStarted {
        turn: turn.into(),
        input: vec![InputPart::Text { text: text.into() }],
        settings: AgentSettings {
            model: Some("opus".into()),
            ..Default::default()
        },
        cause: None,
    };
    let notice = serde_json::from_value(
        json!({ "kind": "notice", "level": "info", "text": "started a swarm" }),
    )
    .unwrap();
    let completed = Event::TurnCompleted {
        turn: "t1".into(),
        outcome: TurnOutcome::Completed,
        usage: Some(Usage {
            input_tokens: 1_200,
            output_tokens: 300,
            cache_read_tokens: 5_000,
            cache_write_tokens: 400,
            cost_usd: Some(0.0125),
            duration_ms: Some(4_000),
            ..Default::default()
        }),
        error: None,
        anchor: None,
        resets_at: None,
    };
    for (i, (thread, event)) in [
        (lead.id, started("t1", "split the fixture work")),
        (lead.id, notice),
        (lead.id, completed),
        (worker.id, started("w1", "build it")),
    ]
    .into_iter()
    .enumerate()
    {
        hub.append(thread, None, 1_764_000_001_000 + i as i64, event)
            .unwrap();
    }
}

#[tokio::test]
#[ignore]
async fn make_the_schema_fixture() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(old().join("master.key"), dir.path().join("master.key")).unwrap();
    let hub = migrate(dir.path());
    let p = fixture_project(&hub);
    let (laptop, sleeper) = fixture_machines(&hub, p.id);
    let lead = thread(&hub, p.id, Some(sleeper.id), "lead the fixture work");
    let worker = thread(&hub, p.id, Some(sleeper.id), "build the fixture");
    let mut done = thread(&hub, p.id, Some(laptop.id), "an old settled thread");
    done.settled_at = Some(1_764_000_100_000);
    done.pinned_at = Some(1_764_000_050_000);
    hub.db.update_thread(&done).unwrap();
    fixture_swarm(&hub, &lead, &worker);
    fixture_turns(&hub, &lead, &worker);
    hub.db.file_replace(lead.id, "s.jsonl", b"{}\n").unwrap();
    drop(hub.ask_push(
        lead.id,
        "t1",
        &json!({ "branch": "main" }),
        "fixture-push",
        "main",
    ));
    corra_hub::reminders::schedule(
        &hub,
        lead.id,
        4_102_531_200_000,
        "check on the builder",
        4_102_444_800_000,
    )
    .unwrap();

    let out = old().join(format!("corra-v{SCHEMA_VERSION}.db"));
    if out.exists() {
        std::fs::remove_file(&out).unwrap();
    }
    hub.db.snapshot_to(&out).unwrap();
}

#[tokio::test]
async fn a_database_made_at_v18_keeps_every_kind_of_row() {
    let dir = fixture_of("corra-v18.db");
    let hub = migrate(dir.path());

    let p = hub.db.project_by_name("fixture").unwrap().unwrap();
    assert_eq!(p.provider, "modal");
    assert_eq!((p.kind.as_deref(), p.size.as_str()), (Some("vm"), "4x8"));
    assert_eq!(p.repos[0].github.as_deref(), Some("o/r"));
    assert_eq!(
        (p.setup.as_deref(), p.env.as_slice()),
        (Some("corra"), &["FOO".to_string()][..])
    );
    assert!(p.allow_main && p.trusted);
    assert_eq!(p.settings.permission_mode.as_deref(), Some("acceptEdits"));

    let machines = hub.db.machines().unwrap();
    let laptop = machines.iter().find(|m| m.name == "laptop").unwrap();
    assert_eq!(laptop.provider, EXISTING_PROVIDER);
    let sleeper = machines.iter().find(|m| m.name == "sleeper").unwrap();
    assert_eq!(
        (sleeper.status, sleeper.kind.as_deref()),
        (MachineStatus::Asleep, Some("vm"))
    );
    assert_eq!(
        hub.db.machine_sleep_ref(sleeper.id).unwrap().as_deref(),
        Some("im-fixture")
    );

    let threads = hub.db.threads().unwrap();
    let by_title = |title: &str| threads.iter().find(|t| t.title == title).unwrap().clone();
    let lead = by_title("lead the fixture work");
    let worker = by_title("build the fixture");
    let done = by_title("an old settled thread");
    assert!(done.settled_at.is_some() && done.pinned_at.is_some());
    assert_eq!(worker.started_by, Some(lead.id));
    assert_eq!(hub.follower(worker.id), Some(lead.id));
    assert_eq!(
        hub.db.open_swarm(lead.id).unwrap().as_deref(),
        Some("swarm-fixture")
    );
    let w = hub.db.worker(worker.id).unwrap().unwrap();
    assert_eq!((w.info.role.as_str(), w.wake), ("builder", Wake::Batch));
    assert_eq!(lead.last_reply_seq, 3);

    let events = hub.db.events_after(lead.id, 0, 100).unwrap();
    let asked = events
        .iter()
        .find_map(|e| {
            if let Event::Request { id, .. } = &e.event {
                Some(id.clone())
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(hub.approval(&asked).unwrap().action, "git.push");
    assert!(events.iter().any(|e| matches!(
        &e.event,
        Event::Notice { text, .. } if text == "started a swarm"
    )));
    let reminders = corra_hub::reminders::all(&hub).unwrap();
    assert_eq!(reminders.len(), 1);
    assert_eq!(reminders[0].message, "check on the builder");
    assert_eq!(
        hub.db.file_read(lead.id, "s.jsonl").unwrap().as_deref(),
        Some(&b"{}\n"[..])
    );
    let tokens: i64 = rusqlite::Connection::open(dir.path().join("corra.db"))
        .unwrap()
        .query_row("SELECT SUM(input_tokens) FROM usage_turns", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(tokens, 1_200);
    assert_eq!(hub.picks()[0].settings.effort.as_deref(), Some("high"));
    assert_eq!(
        hub.secrets.get("github.token").unwrap().as_deref(),
        Some("fixture-github-token")
    );
    drop(hub);
    open(dir.path()).unwrap();
}

fn open(dir: &std::path::Path) -> anyhow::Result<corra_hub::hub::HubRef> {
    Ok(corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        checkpoints: corra_hub::db::Checkpoints::Sqlite,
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
            provider: Some(EXISTING_PROVIDER.into()),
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
        provider: Some(EXISTING_PROVIDER.into()),
        ..Default::default()
    })
    .unwrap();
    let v: i64 = rusqlite::Connection::open(dir.path().join("corra.db"))
        .unwrap()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(v, 18);
}

#[tokio::test]
async fn an_old_database_gets_the_swarm_tables_and_its_threads_stay_plain() {
    let dir = fixture();
    let hub = open(dir.path()).unwrap();
    let t = hub.db.threads().unwrap().pop().unwrap();
    assert_eq!(t.worker, None);
    let swarm = hub.db.open_or_start_swarm(t.id, "s1", 1).unwrap();
    assert_eq!(hub.db.open_or_start_swarm(t.id, "s2", 2).unwrap(), swarm);
    hub.db.finish_swarm(&swarm, 3).unwrap();
    assert_eq!(hub.db.open_swarm(t.id).unwrap(), None);
    assert_eq!(hub.db.open_or_start_swarm(t.id, "s3", 4).unwrap(), "s3");
    drop(hub);
    let hub = open(dir.path()).unwrap();
    assert_eq!(hub.db.open_swarm(t.id).unwrap().as_deref(), Some("s3"));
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
async fn threads_from_before_replies_were_tracked_open_as_already_read() {
    let dir = fixture();
    let stopped = new_id();
    let (replied, reply_seq) = {
        let c = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
        let (tid, last): (String, i64) = c
            .query_row("SELECT id, last_seq FROM threads LIMIT 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        let put = |thread: &str, seq: i64, event: Event| {
            let data = serde_json::to_value(&event).unwrap();
            c.execute(
                "INSERT INTO events(thread, seq, ts, kind, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    thread,
                    seq,
                    1_764_000_000_000 + seq,
                    data["kind"].as_str().unwrap(),
                    data.to_string()
                ],
            )
            .unwrap();
        };
        let started = |turn: &str| Event::TurnStarted {
            turn: turn.into(),
            input: vec![InputPart::Text {
                text: "fix the login".into(),
            }],
            settings: AgentSettings::default(),
            cause: None,
        };
        let ended = |turn: &str, outcome| Event::TurnCompleted {
            turn: turn.into(),
            outcome,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
        };
        put(&tid, last + 1, started("t1"));
        put(&tid, last + 2, ended("t1", TurnOutcome::Completed));
        put(&tid, last + 3, started("t2"));
        put(&tid, last + 4, ended("t2", TurnOutcome::Completed));
        put(
            &tid,
            last + 5,
            Event::Checkpoint {
                turn: "t2".into(),
                repos: vec![],
            },
        );
        put(&tid, last + 6, started("t3"));
        put(&tid, last + 7, ended("t3", TurnOutcome::Interrupted));
        c.execute(
            "UPDATE threads SET last_seq = ?2, status = 'idle' WHERE id = ?1",
            rusqlite::params![tid, last + 7],
        )
        .unwrap();
        c.execute(
            "INSERT INTO threads(id, project, title, agent, cwd, settings, status, last_seq, created_at, updated_at)
             SELECT ?1, project, 'stopped', agent, cwd, settings, 'idle', 2, created_at, updated_at FROM threads WHERE id = ?2",
            rusqlite::params![stopped.to_string(), tid],
        )
        .unwrap();
        put(&stopped.to_string(), 1, started("s1"));
        put(
            &stopped.to_string(),
            2,
            ended("s1", TurnOutcome::Interrupted),
        );
        (tid.parse::<ThreadId>().unwrap(), last + 4)
    };

    let hub = open(dir.path()).unwrap();
    let t = hub.db.thread(replied).unwrap().unwrap();
    assert_eq!((t.last_reply_seq, t.seen_seq), (reply_seq, reply_seq));
    assert_eq!(t.last_seq, reply_seq + 3);
    let s = hub.db.thread(stopped).unwrap().unwrap();
    assert_eq!((s.last_reply_seq, s.seen_seq), (0, 0));

    hub.append(
        replied,
        None,
        now_ms(),
        Event::TurnStarted {
            turn: "t4".into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
    )
    .unwrap();
    hub.append(
        replied,
        None,
        now_ms(),
        Event::TurnCompleted {
            turn: "t4".into(),
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
        },
    )
    .unwrap();
    let t = hub.db.thread(replied).unwrap().unwrap();
    assert_eq!((t.last_reply_seq, t.seen_seq), (reply_seq + 5, reply_seq));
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
