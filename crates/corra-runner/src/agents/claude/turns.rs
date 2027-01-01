use anyhow::Result;
use corra_proto::*;
use serde_json::{Value, json};

use super::system::{window_known, woke};
use super::{Proc, State, ToolInfo};
use crate::agents::session::{self};
use crate::agents::{Message, SessionCtx};

pub(super) async fn apply_settings(
    ctx: &SessionCtx,
    st: &mut State,
    proc: &mut Proc,
    s: AgentSettings,
) -> Result<()> {
    let mut changed = AgentSettings::default();
    if s.model.is_some() && s.model != st.settings.model {
        proc.control(json!({ "subtype": "set_model", "model": s.model }))
            .await?;
        changed.model = s.model.clone();
    }
    if let Some(mode) = &s.permission_mode
        && s.permission_mode != st.settings.permission_mode
    {
        let ask = json!({ "subtype": "set_permission_mode", "mode": super::own_mode(mode) });
        let id = proc.control(ask).await?;
        st.mode_asks.insert(id, mode.clone());
        changed.permission_mode = s.permission_mode.clone();
    }
    if s.effort.is_some() && s.effort != st.settings.effort {
        proc.control(
            json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": s.effort } }),
        )
        .await?;
        changed.effort = s.effort.clone();
    }
    if changed != AgentSettings::default() {
        st.settings.merge(&changed);
        ctx.out.event(Event::SettingsChanged { settings: changed });
        super::control::answer_unasked(ctx, st, proc).await?;
    }
    Ok(())
}

pub(super) fn on_mode_reply(ctx: &SessionCtx, st: &mut State, asked: String, reply: &Value) {
    if reply["subtype"] == "error" {
        let modes = HarnessInfo::of(AgentKind::Claude).modes;
        let named = |id: &str| {
            let mode = modes.iter().find(|m| m.id == id);
            mode.map_or_else(|| id.to_string(), |m| m.name.clone())
        };
        ctx.out.notice(
            NoticeLevel::Warning,
            format!(
                "Claude Code refused {} and stays in {}: {}",
                named(&asked),
                named(&st.mode),
                reply["error"].as_str().unwrap_or("it gave no reason")
            ),
        );
    } else {
        let told = reply["response"]["mode"].as_str();
        st.mode = match told.filter(|m| *m != super::own_mode(&asked)) {
            Some(other) => other.to_string(),
            None => asked,
        };
    }
    show_mode(ctx, st);
}

pub(super) fn mode_told(ctx: &SessionCtx, st: &mut State, told: &Value) {
    let Some(told) = told.as_str() else { return };
    if !st.mode_asks.is_empty() || super::own_mode(&st.mode) == told {
        return;
    }
    if super::refused_mode(Some(told)).is_some() {
        tracing::warn!("Claude Code is in a permission mode Corra doesn't know: {told}");
        return;
    }
    st.mode = told.to_string();
    show_mode(ctx, st);
}

fn show_mode(ctx: &SessionCtx, st: &mut State) {
    if !st.mode_asks.is_empty() || st.settings.permission_mode.as_ref() == Some(&st.mode) {
        return;
    }
    let settings = AgentSettings {
        permission_mode: Some(st.mode.clone()),
        ..Default::default()
    };
    st.settings.merge(&settings);
    ctx.out.event(Event::SettingsChanged { settings });
}

pub(super) async fn send_user(
    ctx: &SessionCtx,
    st: &mut State,
    proc: &mut Proc,
    msg: Message,
) -> Result<()> {
    let Message {
        id: turn,
        input,
        note,
    } = msg;
    let content = session::content(
        note.as_deref(),
        &input,
        &crate::images::Shelf::here(),
        |i, shelf| {
            let data = session::image_data(i, shelf)?;
            Ok(json!({
                "type": "image",
                "source": { "type": "base64", "media_type": i.media_type, "data": data }
            }))
        },
    );
    proc.write(&json!({
        "type": "user",
        "uuid": turn,
        "message": { "role": "user", "content": content },
        "parent_tool_use_id": null,
        "session_id": st.session_id,
    }))
    .await?;
    match st.turns.open().cloned() {
        None => start_turn(ctx, st, turn, input),
        Some(running) if running == turn => {}
        Some(running) => {
            ctx.out.user_message(&running, &turn, input.clone());
            st.queued_turns.push_back((turn, input));
        }
    }
    Ok(())
}

pub(super) fn start_turn(ctx: &SessionCtx, st: &mut State, turn: String, input: Vec<InputPart>) {
    st.interrupting = false;
    st.user_turn = true;
    st.turn_began = false;
    st.wake_causes.clear();
    st.api_error = None;
    st.turns.start(&ctx.out, turn, input, &st.settings);
}

pub(super) fn finish_open_turn(
    ctx: &SessionCtx,
    st: &mut State,
    outcome: TurnOutcome,
    error: Option<String>,
) {
    if let Some(turn) = st.turns.open()
        && st.user_turn
        && st.knows_lifecycle
        && !st.turn_began
    {
        ctx.out.unread(turn);
    }
    if st.turns.is_open() {
        close_running_tools(ctx, st);
        st.compaction.take_if(|c| !c.done);
        let (error, resets_at) = match st.api_error.take() {
            Some((kind, text)) if outcome == TurnOutcome::Failed => {
                (Some(text), limit_reset(st, &kind))
            }
            _ => (error, None),
        };
        st.turns
            .end(&ctx.out, outcome, None, error, st.anchor.clone(), resets_at);
    }
    while let Some((turn, _)) = st.queued_turns.pop_front() {
        if !st.taken.contains(&turn) && !st.ran.contains(&turn) {
            ctx.out.unread(&turn);
        }
    }
}

pub(super) fn limit_reset(st: &State, kind: &str) -> Option<i64> {
    let limited = matches!(kind, "rate_limit" | "usage_limit_reached");
    st.limit_resets.filter(|_| limited)
}

pub(super) fn close_running_tools(ctx: &SessionCtx, st: &mut State) {
    let running = &st.background_tasks;
    let ended: Vec<(String, ToolInfo)> = st
        .tools
        .extract_if(|_, t| !t.parent.as_ref().is_some_and(|p| running.contains_key(p)))
        .collect();
    close_tools(ctx, ended);
}

pub(super) fn close_tools(ctx: &SessionCtx, tools: impl IntoIterator<Item = (String, ToolInfo)>) {
    for (id, t) in tools {
        ctx.out.event(Event::ItemCompleted {
            turn: t.turn,
            item: Item {
                id,
                parent: t.parent,
                body: tool_body(&t.name, t.input, None, ToolStatus::Failed),
            },
        });
    }
}

pub(super) fn current_turn(ctx: &SessionCtx, st: &mut State) -> String {
    if let Some(turn) = st.turns.open() {
        return turn.clone();
    }
    st.interrupting = false;
    st.user_turn = false;
    st.turn_began = true;
    woke(ctx, st);
    let causes = std::mem::take(&mut st.wake_causes);
    st.turns.wake(
        &ctx.out,
        &st.settings,
        (!causes.is_empty()).then(|| causes.join("\n")),
    )
}

pub(super) fn turn_for(ctx: &SessionCtx, st: &mut State, parent: &Option<String>) -> String {
    let home = parent
        .as_ref()
        .and_then(|p| st.background_tasks.get(p))
        .map(|t| t.turn.clone());
    if !st.turns.is_open()
        && parent.is_some()
        && let Some(last) = home.clone().or_else(|| st.turns.last().cloned())
    {
        if st
            .background_said
            .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(5))
        {
            st.background_said = Some(std::time::Instant::now());
            background(ctx, now_ms());
        }
        return last;
    }
    if let Some(home) = home {
        return home;
    }
    current_turn(ctx, st)
}

pub(super) fn background(ctx: &SessionCtx, at: i64) {
    ctx.out.event(Event::Status {
        context: None,
        background: Some(at),
        agents: None,
        working: None,
        commands: None,
        work: None,
        starting: None,
    });
}

pub(super) fn model_usage(v: &Value) -> Vec<ModelUsage> {
    let mut out: Vec<ModelUsage> = v
        .as_object()
        .into_iter()
        .flatten()
        .map(|(model, u)| {
            let n = |k: &str| u[k].as_u64().unwrap_or(0);
            ModelUsage {
                model: model.clone(),
                input_tokens: n("inputTokens"),
                output_tokens: n("outputTokens"),
                cache_read_tokens: n("cacheReadInputTokens"),
                cache_write_tokens: n("cacheCreationInputTokens"),
                cost_usd: u["costUSD"].as_f64(),
                reasoning_tokens: None,
            }
        })
        .collect();
    out.sort_by(|a, b| a.model.cmp(&b.model));
    out
}

pub(super) fn tool_body(
    name: &str,
    input: Value,
    output: Option<ToolOutput>,
    status: ToolStatus,
) -> ItemBody {
    ItemBody::ToolCall {
        name: canonical_tool_name(name),
        subagent: Subagent::of_agent_call(name, &input).map(Box::new),
        input,
        output,
        status,
    }
}

pub(super) fn on_result(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    if let Some(models) = msg["modelUsage"].as_object()
        && let Some(w) = models
            .values()
            .filter_map(|m| m["contextWindow"].as_u64())
            .max()
    {
        window_known(ctx, st, Some(w));
    }
    let users: Vec<&str> = msg["user_message_uuids"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    st.ran.extend(users.iter().map(|u| u.to_string()));
    if st.user_turn
        && msg["origin"]["kind"] == "task-notification"
        && msg["num_turns"].as_u64() == Some(0)
    {
        unclaimed(st, msg);
        return;
    }
    let stopped = st.interrupting
        && msg["terminal_reason"]
            .as_str()
            .is_some_and(|r| r.starts_with("aborted"));
    let passed_over = st.queued_turns.iter().any(|(t, _)| st.ran.contains(t));
    if st.knows_users
        && st.user_turn
        && !stopped
        && !passed_over
        && st
            .turns
            .open()
            .is_some_and(|t| !users.contains(&t.as_str()))
    {
        st.streams.clear();
        st.message_blocks.clear();
        unclaimed(st, msg);
        return;
    }
    st.interrupting = false;
    if !st.turns.is_open() {
        unclaimed(st, msg);
        return;
    }
    close_running_tools(ctx, st);
    st.streams.clear();
    st.message_blocks.clear();
    let usage = match st.unclaimed_usage.take() {
        Some(earlier) => session::add_usage(earlier, turn_usage(msg)),
        None => turn_usage(msg),
    };
    let subtype = msg["subtype"].as_str().unwrap_or("");
    let is_error = msg["is_error"].as_bool().unwrap_or(false);
    let terminal = msg["terminal_reason"].as_str().unwrap_or("");
    let api_error = st.api_error.take();
    let mut resets_at = None;
    let (outcome, error) = if subtype == "success" && !is_error {
        (TurnOutcome::Completed, None)
    } else if terminal.starts_with("aborted") {
        (TurnOutcome::Interrupted, None)
    } else {
        let text = msg["result"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| msg["errors"][0].as_str().map(String::from))
            .or_else(|| api_error.as_ref().map(|(_, t)| t.clone()))
            .unwrap_or_else(|| subtype.to_string());
        let kind = msg["api_error"]
            .as_str()
            .map(String::from)
            .or_else(|| api_error.map(|(k, _)| k))
            .unwrap_or_default();
        resets_at = limit_reset(st, &kind);
        st.turns.session_lost = msg["startup_failure_reason"] == "resume_target_not_found";
        let text = if st.turns.session_lost {
            format!(
                "Claude Code couldn't open this thread's saved conversation ({text}). Try again, or start a fresh thread to go on without it."
            )
        } else if super::sign_in::uses_own_login(ctx)
            && corra_proto::turn_error::needs_sign_in(&text)
        {
            super::sign_in::refused();
            st.signed_out = true;
            super::sign_in::REFUSED.to_string()
        } else {
            text
        };
        (TurnOutcome::Failed, Some(text))
    };
    st.turns.end(
        &ctx.out,
        outcome,
        Some(usage),
        error,
        st.anchor.clone(),
        resets_at,
    );
    next_or_idle(ctx, st, outcome);
}

pub(super) fn unclaimed(st: &mut State, msg: &Value) {
    let usage = turn_usage(msg);
    st.unclaimed_usage = Some(match st.unclaimed_usage.take() {
        Some(earlier) => session::add_usage(earlier, usage),
        None => usage,
    });
}

pub(super) fn turn_usage(msg: &Value) -> Usage {
    let u = &msg["usage"];
    let cost = msg["model_usage_since_last_result"].as_object().map(|m| {
        m.values()
            .filter_map(|v| v["costUSD"].as_f64())
            .sum::<f64>()
    });
    Usage {
        input_tokens: u["input_tokens"].as_u64().unwrap_or(0),
        output_tokens: u["output_tokens"].as_u64().unwrap_or(0),
        cache_read_tokens: u["cache_read_input_tokens"].as_u64().unwrap_or(0),
        cache_write_tokens: u["cache_creation_input_tokens"].as_u64().unwrap_or(0),
        cost_usd: cost,
        duration_ms: msg["duration_ms"].as_u64(),
        reasoning_tokens: None,
        models: model_usage(&msg["model_usage_since_last_result"]),
    }
}

pub(super) fn next_or_idle(ctx: &SessionCtx, st: &mut State, outcome: TurnOutcome) {
    while st
        .queued_turns
        .front()
        .is_some_and(|(t, _)| st.ran.contains(t))
    {
        st.queued_turns.pop_front();
    }
    if let Some((turn, input)) = st.queued_turns.pop_front() {
        start_turn(ctx, st, turn, input);
    } else {
        let status = if outcome == TurnOutcome::Failed {
            ThreadStatus::Error
        } else {
            ThreadStatus::Idle
        };
        ctx.out.status(status);
    }
}
