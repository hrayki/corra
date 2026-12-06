use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use corra_proto::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot};

use super::store::LocalThread;

#[derive(Debug, Deserialize)]
pub struct LocalRequest {
    pub id: u64,
    #[serde(flatten)]
    pub op: LocalOp,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum LocalOp {
    Status,
    ListThreads,
    Subscribe {
        thread: ThreadId,
        #[serde(default)]
        after_seq: i64,
    },
    Unsubscribe {
        thread: ThreadId,
    },
    CreateThread {
        agent: AgentKind,
        cwd: String,
        #[serde(default)]
        settings: AgentSettings,
        input: Vec<InputPart>,
    },
    Send {
        thread: ThreadId,
        input: Vec<InputPart>,
        #[serde(default)]
        settings: Option<AgentSettings>,
    },
    Interrupt {
        thread: ThreadId,
    },
    Respond {
        thread: ThreadId,
        request: String,
        response: RequestResponse,
    },
    ListFolders {
        #[serde(default)]
        path: String,
    },
    RecentFolders,
}

#[derive(Debug, Serialize)]
pub struct LocalReply {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub err: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "push", rename_all = "snake_case")]
pub enum LocalPush {
    HubState {
        connected: bool,
    },
    Thread {
        thread: LocalThread,
    },
    Event {
        thread: ThreadId,
        seq: i64,
        ts: i64,
        event: Event,
    },
    Delta {
        thread: ThreadId,
        turn: String,
        item: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
        delta: Delta,
    },
    ThreadStatus {
        thread: ThreadId,
        status: ThreadStatus,
    },
    Status {
        thread: ThreadId,
        status: Value,
    },
}

pub struct LocalCommand {
    pub op: LocalOp,
    pub reply: oneshot::Sender<Result<Value, String>>,
}

#[cfg(unix)]
pub fn spawn(
    path: PathBuf,
    cmd_tx: mpsc::UnboundedSender<LocalCommand>,
    push_tx: broadcast::Sender<LocalPush>,
) -> Result<tokio::task::JoinHandle<()>> {
    use std::os::unix::fs::PermissionsExt;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    let listener = tokio::net::UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;

    let handle = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let cmd_tx = cmd_tx.clone();
                    let push_rx = push_tx.subscribe();
                    tokio::spawn(async move {
                        if let Err(e) = handle_client(stream, cmd_tx, push_rx).await {
                            tracing::debug!("local socket client closed: {e:#}");
                        }
                    });
                }
                Err(e) => {
                    tracing::warn!("local socket accept error: {e}");
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
    });
    Ok(handle)
}

#[cfg(unix)]
async fn handle_client(
    stream: tokio::net::UnixStream,
    cmd_tx: mpsc::UnboundedSender<LocalCommand>,
    mut push_rx: broadcast::Receiver<LocalPush>,
) -> Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let subs: Arc<Mutex<HashSet<ThreadId>>> = Arc::new(Mutex::new(HashSet::new()));

    let writer = tokio::spawn(async move {
        while let Some(mut line) = out_rx.recv().await {
            line.push('\n');
            if write_half.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });

    let subs_push = subs.clone();
    let out_push = out_tx.clone();
    let pusher = tokio::spawn(async move {
        loop {
            match push_rx.recv().await {
                Ok(msg) => {
                    let forward = match &msg {
                        LocalPush::HubState { .. }
                        | LocalPush::Thread { .. }
                        | LocalPush::ThreadStatus { .. } => true,
                        LocalPush::Event { thread, .. }
                        | LocalPush::Delta { thread, .. }
                        | LocalPush::Status { thread, .. } => {
                            subs_push.lock().unwrap().contains(thread)
                        }
                    };
                    if forward
                        && let Ok(line) = serde_json::to_string(&msg)
                        && out_push.send(line).is_err()
                    {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let mut reader = BufReader::new(read_half);
    let mut buf = String::new();
    loop {
        buf.clear();
        let n = reader.read_line(&mut buf).await?;
        if n == 0 {
            break;
        }
        let line = buf.trim();
        if line.is_empty() {
            continue;
        }
        let req: LocalRequest = match serde_json::from_str(line) {
            Ok(r) => r,
            Err(e) => {
                let err_line = serde_json::to_string(&LocalReply {
                    id: 0,
                    ok: None,
                    err: Some(format!("bad request: {e}")),
                })?;
                let _ = out_tx.send(err_line);
                continue;
            }
        };
        if let LocalOp::Subscribe { thread, .. } = &req.op {
            subs.lock().unwrap().insert(*thread);
        } else if let LocalOp::Unsubscribe { thread } = &req.op {
            subs.lock().unwrap().remove(thread);
            let reply = LocalReply {
                id: req.id,
                ok: Some(Value::Null),
                err: None,
            };
            let _ = out_tx.send(serde_json::to_string(&reply)?);
            continue;
        }
        let (tx, rx) = oneshot::channel();
        if cmd_tx
            .send(LocalCommand {
                op: req.op,
                reply: tx,
            })
            .is_err()
        {
            break;
        }
        let reply = match rx.await {
            Ok(Ok(v)) => LocalReply {
                id: req.id,
                ok: Some(v),
                err: None,
            },
            Ok(Err(e)) => LocalReply {
                id: req.id,
                ok: None,
                err: Some(e),
            },
            Err(_) => LocalReply {
                id: req.id,
                ok: None,
                err: Some("local daemon stopped".into()),
            },
        };
        if out_tx.send(serde_json::to_string(&reply)?).is_err() {
            break;
        }
    }

    pusher.abort();
    writer.abort();
    Ok(())
}
