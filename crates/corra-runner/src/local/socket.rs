use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use corra_proto::ThreadId;
use corra_proto::app::{AppCall, AppRequest, HubToApp};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);

fn next_client_id() -> u64 {
    NEXT_CLIENT.fetch_add(1, Ordering::Relaxed)
}

pub enum LocalCommand {
    Connected {
        client_id: u64,
        client_tx: mpsc::UnboundedSender<String>,
        subs: Arc<Mutex<HashSet<ThreadId>>>,
    },
    Call {
        client_id: u64,
        id: u64,
        call: Box<AppCall>,
        client_tx: mpsc::UnboundedSender<String>,
        subs: Arc<Mutex<HashSet<ThreadId>>>,
    },
    Unknown {
        client_id: u64,
        id: u64,
        call: Value,
        why: String,
        client_tx: mpsc::UnboundedSender<String>,
    },
    Disconnected {
        client_id: u64,
    },
}

pub fn send_app_msg(tx: &mpsc::UnboundedSender<String>, msg: &HubToApp) {
    if let Ok(line) = serde_json::to_string(msg) {
        send_line(tx, line);
    }
}

pub fn send_line(tx: &mpsc::UnboundedSender<String>, line: String) {
    if tx.send(line).is_err() {
        tracing::debug!("a local app left before its message went out");
    }
}

#[cfg(unix)]
pub fn spawn(
    path: PathBuf,
    cmd_tx: mpsc::UnboundedSender<LocalCommand>,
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
                    tokio::spawn(async move {
                        if let Err(e) = handle_client(stream, cmd_tx).await {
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

const STALLED_CLIENT: std::time::Duration = std::time::Duration::from_secs(30);

#[cfg(unix)]
fn spawn_writer(
    mut write_half: tokio::net::unix::OwnedWriteHalf,
    mut out_rx: mpsc::UnboundedReceiver<String>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(mut line) = out_rx.recv().await {
            line.push('\n');
            match tokio::time::timeout(STALLED_CLIENT, write_half.write_all(line.as_bytes())).await
            {
                Ok(Ok(())) => {}
                Ok(Err(_)) => break,
                Err(_) => {
                    tracing::warn!(
                        "a local app stopped reading for {}s, so it's let go to resync",
                        STALLED_CLIENT.as_secs()
                    );
                    break;
                }
            }
        }
    })
}

#[cfg(unix)]
async fn read_client(
    mut reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    cmd_tx: mpsc::UnboundedSender<LocalCommand>,
    out_tx: mpsc::UnboundedSender<String>,
    subs: Arc<Mutex<HashSet<ThreadId>>>,
    client_id: u64,
) {
    let mut buf = String::new();
    loop {
        buf.clear();
        let read = reader.read_line(&mut buf).await;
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
        let cmd = match read_request(line) {
            Ok(req) => LocalCommand::Call {
                client_id,
                id: req.id,
                call: Box::new(req.body),
                client_tx: out_tx.clone(),
                subs: subs.clone(),
            },
            Err(e) => {
                let call: Value = serde_json::from_str(line).unwrap_or_default();
                let why = format!("bad app message: {e}");
                let Some(id) = call["id"].as_u64() else {
                    send_app_msg(
                        &out_tx,
                        &HubToApp::Reply {
                            id: 0,
                            ok: None,
                            err: Some(why),
                        },
                    );
                    continue;
                };
                LocalCommand::Unknown {
                    client_id,
                    id,
                    call,
                    why,
                    client_tx: out_tx.clone(),
                }
            }
        };
        if cmd_tx.send(cmd).is_err() {
            break;
        }
    }
}

#[cfg(unix)]
async fn handle_client(
    stream: tokio::net::UnixStream,
    cmd_tx: mpsc::UnboundedSender<LocalCommand>,
) -> Result<()> {
    let client_id = next_client_id();
    let (read_half, write_half) = stream.into_split();
    let (out_tx, out_rx) = mpsc::unbounded_channel::<String>();
    let subs: Arc<Mutex<HashSet<ThreadId>>> = Arc::new(Mutex::new(HashSet::new()));
    let writer = spawn_writer(write_half, out_rx);
    if cmd_tx
        .send(LocalCommand::Connected {
            client_id,
            client_tx: out_tx.clone(),
            subs: subs.clone(),
        })
        .is_err()
    {
        tracing::debug!("the runner stopped before a local app connected");
    }
    read_client(
        BufReader::new(read_half),
        cmd_tx.clone(),
        out_tx,
        subs,
        client_id,
    )
    .await;
    writer.abort();
    if cmd_tx
        .send(LocalCommand::Disconnected { client_id })
        .is_err()
    {
        tracing::debug!("the runner stopped before a local app finished disconnecting");
    }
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
    use tokio::net::UnixStream;

    #[tokio::test(start_paused = true)]
    async fn a_client_that_stops_reading_is_let_go_instead_of_queueing_forever() {
        let (ours, _theirs) = UnixStream::pair().unwrap();
        let (_read, write) = ours.into_split();
        let (tx, rx) = mpsc::unbounded_channel();
        let writer = spawn_writer(write, rx);
        let line = "x".repeat(64 * 1024);
        for _ in 0..64 {
            tx.send(line.clone()).unwrap();
        }
        tokio::time::timeout(std::time::Duration::from_secs(120), writer)
            .await
            .expect("the writer gave up on a client that doesn't read")
            .unwrap();
        assert!(tx.send("after".into()).is_err());
    }

    async fn connect(
        dir: &std::path::Path,
    ) -> (
        BufReader<UnixStream>,
        mpsc::UnboundedReceiver<LocalCommand>,
        tokio::task::JoinHandle<()>,
    ) {
        let path = dir.join("local.sock");
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let server = spawn(path.clone(), cmd_tx).unwrap();
        let stream = UnixStream::connect(&path).await.unwrap();
        assert!(matches!(
            cmd_rx.recv().await,
            Some(LocalCommand::Connected { .. })
        ));
        (BufReader::new(stream), cmd_rx, server)
    }

    #[tokio::test]
    async fn a_request_the_runner_doesnt_know_keeps_its_id_and_its_words() {
        let dir = tempfile::tempdir().unwrap();
        let (mut reader, mut cmds, server) = connect(dir.path()).await;
        reader
            .get_mut()
            .write_all(b"{\"id\":7,\"op\":\"no_such_op\",\"thing\":\"x\"}\n")
            .await
            .unwrap();
        let got = tokio::time::timeout(std::time::Duration::from_secs(5), cmds.recv()).await;
        server.abort();
        let Some(LocalCommand::Unknown { id, call, .. }) = got.unwrap() else {
            panic!("the request was lost");
        };
        assert_eq!((id, &call["thing"]), (7, &Value::from("x")));
    }
}
