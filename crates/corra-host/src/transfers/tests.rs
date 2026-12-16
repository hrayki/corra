use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::{mpsc, oneshot};

use super::*;
use crate::UNIT;

async fn warmed(at_least: usize) -> Transfers {
    warmed_within(1 << 30, at_least).await
}

async fn warmed_within(budget: u64, at_least: usize) -> Transfers {
    let t = Transfers::new(64, budget, Strain::default());
    while t.allowed() < at_least {
        let n = t.allowed();
        let mut slots = vec![];
        for _ in 0..n.max(4) {
            if slots.len() == n {
                tokio::time::advance(Duration::from_millis(10)).await;
                slots.drain(..).for_each(|s: Slot| s.done());
            }
            slots.push(t.slot(Priority::Background, Load::in_memory(UNIT)).await);
        }
        tokio::time::advance(Duration::from_millis(10)).await;
        slots.drain(..).for_each(|s| s.done());
    }
    t
}

#[tokio::test(start_paused = true)]
async fn a_waited_for_transfer_takes_the_next_slot_before_background_ones() {
    let t = Transfers::new(64, 1 << 30, Strain::default());
    let mut busy = vec![];
    while busy.len() < t.allowed() {
        busy.push(t.slot(Priority::Background, Load::in_memory(UNIT)).await);
    }
    let (got, mut order) = mpsc::unbounded_channel();
    for (priority, name) in [
        (Priority::Background, "background"),
        (Priority::Waited, "waited"),
    ] {
        let (t, got) = (t.clone(), got.clone());
        tokio::spawn(async move {
            let slot = t.slot(priority, Load::in_memory(UNIT)).await;
            got.send(name).unwrap();
            slot.done();
        });
        tokio::task::yield_now().await;
    }
    let first = busy.pop().unwrap();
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
        jobs.push((Load::in_memory(UNIT), move || {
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
            (Load::in_memory(UNIT), move || {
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

#[tokio::test(start_paused = true)]
async fn one_transfer_bigger_than_the_budget_leaves_room_for_the_rest() {
    let t = Transfers::new(256, 32 << 20, Strain::default());
    let big = t.slot(Priority::Waited, Load::in_memory(64 << 20)).await;
    let small = tokio::time::timeout(
        Duration::from_secs(600),
        t.slot(Priority::Waited, Load::in_memory(UNIT)),
    )
    .await;
    assert!(
        small.is_ok(),
        "a 64 KiB transfer waited behind one 64 MiB transfer"
    );
    drop(big);
}

#[tokio::test(start_paused = true)]
async fn an_ordered_flow_holds_no_more_than_its_budget_while_its_first_job_backs_off() {
    let t = Transfers::new(4, 4 * UNIT, Strain::default());
    let unyielded = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let first_tries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let jobs: Vec<_> = (0..2000usize)
        .map(|i| {
            let (unyielded, first_tries) = (unyielded.clone(), first_tries.clone());
            (Load::in_memory(UNIT), move || {
                let (unyielded, first_tries) = (unyielded.clone(), first_tries.clone());
                async move {
                    tokio::task::yield_now().await;
                    if i == 0 && first_tries.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 4 {
                        return Tried::Failed(());
                    }
                    unyielded.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Tried::<usize, ()>::Done(i)
                }
            })
        })
        .collect();
    let mut out =
        std::pin::pin!(t.flow(Priority::Background, futures_util::stream::iter(jobs), true));
    let mut peak = 0;
    let mut got = 0;
    while let Some(r) = out.next().await {
        peak = peak.max(unyielded.load(std::sync::atomic::Ordering::SeqCst));
        unyielded.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(r, Ok(got));
        got += 1;
    }
    assert_eq!(got, 2000);
    assert!(
        peak <= 4,
        "held {peak} finished transfers with a budget of 4"
    );
}

#[tokio::test(start_paused = true)]
async fn uploads_streamed_from_disk_hold_little_of_the_budget() {
    let t = warmed_within(32 << 20, 3).await;
    let first = t.slot(Priority::Background, Load::streamed(64 << 20)).await;
    let second = t.slot(Priority::Background, Load::streamed(64 << 20)).await;
    let small = tokio::time::timeout(
        Duration::from_secs(600),
        t.slot(Priority::Waited, Load::in_memory(UNIT)),
    )
    .await;
    assert!(small.is_ok(), "two uploads from disk held the whole budget");
    drop((first, second));
}

#[tokio::test(start_paused = true)]
async fn a_transfer_keeps_going_while_its_caller_is_busy_elsewhere() {
    let t = Transfers::new(64, 1 << 30, Strain::default());
    let go = Arc::new(tokio::sync::Semaphore::new(0));
    let (finished, mut ends) = mpsc::unbounded_channel();
    let jobs: Vec<_> = (0..2)
        .map(|i| {
            let (go, finished) = (go.clone(), finished.clone());
            (Load::in_memory(UNIT), move || {
                let (go, finished) = (go.clone(), finished.clone());
                async move {
                    go.acquire().await.unwrap().forget();
                    finished.send(i).unwrap();
                    Tried::<usize, ()>::Done(i)
                }
            })
        })
        .collect();
    let mut flow = Box::pin(t.flow(Priority::Waited, futures_util::stream::iter(jobs), false));
    assert!(futures_util::FutureExt::now_or_never(flow.next()).is_none());
    go.add_permits(2);
    let ended = tokio::time::timeout(Duration::from_secs(60), async {
        let mut ended = vec![ends.recv().await, ends.recv().await];
        ended.sort();
        ended
    })
    .await;
    assert_eq!(ended.ok(), Some(vec![Some(0), Some(1)]));
    let mut got: Vec<Result<usize, ()>> = flow.collect().await;
    got.sort();
    assert_eq!(got, vec![Ok(0), Ok(1)]);
}
