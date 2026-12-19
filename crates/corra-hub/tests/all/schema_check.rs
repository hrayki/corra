use std::collections::BTreeMap;
use std::path::Path;

use corra_hub::db::{SCHEMA_VERSION, schema_of};
use corra_hub::hub::HubRef;
use corra_hub::providers::Providers;
use corra_proto::*;

use super::schema::{
    computers_without_a_project, fixture_of, machine_ids, migrate, row_counts, secret_names,
    seeded_prices,
};

pub(super) async fn check_old_database(version: i64, name: String) {
    let dir = fixture_of(&name);
    let path = dir.path().join("corra.db");
    assert_eq!(schema_of(&path).unwrap(), Some(version), "{name}");
    let mut before = row_counts(&path);
    let computers_alone = computers_without_a_project(&path);
    let cloud_keys = Providers::new("http://127.0.0.1:1".into()).key_names();
    let kept = kept_secrets(version, &path, &cloud_keys);
    before.remove("secrets");
    before.remove("swarms");
    let workers = before.remove("swarm_workers");
    let hub = migrate(dir.path()).await;
    assert_eq!(schema_of(&path).unwrap(), Some(SCHEMA_VERSION), "{name}");
    let after = row_counts(&path);
    check_kept_rows(version, &name, &path, &mut before, &after, computers_alone);
    assert_eq!(
        hub.db().projects().await.unwrap().len() as i64,
        after["projects"],
        "{name}"
    );
    let threads = hub.db().threads().await.unwrap();
    check_threads(&hub, &name, &threads, &after, workers).await;
    check_machines_and_secrets(&hub, &name, &path, &kept, &cloud_keys).await;
}

fn kept_secrets(version: i64, path: &Path, cloud_keys: &[&str]) -> Vec<String> {
    secret_names(path)
        .into_iter()
        .filter(|n| corra_hub::keys::kind_of(n, cloud_keys).is_some())
        .filter(|n| !(version < 31 && n == corra_hub::keys::GITHUB_SIGN_IN))
        .filter(|n| !n.starts_with("machine_token.") && n != corra_hub::keys::KEY_CHECK)
        .collect()
}

fn check_kept_rows(
    version: i64,
    name: &str,
    path: &Path,
    before: &mut BTreeMap<String, i64>,
    after: &BTreeMap<String, i64>,
    computers_alone: i64,
) {
    *before.get_mut("projects").unwrap() += computers_alone;
    if version < 42
        && let Some(prices) = before.get_mut("model_prices")
    {
        *prices += seeded_prices(path);
    }
    if version < 44
        && let Some(moving) = before.get_mut("moving")
    {
        *moving = after["threads"];
    }
    for (table, n) in before.iter() {
        assert_eq!(after.get(table), Some(n), "{name}: rows of {table}");
    }
}

async fn check_threads(
    hub: &HubRef,
    name: &str,
    threads: &[Thread],
    after: &BTreeMap<String, i64>,
    workers: Option<i64>,
) {
    assert_eq!(threads.len() as i64, after["threads"], "{name}");
    if let Some(workers) = workers {
        let nested = threads.iter().filter(|t| t.nested).count() as i64;
        assert_eq!(
            nested, workers,
            "{name}: swarm workers nested under their lead"
        );
    }
    let mut events = 0;
    for t in threads {
        for e in hub.db().events_after(t.id, 0, i64::MAX).await.unwrap() {
            check_images(hub, name, &e.event).await;
            events += 1;
        }
        check_session_files(hub, name, t.id).await;
    }
    assert_eq!(events as i64, after["events"], "{name}");
}

async fn check_images(hub: &HubRef, name: &str, event: &Event) {
    for image in event.images() {
        for (sha, size) in image.blobs() {
            assert_eq!(hub.blob(&sha).await.unwrap().len() as u64, size, "{name}");
        }
    }
}

async fn check_session_files(hub: &HubRef, name: &str, thread: ThreadId) {
    for f in hub.session_files(thread).await.unwrap() {
        let bytes = super::session_files::read_file(hub, thread, &f.path).await;
        assert_eq!(bytes.map(|b| b.len() as u64), Some(f.size), "{name}");
    }
}

async fn check_machines_and_secrets(
    hub: &HubRef,
    name: &str,
    path: &Path,
    kept: &[String],
    cloud_keys: &[&str],
) {
    for id in machine_ids(path) {
        assert!(
            hub.db().machine(id).await.unwrap().is_some(),
            "{name}: machine {id}"
        );
    }
    let names = hub.secrets().names().await.unwrap();
    for secret in kept {
        assert!(names.contains(secret), "{name}: kept {secret}");
    }
    for secret in names {
        assert!(
            corra_hub::keys::kind_of(&secret, cloud_keys).is_some(),
            "{name}: dropped {secret}"
        );
        assert!(
            hub.secrets().get(&secret).await.unwrap().is_some(),
            "{name}: secret {secret}"
        );
    }
}
