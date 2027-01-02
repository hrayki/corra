use std::sync::atomic::{AtomicU64, Ordering};

use corra_proto::ThreadId;
use corra_proto::mcp::{McpError, Progress};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

pub type McpAnswer = Result<Value, McpError>;

pub struct McpCall {
    pub key: u64,
    pub thread: ThreadId,
    pub turn: String,
    pub server: String,
    pub method: String,
    pub params: Value,
    pub progress: mpsc::UnboundedSender<Progress>,
    pub reply: oneshot::Sender<McpAnswer>,
}

pub enum McpAsk {
    Call(McpCall),
    Cancel(u64),
}

static NEXT: AtomicU64 = AtomicU64::new(1);

pub(super) struct Asked {
    key: u64,
    asks: mpsc::UnboundedSender<McpAsk>,
    answer: oneshot::Receiver<McpAnswer>,
    progress: mpsc::UnboundedReceiver<Progress>,
    over: bool,
}

pub(super) enum News {
    Progress(Progress),
    Answer(McpAnswer),
}

pub(super) struct Whose {
    pub(super) thread: ThreadId,
    pub(super) turn: String,
    pub(super) server: String,
}

pub(super) fn ask(
    asks: &mpsc::UnboundedSender<McpAsk>,
    whose: Whose,
    method: &str,
    params: Value,
) -> Asked {
    let key = NEXT.fetch_add(1, Ordering::Relaxed);
    let (reply, answer) = oneshot::channel();
    let (said, progress) = mpsc::unbounded_channel();
    let call = McpCall {
        key,
        thread: whose.thread,
        turn: whose.turn,
        server: whose.server,
        method: method.into(),
        params,
        progress: said,
        reply,
    };
    if asks.send(McpAsk::Call(call)).is_err() {
        tracing::warn!("the runner stopped taking calls to MCP servers");
    }
    Asked {
        key,
        asks: asks.clone(),
        answer,
        progress,
        over: false,
    }
}

impl Asked {
    pub(super) async fn next(&mut self) -> News {
        tokio::select! {
            biased;
            Some(now) = self.progress.recv() => News::Progress(now),
            answer = &mut self.answer => {
                self.over = true;
                News::Answer(answer.unwrap_or_else(|_| {
                    Err(McpError::new(McpError::FAILED, "the call was dropped"))
                }))
            }
        }
    }

    pub(super) async fn answer(mut self) -> McpAnswer {
        loop {
            if let News::Answer(answer) = self.next().await {
                return answer;
            }
        }
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        if !self.over && self.asks.send(McpAsk::Cancel(self.key)).is_err() {
            tracing::debug!("the runner stopped before a call to an MCP server was cancelled");
        }
    }
}
