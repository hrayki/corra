use anyhow::Result;
use corra_proto::*;
use serde_json::{Value, json};

use super::compaction::compacted_unsaid;
use super::left::{Row, Task, leave};
use super::{Acp, Slot, State, WAKE_MID_REPLY, WAKE_QUIET, WAKE_TOOL_HOLD};
use crate::agents::session::{self, add_usage};
use crate::agents::{Message, SessionCtx};

pub(super) const NOT_THE_USER: &str = "assistant";

pub(super) fn content(note: Option<&str>, input: &[InputPart]) -> Vec<Value> {
    let shelf = crate::images::Shelf::here();
    let mut out = session::content(note, input, &shelf, |i, shelf| {
        let data = session::image_data(i, shelf)?;
        Ok(json!({ "type": "image", "mimeType": i.media_type, "data": data }))
    });
    if note.is_some() {
        out[0]["annotations"] = json!({ "audience": [NOT_THE_USER] });
    }
    out
}

pub(super) fn is_command(input: &[InputPart]) -> bool {
    corra_core::find::typed(input).trim_start().starts_with('/')
}

pub(super) async fn prompt(acp: &mut Acp, st: &mut State, input: &[InputPart]) -> Result<u64> {
    let note = if is_command(input) {
        None
    } else {
        st.note.take()
    };
    let id = acp
        .request(
            "session/prompt",
            json!({ "sessionId": st.session, "prompt": content(note.as_deref(), input) }),
        )
        .await?;
    st.prompts.push(id);
    st.wake_until = None;
    Ok(id)
}

pub(super) fn start_turn(ctx: &SessionCtx, st: &mut State, turn: String, input: Vec<InputPart>) {
    st.stop = None;
    st.failed = None;
    st.anchor = None;
    st.model_spoke = false;
    st.spent_by_turn = 0;
    st.retry_said = None;
    st.asked_to_compact = corra_core::find::typed(&input)
        .trim()
        .starts_with("/compact");
    if st.asked_to_compact {
        st.last_reply = None;
        st.before_compacting = st.context;
    } else {
        st.context = None;
    }
    st.compaction_shown = false;
    st.began = Some(tokio::time::Instant::now());
    st.turns.start(&ctx.out, turn, input, &st.settings);
}

pub(super) fn start_wake(ctx: &SessionCtx, st: &mut State, cause: Option<String>) -> String {
    st.stop = None;
    st.failed = None;
    st.anchor = None;
    st.model_spoke = false;
    st.spent_by_turn = 0;
    st.asked_to_compact = false;
    st.context = None;
    st.began = Some(tokio::time::Instant::now());
    let turn = st.turns.wake(&ctx.out, &st.settings, cause);
    for id in st.work.ids_of(WorkKind::Wait) {
        st.timers.retain(|(_, t)| *t != id);
        st.work.end(&ctx.out, &id);
    }
    turn
}

pub(super) fn current(ctx: &SessionCtx, st: &mut State) -> String {
    let turn = match st.turns.open().cloned() {
        Some(t) => t,
        None => start_wake(ctx, st, Some("Continued on its own.".into())),
    };
    st.reply_open = true;
    rearm_wake(st);
    turn
}

pub(super) fn rearm_wake(st: &mut State) {
    if !st.turns.is_open() || !st.prompts.is_empty() {
        return;
    }
    if !st.asks.is_empty() {
        st.wake_until = None;
        return;
    }
    let wait = if !st.tools.is_empty() {
        WAKE_TOOL_HOLD
    } else if st.saw_usage && st.reply_open && st.agent.reply_ends_with_usage() {
        WAKE_MID_REPLY
    } else {
        WAKE_QUIET
    };
    st.wake_until = Some(tokio::time::Instant::now() + wait);
}

pub(super) fn close_text(ctx: &SessionCtx, st: &mut State) {
    close_slot(ctx, st, true);
    close_slot(ctx, st, false);
}

pub(super) fn close_for_step(ctx: &SessionCtx, st: &mut State) {
    close_slot(ctx, st, true);
    if st
        .text
        .as_ref()
        .is_some_and(|slot| slot.message_id.is_none())
    {
        close_slot(ctx, st, false);
    }
}

pub(super) fn close_slot(ctx: &SessionCtx, st: &mut State, thought: bool) {
    let Some(turn) = st.turns.open_or_last() else {
        return;
    };
    let slot = if thought {
        &mut st.thought
    } else {
        &mut st.text
    };
    let Some(Slot { id, text, .. }) = slot.take() else {
        return;
    };
    if !thought {
        st.last_reply = Some(text.clone());
    }
    let body = if thought {
        ItemBody::Reasoning { text }
    } else {
        ItemBody::AgentMessage { text }
    };
    ctx.out.event(Event::ItemCompleted {
        turn,
        item: Item {
            id,
            parent: None,
            body,
        },
    });
}

pub(super) fn finish_turn(
    ctx: &SessionCtx,
    st: &mut State,
    outcome: TurnOutcome,
    error: Option<String>,
) {
    let only_failed = |slot: &mut Slot| {
        let said = st.agent.failure_in_reply(&slot.text);
        said.is_some_and(|said| !said.contains("://"))
    };
    let unspoken = outcome == TurnOutcome::Completed && !st.model_spoke;
    let broke = st.text.take_if(|slot| unspoken && only_failed(slot));
    close_text(ctx, st);
    st.last_reply = broke.map(|slot| slot.text).or(st.last_reply.take());
    let Some(turn) = st.turns.open().cloned() else {
        return;
    };
    let answered = st.last_reply.is_some();
    let said = st.last_reply.take();
    let limit = said
        .as_ref()
        .and_then(|r| st.agent.limit_in_reply(r, now_ms()))
        .filter(|_| outcome == TurnOutcome::Completed);
    let broke = said
        .filter(|_| outcome == TurnOutcome::Completed && !st.model_spoke)
        .and_then(|r| st.agent.failure_in_reply(&r));
    let limit = limit.or(broke.map(|why| (why, None)));
    let (outcome, error, resets_at) = match limit {
        Some((text, resets_at)) => (TurnOutcome::Failed, Some(text), resets_at),
        None => {
            let resets = st.limit_resets.take();
            (
                outcome,
                error,
                resets.filter(|_| outcome == TurnOutcome::Failed),
            )
        }
    };
    if outcome == TurnOutcome::Failed {
        st.failed.clone_from(&error);
    }
    let usage = turn_usage(st);
    st.reply_open = false;
    st.timers.retain(|(_, id)| st.work.has(id, WorkKind::Wait));
    let ended: Vec<String> = st.tools.keys().cloned().collect();
    for id in ended {
        let Some(t) = st.tools.remove(&id) else {
            continue;
        };
        let home = st.homes.get(&id).cloned().unwrap_or_else(|| turn.clone());
        let t = if st.work.has(&id, WorkKind::Command) {
            let label = t.input["command"].as_str().map(String::from);
            let row = Row {
                turn: home.clone(),
                tool: t,
            };
            match leave(ctx, st, &id, Task::Call(id.clone()), label, Some(row)) {
                Some(row) => row.tool,
                None => continue,
            }
        } else {
            t
        };
        ctx.out.event(Event::ItemCompleted {
            turn: home,
            item: Item {
                id: id.clone(),
                parent: None,
                body: ItemBody::ToolCall {
                    name: t.name,
                    input: t.input,
                    output: (!t.output.is_empty()).then(|| ToolOutput {
                        text: t.output,
                        is_error: false,
                        images: vec![],
                        deferred: None,
                    }),
                    status: if outcome == TurnOutcome::Completed {
                        ToolStatus::Completed
                    } else {
                        ToolStatus::Failed
                    },
                    subagent: t.subagent.map(Box::new),
                },
            },
        });
        if st.work.has(&id, WorkKind::Command) {
            st.work.end(&ctx.out, &id);
        }
    }
    if st.asked_to_compact && !answered && outcome == TurnOutcome::Completed {
        compacted_unsaid(ctx, st, &turn, usage.duration_ms);
    }
    let anchor = st
        .anchor
        .take()
        .filter(|_| st.harness.supports_fork_at_turn);
    st.turns
        .end(&ctx.out, outcome, Some(usage), error, anchor, resets_at);
    st.wake_until = None;
}

pub(super) fn turn_usage(st: &mut State) -> Usage {
    let mut usage = st.turn_usage.take().unwrap_or_default();
    usage.duration_ms = st.began.take().map(|at| at.elapsed().as_millis() as u64);
    let model = st
        .choices
        .model
        .as_ref()
        .map(|(_, _, now)| now.clone())
        .filter(|m| !m.is_empty())
        .or_else(|| st.settings.model.clone());
    if let Some(model) = model.filter(|_| usage.models.is_empty()) {
        usage.models = vec![usage.of_model(model)];
    }
    add_usage(usage, std::mem::take(&mut st.children_spent))
}

pub(super) fn hold(ctx: &SessionCtx, st: &mut State, msg: Message) {
    let Message { id, input, note } = msg;
    st.noted(note);
    if let Some(turn) = st.turns.open().cloned() {
        close_text(ctx, st);
        ctx.out.user_message(&turn, &id, input.clone());
    }
    st.held.push_back((id, input));
}

pub(super) fn drop_held(ctx: &SessionCtx, st: &mut State) {
    for (id, _) in st.held.drain(..) {
        ctx.out.unread(&id);
    }
}

pub(super) fn idle(ctx: &SessionCtx, st: &State) {
    let status = if st.failed.is_some() {
        ThreadStatus::Error
    } else {
        ThreadStatus::Idle
    };
    ctx.out.status(status);
}

pub(super) fn show_todos(ctx: &SessionCtx, st: &mut State, todos: Vec<Todo>) {
    let turn = current(ctx, st);
    ctx.out.todos(&turn, todos);
}
