use anyhow::Result;
use corra_proto::*;
use rusqlite::{OptionalExtension, params};
use serde_json::json;

use crate::db::Db;
use crate::hub::{Hub, HubRef};
use corra_core::uuid;

pub const CONTINUE: &str = "Your usage limit has reset. Continue where you left off.";
const AFTER_RESET_MS: i64 = 60 * 1000;
const MAX_TRIES: u32 = 2;

pub fn auto_resume(hub: &Hub) -> bool {
    hub.settings().auto_resume
}

async fn set_continue(db: &Db, thread: ThreadId, resets_at: Option<i64>) -> Result<()> {
    db.write(move |c| -> rusqlite::Result<()> {
        let n = c.execute(
            "UPDATE threads SET limit_resets_at = ?2, resume_off = 0 WHERE id = ?1",
            params![thread.to_string(), resets_at],
        )?;
        if n > 0 {
            corra_core::changes::note(c, corra_core::changes::ChangeKind::Thread, thread)?;
        }
        Ok(())
    })
    .await
}

pub async fn plan_continue(hub: &Hub, thread: ThreadId, resets_at: i64) {
    if resets_at > now_ms() && tries(hub, thread).await < MAX_TRIES && auto_resume(hub) {
        if let Err(e) = set_continue(hub.db(), thread, Some(resets_at)).await {
            tracing::warn!(%thread, "couldn't plan to continue after the usage limit: {e:#}");
            return;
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

async fn note_resume(hub: &Hub, agent: AgentKind, thread: ThreadId, now: i64) {
    if let Err(e) = hub.db().note_resume(agent, thread, now).await {
        tracing::warn!(%thread, "couldn't keep the thread's resume in the limit history: {e:#}");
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
        note_resume(hub, t.agent, thread, now).await;
        hub.send(
            thread,
            vec![InputPart::Text {
                text: CONTINUE.into(),
            }],
            None,
            false,
        )
        .await?;
    }
    Ok(())
}

pub const COMPACT: &str = "/compact";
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
            "SELECT cache_tokens, cache_at, cache_tried, id, agent FROM threads WHERE cache_tokens IS NOT NULL AND NOT cache_tried AND cache_tokens >= ?1",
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
                "Compacting this idle thread before its prompt cache expires: it holds {}k tokens, over the {}k set in Settings → Agents.",
                c.tokens / 1000,
                over / 1000
            ),
        )
        .await;
        hub.send(thread, vec![InputPart::Text { text: command }], None, false)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use corra_proto::app::{AutoCompact, SettingChange};

    #[tokio::test]
    async fn the_auto_compact_setting_reaches_each_agent_that_can_follow_it() {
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
        let given = |hub: &HubRef, agent: AgentKind| {
            let hub = hub.clone();
            async move { hub.agent_env_for_machine(agent, new_id()).await.unwrap() }
        };
        let compact = |v: &str| vec![(corra_proto::AUTO_COMPACT_VAR.to_string(), v.to_string())];

        assert!(given(&hub, AgentKind::Claude).await.is_empty());

        hub.change_setting(SettingChange::AutoCompactWindow(AutoCompact::Tokens(
            600_000,
        )))
        .await
        .unwrap();
        assert_eq!(given(&hub, AgentKind::Claude).await, compact("600000"));
        assert_eq!(given(&hub, AgentKind::Codex).await, compact("600000"));
        assert!(given(&hub, AgentKind::Opencode).await.is_empty());
        assert!(given(&hub, AgentKind::Antigravity).await.is_empty());

        hub.change_setting(SettingChange::AutoCompactWindow(AutoCompact::Off))
            .await
            .unwrap();
        assert_eq!(given(&hub, AgentKind::Claude).await, compact("off"));
        assert_eq!(given(&hub, AgentKind::Opencode).await, compact("off"));
        assert!(given(&hub, AgentKind::Codex).await.is_empty());

        hub.change_setting(SettingChange::AutoCompactWindow(AutoCompact::Auto))
            .await
            .unwrap();
        assert!(given(&hub, AgentKind::Claude).await.is_empty());
    }

    #[tokio::test]
    async fn personal_machine_gates_all_agent_keys_while_keeping_auto_compact() {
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

        hub.secrets()
            .set("claude.token", "hub-claude")
            .await
            .unwrap();
        hub.secrets()
            .set("gemini.api_key", "hub-gemini")
            .await
            .unwrap();
        hub.change_setting(SettingChange::AutoCompactWindow(AutoCompact::Tokens(
            500_000,
        )))
        .await
        .unwrap();

        let machine = hub
            .db()
            .insert_machine(crate::db::NewMachine {
                name: "laptop".into(),
                provider: "existing".into(),
                project: None,
                size: String::new(),
                disk_gb: None,
                token_hash: "tok".into(),
                provider_ref: None,
                status: corra_proto::MachineStatus::Connected,
                kind: None,
            })
            .await
            .unwrap();

        let claude_off = hub
            .agent_env_for_machine(AgentKind::Claude, machine.id)
            .await
            .unwrap();
        assert_eq!(
            claude_off,
            vec![(
                corra_proto::AUTO_COMPACT_VAR.to_string(),
                "500000".to_string()
            )]
        );
        let agy_off = hub
            .agent_env_for_machine(AgentKind::Antigravity, machine.id)
            .await
            .unwrap();
        assert!(agy_off.is_empty());

        let mut prefs = hub.machine_prefs(machine.id).await;
        prefs.use_hub_logins = true;
        hub.set_machine_prefs(machine.id, prefs).await.unwrap();

        let claude_on = hub
            .agent_env_for_machine(AgentKind::Claude, machine.id)
            .await
            .unwrap();
        assert!(
            claude_on
                .iter()
                .any(|(k, v)| k == "CLAUDE_CODE_OAUTH_TOKEN" && v == "hub-claude")
        );
        assert!(
            claude_on
                .iter()
                .any(|(k, v)| k == corra_proto::AUTO_COMPACT_VAR && v == "500000")
        );
        let agy_on = hub
            .agent_env_for_machine(AgentKind::Antigravity, machine.id)
            .await
            .unwrap();
        assert_eq!(
            agy_on,
            vec![("GEMINI_API_KEY".to_string(), "hub-gemini".to_string())]
        );
    }

    #[tokio::test]
    async fn codex_and_opencode_get_the_hub_keys_their_providers_read() {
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
        let laptop = |use_hub_logins: bool| {
            let hub = hub.clone();
            async move {
                let machine = hub
                    .db()
                    .insert_machine(crate::db::NewMachine {
                        name: "laptop".into(),
                        provider: "existing".into(),
                        project: None,
                        size: String::new(),
                        disk_gb: None,
                        token_hash: new_id().to_string(),
                        provider_ref: None,
                        status: corra_proto::MachineStatus::Connected,
                        kind: None,
                    })
                    .await
                    .unwrap();
                let mut prefs = hub.machine_prefs(machine.id).await;
                prefs.use_hub_logins = use_hub_logins;
                hub.set_machine_prefs(machine.id, prefs).await.unwrap();
                machine.id
            }
        };
        let (on, off) = (laptop(true).await, laptop(false).await);
        let env = async |agent| {
            let mut e = hub.agent_env_for_machine(agent, on).await.unwrap();
            e.sort();
            e
        };
        let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
        assert!(env(AgentKind::Codex).await.is_empty());
        assert!(env(AgentKind::Opencode).await.is_empty());

        hub.secrets()
            .set("openai.api_key", " sk-openai\n")
            .await
            .unwrap();
        hub.secrets()
            .set("anthropic.api_key", "sk-ant")
            .await
            .unwrap();
        hub.secrets().set("gemini.api_key", "gem").await.unwrap();
        hub.secrets().set("opencode.api_key", "").await.unwrap();
        assert_eq!(
            env(AgentKind::Codex).await,
            [pair("OPENAI_API_KEY", "sk-openai")]
        );
        assert_eq!(
            env(AgentKind::Opencode).await,
            [
                pair("ANTHROPIC_API_KEY", "sk-ant"),
                pair("GEMINI_API_KEY", "gem"),
                pair("OPENAI_API_KEY", "sk-openai"),
            ]
        );
        assert_eq!(
            env(AgentKind::Claude).await,
            [pair("ANTHROPIC_API_KEY", "sk-ant")]
        );

        hub.secrets().set("opencode.api_key", "zen").await.unwrap();
        assert!(
            env(AgentKind::Opencode)
                .await
                .contains(&pair("OPENCODE_API_KEY", "zen"))
        );

        for agent in [AgentKind::Codex, AgentKind::Opencode] {
            assert!(
                hub.agent_env_for_machine(agent, off)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }
}
