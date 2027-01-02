use std::collections::HashMap;

use corra_proto::ThreadId;
use corra_proto::mcp::{McpError, Progress};
use corra_proto::runner::WaitingCall;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::agents::mcp::{McpAnswer, McpCall};

pub type Reply = oneshot::Sender<Result<Value, String>>;

pub const LOST: &str = "lost the connection to Corra's hub";

enum To {
    Tool(Reply),
    Server {
        key: u64,
        progress: mpsc::UnboundedSender<Progress>,
        reply: oneshot::Sender<McpAnswer>,
    },
}

impl To {
    fn is_closed(&self) -> bool {
        match self {
            To::Tool(reply) => reply.is_closed(),
            To::Server { reply, .. } => reply.is_closed(),
        }
    }

    fn send(self, result: McpAnswer) {
        let heard = match self {
            To::Tool(reply) => reply.send(result.map_err(|e| e.message)).is_ok(),
            To::Server { reply, .. } => reply.send(result).is_ok(),
        };
        if !heard {
            tracing::debug!("a call's session ended before its answer");
        }
    }
}

struct Call {
    thread: ThreadId,
    reply: To,
    waits: Option<String>,
    picked_up: bool,
}

#[derive(Default)]
pub struct Calls {
    calls: HashMap<u64, Call>,
    last: u64,
}

impl Calls {
    pub fn add(&mut self, thread: ThreadId, reply: Reply) -> u64 {
        self.insert(thread, To::Tool(reply))
    }

    pub fn add_mcp(&mut self, call: McpCall) -> u64 {
        self.insert(
            call.thread,
            To::Server {
                key: call.key,
                progress: call.progress,
                reply: call.reply,
            },
        )
    }

    fn insert(&mut self, thread: ThreadId, reply: To) -> u64 {
        self.last += 1;
        self.calls.insert(
            self.last,
            Call {
                thread,
                reply,
                waits: None,
                picked_up: true,
            },
        );
        self.last
    }

    pub fn cancel_mcp(&mut self, cancelled: u64) -> Option<u64> {
        let of = |c: &Call| matches!(&c.reply, To::Server { key, .. } if *key == cancelled);
        let id = self.calls.iter().find(|(_, c)| of(c)).map(|(id, _)| *id)?;
        self.calls.remove(&id);
        Some(id)
    }

    pub fn progress(&self, id: u64, now: Progress) {
        if let Some(Call {
            reply: To::Server { progress, .. },
            ..
        }) = self.calls.get(&id)
            && progress.send(now).is_err()
        {
            tracing::debug!("a call's session ended before its progress");
        }
    }

    pub fn waits(&mut self, id: u64, request: String) {
        if let Some(c) = self.calls.get_mut(&id) {
            c.waits = Some(request);
            c.picked_up = true;
        }
    }

    pub fn finish(&mut self, id: u64, result: Result<Value, String>) {
        self.finish_mcp(id, result.map_err(|e| McpError::new(McpError::REFUSED, e)));
    }

    pub fn finish_mcp(&mut self, id: u64, result: McpAnswer) {
        if let Some(c) = self.calls.remove(&id) {
            c.reply.send(result);
        }
    }

    fn fail(&mut self, lost: impl Fn(&Call) -> bool) {
        let ids: Vec<u64> = self
            .calls
            .iter()
            .filter(|(_, c)| lost(c))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.finish(id, Err(LOST.into()));
        }
    }

    pub fn disconnected(&mut self) {
        self.fail(|c| c.waits.is_none() || c.reply.is_closed());
        for c in self.calls.values_mut() {
            c.picked_up = false;
        }
    }

    pub fn waiting(&self) -> Vec<WaitingCall> {
        let mut out: Vec<WaitingCall> = self
            .calls
            .iter()
            .filter(|(_, c)| !c.reply.is_closed())
            .filter_map(|(id, c)| {
                Some(WaitingCall {
                    id: *id,
                    thread: c.thread,
                    request: c.waits.clone()?,
                })
            })
            .collect();
        out.sort_by_key(|w| w.id);
        out
    }

    pub fn welcomed(&mut self) {
        self.fail(|c| !c.picked_up);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(calls: &mut Calls) -> (u64, oneshot::Receiver<Result<Value, String>>) {
        let (tx, rx) = oneshot::channel();
        (calls.add(corra_proto::new_id(), tx), rx)
    }

    #[test]
    fn only_a_call_waiting_on_a_yes_outlives_a_lost_connection() {
        let mut calls = Calls::default();
        let (plain, mut plain_rx) = call(&mut calls);
        let (asked, mut asked_rx) = call(&mut calls);
        calls.waits(asked, "hub-1".into());

        calls.disconnected();
        assert_eq!(plain_rx.try_recv().unwrap(), Err(LOST.to_string()));
        assert!(asked_rx.try_recv().is_err());
        assert_eq!(
            calls
                .waiting()
                .iter()
                .map(|w| (w.id, w.request.as_str()))
                .collect::<Vec<_>>(),
            [(asked, "hub-1")]
        );
        assert_ne!(plain, asked);

        calls.waits(asked, "hub-1".into());
        calls.welcomed();
        assert!(asked_rx.try_recv().is_err());
        calls.finish(asked, Ok(Value::from("merged")));
        assert_eq!(asked_rx.try_recv().unwrap(), Ok(Value::from("merged")));
        assert!(calls.waiting().is_empty());
    }

    #[test]
    fn a_held_call_the_new_hub_doesnt_pick_up_fails_instead_of_hanging() {
        let mut calls = Calls::default();
        let (asked, mut rx) = call(&mut calls);
        calls.waits(asked, "hub-1".into());
        calls.disconnected();
        calls.welcomed();
        assert_eq!(rx.try_recv().unwrap(), Err(LOST.to_string()));
        assert!(calls.waiting().is_empty());
    }

    #[test]
    fn a_call_whose_agent_is_gone_is_not_declared_again() {
        let mut calls = Calls::default();
        let (asked, rx) = call(&mut calls);
        calls.waits(asked, "hub-1".into());
        drop(rx);
        calls.disconnected();
        assert!(calls.waiting().is_empty());
    }
}
