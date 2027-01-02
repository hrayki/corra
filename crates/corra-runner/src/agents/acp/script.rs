use corra_proto::*;

use super::State;
use super::agent::ScriptCall;
use crate::agents::SessionCtx;

const MOST: usize = 50;

pub(super) fn show_script_calls(
    ctx: &SessionCtx,
    st: &State,
    script: &str,
    calls: Vec<ScriptCall>,
) {
    let Some(turn) = st
        .homes
        .get(script)
        .cloned()
        .or_else(|| st.turns.open_or_last())
    else {
        return;
    };
    for (n, call) in calls.into_iter().take(MOST).enumerate() {
        let ours = call.name.starts_with("corra.");
        let output = ctx.out.take_tool_result(&call.name, &call.input);
        ctx.out.completed(
            turn.clone(),
            Item {
                id: format!("{script}:{n}"),
                parent: (!ours).then(|| script.to_string()),
                body: ItemBody::ToolCall {
                    name: call.name,
                    input: call.input,
                    output: output.map(|r| ToolOutput {
                        text: r.text,
                        is_error: call.failed,
                        images: r.images,
                        parts: r.parts,
                        deferred: None,
                    }),
                    status: if call.failed {
                        ToolStatus::Failed
                    } else {
                        ToolStatus::Completed
                    },
                    subagent: None,
                },
            },
        );
    }
}
