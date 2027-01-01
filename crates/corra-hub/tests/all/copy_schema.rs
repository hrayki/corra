use corra_hub::db::{Checkpoints, Db};

type TableShape = Vec<(i64, String, String, i64, Option<String>, i64, i64)>;
type IndexShape = Vec<(String, i64, String, i64, Vec<(i64, i64, Option<String>)>)>;

fn table_shape(c: &rusqlite::Connection, table: &str) -> TableShape {
    c.prepare(&format!("PRAGMA table_xinfo(\"{table}\")"))
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn table_indexes(c: &rusqlite::Connection, table: &str) -> IndexShape {
    let indexes: Vec<(String, i64, String, i64)> = c
        .prepare(&format!("PRAGMA index_list(\"{table}\")"))
        .unwrap()
        .query_map([], |r| Ok((r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut out = vec![];
    for (name, unique, origin, partial) in indexes {
        let columns = c
            .prepare(&format!("PRAGMA index_info(\"{name}\")"))
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        out.push((name, unique, origin, partial, columns));
    }
    out.sort();
    out
}

#[tokio::test]
async fn a_copy_schema_has_exactly_the_hub_tables_corra_core_uses() {
    let dir = tempfile::tempdir().unwrap();
    let hub = Db::open(&dir.path().join("corra.db"), Checkpoints::Sqlite, || {}).unwrap();
    let hub_conn = corra_core::packed::open(dir.path().join("corra.db")).unwrap();
    let copy = corra_core::packed::open(":memory:").unwrap();
    corra_core::schema::create(&copy).unwrap();
    for table in [
        "threads",
        "events",
        "thread_gone",
        "changes",
        "event_blobs",
        "waits",
    ] {
        assert_eq!(
            table_shape(&copy, table),
            table_shape(&hub_conn, table),
            "columns of {table}"
        );
        assert_eq!(
            table_indexes(&copy, table),
            table_indexes(&hub_conn, table),
            "indexes of {table}"
        );
    }
    drop(hub);
}
