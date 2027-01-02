use anyhow::{Context, Result};
use rusqlite::{Connection, Transaction, TransactionBehavior};

const TABLES: &str = "
CREATE TABLE copy_cursor (
    cursor INTEGER NOT NULL CHECK (cursor >= 0)
);
INSERT INTO copy_cursor(cursor) VALUES (0);
CREATE TABLE copy_projects (
    id TEXT PRIMARY KEY,
    data TEXT NOT NULL
);
CREATE TABLE copy_machines (
    id TEXT PRIMARY KEY,
    data TEXT NOT NULL
);
CREATE TABLE copy_start (
    thread TEXT PRIMARY KEY,
    start INTEGER NOT NULL
);
CREATE TABLE outbox (
    id TEXT PRIMARY KEY,
    at TEXT NOT NULL,
    change TEXT NOT NULL,
    made INTEGER NOT NULL
);
CREATE INDEX outbox_by_made ON outbox(made, id);
CREATE TABLE seeded (
    thread TEXT PRIMARY KEY
);
";

fn add_queued_sends(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE queued_sends (
            id TEXT PRIMARY KEY,
            thread TEXT NOT NULL,
            call TEXT NOT NULL,
            made INTEGER NOT NULL
        );
        CREATE INDEX queued_sends_by_made ON queued_sends(made, id);",
    )?;
    Ok(())
}

fn add_local_tables(tx: &Transaction) -> Result<()> {
    crate::local::queue::tables(tx)?;
    tx.execute_batch(
        "CREATE TABLE own_state (
            thread TEXT PRIMARY KEY,
            status TEXT NOT NULL DEFAULT 'idle',
            session_id TEXT
        );
        CREATE TABLE meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE folders (
            path TEXT PRIMARY KEY,
            last_used INTEGER NOT NULL
        );",
    )?;
    Ok(())
}

fn add_messages(tx: &Transaction) -> Result<()> {
    crate::local::queue::add_messages(tx)?;
    Ok(())
}

fn add_started_in(tx: &Transaction) -> Result<()> {
    let has: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('threads') WHERE name = 'started_in')",
        [],
        |r| r.get(0),
    )?;
    if !has {
        tx.execute_batch("ALTER TABLE threads ADD COLUMN started_in TEXT;")?;
    }
    Ok(())
}

fn hear_everything_again(tx: &Transaction) -> Result<()> {
    tx.execute("UPDATE copy_cursor SET cursor = 0", [])?;
    Ok(())
}

fn pack_events(tx: &Transaction) -> Result<()> {
    let has: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('events') WHERE name = 'packed')",
        [],
        |r| r.get(0),
    )?;
    if !has {
        tx.execute_batch(&format!(
            "ALTER TABLE events RENAME COLUMN data TO packed;
             ALTER TABLE events ADD COLUMN {};",
            corra_core::packed::DATA_COLUMN
        ))?;
    }
    Ok(())
}

fn managers_are_threads(tx: &Transaction) -> Result<()> {
    corra_core::cards::access_cards_become_notices(tx)?;
    let has: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('threads') WHERE name = 'rules')",
        [],
        |r| r.get(0),
    )?;
    if !has {
        tx.execute_batch("ALTER TABLE threads ADD COLUMN rules TEXT;")?;
    }
    hear_everything_again(tx)?;
    Ok(())
}

type Migration = fn(&Transaction) -> Result<()>;
const MIGRATIONS: &[Migration] = &[
    add_queued_sends,
    add_local_tables,
    add_messages,
    add_started_in,
    hear_everything_again,
    pack_events,
    managers_are_threads,
];

pub(super) fn migrate(conn: &mut Connection) -> Result<bool> {
    let found: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let newest = MIGRATIONS.len() as i64 + 1;
    if found > newest {
        tracing::warn!(
            "the copy is at version {found}, which a newer runner made; this one knows up to {newest}"
        );
        return Ok(false);
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut at = found;
    let mut fresh = false;
    if at == 0 {
        let empty: bool = tx.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'copy_cursor')",
            [],
            |r| r.get(0),
        )?;
        if empty {
            corra_core::schema::create(&tx)?;
            tx.execute_batch(TABLES)?;
            fresh = true;
        }
        at = 1;
    }
    for (migration, to) in MIGRATIONS.iter().zip(2..) {
        if at < to {
            migration(&tx).with_context(|| format!("moving the copy to version {to}"))?;
            at = to;
        }
    }
    if at != found {
        tx.pragma_update(None, "user_version", at)?;
    }
    tx.commit()?;
    Ok(fresh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_from_before_events_were_packed_keeps_them_and_takes_packed_ones() {
        let mut c = corra_core::packed::open(":memory:").unwrap();
        migrate(&mut c).unwrap();
        c.execute_batch(
            "PRAGMA foreign_keys = OFF;
             ALTER TABLE events DROP COLUMN data;
             ALTER TABLE events RENAME COLUMN packed TO data;
             INSERT INTO events(thread, seq, ts, kind, data) VALUES ('t', 1, 0, 'k', 'an old event');
             PRAGMA user_version = 6;",
        )
        .unwrap();
        migrate(&mut c).unwrap();
        let long = "a new event ".repeat(1000);
        c.execute(
            "INSERT INTO events(thread, seq, ts, kind, packed) VALUES ('t', 2, 0, 'k', pack(?1))",
            [&long],
        )
        .unwrap();
        let read: Vec<String> = c
            .prepare("SELECT data FROM events ORDER BY seq")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(read, ["an old event".to_string(), long]);
    }
}
