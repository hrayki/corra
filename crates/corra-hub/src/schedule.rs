use anyhow::Result;
use corra_proto::*;
use rusqlite::{OptionalExtension, params};
use serde_json::json;

use crate::db::Db;
use crate::hub::{Hub, HubRef};
use corra_core::uuid;

const AFTER_RESET_MS: i64 = 60 * 1000;
const MAX_TRIES: u32 = 2;

pub fn auto_resume(hub: &Hub) -> bool {
    hub.settings().auto_resume
}

async fn set_continue(
    db: &Db,
    thread: ThreadId,
    resets_at: Option<i64>,
    unless_turn_after: Option<i64>,
) -> Result<bool> {
    db.write(move |c| -> rusqlite::Result<bool> {
        let n = c.execute(
            "UPDATE threads SET limit_resets_at = ?2, resume_off = 0 WHERE id = ?1 AND (?3 IS NULL OR NOT EXISTS
               (SELECT 1 FROM events WHERE thread = ?1 AND seq > ?3 AND kind = 'turn_started'))",
            params![thread.to_string(), resets_at, unless_turn_after],
        )?;
        if n > 0 {
            corra_core::changes::note(c, corra_core::changes::ChangeKind::Thread, thread)?;
        }
        Ok(n > 0)
    })
    .await
}

pub fn plan_continue_once_known(hub: HubRef, t: Thread) {
    tokio::spawn(async move {
        if let Some(at) = crate::usage::limit_resets_at(&hub, &t).await {
            plan(&hub, t.id, at, Some(t.last_seq)).await;
        }
    });
}

pub async fn plan_continue(hub: &Hub, thread: ThreadId, resets_at: i64) {
    plan(hub, thread, resets_at, None).await;
}

async fn plan(hub: &Hub, thread: ThreadId, resets_at: i64, unless_turn_after: Option<i64>) {
    if resets_at > now_ms() && tries(hub, thread).await < MAX_TRIES && auto_resume(hub) {
        match set_continue(hub.db(), thread, Some(resets_at), unless_turn_after).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(e) => {
                tracing::warn!(%thread, "couldn't plan to continue after the usage limit: {e:#}");
                return;
            }
        }
        hub.set_live_status(
            thread,
            json!({ "continue_at": continue_time(resets_at), "continue_off": false }),
        )
        .await;
    }
}

pub async fn cancel_continue(hub: &Hub, thread: ThreadId) {
    match take_continue(hub.db(), thread, None).await {
        Ok(Some(_)) => {
            hub.set_live_status(thread, json!({ "continue_at": 0, "continue_off": false }))
                .await
        }
        Ok(None) => {}
        Err(e) => {
            tracing::warn!(%thread, "couldn't cancel continuing after the usage limit: {e:#}")
        }
    }
}

async fn take_continue(db: &Db, thread: ThreadId, at: Option<i64>) -> Result<Option<bool>> {
    db.write(move |c| -> rusqlite::Result<_> {
            let off = c
                .query_row(
                    "SELECT resume_off FROM threads WHERE id = ?1 AND limit_resets_at IS NOT NULL AND (?2 IS NULL OR limit_resets_at = ?2)",
                    params![thread.to_string(), at],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?;
            if off.is_some() {
                let n = c.execute(
                    "UPDATE threads SET limit_resets_at = NULL, resume_off = 0 WHERE id = ?1",
                    [thread.to_string()],
                )?;
                if n > 0 {
                    corra_core::changes::note(
                        c,
                        corra_core::changes::ChangeKind::Thread,
                        thread,
                    )?;
                }
            }
            Ok(off)
        })
        .await
}

async fn continue_state(db: &Db, thread: ThreadId) -> Option<(i64, bool)> {
    let found = db.read(move |c| {
        c.query_row(
            "SELECT limit_resets_at, resume_off FROM threads WHERE id = ?1 AND limit_resets_at IS NOT NULL",
            [thread.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
    }).await;
    found.unwrap_or_else(|e| {
        tracing::warn!(%thread, "couldn't read the plan to continue: {e:#}");
        None
    })
}

pub async fn resume_off(hub: &Hub, thread: ThreadId) -> bool {
    continue_state(hub.db(), thread)
        .await
        .is_some_and(|(_, off)| off)
}

pub async fn set_resume(hub: &Hub, thread: ThreadId, on: bool) -> Result<()> {
    let changed = hub
        .db()
        .write(move |c| -> rusqlite::Result<usize> {
            let n = c.execute(
                "UPDATE threads SET resume_off = ?2 WHERE id = ?1 AND limit_resets_at IS NOT NULL",
                params![thread.to_string(), !on],
            )?;
            if n > 0 {
                corra_core::changes::note(c, corra_core::changes::ChangeKind::Thread, thread)?;
            }
            Ok(n)
        })
        .await?;
    if changed == 0 {
        anyhow::bail!("This thread isn't waiting for a usage limit to reset.");
    }
    hub.set_live_status(thread, json!({ "continue_off": !on }))
        .await;
    Ok(())
}

pub async fn planned_continue(hub: &Hub, thread: ThreadId) -> Option<i64> {
    continue_state(hub.db(), thread).await.map(|(at, _)| at)
}

pub fn continue_time(resets_at: i64) -> i64 {
    resets_at + AFTER_RESET_MS
}

async fn tries(hub: &Hub, thread: ThreadId) -> u32 {
    let found = hub
        .db()
        .read(move |c| {
            c.query_row(
                "SELECT resumes FROM threads WHERE id = ?1",
                [thread.to_string()],
                |r| r.get(0),
            )
            .optional()
        })
        .await;
    found
        .unwrap_or_else(|e| {
            tracing::warn!(%thread, "couldn't read how often the thread continued: {e:#}");
            None
        })
        .unwrap_or(0)
}

async fn set_tries(db: &Db, thread: ThreadId, n: u32) -> Result<()> {
    db.write(move |c| -> rusqlite::Result<()> {
        let changed = c.execute(
            "UPDATE threads SET resumes = ?2 WHERE id = ?1",
            params![thread.to_string(), n],
        )?;
        if changed > 0 {
            corra_core::changes::note(c, corra_core::changes::ChangeKind::Thread, thread)?;
        }
        Ok(())
    })
    .await
}

async fn add_try(db: &Db, thread: ThreadId) -> Result<()> {
    db.write(move |c| -> rusqlite::Result<()> {
        let changed = c.execute(
            "UPDATE threads SET resumes = resumes + 1 WHERE id = ?1",
            [thread.to_string()],
        )?;
        if changed > 0 {
            corra_core::changes::note(c, corra_core::changes::ChangeKind::Thread, thread)?;
        }
        Ok(())
    })
    .await
}

pub async fn reset_resumes(db: &Db, thread: ThreadId) {
    if let Err(e) = set_tries(db, thread, 0).await {
        tracing::warn!(%thread, "couldn't reset how often the thread continued: {e:#}");
    }
}

pub async fn continue_limited(hub: &HubRef, now: i64) -> Result<()> {
    let on = auto_resume(hub);
    let planned: Vec<ThreadId> = hub
        .db()
        .read(move |c| {
            c.prepare("SELECT id FROM threads WHERE limit_resets_at IS NOT NULL")?
                .query_map([], |r| Ok(uuid(r.get(0)?)))?
                .collect()
        })
        .await?;
    for thread in planned {
        let Some(at) = planned_continue(hub, thread).await else {
            continue;
        };
        if !on {
            cancel_continue(hub, thread).await;
            continue;
        }
        if continue_time(at) > now {
            continue;
        }
        let off = take_continue(hub.db(), thread, Some(at)).await?;
        if off.is_some() {
            hub.set_live_status(thread, json!({ "continue_at": 0, "continue_off": false }))
                .await;
        }
        if off != Some(false) {
            continue;
        }
        let Some(t) = hub.db().thread(thread).await? else {
            continue;
        };
        if t.hidden_at.is_some()
            || t.settled_at.is_some()
            || t.status == ThreadStatus::Waiting
            || hub.busy(thread).await
        {
            continue;
        }
        add_try(hub.db(), thread).await?;
        tracing::info!(%thread, "the usage limit reset, so the thread continues");
        let input = vec![InputPart::Text {
            text: CONTINUE.into(),
        }];
        if let Err(e) = hub.send(thread, input, None, false).await {
            tracing::warn!(%thread, "couldn't continue after the usage limit: {e:#}");
            if tries(hub, thread).await < MAX_TRIES {
                set_continue(hub.db(), thread, Some(at), None).await?;
            }
        }
    }
    Ok(())
}

pub use corra_core::notes::{COMPACT, CONTINUE};
const QUIET_FOR: std::time::Duration = std::time::Duration::from_secs(15 * 60);

fn cache_ttl(agent: AgentKind, saved: &[String]) -> Option<i64> {
    let c = agent.harness().compaction;
    c.command.as_ref()?;
    let has = |k: &str| saved.iter().any(|n| n == k);
    let first = agent.logins().first().copied().unwrap_or_default();
    let key_only = first.first().is_some_and(|plan| !has(plan.key))
        && first.iter().skip(1).any(|k| has(k.key));
    let minutes = if key_only {
        c.key_cache_minutes?
    } else {
        c.cache_minutes?
    };
    Some(i64::from(minutes) * 60 * 1000)
}

fn due_to_compact(used_at: i64, ttl: i64, now: i64) -> bool {
    let (lead, min_left) = if ttl <= 10 * 60 * 1000 {
        (90_000, 15_000)
    } else {
        (12 * 60 * 1000, 30_000)
    };
    now >= used_at + ttl - lead && now <= used_at + ttl - min_left
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CacheUse {
    pub tokens: u64,
    pub at: i64,
    pub tried: bool,
}

fn row_cache_use(r: &rusqlite::Row) -> rusqlite::Result<CacheUse> {
    Ok(CacheUse {
        tokens: r.get::<_, i64>(0)? as u64,
        at: r.get(1)?,
        tried: r.get(2)?,
    })
}

pub async fn cache_use(hub: &Hub, thread: ThreadId) -> Option<CacheUse> {
    let found = hub.db().read(move |c| {
        c.query_row(
            "SELECT cache_tokens, cache_at, cache_tried FROM threads WHERE id = ?1 AND cache_tokens IS NOT NULL",
            [thread.to_string()],
            row_cache_use,
        )
        .optional()
    }).await;
    found.unwrap_or_else(|e| {
        tracing::warn!(%thread, "couldn't read the thread's cache use: {e:#}");
        None
    })
}

async fn save_cache_use(hub: &Hub, thread: ThreadId, c: CacheUse) {
    let saved = hub
        .db()
        .write(move |conn| -> rusqlite::Result<()> {
            let changed = conn.execute(
                "UPDATE threads SET cache_tokens = ?2, cache_at = ?3, cache_tried = ?4 WHERE id = ?1",
                params![thread.to_string(), c.tokens as i64, c.at, c.tried],
            )?;
            if changed > 0 {
                corra_core::changes::note(
                    conn,
                    corra_core::changes::ChangeKind::Thread,
                    thread,
                )?;
            }
            Ok(())
        })
        .await;
    if let Err(e) = saved {
        tracing::warn!(%thread, "couldn't record the thread's cache use: {e:#}");
    }
}

async fn mark_compacted(hub: &Hub, thread: ThreadId, only_as: Option<CacheUse>) -> bool {
    let marked = hub
        .db()
        .write(move |conn| -> rusqlite::Result<usize> {
            let n = conn.execute(
                "UPDATE threads SET cache_tried = 1 WHERE id = ?1 AND cache_tokens IS NOT NULL AND cache_tried = 0
                   AND (?2 IS NULL OR cache_tokens = ?2 AND cache_at = ?3)",
                params![
                    thread.to_string(),
                    only_as.map(|c| c.tokens as i64),
                    only_as.map(|c| c.at)
                ],
            )?;
            if n > 0 {
                corra_core::changes::note(
                    conn,
                    corra_core::changes::ChangeKind::Thread,
                    thread,
                )?;
            }
            Ok(n)
        })
        .await;
    match marked {
        Ok(n) => n > 0,
        Err(e) => {
            tracing::warn!(%thread, "couldn't record the thread's cache use: {e:#}");
            false
        }
    }
}

async fn claim_compaction(hub: &Hub, thread: ThreadId, c: CacheUse) -> bool {
    mark_compacted(hub, thread, Some(c)).await
}

pub async fn note_compacted(hub: &Hub, thread: ThreadId) {
    mark_compacted(hub, thread, None).await;
}

pub async fn note_cache_use(hub: &Hub, thread: ThreadId, tokens: u64, at: i64) {
    save_cache_use(
        hub,
        thread,
        CacheUse {
            tokens,
            at,
            tried: false,
        },
    )
    .await;
}

pub fn quiet_turn(hub: &Hub, thread: ThreadId) {
    hub.mark_quiet_turn(thread);
}

pub fn is_quiet_turn(hub: &Hub, thread: ThreadId) -> bool {
    hub.quiet_turn(thread, QUIET_FOR, false)
}

pub fn take_quiet_turn(hub: &Hub, thread: ThreadId) -> bool {
    hub.quiet_turn(thread, QUIET_FOR, true)
}

pub async fn compact_idle(hub: &HubRef, now: i64) -> Result<()> {
    let settings = hub.settings();
    if !settings.compact_idle {
        return Ok(());
    }
    let over = settings.compact_over;
    let cached: Vec<(ThreadId, String, CacheUse)> = hub.db().read(move |c| {
        c.prepare(
            "SELECT cache_tokens, cache_at, cache_tried, id, agent FROM threads WHERE cache_tokens IS NOT NULL AND NOT cache_tried AND NOT nested AND cache_tokens >= ?1
               AND NOT EXISTS (SELECT 1 FROM unsaid WHERE unsaid.thread = threads.id AND unsaid.agent IS NOT NULL)",
        )?
        .query_map([over as i64], |r| Ok((uuid(r.get(3)?), r.get(4)?, row_cache_use(r)?)))?
        .collect()
    }).await?;
    if cached.is_empty() {
        return Ok(());
    }
    let saved = hub.secrets().names().await.unwrap_or_default();
    for (thread, agent, mut c) in cached {
        let Some(agent) = AgentKind::parse(&agent) else {
            continue;
        };
        let (Some(command), Some(ttl)) =
            (agent.harness().compaction.command, cache_ttl(agent, &saved))
        else {
            continue;
        };
        if !due_to_compact(c.at, ttl, now) {
            continue;
        }
        let Some(t) = hub.db().thread(thread).await? else {
            continue;
        };
        if t.hidden_at.is_some()
            || t.settled_at.is_some()
            || crate::usage::blocked(hub, &t, now).await
            || t.status != ThreadStatus::Idle
            || t.machine.is_some_and(|m| hub.runner_behind(m))
            || !hub.queued(thread).await.is_empty()
            || planned_continue(hub, thread).await.is_some()
            || hub.offline_computer(thread).await?.is_some()
        {
            continue;
        }
        if !claim_compaction(hub, thread, c).await {
            continue;
        }
        c.tried = true;
        tracing::info!(%thread, tokens = c.tokens, "compacting an idle thread before its cache expires");
        quiet_turn(hub, thread);
        if let Some(m) = t.machine
            && !hub.runner_connected(m)
        {
            hub.woke_to_compact(m);
        }
        hub.hub_notice(
            thread,
            NoticeLevel::Info,
            format!(
                "Compacting this idle thread before its prompt cache expires: it holds {}k tokens, over the {}k set in Settings › Threads.",
                c.tokens / 1000,
                over / 1000
            ),
        )
        .await;
        let sent = hub
            .send(thread, vec![InputPart::Text { text: command }], None, false)
            .await;
        if let Err(e) = sent {
            tracing::warn!(%thread, "couldn't compact an idle thread: {e:#}");
            take_quiet_turn(hub, thread);
            if let Some(m) = t.machine {
                hub.used_beyond_compacting(m);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use corra_proto::app::{AutoCompact, SettingChange};

    async fn hub_with_laptops() -> (tempfile::TempDir, HubRef, MachineId, MachineId) {
        let dir = tempfile::tempdir().unwrap();
        let built = crate::build(crate::Options {
            data: dir.path().to_path_buf(),
            public_url: "http://127.0.0.1:1".into(),
            dev_no_auth: true,
            storage: None,
        })
        .await
        .unwrap();
        let hub = built.state.hub;
        let laptop = async |use_hub_logins: bool| {
            let machine = hub
                .db()
                .insert_machine(crate::db::NewMachine {
                    name: "laptop".into(),
                    provider: EXISTING_PROVIDER.into(),
                    project: None,
                    size: String::new(),
                    disk_gb: None,
                    token_hash: new_id().to_string(),
                    provider_ref: None,
                    status: corra_proto::MachineStatus::Connected,
                    kind: None,
                })
                .await
                .unwrap()
                .id;
            if use_hub_logins {
                let mut prefs = hub.machine_prefs(machine).await;
                prefs.use_hub_logins = true;
                hub.set_machine_prefs(machine, prefs).await.unwrap();
            }
            machine
        };
        let (on, off) = (laptop(true).await, laptop(false).await);
        (dir, hub, on, off)
    }

    async fn set(hub: &HubRef, secrets: &[(&str, &str)]) {
        for (name, value) in secrets {
            hub.secrets().set(name, value).await.unwrap();
        }
    }

    async fn env(hub: &HubRef, agent: AgentKind, machine: MachineId) -> Vec<(String, String)> {
        let mut e = hub.agent_env_for_machine(agent, machine).await.unwrap();
        e.sort();
        e
    }

    fn pair(k: &str, v: &str) -> (String, String) {
        (k.to_string(), v.to_string())
    }

    #[tokio::test]
    async fn a_personal_machine_gets_the_hubs_sign_ins_only_once_it_asks_for_them() {
        let (_dir, hub, on, off) = hub_with_laptops().await;
        set(
            &hub,
            &[
                ("claude.token", "hub-claude"),
                ("gemini.api_key", "hub-gemini"),
            ],
        )
        .await;
        let tokens = AutoCompact::Tokens(500_000);
        hub.change_setting(SettingChange::AutoCompactWindow(tokens))
            .await
            .unwrap();
        let compact = pair(corra_proto::AUTO_COMPACT_VAR, "500000");
        for agent in [AgentKind::Claude, AgentKind::Antigravity] {
            assert_eq!(env(&hub, agent, off).await, std::slice::from_ref(&compact));
        }
        let claude = env(&hub, AgentKind::Claude, on).await;
        assert!(claude.contains(&pair("CLAUDE_CODE_OAUTH_TOKEN", "hub-claude")));
        assert!(claude.contains(&compact));
        assert_eq!(
            env(&hub, AgentKind::Antigravity, on).await,
            [compact, pair("GEMINI_API_KEY", "hub-gemini")]
        );
    }

    #[tokio::test]
    async fn each_agent_gets_only_the_keys_its_providers_read() {
        let (_dir, hub, on, off) = hub_with_laptops().await;
        set(
            &hub,
            &[
                ("openai.api_key", " sk-openai\n"),
                ("anthropic.api_key", "sk-ant"),
                ("gemini.api_key", "gem"),
                ("opencode.api_key", ""),
            ],
        )
        .await;
        let openai = pair("OPENAI_API_KEY", "sk-openai");
        let anthropic = pair("ANTHROPIC_API_KEY", "sk-ant");
        assert_eq!(
            env(&hub, AgentKind::Codex, on).await,
            std::slice::from_ref(&openai)
        );
        assert_eq!(
            env(&hub, AgentKind::Claude, on).await,
            std::slice::from_ref(&anthropic)
        );
        assert_eq!(
            env(&hub, AgentKind::Opencode, on).await,
            [anthropic, pair("GEMINI_API_KEY", "gem"), openai]
        );
        for agent in [AgentKind::Codex, AgentKind::Opencode] {
            assert!(env(&hub, agent, off).await.is_empty());
        }
    }
}
