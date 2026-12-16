use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use std::time::Duration;

use corra_proto::launcher::{PROGRESS_HEADER, STARTING_HEADER};

const ASKED_WITHIN: Duration = Duration::from_secs(5);
const MOST_ASKED: usize = 16 << 10;

#[derive(Clone)]
pub struct Starting {
    inner: Arc<Inner>,
}

struct Inner {
    began: Instant,
    ticks: AtomicU64,
    phase: Mutex<(&'static str, Instant)>,
}

impl Default for Starting {
    fn default() -> Self {
        let now = Instant::now();
        Starting {
            inner: Arc::new(Inner {
                began: now,
                ticks: AtomicU64::new(0),
                phase: Mutex::new(("starting", now)),
            }),
        }
    }
}

impl Starting {
    pub fn phase(&self, what: &'static str) {
        let now = Instant::now();
        let (was, since) = std::mem::replace(&mut *self.inner.phase.lock().unwrap(), (what, now));
        log_phase(was, since, now);
        self.tick();
    }

    pub fn tick(&self) {
        self.inner.ticks.fetch_add(1, Ordering::Relaxed);
    }

    pub fn ticker(&self) -> impl FnMut() + Send + 'static {
        let me = self.clone();
        move || me.tick()
    }

    pub fn done(&self) {
        let now = Instant::now();
        let (was, since) = *self.inner.phase.lock().unwrap();
        log_phase(was, since, now);
        tracing::info!(
            "the hub started in {:.2} s",
            now.duration_since(self.inner.began).as_secs_f64()
        );
    }

    fn answer(&self, path: &str) -> String {
        let phase = self.inner.phase.lock().unwrap().0;
        let ticks = self.inner.ticks.load(Ordering::Relaxed);
        if path != "/healthz" {
            let body = "Corra is starting";
            return format!(
                "HTTP/1.1 503 Service Unavailable\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
        let body = format!("starting: {phase}");
        format!(
            "HTTP/1.1 200 OK\r\naccess-control-allow-origin: *\r\n{STARTING_HEADER}: {phase}\r\n{PROGRESS_HEADER}: {ticks}\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    pub fn serve(&self, listener: std::net::TcpListener) -> std::io::Result<Early> {
        listener.set_nonblocking(true)?;
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let stop = Arc::new(tokio::sync::Notify::new());
        let stopped = stop.clone();
        let me = self.clone();
        let server = tokio::spawn(async move {
            let mut answering = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    () = stopped.notified() => break,
                    accepted = listener.accept() => match accepted {
                        Ok((conn, _)) => {
                            answering.spawn(answer_one(conn, me.clone()));
                        }
                        Err(e) => tracing::warn!("couldn't take a connection while starting: {e}"),
                    },
                    Some(_) = answering.join_next(), if !answering.is_empty() => {}
                }
            }
            answering.abort_all();
        });
        Ok(Early { stop, server })
    }
}

async fn answer_one(mut conn: tokio::net::TcpStream, starting: Starting) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut asked = Vec::with_capacity(1024);
    let read = tokio::time::timeout(ASKED_WITHIN, async {
        let mut buf = [0u8; 1024];
        while !asked.windows(4).any(|w| w == b"\r\n\r\n") && asked.len() < MOST_ASKED {
            let n = conn.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            asked.extend_from_slice(&buf[..n]);
        }
        std::io::Result::Ok(())
    })
    .await;
    if !matches!(read, Ok(Ok(()))) {
        return;
    }
    let line = String::from_utf8_lossy(asked.split(|b| *b == b'\n').next().unwrap_or_default())
        .to_string();
    let path = line
        .split_whitespace()
        .nth(1)
        .and_then(|p| p.split('?').next())
        .unwrap_or_default()
        .to_string();
    let reply = starting.answer(&path);
    if let Ok(Err(e)) = tokio::time::timeout(ASKED_WITHIN, conn.write_all(reply.as_bytes())).await {
        tracing::debug!("couldn't answer while starting: {e}");
    }
}

fn log_phase(what: &str, since: Instant, now: Instant) {
    tracing::info!(
        "start-up: {what} took {:.2} s",
        now.duration_since(since).as_secs_f64()
    );
}

pub struct Early {
    stop: Arc<tokio::sync::Notify>,
    server: tokio::task::JoinHandle<()>,
}

impl Early {
    pub async fn stop(self) {
        self.stop.notify_one();
        if let Err(e) = self.server.await {
            tracing::warn!("the start-up answers didn't stop cleanly: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use corra_proto::launcher::VERSION_HEADER;

    #[tokio::test]
    async fn a_starting_hub_answers_health_without_its_version_and_counts_its_work() {
        let starting = Starting::default();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let early = starting.serve(listener).unwrap();
        let health = || async {
            let r = reqwest::get(format!("http://{addr}/healthz"))
                .await
                .unwrap();
            assert_eq!(r.status(), 200);
            assert!(r.headers().get(VERSION_HEADER).is_none());
            let step = r.headers()[STARTING_HEADER].to_str().unwrap().to_string();
            let count: u64 = r.headers()[PROGRESS_HEADER]
                .to_str()
                .unwrap()
                .parse()
                .unwrap();
            (step, count)
        };
        let (_, before) = health().await;
        starting.phase("opening the database");
        let mut migrating = starting.ticker();
        migrating();
        let (step, after) = health().await;
        assert_eq!(step, "opening the database");
        assert_eq!(after, before + 2);
        let app = reqwest::get(format!("http://{addr}/app")).await.unwrap();
        assert_eq!(app.status(), 503);
        early.stop().await;
    }

    #[tokio::test]
    async fn stopping_doesnt_wait_for_a_request_sent_halfway() {
        use tokio::io::AsyncWriteExt;
        let starting = Starting::default();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let early = starting.serve(listener).unwrap();
        let mut half = tokio::net::TcpStream::connect(addr).await.unwrap();
        half.write_all(b"GET /hea").await.unwrap();
        let whole = reqwest::get(format!("http://{addr}/healthz"))
            .await
            .unwrap();
        assert_eq!(whole.status(), 200);
        tokio::time::timeout(std::time::Duration::from_secs(30), early.stop())
            .await
            .expect("stopping waited on a request sent halfway");
        drop(half);
    }
}
