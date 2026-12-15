use std::time::{Duration, Instant};

use anyhow::Result;
use corra_proto::MachineId;
use rusqlite::Connection;

use crate::db::Db;

const SHRINK_FROM: i64 = 64 << 20;
const STEP_TAKES: Duration = Duration::from_millis(100);
const INCREMENTAL: i64 = 2;
const MOST_PAGES: i64 = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shrink {
    NotNeeded,
    TurnRunning,
    InUse,
    Rewritten(Duration),
    Reclaimed(Duration),
}

impl Shrink {
    pub fn reported(self) -> bool {
        let later = |why: &str| {
            tracing::info!("{why}, so the database file shrinks on a try 10 minutes from now");
            false
        };
        match self {
            Shrink::NotNeeded => true,
            Shrink::TurnRunning => later("a turn is running"),
            Shrink::InUse => later("the app is in use"),
            Shrink::Rewritten(took) => {
                tracing::info!(
                    "rewrote the database file to shrink it, holding writes for {:.1} s",
                    took.as_secs_f64()
                );
                true
            }
            Shrink::Reclaimed(longest) => {
                tracing::info!(
                    "gave the database file's free space back, holding writes for at most {:.2} s at a time",
                    longest.as_secs_f64()
                );
                true
            }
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

pub async fn shrink(db: &Db, connected: Vec<MachineId>, in_use: bool) -> Result<Shrink> {
    let at = db.read(space).await?;
    if at.free * at.page < SHRINK_FROM || at.free * 2 < at.pages {
        return Ok(Shrink::NotNeeded);
    }
    if at.incremental {
        return reclaim(db).await;
    }
    let connected = serde_json::to_string(&connected)?;
    if db.read(move |c| turn_running(c, &connected)).await? {
        return Ok(Shrink::TurnRunning);
    }
    if in_use {
        return Ok(Shrink::InUse);
    }
    Ok(Shrink::Rewritten(db.rewrite_file().await?))
}

fn free_some(c: &Connection, pages: i64) -> rusqlite::Result<i64> {
    let mut freeing = c.prepare(&format!("PRAGMA incremental_vacuum({pages})"))?;
    let mut freed = freeing.query([])?;
    while freed.next()?.is_some() {}
    drop(freed);
    c.query_row("PRAGMA freelist_count", [], |r| r.get(0))
}

async fn reclaim(db: &Db) -> Result<Shrink> {
    let mut step = 256_i64;
    let mut longest = Duration::ZERO;
    loop {
        let began = Instant::now();
        let left = db.write(move |tx| free_some(tx, step)).await?;
        let took = began.elapsed();
        longest = longest.max(took);
        if left == 0 {
            break;
        }
        if took < STEP_TAKES / 2 {
            step = (step * 2).min(MOST_PAGES);
        } else if took > STEP_TAKES * 2 {
            step = (step / 2).max(16);
        }
    }
    db.fold_wal().await?;
    Ok(Shrink::Reclaimed(longest))
}
