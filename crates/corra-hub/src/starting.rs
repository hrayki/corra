use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use corra_proto::launcher::{PROGRESS_HEADER, STARTING_HEADER};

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

    pub fn ticker(&self) -> impl FnMut() -> bool + Send + 'static {
        let me = self.clone();
        move || {
            me.tick();
            false
        }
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

    fn answer(&self, health: bool) -> Response {
        let phase = self.inner.phase.lock().unwrap().0;
        let ticks = self.inner.ticks.load(Ordering::Relaxed).to_string();
        if !health {
            return (StatusCode::SERVICE_UNAVAILABLE, "Corra is starting").into_response();
        }
        (
            [
                ("access-control-allow-origin", "*".to_string()),
                (STARTING_HEADER, phase.to_string()),
                (PROGRESS_HEADER, ticks),
            ],
            format!("starting: {phase}"),
        )
            .into_response()
    }

    pub fn serve(&self, listener: std::net::TcpListener) -> std::io::Result<Early> {
        listener.set_nonblocking(true)?;
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let stop = Arc::new(tokio::sync::Notify::new());
        let stopped = stop.clone();
        let health = self.clone();
        let other = self.clone();
        let app = axum::Router::new()
            .route(
                "/healthz",
                axum::routing::get(move || std::future::ready(health.answer(true))),
            )
            .fallback(move || std::future::ready(other.answer(false)));
        let server = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app)
                .with_graceful_shutdown(async move { stopped.notified().await })
                .await
            {
                tracing::warn!("the start-up answers stopped: {e}");
            }
        });
        Ok(Early { stop, server })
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
        assert!(!migrating());
        let (step, after) = health().await;
        assert_eq!(step, "opening the database");
        assert_eq!(after, before + 2);
        let app = reqwest::get(format!("http://{addr}/app")).await.unwrap();
        assert_eq!(app.status(), 503);
        early.stop().await;
    }
}
