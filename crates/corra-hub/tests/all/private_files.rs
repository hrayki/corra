use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

async fn start(data: &Path) -> corra_hub::hub::HubRef {
    corra_hub::build(corra_hub::Options {
        data: data.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub
}

#[tokio::test]
async fn only_its_owner_can_read_the_hubs_data() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let _hub = start(&data).await;
    assert_eq!(mode(&data), 0o700);
    for name in ["corra.db", "corra.db-wal", "corra.db-shm"] {
        assert_eq!(mode(&data.join(name)), 0o600, "{name}");
    }
}

#[tokio::test]
async fn a_hubs_older_files_become_private_when_it_starts() {
    let dir = super::schema::fixture_of(&format!("corra-v{}.db", corra_hub::db::SCHEMA_VERSION));
    let data = dir.path();
    let db = data.join("corra.db");
    let open = |p: &Path, to| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(to)).unwrap();
    };
    let kept = rusqlite::Connection::open(&db).unwrap();
    kept.execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE left_open (x);")
        .unwrap();
    open(data, 0o755);
    for name in ["corra.db", "corra.db-wal", "corra.db-shm"] {
        open(&data.join(name), 0o644);
    }
    let _hub = start(data).await;
    assert_eq!(mode(data), 0o700);
    for name in ["corra.db", "corra.db-wal", "corra.db-shm"] {
        assert_eq!(mode(&data.join(name)), 0o600, "{name}");
    }
}
