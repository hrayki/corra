use corra_proto::*;
use serde_json::{Value, json};

use super::agent::Retry;
use super::children::{adopt, child_spent, child_state, close_child_text};
use super::compaction::{context_now, on_compaction};
use super::left::{Left, over, row};
use super::script::show_script_calls;
use super::tools::{
    SCRIPT, Tool, exit_code, mcp_args, object_or_empty, only_adds, output_text, tool_input,
    tool_view,
};
use super::turn::{close_slot, close_text, current, rearm_wake, show_todos};
use super::{AcpAgent, PLAN, Slot, State, announce, prompt_usage};
use crate::agents::session::{add_usage, with_exit_code};
use crate::agents::{SessionCtx, pictures};

const QUIET_RETRIES: u64 = 3;
const QUIET_WAIT: i64 = 10;
const LONG_WAIT: i64 = 60;

fn add_session_cost(st: &mut State, u: &Value) {
    if !st.agent.trusts_session_cost() {
        return;
    }
    let Some(spent) = u["cost"]["amount"]
        .as_f64()
        .filter(|a| a.is_finite() && *a >= 0.0 && u["cost"]["currency"] == "USD")
    else {
        return;
    };
    if let Some(before) = st.session_cost.replace(spent)
        && spent > before
    {
        let turn = st.turn_usage.get_or_insert_default();
        turn.cost_usd = Some(turn.cost_usd.unwrap_or(0.0) + (spent - before));
    }
}

pub(super) fn on_update(ctx: &SessionCtx, st: &mut State, u: &Value) {
    match u["sessionUpdate"].as_str().unwrap_or("") {
        "agent_message_chunk" => on_chunk(ctx, st, u, false),
        "agent_thought_chunk" => on_chunk(ctx, st, u, true),
        "tool_call" | "tool_call_update" if is_step_call(st, u) => on_steps(ctx, st, u),
        "tool_call" => on_tool_call(ctx, st, u),
        "tool_call_update" => on_tool_update(ctx, st, u),
        "plan" => {
            close_text(ctx, st);
            show_todos(ctx, st, plan_todos(u));
        }
        "usage_update" => {
            st.saw_usage = true;
            let spent = st.agent.spent_so_far(u);
            st.model_spoke |= spent > st.spent_by_turn;
            st.spent_by_turn = spent.max(st.spent_by_turn);
            st.reply_open = false;
            rearm_wake(st);
            if let Some(used) = u["used"].as_u64() {
                ctx.out.context(used, u["size"].as_u64());
                context_now(ctx, st, used);
            }
            if u["usage"].is_object() {
                let so_far = st.turn_usage.take().unwrap_or_default();
                let more = prompt_usage(st.agent, &u["usage"]);
                st.turn_usage = Some(add_usage(so_far, more));
            }
            add_session_cost(st, u);
        }
        "available_commands_update" => {
            st.slash = u["availableCommands"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["name"].as_str().map(String::from))
                .collect();
            announce(ctx, st);
        }
        "current_mode_update" => {
            let planned = st.choices.mode_now.as_deref() == Some(PLAN);
            let now = u["currentModeId"].as_str().map(String::from);
            if st.choices.mode_is(now.clone()) {
                if planned && let Some(mode) = now {
                    left_plan(ctx, st, &mode);
                }
                announce(ctx, st);
            }
        }
        "config_option_update" | "config_options_update" => {
            st.choices.read(u);
            announce(ctx, st);
        }
        "subagent_update" => on_subagent_update(ctx, st, u),
        "compaction_update" => {
            close_text(ctx, st);
            rearm_wake(st);
            on_compaction(ctx, st, u);
        }
        "session_info_update" => {
            on_retry(ctx, st, u);
            if let Some(title) = u["title"].as_str().filter(|t| !st.agent.untitled(t)) {
                ctx.out.title(title.trim());
            }
        }
        "commands_update" => commands_now(ctx, st, &u["background"]),
        "state_update" => {
            if let Some(list) = u["background"].as_array() {
                let work = list.iter().filter_map(|w| background_item(st, w)).collect();
                st.work.set(&ctx.out, work);
            }
        }
        _ => {}
    }
}

fn on_chunk(ctx: &SessionCtx, st: &mut State, u: &Value, thought: bool) {
    let Some(text) = u["content"]["text"].as_str().filter(|t| !t.is_empty()) else {
        return;
    };
    let message = u["messageId"].as_str().map(String::from);
    st.injected.said(message.as_deref());
    st.anchor = message.clone().or(st.anchor.take());
    if thought {
        close_slot(ctx, st, false);
        if st
            .thought
            .as_ref()
            .is_some_and(|slot| slot.message_id != message)
        {
            close_slot(ctx, st, true);
        }
    } else {
        close_slot(ctx, st, true);
        if st
            .text
            .as_ref()
            .is_some_and(|slot| slot.message_id != message)
        {
            close_slot(ctx, st, false);
        }
    }
    let turn = current(ctx, st);
    if !thought && st.text.is_none() {
        st.text = goes_on(ctx, st, &turn, message.as_deref());
    }
    let mark = if thought { "r" } else { "m" };
    let slot = if thought {
        &mut st.thought
    } else {
        &mut st.text
    };
    let open = slot.get_or_insert_with(|| {
        st.n += 1;
        Slot {
            id: format!("{turn}:{mark}{}", st.n),
            text: String::new(),
            message_id: message,
        }
    });
    open.text.push_str(text);
    if !thought && !st.model_spoke && st.agent.failure_in_reply(&open.text).is_some() {
        return;
    }
    let delta = if thought {
        Delta::Reasoning {
            text: text.to_string(),
        }
    } else {
        Delta::Text {
            text: text.to_string(),
        }
    };
    ctx.out.delta(turn, open.id.clone(), None, delta);
}

fn goes_on(ctx: &SessionCtx, st: &mut State, turn: &str, message: Option<&str>) -> Option<Slot> {
    let said = st.said.take_if(|slot| {
        message.is_some() && slot.message_id.as_deref() == message && slot.id.starts_with(turn)
    })?;
    ctx.out.started(
        turn.to_string(),
        Item {
            id: said.id.clone(),
            parent: None,
            body: ItemBody::AgentMessage {
                text: said.text.clone(),
            },
        },
    );
    Some(said)
}

fn is_step_call(st: &State, u: &Value) -> bool {
    st.agent.is_steps(u)
        || u["toolCallId"]
            .as_str()
            .is_some_and(|id| st.step_calls.contains(id))
}

fn on_steps(ctx: &SessionCtx, st: &mut State, u: &Value) {
    let id = u["toolCallId"].as_str().unwrap_or_default().to_string();
    if let Some(steps) = u["rawInput"]["steps"].as_array() {
        close_text(ctx, st);
        let todos = steps
            .iter()
            .map(|e| Todo {
                content: e["title"].as_str().unwrap_or_default().to_string(),
                status: match e["status"].as_str() {
                    Some("done" | "completed") => "completed",
                    Some(now @ ("in_progress" | "skipped" | "failed")) => now,
                    _ => "pending",
                }
                .to_string(),
                active_form: None,
            })
            .collect();
        show_todos(ctx, st, todos);
    }
    if matches!(u["status"].as_str(), Some("completed" | "failed")) {
        st.step_calls.remove(&id);
    } else {
        st.step_calls.insert(id);
    }
}

fn plan_todos(u: &Value) -> Vec<Todo> {
    u["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| Todo {
            content: e["content"].as_str().unwrap_or_default().to_string(),
            status: e["status"].as_str().unwrap_or("pending").to_string(),
            active_form: None,
        })
        .collect()
}

fn on_subagent_update(ctx: &SessionCtx, st: &mut State, u: &Value) {
    let Some(child) = u["sessionId"].as_str() else {
        return;
    };
    let title = u["title"].as_str().map(String::from);
    let description = u["description"].as_str().map(String::from);
    adopt(ctx, st, child, title, description);
    if let Some(state) = u.get("state").filter(|s| s.is_object()) {
        child_state(ctx, st, child, state);
    }
    if let Some(spent) = u.get("spent").filter(|s| s.is_object()) {
        child_spent(ctx, st, child, spent);
    }
}

fn on_tool_call(ctx: &SessionCtx, st: &mut State, u: &Value) {
    let Some(id) = u["toolCallId"].as_str() else {
        return;
    };
    close_text(ctx, st);
    st.last_reply = None;
    let turn = current(ctx, st);
    let kind = u["kind"].as_str().unwrap_or("").to_string();
    let (name, input, subagent) = tool_view(st, &kind, u);
    st.homes.insert(id.to_string(), turn.clone());
    if let Some(after) = st.agent.background_after(&input) {
        st.timers
            .push((tokio::time::Instant::now() + after, id.to_string()));
    }
    st.tools.insert(
        id.to_string(),
        Tool {
            kind,
            raw: u["name"].as_str().unwrap_or_default().to_string(),
            name: name.clone(),
            input: input.clone(),
            output: output_text(u),
            images: pictures::in_result(&u["content"]),
            subagent: subagent.clone(),
        },
    );
    ctx.out.started(
        turn.clone(),
        Item {
            id: id.to_string(),
            parent: None,
            body: ItemBody::ToolCall {
                name,
                input,
                output: None,
                status: ToolStatus::Running,
                subagent: subagent.clone().map(Box::new),
            },
        },
    );
    if let Some(sub) = subagent {
        start_subagent(ctx, st, id, sub);
    }
    start_wait(ctx, st, id, u);
    let status = u["status"].as_str().unwrap_or("pending");
    if matches!(status, "completed" | "failed") {
        complete_tool(ctx, st, &turn, id, status == "failed", exit_code(u));
    }
}

fn start_subagent(ctx: &SessionCtx, st: &mut State, id: &str, sub: Subagent) {
    st.subagents.insert(id.to_string(), sub.clone());
    if sub.background {
        st.work.add(
            &ctx.out,
            BackgroundWork {
                id: id.to_string(),
                kind: WorkKind::Agent,
                label: Some(sub.description.clone()),
                since: Some(now_ms()),
                until: None,
            },
        );
    }
    if let Some(w) = &st.watch {
        w.call(id, sub);
    }
}

fn start_wait(ctx: &SessionCtx, st: &mut State, id: &str, u: &Value) {
    let raw = u["name"].as_str().unwrap_or_default();
    let Some(wait) = st.agent.wait_of(raw, &u["rawInput"]) else {
        return;
    };
    let until = now_ms() + wait.as_millis() as i64;
    st.timers
        .push((tokio::time::Instant::now() + wait, id.to_string()));
    st.work.add(
        &ctx.out,
        BackgroundWork {
            id: id.to_string(),
            kind: WorkKind::Wait,
            label: u["rawInput"]["Prompt"].as_str().map(String::from),
            since: Some(now_ms()),
            until: Some(until),
        },
    );
}

fn on_tool_update(ctx: &SessionCtx, st: &mut State, u: &Value) {
    let Some(id) = u["toolCallId"].as_str() else {
        return;
    };
    if !st.tools.contains_key(id) {
        behind_update(ctx, st, id, u);
        return;
    }
    let turn = current(ctx, st);
    let agent = st.agent;
    let Some(t) = st.tools.get_mut(id) else {
        return;
    };
    let grew = merge_input(agent, t, u);
    let out = output_text(u);
    if !out.is_empty() {
        t.output = out;
    }
    let images = pictures::in_result(&u["content"]);
    if !images.is_empty() {
        t.images = images;
    }
    if t.name == "Edit" && only_adds(&t.input) {
        t.name = "Write".into();
    }
    let child = matches!(u["status"].as_str(), Some("completed"))
        .then(|| agent.backgrounded(u))
        .flatten()
        .filter(|_| t.subagent.is_some());
    let ended = matches!(u["status"].as_str(), Some("completed" | "failed"));
    let command = t.input["command"].as_str().map(String::from);
    let calls = if ended && t.name == SCRIPT {
        agent.script_calls(u)
    } else {
        vec![]
    };
    let sub = grew.then(|| refresh_subagent(agent, t)).flatten();
    if sub.is_some() || (grew && !ended && t.subagent.is_none()) {
        let item = Item {
            id: id.to_string(),
            parent: None,
            body: ItemBody::ToolCall {
                name: t.name.clone(),
                input: t.input.clone(),
                output: None,
                status: ToolStatus::Running,
                subagent: sub.clone().map(Box::new),
            },
        };
        if let Some(sub) = sub {
            st.subagents.insert(id.to_string(), sub);
        }
        let home = st.homes.get(id).cloned().unwrap_or_else(|| turn.clone());
        ctx.out.started(home, item);
    }
    if let Some(child) = child {
        send_to_background(ctx, st, id, &child);
    }
    match u["status"].as_str() {
        Some("completed") => complete_tool(ctx, st, &turn, id, false, exit_code(u)),
        Some("failed") => complete_tool(ctx, st, &turn, id, true, exit_code(u)),
        _ => {}
    }
    show_script_calls(ctx, st, id, calls);
    if ended && let Some(pid) = agent.left_running(u) {
        leave_running(ctx, st, id, command, pid);
    }
    rearm_wake(st);
}

fn behind_update(ctx: &SessionCtx, st: &mut State, id: &str, u: &Value) {
    let Some(row) = row(st, id) else {
        return;
    };
    let out = output_text(u);
    if !out.is_empty() {
        row.tool.output = out;
    }
    match u["status"].as_str() {
        Some("completed") => over(ctx, st, id, exit_code(u) != 0),
        Some("failed") => over(ctx, st, id, true),
        _ => {}
    }
}

fn merge_input(agent: &dyn AcpAgent, t: &mut Tool, u: &Value) -> bool {
    let kind = u["kind"].as_str().unwrap_or(&t.kind);
    let more = if t.name.contains('.') {
        mcp_args(agent, &t.raw, &u["rawInput"])
    } else if t.subagent.is_some() || agent.known_as(&t.raw).is_some() {
        object_or_empty(&u["rawInput"])
    } else {
        tool_input(kind, u)
    };
    let mut grew = false;
    if let Value::Object(more) = more
        && let Value::Object(have) = &mut t.input
    {
        for (k, v) in more {
            grew |= have.get(&k) != Some(&v);
            have.insert(k, v);
        }
    }
    grew
}

fn refresh_subagent(agent: &'static dyn AcpAgent, t: &mut Tool) -> Option<Subagent> {
    let old = t.subagent.as_ref()?;
    let sub = agent
        .subagent(&t.raw, &t.input)
        .map(|s| Subagent {
            session: old.session.clone(),
            background: old.background,
            ..s
        })
        .filter(|s| s != old)?;
    t.input["description"] = json!(sub.description);
    t.input["prompt"] = json!(sub.prompt);
    t.subagent = Some(sub.clone());
    Some(sub)
}

pub(super) fn send_to_background(ctx: &SessionCtx, st: &mut State, tool: &str, child: &str) {
    let Some(sub) = st.tools.get_mut(tool).and_then(|t| t.subagent.as_mut()) else {
        return;
    };
    sub.background = true;
    sub.session = Some(child.to_string());
    let sub = sub.clone();
    let label = Some(sub.description.clone());
    st.subagents.insert(tool.to_string(), sub);
    match st.children.get_mut(child) {
        Some(c) if c.anchor == tool => c.background = true,
        Some(_) => return,
        None => {
            st.waiting.insert(child.to_string(), tool.to_string());
        }
    }
    st.work.add(
        &ctx.out,
        BackgroundWork {
            id: tool.to_string(),
            kind: WorkKind::Agent,
            label,
            since: Some(now_ms()),
            until: None,
        },
    );
}

fn leave_running(ctx: &SessionCtx, st: &mut State, id: &str, command: Option<String>, pid: u32) {
    let Some(left) = Left::find(pid, &st.agent.left_env(&st.session)) else {
        return;
    };
    let tool = id.to_string();
    st.left.spawn(async move {
        left.ended().await;
        tool
    });
    st.work.add(
        &ctx.out,
        BackgroundWork {
            id: id.to_string(),
            kind: WorkKind::Command,
            label: command,
            since: Some(now_ms()),
            until: None,
        },
    );
}

fn on_retry(ctx: &SessionCtx, st: &mut State, u: &Value) {
    let (attempt, until, error) = match st.agent.retry(u) {
        None => return,
        Some(Retry::Over) => {
            st.retry_said = None;
            return;
        }
        Some(Retry::Waits {
            attempt,
            until,
            error,
        }) => (attempt, until, error),
    };
    let name = st.agent.kind().name();
    if let Some((said, text)) = retry_news(st.retry_said, name, attempt, until, &error) {
        st.retry_said = Some(said);
        ctx.out.notice(NoticeLevel::Warning, text);
    }
}

pub fn retry_news(
    said: Option<i64>,
    name: &str,
    attempt: u64,
    until: Option<i64>,
    error: &str,
) -> Option<(i64, String)> {
    let wait = until.map_or(0, |at| (at - now_ms()).max(0) / 1000);
    let news = match said {
        None => attempt > QUIET_RETRIES || wait >= QUIET_WAIT,
        Some(said) => wait >= LONG_WAIT && wait > said * 2,
    };
    if !news {
        return None;
    }
    let next = match wait {
        0..=1 => format!("{name} is trying again."),
        2..=119 => format!("{name} tries again in {wait} seconds."),
        _ => format!("{name} tries again in {} minutes.", (wait + 30) / 60),
    };
    let error = error.trim_end_matches('.');
    Some((
        wait,
        format!("The model's provider answered with an error: {error}. {next}"),
    ))
}

fn commands_now(ctx: &SessionCtx, st: &mut State, list: &Value) {
    let list = list.as_array().into_iter().flatten();
    let now: Vec<BackgroundWork> = list.filter_map(|w| background_item(st, w)).collect();
    for id in st.work.ids_of(WorkKind::Command) {
        if !now.iter().any(|w| w.id == id) {
            st.work.end(&ctx.out, &id);
        }
    }
    for w in now {
        if !st.work.has(&w.id, WorkKind::Command) {
            st.work.add(&ctx.out, w);
        }
    }
}

pub(super) fn background_item(st: &State, w: &Value) -> Option<BackgroundWork> {
    let (id, kind) = match w["type"].as_str()? {
        "subagent" => {
            let child = w["sessionId"].as_str()?;
            let anchor = st
                .children
                .get(child)
                .map(|c| c.anchor.clone())
                .unwrap_or_else(|| format!("subagent:{child}"));
            (anchor, WorkKind::Agent)
        }
        "tool_call" => (w["toolCallId"].as_str()?.to_string(), WorkKind::Command),
        "terminal" => (w["terminalId"].as_str()?.to_string(), WorkKind::Command),
        _ => return None,
    };
    let label = st
        .tools
        .get(&id)
        .map(|t| {
            t.input["command"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| t.name.clone())
        })
        .or_else(|| st.subagents.get(&id).map(|s| s.description.clone()))
        .or_else(|| w["title"].as_str().map(String::from));
    Some(BackgroundWork {
        id,
        kind,
        label,
        since: Some(now_ms()),
        until: None,
    })
}

pub(super) fn on_timers(ctx: &SessionCtx, st: &mut State) {
    let now = tokio::time::Instant::now();
    let due: Vec<String> = st
        .timers
        .iter()
        .filter(|(at, _)| *at <= now)
        .map(|(_, id)| id.clone())
        .collect();
    st.timers.retain(|(at, _)| *at > now);
    for id in due {
        if let Some(t) = st.tools.get(&id) {
            let label = t.input["command"]
                .as_str()
                .or_else(|| t.input["description"].as_str())
                .map(String::from);
            st.work.add(
                &ctx.out,
                BackgroundWork {
                    id,
                    kind: WorkKind::Command,
                    label,
                    since: Some(now_ms()),
                    until: None,
                },
            );
        } else if st.work.has(&id, WorkKind::Wait) {
            st.work.end(&ctx.out, &id);
        }
    }
}

fn left_plan(ctx: &SessionCtx, st: &mut State, mode: &str) {
    if !st.turns.is_open() || st.settings.permission_mode.as_deref() != Some(PLAN) {
        return;
    }
    let settings = AgentSettings {
        permission_mode: Some(st.choices.to_corra(mode)),
        ..Default::default()
    };
    st.settings.merge(&settings);
    ctx.out.event(Event::SettingsChanged { settings });
}

pub(super) fn complete_tool(
    ctx: &SessionCtx,
    st: &mut State,
    turn: &str,
    id: &str,
    failed: bool,
    exit: i64,
) {
    let Some(t) = st.tools.remove(id) else {
        return;
    };
    st.model_spoke = false;
    let failed = failed || exit != 0;
    let status = match failed {
        true if st.denied.remove(id) => ToolStatus::Denied,
        true => ToolStatus::Failed,
        false => ToolStatus::Completed,
    };
    for c in st.children.values_mut().filter(|c| c.anchor == id) {
        close_child_text(ctx, c);
    }
    st.timers.retain(|(_, t)| t != id);
    let turn = st
        .homes
        .get(id)
        .cloned()
        .unwrap_or_else(|| turn.to_string());
    let mut images = ctx.out.take_tool_image(&t.name, &t.input);
    if images.is_empty() {
        images = t.images;
        let named = st.agent.pictures_in(&t.output).into_iter();
        images.extend(named.map(|path| pictures::saved_at(&path)));
    }
    ctx.out.event(Event::ItemCompleted {
        turn,
        item: Item {
            id: id.to_string(),
            parent: None,
            body: ItemBody::ToolCall {
                name: t.name,
                input: t.input,
                output: Some(ToolOutput {
                    text: with_exit_code(t.output, exit),
                    is_error: failed,
                    images,
                    deferred: None,
                }),
                status,
                subagent: t.subagent.map(Box::new),
            },
        },
    });
    if st.work.has(id, WorkKind::Command) {
        st.work.end(&ctx.out, id);
    }
}
