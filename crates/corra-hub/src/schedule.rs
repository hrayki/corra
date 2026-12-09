use anyhow::Result;
use corra_proto::*;
use rusqlite::{OptionalExtension, params};
use serde_json::json;

use crate::db::{Db, uuid};
use crate::hub::{Hub, HubRef};

pub const CONTINUE: &str = "Your usage limit has reset. Continue where you left off.";
const AFTER_RESET_MS: i64 = 60 * 1000;
const MAX_TRIES: u32 = 2;

pub fn auto_resume(hub: &Hub) -> bool {
    hub.settings()["auto_resume"].as_bool().unwrap_or(true)
}

fn set_continue(db: &Db, thread: ThreadId, resets_at: Option<i64>) -> Result<()> {
    db.with(|c| {
        c.execute(
            "UPDATE threads SET limit_resets_at = ?2, resume_off = 0 WHERE id = ?1",
            params![thread.to_string(), resets_at],
        )
        .map(|_| ())
    })
}

pub fn plan_continue(hub: &Hub, thread: ThreadId, resets_at: i64) {
    if resets_at > now_ms() && tries(hub, thread) < MAX_TRIES && auto_resume(hub) {
        if let Err(e) = set_continue(&hub.db, thread, Some(resets_at)) {
            tracing::warn!(%thread, "couldn't plan to continue after the usage limit: {e:#}");
            return;
        }
        hub.set_live_status(
            thread,
            json!({ "continue_at": continue_time(resets_at), "continue_off": false }),
        );
    }
}

pub fn cancel_continue(hub: &Hub, thread: ThreadId) {
    if planned_continue(hub, thread).is_some() {
        if let Err(e) = set_continue(&hub.db, thread, None) {
            tracing::warn!(%thread, "couldn't cancel continuing after the usage limit: {e:#}");
            return;
        }
        hub.set_live_status(thread, json!({ "continue_at": 0, "continue_off": false }));
    }
}

fn continue_state(db: &Db, thread: ThreadId) -> Option<(i64, bool)> {
    let found = db.with(|c| {
        c.query_row(
            "SELECT limit_resets_at, resume_off FROM threads WHERE id = ?1 AND limit_resets_at IS NOT NULL",
            [thread.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
    });
    found.unwrap_or_else(|e| {
        tracing::warn!(%thread, "couldn't read the plan to continue: {e:#}");
        None
    })
}

pub fn resume_off(hub: &Hub, thread: ThreadId) -> bool {
    continue_state(&hub.db, thread).is_some_and(|(_, off)| off)
}

pub fn set_resume(hub: &Hub, thread: ThreadId, on: bool) -> Result<()> {
    let changed = hub.db.with(|c| {
        c.execute(
            "UPDATE threads SET resume_off = ?2 WHERE id = ?1 AND limit_resets_at IS NOT NULL",
            params![thread.to_string(), !on],
        )
    })?;
    if changed == 0 {
        anyhow::bail!("This thread isn't waiting for a usage limit to reset.");
    }
    hub.set_live_status(thread, json!({ "continue_off": !on }));
    Ok(())
}

pub fn planned_continue(hub: &Hub, thread: ThreadId) -> Option<i64> {
    continue_state(&hub.db, thread).map(|(at, _)| at)
}

pub fn continue_time(resets_at: i64) -> i64 {
    resets_at + AFTER_RESET_MS
}

fn tries(hub: &Hub, thread: ThreadId) -> u32 {
    let found = hub.db.with(|c| {
        c.query_row(
            "SELECT resumes FROM threads WHERE id = ?1",
            [thread.to_string()],
            |r| r.get(0),
        )
        .optional()
    });
    found
        .unwrap_or_else(|e| {
            tracing::warn!(%thread, "couldn't read how often the thread continued: {e:#}");
            None
        })
        .unwrap_or(0)
}

fn set_tries(db: &Db, thread: ThreadId, n: u32) -> Result<()> {
    db.with(|c| {
        c.execute(
            "UPDATE threads SET resumes = ?2 WHERE id = ?1",
            params![thread.to_string(), n],
        )
        .map(|_| ())
    })
}

pub fn reset_resumes(db: &Db, thread: ThreadId) {
    if let Err(e) = set_tries(db, thread, 0) {
        tracing::warn!(%thread, "couldn't reset how often the thread continued: {e:#}");
    }
}

pub async fn continue_limited(hub: &HubRef, now: i64) -> Result<()> {
    let on = auto_resume(hub);
    let planned: Vec<ThreadId> = hub.db.with(|c| {
        c.prepare("SELECT id FROM threads WHERE limit_resets_at IS NOT NULL")?
            .query_map([], |r| Ok(uuid(r.get(0)?)))?
            .collect()
    })?;
    for thread in planned {
        let Some(at) = planned_continue(hub, thread) else {
            continue;
        };
        if !on {
            cancel_continue(hub, thread);
            continue;
        }
        if continue_time(at) > now {
            continue;
        }
        let off = resume_off(hub, thread);
        cancel_continue(hub, thread);
        if off {
            continue;
        }
        let Some(t) = hub.db.thread(thread)? else {
            continue;
        };
        if t.hidden_at.is_some() || t.status == ThreadStatus::Waiting || hub.busy(thread) {
            continue;
        }
        set_tries(&hub.db, thread, tries(hub, thread) + 1)?;
        tracing::info!(%thread, "the usage limit reset, so the thread continues");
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
const DEFAULT_OVER: u64 = 200_000;
const MIN_AUTO_COMPACT_WINDOW: u64 = 100_000;
const QUIET_FOR: std::time::Duration = std::time::Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoCompactWindow {
    Auto,
    Off,
    Tokens(u64),
}

pub fn parse_auto_compact_window(v: &serde_json::Value) -> AutoCompactWindow {
    match v {
        serde_json::Value::Bool(false) => AutoCompactWindow::Off,
        serde_json::Value::Number(n) => match n.as_u64() {
            Some(tokens) if tokens >= MIN_AUTO_COMPACT_WINDOW => AutoCompactWindow::Tokens(tokens),
            _ => AutoCompactWindow::Auto,
        },
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.eq_ignore_ascii_case("off") || trimmed.eq_ignore_ascii_case("never") {
                return AutoCompactWindow::Off;
            }
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
                return AutoCompactWindow::Auto;
            }
            let cleaned: String = trimmed
                .chars()
                .filter(|c| !matches!(c, ',' | '_' | ' '))
                .collect();
            let lower = cleaned.to_ascii_lowercase();
            let parsed = if let Some(num) = lower.strip_suffix('k') {
                num.parse::<u64>().ok().and_then(|n| n.checked_mul(1_000))
            } else if let Some(num) = lower.strip_suffix('m') {
                num.parse::<u64>()
                    .ok()
                    .and_then(|n| n.checked_mul(1_000_000))
            } else {
                lower.parse::<u64>().ok()
            };
            match parsed {
                Some(tokens) if tokens >= MIN_AUTO_COMPACT_WINDOW => {
                    AutoCompactWindow::Tokens(tokens)
                }
                _ => AutoCompactWindow::Auto,
            }
        }
        _ => AutoCompactWindow::Auto,
    }
}

pub fn auto_compact_window(hub: &Hub) -> AutoCompactWindow {
    parse_auto_compact_window(&hub.settings()["auto_compact_window"])
}

pub fn compact_idle_enabled(hub: &Hub) -> bool {
    match &hub.settings()["compact_idle"] {
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::String(s) => s != "never",
        _ => true,
    }
}

pub fn compact_over(hub: &Hub) -> u64 {
    let v = &hub.settings()["compact_over"];
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_OVER)
}

pub fn cache_ttl(hub: &Hub) -> i64 {
    let has = |k: &str| hub.secrets.get(k).ok().flatten().is_some();
    if !has("claude.token") && has("anthropic.api_key") {
        5 * 60 * 1000
    } else {
        60 * 60 * 1000
    }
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

pub fn cache_use(hub: &Hub, thread: ThreadId) -> Option<CacheUse> {
    let found = hub.db.with(|c| {
        c.query_row(
            "SELECT cache_tokens, cache_at, cache_tried FROM threads WHERE id = ?1 AND cache_tokens IS NOT NULL",
            [thread.to_string()],
            row_cache_use,
        )
        .optional()
    });
    found.unwrap_or_else(|e| {
        tracing::warn!(%thread, "couldn't read the thread's cache use: {e:#}");
        None
    })
}

fn save_cache_use(hub: &Hub, thread: ThreadId, c: CacheUse) {
    let saved = hub.db.with(|conn| {
        conn.execute(
            "UPDATE threads SET cache_tokens = ?2, cache_at = ?3, cache_tried = ?4 WHERE id = ?1",
            params![thread.to_string(), c.tokens as i64, c.at, c.tried],
        )
    });
    if let Err(e) = saved {
        tracing::warn!(%thread, "couldn't record the thread's cache use: {e:#}");
    }
}

pub fn note_cache_use(hub: &Hub, thread: ThreadId, tokens: u64, at: i64) {
    save_cache_use(
        hub,
        thread,
        CacheUse {
            tokens,
            at,
            tried: false,
        },
    );
}

pub fn quiet_turn(hub: &Hub, thread: ThreadId) {
    hub.quiet_turns
        .lock()
        .unwrap()
        .insert(thread, std::time::Instant::now());
}

pub fn is_quiet_turn(hub: &Hub, thread: ThreadId) -> bool {
    hub.quiet_turns
        .lock()
        .unwrap()
        .get(&thread)
        .is_some_and(|at| at.elapsed() < QUIET_FOR)
}

pub fn take_quiet_turn(hub: &Hub, thread: ThreadId) -> bool {
    hub.quiet_turns
        .lock()
        .unwrap()
        .remove(&thread)
        .is_some_and(|at| at.elapsed() < QUIET_FOR)
}

pub async fn compact_idle(hub: &HubRef, now: i64) -> Result<()> {
    if !compact_idle_enabled(hub) {
        return Ok(());
    }
    let ttl = cache_ttl(hub);
    let (lead, min_left) = if ttl <= 10 * 60 * 1000 {
        (90_000, 15_000)
    } else {
        (12 * 60 * 1000, 30_000)
    };
    let over = compact_over(hub);
    if crate::usage::blocked(hub, AgentKind::Claude, now) {
        return Ok(());
    }
    let cached: Vec<(ThreadId, CacheUse)> = hub.db.with(|c| {
        c.prepare(
            "SELECT cache_tokens, cache_at, cache_tried, id FROM threads WHERE cache_tokens IS NOT NULL",
        )?
        .query_map([], |r| Ok((uuid(r.get(3)?), row_cache_use(r)?)))?
        .collect()
    })?;
    for (thread, mut c) in cached {
        if c.tried || c.tokens < over || now < c.at + ttl - lead || now > c.at + ttl - min_left {
            continue;
        }
        let Some(t) = hub.db.thread(thread)? else {
            continue;
        };
        if t.hidden_at.is_some()
            || t.agent != AgentKind::Claude
            || t.status != ThreadStatus::Idle
            || !hub.queued(thread).is_empty()
            || planned_continue(hub, thread).is_some()
        {
            continue;
        }
        c.tried = true;
        save_cache_use(hub, thread, c);
        tracing::info!(%thread, tokens = c.tokens, "compacting an idle thread before its cache expires");
        quiet_turn(hub, thread);
        if let Some(m) = t.machine
            && !hub.runner_connected(m)
        {
            hub.compact_woke.lock().unwrap().insert(m);
        }
        hub.send(
            thread,
            vec![InputPart::Text {
                text: COMPACT.into(),
            }],
            None,
            false,
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_auto_compact_window_settings() {
        assert_eq!(
            parse_auto_compact_window(&json!(null)),
            AutoCompactWindow::Auto
        );
        assert_eq!(
            parse_auto_compact_window(&json!("auto")),
            AutoCompactWindow::Auto
        );
        assert_eq!(
            parse_auto_compact_window(&json!("off")),
            AutoCompactWindow::Off
        );
        assert_eq!(
            parse_auto_compact_window(&json!(false)),
            AutoCompactWindow::Off
        );
        assert_eq!(
            parse_auto_compact_window(&json!(400_000)),
            AutoCompactWindow::Tokens(400_000)
        );
        assert_eq!(
            parse_auto_compact_window(&json!("1m")),
            AutoCompactWindow::Tokens(1_000_000)
        );
        assert_eq!(
            parse_auto_compact_window(&json!("350k")),
            AutoCompactWindow::Tokens(350_000)
        );
        assert_eq!(
            parse_auto_compact_window(&json!("250,000")),
            AutoCompactWindow::Tokens(250_000)
        );
        assert_eq!(
            parse_auto_compact_window(&json!(50_000)),
            AutoCompactWindow::Auto
        );
        assert_eq!(
            parse_auto_compact_window(&json!("bogus")),
            AutoCompactWindow::Auto
        );
    }

    #[tokio::test]
    async fn claude_agent_env_reflects_auto_compact_window_setting() {
        let dir = tempfile::tempdir().unwrap();
        let built = crate::build(crate::Options {
            data: dir.path().to_path_buf(),
            public_url: "http://127.0.0.1:1".into(),
            dev_no_auth: true,
        })
        .unwrap();
        let hub = built.state.hub;

        assert!(hub.agent_env(AgentKind::Claude).unwrap().is_empty());

        hub.db
            .kv_set("settings", r#"{"auto_compact_window":600000}"#)
            .unwrap();
        assert_eq!(
            hub.agent_env(AgentKind::Claude).unwrap(),
            vec![(
                "CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_string(),
                "600000".to_string()
            )]
        );
        assert!(hub.agent_env(AgentKind::Antigravity).unwrap().is_empty());

        hub.db
            .kv_set("settings", r#"{"auto_compact_window":"off"}"#)
            .unwrap();
        assert_eq!(
            hub.agent_env(AgentKind::Claude).unwrap(),
            vec![("DISABLE_AUTO_COMPACT".to_string(), "1".to_string())]
        );

        hub.db
            .kv_set("settings", r#"{"auto_compact_window":"auto"}"#)
            .unwrap();
        assert!(hub.agent_env(AgentKind::Claude).unwrap().is_empty());
    }

    #[tokio::test]
    async fn personal_machine_gates_all_agent_keys_while_keeping_auto_compact() {
        let dir = tempfile::tempdir().unwrap();
        let built = crate::build(crate::Options {
            data: dir.path().to_path_buf(),
            public_url: "http://127.0.0.1:1".into(),
            dev_no_auth: true,
        })
        .unwrap();
        let hub = built.state.hub;

        hub.secrets.set("claude.token", "hub-claude").unwrap();
        hub.secrets.set("gemini.api_key", "hub-gemini").unwrap();
        hub.db
            .kv_set("settings", r#"{"auto_compact_window":500000}"#)
            .unwrap();

        let machine = hub
            .db
            .insert_machine(crate::db::NewMachine {
                name: "laptop".into(),
                provider: "existing".into(),
                project: None,
                size: String::new(),
                token_hash: "tok".into(),
                provider_ref: None,
                status: corra_proto::MachineStatus::Connected,
                kind: None,
            })
            .unwrap();

        let claude_off = hub
            .agent_env_for_machine(AgentKind::Claude, machine.id)
            .unwrap();
        assert_eq!(
            claude_off,
            vec![(
                "CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_string(),
                "500000".to_string()
            )]
        );
        let agy_off = hub
            .agent_env_for_machine(AgentKind::Antigravity, machine.id)
            .unwrap();
        assert!(agy_off.is_empty());

        let mut prefs = hub.machine_prefs(machine.id);
        prefs.use_hub_claude = true;
        hub.set_machine_prefs(machine.id, prefs).unwrap();

        let claude_on = hub
            .agent_env_for_machine(AgentKind::Claude, machine.id)
            .unwrap();
        assert!(
            claude_on
                .iter()
                .any(|(k, v)| k == "CLAUDE_CODE_OAUTH_TOKEN" && v == "hub-claude")
        );
        assert!(
            claude_on
                .iter()
                .any(|(k, v)| k == "CLAUDE_CODE_AUTO_COMPACT_WINDOW" && v == "500000")
        );
        let agy_on = hub
            .agent_env_for_machine(AgentKind::Antigravity, machine.id)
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
        })
        .unwrap();
        let hub = built.state.hub;
        let env = |agent| {
            let mut e = hub.agent_env(agent).unwrap();
            e.sort();
            e
        };
        let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
        assert!(env(AgentKind::Codex).is_empty());
        assert!(env(AgentKind::Opencode).is_empty());

        hub.secrets.set("openai.api_key", " sk-openai\n").unwrap();
        hub.secrets.set("anthropic.api_key", "sk-ant").unwrap();
        hub.secrets.set("gemini.api_key", "gem").unwrap();
        hub.secrets.set("openrouter.api_key", "sk-or").unwrap();
        hub.secrets.set("opencode.api_key", "").unwrap();
        assert_eq!(env(AgentKind::Codex), [pair("OPENAI_API_KEY", "sk-openai")]);
        assert_eq!(
            env(AgentKind::Opencode),
            [
                pair("ANTHROPIC_API_KEY", "sk-ant"),
                pair("GEMINI_API_KEY", "gem"),
                pair("OPENAI_API_KEY", "sk-openai"),
                pair("OPENROUTER_API_KEY", "sk-or"),
            ]
        );
        assert_eq!(
            env(AgentKind::Claude),
            [pair("ANTHROPIC_API_KEY", "sk-ant")]
        );

        hub.secrets.set("codex.access_token", "cat").unwrap();
        hub.secrets.set("opencode.api_key", "zen").unwrap();
        assert_eq!(env(AgentKind::Codex), [pair("CODEX_ACCESS_TOKEN", "cat")]);
        assert!(env(AgentKind::Opencode).contains(&pair("OPENCODE_API_KEY", "zen")));

        let machine = hub
            .db
            .insert_machine(crate::db::NewMachine {
                name: "laptop".into(),
                provider: "existing".into(),
                project: None,
                size: String::new(),
                token_hash: "tok".into(),
                provider_ref: None,
                status: corra_proto::MachineStatus::Connected,
                kind: None,
            })
            .unwrap();
        for agent in [AgentKind::Codex, AgentKind::Opencode] {
            assert!(
                hub.agent_env_for_machine(agent, machine.id)
                    .unwrap()
                    .is_empty()
            );
        }
    }
}
