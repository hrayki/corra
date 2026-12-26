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

async fn due(hub: &Hub, now: i64) -> Result<Vec<Chore>> {
    hub.db()
        .write(|c| {
            c.execute(
                "DELETE FROM worktree_chores WHERE machine IN (SELECT id FROM machines WHERE status = 'destroyed')",
                [],
            )
        })
        .await?;
    let all: Vec<Chore> = hub
        .db()
        .read(move |c| {
            c.prepare(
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
            .readable("the worktrees to clean")
        })
        .await?;
    let mut now_possible: Vec<Chore> = all
        .into_iter()
        .filter(|c| hub.runner_connected(c.machine))
        .collect();
    now_possible.truncate(AT_ONCE);
    Ok(now_possible)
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

pub async fn tidy(hub: &Arc<Hub>, now: i64) -> Result<()> {
    let chores = due(hub, now).await?;
    let done = futures_util::future::join_all(chores.into_iter().map(|c| async move {
        let done = run(hub, &c).await.unwrap_or_else(|e| {
            tracing::info!(path = %c.worktree.path, "couldn't clean up a worktree yet: {e:#}");
            false
        });
        (c, done)
    }))
    .await;
    hub.db()
        .write(move |tx| -> rusqlite::Result<()> {
            for (c, done) in &done {
                let sql = if *done {
                    "DELETE FROM worktree_chores WHERE machine = ?1 AND path = ?2 AND at <= ?3"
                } else {
                    "UPDATE worktree_chores SET at = ?3 + ?4 WHERE machine = ?1 AND path = ?2 AND at <= ?3"
                };
                let (machine, path) = (c.machine.to_string(), &c.worktree.path);
                if *done {
                    tx.execute(sql, params![machine, path, now])?;
                } else {
                    tx.execute(sql, params![machine, path, now, AGAIN_AFTER_MS])?;
                }
            }
            Ok(())
        })
        .await
}
