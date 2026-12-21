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
async fn an_agent37_vm_with_no_project_is_priced_and_shown_under_its_own_name() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = open(&path).await;
    let phone = machine(
        &db,
        "Pixel phone",
        "agent37",
        "vm",
        "4x8",
        MachineStatus::Creating,
    )
    .await;
    let laptop = machine(
        &db,
        "laptop",
        EXISTING_PROVIDER,
        "paired",
        "4x8",
        MachineStatus::Creating,
    )
    .await;
    db.set_machine_awake(phone, Some(T0)).await.unwrap();
    db.set_machine_awake(laptop, Some(T0)).await.unwrap();
    let got = report(&db, T0 + HOUR).await;
    assert_eq!(got.machines.len(), 1, "{:?}", got.machines);
    let row = &got.machines[0];
    assert_eq!(row.name, "Pixel phone");
    assert_eq!(row.project, None);
    assert_eq!(row.provider, "agent37");
    assert_eq!(row.provider_label, "Agent37");
    let vm = pricing::machine_cost("agent37", Some("vm"), "4x8", None, false, HOUR).unwrap();
    let container =
        pricing::machine_cost("agent37", Some("container"), "4x8", None, false, HOUR).unwrap();
    assert!(vm > container);
    assert!((row.usd - vm).abs() < 1e-12, "{}", row.usd);
    let c = rusqlite::Connection::open(&path).unwrap();
    let paired_rows: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM machine_usage WHERE machine = ?1",
            [laptop.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(paired_rows, 0);
}

#[tokio::test]
async fn agent37_performance_and_a_chosen_disk_are_priced_as_billed() {
    let hour = HOUR;
    let container =
        pricing::machine_cost("agent37", Some("container"), "4x8", None, false, hour).unwrap();
    let vm = pricing::machine_cost("agent37", Some("vm"), "4x8", None, false, hour).unwrap();
    let performance =
        pricing::machine_cost("agent37", Some("performance"), "4x8", None, false, hour).unwrap();
    assert!(vm > container, "{vm} vs {container}");
    assert!(performance > vm, "{performance} vs {vm}");
    let compute = 4.0 * pricing::AGENT37_CPU.usd + 8.0 * pricing::AGENT37_MEMORY.usd;
    let month = hour as f64 / 3_600_000.0 / 730.0;
    let expected = (compute * pricing::AGENT37_PERFORMANCE_COMPUTE.factor
        + 40.0 * pricing::AGENT37_DISK.usd)
        * month;
    assert!(
        (performance - expected).abs() < 1e-12,
        "{performance} vs {expected}"
    );

    let big_disk =
        pricing::machine_cost("agent37", Some("performance"), "4x8", Some(100), true, hour)
            .unwrap();
    let default_disk =
        pricing::machine_cost("agent37", Some("performance"), "4x8", None, true, hour).unwrap();
    assert!(big_disk > default_disk, "{big_disk} vs {default_disk}");
    assert!(
        (big_disk - 100.0 * pricing::AGENT37_DISK.usd * month).abs() < 1e-12,
        "{big_disk}"
    );
    assert!(
        (default_disk - 40.0 * pricing::AGENT37_DISK.usd * month).abs() < 1e-12,
        "{default_disk}"
    );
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
async fn only_machines_billed_on_their_use_are_shown_as_at_most() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corra.db");
    let db = open(&path).await;
    for provider in ["modal", "daytona", "sprites", "e2b", "agent37"] {
        let id = machine(&db, provider, provider, "", "4x8", MachineStatus::Creating).await;
        db.set_machine_awake(id, Some(T0)).await.unwrap();
    }
    let mut at_most: Vec<String> = report(&db, T0 + HOUR)
        .await
        .machines
        .into_iter()
        .filter(|m| m.at_most)
        .map(|m| m.provider)
        .collect();
    at_most.sort();
    assert_eq!(at_most, ["daytona", "modal", "sprites"]);
}
