use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use corra_proto::ThreadId;
use corra_proto::app::{AppCall, AppRequest, HubToApp};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc};

pub enum LocalCommand {
    Connected {
        client_tx: mpsc::UnboundedSender<String>,
    },
    Call {
        id: u64,
        call: Box<AppCall>,
        client_tx: mpsc::UnboundedSender<String>,
        subs: Arc<Mutex<HashSet<ThreadId>>>,
    },
}

pub fn send_app_msg(tx: &mpsc::UnboundedSender<String>, msg: &HubToApp) {
    if let Ok(line) = serde_json::to_string(msg)
        && tx.send(line).is_err()
    {
        tracing::debug!("a local app left before its message went out");
    }
}

#[cfg(unix)]
pub fn spawn(
    path: PathBuf,
    cmd_tx: mpsc::UnboundedSender<LocalCommand>,
    push_tx: broadcast::Sender<HubToApp>,
) -> Result<tokio::task::JoinHandle<()>> {
    use std::os::unix::fs::PermissionsExt;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        if let Err(e) = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)) {
            tracing::warn!("couldn't make {} private: {e}", parent.display());
        }
    }
    if path.exists()
        && let Err(e) = std::fs::remove_file(&path)
    {
        tracing::warn!("couldn't remove the old socket at {}: {e}", path.display());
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
    mut push_rx: broadcast::Receiver<HubToApp>,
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

    if cmd_tx
        .send(LocalCommand::Connected {
            client_tx: out_tx.clone(),
        })
        .is_err()
    {
        tracing::debug!("the runner stopped before a local app connected");
    }

    let subs_push = subs.clone();
    let out_push = out_tx.clone();
    let mut pusher = tokio::spawn(async move {
        loop {
            match push_rx.recv().await {
                Ok(msg) => {
                    let forward = match &msg {
                        HubToApp::Events { thread, .. }
                        | HubToApp::Window { thread, .. }
                        | HubToApp::Status { thread, .. }
                        | HubToApp::Reset { thread }
                        | HubToApp::Queue { thread, .. }
                        | HubToApp::NotSent { thread, .. }
                        | HubToApp::TermOutput { thread, .. }
                        | HubToApp::TermExit { thread, .. } => {
                            subs_push.lock().unwrap().contains(thread)
                        }
                        HubToApp::Delta { delta } => {
                            subs_push.lock().unwrap().contains(&delta.thread)
                        }
                        _ => true,
                    };
                    if forward
                        && let Ok(line) = serde_json::to_string(&msg)
                        && out_push.send(line).is_err()
                    {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(
                        "a local app missed {n} messages, so it's disconnected to resync"
                    );
                    break;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let mut reader = BufReader::new(read_half);
    let mut buf = String::new();
    loop {
        buf.clear();
        let read = tokio::select! {
            read = reader.read_line(&mut buf) => read,
            _ = &mut pusher => break,
        };
        match read {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                tracing::debug!("local socket read failed: {e}");
                break;
            }
        }
        let line = buf.trim();
        if line.is_empty() {
            continue;
        }
        let req: AppRequest = match read_request(line) {
            Ok(r) => r,
            Err(e) => {
                let id = serde_json::from_str::<serde_json::Value>(line)
                    .ok()
                    .and_then(|v| v.get("id")?.as_u64())
                    .unwrap_or(0);
                send_app_msg(
                    &out_tx,
                    &HubToApp::Reply {
                        id,
                        ok: None,
                        err: Some(format!("bad app message: {e}")),
                    },
                );
                continue;
            }
        };
        if cmd_tx
            .send(LocalCommand::Call {
                id: req.id,
                call: Box::new(req.body),
                client_tx: out_tx.clone(),
                subs: subs.clone(),
            })
            .is_err()
        {
            break;
        }
    }

    pusher.abort();
    writer.abort();
    Ok(())
}

fn read_request(line: &str) -> serde_json::Result<AppRequest> {
    let first = match serde_json::from_str(line) {
        Ok(r) => return Ok(r),
        Err(e) => e,
    };
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(line) else {
        return Err(first);
    };
    match crate::files::keep_sent_inline(&mut v) {
        Ok(0) => Err(first),
        Ok(_) => serde_json::from_value(v),
        Err(e) => {
            tracing::warn!("couldn't save an old inline image as an upload: {e:#}");
            Err(first)
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::net::UnixStream;

    async fn connect(
        dir: &std::path::Path,
        push_tx: broadcast::Sender<HubToApp>,
    ) -> (
        BufReader<UnixStream>,
        mpsc::UnboundedReceiver<LocalCommand>,
        tokio::task::JoinHandle<()>,
    ) {
        let path = dir.join("local.sock");
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let server = spawn(path.clone(), cmd_tx, push_tx).unwrap();
        let stream = UnixStream::connect(&path).await.unwrap();
        assert!(matches!(
            cmd_rx.recv().await,
            Some(LocalCommand::Connected { .. })
        ));
        (BufReader::new(stream), cmd_rx, server)
    }

    #[tokio::test]
    async fn a_client_that_misses_pushed_messages_is_disconnected_to_resync() {
        let dir = tempfile::tempdir().unwrap();
        let (push_tx, _) = broadcast::channel(4);
        let (mut reader, _cmds, server) = connect(dir.path(), push_tx.clone()).await;
        for _ in 0..32 {
            push_tx
                .send(HubToApp::ThreadRemoved {
                    thread: corra_proto::new_id(),
                })
                .unwrap();
        }
        let mut line = String::new();
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                line.clear();
                if !matches!(reader.read_line(&mut line).await, Ok(n) if n > 0) {
                    return;
                }
            }
        })
        .await;
        server.abort();
        assert!(
            closed.is_ok(),
            "a client that missed messages stayed connected with a gap"
        );
    }

    #[tokio::test]
    async fn a_request_the_runner_cannot_read_is_answered_under_its_own_id() {
        let dir = tempfile::tempdir().unwrap();
        let (push_tx, _) = broadcast::channel(4);
        let (mut reader, _cmds, server) = connect(dir.path(), push_tx).await;
        reader
            .get_mut()
            .write_all(b"{\"id\":7,\"op\":\"no_such_op\"}\n")
            .await
            .unwrap();
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        server.abort();
        let HubToApp::Reply { id, ok, err } = serde_json::from_str(&line).unwrap() else {
            panic!("expected a reply, got {line}");
        };
        assert_eq!(id, 7);
        assert!(ok.is_none());
        assert!(err.unwrap().contains("no_such_op"));
    }
}
