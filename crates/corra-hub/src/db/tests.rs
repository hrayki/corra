use super::*;

async fn usage(db: &Db, range: app::UsageRange) -> app::UsageReport {
    filtered(db, range, app::UsageFilter::default()).await
}

async fn filtered(db: &Db, range: app::UsageRange, filter: app::UsageFilter) -> app::UsageReport {
    db.usage_report(range, filter, None, Some("UTC".into()), now_ms())
        .await
        .unwrap()
}

fn cost(t: &app::UsageTotals) -> f64 {
    t.reported_usd + t.estimated_usd
}

async fn usage_fixture(db: &Db, path: &Path, now: i64) -> (ThreadId, ThreadId, ThreadId) {
    let hour = 3_600_000;
    let (project, a, b, c) = (new_id(), new_id(), new_id(), new_id());
    let conn = Connection::open(path).unwrap();
    conn.execute(
        "INSERT INTO model_prices(provider, model, input, output, cache_read, cache_write) VALUES ('google', 'gemini-4-neon', 3.0, 15.0, 0.15, 3.0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO projects(id, name, provider, size, created_at) VALUES (?1, 'corra', 'modal', '4x8', 1)",
        [project.to_string()],
    )
    .unwrap();
    for (id, agent, created) in [
        (a, "claude", 1000),
        (b, "claude", 2000),
        (c, "antigravity", 3000),
    ] {
        conn.execute(
            "INSERT INTO threads(id, project, title, agent, cwd, status, created_at, updated_at) VALUES (?1, ?2, 't', ?3, '~/projects/corra', 'idle', ?4, ?4)",
            params![id.to_string(), project.to_string(), agent, created],
        )
        .unwrap();
    }
    let session = r#"{"kind":"session","session_id":"s1","model":"claude-opus-5-5","cwd":"/root/projects/corra","tools":["Bash"],"slash_commands":["compact"],"models":[{"id":"default","name":"Default (recommended)","resolved_model":"claude-opus-5-5"},{"id":"haiku","name":"Haiku","resolved_model":"claude-haiku-5-5"}],"efforts":[],"modes":[]}"#;
    let u1_start = r#"{"kind":"turn_started","turn":"01a20d55-6406-737e-b6b0-3ad93db5e7a3","input":[{"type":"text","text":"Fix the failing test"}],"settings":{"permission_mode":"bypassPermissions"}}"#;
    let u1_end = r#"{"kind":"turn_completed","turn":"01a20d55-6406-737e-b6b0-3ad93db5e7a3","outcome":"completed","usage":{"input_tokens":10,"output_tokens":2000,"cache_read_tokens":50000,"cache_write_tokens":8000,"cost_usd":0.5,"duration_ms":60000}}"#;
    let rows: Vec<(ThreadId, i64, i64, &str, String)> = vec![
        (a, 1, now - 3 * hour, "session", session.into()),
        (a, 2, now - 2 * hour - 60_000, "turn_started", u1_start.into()),
        (a, 3, now - 2 * hour, "turn_completed", u1_end.into()),
        (a, 4, now - 72 * hour, "turn_started", r#"{"kind":"turn_started","turn":"t1795520390575-1","input":[{"type":"text","text":"/compact"}],"settings":{"model":"haiku"}}"#.into()),
        (a, 5, now - 72 * hour, "item_started", r#"{"kind":"item_started","turn":"t1795520390575-1","item":{"id":"compact-1","type":"compaction","trigger":"manual"}}"#.into()),
        (a, 6, now - 72 * hour, "item_completed", r#"{"kind":"item_completed","turn":"t1795520390575-1","item":{"id":"compact-1","type":"compaction","trigger":"manual","pre_tokens":19896,"post_tokens":3054,"duration_ms":4215}}"#.into()),
        (a, 7, now - 72 * hour, "turn_completed", r#"{"kind":"turn_completed","turn":"t1795520390575-1","outcome":"completed","usage":{"input_tokens":0,"output_tokens":0,"cache_read_tokens":0,"cache_write_tokens":0,"cost_usd":0.00121272,"duration_ms":4233}}"#.into()),
        (b, 1, now - 3 * hour, "session", session.into()),
        (b, 2, now - 2 * hour - 60_000, "turn_started", u1_start.into()),
        (b, 3, now - 2 * hour, "turn_completed", u1_end.into()),
        (b, 4, now - hour, "turn_started", r#"{"kind":"turn_started","turn":"01a20d5a-fa46-7024-87e4-dadff2834753","input":[{"type":"text","text":"Try another way"}],"settings":{}}"#.into()),
        (b, 5, now - hour, "turn_completed", r#"{"kind":"turn_completed","turn":"01a20d5a-fa46-7024-87e4-dadff2834753","outcome":"interrupted","usage":{"input_tokens":2,"output_tokens":6,"cache_read_tokens":15974,"cache_write_tokens":4759,"cost_usd":0.25,"duration_ms":1022}}"#.into()),
        (c, 1, now - 40 * 24 * hour, "turn_started", r#"{"kind":"turn_started","turn":"01a20d5b-0000-7000-8000-000000000001","input":[{"type":"text","text":"Plan the release"}],"settings":{"model":"gemini-4-neon"}}"#.into()),
        (c, 2, now - 40 * 24 * hour, "turn_completed", r#"{"kind":"turn_completed","turn":"01a20d5b-0000-7000-8000-000000000001","outcome":"completed","usage":{"input_tokens":1000000,"output_tokens":100000,"cache_read_tokens":0,"cache_write_tokens":0}}"#.into()),
        (c, 3, now - 39 * 24 * hour, "turn_started", r#"{"kind":"turn_started","turn":"t1795520390999-0","input":[],"settings":{},"cause":"Continued on its own."}"#.into()),
        (c, 4, now - 39 * 24 * hour, "turn_completed", r#"{"kind":"turn_completed","turn":"t1795520390999-0","outcome":"completed"}"#.into()),
    ];
    drop(conn);
    for (thread, seq, ts, _, data) in rows {
        let event: Event = serde_json::from_str(&data).unwrap();
        let stored = db
            .append_event(thread, None, ts, &event)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.seq, seq);
    }
    (a, b, c)
}

async fn two_model_turn(db: &Db, b: ThreadId, now: i64) {
    db.append_event(
        b,
        None,
        now,
        &Event::TurnStarted {
            turn: "01a20d5c-1111-7000-8000-000000000002".into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
    )
    .await
    .unwrap();
    db.append_event(
        b,
        None,
        now,
        &Event::TurnCompleted {
            turn: "01a20d5c-1111-7000-8000-000000000002".into(),
            outcome: TurnOutcome::Completed,
            usage: Some(Usage {
                input_tokens: 5,
                output_tokens: 10,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cost_usd: Some(0.0101),
                duration_ms: Some(1000),
                reasoning_tokens: None,
                models: vec![
                    ModelUsage {
                        model: "claude-opus-5-5".into(),
                        input_tokens: 5,
                        output_tokens: 10,
                        cost_usd: Some(0.01),
                        ..Default::default()
                    },
                    ModelUsage {
                        model: "claude-haiku-5-5".into(),
                        input_tokens: 100,
                        output_tokens: 1,
                        cost_usd: Some(0.0001),
                        reasoning_tokens: Some(40),
                        ..Default::default()
                    },
                ],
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

#[tokio::test]
async fn usage_adds_up_each_turn_by_model_thread_and_range() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let now = now_ms();
    let db = Db::open(&path, Checkpoints::Sqlite, || {}).unwrap();
    let (a, b, c) = usage_fixture(&db, &path, now).await;

    let all = usage(&db, app::UsageRange::All).await;
    assert_eq!(all.totals.turns, 4);
    assert_eq!(all.totals.timed_turns, 3);
    assert_eq!(all.totals.compactions, 1);
    assert_eq!(all.totals.duration_ms, 60000 + 4233 + 1022);
    assert_eq!(all.totals.output_tokens, 2000 + 6 + 100000);
    assert!(
        (all.totals.reported_usd - 0.75121272).abs() < 1e-9,
        "{}",
        all.totals.reported_usd
    );
    assert!((all.totals.estimated_usd - 4.5).abs() < 1e-9);
    assert_eq!(all.totals.unpriced_tokens, 0);
    let models: Vec<(&str, u64)> = all
        .models
        .iter()
        .map(|m| (m.key.as_str(), m.totals.turns))
        .collect();
    assert_eq!(
        models,
        [
            ("gemini-4-neon", 1),
            ("claude-opus-5-5", 2),
            ("claude-haiku-5-5", 1)
        ]
    );
    let threads: Vec<(ThreadId, u64)> = all
        .threads
        .iter()
        .map(|t| (t.thread, t.totals.turns))
        .collect();
    assert_eq!(threads, [(c, 1), (a, 2), (b, 1)]);
    assert_eq!(all.more_threads, 0);
    assert_eq!(all.step, app::UsageStep::Day);
    let bucketed: u64 = all
        .buckets
        .iter()
        .flat_map(|b| &b.agents)
        .map(|g| g.totals.turns)
        .sum();
    assert_eq!(bucketed, all.totals.turns);
    assert!(all.buckets.windows(2).all(|w| w[0].end == w[1].start));
    assert_eq!(all.since, all.buckets.first().map(|b| b.start));

    let day = usage(&db, app::UsageRange::Day).await;
    assert_eq!(day.totals.turns, 2);
    assert!((cost(&day.totals) - 0.75).abs() < 1e-9);
    assert_eq!(day.step, app::UsageStep::Hour);
    assert_eq!(day.buckets.len(), 24);

    two_model_turn(&db, b, now).await;
    let after = usage(&db, app::UsageRange::All).await;
    assert_eq!(after.totals.turns, 5);
    assert_eq!(after.totals.input_tokens, all.totals.input_tokens + 105);
    assert_eq!(
        after.totals.reasoning_tokens,
        all.totals.reasoning_tokens + 40
    );
    assert!(
        (cost(&after.totals) - 5.26131272).abs() < 1e-9,
        "{}",
        cost(&after.totals)
    );
    drop(db);
    let db = Db::open(&path, Checkpoints::Sqlite, || {}).unwrap();
    assert_eq!(usage(&db, app::UsageRange::All).await.totals, after.totals);
}

#[tokio::test]
async fn a_filter_narrows_everything_but_its_own_list() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = Db::open(&path, Checkpoints::Sqlite, || {}).unwrap();
    let (a, b, _) = usage_fixture(&db, &path, now_ms()).await;

    let claude = filtered(
        &db,
        app::UsageRange::All,
        app::UsageFilter {
            agent: Some(AgentKind::Claude),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(claude.totals.turns, 3);
    assert_eq!(claude.totals.estimated_usd, 0.0);
    let agents: Vec<&str> = claude.agents.iter().map(|g| g.key.as_str()).collect();
    assert_eq!(
        agents,
        ["antigravity", "claude"],
        "the agent list still offers the other agents"
    );
    let models: Vec<&str> = claude.models.iter().map(|g| g.key.as_str()).collect();
    assert_eq!(models, ["claude-opus-5-5", "claude-haiku-5-5"]);
    let threads: Vec<ThreadId> = claude.threads.iter().map(|t| t.thread).collect();
    assert_eq!(threads, [a, b]);
    let haiku = filtered(
        &db,
        app::UsageRange::All,
        app::UsageFilter {
            model: Some("claude-haiku-5-5".into()),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(haiku.totals.turns, 1);
    let agents: Vec<&str> = haiku.agents.iter().map(|g| g.key.as_str()).collect();
    assert_eq!(agents, ["claude"]);
    assert_eq!(haiku.models.len(), 3);
}

#[tokio::test]
async fn a_title_call_counts_in_the_cost_but_not_as_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = Db::open(&path, Checkpoints::Sqlite, || {}).unwrap();
    let (a, _, _) = usage_fixture(&db, &path, now_ms()).await;
    let before = usage(&db, app::UsageRange::All).await.totals;
    crate::usage_stats::record_aside(
        &Connection::open(&path).unwrap(),
        a,
        now_ms(),
        AgentKind::Claude,
        &[ModelUsage {
            model: "claude-haiku-5-5".into(),
            input_tokens: 1200,
            output_tokens: 15,
            cost_usd: Some(0.02),
            ..Default::default()
        }],
    )
    .unwrap();
    let after = usage(&db, app::UsageRange::All).await.totals;
    assert_eq!(after.turns, before.turns);
    assert!((after.reported_usd - before.reported_usd - 0.02).abs() < 1e-9);
    assert!((after.calls_usd - 0.02).abs() < 1e-9, "{}", after.calls_usd);
    assert_eq!(before.calls_usd, 0.0);
}

#[tokio::test]
async fn a_report_after_a_new_turn_includes_it_everywhere() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let now = now_ms();
    let db = Db::open(&path, Checkpoints::Sqlite, || {}).unwrap();
    let (_, b, _) = usage_fixture(&db, &path, now).await;
    let before = usage(&db, app::UsageRange::All).await;
    two_model_turn(&db, b, now).await;
    let after = usage(&db, app::UsageRange::All).await;
    assert_eq!(after.totals.turns, before.totals.turns + 1);
    assert_eq!(after.totals.input_tokens, before.totals.input_tokens + 105);
    let haiku_before = before
        .models
        .iter()
        .find(|m| m.key == "claude-haiku-5-5")
        .unwrap()
        .totals
        .clone();
    let haiku_after = after
        .models
        .iter()
        .find(|m| m.key == "claude-haiku-5-5")
        .unwrap()
        .totals
        .clone();
    assert_eq!(haiku_after.input_tokens, haiku_before.input_tokens + 100);
    assert_eq!(haiku_after.turns, haiku_before.turns + 1);
    let opus_before = before
        .models
        .iter()
        .find(|m| m.key == "claude-opus-5-5")
        .unwrap()
        .totals
        .turns;
    let opus_after = after
        .models
        .iter()
        .find(|m| m.key == "claude-opus-5-5")
        .unwrap()
        .totals
        .turns;
    assert_eq!(opus_after, opus_before);
    let b_before = before
        .threads
        .iter()
        .find(|t| t.thread == b)
        .unwrap()
        .totals
        .turns;
    let b_after = after
        .threads
        .iter()
        .find(|t| t.thread == b)
        .unwrap()
        .totals
        .turns;
    assert_eq!(b_after, b_before + 1);
    let bucketed: u64 = after
        .buckets
        .iter()
        .flat_map(|bucket| &bucket.agents)
        .map(|g| g.totals.turns)
        .sum();
    assert_eq!(bucketed, after.totals.turns);
    let haiku = filtered(
        &db,
        app::UsageRange::All,
        app::UsageFilter {
            model: Some("claude-haiku-5-5".into()),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(haiku.totals.turns, 2);
    assert_eq!(haiku.totals.input_tokens, haiku_before.input_tokens + 100);
    let antigravity = filtered(
        &db,
        app::UsageRange::All,
        app::UsageFilter {
            agent: Some(AgentKind::Antigravity),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(antigravity.totals.turns, 1);
    assert_eq!(antigravity.totals.input_tokens, 1_000_000);
}

fn put_exa_calls(
    conn: &Connection,
    a: ThreadId,
    b: ThreadId,
    project: &str,
    other: ProjectId,
    now: i64,
) {
    let rows: Vec<(i64, &str, Option<String>, String, f64)> = vec![
        (
            now - 1000,
            "web_search_exa",
            Some(a.to_string()),
            project.into(),
            0.007,
        ),
        (
            now - 900,
            "web_search_advanced_exa",
            Some(a.to_string()),
            project.into(),
            0.007,
        ),
        (
            now - 800,
            "web_fetch_exa",
            Some(a.to_string()),
            project.into(),
            0.001,
        ),
        (
            now - 700,
            "web_fetch",
            Some(a.to_string()),
            project.into(),
            0.002,
        ),
        (
            now - 500,
            "web_fetch_exa",
            Some(b.to_string()),
            project.into(),
            0.001,
        ),
        (now - 600, "web_search_exa", None, project.into(), 0.007),
        (
            now - 400,
            "web_search_exa",
            Some(a.to_string()),
            other.to_string(),
            0.007,
        ),
    ];
    for (ts, tool, thread, proj, usd) in rows {
        conn.execute(
            "INSERT INTO exa_calls(ts, tool, thread, project, usd) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![ts, tool, thread, proj, usd],
        )
        .unwrap();
    }
}

fn put_machine_spans(conn: &Connection, machine: MachineId, project: &str, now: i64) {
    let hour = 3_600_000i64;
    let day = 24 * hour;
    for (state, start, end) in [
        ("awake", now - 3 * day, Some(now - 2 * day)),
        ("awake", now - 2 * hour, Some(now - hour)),
        ("awake", now - 30 * hour, Some(now - 20 * hour)),
        ("awake", now - 30 * 60_000, None),
        ("asleep", now - 3 * hour, Some(now - 2 * hour)),
    ] {
        conn.execute(
            "INSERT INTO machine_usage(machine, project, provider, kind, size, state, start_at, end_at) VALUES (?1, ?2, 'modal', 'vm', '4x8', ?3, ?4, ?5)",
            params![machine.to_string(), project, state, start, end],
        )
        .unwrap();
    }
}

async fn spend_report(
    db: &Db,
    range: app::UsageRange,
    filter: app::UsageFilter,
    now: i64,
) -> app::UsageReport {
    db.usage_report(range, filter, None, Some("UTC".into()), now)
        .await
        .unwrap()
}

#[tokio::test]
async fn exa_and_machine_spend_group_and_clip_to_the_range() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let now = now_ms();
    let hour = 3_600_000i64;
    let day = 24 * hour;
    let db = Db::open(&path, Checkpoints::Sqlite, || {}).unwrap();
    let (a, b, _) = usage_fixture(&db, &path, now).await;
    let conn = Connection::open(&path).unwrap();
    let project: String = conn
        .query_row(
            "SELECT project FROM threads WHERE id = ?1",
            [a.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    let other = new_id();
    put_exa_calls(&conn, a, b, &project, other, now);
    put_machine_spans(&conn, new_id(), &project, now);
    drop(conn);
    let day_report =
        spend_report(&db, app::UsageRange::Day, app::UsageFilter::default(), now).await;
    let since = day_report.since.unwrap();
    let machines = day_report.machines.clone();
    assert_eq!(machines.len(), 1, "{machines:?}");
    let clipped = now - 20 * hour - since;
    assert_eq!(machines[0].awake_ms, (hour + clipped + 30 * 60_000) as u64);
    assert_eq!(machines[0].asleep_ms, hour as u64);
    let awake_usd = |ms: i64| {
        crate::pricing::machine_cost("modal", Some("vm"), "4x8", None, false, ms).unwrap()
    };
    let expected = awake_usd(hour) + awake_usd(clipped) + awake_usd(30 * 60_000);
    assert!(
        (machines[0].usd - expected).abs() < 1e-9,
        "{} vs {expected}",
        machines[0].usd
    );
    let all = spend_report(&db, app::UsageRange::All, app::UsageFilter::default(), now).await;
    let all_machines = all.machines.clone();
    assert_eq!(all_machines.len(), 1, "{all_machines:?}");
    assert_eq!(
        all_machines[0].awake_ms,
        (day + hour + 10 * hour + 30 * 60_000) as u64
    );
    let exa = all.exa.clone();
    let for_thread = |thread: Option<ThreadId>, proj: &str| {
        exa.iter()
            .find(|e| e.thread == thread && e.project.to_string() == proj)
            .unwrap_or_else(|| panic!("no exa group for {thread:?} in {proj}"))
    };
    let a_exa = for_thread(Some(a), &project);
    assert_eq!((a_exa.calls, a_exa.searches, a_exa.fetches), (4, 2, 1));
    assert!((a_exa.usd - 0.017).abs() < 1e-9, "{}", a_exa.usd);
    let none_exa = for_thread(None, &project);
    assert_eq!(
        (none_exa.calls, none_exa.searches, none_exa.fetches),
        (1, 1, 0)
    );
    let b_exa = for_thread(Some(b), &project);
    assert_eq!((b_exa.calls, b_exa.searches, b_exa.fetches), (1, 0, 1));
    let filtered_day = spend_report(
        &db,
        app::UsageRange::Day,
        app::UsageFilter {
            project: Some(project.parse().unwrap()),
            ..Default::default()
        },
        now,
    )
    .await;
    assert_eq!(filtered_day.exa.len(), 3);
    assert_eq!(filtered_day.machines.len(), 1);
    let other_day = spend_report(
        &db,
        app::UsageRange::Day,
        app::UsageFilter {
            project: Some(other),
            ..Default::default()
        },
        now,
    )
    .await;
    assert_eq!(other_day.exa.len(), 1);
    assert!(other_day.machines.is_empty());
}

#[tokio::test]
async fn a_cached_report_updates_only_the_part_whose_rows_changed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = Db::open(&path, Checkpoints::Sqlite, || {}).unwrap();
    let (_, b, _) = usage_fixture(&db, &path, now_ms()).await;
    let now = now_ms();
    let conn = Connection::open(&path).unwrap();
    conn.execute(
        "INSERT INTO limit_readings (agent, window, at, label, used_pct, resets_at, blocked, cause, thread)
         VALUES ('claude', 'five_hour', ?1, '5-hour', 20.0, ?2, 0, 'reading', NULL)",
        params![now - 3_600_000, now + 3_600_000],
    )
    .unwrap();
    drop(conn);
    let first = filtered(&db, app::UsageRange::All, app::UsageFilter::default()).await;
    assert_eq!(first.totals.turns, 4);
    assert_eq!(first.limits.len(), 1);
    let now = now_ms() + 1;
    two_model_turn(&db, b, now).await;
    let after_turn = filtered(&db, app::UsageRange::All, app::UsageFilter::default()).await;
    assert_eq!(after_turn.totals.turns, 5);
    assert_eq!(
        after_turn.limits, first.limits,
        "a new turn keeps the limit cache"
    );
    Connection::open(&path)
        .unwrap()
        .execute(
            "INSERT INTO limit_readings (agent, window, at, label, used_pct, resets_at, blocked, cause, thread)
             VALUES ('claude', 'five_hour', ?1, '5-hour', 35.0, ?2, 0, 'reading', NULL)",
            params![now + 1_000, now + 3_600_000],
        )
        .unwrap();
    let after_limit = filtered(&db, app::UsageRange::All, app::UsageFilter::default()).await;
    assert_eq!(after_limit.totals.turns, 5);
    assert_eq!(
        after_limit.limits.len(),
        2,
        "a new limit reading invalidates the cached limits"
    );
}

#[tokio::test]
async fn cached_reports_stay_apart_by_filter_range_and_zone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = Db::open(&path, Checkpoints::Sqlite, || {}).unwrap();
    usage_fixture(&db, &path, now_ms()).await;
    let all = filtered(&db, app::UsageRange::All, app::UsageFilter::default()).await;
    let claude = filtered(
        &db,
        app::UsageRange::All,
        app::UsageFilter {
            agent: Some(AgentKind::Claude),
            ..Default::default()
        },
    )
    .await;
    let all_again = filtered(&db, app::UsageRange::All, app::UsageFilter::default()).await;
    assert_eq!(all_again.totals, all.totals);
    assert_eq!(claude.totals.turns, 3);
    assert_ne!(claude.totals, all.totals);
    let now = now_ms();
    let utc = db
        .usage_report(
            app::UsageRange::Week,
            app::UsageFilter::default(),
            None,
            Some("UTC".into()),
            now,
        )
        .await
        .unwrap();
    let new_york = db
        .usage_report(
            app::UsageRange::Week,
            app::UsageFilter::default(),
            None,
            Some("America/New_York".into()),
            now,
        )
        .await
        .unwrap();
    assert_ne!(utc.since, new_york.since);
    let utc_again = db
        .usage_report(
            app::UsageRange::Week,
            app::UsageFilter::default(),
            None,
            Some("UTC".into()),
            now,
        )
        .await
        .unwrap();
    assert_eq!(utc_again.since, utc.since);
    assert_eq!(utc_again.totals, utc.totals);
}

#[tokio::test]
async fn a_cached_report_sees_a_model_name_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = Db::open(&path, Checkpoints::Sqlite, || {}).unwrap();
    usage_fixture(&db, &path, now_ms()).await;
    let before = usage(&db, app::UsageRange::All).await;
    let before_name = before
        .models
        .iter()
        .find(|g| g.key == "claude-opus-5-5")
        .unwrap()
        .name
        .clone();
    Connection::open(&path)
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO model_prices(provider, model, name, input, output, cache_read, cache_write)
             VALUES ('anthropic', 'claude-opus-5-5', 'Renamed Opus', 1, 2, 0, 0)",
            [],
        )
        .unwrap();
    let after = usage(&db, app::UsageRange::All).await;
    let opus = after
        .models
        .iter()
        .find(|g| g.key == "claude-opus-5-5")
        .unwrap();
    assert_eq!(opus.name.as_deref(), Some("Renamed Opus"));
    assert_ne!(opus.name, before_name);
}

#[tokio::test]
async fn under_litestream_the_hub_never_checkpoints_the_wal_itself() {
    for (mode, checkpointed) in [
        (Checkpoints::Sqlite, true),
        (Checkpoints::Litestream, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("corra.db");
        let db = Db::open(&path, mode, || {}).unwrap();
        for i in 0..8 {
            let file = NewSkillFile {
                path: format!("f{i}"),
                executable: false,
                data: vec![i as u8; 1 << 20],
            };
            db.set_skill(&format!("s{i}"), vec![file], u64::MAX)
                .await
                .unwrap();
        }
        let main = std::fs::metadata(&path).unwrap().len();
        assert_eq!(main > 4 << 20, checkpointed, "{mode:?}: {main} bytes");
    }
}

#[tokio::test]
async fn a_large_write_leaves_only_a_small_write_ahead_log() {
    for mode in [Checkpoints::Sqlite, Checkpoints::Litestream] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("corra.db");
        let db = Db::open(&path, mode, || {}).unwrap();
        let big = NewSkillFile {
            path: "big".into(),
            executable: false,
            data: vec![0; 24 << 20],
        };
        db.set_skill("big", vec![big], u64::MAX).await.unwrap();
        if mode == Checkpoints::Litestream {
            let checkpointer = Connection::open(&path).unwrap();
            checkpointer
                .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(()))
                .unwrap();
        }
        db.first_send("later", 1).await.unwrap();
        let wal = std::fs::metadata(dir.path().join("corra.db-wal"))
            .unwrap()
            .len();
        assert!(wal <= WAL_LIMIT as u64, "{mode:?}: {wal} bytes");
        drop(db);
        let db = Db::open(&path, mode, || {}).unwrap();
        let len: i64 = db
            .read(|c| {
                c.query_row(
                    "SELECT length(data) FROM skill_files WHERE skill = 'big'",
                    [],
                    |r| r.get(0),
                )
            })
            .await
            .unwrap();
        assert_eq!(len, 24 << 20, "{mode:?}");
    }
}

#[tokio::test]
async fn checking_the_schema_after_a_stop_keeps_the_write_ahead_log() {
    let dir = tempfile::tempdir().unwrap();
    let running = dir.path().join("running");
    let stopped = dir.path().join("stopped");
    std::fs::create_dir(&running).unwrap();
    std::fs::create_dir(&stopped).unwrap();
    let db = Db::open(&running.join("corra.db"), Checkpoints::Litestream, || {}).unwrap();
    db.write(|c| c.execute_batch("CREATE TABLE t(x); INSERT INTO t VALUES (1);"))
        .await
        .unwrap();
    for f in ["corra.db", "corra.db-wal", "corra.db-shm"] {
        std::fs::copy(running.join(f), stopped.join(f)).unwrap();
    }
    drop(db);
    let wal = stopped.join("corra.db-wal");
    let before = std::fs::metadata(&wal).unwrap().len();
    assert!(before > 0);
    assert_eq!(
        schema_of(&stopped.join("corra.db")).unwrap(),
        Some(SCHEMA_VERSION)
    );
    assert_eq!(std::fs::metadata(&wal).unwrap().len(), before);
}

#[tokio::test]
async fn a_stored_failure_reads_back_in_plain_words_and_keeps_its_raw_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = Db::open(&path, Checkpoints::Sqlite, || {}).unwrap();
    let (project, thread) = (new_id(), new_id());
    let conn = Connection::open(&path).unwrap();
    conn.execute(
        "INSERT INTO projects(id, name, provider, size, created_at) VALUES (?1, 'corra', 'modal', '4x8', 1)",
        [project.to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO threads(id, project, title, agent, cwd, status, last_seq, created_at, updated_at) VALUES (?1, ?2, 't', 'codex', '~/projects/corra', 'idle', 2, 1, 1)",
        params![thread.to_string(), project.to_string()],
    )
    .unwrap();
    let raw = "unexpected status 429 Too Many Requests: Rate limit reached for gpt-5.5";
    conn.execute(
        "INSERT INTO events(thread, seq, ts, kind, data) VALUES (?1, 1, 1, 'turn_completed', ?2)",
        params![
            thread.to_string(),
            serde_json::json!({ "kind": "turn_completed", "turn": "t1", "outcome": "failed", "error": raw })
                .to_string()
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO events(thread, seq, ts, kind, data) VALUES (?1, 2, 2, 'turn_completed', ?2)",
        params![
            thread.to_string(),
            serde_json::json!({ "kind": "turn_completed", "turn": "t2", "outcome": "failed", "error": "the sandbox said no" }).to_string()
        ],
    )
    .unwrap();
    let read = db.events_after(thread, 0, 10).await.unwrap();
    let said: Vec<_> = read
        .iter()
        .map(|e| {
            let Event::TurnCompleted { error, summary, .. } = &e.event else {
                panic!("{:?}", e.event)
            };
            (error.clone(), summary.clone())
        })
        .collect();
    assert_eq!(
        said,
        vec![
            (
                Some(raw.to_string()),
                Some("OpenAI is getting too many requests from this account (429). Try again in a minute.".to_string())
            ),
            (Some("the sandbox said no".to_string()), None),
        ]
    );
    let appended = db
        .append_event(
            thread,
            None,
            3,
            &Event::TurnCompleted {
                turn: "t3".into(),
                outcome: TurnOutcome::Failed,
                usage: None,
                error: Some(raw.into()),
                anchor: None,
                resets_at: None,
                summary: None,
                session_lost: false,
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        appended.event,
        Event::TurnCompleted {
            summary: Some(_),
            ..
        }
    ));
    let stored: String = conn
        .query_row(
            "SELECT data FROM events WHERE thread = ?1 AND seq = 3",
            [thread.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!stored.contains("summary"), "{stored}");
}

fn a_thread_to_count(dir: &Path) -> (Db, Connection, ThreadId) {
    let path = dir.join("corra.db");
    let db = Db::open(&path, Checkpoints::Sqlite, || {}).unwrap();
    let (project, thread) = (new_id(), new_id());
    let conn = Connection::open(&path).unwrap();
    conn.execute(
        "INSERT INTO projects(id, name, provider, size, created_at) VALUES (?1, 'corra', 'modal', '4x8', 1)",
        [project.to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO threads(id, project, title, agent, cwd, status, created_at, updated_at) VALUES (?1, ?2, 't', 'claude', '~/projects/corra', 'idle', 1, 1)",
        params![thread.to_string(), project.to_string()],
    )
    .unwrap();
    (db, conn, thread)
}

fn said(conn: &Connection, thread: ThreadId, seq: i64, image: bool) {
    let part = if image {
        serde_json::json!({
            "type": "stored_image",
            "media_type": "image/png",
            "sha256": "a".repeat(64),
            "size": 1000,
            "name": "shot.png",
            "width": 160,
            "height": 90,
            "thumb": { "media_type": "image/jpeg", "sha256": "b".repeat(64), "size": 100 },
        })
    } else {
        serde_json::json!({ "type": "text", "text": "no picture this time" })
    };
    let event = Event::ItemCompleted {
        turn: "t1".into(),
        item: serde_json::from_value(serde_json::json!({
            "id": format!("t1:{seq}"),
            "type": "user_message",
            "content": [part],
        }))
        .unwrap(),
    };
    conn.execute(
        "INSERT INTO events(thread, seq, ts, kind, data) VALUES (?1, ?2, 1, 'item_completed', ?3)",
        params![
            thread.to_string(),
            seq,
            serde_json::to_string(&event).unwrap()
        ],
    )
    .unwrap();
}

#[tokio::test]
async fn a_recount_read_before_an_image_arrives_still_counts_it() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, mut conn, thread) = a_thread_to_count(dir.path());
    said(&conn, thread, 1, true);
    said(&conn, thread, 2, true);
    let read = count_held_images(&conn, thread, Default::default())
        .unwrap()
        .unwrap();
    assert_eq!((read.0.all.count, read.1), (2, 2));
    said(&conn, thread, 3, true);
    let tx = conn.transaction().unwrap();
    recount_held_images(&tx, thread, read).unwrap();
    assert_eq!(held_images_of(&tx, thread).unwrap().all.count, 3);
}

#[tokio::test]
async fn a_recount_skips_a_thread_with_an_unknown_agent() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, conn, thread) = a_thread_to_count(dir.path());
    conn.execute(
        "UPDATE threads SET agent = 'future' WHERE id = ?1",
        [thread.to_string()],
    )
    .unwrap();
    said(&conn, thread, 1, true);
    let read = count_held_images(&conn, thread, Default::default()).unwrap();
    assert!(read.is_none());
}

#[tokio::test]
async fn a_recount_read_before_a_rewind_counts_what_the_rewind_left() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, mut conn, thread) = a_thread_to_count(dir.path());
    said(&conn, thread, 1, true);
    said(&conn, thread, 2, true);
    let read = count_held_images(&conn, thread, Default::default())
        .unwrap()
        .unwrap();
    conn.execute(
        "DELETE FROM events WHERE thread = ?1 AND seq > 1",
        [thread.to_string()],
    )
    .unwrap();
    said(&conn, thread, 2, false);
    said(&conn, thread, 3, false);
    let tx = conn.transaction().unwrap();
    recount_held_images(&tx, thread, read).unwrap();
    assert_eq!(held_images_of(&tx, thread).unwrap().all.count, 1);
}

#[tokio::test]
async fn a_read_after_the_database_is_gone_fails_and_makes_no_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = Db::open(&path, Checkpoints::Sqlite, || {}).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(db.projects().await.is_err());
    assert!(!path.exists(), "a read made an empty database");
}
