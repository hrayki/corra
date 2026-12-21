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
const FIRST_RETRY: Duration = Duration::from_secs(3600);
const LAST_RETRY: Duration = Duration::from_secs(24 * 3600);

pub struct Quiet {
    pub connected: Vec<MachineId>,
    pub app_in_use: bool,
    pub moving: bool,
}

#[derive(Default)]
pub struct Tries(std::sync::Mutex<Option<(Instant, Duration)>>);

impl Tries {
    fn waiting(&self, now: Instant) -> bool {
        self.0.lock().unwrap().is_some_and(|(next, _)| now < next)
    }

    fn failed(&self, now: Instant) {
        let mut tries = self.0.lock().unwrap();
        let wait = tries.map_or(FIRST_RETRY, |(_, waited)| (waited * 2).min(LAST_RETRY));
        *tries = Some((now + wait, wait));
    }

    fn worked(&self) {
        *self.0.lock().unwrap() = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shrink {
    NotNeeded,
    FailedLately,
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
            Shrink::NotNeeded | Shrink::FailedLately => {}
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
    due: bool,
}

fn space(c: &Connection) -> rusqlite::Result<Space> {
    c.query_row(
        "SELECT page_count, freelist_count, page_size, auto_vacuum,
         EXISTS (SELECT 1 FROM hub WHERE id = 1 AND shrink_due_since IS NOT NULL)
         FROM pragma_page_count(), pragma_freelist_count(), pragma_page_size(), pragma_auto_vacuum()",
        [],
        |r| {
            Ok(Space {
                pages: r.get(0)?,
                free: r.get(1)?,
                page: r.get(2)?,
                incremental: r.get::<_, i64>(3)? == INCREMENTAL,
                due: r.get(4)?,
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

fn due_from(c: &Connection, since: Option<i64>) -> rusqlite::Result<()> {
    c.execute("UPDATE hub SET shrink_due_since = ?1 WHERE id = 1", [since])?;
    Ok(())
}

pub async fn shrink(db: &Db, quiet: Quiet, tries: &Tries) -> Result<Shrink> {
    shrink_with(db, quiet, tries, db.rewrite_file()).await
}

async fn shrink_with(
    db: &Db,
    quiet: Quiet,
    tries: &Tries,
    rewrite: impl std::future::Future<Output = Result<Duration>>,
) -> Result<Shrink> {
    let at = db.read(space).await?;
    if at.free * at.page < SHRINK_FROM || at.free * 2 < at.pages {
        if at.due {
            db.write(|c| due_from(c, None)).await?;
        }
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
    if tries.waiting(Instant::now()) {
        return Ok(Shrink::FailedLately);
    }
    match rewrite.await {
        Ok(took) => {
            tries.worked();
            db.write(|c| due_from(c, None)).await?;
            Ok(Shrink::Rewritten(took))
        }
        Err(e) => {
            tries.failed(Instant::now());
            let now = now_ms();
            db.write(move |c| due_from(c, Some(now))).await?;
            Err(e)
        }
    }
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
    use crate::db::Checkpoints;

    const BALLAST: &str = "INSERT INTO ballast SELECT randomblob(1 << 20)
         FROM (WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 80) SELECT i FROM n);
         PRAGMA wal_checkpoint(TRUNCATE);";

    fn not_vacuumed_yet(dir: &std::path::Path) -> (Db, Connection, MachineId) {
        let path = dir.join("corra.db");
        let c = Connection::open(&path).unwrap();
        c.execute_batch(
            "PRAGMA auto_vacuum = NONE; PRAGMA journal_mode = WAL; CREATE TABLE ballast (data BLOB);",
        )
        .unwrap();
        let db = Db::open(&path, Checkpoints::Sqlite, || {}).unwrap();
        let (project, thread, machine) = (
            corra_proto::new_id(),
            corra_proto::new_id(),
            corra_proto::new_id(),
        );
        c.execute(
            "INSERT INTO projects(id, name, provider, size, created_at) VALUES (?1, 'p', 'modal', '4x8', 1)",
            [project.to_string()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO threads(id, project, title, agent, cwd, status, machine, created_at, updated_at)
             VALUES (?1, ?2, 't', 'claude', '~', 'running', ?3, 1, 1)",
            [thread.to_string(), project.to_string(), machine.to_string()],
        )
        .unwrap();
        (db, c, machine)
    }

    fn busy(machine: MachineId) -> Quiet {
        Quiet {
            connected: vec![machine],
            app_in_use: true,
            moving: false,
        }
    }

    fn due_days_ago(c: &Connection, days: i64) {
        let since = now_ms() - days * OVERDUE_MS;
        assert_eq!(
            c.execute("UPDATE hub SET shrink_due_since = ?1 WHERE id = 1", [since])
                .unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn a_shrink_that_stopped_being_needed_waits_for_quiet_when_needed_again() {
        let dir = tempfile::tempdir().unwrap();
        let (db, c, machine) = not_vacuumed_yet(dir.path());
        c.execute_batch(&format!(
            "{BALLAST} DELETE FROM ballast; PRAGMA wal_checkpoint(TRUNCATE);"
        ))
        .unwrap();
        let tries = Tries::default();
        assert_eq!(
            shrink(&db, busy(machine), &tries).await.unwrap(),
            Shrink::TurnRunning
        );
        due_days_ago(&c, 4);
        c.execute_batch(BALLAST).unwrap();
        assert_eq!(
            shrink(&db, busy(machine), &tries).await.unwrap(),
            Shrink::NotNeeded
        );
        c.execute_batch("DELETE FROM ballast; PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        assert_eq!(
            shrink(&db, busy(machine), &tries).await.unwrap(),
            Shrink::TurnRunning
        );
    }

    #[tokio::test]
    async fn a_failed_rewrite_waits_before_trying_again_and_for_quiet_after() {
        let dir = tempfile::tempdir().unwrap();
        let (db, c, machine) = not_vacuumed_yet(dir.path());
        c.execute_batch(&format!(
            "{BALLAST} DELETE FROM ballast; PRAGMA wal_checkpoint(TRUNCATE);"
        ))
        .unwrap();
        due_days_ago(&c, 4);
        let tries = Tries::default();
        let full = async { Err(anyhow::anyhow!("the disk is full")) };
        assert!(shrink_with(&db, busy(machine), &tries, full).await.is_err());
        let tried = std::sync::atomic::AtomicBool::new(false);
        let rewrite = async {
            tried.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(Duration::ZERO)
        };
        let idle = Quiet {
            connected: vec![],
            app_in_use: false,
            moving: false,
        };
        assert_eq!(
            shrink_with(&db, idle, &tries, rewrite).await.unwrap(),
            Shrink::FailedLately
        );
        assert!(!tried.load(std::sync::atomic::Ordering::SeqCst));
        *tries.0.lock().unwrap() = Some((Instant::now(), FIRST_RETRY));
        assert_eq!(
            shrink(&db, busy(machine), &tries).await.unwrap(),
            Shrink::TurnRunning
        );
    }

    #[test]
    fn each_failed_rewrite_waits_twice_as_long_up_to_a_day() {
        let tries = Tries::default();
        let hours = |n: u64| Duration::from_secs(n * 3600);
        let mut now = Instant::now();
        for wait in [1, 2, 4, 8, 16, 24, 24] {
            tries.failed(now);
            assert!(tries.waiting(now + hours(wait) - Duration::from_secs(1)));
            now += hours(wait);
            assert!(!tries.waiting(now), "still waiting after {wait} hours");
        }
        tries.failed(now);
        tries.worked();
        assert!(!tries.waiting(now));
        tries.failed(now);
        assert!(!tries.waiting(now + hours(1)));
    }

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
