use std::collections::HashMap;

use anyhow::Result;
use corra_proto::*;
use serde_json::{Value, json};

use super::turn::{NOT_THE_USER, content, is_command, prompt, start_turn, start_wake};
use super::{Acp, State};
use crate::agents::SessionCtx;

const MISSED: &str = "[corra] The message before this came in just as your last turn ended.";

pub(super) struct Steer {
    id: String,
    input: Vec<InputPart>,
    stopped: bool,
}

#[derive(Default)]
pub(super) struct Steers {
    asked: HashMap<u64, Steer>,
    taken: bool,
    step: Option<String>,
}

impl Steers {
    pub(super) fn answered(&mut self, rpc: u64) -> Option<Steer> {
        self.asked.remove(&rpc)
    }

    pub(super) fn stop(&mut self) {
        self.taken = false;
        for s in self.asked.values_mut() {
            s.stopped = true;
        }
    }

    pub(super) fn missed(&mut self) -> bool {
        std::mem::take(&mut self.taken)
    }

    pub(super) fn said(&mut self, message: Option<&str>) {
        let step = message.and_then(|m| m.split(':').next());
        if step.is_some() && step != self.step.as_deref() {
            self.step = step.map(String::from);
            self.taken = false;
        }
    }
}

pub(super) async fn say(
    acp: &mut Acp,
    st: &mut State,
    id: String,
    input: Vec<InputPart>,
) -> Result<()> {
    if !st.steering || st.prompts.is_empty() {
        let rpc = prompt(acp, st, &input).await?;
        st.steers.insert(rpc, id);
        return Ok(());
    }
    if is_command(&input) || !st.held.is_empty() {
        st.held.push_back((id, input));
        return Ok(());
    }
    let note = st.note.take();
    let rpc = acp
        .request(
            "_session/steering",
            json!({ "sessionId": st.session, "prompt": content(note.as_deref(), &input) }),
        )
        .await?;
    let steer = Steer {
        id,
        input,
        stopped: false,
    };
    st.injected.asked.insert(rpc, steer);
    Ok(())
}

pub(super) async fn on_steer_reply(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    steer: Steer,
    msg: &Value,
) -> Result<()> {
    if let Some(e) = msg.get("error") {
        ctx.out.unread(&steer.id);
        ctx.out.notice(
            NoticeLevel::Warning,
            format!(
                "{} didn't take a message: {}",
                st.agent.kind().name(),
                e["message"].as_str().unwrap_or("")
            ),
        );
        return Ok(());
    }
    if msg["result"]["outcome"] == "delivered" {
        return Ok(());
    }
    let working = !st.prompts.is_empty();
    if msg["result"]["outcome"] == "injected" {
        st.injected.taken = working && !steer.stopped;
        if !working && !steer.stopped {
            nudge(ctx, acp, st).await?;
        }
    } else if steer.stopped {
        ctx.out.unread(&steer.id);
    } else if working {
        st.held.push_back((steer.id, steer.input));
    } else {
        if !st.turns.is_open() {
            start_turn(ctx, st, steer.id, steer.input.clone());
        }
        prompt(acp, st, &steer.input).await?;
    }
    Ok(())
}

pub(super) async fn nudge(ctx: &SessionCtx, acp: &mut Acp, st: &mut State) -> Result<()> {
    if !st.turns.is_open() {
        start_wake(ctx, st, None);
    }
    let rpc = acp
        .request(
            "session/prompt",
            json!({ "sessionId": st.session, "prompt": [{
                "type": "text",
                "text": MISSED,
                "annotations": { "audience": [NOT_THE_USER] },
            }] }),
        )
        .await?;
    st.prompts.push(rpc);
    st.wake_until = None;
    Ok(())
}

pub(super) fn drop_steers(ctx: &SessionCtx, st: &mut State) {
    for (_, s) in st.injected.asked.drain() {
        ctx.out.unread(&s.id);
    }
}
