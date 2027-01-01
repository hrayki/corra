use corra_proto::*;
use serde_json::Value;

use super::State;
use crate::agents::SessionCtx;

pub(super) struct Compacting {
    id: String,
    turn: String,
    began: tokio::time::Instant,
    trigger: &'static str,
    before: Option<u64>,
    took: Option<u64>,
    done: bool,
}

impl Compacting {
    fn item(&self, after: Option<u64>, error: Option<String>) -> Item {
        Item {
            id: format!("compact:{}", self.id),
            parent: None,
            body: ItemBody::Compaction {
                trigger: Some(self.trigger.into()),
                pre_tokens: self.before,
                post_tokens: after,
                duration_ms: self.took,
                error,
            },
        }
    }
}

pub(super) fn on_compaction(ctx: &SessionCtx, st: &mut State, u: &Value) {
    let Some(id) = u["compactionId"].as_str() else {
        return;
    };
    let status = u["status"].as_str().unwrap_or("in_progress");
    if st.compaction.as_ref().is_none_or(|c| c.id != id) {
        let Some(turn) = st.turns.open_or_last() else {
            return;
        };
        let c = Compacting {
            id: id.to_string(),
            turn,
            began: tokio::time::Instant::now(),
            trigger: if st.asked_to_compact {
                "manual"
            } else {
                "auto"
            },
            before: st.context,
            took: None,
            done: false,
        };
        if status == "in_progress" {
            ctx.out.started(c.turn.clone(), c.item(None, None));
        }
        st.compaction = Some(c);
    }
    let Some(c) = st.compaction.as_mut() else {
        return;
    };
    match status {
        "completed" => {
            c.done = true;
            c.took = Some(c.began.elapsed().as_millis() as u64).filter(|ms| *ms > 0);
            ctx.out.completed(c.turn.clone(), c.item(None, None));
        }
        "failed" => {
            let error = u["error"].as_str().unwrap_or("no reason given");
            ctx.out
                .completed(c.turn.clone(), c.item(None, Some(error.to_string())));
            st.compaction = None;
        }
        "cancelled" => st.compaction = None,
        _ => {}
    }
}

pub(super) fn context_now(ctx: &SessionCtx, st: &mut State, used: u64) {
    if used == 0 {
        return;
    }
    if let Some(before) = st.last_context.replace(used).filter(|b| used < b / 2) {
        st.fell_from = Some(before);
    }
    st.context = Some(used);
    if let Some(c) = st.compaction.take_if(|c| c.done) {
        let after = Some(used).filter(|now| Some(*now) != c.before);
        ctx.out.completed(c.turn.clone(), c.item(after, None));
    }
}

pub(super) fn compacted_unsaid(ctx: &SessionCtx, st: &mut State, turn: &str, took: Option<u64>) {
    if st.agent.reports_compactions() || st.compaction_shown {
        return;
    }
    st.compactions_told += 1;
    let before = st.before_compacting;
    let after = st.context.filter(|now| Some(*now) != before);
    show(ctx, st, turn, "manual", (before, after), took);
}

pub(super) fn compacted(ctx: &SessionCtx, st: &mut State) {
    if st.compactions_told > 0 {
        st.compactions_told -= 1;
        return;
    }
    let Some(turn) = st.turns.open_or_last() else {
        return;
    };
    let sizes = match st.fell_from.take() {
        Some(from) => (Some(from), st.context),
        None => (st.last_context, None),
    };
    st.compaction_shown = st.asked_to_compact && st.turns.is_open();
    if st.compaction_shown {
        let took = st.began.map(|at| at.elapsed().as_millis() as u64);
        show(ctx, st, &turn, "manual", sizes, took);
    } else {
        show(ctx, st, &turn, "auto", sizes, None);
    }
}

fn show(
    ctx: &SessionCtx,
    st: &mut State,
    turn: &str,
    trigger: &'static str,
    (before, after): (Option<u64>, Option<u64>),
    took: Option<u64>,
) {
    let c = Compacting {
        id: uuid::Uuid::now_v7().to_string(),
        turn: turn.to_string(),
        began: tokio::time::Instant::now(),
        trigger,
        before,
        took: took.map(|ms| ms.max(1)),
        done: true,
    };
    ctx.out.completed(c.turn.clone(), c.item(after, None));
    st.compaction = after.is_none().then_some(c);
}
