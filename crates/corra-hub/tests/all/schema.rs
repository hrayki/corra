use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use corra_hub::db::{Db, SCHEMA_VERSION, schema_of};
use corra_hub::hub::{Hub, HubRef};
use corra_hub::providers::Providers;
use corra_hub::secrets::Secrets;
use corra_proto::*;
use serde_json::{Value, json};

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

pub fn copy_tree(from: &Path, to: &Path) {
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
    let db = Db::open(
        &dir.join("corra.db"),
        corra_hub::db::Checkpoints::Sqlite,
        || {},
    )
    .unwrap();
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
    let c = corra_core::packed::open(path).unwrap();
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
    let c = corra_core::packed::open(path).unwrap();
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

fn github_approvals(path: &Path) -> i64 {
    let asked = "SELECT count(*) FROM approvals WHERE action IN ('git.push', 'github.pr.merge')";
    let c = corra_core::packed::open(path).unwrap();
    c.query_row(asked, [], |r| r.get(0)).unwrap()
}

fn lent_access(path: &Path) -> (i64, i64) {
    let c = corra_core::packed::open(path).unwrap();
    let count = |sql: &str| c.query_row(sql, [], |r| r.get(0)).unwrap();
    (
        count("SELECT count(*) FROM approvals WHERE action = 'access.request'"),
        count("SELECT count(*) FROM access_grants WHERE always = 0"),
    )
}

fn seeded_prices(path: &Path) -> i64 {
    corra_core::packed::open(path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM model_prices WHERE provider = ?1",
            [corra_hub::model_prices::SEED],
            |r| r.get(0),
        )
        .unwrap()
}

fn secret_names(path: &Path) -> Vec<String> {
    let c = corra_core::packed::open(path).unwrap();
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
    let c = corra_core::packed::open(path).unwrap();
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
        before.remove("limit_readings");
        before.remove("base_images");
        before.remove("push_grants");
        before.remove("default_branches");
        if let Some(approvals) = before.get_mut("approvals") {
            *approvals -= github_approvals(&path);
        }
        if before.contains_key("access_grants") {
            let (asked, lent) = lent_access(&path);
            *before.get_mut("approvals").unwrap() -= asked;
            *before.get_mut("hub_notes").unwrap() += asked + lent;
        }
        for table in [
            "access_grants",
            "access_refusals",
            "access_wrote",
            "access_threads",
        ] {
            before.remove(table);
        }
        let workers = before.remove("swarm_workers");
        let seeds = match before.contains_key("model_prices") {
            true => seeded_prices(&path),
            false => 0,
        };
        let hub = migrate(dir.path()).await;
        assert_eq!(schema_of(&path).unwrap(), Some(SCHEMA_VERSION), "{name}");
        let after = row_counts(&path);
        *before.get_mut("projects").unwrap() += computers_alone;
        if let Some(prices) = before.get_mut("model_prices") {
            *prices += seeded_prices(&path) - seeds;
        }
        if let Some(moving) = before.get_mut("moving").filter(|_| version < 44) {
            *moving = after["threads"];
        }
        if let Some(revisions) = before.get_mut("usage_revision") {
            *revisions = 1;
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
            for f in hub.session_files(t.id, None).await.unwrap() {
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

#[tokio::test]
async fn a_database_made_before_corra_spend_opens_and_keeps_its_usage() {
    let dir = fixture_of("corra-v51.db");
    let hub = migrate(dir.path()).await;
    assert_eq!(
        schema_of(&dir.path().join("corra.db")).unwrap(),
        Some(SCHEMA_VERSION)
    );
    let report = hub
        .db()
        .usage_report(
            corra_proto::app::UsageRange::All,
            corra_proto::app::UsageFilter::default(),
            None,
            Some("UTC".into()),
            now_ms(),
        )
        .await
        .unwrap();
    assert!(report.machines.is_empty());
    assert!(report.exa.is_empty());
    assert!(report.totals.turns > 0);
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
    assert!(
        !p.trusted,
        "a project that could manage Corra is an ordinary one now"
    );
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
    assert!(hub.approval(&asked).await.is_none());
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
    let tokens: i64 = corra_core::packed::open(dir.path().join("corra.db"))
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

fn shape(path: &Path) -> Vec<String> {
    let c = corra_core::packed::open(path).unwrap();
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
    drop(Db::open(&fresh, corra_hub::db::Checkpoints::Sqlite, || {}).unwrap());
    let made = fixture_of("corra-v18.db");
    let old = made.path().join("corra.db");
    drop(Db::open(&old, corra_hub::db::Checkpoints::Sqlite, || {}).unwrap());
    assert_eq!(shape(&fresh), shape(&old));
}

#[tokio::test]
async fn a_database_older_than_the_starting_schema_is_refused() {
    let dir = fixture();
    let c = corra_core::packed::open(dir.path().join("corra.db")).unwrap();
    c.pragma_update(None, "user_version", 17).unwrap();
    drop(c);
    assert!(open(dir.path()).await.is_err());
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
        let c = corra_core::packed::open(&path).unwrap();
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
    let started_as_stored: i64 = corra_core::packed::open(&path)
        .unwrap()
        .query_row(
            "SELECT count(*) FROM events WHERE thread = ?1 AND json_extract(data, '$.item.name') = 'acp:execute'",
            [thread.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(started_as_stored, 1201);
    hub.thread_ready(thread).await.unwrap();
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
    hub.upgrade_tool_calls().await.unwrap();
    let waiting: i64 = corra_core::packed::open(&path)
        .unwrap()
        .query_row("SELECT count(*) FROM tool_calls_to_upgrade", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(waiting, 0);
}

fn bytes_this_thread_read() -> u64 {
    std::fs::read_to_string("/proc/thread-self/io")
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("rchar: "))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
fn migrating_reads_none_of_the_event_bodies_it_leaves_alone() {
    let dir = fixture();
    let path = dir.path().join("corra.db");
    let body = "x".repeat(40 << 10);
    {
        let c = corra_core::packed::open(&path).unwrap();
        let (tid, last): (String, i64) = c
            .query_row(
                "SELECT id, last_seq FROM threads WHERE title = 'lead the fixture work'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        c.execute_batch("BEGIN").unwrap();
        for i in 1..=300 {
            let (kind, data) = if i % 2 == 0 {
                (
                    "item_completed",
                    json!({
                        "kind": "item_completed",
                        "turn": "t9",
                        "item": { "id": format!("big-{i}"), "type": "tool_call", "name": "mcp__corra__threads_list", "input": {}, "output": body, "status": "completed" }
                    }),
                )
            } else {
                (
                    "turn_started",
                    json!({ "kind": "turn_started", "turn": format!("t{i}"), "input": [{ "type": "text", "text": body }] }),
                )
            };
            c.execute(
                "INSERT INTO events(thread, seq, ts, kind, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![tid, last + i, 1_764_000_010_000 + i, kind, data.to_string()],
            )
            .unwrap();
        }
        c.execute(
            "UPDATE threads SET last_seq = ?2 WHERE id = ?1",
            rusqlite::params![tid, last + 300],
        )
        .unwrap();
        c.execute_batch("COMMIT").unwrap();
    }
    let before = bytes_this_thread_read();
    drop(Db::open(&path, corra_hub::db::Checkpoints::Sqlite, || {}).unwrap());
    let read = bytes_this_thread_read() - before;
    assert!(
        read < 3 << 20,
        "migrating read {read} bytes, though the 12 MB of event bodies need no change at start"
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
        let c = corra_core::packed::open(dir.path().join("corra.db")).unwrap();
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
    let c = corra_core::packed::open(path).unwrap();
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
            json!({ "thread": lead, "turn": "t1", "action": "secret.request" }).to_string(),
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
    drop(Db::open(&path, corra_hub::db::Checkpoints::Sqlite, || {}).unwrap());
    let c = corra_core::packed::open(&path).unwrap();
    let approval: (String, String) = c
        .query_row(
            "SELECT action, input FROM approvals WHERE id = 'a-old'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(approval, ("secret.request".to_string(), "null".to_string()));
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
    let corra_proto::app::HubToApp::Snapshot { sent, .. } = hub.snapshot().await.unwrap() else {
        panic!("expected a snapshot");
    };
    assert_eq!(sent.unwrap().get(&lead), Some(&1_764_000_002_000));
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
    corra_core::packed::open(path)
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
    drop(Db::open(&path, corra_hub::db::Checkpoints::Sqlite, || {}).unwrap());
    assert_eq!(schema_of(&path).unwrap(), Some(SCHEMA_VERSION));

    let dir = fixture_of("corra-v20.db");
    let path = dir.path().join("corra.db");
    recreate_thread_files(
        &path,
        "CREATE TABLE thread_files (thread TEXT NOT NULL, path TEXT NOT NULL, part INTEGER NOT NULL, data BLOB NOT NULL, PRIMARY KEY (thread, path, part))",
    );
    assert!(Db::open(&path, corra_hub::db::Checkpoints::Sqlite, || {}).is_err());
    assert_eq!(schema_of(&path).unwrap(), Some(20));
    let c = corra_core::packed::open(&path).unwrap();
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
        let c = corra_core::packed::open(&path).unwrap();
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
    let setups = hub.project_setups(project).await;
    let [log] = &setups[..] else {
        panic!("{setups:?}")
    };
    assert_eq!(
        (log.machine, log.ok, log.at, log.log.as_str()),
        (laptop, false, 5, "boom")
    );
    let c = corra_core::packed::open(&path).unwrap();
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
        let c = corra_core::packed::open(&path).unwrap();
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
    let s = hub.settings();
    assert_eq!((s.retention_days, s.auto_settle_days), (Some(10), Some(3)));
    assert_eq!((s.compact_idle, s.compact_over), (true, 200_000));
    assert_eq!(
        s.auto_compact_window,
        corra_proto::app::AutoCompact::Tokens(600_000)
    );
    assert_eq!(
        corra_hub::providers::hub_id(&hub).await.unwrap(),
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
    let c = corra_core::packed::open(path).unwrap();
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
    let c = corra_core::packed::open(&path).unwrap();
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
}

#[tokio::test]
async fn session_events_saved_before_their_choice_lists_read_with_empty_lists() {
    let dir = fixture_of("corra-v24.db");
    let path = dir.path().join("corra.db");
    let thread: ThreadId = {
        let c = corra_core::packed::open(&path).unwrap();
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
        let c = corra_core::packed::open(&path).unwrap();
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
    let named: Option<String> = corra_core::packed::open(&path)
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
    assert_eq!((p.rules.as_str(), p.script.as_str()), ("", ""));
    assert_eq!(p.env, ["FOO"]);
    assert!(hub.project_setups(p.id).await.first().is_some_and(|l| l.ok));
    let c = corra_core::packed::open(&path).unwrap();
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
    corra_core::packed::open(&path)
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
    let c = corra_core::packed::open(&path).unwrap();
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
    let on: bool = corra_core::packed::open(&path)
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
    let c = corra_core::packed::open(&path).unwrap();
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
    let c = corra_core::packed::open(&path).unwrap();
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
    let c = corra_core::packed::open(&path).unwrap();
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
    let kept: Vec<(String, i64)> = corra_core::packed::open(&path)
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
async fn turns_kept_before_estimates_are_estimated_once_the_hub_opens() {
    let dir = fixture_of("corra-v41.db");
    let path = dir.path().join("corra.db");
    let added = corra_core::packed::open(&path)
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
    let mut turns: Vec<(String, Option<f64>, Option<f64>)> = corra_core::packed::open(&path)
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
    let mut left = naming(&crate::db_file(dir.path()));
    assert_eq!(left.remove("thread_gone.thread"), Some(1));
    assert_eq!(left, BTreeMap::new());
}

#[tokio::test]
async fn an_older_database_gets_empty_field_clocks_and_delete_markers_work() {
    let dir = fixture_of("corra-v48.db");
    let hub = migrate(dir.path()).await;
    let path = dir.path().join("corra.db");
    let c = corra_core::packed::open(&path).unwrap();
    let changed: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM threads WHERE clocks <> '{}'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(changed, 0);
    let total: i64 = c
        .query_row("SELECT COUNT(*) FROM threads", [], |r| r.get(0))
        .unwrap();
    assert!(total > 0);
    let t = hub
        .db()
        .threads()
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    hub.change_thread(
        t.id,
        corra_hub::hub::ThreadChange {
            title: Some("changed after the migration".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let clocks: String = c
        .query_row(
            "SELECT clocks FROM threads WHERE id = ?1",
            [t.id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(clocks.contains("\"title\""), "{clocks}");
    hub.change_thread(
        t.id,
        corra_hub::hub::ThreadChange {
            hidden: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    hub.delete_thread(t.id).await.unwrap();
    let markers: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM thread_gone WHERE thread = ?1",
            [t.id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(markers, 1);
}

fn old_tool_calls(path: &std::path::Path, data: &[String]) -> (String, i64) {
    old_events(path, "item_completed", data)
}

fn old_events(path: &std::path::Path, kind: &str, data: &[String]) -> (String, i64) {
    let c = corra_core::packed::open(path).unwrap();
    let (tid, last): (String, i64) = c
        .query_row(
            "SELECT id, last_seq FROM threads WHERE title = 'lead the fixture work'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    for (i, d) in data.iter().enumerate() {
        let seq = last + 1 + i as i64;
        c.execute(
            "INSERT INTO events(thread, seq, ts, kind, data) VALUES (?1, ?2, ?3, ?5, ?4)",
            rusqlite::params![tid, seq, 1_764_000_010_000 + seq, d, kind],
        )
        .unwrap();
    }
    c.execute(
        "UPDATE threads SET last_seq = ?2 WHERE id = ?1",
        rusqlite::params![tid, last + data.len() as i64],
    )
    .unwrap();
    (tid, last)
}

#[tokio::test]
async fn turns_that_lost_their_conversation_are_marked_and_the_rest_stay_as_they_were() {
    let dir = fixture_of("corra-v61.db");
    let path = dir.path().join("corra.db");
    let ended = |error: &str| {
        json!({ "kind": "turn_completed", "turn": "t1", "outcome": "failed", "error": error })
            .to_string()
    };
    let lost = ended(
        "Codex couldn't reopen this conversation (gone). Your saved conversation was kept, so its history isn't lost.",
    );
    let other = ended("Something else went wrong");
    let broken = format!("{}…", &lost[..lost.len() - 2]);
    let (tid, last) = old_events(
        &path,
        "turn_completed",
        &[lost, other.clone(), broken.clone()],
    );
    let hub = open(dir.path()).await.unwrap();
    drop(hub);
    let c = corra_core::packed::open(&path).unwrap();
    let at = |seq: i64| -> String {
        c.query_row(
            "SELECT data FROM events WHERE thread = ?1 AND seq = ?2",
            rusqlite::params![tid, seq],
            |r| r.get(0),
        )
        .unwrap()
    };
    let marked: Value = serde_json::from_str(&at(last + 1)).unwrap();
    assert_eq!(marked["session_lost"], true);
    assert_eq!(at(last + 2), other);
    assert_eq!(at(last + 3), broken);
}

fn called(name: &str) -> String {
    json!({
        "kind": "item_completed",
        "turn": "t1",
        "item": { "id": name, "type": "tool_call", "name": name, "input": {}, "status": "completed" }
    })
    .to_string()
}

fn name_at(path: &std::path::Path, thread: &str, seq: i64) -> Option<String> {
    corra_core::packed::open(path)
        .unwrap()
        .query_row(
            "SELECT CASE WHEN json_valid(data) THEN json_extract(data, '$.item.name') END FROM events WHERE thread = ?1 AND seq = ?2",
            rusqlite::params![thread, seq],
            |r| r.get(0),
        )
        .unwrap()
}

#[tokio::test]
async fn a_rename_leaves_an_event_that_took_over_its_seq_after_a_rewind() {
    let dir = fixture_of("corra-v18.db");
    let path = dir.path().join("corra.db");
    let (tid, last) = old_tool_calls(&path, &[called("acp:read"), called("acp:execute")]);
    let hub = open(dir.path()).await.unwrap();
    let c = corra_core::packed::open(&path).unwrap();
    let page =
        corra_hub::schema::tool_call_page(&c, &tid, "item_completed", 0, usize::MAX).unwrap();
    assert_eq!(page.changes.len(), 2);
    c.execute(
        "DELETE FROM events WHERE thread = ?1 AND seq > ?2",
        rusqlite::params![tid, last + 1],
    )
    .unwrap();
    c.execute(
        "INSERT INTO events(thread, seq, ts, kind, packed) VALUES (?1, ?2, ?3, 'item_completed', ?4)",
        rusqlite::params![tid, last + 2, corra_proto::now_ms(), called("Read")],
    )
    .unwrap();
    let changed = corra_hub::schema::apply_tool_call_changes(&c, &page.changes).unwrap();
    assert_eq!(changed, 1);
    assert_eq!(name_at(&path, &tid, last + 1).as_deref(), Some("Read"));
    assert_eq!(name_at(&path, &tid, last + 2).as_deref(), Some("Read"));
    drop(hub);
}

#[tokio::test]
async fn an_unreadable_event_keeps_its_thread_readable_and_stays_as_it_was() {
    let dir = fixture_of("corra-v18.db");
    let path = dir.path().join("corra.db");
    let broken = r#"{"kind":"item_completed","item":{"type":"tool_call","name":"acp:read""#;
    let (tid, last) = old_tool_calls(
        &path,
        &[
            called("acp:execute"),
            broken.to_string(),
            called("acp:read"),
        ],
    );
    let hub = open(dir.path()).await.unwrap();
    hub.thread_ready(tid.parse().unwrap()).await.unwrap();
    assert_eq!(name_at(&path, &tid, last + 1).as_deref(), Some("Bash"));
    assert_eq!(name_at(&path, &tid, last + 3).as_deref(), Some("Read"));
    let kept: String = corra_core::packed::open(&path)
        .unwrap()
        .query_row(
            "SELECT data FROM events WHERE thread = ?1 AND seq = ?2",
            rusqlite::params![tid, last + 2],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, broken);
}

#[tokio::test]
async fn a_hub_from_before_the_change_log_lists_everything_it_had_for_laptop_copies() {
    let dir = fixture_of("corra-v48.db");
    let _hub = migrate(dir.path()).await;
    let c = corra_core::packed::open(dir.path().join("corra.db")).unwrap();
    for (table, kind) in [
        ("machines", "machine"),
        ("projects", "project"),
        ("threads", "thread"),
    ] {
        let (had, missing): (i64, i64) = c
            .query_row(
                &format!(
                    "SELECT COUNT(*), COALESCE(SUM(NOT EXISTS (
                         SELECT 1 FROM changes c WHERE c.kind = '{kind}' AND c.id = t.id)), 0)
                     FROM {table} t"
                ),
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(had > 0, "the fixture has {table}");
        assert_eq!(missing, 0, "{missing} of {had} {table} never reach a copy");
    }
    let (rows, numbers): (i64, i64) = c
        .query_row("SELECT COUNT(*), COUNT(DISTINCT n) FROM changes", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(rows, numbers, "each change has its own number");
}

#[tokio::test]
async fn a_size_from_before_corra_kept_who_chose_it_counts_as_chosen_unless_it_was_the_usual_one() {
    let dir = fixture_of("corra-v66.db");
    let path = dir.path().join("corra.db");
    corra_core::packed::open(&path)
        .unwrap()
        .execute_batch(
            "UPDATE projects SET size = '8x16' WHERE name = 'fixture-disk';
             DELETE FROM changes WHERE kind = 'project';",
        )
        .unwrap();
    let hub = migrate(dir.path()).await;
    let chosen = async |name: &str| {
        let p = hub.db().project_by_name(name).await.unwrap().unwrap();
        (p.size, p.size_chosen)
    };
    assert_eq!(chosen("fixture-disk").await, ("8x16".into(), true));
    assert_eq!(chosen("fixture").await, ("4x8".into(), false));
    let told: i64 = corra_core::packed::open(&path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM changes c JOIN projects p ON p.id = c.id
              WHERE c.kind = 'project' AND p.name = 'fixture-disk' AND c.n > 0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(told, 1, "laptops' copies never hear of it");
}

#[tokio::test]
async fn a_merge_asked_before_the_yes_covered_its_base_has_to_be_asked_again() {
    let dir = fixture_of("corra-v68.db");
    let path = dir.path().join("corra.db");
    let c = corra_core::packed::open(&path).unwrap();
    let thread: String = c
        .query_row("SELECT id FROM threads LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let id = format!("hub-{}", new_id());
    c.execute(
        "INSERT INTO approvals (id, thread, machine, turn, action, input, call)
         VALUES (?1, ?2, NULL, 'turn', 'github.pr.merge', ?3, 1)",
        rusqlite::params![
            id,
            thread,
            json!({ "repo": "o/r", "number": 7, "sha": "a", "method": "squash" }).to_string()
        ],
    )
    .unwrap();
    drop(c);
    let hub = migrate(dir.path()).await;
    assert!(hub.approval(&id).await.is_none());
}

#[tokio::test]
async fn what_waited_on_a_yes_for_github_goes_and_a_secret_still_waits() {
    let dir = fixture_of("corra-v87.db");
    let path = dir.path().join("corra.db");
    let c = corra_core::packed::open(&path).unwrap();
    let thread: String = c
        .query_row(
            "SELECT id FROM threads WHERE settled_at IS NULL AND hidden_at IS NULL LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let repo = json!({ "kind": "repo", "repo": "o/r", "push": true });
    let env = json!({ "kind": "env", "key": "k", "label": "Stripe", "var": "STRIPE_KEY" });
    let ask = |things: &[&Value]| json!({ "project": "p", "things": things, "why": "w", "hours": 2, "always": false });
    for (id, action, input) in [
        ("push", "git.push", json!({})),
        ("merge", "github.pr.merge", json!({})),
        ("secret", "secret.request", json!({})),
        ("repo", "access.request", ask(&[&env, &repo])),
        ("env", "access.request", ask(&[&env])),
    ] {
        c.execute(
            "INSERT INTO approvals (id, thread, turn, action, input) VALUES (?1, ?2, 't', ?3, ?4)",
            rusqlite::params![format!("mine-{id}"), thread, action, input.to_string()],
        )
        .unwrap();
    }
    let asked = json!({ "id": "x", "turn": "t", "request": { "type": "hub_action", "action": "access.request", "input": ask(&[&repo, &env]) } });
    c.execute(
        "INSERT INTO events (thread, seq, ts, kind, data) SELECT ?1, last_seq + 1, 1, 'request', ?2 FROM threads WHERE id = ?1",
        [&thread, &asked.to_string()],
    )
    .unwrap();
    drop(Db::open(&path, corra_hub::db::Checkpoints::Sqlite, || {}).unwrap());
    let c = corra_core::packed::open(&path).unwrap();
    let strings = |q: &str| -> Vec<String> {
        let mut found = c.prepare(q).unwrap();
        let found = found.query_map([], |r| r.get(0)).unwrap();
        found.map(Result::unwrap).collect()
    };
    assert_eq!(
        strings("SELECT id FROM approvals WHERE id LIKE 'mine-%' ORDER BY id"),
        ["mine-secret"]
    );
    let shown =
        strings("SELECT data ->> '$.text' FROM events WHERE kind = 'notice' ORDER BY ts LIMIT 1");
    assert!(
        shown[0].contains("o/r") && shown[0].contains("Stripe"),
        "{shown:?}"
    );
}

#[tokio::test]
async fn threads_that_never_asked_in_the_cloud_still_dont_after_bypass_was_split() {
    let dir = fixture_of("corra-v71.db");
    let old = corra_core::packed::open(dir.path().join("corra.db")).unwrap();
    let bypass = r#"{"model":"opus","permission_mode":"bypassPermissions"}"#;
    old.execute("UPDATE threads SET settings = ?1", [bypass])
        .unwrap();
    let paired: Vec<String> = old
        .prepare("SELECT t.id FROM threads t JOIN machines m ON m.id = t.machine WHERE m.provider = 'existing'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    drop(old);
    let hub = migrate(dir.path()).await;
    let threads = hub.db().threads().await.unwrap();
    let mut seen = std::collections::BTreeSet::new();
    for t in threads {
        let cloud = t.agent == AgentKind::Claude && !paired.contains(&t.id.to_string());
        let mode = if cloud {
            "bypassEverything"
        } else {
            "bypassPermissions"
        };
        assert_eq!(t.settings.permission_mode.as_deref(), Some(mode), "{t:?}");
        seen.insert((t.agent.as_str(), cloud));
    }
    assert!(
        seen.contains(&("claude", true)) && seen.contains(&("claude", false)),
        "{seen:?}"
    );
}

#[tokio::test]
async fn a_thread_with_no_mode_keeps_what_it_ran_in_and_the_last_mode_picked_is_forgotten() {
    let dir = fixture_of("corra-v86.db");
    let old = corra_core::packed::open(dir.path().join("corra.db")).unwrap();
    old.execute_batch(
        r#"UPDATE threads SET settings = '{"model":"opus"}';
           DELETE FROM agent_picks;
           INSERT INTO agent_picks (agent, settings)
             VALUES ('claude', '{"effort":"high","permission_mode":"default"}');"#,
    )
    .unwrap();
    drop(old);
    let hub = migrate(dir.path()).await;
    let threads = hub.db().threads().await.unwrap();
    assert!(!threads.is_empty());
    for t in threads {
        let ran_in = match t.agent {
            AgentKind::Codex => "agent",
            AgentKind::Opencode => "build",
            AgentKind::Grok => unreachable!("it came later"),
            AgentKind::Claude | AgentKind::Antigravity => "default",
        };
        assert_eq!(t.settings.permission_mode.as_deref(), Some(ran_in), "{t:?}");
    }
    let pick = hub.pick(AgentKind::Claude).await.unwrap().settings;
    assert_eq!(pick.effort.as_deref(), Some("high"));
    assert_eq!(pick.permission_mode, None);
}

#[tokio::test]
async fn a_projects_tools_and_packages_become_the_first_lines_of_its_script() {
    let dir = fixture_of("corra-v77.db");
    corra_core::packed::open(dir.path().join("corra.db"))
        .unwrap()
        .execute_batch(
            "UPDATE projects SET packages = '[\"ripgrep\"]', script = '', provider = 'existing' WHERE name = 'fixture-disk';",
        )
        .unwrap();
    let hub = migrate(dir.path()).await;
    let script = async |name: &str| {
        let p = hub.db().project_by_name(name).await.unwrap().unwrap();
        assert_eq!(p.script_by, ScriptBy::User);
        p.script
    };
    assert_eq!(
        script("fixture").await,
        "apt-get update -qq\n\
         apt-get install -y -qq --no-install-recommends ffmpeg\n\
         mise use -g node@22 go@latest\n\
         cargo fetch\n"
    );
    assert_eq!(
        script("fixture-disk").await,
        "[ \"$(id -u)\" = 0 ] || sudo=\"sudo -n\"\n\
         $sudo apt-get update -qq\n\
         $sudo apt-get install -y -qq --no-install-recommends ripgrep\n"
    );
}

#[tokio::test]
async fn threads_started_before_their_turn_was_kept_find_it_in_their_starters_history() {
    let dir = fixture_of("corra-v82.db");
    let path = dir.path().join("corra.db");
    let c = corra_core::packed::open(&path).unwrap();
    let (project, lead): (String, String) = c
        .query_row(
            "SELECT project, started_by FROM threads WHERE started_by IS NOT NULL LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    c.execute("DELETE FROM threads WHERE started_by = ?1", [&lead])
        .unwrap();
    c.execute("DELETE FROM events WHERE thread = ?1", [&lead])
        .unwrap();
    for (seq, ts, turn) in [(1, 1_000_000, "first"), (2, 2_000_000, "second")] {
        c.execute(
            "INSERT INTO events(thread, seq, ts, kind, data) VALUES (?1, ?2, ?3, 'turn_started', ?4)",
            rusqlite::params![
                lead,
                seq,
                ts,
                json!({ "kind": "turn_started", "turn": turn, "input": [], "settings": {} })
                    .to_string()
            ],
        )
        .unwrap();
    }
    let started = [
        ("before any turn", 100_000),
        ("a minute later", 150_000),
        ("much later", 900_000),
        ("in the first", 1_000_500),
        ("late in the first", 1_999_000),
        ("in the second", 2_000_100),
    ]
    .map(|(title, at)| {
        let id = new_id().to_string();
        c.execute(
            "INSERT INTO threads(id, project, title, agent, cwd, status, created_at, updated_at, started_by, nested)
             VALUES (?1, ?2, ?3, 'claude', '~', 'idle', ?4, ?4, ?5, 1)",
            rusqlite::params![id, project, title, at, lead],
        )
        .unwrap();
        id
    });
    drop(c);

    let hub = migrate(dir.path()).await;
    let mut groups = vec![];
    for id in &started {
        let t = hub.db().thread(id.parse().unwrap()).await.unwrap().unwrap();
        groups.push(t.started_in.unwrap());
    }
    assert_eq!(
        groups,
        [
            started[0].as_str(),
            &started[0],
            &started[2],
            "first",
            "first",
            "second"
        ]
    );
    let lead = hub
        .db()
        .thread(lead.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lead.started_in, None);
}

#[tokio::test]
async fn managers_become_ordinary_projects_and_lent_access_ends_when_managers_become_threads() {
    let dir = fixture_of("corra-v90.db");
    let path = dir.path().join("corra.db");
    let c = corra_core::packed::open(&path).unwrap();
    let asker: String = c
        .query_row(
            "SELECT thread FROM access_grants WHERE always = 0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let card: String = c
        .query_row("SELECT request FROM access_grants", [], |r| r.get(0))
        .unwrap();
    let answers = [
        json!({ "id": card, "response": { "type": "allow", "always": false } }),
        json!({ "id": card, "response": { "type": "cancelled", "why": "time" } }),
    ];
    for answer in answers {
        c.execute(
            "INSERT INTO events (thread, seq, ts, kind, packed)
               SELECT thread, MAX(seq) + 1, MAX(ts) + 1, 'request_resolved', ?2 FROM events WHERE thread = ?1",
            [&asker, &answer.to_string()],
        )
        .unwrap();
    }
    c.execute(
        "INSERT INTO hub_notes (id, thread, text, at, request, needs_grant, reopens, state)
           VALUES ('allowed', ?1, 'The user allowed it', 1, ?2, 1, 0, 'due')",
        [&asker, &card],
    )
    .unwrap();
    let managing: i64 = c
        .query_row("SELECT COUNT(*) FROM projects WHERE trusted", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(managing > 0);
    let threads: i64 = c
        .query_row("SELECT COUNT(*) FROM threads", [], |r| r.get(0))
        .unwrap();
    drop(c);

    let hub = migrate(dir.path()).await;
    assert!(hub.homes().await.unwrap().is_empty());
    let asker: ThreadId = asker.parse().unwrap();
    assert_eq!(hub.db().threads().await.unwrap().len() as i64, threads);
    assert!(hub.db().open_requests(asker).await.unwrap().is_empty());
    let events = hub.db().events_after(asker, 0, 1000).await.unwrap();
    let said: Vec<String> = events
        .into_iter()
        .filter_map(|e| {
            if let Event::Notice { text, .. } = e.event {
                Some(text)
            } else {
                None
            }
        })
        .collect();
    let about = |name: &str| said.iter().filter(|t| t.contains(name)).count();
    assert_eq!((about("Allowed"), about("Waiting")), (3, 1), "{said:?}");

    let c = corra_core::packed::open(&path).unwrap();
    let notes: Vec<(String, String)> = c
        .prepare("SELECT text, state FROM hub_notes WHERE thread = ?1 AND id != 'note-fixture' ORDER BY text")
        .unwrap()
        .query_map([asker.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes[0].0.contains("Allowed") && notes[1].0.contains("Waiting"));
    assert!(notes.iter().all(|(_, state)| state == "held"));
}
