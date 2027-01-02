use corra_hub::db::Db;
use corra_hub::hub::{Hub, HubRef, NewProject, Outbound};
use corra_hub::providers::Providers;
use corra_hub::secrets::Secrets;
use corra_hub::usage::{self, accounts};
use corra_proto::app::HubToApp;
use corra_proto::{
    AgentKind, AgentSettings, AgentUsage, Event, Thread, ThreadStatus, TurnOutcome, UsageWindow,
    new_id, now_ms,
};
use serde_json::json;

use super::schema::{fixture_of, migrate};

async fn ingest(hub: &HubRef, u: AgentUsage) -> AgentUsage {
    let account = match u.account.clone() {
        Some(account) => account,
        None => hub
            .hub_account(u.agent)
            .await
            .unwrap_or_else(|| accounts::of_machine(None)),
    };
    usage::ingest_usage(hub, account, u).await
}

async fn is_blocked(hub: &HubRef, agent: AgentKind, now: i64) -> bool {
    usage::load(hub, agent, now)
        .await
        .is_some_and(|u| u.windows.iter().any(|w| w.blocked))
}

fn some_thread(agent: AgentKind) -> Thread {
    Thread {
        id: new_id(),
        project: new_id(),
        title: "a thread".into(),
        agent,
        machine: None,
        session_id: None,
        cwd: "/tmp".into(),
        settings: Default::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: now_ms(),
        updated_at: now_ms(),
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
    }
}

async fn test_hub() -> (tempfile::TempDir, HubRef) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(
        &dir.path().join("corra.db"),
        corra_hub::db::Checkpoints::Sqlite,
        || {},
    )
    .unwrap();
    let secrets = Secrets::open(db.clone(), dir.path()).await.unwrap();
    let hub = Hub::new(
        db,
        Providers::new("http://127.0.0.1".into()),
        secrets,
        dir.path().to_path_buf(),
        corra_hub::blobs::Store::new(dir.path(), None),
    );
    (dir, hub)
}

#[tokio::test]
async fn runner_reported_usage_is_persisted_broadcast_and_clears_stale_claude_error() {
    let (dir, hub) = test_hub().await;
    let now = now_ms();
    let reset_5h = now + 3_600_000;
    let reset_7d = now + 5 * 86_400_000;

    store(
        &dir,
        &AgentUsage {
            source: None,
            account: None,
            agent: AgentKind::Claude,
            updated_at: now - 60_000,
            windows: vec![],
            error: Some("Claude token wasn't accepted by the usage endpoint".into()),
            refreshable: true,
            complete: false,
        },
    );
    assert!(usage::load(&hub, AgentKind::Claude, now).await.is_none());

    let mut rx = hub.subscribe();
    ingest(
        &hub,
        AgentUsage {
            source: None,
            account: None,
            agent: AgentKind::Claude,
            updated_at: now,
            windows: vec![
                UsageWindow {
                    source: None,
                    key: "five_hour".into(),
                    label: "5-hour".into(),
                    used_pct: Some(34.0),
                    resets_at: Some(reset_5h),
                    blocked: false,
                    detail: None,
                },
                UsageWindow {
                    source: None,
                    key: "seven_day".into(),
                    label: "Weekly".into(),
                    used_pct: Some(77.0),
                    resets_at: Some(reset_7d),
                    blocked: false,
                    detail: None,
                },
            ],
            error: None,
            refreshable: false,
            complete: false,
        },
    )
    .await;
    let msg = rx.try_recv().unwrap();
    assert!(matches!(
        &*msg,
        Outbound::All(HubToApp::Usage { usage }) if usage.agent == AgentKind::Claude && usage.windows.len() == 2
    ));

    let loaded = usage::load(&hub, AgentKind::Claude, now).await.unwrap();
    assert_eq!(loaded.windows[0].used_pct, Some(34.0));
    assert_eq!(loaded.windows[1].used_pct, Some(77.0));

    store(
        &dir,
        &AgentUsage {
            source: None,
            account: None,
            agent: AgentKind::Antigravity,
            updated_at: now - 30_000,
            windows: vec![UsageWindow {
                source: None,
                key: "gemini-5h".into(),
                label: "Gemini · 5-hour".into(),
                used_pct: Some(63.0),
                resets_at: Some(reset_5h),
                blocked: false,
                detail: None,
            }],
            error: Some("machine did not answer in time".into()),
            refreshable: true,
            complete: false,
        },
    );
    let agy_loaded = usage::load(&hub, AgentKind::Antigravity, now)
        .await
        .unwrap();
    assert!(!agy_loaded.refreshable);
    assert_eq!(agy_loaded.error, None);
    assert_eq!(agy_loaded.windows[0].used_pct, Some(63.0));
}

#[tokio::test]
async fn one_agents_limit_leaves_the_others_alone() {
    let (_dir, hub) = test_hub().await;
    let reset = now_ms() + 3_600_000;
    let mut blocked = window("five_hour", "5-hour", 100.0, reset);
    blocked.blocked = true;
    ingest(
        &hub,
        reading(vec![blocked, window("seven_day", "Weekly", 30.0, reset)]),
    )
    .await;

    let claude = usage::load(&hub, AgentKind::Claude, now_ms())
        .await
        .unwrap();
    assert_eq!(claude.windows.len(), 2);
    assert!(claude.windows[0].blocked);
    assert!(
        usage::load(&hub, AgentKind::Antigravity, now_ms())
            .await
            .is_none()
    );

    let p = hub
        .create_project(NewProject {
            name: "demo".into(),
            provider: Some("modal".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let t = Thread {
        project: p.id,
        ..some_thread(AgentKind::Antigravity)
    };
    hub.db().insert_thread(&t).await.unwrap();

    hub.append(
        t.id,
        None,
        now_ms(),
        Event::TurnCompleted {
            turn: "t1".into(),
            outcome: TurnOutcome::Failed,
            usage: None,
            error: Some("RESOURCE_EXHAUSTED (code 429): You have exhausted your capacity on this model. Your quota will reset after 2s.".into()),
            anchor: None,
            resets_at: None,
            summary: None, session_lost: false,
        },
    )
    .await
    .unwrap();

    let agy = usage::load(&hub, AgentKind::Antigravity, now_ms())
        .await
        .unwrap();
    assert_eq!(agy.windows.len(), 1);
    assert!(agy.windows[0].blocked);

    hub.append(
        t.id,
        None,
        now_ms(),
        Event::TurnCompleted {
            turn: "t2".into(),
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

    assert!(
        usage::load(&hub, AgentKind::Antigravity, now_ms())
            .await
            .is_none()
    );
    let claude_after = usage::load(&hub, AgentKind::Claude, now_ms())
        .await
        .unwrap();
    assert!(claude_after.windows[0].blocked);
}

fn store(dir: &tempfile::TempDir, u: &AgentUsage) {
    crate::db_file(dir.path())
        .execute(
            "INSERT INTO usage_readings (agent, account, at, reading) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(agent, account) DO UPDATE SET at = excluded.at, reading = excluded.reading",
            rusqlite::params![
                u.agent.as_str(),
                accounts::of_machine(None),
                u.updated_at,
                serde_json::to_string(u).unwrap()
            ],
        )
        .unwrap();
}

fn window(key: &str, label: &str, used: f64, resets_at: i64) -> UsageWindow {
    UsageWindow {
        source: None,
        key: key.into(),
        label: label.into(),
        used_pct: Some(used),
        resets_at: Some(resets_at),
        blocked: false,
        detail: None,
    }
}

fn reading(windows: Vec<UsageWindow>) -> AgentUsage {
    AgentUsage {
        source: None,
        account: None,
        agent: AgentKind::Claude,
        updated_at: now_ms(),
        windows,
        error: None,
        refreshable: false,
        complete: false,
    }
}

async fn shown(hub: &HubRef, at: i64) -> Vec<(String, String, Option<f64>)> {
    usage::load(hub, AgentKind::Claude, at)
        .await
        .map(|u| u.windows)
        .unwrap_or_default()
        .into_iter()
        .map(|w| (w.key, w.label, w.used_pct))
        .collect()
}

#[tokio::test]
async fn fable_stays_after_a_reading_without_it_and_shows_once_under_its_name() {
    let (_dir, hub) = test_hub().await;
    let now = now_ms();
    let (h5, d7) = (now + 3_600_000, now + 5 * 86_400_000);

    ingest(
        &hub,
        reading(vec![
            window("five_hour", "5-hour", 60.0, h5),
            window("seven_day", "Weekly", 30.0, d7),
            window("seven_day_overage_included", "Weekly (Fable)", 1.0, d7),
        ]),
    )
    .await;
    ingest(
        &hub,
        reading(vec![window(
            "seven_day_overage_included",
            "Weekly (Fable)",
            2.0,
            d7,
        )]),
    )
    .await;
    ingest(
        &hub,
        reading(vec![
            window("five_hour", "5-hour", 65.0, h5),
            window("seven_day", "Weekly", 31.0, d7),
        ]),
    )
    .await;
    assert_eq!(
        shown(&hub, now).await,
        [
            ("five_hour".into(), "5-hour".into(), Some(65.0)),
            ("seven_day".into(), "Weekly".into(), Some(31.0)),
            (
                "seven_day_overage_included".into(),
                "Weekly (Fable)".into(),
                Some(2.0)
            ),
        ]
    );
}

async fn everything(
    hub: &HubRef,
    thread: Option<corra_proto::ThreadId>,
) -> corra_proto::app::UsageReport {
    hub.db()
        .usage_report(
            corra_proto::app::UsageRange::All,
            Default::default(),
            thread,
            None,
            now_ms(),
        )
        .await
        .unwrap()
}

async fn turn(hub: &HubRef, thread: corra_proto::ThreadId, id: &str, model: &str) {
    hub.append(
        thread,
        None,
        now_ms(),
        Event::TurnCompleted {
            turn: id.into(),
            outcome: TurnOutcome::Completed,
            usage: Some(corra_proto::Usage {
                input_tokens: 1_000_000,
                output_tokens: 0,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cost_usd: None,
                duration_ms: None,
                reasoning_tokens: None,
                models: vec![corra_proto::ModelUsage {
                    model: model.into(),
                    input_tokens: 1_000_000,
                    output_tokens: 0,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    cost_usd: None,
                    reasoning_tokens: None,
                }],
            }),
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

async fn priced(hub: &HubRef) -> Vec<(String, f64, u64)> {
    let mut models: Vec<(String, f64, u64)> = everything(hub, None)
        .await
        .models
        .into_iter()
        .map(|g| (g.key, g.totals.estimated_usd, g.totals.unpriced_tokens))
        .collect();
    models.sort_by(|a, b| a.0.cmp(&b.0));
    models
}

#[tokio::test]
async fn a_turn_keeps_the_price_it_was_given_and_unknown_models_are_priced_once_listed() {
    let doc = r#"{"opencode":{"models":{"big-pickle":{"cost":{"input":0,"output":0}}}},
        "google":{"models":{"gemini-4-neon":{"name":"Gemini 4 Neon","cost":{"input":4,"output":16,"cache_read":0.2}}}},
        "elsewhere":{"models":{"gemini-4-neon":{"cost":{"input":99,"output":99}}}}}"#;
    let app =
        axum::Router::new().route("/api.json", axum::routing::get(move || async move { doc }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api.json", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let (_dir, hub) = test_hub().await;
    let thread = opencode_thread(&hub).await;

    turn(&hub, thread, "t1", "claude-mythos-5-20261001").await;
    turn(&hub, thread, "t2", "mystery-1").await;
    assert_eq!(
        priced(&hub).await,
        [
            ("claude-mythos-5-20261001".into(), 10.0, 0),
            ("mystery-1".into(), 0.0, 1_000_000)
        ],
        "before any fetch, the seeded prices price a model models.dev doesn't list"
    );

    let listed = corra_hub::model_prices::fetch(hub.http(), &url)
        .await
        .unwrap();
    assert_eq!(listed.len(), 2);
    let now = now_ms();
    hub.db().save_prices(listed, now).await.unwrap();
    turn(&hub, thread, "t3", "gemini-4-neon-high").await;

    let gone = vec![corra_hub::model_prices::Listed {
        provider: "opencode".into(),
        model: "mystery-1".into(),
        name: None,
        price: corra_hub::model_prices::Price {
            input: 2.0,
            output: 2.0,
            cache_read: 2.0,
            cache_write: 2.0,
        },
    }];
    hub.db().save_prices(gone, now + 86_400_000).await.unwrap();
    turn(&hub, thread, "t4", "gemini-4-neon").await;
    assert_eq!(
        priced(&hub).await,
        [
            ("claude-mythos-5-20261001".into(), 10.0, 0),
            ("gemini-4-neon".into(), 3.0, 0),
            ("gemini-4-neon-high".into(), 4.0, 0),
            ("mystery-1".into(), 2.0, 0),
        ],
        "a turn keeps its price when models.dev drops the model, and a newly listed model prices its old turns"
    );
}

#[tokio::test]
async fn opencode_go_usage_is_read_with_the_key_and_replaces_the_last_reading() {
    let app = axum::Router::new().route(
        "/usage",
        axum::routing::get(|headers: axum::http::HeaderMap| async move {
            match headers.get("authorization").and_then(|v| v.to_str().ok()) {
                Some("Bearer go-key") => (
                    axum::http::StatusCode::OK,
                    r#"{"usage":{"rolling":{"status":"ok","percent":12,"resetsAt":"2099-01-01T00:00:00Z"},"weekly":{"status":"ok","percent":40,"resetsAt":"2099-01-05T00:00:00Z"}}}"#,
                ),
                Some("Bearer zen-only") => (
                    axum::http::StatusCode::FORBIDDEN,
                    r#"{"type":"error","error":{"type":"EntitlementError","message":"No subscription"}}"#,
                ),
                _ => (
                    axum::http::StatusCode::UNAUTHORIZED,
                    r#"{"type":"error","error":{"type":"AuthError","message":"Unauthorized"}}"#,
                ),
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/usage", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let (_dir, hub) = test_hub().await;
    let fetch = |key: &'static str| corra_hub::usage::opencode::fetch(hub.http(), &url, key);
    assert_eq!(fetch("zen-only").await.unwrap(), None);
    let refused = fetch("wrong").await.unwrap_err();
    assert!(
        format!("{refused:#}").contains("Unauthorized"),
        "{refused:#}"
    );
    let windows = fetch("go-key").await.unwrap().unwrap();

    let mut old = reading(vec![window(
        "monthly",
        "Go · Monthly",
        90.0,
        now_ms() + 86_400_000,
    )]);
    old.agent = AgentKind::Opencode;
    ingest(&hub, old).await;
    let mut now = reading(windows);
    now.agent = AgentKind::Opencode;
    now.complete = true;
    ingest(&hub, now).await;
    let shown: Vec<(String, Option<f64>)> = usage::load(&hub, AgentKind::Opencode, now_ms())
        .await
        .unwrap()
        .windows
        .into_iter()
        .map(|w| (w.key, w.used_pct))
        .collect();
    assert_eq!(
        shown,
        [
            ("five_hour".into(), Some(12.0)),
            ("seven_day".into(), Some(40.0))
        ]
    );
}

async fn opencode_thread(hub: &HubRef) -> corra_proto::ThreadId {
    let p = hub
        .create_project(NewProject {
            name: "oc".into(),
            provider: Some("modal".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let t = Thread {
        project: p.id,
        ..some_thread(AgentKind::Opencode)
    };
    hub.db().insert_thread(&t).await.unwrap();
    t.id
}

fn complete(source: &str, windows: Vec<UsageWindow>) -> AgentUsage {
    AgentUsage {
        source: Some(source.into()),
        account: None,
        agent: AgentKind::Opencode,
        complete: true,
        ..reading(windows)
    }
}

async fn opencode_limits(hub: &HubRef) -> Vec<(String, Option<f64>, bool)> {
    usage::load(hub, AgentKind::Opencode, now_ms())
        .await
        .map(|u| u.windows)
        .unwrap_or_default()
        .into_iter()
        .map(|w| (w.key, w.used_pct, w.blocked))
        .collect()
}

#[tokio::test]
async fn a_block_with_no_reset_stays_until_a_turn_of_that_agent_finishes() {
    let (_dir, hub) = test_hub().await;
    let meter = |used: f64, blocked: bool| UsageWindow {
        resets_at: None,
        blocked,
        ..window("plan.meter", "Plan · Meter", used, 0)
    };
    ingest(&hub, complete("acp-quota", vec![meter(60.0, false)])).await;
    ingest(
        &hub,
        AgentUsage {
            source: Some("hit".into()),
            account: None,
            agent: AgentKind::Opencode,
            ..reading(vec![meter(100.0, true)])
        },
    )
    .await;
    ingest(&hub, complete("acp-quota", vec![])).await;
    let meter_now = |limits: Vec<(String, Option<f64>, bool)>| {
        limits
            .into_iter()
            .find(|w| w.0 == "plan.meter")
            .map(|w| w.2)
    };
    assert_eq!(
        meter_now(opencode_limits(&hub).await),
        Some(true),
        "a blocked window with no reset stays through its source's reading that leaves it out"
    );
    usage::note_turn_completed(&hub, &some_thread(AgentKind::Opencode)).await;
    assert_eq!(
        meter_now(opencode_limits(&hub).await),
        Some(false),
        "a finished turn clears a block that had no reset"
    );
}

#[tokio::test]
async fn an_empty_reading_does_not_erase_a_previous_codex_reading() {
    let (_dir, hub) = test_hub().await;
    let now = now_ms();
    let codex = |windows| AgentUsage {
        agent: AgentKind::Codex,
        ..complete("codex", windows)
    };
    let used = window("primary", "5-hour", 39.0, now + 3 * 3_600_000);
    ingest(&hub, codex(vec![used])).await;
    ingest(&hub, codex(vec![])).await;
    let loaded = usage::load(&hub, AgentKind::Codex, now).await.unwrap();
    assert_eq!(loaded.windows.len(), 1);
    assert_eq!(loaded.windows[0].used_pct, Some(39.0));
}

#[tokio::test]
async fn each_limit_source_replaces_only_its_own_windows_and_a_hit_stays_until_it_clears() {
    let (_dir, hub) = test_hub().await;
    let thread = opencode_thread(&hub).await;
    let five = now_ms() + 3_600_000;
    let week = now_ms() + 5 * 86_400_000;
    let go = |used: f64| {
        complete(
            "opencode-go",
            vec![
                window("five_hour", "Go · 5-hour", used, five),
                window("seven_day", "Go · Weekly", 40.0, week),
            ],
        )
    };
    let quota = |used: f64| {
        complete(
            "acp-quota",
            vec![window("plan.credits", "Plan · Credits", used, week)],
        )
    };
    ingest(&hub, go(70.0)).await;
    ingest(&hub, quota(10.0)).await;
    ingest(&hub, go(75.0)).await;
    assert_eq!(
        opencode_limits(&hub).await,
        [
            ("five_hour".into(), Some(75.0), false),
            ("seven_day".into(), Some(40.0), false),
            ("plan.credits".into(), Some(10.0), false),
        ]
    );
    usage::record_limit_hit(
        &hub,
        &Thread {
            id: thread,
            ..some_thread(AgentKind::Opencode)
        },
        Some(five),
        Some("rate limited"),
    )
    .await;
    ingest(&hub, go(100.0)).await;
    ingest(&hub, complete("acp-quota", vec![])).await;
    assert_eq!(
        opencode_limits(&hub).await,
        [
            ("five_hour".into(), Some(100.0), true),
            ("seven_day".into(), Some(40.0), false),
            ("plan.credits".into(), Some(10.0), false),
        ],
        "a reading at 100% doesn't clear the hit, and an empty quota reading keeps Go's windows"
    );
    assert!(is_blocked(&hub, AgentKind::Opencode, now_ms()).await);
    ingest(&hub, go(20.0)).await;
    assert!(!is_blocked(&hub, AgentKind::Opencode, now_ms()).await);
    usage::record_limit_hit(
        &hub,
        &Thread {
            id: thread,
            ..some_thread(AgentKind::Opencode)
        },
        None,
        Some("429 Too Many Requests"),
    )
    .await;
    ingest(
        &hub,
        complete(
            "opencode-go",
            vec![window("seven_day", "Go · Weekly", 41.0, week)],
        ),
    )
    .await;
    assert_eq!(
        opencode_limits(&hub).await,
        [
            ("five_hour".into(), Some(100.0), true),
            ("seven_day".into(), Some(41.0), false),
            ("plan.credits".into(), Some(10.0), false),
        ],
        "a hit stays when its source's next reading leaves its window out"
    );
}

#[tokio::test]
async fn opencode_go_turns_are_priced_from_their_tokens_including_reasoning_and_cache() {
    let doc = r#"{"opencode-go":{"models":{"deepseek-v4.1-flash":{"name":"DeepSeek V4.1 Flash 1214","cost":{"input":0.15,"output":0.6,"cache_read":0.003}}}}}"#;
    let app =
        axum::Router::new().route("/api.json", axum::routing::get(move || async move { doc }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api.json", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let (_dir, hub) = test_hub().await;
    let thread = opencode_thread(&hub).await;
    let listed = corra_hub::model_prices::fetch(hub.http(), &url)
        .await
        .unwrap();
    let now = now_ms();
    hub.db().save_prices(listed, now).await.unwrap();
    hub.append(
        thread,
        None,
        now,
        Event::TurnCompleted {
            turn: "go-1".into(),
            outcome: TurnOutcome::Completed,
            usage: Some(corra_proto::Usage {
                input_tokens: 7420,
                output_tokens: 119,
                cache_read_tokens: 1920,
                cache_write_tokens: 100,
                cost_usd: None,
                reasoning_tokens: Some(22),
                models: vec![corra_proto::ModelUsage {
                    model: "opencode-go/deepseek-v4.1-flash".into(),
                    input_tokens: 7420,
                    output_tokens: 119,
                    cache_read_tokens: 1920,
                    cache_write_tokens: 100,
                    cost_usd: None,
                    reasoning_tokens: Some(22),
                }],
                ..Default::default()
            }),
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        },
    )
    .await
    .unwrap();
    let report = everything(&hub, None).await;
    let model = report
        .models
        .iter()
        .find(|m| m.key == "opencode-go/deepseek-v4.1-flash")
        .expect("the OpenCode Go model is not listed");
    let expected = (7420.0 * 0.15 + 119.0 * 0.6 + 1920.0 * 0.003 + 100.0 * 0.15) / 1_000_000.0;
    assert!(
        (model.totals.estimated_usd - expected).abs() < 1e-12,
        "{}",
        model.totals.estimated_usd
    );
    assert_eq!(model.totals.reported_usd, 0.0);
}

#[tokio::test]
async fn opencode_turns_kept_with_a_clearly_wrong_cost_are_repriced_from_their_tokens() {
    let dir = fixture_of("corra-v57.db");
    let c = crate::db_file(dir.path());
    c.execute(
        "INSERT INTO model_prices (provider, model, name, input, output, cache_read, cache_write) VALUES
           ('opencode-go', 'deepseek-v4.1-flash', 'DeepSeek V4.1 Flash 1214', 0.15, 0.6, 0.003, 0.15),
           ('opencode', 'big-pickle', 'Big Pickle', 0, 0, 0, 0)",
        [],
    )
    .unwrap();
    let (go, free, opus) = (
        "opencode-go/deepseek-v4.1-flash",
        "opencode/big-pickle",
        "claude-opus-5-5",
    );
    let small = [1_000, 100, 2_000, 50, 30];
    let million = [1_000_000, 0, 0, 0, 0];
    let large = [1_000_000, 1_000_000, 1_000_000_000, 0, 0];
    let repriced = (1_000.0 * 0.15 + 130.0 * 0.6 + 2_000.0 * 0.003 + 50.0 * 0.15) / 1_000_000.0;
    let rows = [
        (
            "free",
            go,
            "opencode",
            small,
            (Some(0.0), None),
            (None, Some(repriced)),
        ),
        (
            "estimated",
            go,
            "opencode",
            small,
            (None, Some(1.0)),
            (None, Some(repriced)),
        ),
        (
            "dear",
            go,
            "opencode",
            small,
            (Some(0.5), None),
            (Some(0.5), None),
        ),
        (
            "claude-free",
            go,
            "claude",
            small,
            (Some(0.0), None),
            (Some(0.0), None),
        ),
        (
            "too-low",
            go,
            "opencode",
            large,
            (Some(0.5), None),
            (None, Some(3.75)),
        ),
        (
            "stuck-zero",
            go,
            "opencode",
            million,
            (None, Some(0.0)),
            (None, Some(0.15)),
        ),
        (
            "accurate",
            go,
            "opencode",
            million,
            (Some(0.14), None),
            (Some(0.14), None),
        ),
        (
            "unpriced",
            free,
            "opencode",
            million,
            (Some(0.25), None),
            (Some(0.25), None),
        ),
        (
            "claude-low",
            opus,
            "claude",
            million,
            (Some(0.01), None),
            (Some(0.01), None),
        ),
    ];
    for (turn, model, agent, [input, output, read, write, reasoning], had, _) in rows {
        c.execute(
            "INSERT INTO usage_turns (turn, ts, model, thread, project, agent, input_tokens, output_tokens,
                 cache_read_tokens, cache_write_tokens, cost_usd, turns, duration_ms, compactions, reasoning_tokens, estimate_usd)
             SELECT ?1, 1, ?2, thread, project, ?3, ?4, ?5, ?6, ?7, ?8, 1, 0, 0, ?9, ?10 FROM usage_turns LIMIT 1",
            rusqlite::params![turn, model, agent, input, output, read, write, had.0, reasoning, had.1],
        )
        .unwrap();
    }
    drop(c);
    migrate(dir.path()).await;
    let c = crate::db_file(dir.path());
    let near = |got: Option<f64>, want: Option<f64>| match (got, want) {
        (Some(got), Some(want)) => (got - want).abs() < 1e-9,
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    };
    for (turn, _, _, _, _, want) in rows {
        let now: (Option<f64>, Option<f64>) = c
            .query_row(
                "SELECT cost_usd, estimate_usd FROM usage_turns WHERE turn = ?1",
                [turn],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(
            near(now.0, want.0) && near(now.1, want.1),
            "{turn}: {now:?}"
        );
    }
}

#[tokio::test]
async fn limits_show_only_for_the_login_in_use_and_come_back_with_it() {
    let (_dir, hub) = test_hub().await;
    let now = now_ms();
    let reset = now + 3_600_000;
    let claude = AgentKind::Claude;
    let used = |pct: f64| AgentUsage {
        agent: claude,
        ..reading(vec![window("five_hour", "5-hour", pct, reset)])
    };
    let set = |key: &'static str| {
        let hub = hub.clone();
        async move {
            hub.set_credential("anthropic.api_key", key).await.unwrap();
            hub.hub_account(claude).await.unwrap()
        }
    };
    let five_hour = || async { shown(&hub, now).await.first().and_then(|w| w.2) };
    let on_the_machine = accounts::of_machine(None);

    usage::ingest_usage(&hub, on_the_machine.clone(), used(90.0)).await;
    assert_eq!(five_hour().await, Some(90.0));

    let one = set("sk-one").await;
    assert_eq!(five_hour().await, None, "the first key has no reading yet");
    usage::ingest_usage(&hub, one.clone(), used(42.0)).await;
    usage::ingest_usage(&hub, on_the_machine, used(95.0)).await;
    assert_eq!(five_hour().await, Some(42.0));

    set("sk-two").await;
    assert_eq!(five_hour().await, None);
    usage::ingest_usage(&hub, one, used(43.0)).await;
    assert_eq!(
        five_hour().await,
        None,
        "a late reading of the old key showed for the new one"
    );

    set("sk-one").await;
    assert_eq!(five_hour().await, Some(43.0));
    hub.delete_credential("anthropic.api_key").await.unwrap();
    assert_eq!(
        five_hour().await,
        Some(95.0),
        "without a key the machine's own login is the one in use"
    );
}

#[tokio::test]
async fn two_computers_with_their_own_logins_keep_their_own_limits() {
    let (_dir, hub) = test_hub().await;
    let now = now_ms();
    let (busy, free) = (new_id(), new_id());
    let on = |machine| Thread {
        machine: Some(machine),
        ..some_thread(AgentKind::Codex)
    };
    let used = |pct: f64| AgentUsage {
        agent: AgentKind::Codex,
        ..reading(vec![UsageWindow {
            blocked: pct >= 100.0,
            ..window("codex.primary", "5-hour", pct, now + 3_600_000)
        }])
    };
    usage::ingest_usage(&hub, accounts::of_machine(Some(busy)), used(100.0)).await;
    usage::ingest_usage(&hub, accounts::of_machine(Some(free)), used(5.0)).await;
    assert!(usage::blocked(&hub, &on(busy), now).await);
    assert!(!usage::blocked(&hub, &on(free), now).await);
}

#[tokio::test]
async fn stored_token_counts_and_context_move_to_the_shared_meaning() {
    let dir = fixture_of("corra-v60.db");
    let c = crate::db_file(dir.path());
    let project: String = c
        .query_row("SELECT id FROM projects LIMIT 1", [], |r| r.get(0))
        .unwrap();
    c.execute_batch(
        "INSERT OR REPLACE INTO model_prices (provider, model, name, input, output, cache_read, cache_write)
         VALUES ('openai', 'gpt-x', 'GPT X', 1.0, 10.0, 0.0, 0.0);",
    )
    .unwrap();
    let thread = |agent: &str| {
        let id = new_id().to_string();
        c.execute(
            "INSERT INTO threads(id, project, title, cwd, status, created_at, updated_at, agent, cache_tokens, cache_at, cache_tried)
             VALUES (?1, ?2, 'c', '/tmp', 'idle', 0, 0, ?3, 23400000, 5, 1)",
            [&id, &project, agent],
        )
        .unwrap();
        id
    };
    let (codex, opencode, claude) = (thread("codex"), thread("opencode"), thread("claude"));
    for (seq, ts, protocol) in [(1, 100, "acp"), (2, 200, "codex_app_server")] {
        c.execute(
            "INSERT INTO events (thread, seq, ts, kind, data) VALUES (?1, ?2, ?3, 'session', ?4)",
            rusqlite::params![
                codex,
                seq,
                ts,
                json!({ "kind": "session", "harness": { "protocol": protocol } }).to_string()
            ],
        )
        .unwrap();
    }
    for (turn, ts, thread, agent) in [
        ("codex-before", 150, &codex, "codex"),
        ("codex-native", 250, &codex, "codex"),
        ("opencode", 250, &opencode, "opencode"),
        ("claude", 250, &claude, "claude"),
    ] {
        c.execute(
            "INSERT INTO usage_turns(turn, ts, model, thread, project, agent, input_tokens, output_tokens,
                 cache_read_tokens, cache_write_tokens, cost_usd, turns, duration_ms, compactions, reasoning_tokens, estimate_usd)
             VALUES (?1, ?2, 'gpt-x', ?3, ?4, ?5, 0, 100000, 0, 0, NULL, 1, 0, 0, 40000, 1.0)",
            rusqlite::params![turn, ts, thread, project, agent],
        )
        .unwrap();
    }
    drop(c);
    let hub = migrate(dir.path()).await;
    let c = crate::db_file(dir.path());
    let turns: Vec<(String, i64, f64)> = c
        .prepare("SELECT turn, output_tokens, ROUND(estimate_usd, 6) FROM usage_turns WHERE model = 'gpt-x' ORDER BY turn")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        turns,
        [
            ("claude".to_string(), 100_000, 1.0),
            ("codex-before".to_string(), 100_000, 1.0),
            ("codex-native".to_string(), 140_000, 1.4),
            ("opencode".to_string(), 140_000, 1.0),
        ]
    );
    let context = |id: &str| {
        let id = id.parse().unwrap();
        let hub = hub.clone();
        async move {
            corra_hub::schedule::cache_use(&hub, id)
                .await
                .map(|c| c.tokens)
        }
    };
    assert_eq!(
        context(&codex).await,
        None,
        "a lifetime total kept as the context size would compact the thread at once"
    );
    assert_eq!(context(&claude).await, Some(23_400_000));
}

#[tokio::test]
async fn an_opencode_go_limit_without_a_time_continues_once_the_full_window_resets() {
    use corra_hub::schedule::planned_continue;
    const LIMIT: &str = "OpenCode Go weekly usage limit reached. Switch to a free model, or turn on Extra Usage on the Go page in OpenCode Console to keep going.";
    let asked = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let go_on = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let app = axum::Router::new().route("/usage", {
        let (asked, go_on) = (asked.clone(), go_on.clone());
        axum::routing::get(move || async move {
            asked.add_permits(1);
            go_on.acquire().await.unwrap().forget();
            r#"{"usage":{"rolling":{"status":"ok","percent":30,"resetsAt":"2099-01-01T05:00:00.000Z"},"weekly":{"status":"rate-limited","percent":100,"resetsAt":"2099-01-05T00:00:00.000Z"},"monthly":{"status":"ok","percent":50,"resetsAt":"2099-02-01T00:00:00.000Z"}}}"#
        })
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/usage", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let (_dir, hub) = test_hub().await;
    hub.set_go_usage(url);
    hub.secrets()
        .set("opencode.api_key", "go-key")
        .await
        .unwrap();
    let start = |thread, turn: &'static str| {
        let event = Event::TurnStarted {
            turn: turn.into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        };
        let hub = hub.clone();
        async move { hub.append(thread, None, now_ms(), event).await.unwrap() }
    };
    let hit = |thread, turn: &'static str| {
        let event = Event::TurnCompleted {
            turn: turn.into(),
            outcome: TurnOutcome::Failed,
            usage: None,
            error: Some(LIMIT.into()),
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        };
        let hub = hub.clone();
        async move { hub.append(thread, None, now_ms(), event).await.unwrap() }
    };

    let (waits, moved_on) = (opencode_thread(&hub).await, opencode_thread(&hub).await);
    start(moved_on, "a").await;
    hit(moved_on, "a").await;
    asked.acquire().await.unwrap().forget();
    start(moved_on, "b").await;
    start(waits, "a").await;
    hit(waits, "a").await;
    asked.acquire().await.unwrap().forget();
    go_on.add_permits(2);

    super::servers::until(|| async { planned_continue(&hub, waits).await.is_some() }).await;
    assert_eq!(
        planned_continue(&hub, waits).await,
        usage::parse_rfc3339_ms("2099-01-05T00:00:00Z"),
        "planned for a window that isn't full"
    );
    assert_eq!(
        planned_continue(&hub, moved_on).await,
        None,
        "planned over a turn that had started meanwhile"
    );
}
