use corra_hub::db::{Checkpoints, Db, NewMachine};
use corra_hub::pricing;
use corra_proto::app::{UsageFilter, UsageRange};
use corra_proto::*;

async fn open(path: &std::path::Path) -> Db {
    Db::open(path, Checkpoints::Sqlite, || {}).unwrap()
}

async fn machine(
    db: &Db,
    name: &str,
    provider: &str,
    kind: &str,
    size: &str,
    status: MachineStatus,
) -> MachineId {
    db.insert_machine(NewMachine {
        name: name.into(),
        provider: provider.into(),
        project: None,
        size: size.into(),
        disk_gb: None,
        token_hash: format!("hash-{name}"),
        provider_ref: None,
        status,
        kind: Some(kind.into()),
    })
    .await
    .unwrap()
    .id
}

async fn report(db: &Db, until: i64) -> corra_proto::app::UsageReport {
    db.usage_report(
        UsageRange::All,
        UsageFilter::default(),
        None,
        Some("UTC".into()),
        until,
    )
    .await
    .unwrap()
}

const HOUR: i64 = 3_600_000;
const T0: i64 = 1_800_000_000_000;

#[tokio::test]
async fn a_machine_awake_across_a_size_change_prices_each_size_for_its_share() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = open(&path).await;
    let id = machine(
        &db,
        "resized",
        "modal",
        "vm",
        "2x4",
        MachineStatus::Creating,
    )
    .await;
    db.set_machine_awake(id, Some(T0)).await.unwrap();
    db.set_machine_kind_size_at(id, "vm", "4x8", None, T0 + HOUR)
        .await
        .unwrap();
    let got = report(&db, T0 + 2 * HOUR).await;
    assert_eq!(got.machines.len(), 2, "{:?}", got.machines);
    let small = got.machines.iter().find(|m| m.size == "2x4").unwrap();
    let large = got.machines.iter().find(|m| m.size == "4x8").unwrap();
    assert_eq!((small.awake_ms, small.asleep_ms), (HOUR as u64, 0));
    assert_eq!((large.awake_ms, large.asleep_ms), (HOUR as u64, 0));
    assert_eq!(small.name, "resized");
    assert_eq!(small.project, None);
    let small_cost = pricing::machine_cost("modal", Some("vm"), "2x4", None, false, HOUR).unwrap();
    let large_cost = pricing::machine_cost("modal", Some("vm"), "4x8", None, false, HOUR).unwrap();
    assert!((small.usd - small_cost).abs() < 1e-12, "{}", small.usd);
    assert!((large.usd - large_cost).abs() < 1e-12, "{}", large.usd);
    assert!(large_cost > small_cost);
}

#[tokio::test]
async fn a_machine_asleep_pays_only_its_disk_where_the_provider_bills_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = open(&path).await;
    let id = machine(
        &db,
        "sleeping",
        "agent37",
        "vm",
        "2x4",
        MachineStatus::Asleep,
    )
    .await;
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute(
        "UPDATE machine_usage SET start_at = ?2, end_at = ?3 WHERE machine = ?1 AND state = 'asleep'",
        rusqlite::params![id.to_string(), T0, T0 + HOUR],
    )
    .unwrap();
    let got = report(&db, T0 + 2 * HOUR).await;
    assert_eq!(got.machines.len(), 1, "{:?}", got.machines);
    let row = &got.machines[0];
    assert_eq!((row.awake_ms, row.asleep_ms), (0, HOUR as u64));
    let disk_only = pricing::machine_cost("agent37", Some("vm"), "2x4", None, true, HOUR).unwrap();
    let awake = pricing::machine_cost("agent37", Some("vm"), "2x4", None, false, HOUR).unwrap();
    assert!(disk_only > 0.0);
    assert!(awake > disk_only);
    assert!((row.usd - disk_only).abs() < 1e-12, "{}", row.usd);
}

#[tokio::test]
async fn an_awake_machine_survives_a_hub_restart_without_losing_or_doubling_its_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let id = {
        let built = corra_hub::build(corra_hub::Options {
            data: dir.path().to_path_buf(),
            public_url: "http://127.0.0.1:1".into(),
            dev_no_auth: false,
            storage: None,
        })
        .await
        .unwrap();
        let db = built.state.hub.db();
        let id = machine(db, "awake", "modal", "vm", "4x8", MachineStatus::Creating).await;
        db.set_machine_awake(id, Some(T0)).await.unwrap();
        built.state.hub.begin_shutdown();
        id
    };
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let got = report(built.state.hub.db(), T0 + HOUR).await;
    assert_eq!(got.machines.len(), 1, "{:?}", got.machines);
    assert_eq!(
        (got.machines[0].awake_ms, got.machines[0].asleep_ms),
        (HOUR as u64, 0)
    );
    let expected = pricing::machine_cost("modal", Some("vm"), "4x8", None, false, HOUR).unwrap();
    assert!((got.machines[0].usd - expected).abs() < 1e-12);
    let c = rusqlite::Connection::open(&path).unwrap();
    let rows: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM machine_usage WHERE machine = ?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 1);
    built.state.hub.begin_shutdown();
}

#[tokio::test]
async fn sprites_and_e2b_are_priced_at_the_machine_they_made_not_the_projects_size() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = open(&path).await;
    for (provider, kind, usual, info, real) in [
        ("sprites", "sprite", "8x8", (4, 15_900), "4x15.5"),
        ("e2b", "sandbox", "2x0.5", (8, 7_950), "8x8"),
    ] {
        let id = machine(
            &db,
            provider,
            provider,
            kind,
            "4x8",
            MachineStatus::Creating,
        )
        .await;
        db.set_machine_awake(id, Some(T0)).await.unwrap();
        let row = |r: corra_proto::app::UsageReport| {
            r.machines.into_iter().find(|m| m.machine == id).unwrap()
        };
        let before = row(report(&db, T0 + HOUR).await);
        assert_eq!(before.size, usual);
        let info: MachineInfo = serde_json::from_value(serde_json::json!({
            "hostname": "h", "os": "Linux", "cpus": info.0, "memory_mb": info.1,
            "runner_version": "0.1.0", "home": "/root", "agents": []
        }))
        .unwrap();
        db.set_machine_info(id, &info).await.unwrap();
        let after = row(report(&db, T0 + HOUR).await);
        assert_eq!(after.size, real);
        let want = pricing::machine_cost(provider, Some(kind), real, None, false, HOUR).unwrap();
        assert!((after.usd - want).abs() < 1e-12, "{} vs {want}", after.usd);
        assert!(after.usd > before.usd, "{after:?} vs {before:?}");
    }
}

#[tokio::test]
async fn machines_cost_what_the_provider_billed_shared_by_what_each_could_have_used() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = open(&path).await;
    for (name, size, from) in [("big", "4x8", T0), ("small", "2x4", T0 + HOUR)] {
        let id = machine(&db, name, "modal", "vm", size, MachineStatus::Creating).await;
        db.set_machine_awake(id, Some(from)).await.unwrap();
    }
    let most = |size, hours| {
        pricing::machine_cost("modal", Some("vm"), size, None, false, hours * HOUR).unwrap()
    };
    let before = report(&db, T0 + 2 * HOUR).await;
    assert!(before.machines.iter().all(|m| m.at_most && !m.billed));

    let bill = |hour: i64, usd: f64| {
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                "INSERT INTO machine_bills (provider, hour, usd) VALUES ('modal', ?1, ?2)",
                rusqlite::params![T0 + hour * HOUR, usd],
            )
            .unwrap();
    };
    bill(0, most("4x8", 1) * 0.25);
    bill(1, (most("4x8", 1) + most("2x4", 1)) * 0.25);
    let billed = report(&db, T0 + 2 * HOUR).await;
    for (name, want) in [
        ("big", most("4x8", 2) * 0.25),
        ("small", most("2x4", 1) * 0.25),
    ] {
        let m = billed.machines.iter().find(|m| m.name == name).unwrap();
        assert!(m.billed && !m.at_most, "{m:?}");
        assert!(
            (m.usd - want).abs() < 1e-9,
            "{name} after 2 h: {}, not {want}",
            m.usd
        );
    }

    let mixed = report(&db, T0 + 4 * HOUR).await;
    for (name, want) in [
        ("big", most("4x8", 2) * 0.25 + most("4x8", 2)),
        ("small", most("2x4", 1) * 0.25 + most("2x4", 2)),
    ] {
        let m = mixed.machines.iter().find(|m| m.name == name).unwrap();
        assert!(m.billed && m.at_most, "{m:?}");
        assert!(
            (m.usd - want).abs() < 1e-9,
            "{name} after 4 h: {}, not {want}",
            m.usd
        );
    }
}

#[tokio::test]
async fn zero_dollar_billed_hours_count_as_billed_and_unbilled_hours_stay_at_list_price() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = open(&path).await;
    let first = machine(&db, "early", "modal", "vm", "4x8", MachineStatus::Creating).await;
    let second = machine(
        &db,
        "ongoing",
        "modal",
        "vm",
        "2x4",
        MachineStatus::Creating,
    )
    .await;
    db.set_machine_awake(first, Some(T0)).await.unwrap();
    db.set_machine_awake(second, Some(T0 + HOUR)).await.unwrap();
    let most = |size, hours| {
        pricing::machine_cost("modal", Some("vm"), size, None, false, hours * HOUR).unwrap()
    };
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute(
        "UPDATE machine_usage SET end_at = ?2 WHERE machine = ?1",
        rusqlite::params![first.to_string(), T0 + 2 * HOUR],
    )
    .unwrap();
    for hour in [0, 1] {
        c.execute(
            "INSERT INTO machine_bills (provider, hour, usd) VALUES ('modal', ?1, 0.0)",
            [T0 + hour * HOUR],
        )
        .unwrap();
    }

    let billed = report(&db, T0 + 2 * HOUR).await;
    for name in ["early", "ongoing"] {
        let m = billed.machines.iter().find(|m| m.name == name).unwrap();
        assert!(m.billed && !m.at_most, "{m:?}");
        assert_eq!(m.usd, 0.0, "{m:?}");
    }

    let mixed = report(&db, T0 + 4 * HOUR).await;
    let early = mixed.machines.iter().find(|m| m.name == "early").unwrap();
    assert!(early.billed && !early.at_most, "{early:?}");
    assert_eq!(early.usd, 0.0);
    let ongoing = mixed.machines.iter().find(|m| m.name == "ongoing").unwrap();
    assert!(ongoing.billed && ongoing.at_most, "{ongoing:?}");
    assert!(
        (ongoing.usd - most("2x4", 2)).abs() < 1e-9,
        "ongoing: {}, not {}",
        ongoing.usd,
        most("2x4", 2)
    );
}

#[tokio::test]
async fn reading_bills_skips_long_idle_gaps_and_unchanged_bills_keep_usage_cache() {
    use std::sync::{Arc, Mutex};
    struct Biller {
        asked: Mutex<Vec<(i64, i64)>>,
        hours: Vec<(i64, f64)>,
    }
    #[async_trait::async_trait]
    impl corra_hub::providers::Provider for Biller {
        fn name(&self) -> &'static str {
            "modal"
        }
        fn describe(&self) -> corra_hub::providers::Description {
            corra_hub::providers::Description {
                label: "Modal",
                about: "",
                keys_url: None,
                credentials: &[],
                kinds: vec![],
                listed: true,
            }
        }
        fn tells_its_bill(&self) -> bool {
            true
        }
        fn creates_machines(&self) -> bool {
            true
        }
        async fn bill(
            &self,
            _hub: &corra_hub::hub::Hub,
            from: i64,
            to: i64,
        ) -> anyhow::Result<Vec<(i64, f64)>> {
            self.asked.lock().unwrap().push((from, to));
            Ok(self
                .hours
                .iter()
                .copied()
                .filter(|(at, _)| *at >= from && *at < to)
                .collect())
        }
    }
    let day = 24 * HOUR;
    let first = T0;
    let second = T0 + 30 * day;
    let biller = Arc::new(Biller {
        asked: Mutex::default(),
        hours: vec![(first / 1000, 0.25), (second / 1000, 0.5)],
    });
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub;
    hub.providers().add(biller.clone());
    let id = machine(hub.db(), "box", "modal", "vm", "4x8", MachineStatus::Asleep).await;
    let path = dir.path().join("corra.db");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "INSERT INTO machine_usage (machine, provider, kind, size, state, start_at, end_at)
             VALUES (?1, 'modal', 'vm', '4x8', 'awake', ?2, ?3),
                    (?1, 'modal', 'vm', '4x8', 'awake', ?4, ?5)",
            rusqlite::params![id.to_string(), first, first + HOUR, second, second + HOUR],
        )
        .unwrap();

    corra_hub::bills::read_new(&hub, second + 2 * HOUR)
        .await
        .unwrap();
    assert_eq!(
        *biller.asked.lock().unwrap(),
        [
            (first / 1000, (first + HOUR) / 1000),
            (second / 1000, (second + HOUR) / 1000),
        ]
    );
    biller.asked.lock().unwrap().clear();

    let rev = || -> i64 {
        rusqlite::Connection::open(&path)
            .unwrap()
            .query_row("SELECT revision FROM usage_revision", [], |r| r.get(0))
            .unwrap()
    };
    let before = rev();
    corra_hub::bills::read_new(&hub, second + 60 * day)
        .await
        .unwrap();
    assert_eq!(
        *biller.asked.lock().unwrap(),
        [(second / 1000, (second + HOUR) / 1000)]
    );
    assert_eq!(rev(), before);
}
