use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use corra_core::{Readable, uuid};
use corra_proto::runner::RunnerRequest;
use corra_proto::*;
use rusqlite::{Transaction, params};

use crate::hub::Hub;

const SETTLED_FOR_MS: i64 = 10 * 60 * 1000;
const AGAIN_AFTER_MS: i64 = 10 * 60 * 1000;
const AT_ONCE: usize = 20;

struct Chore {
    machine: MachineId,
    root: String,
    worktree: Worktree,
    remove: bool,
}

pub(crate) fn clean_later(tx: &Transaction, thread: &str, now: i64) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO worktree_chores (machine, path, branch, root, remove, at)
         SELECT machine, worktree, COALESCE(branch, ''), cwd, 0, ?2
           FROM threads WHERE id = ?1 AND worktree IS NOT NULL AND machine IS NOT NULL",
        params![thread, now + SETTLED_FOR_MS],
    )?;
    Ok(())
}

pub(crate) async fn remove_later(hub: &Hub, gone: Vec<(Thread, String)>, now: i64) -> Result<()> {
    hub.db()
        .write(move |c| -> rusqlite::Result<()> {
            for (t, root) in &gone {
                let (Some(w), Some(machine)) = (&t.worktree, t.machine) else {
                    continue;
                };
                c.execute(
                    "INSERT OR REPLACE INTO worktree_chores (machine, path, branch, root, remove, at)
                     VALUES (?1, ?2, ?3, ?4, 1, ?5)",
                    params![machine.to_string(), w.path, w.branch, root, now],
                )?;
            }
            Ok(())
        })
        .await
}

async fn claim_due(hub: &Hub, now: i64) -> Result<Vec<Chore>> {
    let connected = hub.connected_machines();
    hub.db()
        .write(move |c| -> rusqlite::Result<_> {
            c.execute(
                "DELETE FROM worktree_chores WHERE machine IN (SELECT id FROM machines WHERE status = 'destroyed')",
                [],
            )?;
            let mut due: Vec<Chore> = c.prepare(
                "SELECT machine, path, branch, root, remove FROM worktree_chores WHERE at <= ?1 ORDER BY at",
            )?
            .query_map([now], |r| {
                Ok(Chore {
                    machine: uuid(r.get(0)?),
                    worktree: Worktree {
                        path: r.get(1)?,
                        branch: r.get(2)?,
                    },
                    root: r.get(3)?,
                    remove: r.get(4)?,
                })
            })?
            .readable("the worktrees to clean")?;
            due.retain(|chore| connected.contains(&chore.machine));
            due.truncate(AT_ONCE);
            for chore in &due {
                c.execute(
                    "UPDATE worktree_chores SET at = ?3 WHERE machine = ?1 AND path = ?2",
                    params![chore.machine.to_string(), chore.worktree.path, now + AGAIN_AFTER_MS],
                )?;
            }
            Ok(due)
        })
        .await
}

async fn in_use(hub: &Hub, c: &Chore) -> Result<bool> {
    Ok(hub
        .db()
        .threads_on_machine(c.machine)
        .await?
        .iter()
        .any(|t| t.is_open() && Path::new(&t.cwd).starts_with(&c.worktree.path)))
}

async fn run(hub: &Hub, c: &Chore) -> Result<bool> {
    if in_use(hub, c).await? {
        return Ok(false);
    }
    let w = &c.worktree;
    let answer = if c.remove {
        hub.remove_worktree(c.machine, &c.root, w, false).await?
    } else {
        hub.runner_request_timeout(
            c.machine,
            RunnerRequest::WorktreeClean {
                dest: w.path.clone(),
            },
            Duration::from_secs(300),
        )
        .await?
    };
    tracing::info!(path = %w.path, remove = c.remove, %answer, "cleaned up a worktree");
    Ok(true)
}

pub(crate) fn tidy_soon(hub: &Arc<Hub>, now: i64) {
    let hub = hub.clone();
    tokio::spawn(async move {
        if let Err(e) = tidy(&hub, now).await {
            tracing::warn!("cleaning up worktrees failed: {e:#}");
        }
    });
}

pub async fn tidy(hub: &Arc<Hub>, now: i64) -> Result<()> {
    let chores = claim_due(hub, now).await?;
    futures_util::future::join_all(chores.into_iter().map(|c| async move {
        match run(hub, &c).await {
            Ok(true) => finish(hub, c, now).await,
            Ok(false) => Ok(()),
            Err(e) => {
                tracing::info!(path = %c.worktree.path, "couldn't clean up a worktree yet: {e:#}");
                Ok(())
            }
        }
    }))
    .await
    .into_iter()
    .collect()
}

async fn finish(hub: &Hub, c: Chore, claimed: i64) -> Result<()> {
    hub.db()
        .write(move |tx| {
            tx.execute(
                "DELETE FROM worktree_chores WHERE machine = ?1 AND path = ?2 AND at = ?3",
                params![
                    c.machine.to_string(),
                    c.worktree.path,
                    claimed + AGAIN_AFTER_MS
                ],
            )
            .map(drop)
        })
        .await
}
