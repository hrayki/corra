use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rmcp::model::{ProgressNotificationParam, ProgressToken, RequestId};
use tokio::sync::{Mutex, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::ask::{Caller, Progress};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub quiet: Duration,
    pub total: Duration,
    pub list: Duration,
    pub answer_bytes: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            quiet: Duration::from_secs(300),
            total: Duration::from_secs(3600),
            list: Duration::from_secs(30),
            answer_bytes: 16 << 20,
        }
    }
}

#[derive(Clone, Copy)]
struct Clock {
    heard: Instant,
    ends: Instant,
    asking: usize,
    asked: Instant,
}

pub(crate) struct Call {
    pub(crate) caller: Arc<dyn Caller>,
    pub(crate) over: CancellationToken,
    clock: watch::Sender<Clock>,
    quiet: Duration,
}

impl Call {
    pub(crate) fn new(caller: Arc<dyn Caller>, limits: &Limits) -> Arc<Call> {
        let now = Instant::now();
        let clock = Clock {
            heard: now,
            ends: now + limits.total,
            asking: 0,
            asked: now,
        };
        Arc::new(Call {
            caller,
            over: CancellationToken::new(),
            clock: watch::Sender::new(clock),
            quiet: limits.quiet,
        })
    }

    pub(crate) fn heard(&self) {
        self.clock.send_modify(|clock| clock.heard = Instant::now());
    }

    pub(crate) fn asking(&self) -> Asking<'_> {
        self.clock.send_modify(|clock| {
            if clock.asking == 0 {
                clock.asked = Instant::now();
            }
            clock.asking += 1;
        });
        Asking(self)
    }

    pub(crate) async fn out_of_time(&self) {
        let mut clock = self.clock.subscribe();
        loop {
            let now = *clock.borrow_and_update();
            let runs_out = tokio::time::sleep_until(now.ends.min(now.heard + self.quiet));
            tokio::select! {
                () = runs_out, if now.asking == 0 => return,
                _ = clock.changed() => {}
            }
        }
    }
}

pub(crate) struct Asking<'a>(&'a Call);

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.0.clock.send_modify(|clock| {
            clock.asking -= 1;
            if clock.asking == 0 {
                let now = Instant::now();
                clock.ends += now - clock.asked;
                clock.heard = now;
            }
        });
    }
}

struct Waiting {
    since: Instant,
    token: ProgressToken,
    call: Arc<Call>,
}

#[derive(Clone, Default)]
pub(crate) struct Calls(Arc<Mutex<HashMap<RequestId, Waiting>>>);

pub(crate) struct Entry<'a>(tokio::sync::MutexGuard<'a, HashMap<RequestId, Waiting>>);

impl Entry<'_> {
    pub(crate) fn add(&mut self, id: RequestId, token: ProgressToken, call: Arc<Call>) {
        let since = Instant::now();
        self.0.insert(id, Waiting { since, token, call });
    }
}

impl Calls {
    pub(crate) async fn entry(&self) -> Entry<'_> {
        Entry(self.0.lock().await)
    }

    pub(crate) async fn done(&self, id: &RequestId) {
        self.0.lock().await.remove(id);
    }

    pub(crate) async fn that_asked(&self, id: Option<&RequestId>) -> Option<Arc<Call>> {
        let calls = self.0.lock().await;
        if let Some(waiting) = id.and_then(|id| calls.get(id)) {
            return Some(waiting.call.clone());
        }
        let newest = calls.values().max_by_key(|waiting| waiting.since)?;
        Some(newest.call.clone())
    }

    pub(crate) async fn progress(&self, said: ProgressNotificationParam) {
        let calls = self.0.lock().await;
        let Some(waiting) = calls.values().find(|w| w.token == said.progress_token) else {
            return;
        };
        waiting.call.heard();
        waiting.call.caller.progress(Progress {
            done: said.progress,
            total: said.total,
            message: said.message,
        });
    }

    pub(crate) async fn link_finished(&self, id: &str) {
        for waiting in self.0.lock().await.values() {
            waiting.call.caller.link_finished(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn call() -> Arc<Call> {
        let limits = Limits {
            quiet: 10 * SECOND,
            total: 30 * SECOND,
            ..Limits::default()
        };
        Call::new(Arc::new(()), &limits)
    }

    async fn ran_for(call: &Call, start: Instant) -> u64 {
        call.out_of_time().await;
        (Instant::now() - start).as_secs()
    }

    #[tokio::test(start_paused = true)]
    async fn a_quiet_server_runs_out_of_time_and_a_busy_one_only_in_the_end() {
        let start = Instant::now();
        assert_eq!(ran_for(&call(), start).await, 10);

        let (busy, start) = (call(), Instant::now());
        let keeps_talking = async {
            loop {
                tokio::time::sleep(5 * SECOND).await;
                busy.heard();
            }
        };
        tokio::select! {
            () = keeps_talking => {}
            seconds = ran_for(&busy, start) => assert_eq!(seconds, 30),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_time_a_person_takes_to_answer_isnt_held_against_the_server() {
        let (call, start) = (call(), Instant::now());
        let person = async {
            tokio::time::sleep(5 * SECOND).await;
            let asking = call.asking();
            tokio::time::sleep(1000 * SECOND).await;
            drop(asking);
            std::future::pending::<()>().await;
        };
        tokio::select! {
            () = person => {}
            seconds = ran_for(&call, start) => assert_eq!(seconds, 1015),
        }
    }
}
