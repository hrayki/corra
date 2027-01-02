use std::collections::HashMap;
use std::time::Duration;

use corra_proto::*;

use super::State;
use super::agent::AcpAgent;
use super::tools::Tool;
use crate::agents::SessionCtx;

const LOOK_EVERY: Duration = Duration::from_secs(1);
const TO_END_BY_ITSELF: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
pub enum Task {
    Call(String),
    Step { conversation: String, step: u64 },
}

pub(super) struct Row {
    pub(super) turn: String,
    pub(super) tool: Tool,
}

pub(super) struct Behind {
    task: Task,
    row: Option<Row>,
}

pub(super) type AllBehind = HashMap<String, Behind>;

pub(super) struct Left {
    pid: u32,
    started: u64,
}

impl Left {
    pub(super) fn find(pid: u32, env: &str) -> Option<Left> {
        let theirs = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        if !theirs.split(|b| *b == 0).any(|v| v == env.as_bytes()) {
            return None;
        }
        Left::of(pid)
    }

    fn of(pid: u32) -> Option<Left> {
        Some(Left {
            pid,
            started: started(pid)?,
        })
    }

    pub(super) async fn ended(self) {
        while started(self.pid) == Some(self.started) {
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }
}

fn started(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    if fields.next()? == "Z" {
        return None;
    }
    fields.nth(18)?.parse().ok()
}

async fn all_ended(agent: &'static dyn AcpAgent, task: Task) {
    loop {
        let running: Vec<Left> = agent
            .processes(&task)
            .into_iter()
            .filter_map(Left::of)
            .collect();
        if running.is_empty() {
            return;
        }
        for left in running {
            left.ended().await;
        }
    }
}

pub(super) fn leave(
    ctx: &SessionCtx,
    st: &mut State,
    id: &str,
    task: Task,
    label: Option<String>,
    row: Option<Row>,
) -> Option<Row> {
    if st.agent.processes(&task).is_empty() {
        return row;
    }
    let (agent, waits_for, tool) = (st.agent, task.clone(), id.to_string());
    st.left.spawn(async move {
        all_ended(agent, waits_for).await;
        tool
    });
    st.behind.insert(id.to_string(), Behind { task, row });
    if !st.work.has(id, WorkKind::Command) {
        st.work.add(
            &ctx.out,
            BackgroundWork {
                id: id.to_string(),
                kind: WorkKind::Command,
                label,
                since: Some(now_ms()),
                until: None,
            },
        );
    }
    None
}

pub(super) fn row<'a>(st: &'a mut State, id: &str) -> Option<&'a mut Row> {
    st.behind.get_mut(id)?.row.as_mut()
}

pub(super) fn over(ctx: &SessionCtx, st: &mut State, id: &str, failed: bool) {
    if let Some(Row { turn, tool }) = st.behind.remove(id).and_then(|b| b.row) {
        ctx.out.completed(
            turn,
            Item {
                id: id.to_string(),
                parent: None,
                body: ItemBody::ToolCall {
                    name: tool.name,
                    input: tool.input,
                    output: (!tool.output.is_empty()).then_some(ToolOutput {
                        text: tool.output,
                        is_error: failed,
                        images: vec![],
                        parts: vec![],
                        deferred: None,
                    }),
                    status: if failed {
                        ToolStatus::Failed
                    } else {
                        ToolStatus::Completed
                    },
                    subagent: None,
                },
            },
        );
    }
    st.work.end(&ctx.out, id);
}

pub(super) fn all_over(ctx: &SessionCtx, st: &mut State) {
    let ids: Vec<String> = st.behind.keys().cloned().collect();
    for id in ids {
        over(ctx, st, &id, false);
    }
}

pub(super) fn stop(st: &State, id: &str) {
    let task = match st.behind.get(id) {
        Some(b) => b.task.clone(),
        None if st.tools.contains_key(id) => Task::Call(id.to_string()),
        None => return,
    };
    let agent = st.agent;
    let end = move |signal| {
        for pid in agent.processes(&task) {
            unsafe { libc::kill(pid as i32, signal) };
        }
    };
    tokio::spawn(async move {
        end(libc::SIGTERM);
        tokio::time::sleep(TO_END_BY_ITSELF).await;
        end(libc::SIGKILL);
    });
}
