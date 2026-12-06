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
    if let Ok(line) = serde_json::to_string(msg) {
        let _ = tx.send(line);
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

    let _ = cmd_tx.send(LocalCommand::Connected {
        client_tx: out_tx.clone(),
    });

    let subs_push = subs.clone();
    let out_push = out_tx.clone();
    let pusher = tokio::spawn(async move {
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
        let req: AppRequest = match serde_json::from_str(line) {
            Ok(r) => r,
            Err(e) => {
                send_app_msg(
                    &out_tx,
                    &HubToApp::Reply {
                        id: 0,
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
