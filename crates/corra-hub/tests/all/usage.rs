use corra_hub::db::{Db, SCHEMA_VERSION, schema_of};
use corra_hub::hub::{Hub, HubRef, NewProject, Outbound};
use corra_hub::providers::Providers;
use corra_hub::secrets::Secrets;
use corra_hub::usage;
use corra_proto::app::{HubToApp, LimitCause};
use corra_proto::{
    AgentKind, AgentUsage, Event, Thread, ThreadStatus, TurnOutcome, UsageWindow, new_id, now_ms,
};
use serde_json::json;

use super::schema::{fixture_of, migrate};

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
    let ingested = usage::ingest_usage(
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
    assert!(!ingested.refreshable);
    assert_eq!(ingested.error, None);
    assert_eq!(ingested.windows.len(), 2);
    assert_eq!(ingested.windows[0].used_pct, Some(34.0));
    assert_eq!(ingested.windows[1].used_pct, Some(77.0));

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
    usage::ingest_usage(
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
        id: new_id(),
        project: p.id,
        title: "agy thread".into(),
        agent: AgentKind::Antigravity,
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
        nested: false,
        worktree: None,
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
            summary: None,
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
            "INSERT INTO usage_readings (agent, reading) VALUES (?1, ?2) ON CONFLICT(agent) DO UPDATE SET reading = excluded.reading",
            [u.agent.as_str(), &serde_json::to_string(u).unwrap()],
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

    usage::ingest_usage(
        &hub,
        reading(vec![
            window("five_hour", "5-hour", 60.0, h5),
            window("seven_day", "Weekly", 30.0, d7),
            window("seven_day_overage_included", "Weekly (Fable)", 1.0, d7),
        ]),
    )
    .await;
    usage::ingest_rate_limit(
        &hub,
        AgentKind::Claude,
        &json!({ "type": "rate_limit_event", "rate_limit_info": {
            "status": "allowed", "rateLimitType": "seven_day_overage_included",
            "utilization": 0.02, "resetsAt": d7 / 1000 } }),
    )
    .await;
    usage::ingest_usage(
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

#[tokio::test]
async fn per_model_windows_leave_after_their_reset() {
    let (dir, hub) = test_hub().await;
    let now = now_ms();
    let (h5, d7) = (now + 3_600_000, now + 5 * 86_400_000);
    store(
        &dir,
        &reading(vec![
            window("five_hour", "5-hour", 60.0, h5),
            window("seven_day", "Weekly", 30.0, d7),
            window("seven_day_overage_included", "Weekly (Fable)", 1.0, d7),
        ]),
    );
    assert_eq!(shown(&hub, now).await.len(), 3);
    assert_eq!(
        shown(&hub, d7 + 1000).await,
        [
            ("five_hour".into(), "5-hour".into(), Some(0.0)),
            ("seven_day".into(), "Weekly".into(), Some(0.0)),
        ],
        "a per-model window outlived its reset"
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

#[tokio::test]
async fn an_agent_filter_keeps_only_that_agents_limits() {
    let (_dir, hub) = test_hub().await;
    let resets = now_ms() + 3_600_000;
    usage::ingest_usage(
        &hub,
        reading(vec![window("five_hour", "5-hour", 30.0, resets)]),
    )
    .await;
    let thread = opencode_thread(&hub).await;
    usage::record_limit_hit(
        &hub,
        AgentKind::Codex,
        thread,
        None,
        Some("usage limit reached"),
    )
    .await;
    let only = |agent| {
        let hub = hub.clone();
        async move {
            hub.db()
                .usage_report(
                    corra_proto::app::UsageRange::All,
                    corra_proto::app::UsageFilter {
                        agent: Some(agent),
                        ..Default::default()
                    },
                    None,
                    None,
                    now_ms(),
                )
                .await
                .unwrap()
                .limits
                .into_iter()
                .map(|r| (r.agent, r.cause))
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(
        only(AgentKind::Codex).await,
        [(AgentKind::Codex, LimitCause::Hit)]
    );
    assert_eq!(
        only(AgentKind::Claude).await,
        [(AgentKind::Claude, LimitCause::Reading)]
    );
    assert!(only(AgentKind::Antigravity).await.is_empty());
}

#[tokio::test]
async fn every_change_to_a_limit_is_kept_and_a_repeat_reading_is_not() {
    let (_dir, hub) = test_hub().await;
    let resets = now_ms() + 3_600_000;
    let week = now_ms() + 5 * 86_400_000;
    let first = reading(vec![
        window("five_hour", "5-hour", 30.0, resets),
        window("seven_day", "Weekly", 50.0, week),
    ]);
    usage::ingest_usage(&hub, first.clone()).await;
    usage::ingest_usage(&hub, first).await;
    usage::ingest_usage(
        &hub,
        reading(vec![window("five_hour", "5-hour", 40.0, resets)]),
    )
    .await;
    let thread = opencode_thread(&hub).await;
    usage::record_limit_hit(
        &hub,
        AgentKind::Codex,
        thread,
        None,
        Some("usage limit reached"),
    )
    .await;
    usage::record_limit_hit(
        &hub,
        AgentKind::Codex,
        thread,
        None,
        Some("usage limit reached"),
    )
    .await;
    usage::note_turn_completed(&hub, AgentKind::Codex).await;
    let report = everything(&hub, None).await;
    let kept: Vec<(AgentKind, &str, Option<f64>, bool)> = report
        .limits
        .iter()
        .map(|r| (r.agent, r.window.as_str(), r.used_pct, r.blocked))
        .collect();
    let hits: Vec<(LimitCause, Option<corra_proto::ThreadId>)> = report
        .limits
        .iter()
        .filter(|r| r.agent == AgentKind::Codex)
        .map(|r| (r.cause, r.thread))
        .collect();
    assert_eq!(
        hits,
        [
            (LimitCause::Hit, Some(thread)),
            (LimitCause::Hit, Some(thread)),
            (LimitCause::Reading, None)
        ],
        "each hit is kept with its thread, even when the limit was already hit"
    );
    let of = |agent: AgentKind, window: &str| {
        kept.iter()
            .filter(|k| k.0 == agent && k.1 == window)
            .map(|k| (k.2, k.3))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        of(AgentKind::Claude, "five_hour"),
        [(Some(30.0), false), (Some(40.0), false)]
    );
    assert_eq!(of(AgentKind::Claude, "seven_day"), [(Some(50.0), false)]);
    assert_eq!(
        of(AgentKind::Codex, "limit"),
        [(Some(100.0), true), (Some(100.0), true), (None, false)]
    );
    let one_thread = everything(&hub, Some(new_id())).await;
    assert!(one_thread.limits.is_empty());

    hub.db().delete_thread(thread).await.unwrap();
    let after = everything(&hub, None).await;
    let left: Vec<(LimitCause, Option<corra_proto::ThreadId>)> = after
        .limits
        .iter()
        .filter(|r| r.agent == AgentKind::Codex)
        .map(|r| (r.cause, r.thread))
        .collect();
    assert_eq!(
        left,
        [(LimitCause::Reading, None)],
        "a deleted thread takes its hits with it"
    );
    assert!(!after.limits_thinned);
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
    let (dir, hub) = test_hub().await;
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
    assert!(hub.db().prices_due(now).await.unwrap());
    hub.db().save_prices(listed, now).await.unwrap();
    assert!(
        !hub.db().prices_due(now + 3_600_000).await.unwrap(),
        "fetched again within a day"
    );
    assert!(hub.db().prices_due(now + 86_400_000).await.unwrap());
    let prices = corra_hub::model_prices::Prices::load(&crate::db_file(dir.path())).unwrap();
    assert_eq!(prices.of("gemini-4-neon-high").unwrap().input, 4.0);
    assert_eq!(prices.of("opencode/big-pickle").unwrap().output, 0.0);
    assert_eq!(prices.of("claude-mythos-5").unwrap().input, 10.0);
    turn(&hub, thread, "t3", "gemini-4-neon-high").await;
    let mut names: Vec<(String, Option<String>)> = everything(&hub, None)
        .await
        .models
        .into_iter()
        .map(|g| (g.key, g.name))
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            ("claude-mythos-5-20261001".into(), None),
            (
                "gemini-4-neon-high".into(),
                Some("Gemini 4 Neon (high)".into())
            ),
            ("mystery-1".into(), None),
        ],
        "a model takes models.dev's name and keeps its variant; one models.dev doesn't name keeps its id"
    );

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
    usage::ingest_usage(&hub, old).await;
    let mut now = reading(windows);
    now.agent = AgentKind::Opencode;
    now.complete = true;
    usage::ingest_usage(&hub, now).await;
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
        id: new_id(),
        project: p.id,
        title: "oc thread".into(),
        agent: AgentKind::Opencode,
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
        nested: false,
        worktree: None,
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
    usage::ingest_usage(&hub, complete("acp-quota", vec![meter(60.0, false)])).await;
    usage::ingest_usage(
        &hub,
        AgentUsage {
            source: Some("hit".into()),
            account: None,
            agent: AgentKind::Opencode,
            ..reading(vec![meter(100.0, true)])
        },
    )
    .await;
    usage::ingest_usage(&hub, complete("acp-quota", vec![])).await;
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
    usage::note_turn_completed(&hub, AgentKind::Opencode).await;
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
    let reset = now + 3 * 3_600_000;
    usage::ingest_usage(
        &hub,
        AgentUsage {
            source: Some("codex".into()),
            account: None,
            agent: AgentKind::Codex,
            updated_at: now,
            windows: vec![window("primary", "5-hour", 39.0, reset)],
            error: None,
            refreshable: false,
            complete: true,
        },
    )
    .await;
    usage::ingest_usage(
        &hub,
        AgentUsage {
            source: Some("codex".into()),
            account: None,
            agent: AgentKind::Codex,
            updated_at: now + 1000,
            windows: vec![],
            error: None,
            refreshable: false,
            complete: true,
        },
    )
    .await;
    let loaded = usage::load(&hub, AgentKind::Codex, now).await.unwrap();
    assert_eq!(
        loaded
            .windows
            .iter()
            .map(|w| (w.key.as_str(), w.used_pct))
            .collect::<Vec<_>>(),
        [("primary", Some(39.0))]
    );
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
    usage::ingest_usage(&hub, go(70.0)).await;
    usage::ingest_usage(&hub, quota(10.0)).await;
    usage::ingest_usage(&hub, go(75.0)).await;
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
        AgentKind::Opencode,
        thread,
        Some(five),
        Some("rate limited"),
    )
    .await;
    usage::ingest_usage(&hub, go(100.0)).await;
    usage::ingest_usage(&hub, complete("acp-quota", vec![])).await;
    assert_eq!(
        opencode_limits(&hub).await,
        [
            ("five_hour".into(), Some(100.0), true),
            ("seven_day".into(), Some(40.0), false),
            ("plan.credits".into(), Some(10.0), false),
        ],
        "a reading at 100% doesn't clear the hit, and an empty quota reading keeps Go's windows"
    );
    assert!(usage::blocked(&hub, AgentKind::Opencode, now_ms()).await);
    usage::ingest_usage(&hub, go(20.0)).await;
    assert!(!usage::blocked(&hub, AgentKind::Opencode, now_ms()).await);
    usage::record_limit_hit(
        &hub,
        AgentKind::Opencode,
        thread,
        None,
        Some("429 Too Many Requests"),
    )
    .await;
    usage::ingest_usage(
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
async fn a_hit_with_no_window_of_its_own_stays_through_a_full_reading() {
    let (_dir, hub) = test_hub().await;
    let thread = opencode_thread(&hub).await;
    let five = now_ms() + 3_600_000;
    usage::record_limit_hit(&hub, AgentKind::Antigravity, thread, None, Some("quota")).await;
    usage::ingest_usage(
        &hub,
        AgentUsage {
            agent: AgentKind::Antigravity,
            ..complete(
                "antigravity",
                vec![window("gemini-5h", "Gemini · 5-hour", 30.0, five)],
            )
        },
    )
    .await;
    let agy: Vec<(String, bool)> = usage::load(&hub, AgentKind::Antigravity, now_ms())
        .await
        .unwrap()
        .windows
        .into_iter()
        .map(|w| (w.key, w.blocked))
        .collect();
    assert_eq!(
        agy,
        [("gemini-5h".into(), false), ("limit".into(), true)],
        "a hit with no window of its own stays through a full reading"
    );
}

#[tokio::test]
async fn a_thread_reads_its_own_agents_limits_or_every_agents_before_heavy_work() {
    let (_dir, hub) = test_hub().await;
    let reset = now_ms() + 3_600_000;
    let week = window("seven_day", "Weekly", 97.64, reset);
    let mut hit = window("five_hour", "5-hour", 100.0, reset);
    hit.blocked = true;
    usage::ingest_usage(
        &hub,
        AgentUsage {
            agent: AgentKind::Antigravity,
            ..reading(vec![week, hit])
        },
    )
    .await;
    let p = hub
        .create_project(NewProject {
            name: "demo".into(),
            provider: Some("modal".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "agy thread".into(),
        agent: AgentKind::Antigravity,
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
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    let read = |input: serde_json::Value| {
        let hub = hub.clone();
        async move {
            corra_hub::tools::call(&hub, new_id(), t.id, "t1", "usage.limits", input)
                .await
                .unwrap()
        }
    };

    let own = read(json!({})).await;
    assert_eq!(own.as_array().unwrap().len(), 1);
    assert_eq!(own[0]["agent"], "antigravity");
    let windows = own[0]["windows"].as_array().unwrap();
    let named = |n: &str| windows.iter().find(|w| w["window"] == n).unwrap();
    assert_eq!(named("Weekly")["used_pct"].as_f64(), Some(97.6));
    assert!(named("Weekly").get("hit").is_none() && named("Weekly")["resets"].is_string());
    assert_eq!(named("5-hour")["hit"], true);

    let all = read(json!({ "agent": "all" })).await;
    let agents: Vec<&str> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["agent"].as_str().unwrap())
        .collect();
    assert_eq!(agents.len(), AgentKind::ALL.len());
    let claude = all
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent"] == "claude")
        .unwrap();
    assert!(claude["windows"].as_array().unwrap().is_empty() && claude["note"].is_string());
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
    let expected =
        (7420.0 * 0.15 + (119.0 + 22.0) * 0.6 + 1920.0 * 0.003 + 100.0 * 0.15) / 1_000_000.0;
    assert!(
        (model.totals.estimated_usd - expected).abs() < 1e-12,
        "{}",
        model.totals.estimated_usd
    );
    assert_eq!(model.totals.reported_usd, 0.0);
    assert_eq!(model.name.as_deref(), Some("DeepSeek V4.1 Flash 1214"));
}

#[tokio::test]
async fn stored_opencode_turns_with_wrong_costs_are_repriced_from_their_tokens() {
    let dir = fixture_of("corra-v57.db");
    let path = dir.path().join("corra.db");
    let c = rusqlite::Connection::open(&path).unwrap();
    let (thread, project): (String, String) = c
        .query_row("SELECT thread, project FROM usage_turns LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    c.execute(
        "INSERT OR REPLACE INTO model_prices (provider, model, name, input, output, cache_read, cache_write)
         VALUES ('opencode-go', 'deepseek-v4.1-flash', 'DeepSeek V4.1 Flash 1214', 0.15, 0.6, 0.003, 0.15)",
        [],
    )
    .unwrap();
    let insert = |turn: &str,
                  model: &str,
                  agent: &str,
                  cost: Option<f64>,
                  estimate: Option<f64>| {
        c.execute(
            "INSERT INTO usage_turns (turn, ts, model, thread, project, agent, input_tokens, output_tokens,
                 cache_read_tokens, cache_write_tokens, cost_usd, turns, duration_ms, compactions, reasoning_tokens, estimate_usd)
             VALUES (?1, 1, ?2, ?3, ?4, ?5, 1000, 100, 2000, 50, ?6, 1, 0, 0, 30, ?7)",
            rusqlite::params![turn, model, thread, project, agent, cost, estimate],
        )
        .unwrap();
    };
    insert(
        "wrong",
        "opencode-go/deepseek-v4.1-flash",
        "opencode",
        Some(0.0),
        None,
    );
    insert(
        "right",
        "opencode-go/deepseek-v4.1-flash",
        "opencode",
        Some(0.5),
        None,
    );
    insert(
        "estimated",
        "opencode-go/deepseek-v4.1-flash",
        "opencode",
        None,
        Some(1.0),
    );
    insert(
        "claude",
        "opencode-go/deepseek-v4.1-flash",
        "claude",
        Some(0.0),
        None,
    );
    drop(c);
    migrate(dir.path()).await;
    let c = rusqlite::Connection::open(&path).unwrap();
    let mut rows: Vec<(String, Option<f64>, Option<f64>)> = c
        .prepare(
            "SELECT turn, cost_usd, estimate_usd FROM usage_turns
             WHERE turn IN ('wrong', 'right', 'estimated', 'claude') ORDER BY turn",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let expected =
        (1_000.0 * 0.15 + (100.0 + 30.0) * 0.6 + 2_000.0 * 0.003 + 50.0 * 0.15) / 1_000_000.0;
    let close = |v: Option<f64>| v.is_some_and(|v| (v - expected).abs() < 1e-12);
    assert_eq!(
        rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        ["claude", "estimated", "right", "wrong"]
    );
    assert_eq!(rows[0].1, Some(0.0));
    assert_eq!(rows[0].2, None);
    assert!(rows[1].1.is_none() && close(rows[1].2), "{:?}", rows[1]);
    assert_eq!(rows[2].1, Some(0.5));
    assert_eq!(rows[2].2, None);
    assert!(rows[3].1.is_none() && close(rows[3].2), "{:?}", rows[3]);
}

#[tokio::test]
async fn opencode_turns_kept_with_a_clearly_wrong_cost_are_repriced_from_their_tokens() {
    let dir = fixture_of("corra-v57.db");
    let path = dir.path().join("corra.db");
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute(
        "INSERT INTO model_prices (provider, model, name, input, output, cache_read, cache_write) VALUES
           ('opencode-go', 'deepseek-v4.1-flash', 'DeepSeek V4.1 Flash 1214', 0.15, 0.6, 0.003, 0.15),
           ('opencode', 'big-pickle', 'Big Pickle', 0, 0, 0, 0)",
        [],
    )
    .unwrap();
    let added = c.execute(
        "INSERT INTO usage_turns (turn, ts, model, thread, project, agent, input_tokens, output_tokens,
             cache_read_tokens, cache_write_tokens, cost_usd, turns, duration_ms, compactions, reasoning_tokens, estimate_usd)
         SELECT 'go-wrong', ts + 10, 'opencode-go/deepseek-v4.1-flash', thread, project, 'opencode', 1000000, 1000000, 1000000000, 0, 0.5, 1, 0, 0, 0, NULL FROM usage_turns
         UNION ALL SELECT 'go-stuck-zero', ts + 11, 'opencode-go/deepseek-v4.1-flash', thread, project, 'opencode', 1000000, 0, 0, 0, NULL, 1, 0, 0, 0, 0.0 FROM usage_turns
         UNION ALL SELECT 'go-accurate', ts + 12, 'opencode-go/deepseek-v4.1-flash', thread, project, 'opencode', 1000000, 0, 0, 0, 0.14, 1, 0, 0, 0, NULL FROM usage_turns
         UNION ALL SELECT 'go-free', ts + 13, 'opencode/big-pickle', thread, project, 'opencode', 1000000, 0, 0, 0, 0.25, 1, 0, 0, 0, NULL FROM usage_turns
         UNION ALL SELECT 'claude-wrong', ts + 14, 'claude-opus-5-5', thread, project, 'claude', 1000000, 0, 0, 0, 0.01, 1, 0, 0, 0, NULL FROM usage_turns",
        [],
    )
    .unwrap();
    assert_eq!(added, 5);
    drop(c);
    migrate(dir.path()).await;
    let c = rusqlite::Connection::open(&path).unwrap();
    let mut turns: Vec<(String, Option<f64>, Option<f64>)> = c
        .prepare("SELECT turn, cost_usd, estimate_usd FROM usage_turns ORDER BY turn")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    turns.retain(|(turn, _, _)| turn != "t1");
    let near = |got: Option<f64>, want: f64| got.is_some_and(|g| (g - want).abs() < 1e-9);
    assert_eq!(turns.len(), 5, "{turns:?}");
    let (turn, cost, estimate) = &turns[0];
    assert_eq!(turn, "claude-wrong");
    assert!(near(*cost, 0.01) && estimate.is_none(), "{turns:?}");
    let (turn, cost, estimate) = &turns[1];
    assert_eq!(turn, "go-accurate");
    assert!(near(*cost, 0.14) && estimate.is_none(), "{turns:?}");
    let (turn, cost, estimate) = &turns[2];
    assert_eq!(turn, "go-free");
    assert!(near(*cost, 0.25) && estimate.is_none(), "{turns:?}");
    let (turn, cost, estimate) = &turns[3];
    assert_eq!(turn, "go-stuck-zero");
    assert!(cost.is_none() && near(*estimate, 0.15), "{turns:?}");
    let (turn, cost, estimate) = &turns[4];
    assert_eq!(turn, "go-wrong");
    assert!(cost.is_none() && near(*estimate, 3.75), "{turns:?}");
}

#[tokio::test]
async fn reasoning_tokens_are_only_added_to_output_for_opencode_estimates() {
    let dir = fixture_of("corra-v58.db");
    let path = dir.path().join("corra.db");
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute(
        "INSERT INTO model_prices (provider, model, name, input, output, cache_read, cache_write)
         VALUES ('openai', 'gpt-5-codex', 'GPT-5 Codex', 1.0, 10.0, 0.0, 0.0),
                ('opencode-go', 'deepseek-v4.1-flash', 'DeepSeek', 1.0, 10.0, 0.0, 0.0)",
        [],
    )
    .unwrap();
    let project: String = c
        .query_row("SELECT id FROM projects LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let codex_thread = corra_proto::ThreadId::now_v7();
    c.execute(
        "INSERT INTO threads(id, project, title, cwd, status, created_at, updated_at, agent)
         VALUES (?1, ?2, 'c', '/tmp', 'idle', 0, 0, 'codex')",
        [codex_thread.to_string(), project.clone()],
    )
    .unwrap();
    let event = corra_proto::Event::TurnCompleted {
        turn: "live-codex".into(),
        outcome: corra_proto::TurnOutcome::Completed,
        usage: Some(corra_proto::Usage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            reasoning_tokens: Some(500_000),
            models: vec![corra_proto::ModelUsage {
                model: "gpt-5-codex".into(),
                input_tokens: 1_000_000,
                output_tokens: 1_000_000,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cost_usd: None,
                reasoning_tokens: Some(500_000),
            }],
            ..Default::default()
        }),
        error: None,
        summary: None,
        anchor: None,
        resets_at: None,
    };
    corra_hub::usage_stats::record(&c, codex_thread, 1, 1, &event).unwrap();
    c.execute(
        "INSERT INTO usage_turns(turn, ts, model, thread, project, agent, input_tokens, output_tokens,
             cache_read_tokens, cache_write_tokens, cost_usd, turns, duration_ms, compactions, reasoning_tokens, estimate_usd)
         VALUES ('backfill-codex', 2, 'gpt-5-codex', ?1, ?2, 'codex', 1000000, 1000000, 0, 0, NULL, 1, 0, 0, 500000, NULL),
                ('backfill-opencode', 3, 'opencode-go/deepseek-v4.1-flash', ?1, ?2, 'opencode', 1000000, 1000000, 0, 0, NULL, 1, 0, 0, 500000, NULL)",
        [codex_thread.to_string(), project],
    )
    .unwrap();
    corra_hub::model_prices::estimate_unpriced(&c).unwrap();
    let rows: Vec<(String, f64)> = c
        .prepare("SELECT turn, estimate_usd FROM usage_turns WHERE thread = ?1 ORDER BY turn")
        .unwrap()
        .query_map([codex_thread.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!((rows[0].1 - 11.0).abs() < 1e-9, "backfill-codex: {rows:?}");
    assert!(
        (rows[1].1 - 16.0).abs() < 1e-9,
        "backfill-opencode: {rows:?}"
    );
    assert!((rows[2].1 - 11.0).abs() < 1e-9, "live-codex: {rows:?}");
}

#[tokio::test]
async fn a_v58_database_gains_the_usage_report_indexes() {
    let dir = super::schema::fixture_of("corra-v58.db");
    let path = dir.path().join("corra.db");
    let _hub = super::schema::migrate(dir.path()).await;
    assert_eq!(schema_of(&path).unwrap(), Some(SCHEMA_VERSION));
    let conn = rusqlite::Connection::open(&path).unwrap();
    let names: Vec<String> = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'index' AND name IN
             ('usage_turns_by_ts', 'limit_readings_by_at', 'limit_readings_by_agent_window', 'exa_calls_by_ts', 'machine_usage_by_end')
             ORDER BY name",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "exa_calls_by_ts",
            "limit_readings_by_agent_window",
            "limit_readings_by_at",
            "machine_usage_by_end",
            "usage_turns_by_ts"
        ]
    );
    let sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = 'usage_turns_by_ts'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(sql.contains("agent"), "{sql}");
    assert!(sql.contains("compactions"), "{sql}");
    let revision: i64 = conn
        .query_row("SELECT COUNT(*) FROM usage_revision", [], |r| r.get(0))
        .unwrap();
    assert_eq!(revision, 2);
    let triggers: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE '%_revision_%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(triggers, 11);
}

#[tokio::test]
async fn changing_a_login_key_clears_the_stored_usage_for_its_agents() {
    let (_dir, hub) = test_hub().await;
    let now = now_ms();
    let mut blocked_window = window("five_hour", "5-hour", 100.0, now + 3_600_000);
    blocked_window.blocked = true;
    let blocked_reading = || AgentUsage {
        agent: AgentKind::Claude,
        windows: vec![blocked_window.clone()],
        ..reading(vec![])
    };
    usage::ingest_usage(&hub, blocked_reading()).await;
    assert!(usage::blocked(&hub, AgentKind::Claude, now).await);
    hub.set_credential("anthropic.api_key", "sk-one")
        .await
        .unwrap();
    assert!(
        usage::load(&hub, AgentKind::Claude, now).await.is_none(),
        "putting the first key in clears the machine account's windows"
    );
    usage::ingest_usage(&hub, blocked_reading()).await;
    assert!(usage::blocked(&hub, AgentKind::Claude, now).await);
    hub.set_credential("anthropic.api_key", "sk-two")
        .await
        .unwrap();
    assert!(
        usage::load(&hub, AgentKind::Claude, now).await.is_none(),
        "changing the key clears the old key's windows"
    );
    assert!(!usage::blocked(&hub, AgentKind::Claude, now).await);
    usage::ingest_usage(&hub, blocked_reading()).await;
    hub.delete_credential("anthropic.api_key").await.unwrap();
    assert!(
        usage::load(&hub, AgentKind::Claude, now).await.is_none(),
        "removing the key clears its windows too"
    );
}

#[tokio::test]
async fn a_reading_from_another_account_clears_the_previous_accounts_windows() {
    let (_dir, hub) = test_hub().await;
    let now = now_ms();
    let mut blocked_window = window("five_hour", "5-hour", 100.0, now + 3_600_000);
    blocked_window.blocked = true;
    usage::ingest_usage(
        &hub,
        AgentUsage {
            source: Some("acp-quota".into()),
            account: Some("old-account".into()),
            agent: AgentKind::Claude,
            updated_at: now,
            windows: vec![blocked_window],
            error: None,
            refreshable: false,
            complete: true,
        },
    )
    .await;
    assert!(usage::blocked(&hub, AgentKind::Claude, now).await);
    let shown = usage::ingest_usage(
        &hub,
        AgentUsage {
            source: Some("acp-quota".into()),
            account: Some("new-account".into()),
            agent: AgentKind::Claude,
            updated_at: now + 1,
            windows: vec![window("five_hour", "5-hour", 10.0, now + 3_600_000)],
            error: None,
            refreshable: false,
            complete: true,
        },
    )
    .await;
    assert_eq!(shown.account.as_deref(), Some("new-account"));
    let loaded = usage::load(&hub, AgentKind::Claude, now).await.unwrap();
    assert_eq!(loaded.windows.len(), 1);
    assert_eq!(loaded.windows[0].used_pct, Some(10.0));
    assert!(!loaded.windows[0].blocked);
    assert!(!usage::blocked(&hub, AgentKind::Claude, now).await);
}

#[tokio::test]
async fn stored_usage_stops_showing_when_the_hub_login_changes_under_it() {
    let (_dir, hub) = test_hub().await;
    let now = now_ms();
    hub.secrets()
        .set("anthropic.api_key", "sk-one")
        .await
        .unwrap();
    usage::ingest_usage(
        &hub,
        AgentUsage {
            agent: AgentKind::Claude,
            windows: vec![window("five_hour", "5-hour", 42.0, now + 3_600_000)],
            ..reading(vec![])
        },
    )
    .await;
    assert!(usage::load(&hub, AgentKind::Claude, now).await.is_some());
    hub.secrets()
        .set("anthropic.api_key", "sk-two")
        .await
        .unwrap();
    assert!(
        usage::load(&hub, AgentKind::Claude, now).await.is_none(),
        "readings kept under the old key stop showing once the login changes"
    );
    assert!(!usage::blocked(&hub, AgentKind::Claude, now).await);
}
