use corra_proto::*;
use serde_json::Value;

use super::turns::{background, finish_open_turn, mode_told};
use super::{AgentMeta, BackgroundTask, Compacting, State, UNENDED_TURN};
use crate::agents::SessionCtx;
use crate::agents::session::{AboutAgent, Lasts, ModelSwitch};

const WAKES_EARLY_MS: i64 = 5_000;

pub(super) fn effort_name(id: &str) -> String {
    if id == "xhigh" {
        return "xHigh".into();
    }
    let mut c = id.chars();
    c.next()
        .map(|f| {
            f.to_uppercase()
                .chain(c.flat_map(char::to_lowercase))
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn models_of(reply: &Value) -> Vec<Choice> {
    reply["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["value"].as_str()?.to_string();
            let efforts: Vec<Choice> = m["supportedEffortLevels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|_| m["supportsEffort"] != false)
                .filter_map(|e| e.as_str())
                .map(|e| Choice {
                    id: e.to_string(),
                    name: effort_name(e),
                    ..Default::default()
                })
                .collect();
            Some(Choice {
                name: m["displayName"].as_str().unwrap_or(&id).to_string(),
                id,
                hint: m["description"].as_str().map(String::from),
                efforts: (!efforts.is_empty()).then_some(efforts),
                resolved_model: m["resolvedModel"].as_str().map(String::from),
                supports_auto_mode: m["supportsAutoMode"].as_bool(),
                ..Default::default()
            })
        })
        .collect()
}

pub(super) fn on_system(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    match msg["subtype"].as_str().unwrap_or("") {
        "init" => on_init(ctx, st, msg),
        "status" => on_status(ctx, st, msg),
        "compact_boundary" => on_compact_boundary(ctx, st, msg),
        "model_refusal_fallback" => on_model_fallback(ctx, st, msg),
        "api_retry" => on_api_retry(ctx, msg),
        "task_started" => on_task_started(ctx, st, msg),
        "background_tasks_changed" => on_tasks_changed(ctx, st, msg),
        "task_progress" => on_task_progress(ctx, st, msg),
        "task_updated" => on_task_updated(ctx, st, msg),
        "task_notification" => on_task_notification(ctx, st, msg),
        _ => {}
    }
}

fn on_init(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    mode_told(ctx, st, &msg["permissionMode"]);
    let id = msg["session_id"].as_str().unwrap_or_default().to_string();
    if st.session_announced && id == st.session_id {
        return;
    }
    st.session_announced = true;
    if !id.is_empty() {
        st.session_id = id;
    }
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    };
    let session = Event::Session {
        session_id: st.session_id.clone(),
        model: msg["model"].as_str().map(String::from),
        cwd: msg["cwd"].as_str().unwrap_or_default().to_string(),
        tools: strings(&msg["tools"]),
        slash_commands: strings(&msg["slash_commands"]),
        permission_mode: msg["permissionMode"].as_str().map(|told| {
            match st.settings.permission_mode.as_deref() {
                Some(ours) if super::own_mode(ours) == told => ours.to_string(),
                _ => told.to_string(),
            }
        }),
        models: st.models.clone(),
        efforts: vec![],
        modes: vec![],
        harness: Some(Box::new(HarnessInfo::of(AgentKind::Claude))),
        version: None,
    };
    st.session = Some(session.clone());
    ctx.out.event(session);
}

fn on_model_fallback(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    let (Some(from), Some(to)) = (
        msg["original_model"].as_str(),
        msg["fallback_model"].as_str(),
    ) else {
        return;
    };
    let one_reply = msg["scope"] == "local";
    let category = msg["api_refusal_category"].as_str();
    let category = category.map(|c| format!(" ({c})")).unwrap_or_default();
    ctx.out.model_switched(&ModelSwitch {
        agent: AgentKind::Claude,
        from: &model_name(from),
        to: &model_name(to),
        why: &format!("after a safety filter stopped a reply{category}"),
        told: msg["api_refusal_explanation"].as_str().unwrap_or_default(),
        lasts: if one_reply {
            Lasts::OneReply
        } else {
            Lasts::ThisThread
        },
    });
    if one_reply {
        return;
    }
    let runs = |c: &&Choice| c.id == to || c.resolved_model.as_deref() == Some(to);
    let listed = st.models.iter().filter(|c| c.id != "default").find(runs);
    let id = match listed {
        Some(c) => c.id.clone(),
        None => {
            let before = corra_proto::settings::model_of(Some(from), &st.models);
            let choice = Choice {
                id: to.to_string(),
                name: model_name(to),
                hint: None,
                resolved_model: Some(to.to_string()),
                ..before.cloned().unwrap_or_default()
            };
            st.models.push(choice);
            to.to_string()
        }
    };
    if let Some(Event::Session { model, models, .. }) = &mut st.session {
        *model = Some(to.to_string());
        models.clone_from(&st.models);
    }
    if let Some(session) = st.session.clone() {
        ctx.out.event(session);
    }
    let settings = AgentSettings {
        model: Some(id),
        ..Default::default()
    };
    st.settings.merge(&settings);
    ctx.out.event(Event::SettingsChanged { settings });
}

fn model_name(id: &str) -> String {
    let id = id.split('[').next().unwrap_or(id);
    let Some(rest) = id.strip_prefix("claude-") else {
        return id.to_string();
    };
    let mut parts = rest.split('-');
    let family = effort_name(parts.next().unwrap_or_default());
    let version: Vec<&str> = parts.take_while(|p| p.len() < 8).collect();
    format!("{family} {}", version.join(".")).trim().to_string()
}

fn on_status(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    mode_told(ctx, st, &msg["permissionMode"]);
    if msg["status"] == "compacting" {
        if st.compaction.as_ref().is_none_or(|c| c.done) {
            begin_compaction(ctx, st, msg);
        }
    } else if msg["compact_result"] == "failed"
        && let Some(c) = st.compaction.take_if(|c| !c.done)
        && !st.interrupting
    {
        let error = msg["compact_error"]
            .as_str()
            .filter(|e| !e.is_empty())
            .unwrap_or("Claude Code couldn't compact the conversation.");
        show_compaction(ctx, &c, None, Some(error.to_string()));
    }
}

fn on_compact_boundary(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    let meta = &msg["compact_metadata"];
    if st.compaction.as_ref().is_none_or(|c| c.done) {
        begin_compaction(ctx, st, msg);
    }
    if let Some(c) = st.compaction.as_mut() {
        c.trigger = meta["trigger"].as_str().map(String::from);
        c.pre_tokens = meta["pre_tokens"].as_u64();
        c.duration_ms = meta["duration_ms"]
            .as_u64()
            .or_else(|| Some(c.began.elapsed().as_millis() as u64));
        c.done = true;
    }
    if let Some(c) = &st.compaction {
        show_compaction(ctx, c, None, None);
    }
    if let Some(after) = meta["post_tokens"].as_u64() {
        st.context_used = Some(after);
        ctx.out.context(after, st.context_window);
    }
}

fn on_api_retry(ctx: &SessionCtx, msg: &Value) {
    let attempt = msg["attempt"].as_u64().unwrap_or(0);
    let max = msg["max_retries"].as_u64().unwrap_or(0);
    if attempt == 2 {
        ctx.out.notice(
            NoticeLevel::Warning,
            format!("Anthropic's API keeps failing. Claude Code retries up to {max} times."),
        );
    }
}

fn on_task_started(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    let id = msg["task_id"].as_str().unwrap_or_default().to_string();
    if let Some(tool) = msg["tool_use_id"].as_str() {
        st.task_ids.insert(tool.to_string(), id.clone());
    }
    let listed = st.running_tasks.contains(&id);
    if msg["task_type"] == "local_agent"
        && let Some(tool) = msg["tool_use_id"].as_str()
    {
        let turn = st
            .tools
            .get(tool)
            .map(|t| t.turn.clone())
            .or_else(|| st.turns.open_or_last())
            .unwrap_or_default();
        let m = st.agents.entry(tool.to_string()).or_default();
        if m.turn.is_empty() {
            m.turn = turn;
        }
        m.background = msg["is_backgrounded"] != false;
        if let Some(k) = msg["subagent_type"].as_str() {
            m.kind = Some(k.to_string());
        }
        show_agent(ctx, st, tool, true);
    }
    let owner = msg["parent_task_id"].as_str().and_then(|p| {
        st.background_tasks
            .values()
            .find(|t| t.id == p)
            .map(|t| t.turn.clone())
    });
    if msg["is_backgrounded"] == false {
        st.foreground_tasks.insert(id.clone());
    }
    let turn = owner.clone().or_else(|| {
        (msg["is_backgrounded"] != false)
            .then(|| st.turns.open_or_last())
            .flatten()
    });
    if let (Some(tool), Some(turn)) = (msg["tool_use_id"].as_str(), turn) {
        st.background_tasks.insert(
            tool.to_string(),
            BackgroundTask {
                id,
                turn,
                kind: msg["task_type"].as_str().unwrap_or_default().to_string(),
                description: msg["description"].as_str().unwrap_or_default().to_string(),
            },
        );
    }
    if listed {
        running_agents(ctx, st);
    }
}

fn on_tasks_changed(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    let tasks = msg["tasks"].as_array().cloned().unwrap_or_default();
    st.running_tasks = tasks
        .iter()
        .filter_map(|t| t["task_id"].as_str().map(String::from))
        .collect();
    st.working = tasks
        .iter()
        .filter(|t| is_agent(t["task_type"].as_str().unwrap_or_default()))
        .count() as u32;
    st.commands = tasks.len() as u32 - st.working;
    if st.running_tasks.is_empty() {
        st.background_said = None;
        background(ctx, 0);
    }
    running_agents(ctx, st);
}

fn on_task_progress(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    if let Some(tool) = msg["tool_use_id"].as_str()
        && let Some(m) = st.agents.get_mut(tool)
    {
        agent_usage(m, &msg["usage"]);
        show_agent(ctx, st, tool, false);
    }
}

fn on_task_updated(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    let task = msg["task_id"].as_str().unwrap_or_default();
    if msg["patch"]["is_backgrounded"] == true
        && let Some(tool) = st
            .task_ids
            .iter()
            .find(|(_, id)| id.as_str() == task)
            .map(|(tool, _)| tool.clone())
        && let Some(m) = st.agents.get_mut(&tool)
    {
        m.background = true;
        show_agent(ctx, st, &tool, true);
    }
}

fn on_task_notification(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    let task = msg["task_id"].as_str().unwrap_or_default();
    let tool = msg["tool_use_id"].as_str().map(String::from);
    if let Some(t) = &tool
        && let Some(m) = st.agents.get_mut(t)
    {
        agent_usage(m, &msg["usage"]);
        show_agent(ctx, st, t, true);
        st.agents.remove(t);
    }
    let info = tool.as_ref().and_then(|t| st.background_tasks.remove(t));
    if st.foreground_tasks.remove(task) {
        return;
    }
    let summary = msg["summary"].as_str().unwrap_or_default();
    let status = msg["status"].as_str().unwrap_or("completed");
    st.background_said = None;
    background(ctx, 0);
    let text = if summary.starts_with("Background ") {
        summary.to_string()
    } else if summary.is_empty() {
        format!("Background agent {status}.")
    } else {
        format!("Background agent {status}: {summary}")
    };
    let item = Item {
        id: format!("task:{task}"),
        parent: tool,
        body: ItemBody::TaskResult {
            status: status.to_string(),
            summary: (!summary.is_empty()).then(|| summary.to_string()),
            text,
        },
    };
    if !st.turns.is_open() {
        st.wake_causes
            .push(wake_cause(info.as_ref(), summary, status));
    }
    if let Some(turn) = info.map(|t| t.turn).or_else(|| st.turns.open_or_last()) {
        ctx.out.event(Event::ItemCompleted { turn, item });
    }
}

pub(super) fn agent_usage(m: &mut AgentMeta, u: &Value) {
    if let Some(n) = u["total_tokens"].as_u64() {
        m.tokens = Some(n);
    }
    if let Some(n) = u["tool_uses"].as_u64() {
        m.tool_uses = Some(n);
    }
    if let Some(n) = u["duration_ms"].as_u64() {
        m.duration_ms = Some(n);
    }
}

pub(super) fn agent_result(ctx: &SessionCtx, st: &mut State, tool: &str, turn: &str, r: &Value) {
    if !r.is_object() {
        return;
    }
    let m = st.agents.entry(tool.to_string()).or_default();
    if m.turn.is_empty() {
        m.turn = turn.to_string();
    }
    if let Some(x) = r["resolvedModel"].as_str() {
        m.model = Some(x.to_string());
    }
    if let Some(x) = r["agentType"].as_str() {
        m.kind = Some(x.to_string());
    }
    let done = match r["status"].as_str() {
        Some("async_launched") => {
            m.background = true;
            false
        }
        Some("completed") => {
            m.background = false;
            m.tokens = r["totalTokens"].as_u64().or(m.tokens);
            m.tool_uses = r["totalToolUseCount"].as_u64().or(m.tool_uses);
            m.duration_ms = r["totalDurationMs"].as_u64().or(m.duration_ms);
            true
        }
        _ => false,
    };
    show_agent(ctx, st, tool, true);
    if done {
        st.agents.remove(tool);
    }
}

pub(super) fn show_agent(ctx: &SessionCtx, st: &mut State, tool: &str, now: bool) {
    let Some(m) = st.agents.get_mut(tool) else {
        return;
    };
    if m.turn.is_empty()
        || (!now
            && m.shown
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(15)))
    {
        return;
    }
    m.shown = Some(std::time::Instant::now());
    let about = AboutAgent {
        background: m.background,
        model: m.model.clone(),
        kind: m.kind.clone(),
        tokens: m.tokens,
        tool_uses: m.tool_uses,
        duration_ms: m.duration_ms,
    };
    ctx.out.about_agent(&m.turn, tool, about);
}

pub(super) fn begin_compaction(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    let Some(turn) = st.turns.open_or_last() else {
        return;
    };
    let c = Compacting {
        id: format!(
            "compact:{}",
            msg["uuid"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| now_ms().to_string())
        ),
        turn,
        began: std::time::Instant::now(),
        trigger: None,
        pre_tokens: None,
        duration_ms: None,
        done: false,
    };
    ctx.out.event(Event::ItemStarted {
        turn: c.turn.clone(),
        item: compaction_item(&c, None, None),
    });
    st.compaction = Some(c);
}

pub(super) fn compaction_item(
    c: &Compacting,
    post_tokens: Option<u64>,
    error: Option<String>,
) -> Item {
    Item {
        id: c.id.clone(),
        parent: None,
        body: ItemBody::Compaction {
            trigger: c.trigger.clone(),
            pre_tokens: c.pre_tokens,
            post_tokens,
            duration_ms: c.duration_ms.or_else(|| {
                error
                    .is_some()
                    .then(|| c.began.elapsed().as_millis() as u64)
            }),
            error,
        },
    }
}

pub(super) fn show_compaction(
    ctx: &SessionCtx,
    c: &Compacting,
    post_tokens: Option<u64>,
    error: Option<String>,
) {
    ctx.out.event(Event::ItemCompleted {
        turn: c.turn.clone(),
        item: compaction_item(c, post_tokens, error),
    });
}

pub(super) fn window_known(ctx: &SessionCtx, st: &mut State, window: Option<u64>) {
    let Some(window) = window.filter(|w| Some(*w) != st.context_window) else {
        return;
    };
    st.context_window = Some(window);
    if let Some(used) = st.context_used {
        ctx.out.context(used, Some(window));
    }
}

pub(super) fn context_seen(ctx: &SessionCtx, st: &mut State, used: u64) {
    st.context_used = Some(used);
    ctx.out.context(used, st.context_window);
    if let Some(c) = st.compaction.take_if(|c| c.done) {
        show_compaction(ctx, &c, Some(used), None);
    }
}

pub(super) fn wakes_later(ctx: &SessionCtx, st: &mut State, id: &str, input: &Value, set: &Value) {
    let wait = set["clampedDelaySeconds"].as_i64();
    st.wakeup = wait.filter(|_| input["stop"] != true).map(|s| {
        let now = now_ms();
        BackgroundWork {
            id: id.to_string(),
            kind: WorkKind::Wait,
            label: input["reason"].as_str().map(String::from),
            since: Some(now),
            until: Some(now + s * 1000),
        }
    });
    running_agents(ctx, st);
}

pub(super) fn woke(ctx: &SessionCtx, st: &mut State) {
    let due = |w: &mut BackgroundWork| w.until.is_none_or(|at| at <= now_ms() + WAKES_EARLY_MS);
    if st.wakeup.take_if(due).is_some() {
        running_agents(ctx, st);
    }
}

pub(super) fn running_agents(ctx: &SessionCtx, st: &State) {
    let tools: Vec<String> = st
        .running_tasks
        .iter()
        .filter_map(|id| {
            st.task_ids
                .iter()
                .find(|(_, t)| *t == id)
                .map(|(tool, _)| tool.clone())
        })
        .collect();
    let work = tools
        .iter()
        .map(|tool| {
            let task = st.background_tasks.get(tool);
            let agent = match task {
                Some(t) => is_agent(&t.kind),
                None => st.agents.contains_key(tool),
            };
            BackgroundWork {
                id: tool.clone(),
                kind: if agent {
                    WorkKind::Agent
                } else {
                    WorkKind::Command
                },
                label: task
                    .map(|t| t.description.clone())
                    .filter(|d| !d.is_empty()),
                since: None,
                until: None,
            }
        })
        .chain(st.wakeup.clone())
        .collect();
    let tools = tools
        .into_iter()
        .chain(st.wakeup.iter().map(|w| w.id.clone()))
        .collect();
    ctx.out.event(Event::Status {
        context: None,
        background: None,
        agents: Some(tools),
        working: Some(st.working),
        commands: Some(st.commands),
        work: Some(work),
        starting: None,
    });
}

pub(super) fn is_agent(task_type: &str) -> bool {
    task_type.contains("agent") || task_type.contains("workflow")
}

pub(super) fn wake_cause(task: Option<&BackgroundTask>, summary: &str, status: &str) -> String {
    let what = match task {
        Some(t) if t.kind == "local_agent" && !t.description.is_empty() => {
            return format!(
                "Background agent {}: {}",
                match status {
                    "completed" => "finished",
                    "stopped" | "killed" => "stopped",
                    other => other,
                },
                t.description
            );
        }
        Some(t) if t.kind == "local_agent" => "agent",
        Some(t) if t.kind == "local_bash" => "command",
        _ => "task",
    };
    if summary.starts_with("Background ") {
        summary.to_string()
    } else {
        format!("Background {what} {status}.")
    }
}

pub(super) fn drop_queued(ctx: &SessionCtx, st: &mut State, id: &str) {
    let Some(i) = st.queued_turns.iter().position(|(t, _)| t == id) else {
        return;
    };
    st.queued_turns.remove(i);
    ctx.out.unread(id);
}

pub(super) fn on_lifecycle(ctx: &SessionCtx, st: &mut State, msg: &Value) {
    let ours = st.user_turn && st.turns.open().map(String::as_str) == msg["command_uuid"].as_str();
    if !ours {
        let id = msg["command_uuid"].as_str().unwrap_or_default();
        match msg["state"].as_str().unwrap_or("") {
            "cancelled" => drop_queued(ctx, st, id),
            "started" => {
                st.taken.insert(id.to_string());
            }
            "completed" => {
                st.ran.insert(id.to_string());
            }
            _ => {}
        }
        return;
    }
    match msg["state"].as_str().unwrap_or("") {
        "started" => st.turn_began = true,
        "cancelled" if !st.turn_began => {
            finish_open_turn(ctx, st, TurnOutcome::Interrupted, None);
            ctx.out.status(ThreadStatus::Idle);
        }
        state @ ("completed" | "cancelled") => {
            let outcome = if state == "completed" {
                TurnOutcome::Completed
            } else {
                TurnOutcome::Interrupted
            };
            st.ended = Some((
                st.turns.open().cloned().unwrap_or_default(),
                outcome,
                tokio::time::Instant::now() + UNENDED_TURN,
            ));
        }
        _ => {}
    }
}
