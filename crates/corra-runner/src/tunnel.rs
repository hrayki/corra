use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use corra_proto::new_id;
use corra_proto::runner::RunnerMsg;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};

const PIECE: usize = 32 << 10;
const WINDOW: usize = 1 << 20;
const TELL_AFTER: usize = WINDOW / 4;

struct Conn {
    to_local: mpsc::UnboundedSender<Vec<u8>>,
    room: Arc<Semaphore>,
}

struct Ends {
    from_hub: mpsc::UnboundedReceiver<Vec<u8>>,
    room: Arc<Semaphore>,
}

fn conn() -> (Conn, Ends) {
    let (to_local, from_hub) = mpsc::unbounded_channel();
    let room = Arc::new(Semaphore::new(WINDOW));
    let ends = Ends {
        from_hub,
        room: room.clone(),
    };
    (Conn { to_local, room }, ends)
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.room.close();
    }
}

#[derive(Clone)]
pub struct Tunnels {
    conns: Arc<Mutex<HashMap<String, Conn>>>,
    listening: Arc<Mutex<HashSet<u16>>>,
    out: mpsc::UnboundedSender<RunnerMsg>,
}

fn send(out: &mpsc::UnboundedSender<RunnerMsg>, msg: RunnerMsg) {
    if out.send(msg).is_err() {
        tracing::debug!("a tunnel's runner connection closed");
    }
}

impl Tunnels {
    pub fn new(out: mpsc::UnboundedSender<RunnerMsg>) -> Self {
        Tunnels {
            conns: Default::default(),
            listening: Default::default(),
            out,
        }
    }

    pub async fn listen(&self, port: u16) -> Result<()> {
        if !self.listening.lock().unwrap().insert(port) {
            return Ok(());
        }
        let listener = match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(l) => l,
            Err(e) => {
                self.listening.lock().unwrap().remove(&port);
                return Err(e.into());
            }
        };
        let me = self.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let id = new_id().simple().to_string();
                let (conn, ends) = conn();
                me.conns.lock().unwrap().insert(id.clone(), conn);
                send(
                    &me.out,
                    RunnerMsg::TunnelOpen {
                        id: id.clone(),
                        port,
                    },
                );
                me.pump(id, stream, ends);
            }
        });
        Ok(())
    }

    pub fn open(&self, id: String, port: u16) {
        let (conn, ends) = conn();
        self.conns.lock().unwrap().insert(id.clone(), conn);
        let me = self.clone();
        tokio::spawn(async move {
            match TcpStream::connect(("127.0.0.1", port)).await {
                Ok(stream) => me.pump(id, stream, ends),
                Err(e) => {
                    tracing::debug!(port, "couldn't reach a tunnel's local port: {e}");
                    me.end(id);
                }
            }
        });
    }

    pub fn data(&self, id: &str, data: &str) {
        let Ok(bytes) = STANDARD.decode(data) else {
            return;
        };
        if let Some(conn) = self.conns.lock().unwrap().get(id)
            && conn.to_local.send(bytes).is_err()
        {
            tracing::debug!("a tunnel's local connection closed");
        }
    }

    pub fn took(&self, id: &str, bytes: u64) {
        if let Some(conn) = self.conns.lock().unwrap().get(id) {
            let taken = WINDOW.saturating_sub(conn.room.available_permits());
            conn.room
                .add_permits(taken.min(usize::try_from(bytes).unwrap_or(taken)));
        }
    }

    pub fn close(&self, id: &str) {
        self.conns.lock().unwrap().remove(id);
    }

    pub fn close_all(&self) {
        self.conns.lock().unwrap().clear();
    }

    fn end(&self, id: String) {
        if self.conns.lock().unwrap().remove(&id).is_some() {
            send(&self.out, RunnerMsg::TunnelClose { id });
        }
    }

    fn pump(&self, id: String, stream: TcpStream, ends: Ends) {
        let (reader, writer) = stream.into_split();
        let (me, from) = (self.clone(), id.clone());
        tokio::spawn(async move {
            me.write_local(&from, writer, ends.from_hub).await;
            me.end(from);
        });
        let me = self.clone();
        tokio::spawn(async move {
            me.read_local(&id, reader, &ends.room).await;
            me.end(id);
        });
    }

    async fn write_local(
        &self,
        id: &str,
        mut writer: OwnedWriteHalf,
        mut from_hub: mpsc::UnboundedReceiver<Vec<u8>>,
    ) {
        let mut taken = 0;
        while let Some(bytes) = from_hub.recv().await {
            if writer.write_all(&bytes).await.is_err() {
                return;
            }
            taken += bytes.len();
            if taken >= TELL_AFTER {
                let bytes = std::mem::take(&mut taken) as u64;
                let id = id.to_string();
                send(&self.out, RunnerMsg::TunnelTook { id, bytes });
            }
        }
        if let Err(e) = writer.shutdown().await {
            tracing::debug!("a tunnel's local stream didn't close cleanly: {e}");
        }
    }

    async fn read_local(&self, id: &str, mut reader: OwnedReadHalf, room: &Semaphore) {
        let mut buf = vec![0u8; PIECE];
        loop {
            let Ok(mut held) = room.acquire_many(PIECE as u32).await else {
                break;
            };
            match reader.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(n) => {
                    if let Some(sent) = held.split(n) {
                        sent.forget();
                    }
                    let (id, data) = (id.to_string(), STANDARD.encode(&buf[..n]));
                    send(&self.out, RunnerMsg::TunnelData { id, data });
                }
            }
        }
        while matches!(reader.read(&mut buf).await, Ok(n) if n > 0) {}
    }
}
