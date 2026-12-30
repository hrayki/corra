use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::stream::{FuturesOrdered, FuturesUnordered};
use futures_util::{Stream, StreamExt};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::Host;
use crate::limit::{Limit, Outcome, Sample};
use crate::strain::Strain;

const TRIES: u32 = 5;
const BACKOFF: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Waited,
    Background,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Load {
    bytes: u64,
    held: u64,
}

impl Load {
    pub fn in_memory(bytes: u64) -> Load {
        Load { bytes, held: bytes }
    }

    pub fn streamed(bytes: u64) -> Load {
        Load {
            bytes,
            held: bytes.min(crate::UNIT),
        }
    }
}

pub trait Rank: Clone + Send + Sync + 'static {
    fn rank(&self) -> Priority;
}

impl Rank for Priority {
    fn rank(&self) -> Priority {
        *self
    }
}

impl<F: Fn() -> Priority + Clone + Send + Sync + 'static> Rank for F {
    fn rank(&self) -> Priority {
        self()
    }
}

#[derive(Clone)]
pub struct Transfers {
    inner: Arc<Inner>,
}

struct Inner {
    gate: Mutex<Gate>,
    strain: Strain,
    origin: Instant,
}

struct Gate {
    limit: Limit,
    in_flight: usize,
    held: u64,
    waiting: [VecDeque<Waiter>; 3],
}

pub enum Tried<T, E> {
    Done(T),
    Throttled(E),
    Failed(E),
    Refused(E),
}

impl<T, E> Tried<T, E> {
    pub fn answered(status: u16, error: E) -> Tried<T, E> {
        match status {
            408 | 429 | 503 | 504 => Tried::Throttled(error),
            400..=499 => Tried::Refused(error),
            _ => Tried::Failed(error),
        }
    }
}

pub fn bucket_timed_out(status: u16, body: &str) -> bool {
    status == 400 && body.contains("<Code>RequestTimeout</Code>")
}

struct Waiter {
    bytes: u64,
    holds: u64,
    tx: oneshot::Sender<Slot>,
}

#[derive(Clone)]
pub struct Slot(Arc<Held>);

struct Held {
    inner: Arc<Inner>,
    bytes: u64,
    holds: u64,
    began: Instant,
    reported: std::sync::atomic::AtomicBool,
}

impl Transfers {
    pub fn new(most: usize, budget: u64, strain: Strain) -> Transfers {
        Transfers {
            inner: Arc::new(Inner {
                gate: Mutex::new(Gate {
                    limit: Limit::new(most, budget),
                    in_flight: 0,
                    held: 0,
                    waiting: [VecDeque::new(), VecDeque::new(), VecDeque::new()],
                }),
                strain,
                origin: Instant::now(),
            }),
        }
    }

    pub fn for_host(host: Host) -> Transfers {
        Transfers::new(host.most_at_once(), host.budget(), Strain::watch(host))
    }

    pub fn in_flight(&self) -> usize {
        self.inner.gate.lock().unwrap().in_flight
    }

    pub fn allowed(&self) -> usize {
        self.inner.gate.lock().unwrap().limit.allowed()
    }

    pub async fn slot(&self, priority: Priority, load: Load) -> Slot {
        let holds = self.inner.gate.lock().unwrap().limit.charge(load.held);
        self.take(1 + priority as usize, load.bytes, holds).await
    }

    async fn again(&self, slot: &Slot) -> Slot {
        self.take(0, slot.0.bytes, 0).await
    }

    async fn take(&self, queue: usize, bytes: u64, holds: u64) -> Slot {
        let rx = {
            let mut gate = self.inner.gate.lock().unwrap();
            let ahead = gate.waiting[..=queue].iter().any(|w| !w.is_empty());
            if !ahead && gate.limit.admits(gate.in_flight, gate.held, holds) {
                return Slot::taken(&self.inner, &mut gate, bytes, holds);
            }
            let (tx, rx) = oneshot::channel();
            gate.waiting[queue].push_back(Waiter { bytes, holds, tx });
            rx
        };
        match rx.await {
            Ok(slot) => slot,
            Err(_) => unreachable!("a waiter's sender is only dropped after it sends"),
        }
    }

    pub fn most(&self) -> usize {
        self.inner.gate.lock().unwrap().limit.most()
    }

    pub async fn run<F, Fut, T, E>(&self, priority: Priority, load: Load, job: F) -> Result<T, E>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Tried<T, E>>,
    {
        let slot = self.slot(priority, load).await;
        attempt(self.clone(), slot, job).await
    }

    pub fn flow<R, S, F, Fut, T, E>(
        &self,
        rank: R,
        jobs: S,
        ordered: bool,
    ) -> impl Stream<Item = Result<T, E>> + Send + 'static
    where
        R: Rank,
        S: Stream<Item = (Load, F)> + Send + Unpin + 'static,
        F: FnMut() -> Fut + Send + 'static,
        Fut: Future<Output = Tried<T, E>> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        let state = Flow {
            transfers: self.clone(),
            rank,
            jobs: Some(jobs),
            next: None,
            waiting: None,
            running: if ordered {
                Running::Ordered(FuturesOrdered::new())
            } else {
                Running::Unordered(FuturesUnordered::new())
            },
        };
        futures_util::stream::unfold(state, Flow::step)
    }
}

impl Gate {
    fn grant(&mut self, inner: &Arc<Inner>) -> Vec<Slot> {
        let mut unwanted = vec![];
        for queue in 0..3 {
            while let Some(w) = self.waiting[queue].front() {
                if w.tx.is_closed() {
                    self.waiting[queue].pop_front();
                    continue;
                }
                if !self.limit.admits(self.in_flight, self.held, w.holds) {
                    return unwanted;
                }
                let w = self.waiting[queue].pop_front().expect("a front waiter");
                let slot = Slot::taken(inner, self, w.bytes, w.holds);
                if let Err(slot) = w.tx.send(slot) {
                    unwanted.push(slot);
                }
            }
        }
        unwanted
    }
}

impl Slot {
    fn taken(inner: &Arc<Inner>, gate: &mut Gate, bytes: u64, holds: u64) -> Slot {
        gate.in_flight += 1;
        gate.held += holds;
        gate.limit.started(gate.in_flight);
        Slot(Arc::new(Held {
            inner: inner.clone(),
            bytes,
            holds,
            began: Instant::now(),
            reported: std::sync::atomic::AtomicBool::new(false),
        }))
    }

    pub fn done(&self) {
        self.report(Outcome::Done);
    }

    pub fn throttled(&self) {
        self.report(Outcome::Throttled);
    }

    pub fn failed(&self) {
        self.report(Outcome::Failed);
    }

    fn report(&self, outcome: Outcome) {
        let held = &self.0;
        if held
            .reported
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        let inner = &held.inner;
        let strained = inner.strain.strained();
        let now = Instant::now();
        let sample = Sample {
            began: held.began - inner.origin,
            ended: now - inner.origin,
            bytes: held.bytes,
            outcome,
        };
        let unwanted = {
            let mut gate = inner.gate.lock().unwrap();
            gate.limit.finished(sample, strained);
            gate.in_flight -= 1;
            gate.grant(inner)
        };
        drop(unwanted);
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let unwanted = {
            let mut gate = self.inner.gate.lock().unwrap();
            if !self.reported.load(std::sync::atomic::Ordering::Relaxed) {
                gate.in_flight -= 1;
            }
            gate.held -= self.holds;
            gate.grant(&self.inner)
        };
        drop(unwanted);
    }
}

struct Spawned<T>(JoinHandle<T>);

impl<T> Future for Spawned<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        match Pin::new(&mut self.0).poll(cx) {
            Poll::Ready(Ok(out)) => Poll::Ready(out),
            Poll::Ready(Err(e)) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            Poll::Ready(Err(_)) | Poll::Pending => Poll::Pending,
        }
    }
}

impl<T> Drop for Spawned<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

type Job<T> = Spawned<(T, Slot)>;

enum Running<T> {
    Ordered(FuturesOrdered<Job<T>>),
    Unordered(FuturesUnordered<Job<T>>),
}

impl<T> Running<T> {
    fn len(&self) -> usize {
        match self {
            Running::Ordered(r) => r.len(),
            Running::Unordered(r) => r.len(),
        }
    }

    fn push(&mut self, job: Job<T>) {
        match self {
            Running::Ordered(r) => r.push_back(job),
            Running::Unordered(r) => r.push(job),
        }
    }

    async fn next(&mut self) -> Option<(T, Slot)> {
        match self {
            Running::Ordered(r) => r.next().await,
            Running::Unordered(r) => r.next().await,
        }
    }
}

async fn attempt<F, Fut, T, E>(transfers: Transfers, mut slot: Slot, mut run: F) -> Result<T, E>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Tried<T, E>>,
{
    let mut tries = 1;
    loop {
        let error = match run().await {
            Tried::Done(out) => {
                slot.done();
                return Ok(out);
            }
            Tried::Refused(e) => {
                slot.failed();
                return Err(e);
            }
            Tried::Throttled(e) => {
                slot.throttled();
                e
            }
            Tried::Failed(e) => {
                slot.failed();
                e
            }
        };
        if tries == TRIES {
            return Err(error);
        }
        tokio::time::sleep(BACKOFF * 2u32.pow(tries - 1)).await;
        tries += 1;
        slot = transfers.again(&slot).await;
    }
}

struct Flow<R, S, F, T> {
    transfers: Transfers,
    rank: R,
    jobs: Option<S>,
    next: Option<(Load, F)>,
    waiting: Option<Pin<Box<dyn Future<Output = Slot> + Send>>>,
    running: Running<T>,
}

impl<R, S, F, Fut, T, E> Flow<R, S, F, Result<T, E>>
where
    R: Rank,
    S: Stream<Item = (Load, F)> + Send + Unpin + 'static,
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = Tried<T, E>> + Send + 'static,
    T: Send + 'static,
    E: Send + 'static,
{
    async fn step(mut self) -> Option<(Result<T, E>, Self)> {
        loop {
            if self.jobs.is_none() && self.next.is_none() && self.running.len() == 0 {
                return None;
            }
            if self.waiting.is_none()
                && let Some((load, _)) = &self.next
            {
                let (transfers, priority, load) = (self.transfers.clone(), self.rank.rank(), *load);
                self.waiting = Some(Box::pin(
                    async move { transfers.slot(priority, load).await },
                ));
            }
            let pulling = self.next.is_none() && self.jobs.is_some();
            tokio::select! {
                biased;
                Some((out, slot)) = self.running.next(), if self.running.len() > 0 => {
                    drop(slot);
                    return Some((out, self));
                }
                slot = async { self.waiting.as_mut().expect("a slot being waited for").await }, if self.waiting.is_some() => {
                    self.waiting = None;
                    let (_, run) = self.next.take().expect("a job waiting for its slot");
                    let held = slot.clone();
                    let job = attempt(self.transfers.clone(), slot, run);
                    self.running.push(Spawned(tokio::spawn(async move { (job.await, held) })));
                }
                job = async { self.jobs.as_mut().expect("jobs to pull").next().await }, if pulling => {
                    match job {
                        Some(job) => self.next = Some(job),
                        None => self.jobs = None,
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
