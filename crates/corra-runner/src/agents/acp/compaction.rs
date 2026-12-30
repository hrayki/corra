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
    st.context = Some(used);
    if let Some(c) = st.compaction.take_if(|c| c.took.is_some()) {
        let after = Some(used).filter(|now| Some(*now) != c.before);
        ctx.out.completed(c.turn.clone(), c.item(after, None));
    }
}

pub(super) fn compacted_unsaid(ctx: &SessionCtx, st: &State, turn: &str) {
    if st.agent.reports_compactions() {
        return;
    }
    let before = st.before_compacting;
    ctx.out.completed(
        turn.to_string(),
        Item {
            id: format!("compact:{turn}"),
            parent: None,
            body: ItemBody::Compaction {
                trigger: Some("manual".into()),
                pre_tokens: before,
                post_tokens: st.context.filter(|now| Some(*now) != before),
                duration_ms: None,
                error: None,
            },
        },
    );
}
