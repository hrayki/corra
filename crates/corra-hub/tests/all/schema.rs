use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use corra_hub::blobs::sha256_hex;
use corra_hub::db::{Db, NewMachine, SCHEMA_VERSION, schema_of};
use corra_hub::hub::{Hub, HubRef, NewProject};
use corra_hub::providers::Providers;
use corra_hub::secrets::Secrets;
use corra_proto::*;
use serde_json::json;

pub fn old() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/old")
}

pub fn fixture_of(db: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(old().join(db), dir.path().join("corra.db")).unwrap();
    std::fs::copy(old().join("master.key"), dir.path().join("master.key")).unwrap();
    copy_tree(
        &old().join(db.replace(".db", ".blobs")),
        &dir.path().join("blobs"),
    );
    dir
}

fn copy_tree(from: &Path, to: &Path) {
    let Ok(entries) = std::fs::read_dir(from) else {
        return;
    };
    std::fs::create_dir_all(to).unwrap();
    for e in entries {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &to.join(e.file_name()));
        } else {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

fn fixture() -> tempfile::TempDir {
    fixture_of("corra-v18.db")
}

pub async fn migrate(dir: &Path) -> HubRef {
    migrate_with(dir, corra_hub::blobs::Store::new(dir, None)).await
}

pub async fn migrate_with(dir: &Path, store: corra_hub::blobs::Store) -> HubRef {
    let db = Db::open(&dir.join("corra.db"), corra_hub::db::Checkpoints::Sqlite).unwrap();
    let secrets = Secrets::open(db.clone(), dir).await.unwrap();
    Hub::new(
        db,
        Providers::new("http://127.0.0.1:1".into()),
        secrets,
        dir.to_path_buf(),
        store,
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

async fn computers_without_a_project(path: &Path) -> i64 {
    let c = rusqlite::Connection::open(path).unwrap();
    let has = async |column: &str| -> bool {
        c.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('projects') WHERE name = ?1",
            [column],
            |r| r.get(0),
        )
        .unwrap()
    };
    let linked = if has("computer").await {
        return 0;
    } else if has("personal_machine").await {
        "SELECT personal_machine FROM projects WHERE personal_machine IS NOT NULL"
    } else {
        "SELECT value FROM kv WHERE key LIKE 'personal_project_owner:%'"
    };
    c.query_row(
        &format!(
            "SELECT COUNT(*) FROM machines WHERE provider = ?1 AND status NOT IN ('destroying', 'destroyed') AND id NOT IN ({linked})"
        ),
        [EXISTING_PROVIDER],
        |r| r.get(0),
    )
    .unwrap()
}

fn seeded_prices(path: &Path) -> i64 {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM model_prices WHERE provider = ?1",
            [corra_hub::model_prices::SEED],
            |r| r.get(0),
        )
        .unwrap()
}

fn secret_names(path: &Path) -> Vec<String> {
    let c = rusqlite::Connection::open(path).unwrap();
    let sql = if table_exists(&c, "secrets") {
        "SELECT name FROM secrets"
    } else {
        "SELECT substr(key, 8) FROM kv WHERE key >= 'secret:' AND key < 'secret;'"
    };
    c.prepare(sql)
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn github_keys(path: &Path) -> usize {
    secret_names(path)
        .iter()
        .filter(|n| *n == "github.token" || *n == "github.oauth")
        .count()
}

fn table_exists(c: &rusqlite::Connection, name: &str) -> bool {
    c.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        > 0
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
    assert!(!olds.is_empty(), "{olds:?}");
    for (version, name) in olds {
        let dir = fixture_of(&name);
        let path = dir.path().join("corra.db");
        assert_eq!(schema_of(&path).unwrap(), Some(version), "{name}");
        let mut before = row_counts(&path);
        let computers_alone = computers_without_a_project(&path).await;
        let cloud_keys = Providers::new("http://127.0.0.1:1".into()).key_names();
        let known = |n: &str| corra_hub::keys::kind_of(n, &cloud_keys).is_some();
        let kept: Vec<String> = secret_names(&path)
            .into_iter()
            .filter(|n| known(n) && !(version < 31 && n == corra_hub::keys::GITHUB_SIGN_IN))
            .filter(|n| !n.starts_with("machine_token.") && n != corra_hub::keys::KEY_CHECK)
            .collect();
        before.remove("secrets");
        before.remove("swarms");
        let workers = before.remove("swarm_workers");
        let hub = migrate(dir.path()).await;
        assert_eq!(schema_of(&path).unwrap(), Some(SCHEMA_VERSION), "{name}");
        let after = row_counts(&path);
        *before.get_mut("projects").unwrap() += computers_alone;
        if version < 42
            && let Some(prices) = before.get_mut("model_prices")
        {
            *prices += seeded_prices(&path);
        }
        if let Some(moving) = before.get_mut("moving").filter(|_| version < 44) {
            *moving = after["threads"];
        }
        for (table, n) in &before {
            assert_eq!(after.get(table), Some(n), "{name}: rows of {table}");
        }
        assert_eq!(
            hub.db().projects().await.unwrap().len() as i64,
            after["projects"],
            "{name}"
        );
        let threads = hub.db().threads().await.unwrap();
        assert_eq!(threads.len() as i64, after["threads"], "{name}");
        if let Some(workers) = workers {
            let nested = threads.iter().filter(|t| t.nested).count() as i64;
            assert_eq!(
                nested, workers,
                "{name}: swarm workers nested under their lead"
            );
        }
        let mut events = 0;
        for t in &threads {
            for e in hub.db().events_after(t.id, 0, i64::MAX).await.unwrap() {
                for image in e.event.images() {
                    for (sha, size) in image.blobs() {
                        assert_eq!(hub.blob(&sha).await.unwrap().len() as u64, size, "{name}");
                    }
                }
                events += 1;
            }
            for f in hub.session_files(t.id).await.unwrap() {
                let bytes = super::session_files::read_file(&hub, t.id, &f.path).await;
                assert_eq!(bytes.map(|b| b.len() as u64), Some(f.size), "{name}");
            }
        }
        assert_eq!(events as i64, after["events"], "{name}");
        for id in machine_ids(&path) {
            assert!(
                hub.db().machine(id).await.unwrap().is_some(),
                "{name}: machine {id}"
            );
        }
        let names = hub.secrets().names().await.unwrap();
        for secret in &kept {
            assert!(names.contains(secret), "{name}: kept {secret}");
        }
        for secret in names {
            assert!(known(&secret), "{name}: dropped {secret}");
            assert!(
                hub.secrets().get(&secret).await.unwrap().is_some(),
                "{name}: secret {secret}"
            );
        }
    }
}

async fn thread(
    hub: &HubRef,
    project: ProjectId,
    machine: Option<MachineId>,
    title: &str,
) -> Thread {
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
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    t
}

async fn fixture_project(hub: &HubRef) -> Project {
    hub.secrets()
        .set("exa.api_key", "fixture-exa-key")
        .await
        .unwrap();
    crate::sign_in_to_github(hub, "fixture-github-sign-in").await;
    hub.secrets().set("env.FOO", "bar").await.unwrap();
    hub.set_pick(
        AgentKind::Claude,
        &AgentSettings {
            model: Some("opus".into()),
            effort: Some("high".into()),
            permission_mode: None,
        },
    )
    .await
    .unwrap();
    hub.create_project(NewProject {
        name: "fixture".into(),
        repos: vec!["o/r".into()],
        provider: Some("modal".into()),
        kind: Some("vm".into()),
        size: Some("4x8".into()),
        rules: "Run the checks before pushing.".into(),
        tools: vec!["node@22".into(), "go@latest".into()],
        packages: vec!["ffmpeg".into()],
        script: "cargo fetch\n".into(),
        env: vec!["FOO".into()],
        permission_mode: Some("acceptEdits".into()),
        allow_main: true,
        trusted: true,
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn fixture_machines(hub: &HubRef, project: ProjectId) -> (Machine, Machine) {
    let laptop = hub
        .db()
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
        .await
        .unwrap();
    let sleeper = hub
        .db()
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
        .await
        .unwrap();
    hub.db()
        .set_machine_sleep_ref(sleeper.id, Some("im-fixture"))
        .await
        .unwrap();
    (laptop, sleeper)
}

async fn fixture_nested(hub: &HubRef, lead: &Thread, worker: &Thread) {
    let row = Thread {
        started_by: Some(lead.id),
        nested: true,
        worktree: Some(Worktree {
            path: "~/worktrees/builder".into(),
            branch: "corra/builder".into(),
        }),
        ..worker.clone()
    };
    hub.db().delete_thread(worker.id).await.unwrap();
    hub.db().insert_thread(&row).await.unwrap();
    hub.wait_on(lead.id, vec![worker.id]).await.unwrap();
}

async fn fixture_turns(hub: &HubRef, lead: &Thread, worker: &Thread) {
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
        summary: None,
    };
    let listed = Event::ItemCompleted {
        turn: "t1".into(),
        item: Item {
            id: "call-1".into(),
            parent: None,
            body: ItemBody::ToolCall {
                name: "corra.threads_list".into(),
                input: json!({ "project": "fixture" }),
                output: None,
                status: ToolStatus::Completed,
                subagent: None,
            },
        },
    };
    for (i, (thread, event)) in [
        (lead.id, started("t1", "split the fixture work")),
        (lead.id, listed),
        (lead.id, notice),
        (lead.id, completed),
        (worker.id, started("w1", "build it")),
    ]
    .into_iter()
    .enumerate()
    {
        hub.append(thread, None, 1_764_000_001_000 + i as i64, event)
            .await
            .unwrap();
    }
}

async fn fixture_thread_records(hub: &HubRef, lead: &Thread, worker: &Thread) {
    hub.enqueue(
        lead.id,
        vec![InputPart::Text {
            text: "after this".into(),
        }],
        Some("queued-fixture".into()),
    )
    .await
    .unwrap();
    hub.note_sent(lead.id).await;
    hub.set_resume_at(worker.id, "msg-fixture").await.unwrap();
    hub.fork_thread(lead.id, None).await.unwrap();
    corra_hub::schedule::plan_continue(hub, lead.id, 4_102_444_800_000).await;
    corra_hub::schedule::note_cache_use(hub, lead.id, 150_000, 1_764_000_003_000).await;
}

async fn fixture_machine_records(hub: &HubRef, p: &Project, laptop: &Machine, lead: &Thread) {
    hub.set_machine_prefs(
        laptop.id,
        corra_hub::hub::MachinePrefs {
            use_hub_logins: true,
            apply_setup: false,
        },
    )
    .await
    .unwrap();
    hub.computer_project(laptop.id).await.unwrap();
    hub.save_project_setup_log(
        p.id,
        &SetupLog {
            ok: true,
            at: 1_764_000_004_000,
            log: "installed".into(),
        },
    )
    .await;
    let temporary = hub
        .db()
        .insert_machine(NewMachine {
            name: "temporary".into(),
            provider: "modal".into(),
            project: Some(p.id),
            size: "4x8".into(),
            token_hash: "fixture-token-hash-3".into(),
            provider_ref: Some("sb-temporary".into()),
            status: MachineStatus::Connected,
            kind: Some("vm".into()),
        })
        .await
        .unwrap();
    hub.set_ephemeral(
        temporary.id,
        &corra_hub::hub::EphemeralMachine {
            thread: lead.id,
            expires_at: 4_102_444_800_000,
        },
    )
    .await
    .unwrap();
    hub.db()
        .set_machine_awake(temporary.id, Some(1_764_000_005_000))
        .await
        .unwrap();
}

async fn fixture_hub_records(hub: &HubRef) {
    let token = corra_hub::auth::create_device_session(hub.db(), "fixture phone")
        .await
        .unwrap();
    corra_hub::notify::subscribe(
        hub,
        &corra_hub::hub::hash_token(&token),
        &corra_hub::notify::Device::default(),
        "https://push.example.com/fixture",
        &corra_hub::webpush::b64(&[4; 65]),
        &corra_hub::webpush::b64(&[1; 16]),
    )
    .await
    .unwrap();
    hub.save_env(None, "Fixture key", "FIXTURE_KEY", Some("fixture"))
        .await
        .unwrap();
    hub.set_skill(
        "review",
        vec![corra_proto::app::SkillFile {
            path: "SKILL.md".into(),
            data: "LS0tCm5hbWU6IHJldmlldwotLS0K".into(),
            executable: false,
        }],
    )
    .await
    .unwrap();
    for change in [
        corra_proto::app::SettingChange::AgentRules("Answer plainly.".into()),
        corra_proto::app::SettingChange::GitIdentity {
            name: "Fixture".into(),
            email: "fixture@example.com".into(),
        },
    ] {
        hub.change_setting(change).await.unwrap();
    }
    assert!(hub.first_send("fixture-send").await);
    corra_hub::usage::ingest_usage(
        hub,
        AgentUsage {
            source: None,
            agent: AgentKind::Claude,
            updated_at: 1_764_000_000_000,
            windows: vec![],
            error: None,
            refreshable: false,
            complete: false,
        },
    )
    .await;
}

#[tokio::test]
#[ignore]
async fn make_the_schema_fixture() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(old().join("master.key"), dir.path().join("master.key")).unwrap();
    let hub = migrate(dir.path()).await;
    let p = fixture_project(&hub).await;
    let (laptop, sleeper) = fixture_machines(&hub, p.id).await;
    let lead = thread(&hub, p.id, Some(sleeper.id), "lead the fixture work").await;
    let worker = thread(&hub, p.id, Some(sleeper.id), "build the fixture").await;
    let mut done = thread(&hub, p.id, Some(laptop.id), "an old settled thread").await;
    done.settled_at = Some(1_764_000_100_000);
    done.pinned_at = Some(1_764_000_050_000);
    let row = done.clone();
    hub.db()
        .modify_thread(done.id, move |t| {
            *t = row;
            true
        })
        .await
        .unwrap();
    fixture_nested(&hub, &lead, &worker).await;
    fixture_turns(&hub, &lead, &worker).await;
    let shot = b"\x89PNG\r\n\x1a\nthe fixture's screenshot".to_vec();
    let thumb = b"\xff\xd8\xffthe fixture's thumbnail".to_vec();
    let (shot_sha, thumb_sha) = (sha256_hex(&shot), sha256_hex(&thumb));
    for (sha, bytes) in [(&shot_sha, &shot), (&thumb_sha, &thumb)] {
        hub.put_image_blob(sha, bytes.clone().into()).await.unwrap();
    }
    hub.append(
        lead.id,
        None,
        1_764_000_000_500,
        Event::ItemCompleted {
            turn: "t1".into(),
            item: serde_json::from_value(json!({
                "id": "t1:shot",
                "type": "user_message",
                "content": [{
                    "type": "stored_image",
                    "media_type": "image/png",
                    "sha256": shot_sha,
                    "size": shot.len(),
                    "name": "shot.png",
                    "width": 1600,
                    "height": 900,
                    "path": "~/shots/shot.png",
                    "thumb": { "media_type": "image/jpeg", "sha256": thumb_sha, "size": thumb.len() },
                }],
            }))
            .unwrap(),
        },
    )
    .await
    .unwrap();
    super::session_files::save_file(&hub, lead.id, "s.jsonl", b"{}\n").await;
    drop(
        hub.push_answer("fixture-push", "main", async {
            Some((lead.id, "t1".to_string(), json!({ "branch": "main" })))
        })
        .await,
    );
    corra_hub::reminders::schedule(
        &hub,
        lead.id,
        4_102_531_200_000,
        "check on the builder",
        4_102_444_800_000,
    )
    .await
    .unwrap();
    fixture_thread_records(&hub, &lead, &worker).await;
    let away = thread(&hub, p.id, Some(laptop.id), "a message for the laptop").await;
    hub.send(
        away.id,
        vec![InputPart::Text {
            text: "when you're back".into(),
        }],
        None,
        false,
    )
    .await
    .unwrap();
    assert_eq!(hub.queued(away.id).await[0].waits_for, Some(laptop.id));
    fixture_machine_records(&hub, &p, &laptop, &lead).await;
    fixture_hub_records(&hub).await;
    for change in [
        corra_proto::app::SettingChange::RetentionDays(Some(10)),
        corra_proto::app::SettingChange::AutoCompactWindow(corra_proto::app::AutoCompact::Tokens(
            600_000,
        )),
        corra_proto::app::SettingChange::Notify(corra_proto::app::NotifyKinds {
            needs: true,
            done: false,
            failed: true,
        }),
    ] {
        hub.change_setting(change).await.unwrap();
    }

    let out = old().join(format!("corra-v{SCHEMA_VERSION}.db"));
    if out.exists() {
        std::fs::remove_file(&out).unwrap();
    }
    let blobs = old().join(format!("corra-v{SCHEMA_VERSION}.blobs"));
    if blobs.exists() {
        std::fs::remove_dir_all(&blobs).unwrap();
    }
    copy_tree(&dir.path().join("blobs"), &blobs);
    rusqlite::Connection::open(dir.path().join("corra.db"))
        .unwrap()
        .execute("VACUUM INTO ?1", [out.to_string_lossy().to_string()])
        .unwrap();
}

#[tokio::test]
async fn a_database_made_at_v18_keeps_every_kind_of_row() {
    let dir = fixture_of("corra-v18.db");
    let hub = migrate(dir.path()).await;

    let p = hub.db().project_by_name("fixture").await.unwrap().unwrap();
    assert_eq!(p.provider, "modal");
    assert_eq!((p.kind.as_deref(), p.size.as_str()), (Some("vm"), "4x8"));
    assert_eq!(p.repos[0].github.as_deref(), Some("o/r"));
    assert_eq!(p.env, ["FOO"]);
    assert!(p.allow_main && p.trusted);
    assert_eq!(p.settings.permission_mode.as_deref(), Some("acceptEdits"));

    let machines = hub.db().machines().await.unwrap();
    let laptop = machines.iter().find(|m| m.name == "laptop").unwrap();
    assert_eq!(laptop.provider, EXISTING_PROVIDER);
    let sleeper = machines.iter().find(|m| m.name == "sleeper").unwrap();
    assert_eq!(
        (sleeper.status, sleeper.kind.as_deref()),
        (MachineStatus::Asleep, Some("vm"))
    );
    assert_eq!(
        hub.db()
            .machine_sleep_ref(sleeper.id)
            .await
            .unwrap()
            .as_deref(),
        Some("im-fixture")
    );

    let threads = hub.db().threads().await.unwrap();
    let by_title = |title: &str| threads.iter().find(|t| t.title == title).unwrap().clone();
    let lead = by_title("lead the fixture work");
    let worker = by_title("build the fixture");
    let done = by_title("an old settled thread");
    assert!(done.settled_at.is_some() && done.pinned_at.is_some());
    assert_eq!((worker.started_by, worker.nested), (Some(lead.id), true));
    assert_eq!(
        worker.worktree,
        Some(Worktree {
            path: "~/worktrees/builder".into(),
            branch: "swarm/fixture/builder".into(),
        })
    );
    assert_eq!(hub.follower(worker.id).await, Some(lead.id));
    assert_eq!(hub.waiter(worker.id).await, Some(lead.id));
    assert_eq!(lead.last_reply_seq, 3);

    let events = hub.db().events_after(lead.id, 0, 100).await.unwrap();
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
    assert_eq!(hub.approval(&asked).await.unwrap().action, "git.push");
    assert!(events.iter().any(|e| matches!(
        &e.event,
        Event::Notice { text, .. } if text == "started a swarm"
    )));
    let reminders = corra_hub::reminders::all(&hub).await.unwrap();
    assert_eq!(reminders.len(), 1);
    assert_eq!(reminders[0].message, "check on the builder");
    assert_eq!(
        super::session_files::read_file(&hub, lead.id, "s.jsonl")
            .await
            .as_deref(),
        Some(&b"{}\n"[..])
    );
    let tokens: i64 = rusqlite::Connection::open(dir.path().join("corra.db"))
        .unwrap()
        .query_row("SELECT SUM(input_tokens) FROM usage_turns", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(tokens, 1_200);
    assert_eq!(
        hub.picks().await[0].settings.effort.as_deref(),
        Some("high")
    );
    assert_eq!(hub.secrets().get("github.token").await.unwrap(), None);
    drop(hub);
    open(dir.path()).await.unwrap();
}

async fn open(dir: &std::path::Path) -> anyhow::Result<corra_hub::hub::HubRef> {
    Ok(corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await?
    .state
    .hub)
}

#[tokio::test]
async fn a_new_database_gets_the_whole_schema_and_opens_again() {
    let dir = tempfile::tempdir().unwrap();
    drop(open(dir.path()).await.unwrap());
    let hub = open(dir.path()).await.unwrap();
    hub.create_project(corra_hub::hub::NewProject {
        name: "p".into(),
        provider: Some(EXISTING_PROVIDER.into()),
        ..Default::default()
    })
    .await
    .unwrap();
    let v: i64 = rusqlite::Connection::open(dir.path().join("corra.db"))
        .unwrap()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(v, SCHEMA_VERSION);
}

fn shape(path: &Path) -> Vec<String> {
    let c = rusqlite::Connection::open(path).unwrap();
    let objects: Vec<(String, String, String)> = c
        .prepare("SELECT type, name, tbl_name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut out = vec![];
    for (kind, name, table) in objects {
        let detail: Vec<String> = if kind == "table" {
            let columns = c
                .prepare(&format!("PRAGMA table_xinfo(\"{name}\")"))
                .unwrap()
                .query_map([], |r| {
                    Ok(format!(
                        "{} {} notnull={} default={:?} pk={}",
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, i64>(5)?
                    ))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            let references = c
                .prepare(&format!("PRAGMA foreign_key_list(\"{name}\")"))
                .unwrap()
                .query_map([], |r| {
                    Ok(format!(
                        "{} -> {}({:?}) on delete {}",
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, String>(6)?
                    ))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            columns.into_iter().chain(references).collect()
        } else if kind == "trigger" {
            let sql: String = c
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE name = ?1",
                    [&name],
                    |r| r.get(0),
                )
                .unwrap();
            vec![sql.split_whitespace().collect::<Vec<_>>().join(" ")]
        } else {
            let unique: i64 = c
                .query_row(
                    &format!(
                        "SELECT \"unique\" FROM pragma_index_list(\"{table}\") WHERE name = ?1"
                    ),
                    [&name],
                    |r| r.get(0),
                )
                .unwrap();
            let cols: Vec<String> = c
                .prepare(&format!("PRAGMA index_info(\"{name}\")"))
                .unwrap()
                .query_map([], |r| r.get::<_, Option<String>>(2))
                .unwrap()
                .map(|c| c.unwrap().unwrap_or_default())
                .collect();
            vec![format!("unique={unique} on {table}({})", cols.join(", "))]
        };
        out.push(format!("{kind} {name}: {}", detail.join("; ")));
    }
    out
}

#[tokio::test]
async fn a_new_database_ends_with_the_tables_an_old_one_migrates_to() {
    let dir = tempfile::tempdir().unwrap();
    let fresh = dir.path().join("corra.db");
    drop(Db::open(&fresh, corra_hub::db::Checkpoints::Sqlite).unwrap());
    let made = fixture_of("corra-v18.db");
    let old = made.path().join("corra.db");
    drop(Db::open(&old, corra_hub::db::Checkpoints::Sqlite).unwrap());
    assert_eq!(shape(&fresh), shape(&old));
}

#[tokio::test]
async fn a_database_older_than_the_starting_schema_is_refused() {
    let dir = fixture();
    let c = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
    c.pragma_update(None, "user_version", 17).unwrap();
    drop(c);
    let err = open(dir.path()).await.err().unwrap().to_string();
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
    assert!(open(dir.path()).await.is_err());
}

#[tokio::test]
async fn tool_names_stored_by_old_runners_become_the_names_runners_send_now() {
    let dir = fixture_of("corra-v18.db");
    let path = dir.path().join("corra.db");
    let stored = [
        ("acp:read", json!({})),
        ("acp:execute", json!({ "command": "ls" })),
        (
            "acp:other",
            json!({ "title": "Run mcp_corra_projects_list" }),
        ),
        ("acp:other", json!({ "title": "Fetch the page" })),
        ("acp:other", json!({})),
        ("mcp__browser__browser_click", json!({})),
        ("Run mcp_corra_github_checks", json!({})),
        ("Bash", json!({ "command": "ls" })),
        ("corra.threads_list", json!({})),
        (
            "Agent",
            json!({ "description": "Count files", "prompt": "Count them.", "run_in_background": true }),
        ),
    ];
    let thread = {
        let c = rusqlite::Connection::open(&path).unwrap();
        let (tid, last): (String, i64) = c
            .query_row(
                "SELECT id, last_seq FROM threads WHERE title = 'lead the fixture work'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        c.execute_batch("BEGIN").unwrap();
        let mut seq = last;
        let mut put = |data: serde_json::Value| {
            seq += 1;
            c.execute(
                "INSERT INTO events(thread, seq, ts, kind, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    tid,
                    seq,
                    1_764_000_010_000 + seq,
                    data["kind"].as_str().unwrap(),
                    data.to_string()
                ],
            )
            .unwrap();
        };
        for i in 0..1200 {
            put(json!({
                "kind": "item_started",
                "turn": "t0",
                "item": { "id": format!("early-{i}"), "type": "tool_call", "name": "acp:execute", "input": {}, "status": "running" }
            }));
        }
        for (i, (name, input)) in stored.iter().enumerate() {
            put(json!({
                "kind": "item_completed",
                "turn": "t1",
                "item": { "id": format!("call-{i}"), "type": "tool_call", "name": name, "input": input, "status": "completed" }
            }));
        }
        put(json!({
            "kind": "request",
            "id": "ask-old",
            "turn": "t1",
            "request": { "type": "tool_approval", "tool": "acp:execute", "input": { "command": "rm -rf target" } }
        }));
        c.execute(
            "UPDATE threads SET last_seq = ?2 WHERE id = ?1",
            rusqlite::params![tid, seq],
        )
        .unwrap();
        c.execute_batch("COMMIT").unwrap();
        tid.parse::<ThreadId>().unwrap()
    };

    let hub = open(dir.path()).await.unwrap();
    assert_eq!(schema_of(&path).unwrap(), Some(SCHEMA_VERSION));
    let mut names = vec![];
    let mut subagents = vec![];
    let mut early = vec![];
    for e in hub.db().events_after(thread, 0, 10_000).await.unwrap() {
        if let Event::ItemStarted {
            item:
                Item {
                    body: ItemBody::ToolCall { name, .. },
                    ..
                },
            ..
        } = &e.event
        {
            early.push(name.clone());
        }
        if let Event::ItemCompleted {
            item:
                Item {
                    body: ItemBody::ToolCall { name, subagent, .. },
                    ..
                },
            ..
        } = e.event
        {
            names.push(name);
            subagents.extend(subagent);
        } else if let Event::Request {
            request: AgentRequest::ToolApproval { tool, input, .. },
            ..
        } = e.event
        {
            assert_eq!(input["command"], "rm -rf target");
            names.push(format!("approval {tool}"));
        }
    }
    assert_eq!(
        names,
        [
            "Read",
            "Bash",
            "corra.projects_list",
            "Fetch the page",
            "Tool",
            "browser.browser_click",
            "corra.github_checks",
            "Bash",
            "corra.threads_list",
            "Agent",
            "approval Bash"
        ]
    );
    assert_eq!(early, vec!["Bash"; 1200]);
    assert_eq!(
        subagents
            .iter()
            .map(|s| (s.description.as_str(), s.prompt.as_str(), s.background))
            .collect::<Vec<_>>(),
        [("Count files", "Count them.", true)]
    );
}

#[tokio::test]
async fn sign_ins_stored_before_their_method_keep_their_names() {
    let dir = fixture_of("corra-v19.db");
    let old = [
        json!({ "kind": "browser", "name": "Chrome on Linux" }),
        json!({ "kind": "browser", "name": "Safari on Mac OS" }),
        json!({ "kind": "browser", "name": "a browser on unknown system" }),
        json!({ "kind": "device", "name": "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) Apple" }),
        json!({ "kind": "device", "name": "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML" }),
        json!({ "kind": "device", "name": "pixel" }),
    ];
    {
        let c = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
        for (i, mut v) in old.into_iter().enumerate() {
            v["created"] = json!(1_764_000_000_000_i64 + i as i64);
            v["expires"] = json!(4_102_444_800_000_i64);
            c.execute(
                "INSERT INTO kv(key, value) VALUES (?1, ?2)",
                rusqlite::params![
                    format!("session:{}", "a".repeat(63) + &i.to_string()),
                    v.to_string()
                ],
            )
            .unwrap();
        }
    }
    let hub = migrate(dir.path()).await;
    let listed =
        serde_json::to_value(corra_hub::auth::list_sessions(&hub, None).await.unwrap()).unwrap();
    let mut seen: Vec<(String, String, Option<String>)> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["method"].as_str().unwrap().to_string(),
                s["title"].as_str().unwrap().to_string(),
                s["form"].as_str().map(String::from),
            )
        })
        .collect();
    seen.sort();
    let want =
        |m: &str, t: &str, f: Option<&str>| (m.to_string(), t.to_string(), f.map(String::from));
    assert_eq!(
        seen,
        [
            want("cli", "pixel", None),
            want("key", "A browser", None),
            want("key", "Chrome on Linux", Some("desktop")),
            want("key", "Safari on macOS", Some("desktop")),
            want("pair", "Android", Some("phone")),
            want("pair", "iPhone", Some("phone")),
        ]
    );
}

fn put_thread_records_in_kv(path: &Path) -> (ThreadId, ThreadId, ThreadId) {
    let gone = new_id();
    let c = rusqlite::Connection::open(path).unwrap();
    let id = |title: &str| -> ThreadId {
        c.query_row("SELECT id FROM threads WHERE title = ?1", [title], |r| {
            r.get::<_, String>(0)
        })
        .unwrap()
        .parse()
        .unwrap()
    };
    let (lead, worker, done) = (
        id("lead the fixture work"),
        id("build the fixture"),
        id("an old settled thread"),
    );
    let finished = json!({ "kind": "turn_completed", "turn": "w1", "outcome": "completed" });
    let queue = json!([
        { "id": "q1", "input": [{ "type": "text", "text": "first" }], "at": 1 },
        { "id": "q2", "input": [{ "type": "text", "text": "second" }], "at": 2 },
        { "id": "q3", "input": "third", "at": 3 },
    ]);
    let rows = [
        (format!("thread:{lead}:sent"), "1764000002000".to_string()),
        (format!("thread:{lead}:moved_from"), "~/old".into()),
        (format!("thread:{lead}:resume_at"), "msg-7".into()),
        (
            format!("thread:{lead}:fork_of"),
            json!({ "session": "s-src", "at_message": "m-3", "thread": done }).to_string(),
        ),
        (format!("thread:{lead}:continues"), "1".into()),
        (format!("thread:{lead}:queue"), queue.to_string()),
        (format!("thread:{lead}:spec"), "{}".into()),
        (format!("continue:{lead}"), "4102444800000".into()),
        (format!("continue_off:{lead}"), "1".into()),
        (
            format!("cache:{lead}"),
            json!({ "tokens": 150_000, "at": 1_764_000_003_000_i64 }).to_string(),
        ),
        (format!("held_finish:{worker}"), finished.to_string()),
        (
            "delivery:d1".into(),
            json!({ "thread": lead, "input": [{ "type": "text", "text": "hi" }], "at": 5 })
                .to_string(),
        ),
        (
            "delivery:d3".into(),
            json!({ "thread": lead, "input": "hi", "at": 7 }).to_string(),
        ),
        (
            "delivery:d2".into(),
            json!({ "thread": gone, "input": [], "at": 6 }).to_string(),
        ),
        (format!("thread:{gone}:queue"), queue.to_string()),
        (
            format!("cache:{gone}"),
            json!({ "tokens": 1, "at": 1 }).to_string(),
        ),
        (
            "approval:a-old".into(),
            json!({ "thread": lead, "turn": "t1", "action": "git.push" }).to_string(),
        ),
    ];
    for (key, value) in rows {
        c.execute(
            "INSERT INTO kv(key, value) VALUES (?1, ?2)",
            rusqlite::params![key, value],
        )
        .unwrap();
    }
    (lead, worker, done)
}

#[tokio::test]
async fn thread_records_kept_beside_their_threads_move_into_them() {
    let dir = fixture_of("corra-v20.db");
    let path = dir.path().join("corra.db");
    let (lead, worker, done) = put_thread_records_in_kv(&path);
    drop(Db::open(&path, corra_hub::db::Checkpoints::Sqlite).unwrap());
    let c = rusqlite::Connection::open(&path).unwrap();
    let approval: (String, String) = c
        .query_row(
            "SELECT action, input FROM approvals WHERE id = 'a-old'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(approval, ("git.push".to_string(), "null".to_string()));
    let inputs: Vec<String> = c
        .prepare("SELECT input FROM queue ORDER BY seq")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(inputs.len(), 3);
    assert_eq!(inputs[2], r#""third""#);
    let input: String = c
        .query_row("SELECT input FROM deliveries WHERE id = 'd3'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(input, r#""hi""#);

    let hub = open(dir.path()).await.unwrap();
    let queued: Vec<String> = hub.queued(lead).await.into_iter().map(|q| q.id).collect();
    assert_eq!(queued, ["q1", "q2"]);
    let deliveries: Vec<(String, ThreadId)> = hub
        .deliveries()
        .await
        .into_iter()
        .map(|(id, d)| (id, d.thread))
        .collect();
    assert_eq!(deliveries, [("d1".to_string(), lead)]);
    assert!(hub.sent_messages().await.iter().any(|m| matches!(
        m,
        corra_proto::app::HubToApp::Sent { thread, at } if *thread == lead && *at == 1_764_000_002_000
    )));
    let notes = hub.launch_notes(lead).await.unwrap();
    assert_eq!(notes.resume_at.as_deref(), Some("msg-7"));
    assert_eq!(
        notes.fork_of,
        Some(ForkSource {
            session: "s-src".into(),
            at_message: Some("m-3".into()),
            thread: Some(done),
        })
    );
    assert_eq!(
        corra_hub::schedule::planned_continue(&hub, lead).await,
        Some(4_102_444_800_000)
    );
    assert!(corra_hub::schedule::resume_off(&hub, lead).await);
    let cache = corra_hub::schedule::cache_use(&hub, lead).await.unwrap();
    assert_eq!((cache.tokens, cache.tried), (150_000, false));
    assert!(hub.holds_finish(worker).await);
}

fn recreate_thread_files(path: &Path, create: &str) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute_batch(&format!(
            "ALTER TABLE thread_files RENAME TO old_files;
             {create};
             INSERT INTO thread_files SELECT * FROM old_files;
             DROP TABLE old_files;"
        ))
        .unwrap();
}

#[test]
fn the_tables_rewritten_in_place_are_checked_first() {
    let dir = fixture_of("corra-v20.db");
    let path = dir.path().join("corra.db");
    recreate_thread_files(
        &path,
        "CREATE TABLE thread_files (thread TEXT NOT NULL, path TEXT NOT NULL, part INTEGER NOT NULL, data BLOB NOT NULL, PRIMARY KEY (thread, path, part)) WITHOUT ROWID",
    );
    drop(Db::open(&path, corra_hub::db::Checkpoints::Sqlite).unwrap());
    assert_eq!(schema_of(&path).unwrap(), Some(SCHEMA_VERSION));

    let dir = fixture_of("corra-v20.db");
    let path = dir.path().join("corra.db");
    recreate_thread_files(
        &path,
        "CREATE TABLE thread_files (thread TEXT NOT NULL, path TEXT NOT NULL, part INTEGER NOT NULL, data BLOB NOT NULL, PRIMARY KEY (thread, path, part))",
    );
    let err = Db::open(&path, corra_hub::db::Checkpoints::Sqlite)
        .err()
        .unwrap();
    assert!(
        format!("{err:#}").contains("table thread_files isn't in the shape"),
        "{err:#}"
    );
    assert_eq!(schema_of(&path).unwrap(), Some(20));
    let c = rusqlite::Connection::open(&path).unwrap();
    let ok: String = c
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ok, "ok");
}

fn old_cloud_machine(c: &rusqlite::Connection, name: &str, status: &str) -> MachineId {
    let id = new_id();
    c.execute(
        "INSERT INTO machines (id, name, provider, status, size, token_hash, provider_ref, created_at, last_seen) VALUES (?1, ?2, 'modal', ?3, '4x8', 'fixture-token-hash-' || ?2, 'sb-' || ?2, 1764000000000, 1764000009000)",
        rusqlite::params![id.to_string(), name, status],
    )
    .unwrap();
    id
}

fn put_machine_and_project_records_in_kv(c: &rusqlite::Connection, ids: [uuid::Uuid; 5]) {
    let [busy, laptop, sleeper, project, lead] = ids;
    let rows = [
        (
            format!("machine_prefs:{laptop}"),
            json!({ "use_hub_claude": true }).to_string(),
        ),
        (
            format!("ephemeral_machine:{sleeper}"),
            json!({ "thread": lead, "expires_at": 4_102_444_800_000_i64 }).to_string(),
        ),
        (format!("awake_since:{sleeper}"), "1764000000000".into()),
        (format!("awake_since:{busy}"), "1764000005000".into()),
        (format!("starting_since:{sleeper}"), "1764000000000".into()),
        (format!("personal_project:{laptop}"), project.to_string()),
        (
            format!("personal_project_owner:{project}"),
            laptop.to_string(),
        ),
        (
            format!("project:{project}:setup_log"),
            json!({ "ok": false, "at": 5, "setup": "corra", "log": "boom" }).to_string(),
        ),
        (format!("setup_failed:{project}"), "the end of boom".into()),
    ];
    for (key, value) in rows {
        c.execute(
            "INSERT INTO kv(key, value) VALUES (?1, ?2)",
            rusqlite::params![key, value],
        )
        .unwrap();
    }
}

#[tokio::test]
async fn machine_and_project_records_move_into_their_rows() {
    let dir = fixture_of("corra-v21.db");
    let path = dir.path().join("corra.db");
    let (busy, gone, laptop, sleeper, project, lead) = {
        let c = rusqlite::Connection::open(&path).unwrap();
        let id = |sql: &str| -> uuid::Uuid {
            c.query_row(sql, [], |r| r.get::<_, String>(0))
                .unwrap()
                .parse()
                .unwrap()
        };
        let busy = old_cloud_machine(&c, "busy", "offline");
        let gone = old_cloud_machine(&c, "gone", "destroyed");
        let laptop = id("SELECT id FROM machines WHERE name = 'laptop'");
        let sleeper = id("SELECT id FROM machines WHERE name = 'sleeper'");
        let project = id("SELECT id FROM projects WHERE name = 'fixture'");
        let lead = id("SELECT id FROM threads WHERE title = 'lead the fixture work'");
        c.execute_batch(
            "ALTER TABLE projects ADD COLUMN labels TEXT NOT NULL DEFAULT '[]';
             ALTER TABLE machines ADD COLUMN can_manage INTEGER NOT NULL DEFAULT 0;
             UPDATE machines SET can_manage = 1;",
        )
        .unwrap();
        put_machine_and_project_records_in_kv(&c, [busy, laptop, sleeper, project, lead]);
        (busy, gone, laptop, sleeper, project, lead)
    };

    let hub = migrate(dir.path()).await;
    let m = hub.db().machine(laptop).await.unwrap().unwrap();
    assert_eq!((m.use_hub_logins, m.apply_setup), (true, false));
    let fresh = hub.ephemeral_info(sleeper).await.unwrap();
    assert_eq!((fresh.thread, fresh.expires_at), (lead, 4_102_444_800_000));
    let since = hub.db().machine_since(sleeper).await.unwrap();
    assert_eq!(
        (since.starting, since.awake),
        (None, None),
        "an asleep machine is neither starting nor awake"
    );
    assert_eq!(
        hub.db().machine_since(busy).await.unwrap().awake,
        Some(1_764_000_005_000),
        "a machine the old hub marked offline as it stopped stays awake since it woke"
    );
    assert_eq!(hub.db().machine_provider_ref(gone).await.unwrap(), None);
    assert_eq!(
        hub.db()
            .machine_provider_ref(busy)
            .await
            .unwrap()
            .as_deref(),
        Some("sb-busy")
    );
    let own = hub.db().project(project).await.unwrap().unwrap();
    assert_eq!(
        (own.default_machine, own.path.as_deref()),
        (Some(laptop), Some("~"))
    );
    assert_eq!(hub.computer_project(laptop).await.unwrap().id, project);
    let log = hub.project_setup_log(project).await.unwrap();
    assert_eq!((log.ok, log.at, log.log.as_str()), (false, 5, "boom"));
    let c = rusqlite::Connection::open(&path).unwrap();
    let failed: Option<String> = c
        .query_row(
            "SELECT setup_failed FROM projects WHERE id = ?1",
            [project.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(failed.as_deref(), Some("the end of boom"));
    let left: Vec<String> = c
        .prepare("SELECT name FROM pragma_table_info('machines') UNION ALL SELECT name FROM pragma_table_info('projects')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(!left.iter().any(|c| c == "can_manage" || c == "labels"));
}

#[tokio::test]
async fn hub_settings_saved_as_loose_json_open_as_typed_settings() {
    let dir = fixture_of("corra-v22.db");
    let path = dir.path().join("corra.db");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        let settings = json!({
            "auto_compact_window": 600000,
            "auto_settle_days": "3",
            "compact_idle": "before",
            "compact_over": "200000",
            "retention_days": "10",
            "setup_repo": "o/kit",
            "default_provider": "modal"
        });
        for (key, value) in [
            ("settings", settings.to_string()),
            ("hub_id", "0123456789abcdef0123456789abcdef".to_string()),
            ("retention_last", "1764000000000".to_string()),
        ] {
            c.execute(
                "INSERT INTO kv(key, value) VALUES (?1, ?2)",
                rusqlite::params![key, value],
            )
            .unwrap();
        }
    }
    let hub = migrate(dir.path()).await;
    assert_eq!(
        hub.settings(),
        corra_proto::app::HubSettings {
            retention_days: Some(10),
            auto_settle_days: Some(3),
            auto_resume: true,
            compact_idle: true,
            compact_over: 200_000,
            auto_compact_window: corra_proto::app::AutoCompact::Tokens(600_000),
            notify: corra_proto::app::NotifyKinds {
                needs: true,
                done: true,
                failed: true,
            },
            agents: corra_proto::app::SharedAgentSettings::default(),
        }
    );
    assert_eq!(
        corra_hub::providers::hub_id(&hub).await,
        "0123456789abcdef0123456789abcdef"
    );
    let pick = hub.pick(AgentKind::Claude).await.unwrap();
    assert_eq!(
        (
            pick.settings.model.as_deref(),
            pick.settings.effort.as_deref()
        ),
        (Some("opus"), Some("high"))
    );
    drop(hub);
    let hub = migrate(dir.path()).await;
    hub.change_setting(corra_proto::app::SettingChange::RetentionDays(None))
        .await
        .unwrap();
    drop(hub);
    assert_eq!(migrate(dir.path()).await.settings().retention_days, None);
}

fn put_hub_records_in_kv(path: &Path) -> MachineId {
    let c = rusqlite::Connection::open(path).unwrap();
    let laptop: String = c
        .query_row("SELECT id FROM machines WHERE name = 'laptop'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let now = now_ms();
    let session = |name: &str, expires: i64| {
        json!({ "kind": "browser", "method": "key", "name": name, "browser": "Firefox", "os": "Linux", "form": "desktop", "created": now - 1_000, "expires": expires }).to_string()
    };
    let push = |client: &str| {
        json!({ "endpoint": "https://push.example.com/1", "p256dh": "k", "auth": "a", "device": { "client": client, "os": "Linux", "form": "desktop" }, "at": now }).to_string()
    };
    let rows = [
        (format!("session:{}", "a".repeat(64)), session("", now + 86_400_000)),
        (format!("session:{}", "b".repeat(64)), session("", now - 1)),
        (format!("push:{}", "a".repeat(64)), push("desktop")),
        (format!("push:{}", "b".repeat(64)), push("browser")),
        (format!("push:{}", "c".repeat(64)), push("browser")),
        (format!("secret:machine_token.{laptop}"), "n.c".into()),
        (format!("secret:machine_token.{}", new_id()), "n.c".into()),
        ("secret:env.k1".into(), "n.c".into()),
        ("secret:env.k2".into(), "n.c".into()),
        ("env_meta:k1".into(), json!({ "label": "Stripe", "var": "STRIPE_KEY" }).to_string()),
        ("env_meta:k3".into(), json!({ "label": "Gone", "var": "GONE" }).to_string()),
        (
            "usage:claude".into(),
            json!({ "agent": "claude", "updated_at": now, "windows": [{ "key": "five_hour", "label": "5-hour", "used_pct": 40.0, "resets_at": now + 3_600_000, "blocked": false }], "refreshable": false }).to_string(),
        ),
        ("sent:fresh".into(), now.to_string()),
        ("sent:stale".into(), (now - 2 * 86_400_000).to_string()),
        ("push_ok:fresh".into(), now.to_string()),
        ("push_ok:stale".into(), (now - 2 * 3_600_000).to_string()),
        ("default_branch:o/r".into(), json!({ "branch": "trunk", "at": now }).to_string()),
        ("modal.base_image:old".into(), "im-old".into()),
        ("modal.base_image:new".into(), "im-new".into()),
        ("digitalocean.base_image:x".into(), "123".into()),
        ("phone.template".into(), "{}".into()),
        ("setup_code".into(), "1234".into()),
        ("backup_last".into(), now.to_string()),
    ];
    for (key, value) in rows {
        c.execute(
            "INSERT INTO kv(key, value) VALUES (?1, ?2)",
            rusqlite::params![key, value],
        )
        .unwrap();
    }
    laptop.parse().unwrap()
}

#[tokio::test]
async fn the_last_kv_records_move_into_tables_and_the_rest_is_dropped() {
    let dir = fixture_of("corra-v23.db");
    let path = dir.path().join("corra.db");
    let laptop = put_hub_records_in_kv(&path);
    let hub = migrate(dir.path()).await;
    let c = rusqlite::Connection::open(&path).unwrap();
    let strings = |sql: &str| -> Vec<String> {
        c.prepare(sql)
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    assert!(strings("SELECT name FROM sqlite_master WHERE name = 'kv'").is_empty());

    let signed_in = corra_hub::auth::list_sessions(&hub, None).await.unwrap();
    assert_eq!(signed_in.len(), 1);
    assert_eq!(signed_in[0].title, "Firefox on Linux");
    assert!(signed_in[0].push);
    assert_eq!(
        strings("SELECT client FROM push_subscriptions"),
        ["desktop"]
    );

    let tokens = strings(
        "SELECT name FROM secrets WHERE name LIKE 'machine~_token.%' ESCAPE '~' ORDER BY name",
    );
    assert_eq!(tokens, [format!("machine_token.{laptop}")]);
    let env: Vec<_> = hub
        .env_secrets()
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.key.starts_with('k'))
        .map(|e| (e.key, e.label, e.var))
        .collect();
    assert_eq!(
        env,
        [
            ("k2".to_string(), "k2".to_string(), "k2".to_string()),
            ("k1".into(), "Stripe".into(), "STRIPE_KEY".into()),
        ]
    );

    let now = now_ms();
    let reading = corra_hub::usage::load(&hub, AgentKind::Claude, now)
        .await
        .unwrap();
    assert_eq!(reading.windows[0].used_pct, Some(40.0));
    assert!(!hub.first_send("fresh").await);
    assert!(hub.first_send("stale").await);
    assert_eq!(strings("SELECT key FROM push_grants"), ["fresh"]);
    assert_eq!(
        strings("SELECT branch FROM default_branches WHERE repo = 'o/r'"),
        ["trunk"]
    );
    assert_eq!(
        strings("SELECT provider || ' ' || recipe || ' ' || image FROM base_images"),
        ["modal new im-new"]
    );
}

#[tokio::test]
async fn session_events_saved_before_their_choice_lists_read_with_empty_lists() {
    let dir = fixture_of("corra-v24.db");
    let path = dir.path().join("corra.db");
    let thread: ThreadId = {
        let c = rusqlite::Connection::open(&path).unwrap();
        let (thread, seq): (String, i64) = c
            .query_row(
                "SELECT thread, MAX(seq) FROM events WHERE thread = (SELECT id FROM threads WHERE title = 'lead the fixture work')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let old = json!({ "kind": "session", "session_id": "s-old", "cwd": "/w", "tools": ["Bash"], "slash_commands": [] });
        c.execute(
            "INSERT INTO events (thread, seq, ts, kind, data) VALUES (?1, ?2, 1764000000000, 'session', ?3)",
            rusqlite::params![thread, seq + 1, old.to_string()],
        )
        .unwrap();
        thread.parse().unwrap()
    };
    let hub = migrate(dir.path()).await;
    let read: Vec<_> = hub
        .db()
        .events_after(thread, 0, 10_000)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| {
            if let Event::Session {
                session_id,
                tools,
                models,
                efforts,
                modes,
                ..
            } = e.event
                && session_id == "s-old"
            {
                Some((tools, models.len(), efforts.len(), modes.len()))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(read, [(vec!["Bash".to_string()], 0, 0, 0)]);
}

fn old_computer(c: &rusqlite::Connection, name: &str, status: &str) -> MachineId {
    let id = new_id();
    c.execute(
        "INSERT INTO machines (id, name, provider, status, size, token_hash, created_at) VALUES (?1, ?2, ?3, ?4, '', 'fixture-token-hash-' || ?2, 1764000000000)",
        rusqlite::params![id.to_string(), name, EXISTING_PROVIDER, status],
    )
    .unwrap();
    id
}

#[tokio::test]
async fn personal_projects_become_ordinary_ones_and_every_computer_gets_its_own() {
    let dir = fixture_of("corra-v25.db");
    let path = dir.path().join("corra.db");
    let (laptop, personal, desk, gone, placed) = {
        let c = rusqlite::Connection::open(&path).unwrap();
        let id = |sql: &str| -> uuid::Uuid {
            c.query_row(sql, [], |r| r.get::<_, String>(0))
                .unwrap()
                .parse()
                .unwrap()
        };
        let laptop = id("SELECT id FROM machines WHERE name = 'laptop'");
        let personal = id("SELECT id FROM projects WHERE personal_machine IS NOT NULL");
        let desk = old_computer(&c, "fixture", "offline");
        let gone = old_computer(&c, "old desk", "destroyed");
        let placed = id("SELECT id FROM projects WHERE name = 'fixture'");
        c.execute(
            "UPDATE projects SET default_machine = ?1, created_at = 1 WHERE id = ?2",
            [desk.to_string(), placed.to_string()],
        )
        .unwrap();
        (laptop, personal, desk, gone, placed)
    };

    let hub = migrate(dir.path()).await;
    let projects = hub.db().projects().await.unwrap();
    let own = projects.iter().find(|p| p.id == personal).unwrap();
    assert_eq!(
        (
            own.name.as_str(),
            own.default_machine,
            own.computer,
            own.path.as_deref()
        ),
        ("laptop", Some(laptop), Some(laptop), Some("~"))
    );
    assert_eq!(hub.computer_project(laptop).await.unwrap().id, personal);
    let made: Vec<(&str, Option<&str>)> = projects
        .iter()
        .filter(|p| p.computer == Some(desk))
        .map(|p| (p.name.as_str(), p.path.as_deref()))
        .collect();
    assert_eq!(
        made,
        [("fixture-2", Some("~"))],
        "a computer gets its own project beside one placed on it, named after it or the next free name"
    );
    assert_eq!(
        hub.computer_project(desk).await.unwrap().name,
        "fixture-2",
        "the computer's threads go to its own project, not the older one placed on it"
    );
    let other = projects.iter().find(|p| p.id == placed).unwrap();
    assert_eq!((other.default_machine, other.computer), (Some(desk), None));
    assert!(!projects.iter().any(|p| p.computer == Some(gone)));
}

#[tokio::test]
async fn a_projects_named_setup_gives_way_to_its_own_setup_fields() {
    let dir = fixture_of("corra-v25.db");
    let path = dir.path().join("corra.db");
    let named: Option<String> = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row(
            "SELECT setup FROM projects WHERE name = 'fixture'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(named.as_deref(), Some("corra"));
    let hub = migrate(dir.path()).await;
    let p = hub.db().project_by_name("fixture").await.unwrap().unwrap();
    assert_eq!(
        (
            p.rules.as_str(),
            p.tools.len(),
            p.packages.len(),
            p.script.as_str()
        ),
        ("", 0, 0, "")
    );
    assert_eq!(p.env, ["FOO"]);
    assert!(hub.project_setup_log(p.id).await.is_some_and(|l| l.ok));
    let c = rusqlite::Connection::open(&path).unwrap();
    let left: Vec<String> = c
        .prepare("SELECT name FROM pragma_table_info('projects') UNION ALL SELECT name FROM pragma_table_info('settings')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        !left
            .iter()
            .any(|c| c == "setup" || c == "setup_ran" || c == "setup_repo"),
        "{left:?}"
    );
}

#[tokio::test]
async fn a_saved_github_token_and_a_sign_in_with_fewer_scopes_are_dropped() {
    let dir = fixture_of("corra-v30.db");
    let path = dir.path().join("corra.db");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO secrets (name, sealed) VALUES ('github.oauth', 'old.sign-in')",
            [],
        )
        .unwrap();
    assert_eq!(github_keys(&path), 2);
    let hub = migrate(dir.path()).await;
    assert_eq!(github_keys(&path), 0);
    assert_eq!(
        corra_hub::github_auth::status(&hub).await,
        GithubSignIn::SignedOut { error: None }
    );
    assert_eq!(
        hub.secrets().get("env.FOO").await.unwrap().as_deref(),
        Some("bar")
    );
}

#[tokio::test]
async fn keys_nothing_reads_are_dropped_and_every_kept_key_stays() {
    let dir = fixture_of("corra-v31.db");
    let path = dir.path().join("corra.db");
    let kept = [
        "claude.token",
        "anthropic.api_key",
        "gemini.api_key",
        "openai.api_key",
        "opencode.api_key",
        "exa.api_key",
        "modal.token_id",
        "modal.token_secret",
        "sprites.token",
        "daytona.api_key",
        "daytona.api_url",
        "e2b.api_key",
        "e2b.template",
        "e2b.domain",
        "push.vapid",
        "github.oauth",
        "env.0193b2",
    ];
    let unread = [
        "github.token",
        "fly.api_token",
        "push.other",
        "envy",
        "railway.token",
        "codex.access_token",
        "openrouter.api_key",
    ];
    let c = rusqlite::Connection::open(&path).unwrap();
    for n in kept.iter().chain(&unread) {
        c.execute(
            "INSERT OR REPLACE INTO secrets (name, sealed) VALUES (?1, 'sealed')",
            [n],
        )
        .unwrap();
    }
    let laptop: String = c
        .query_row("SELECT id FROM machines WHERE name = 'laptop'", [], |r| {
            r.get(0)
        })
        .unwrap();
    drop(c);
    migrate(dir.path()).await;
    let names = secret_names(&path);
    for n in kept {
        assert!(names.iter().any(|x| x == n), "kept {n}");
    }
    for n in unread {
        assert!(!names.iter().any(|x| x == n), "dropped {n}");
    }
    assert!(names.contains(&"key-check".to_string()));
    let on: bool = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row(
            "SELECT use_hub_logins FROM machines WHERE id = ?1",
            [laptop],
            |r| r.get(0),
        )
        .unwrap();
    assert!(on);
}

#[tokio::test]
async fn work_saved_for_a_move_is_dropped_and_the_session_stays() {
    let dir = fixture_of("corra-v33.db");
    let path = dir.path().join("corra.db");
    let c = rusqlite::Connection::open(&path).unwrap();
    let thread: String = c
        .query_row(
            "SELECT thread FROM session_files WHERE path = 's.jsonl'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let blob: String = c
        .query_row("SELECT blob FROM session_chunks LIMIT 1", [], |r| r.get(0))
        .unwrap();
    for path in ["work/_root.bundle", "work/_root.json"] {
        c.execute(
            "INSERT INTO session_files (thread, path, size, updated_at) VALUES (?1, ?2, 3, 0)",
            [&thread, path],
        )
        .unwrap();
        c.execute(
            "INSERT INTO session_chunks (thread, path, idx, blob) VALUES (?1, ?2, 0, ?3)",
            [&thread, path, &blob],
        )
        .unwrap();
    }
    c.execute(
        "UPDATE threads SET moved_from = '~/old' WHERE id = ?1",
        [&thread],
    )
    .unwrap();
    drop(c);
    migrate(dir.path()).await;
    let c = rusqlite::Connection::open(&path).unwrap();
    let files: Vec<String> = c
        .prepare("SELECT path FROM session_files WHERE thread = ?1 ORDER BY path")
        .unwrap()
        .query_map([&thread], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(files, ["s.jsonl"]);
    let chunks: i64 = c
        .query_row("SELECT COUNT(*) FROM session_chunks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(chunks, 1);
}

#[tokio::test]
async fn reasoning_tokens_of_turns_counted_before_they_were_kept_are_kept() {
    let dir = fixture_of("corra-v36.db");
    let path = dir.path().join("corra.db");
    let c = rusqlite::Connection::open(&path).unwrap();
    let changed = c
        .execute(
            "UPDATE events SET data = json_set(data, '$.usage.reasoning_tokens', 77)
             WHERE kind = 'turn_completed' AND thread IN (SELECT thread FROM usage_turns)",
            [],
        )
        .unwrap();
    assert_eq!(changed, 1);
    drop(c);
    migrate(dir.path()).await;
    let kept: Vec<(String, i64)> = rusqlite::Connection::open(&path)
        .unwrap()
        .prepare("SELECT turn, reasoning_tokens FROM usage_turns")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(kept, [("t1".to_string(), 77)]);
}

#[tokio::test]
async fn the_last_limit_reading_of_each_agent_starts_its_history() {
    let dir = fixture_of("corra-v37.db");
    let path = dir.path().join("corra.db");
    let reading = json!({ "agent": "claude", "updated_at": 1_764_000_000_000_i64, "refreshable": false, "windows": [
        { "key": "five_hour", "label": "5-hour", "used_pct": 34.0, "resets_at": 1_764_003_600_000_i64, "blocked": false },
        { "key": "seven_day", "label": "Weekly", "used_pct": 100.0, "blocked": true }
    ] });
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE usage_readings SET reading = ?1 WHERE agent = 'claude'",
            [reading.to_string()],
        )
        .unwrap();
    let hub = migrate(dir.path()).await;
    let report = hub
        .db()
        .usage_report(
            corra_proto::app::UsageRange::All,
            Default::default(),
            None,
            None,
            1_764_000_000_001,
        )
        .await
        .unwrap();
    let kept: Vec<String> = report
        .limits
        .iter()
        .map(|r| {
            format!(
                "{} {:?} {:?} {} {}",
                r.window, r.used_pct, r.resets_at, r.blocked, r.at
            )
        })
        .collect();
    assert_eq!(
        kept,
        [
            "five_hour Some(34.0) Some(1764003600000) false 1764000000000",
            "seven_day Some(100.0) None true 1764000000000",
        ]
    );
}

#[tokio::test]
async fn turns_kept_before_estimates_are_estimated_once_the_hub_opens() {
    let dir = fixture_of("corra-v41.db");
    let path = dir.path().join("corra.db");
    let added = rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "INSERT INTO usage_turns (turn, ts, model, thread, project, agent, input_tokens, output_tokens,
                 cache_read_tokens, cache_write_tokens, cost_usd, turns, duration_ms, compactions, reasoning_tokens)
             SELECT 't-' || m.model, ts + 1, m.model, thread, project, 'antigravity', 1000000, 0, 0, 0, NULL, 1, 0, 0, 0
               FROM usage_turns, (SELECT 'claude-opus-5-5' AS model UNION ALL SELECT 'mystery-1') m",
            [],
        )
        .unwrap();
    assert_eq!(added, 2);
    migrate(dir.path()).await;
    let mut turns: Vec<(String, Option<f64>, Option<f64>)> = rusqlite::Connection::open(&path)
        .unwrap()
        .prepare("SELECT model, cost_usd, estimate_usd FROM usage_turns")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    turns.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        turns,
        [
            ("claude-opus-5-5".to_string(), None, Some(4.0)),
            ("mystery-1".to_string(), None, None),
            ("opus".to_string(), Some(0.0125), None),
        ]
    );
}

#[tokio::test]
async fn deleting_a_thread_leaves_no_row_that_names_it() {
    let dir = fixture_of(&format!("corra-v{SCHEMA_VERSION}.db"));
    let hub = migrate(dir.path()).await;
    let lead = hub
        .db()
        .threads()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.title == "lead the fixture work")
        .unwrap();
    let naming = |c: &rusqlite::Connection| -> BTreeMap<String, i64> {
        let columns: Vec<(String, String)> = c
            .prepare(
                "SELECT m.name, f.\"from\" FROM sqlite_master m, pragma_foreign_key_list(m.name) f
                 WHERE m.type = 'table' AND f.\"table\" = 'threads'
                 UNION SELECT m.name, c.name FROM sqlite_master m, pragma_table_info(m.name) c
                 WHERE m.type = 'table' AND c.name = 'thread' AND m.name != 'usage_turns'",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        columns
            .into_iter()
            .map(|(table, column)| {
                let n = c
                    .query_row(
                        &format!("SELECT COUNT(*) FROM \"{table}\" WHERE \"{column}\" = ?1"),
                        [lead.id.to_string()],
                        |r| r.get(0),
                    )
                    .unwrap();
                (format!("{table}.{column}"), n)
            })
            .filter(|(_, n)| *n > 0)
            .collect()
    };
    let before = naming(&crate::db_file(dir.path()));
    for table in [
        "events.thread",
        "queue.thread",
        "reminders.thread",
        "session_files.thread",
        "session_chunks.thread",
        "event_blobs.thread",
        "threads.started_by",
    ] {
        assert!(
            before.contains_key(table),
            "the fixture has no {table} row: {before:?}"
        );
    }
    hub.change_thread(
        lead.id,
        corra_hub::hub::ThreadChange {
            hidden: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    hub.delete_thread(lead.id).await.unwrap();
    assert_eq!(naming(&crate::db_file(dir.path())), BTreeMap::new());
}
