use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::{mpsc, oneshot};

use super::*;
use crate::UNIT;

async fn warmed(at_least: usize) -> Transfers {
    let t = Transfers::new(64, 1 << 30, Strain::default());
    while t.allowed() < at_least {
        let n = t.allowed();
        let mut slots = vec![];
        for _ in 0..n.max(4) {
            if slots.len() == n {
                tokio::time::advance(Duration::from_millis(10)).await;
                slots.drain(..).for_each(|s: Slot| s.done());
            }
            slots.push(t.slot(Priority::Background, UNIT).await);
        }
        tokio::time::advance(Duration::from_millis(10)).await;
        slots.drain(..).for_each(|s| s.done());
    }
    t
}

#[tokio::test(start_paused = true)]
async fn a_waited_for_transfer_takes_the_next_slot_before_background_ones() {
    let t = Transfers::new(64, 1 << 30, Strain::default());
    let first = t.slot(Priority::Background, UNIT).await;
    let (got, mut order) = mpsc::unbounded_channel();
    for (priority, name) in [
        (Priority::Background, "background"),
        (Priority::Waited, "waited"),
    ] {
        let (t, got) = (t.clone(), got.clone());
        tokio::spawn(async move {
            let slot = t.slot(priority, UNIT).await;
            got.send(name).unwrap();
            slot.done();
        });
        tokio::task::yield_now().await;
    }
    first.done();
    drop(first);
    assert_eq!(order.recv().await, Some("waited"));
    assert_eq!(order.recv().await, Some("background"));
}

#[tokio::test(start_paused = true)]
async fn the_next_transfer_starts_as_one_ends_and_ordered_results_keep_their_order() {
    let t = warmed(3).await;
    let (started, mut starts) = mpsc::unbounded_channel();
    let mut finish = vec![];
    let mut jobs = vec![];
    for i in 0..4 {
        let (tx, rx) = oneshot::channel::<()>();
        finish.push(Some(tx));
        let started = started.clone();
        let mut rx = Some(rx);
        jobs.push((UNIT, move || {
            let (started, rx) = (started.clone(), rx.take());
            async move {
                started.send(i).unwrap();
                rx.expect("one try").await.unwrap();
                Tried::<usize, ()>::Done(i)
            }
        }));
    }
    let mut out = Box::pin(t.flow(Priority::Background, futures_util::stream::iter(jobs), true));
    let mut next = tokio::spawn(async move {
        let mut got = vec![];
        while let Some(i) = out.next().await {
            got.push(i.unwrap());
        }
        got
    });
    let mut seen = vec![];
    while seen.len() < t.allowed().min(4) {
        seen.push(starts.recv().await.unwrap());
    }
    assert_eq!(seen, (0..seen.len()).collect::<Vec<_>>());
    finish[1].take().unwrap().send(()).unwrap();
    assert_eq!(starts.recv().await, Some(seen.len()));
    for tx in finish.iter_mut().filter_map(Option::take) {
        tx.send(()).unwrap();
    }
    assert_eq!((&mut next).await.unwrap(), vec![0, 1, 2, 3]);
}

#[tokio::test(start_paused = true)]
async fn a_failed_try_is_tried_again_a_refused_one_is_not_and_tries_run_out() {
    let t = Transfers::new(64, 1 << 30, Strain::default());
    let tries: Vec<Arc<std::sync::atomic::AtomicU32>> = (0..3).map(|_| Arc::default()).collect();
    let jobs: Vec<_> = tries
        .iter()
        .cloned()
        .enumerate()
        .map(|(job, n)| {
            (UNIT, move || {
                let tried = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                async move {
                    match (job, tried) {
                        (0, 3) => Tried::Done(job),
                        (0, _) => Tried::Failed(job),
                        (1, _) => Tried::Refused(job),
                        _ => Tried::Throttled(job),
                    }
                }
            })
        })
        .collect();
    let mut got: Vec<Result<usize, usize>> = t
        .flow(
            Priority::Background,
            futures_util::stream::iter(jobs),
            false,
        )
        .collect()
        .await;
    got.sort_by_key(|r| *r.as_ref().unwrap_or_else(|e| e));
    assert_eq!(got, vec![Ok(0), Err(1), Err(2)]);
    let counts: Vec<u32> = tries
        .iter()
        .map(|n| n.load(std::sync::atomic::Ordering::SeqCst))
        .collect();
    assert_eq!(counts, vec![3, 1, TRIES]);
    assert_eq!(t.in_flight(), 0);
}
