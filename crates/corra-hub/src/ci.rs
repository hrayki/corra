use anyhow::{Result, anyhow};
use corra_core::{Readable, uuid};
use corra_proto::*;
use rusqlite::params;
use serde_json::{Value, json};

use crate::github::{Gh, checks_summary, path_part};
use crate::hub::{Hub, HubRef};

const GIVE_UP_MS: i64 = 3 * 3600 * 1000;
const STARTS_WITHIN_MS: i64 = 3 * 60 * 1000;
const LOOK_EVERY_MS: i64 = 20 * 1000;
const LOOK_AGAIN_AFTER_ERROR_MS: i64 = 60 * 1000;

struct Wait {
    reminder: String,
    thread: ThreadId,
    repo: String,
    sha: String,
    of: String,
    since: i64,
}

fn place(repo: &str, sha: &str, of: &str) -> String {
    let short = &sha[..sha.len().min(7)];
    if sha.starts_with(of) {
        format!("{repo} at {short}")
    } else {
        format!("{repo} at {short} ({of})")
    }
}

async fn unfinished(gh: &Gh<'_>, sha: &str) -> Result<bool> {
    let path = format!("/actions/runs?per_page=100&head_sha={}", path_part(sha));
    match gh.get(&path).await {
        Ok(v) => Ok(v["workflow_runs"]
            .as_array()
            .is_some_and(|runs| runs.iter().any(|r| r["status"] != "completed"))),
        Err(e) if off_limits(&e.to_string()) => {
            tracing::debug!("a commit's workflow runs can't be listed: {e:#}");
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

fn off_limits(error: &str) -> bool {
    error.contains("answered 404")
        || error.contains("answered 403") && !error.to_lowercase().contains("rate limit")
}

fn verdict(place: &str, checks: &Value) -> String {
    let runs = checks["runs"].as_array().cloned().unwrap_or_default();
    let with = |of: &[&str]| -> Vec<&Value> {
        runs.iter()
            .filter(|r| r["conclusion"].as_str().is_some_and(|c| of.contains(&c)))
            .collect()
    };
    let failed = with(&["failure", "timed_out", "startup_failure", "action_required"]);
    if failed.is_empty() {
        if with(&["cancelled"]).is_empty() {
            let count = match runs.len() {
                1 => "1 check".to_string(),
                n => format!("{n} checks"),
            };
            return format!("CI passed on {place}: {count}.");
        }
        return format!("CI was cancelled on {place}.");
    }
    let names: Vec<&str> = failed.iter().filter_map(|r| r["name"].as_str()).collect();
    let mut ids: Vec<u64> = failed.iter().filter_map(|r| r["run_id"].as_u64()).collect();
    ids.dedup();
    let logs = match ids.first() {
        Some(id) => format!(" github.run.logs with run_id {id} shows why."),
        None => String::new(),
    };
    format!("CI failed on {place}: {}.{logs}", names.join(", "))
}

pub async fn wake_when_done(
    hub: &HubRef,
    thread: ThreadId,
    gh: &Gh<'_>,
    of: &str,
) -> Result<Value> {
    let commit = gh.get(&format!("/commits/{}", path_part(of))).await?;
    let sha = commit["sha"]
        .as_str()
        .ok_or_else(|| anyhow!("GitHub knows no commit {of}"))?
        .to_string();
    let mut checks = checks_summary(gh, &sha).await?;
    let started = checks["total"].as_u64().unwrap_or(0) > 0;
    if started && checks["pending"] == 0 && !unfinished(gh, &sha).await? {
        return Ok(checks);
    }
    let now = now_ms();
    let repo = gh.repo().to_string();
    let message = format!("Waiting for CI on {}", place(&repo, &sha, of));
    let of = of.to_string();
    let waits = crate::reminders::Reminder::new(thread, now + GIVE_UP_MS, &message, now)?;
    hub.db()
        .write(move |c| -> Result<()> {
            c.execute(
                "DELETE FROM reminders WHERE thread = ?1 AND id IN (SELECT reminder FROM ci_waits WHERE repo = ?2 AND sha = ?3)",
                params![thread.to_string(), repo, sha],
            )?;
            waits.keep(c)?;
            c.execute(
                "INSERT INTO ci_waits (reminder, repo, sha, ref, next_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![waits.id, repo, sha, of, now + LOOK_EVERY_MS],
            )?;
            Ok(())
        })
        .await?;
    crate::reminders::publish(hub, thread).await;
    checks["wakes_you"] = json!(
        "Once every check is done, or after 3 hours. End your turn if there's nothing else to do."
    );
    Ok(checks)
}

async fn due(hub: &Hub, now: i64) -> Result<Vec<Wait>> {
    hub.db()
        .read(move |c| {
            c.prepare(
                "SELECT w.reminder, r.thread, w.repo, w.sha, w.ref, r.created_at
                   FROM ci_waits w JOIN reminders r ON r.id = w.reminder
                  WHERE w.said IS NULL AND w.next_at <= ?1",
            )?
            .query_map([now], |r| {
                Ok(Wait {
                    reminder: r.get(0)?,
                    thread: uuid(r.get(1)?),
                    repo: r.get(2)?,
                    sha: r.get(3)?,
                    of: r.get(4)?,
                    since: r.get(5)?,
                })
            })?
            .readable("the CI waits")
        })
        .await
}

async fn result(hub: &HubRef, w: &Wait, now: i64) -> Result<Option<String>> {
    let Some(t) = hub.db().thread(w.thread).await? else {
        return Ok(None);
    };
    let p = hub.project_of(&t).await?;
    let repos = crate::tools::repos_of(hub, &t, &p).await?;
    let gh = Gh::new(hub, &repos, &json!({ "repo": w.repo })).await?;
    let place = place(&w.repo, &w.sha, &w.of);
    let checks = checks_summary(&gh, &w.sha).await?;
    let busy = checks["pending"] != 0 || unfinished(&gh, &w.sha).await?;
    Ok(if busy {
        None
    } else if checks["total"].as_u64().unwrap_or(0) > 0 {
        Some(verdict(&place, &checks))
    } else if now - w.since > STARTS_WITHIN_MS {
        Some(format!("No CI checks started on {place} within 3 minutes."))
    } else {
        None
    })
}

pub async fn watch(hub: &HubRef, now: i64) -> Result<()> {
    for w in due(hub, now).await? {
        let (said, next) = match result(hub, &w, now).await {
            Ok(said) => (said, now + LOOK_EVERY_MS),
            Err(e) => {
                tracing::info!(thread = %w.thread, "couldn't look at CI on {}: {e:#}", w.repo);
                (None, now + LOOK_AGAIN_AFTER_ERROR_MS)
            }
        };
        let id = w.reminder.clone();
        hub.db()
            .write(move |c| -> rusqlite::Result<()> {
                if said.is_some() {
                    c.execute(
                        "UPDATE reminders SET at = ?2 WHERE id = ?1",
                        params![id, now],
                    )?;
                }
                c.execute(
                    "UPDATE ci_waits SET said = ?2, next_at = ?3 WHERE reminder = ?1",
                    params![id, said, next],
                )?;
                Ok(())
            })
            .await?;
    }
    Ok(())
}
