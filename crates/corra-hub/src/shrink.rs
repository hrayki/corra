use std::time::{Duration, Instant};

use anyhow::Result;
use corra_proto::{MachineId, now_ms};
use rusqlite::{Connection, OptionalExtension};

use crate::db::Db;

const SHRINK_FROM: i64 = 64 << 20;
const STEP_TAKES: Duration = Duration::from_millis(100);
const INCREMENTAL: i64 = 2;
const OVERDUE_MS: i64 = 24 * 3600 * 1000;
const LONG_OVERDUE_MS: i64 = 3 * OVERDUE_MS;

pub struct Quiet {
    pub connected: Vec<MachineId>,
    pub app_in_use: bool,
    pub moving: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shrink {
    NotNeeded,
    Moving,
    TurnRunning,
    InUse,
    Rewritten(Duration),
    Reclaimed(Duration),
}

impl Shrink {
    pub fn report(self) {
        let later = |why: &str| {
            tracing::info!("{why}, so the database file shrinks on a try 10 minutes from now");
        };
        match self {
            Shrink::NotNeeded => {}
            Shrink::Moving => later("old files and images are still moving"),
            Shrink::TurnRunning => later("a turn is running"),
            Shrink::InUse => later("the app is in use"),
            Shrink::Rewritten(took) => tracing::info!(
                "rewrote the database file to shrink it, holding writes for {:.1} s",
                took.as_secs_f64()
            ),
            Shrink::Reclaimed(longest) => tracing::info!(
                "gave the database file's free space back, holding writes for at most {:.2} s at a time",
                longest.as_secs_f64()
            ),
        }
    }
}

struct Space {
    pages: i64,
    free: i64,
    page: i64,
    incremental: bool,
}

fn space(c: &Connection) -> rusqlite::Result<Space> {
    c.query_row(
        "SELECT page_count, freelist_count, page_size, auto_vacuum FROM pragma_page_count(), pragma_freelist_count(), pragma_page_size(), pragma_auto_vacuum()",
        [],
        |r| {
            Ok(Space {
                pages: r.get(0)?,
                free: r.get(1)?,
                page: r.get(2)?,
                incremental: r.get::<_, i64>(3)? == INCREMENTAL,
            })
        },
    )
}

fn turn_running(c: &Connection, connected: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM threads WHERE status IN ('starting', 'running') AND machine IN (SELECT value FROM json_each(?1)))",
        [connected],
        |r| r.get(0),
    )
}

fn due_since(c: &Connection, now: i64) -> rusqlite::Result<i64> {
    c.execute(
        "UPDATE hub SET shrink_due_since = ?1 WHERE id = 1 AND shrink_due_since IS NULL",
        [now],
    )?;
    let since: Option<i64> = c
        .query_row("SELECT shrink_due_since FROM hub WHERE id = 1", [], |r| {
            r.get(0)
        })
        .optional()?
        .flatten();
    Ok(since.unwrap_or(now))
}

fn done(c: &Connection) -> rusqlite::Result<()> {
    c.execute("UPDATE hub SET shrink_due_since = NULL WHERE id = 1", [])?;
    Ok(())
}

pub async fn shrink(db: &Db, quiet: Quiet) -> Result<Shrink> {
    let at = db.read(space).await?;
    if at.free * at.page < SHRINK_FROM || at.free * 2 < at.pages {
        return Ok(Shrink::NotNeeded);
    }
    if at.incremental {
        return reclaim(db).await;
    }
    let now = now_ms();
    let waited = now - db.write(move |c| due_since(c, now)).await?;
    if quiet.moving && waited < OVERDUE_MS {
        return Ok(Shrink::Moving);
    }
    let connected = serde_json::to_string(&quiet.connected)?;
    if waited < LONG_OVERDUE_MS && db.read(move |c| turn_running(c, &connected)).await? {
        return Ok(Shrink::TurnRunning);
    }
    if quiet.app_in_use && waited < OVERDUE_MS {
        return Ok(Shrink::InUse);
    }
    let took = db.rewrite_file().await?;
    db.write(|tx| done(tx)).await?;
    Ok(Shrink::Rewritten(took))
}

pub fn free_some(c: &Connection, until: Instant) -> rusqlite::Result<i64> {
    let mut freeing = c.prepare("PRAGMA incremental_vacuum")?;
    let mut freed = freeing.query([])?;
    while freed.next()?.is_some() && Instant::now() < until {}
    drop(freed);
    c.query_row("PRAGMA freelist_count", [], |r| r.get(0))
}

async fn reclaim(db: &Db) -> Result<Shrink> {
    let mut longest = Duration::ZERO;
    loop {
        let began = Instant::now();
        let left = db
            .write(move |tx| free_some(tx, Instant::now() + STEP_TAKES))
            .await?;
        longest = longest.max(began.elapsed());
        if left == 0 {
            break;
        }
    }
    db.fold_wal().await?;
    Ok(Shrink::Reclaimed(longest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_stops_freeing_pages_once_its_time_is_up() {
        let dir = tempfile::tempdir().unwrap();
        let c = Connection::open(dir.path().join("t.db")).unwrap();
        c.execute_batch(
            "PRAGMA auto_vacuum = INCREMENTAL;
             CREATE TABLE ballast (data BLOB);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
             INSERT INTO ballast SELECT randomblob(4000) FROM n;
             DELETE FROM ballast;",
        )
        .unwrap();
        let free: i64 = c
            .query_row("PRAGMA freelist_count", [], |r| r.get(0))
            .unwrap();
        assert!(free > 1000, "{free} free pages");
        let left = free_some(&c, Instant::now()).unwrap();
        assert_eq!(
            left,
            free - 1,
            "a step past its time freed {} pages",
            free - left
        );
        let mut steps = 0;
        while free_some(&c, Instant::now() + STEP_TAKES).unwrap() > 0 {
            steps += 1;
        }
        assert!(steps < free, "{steps} steps");
    }
}
