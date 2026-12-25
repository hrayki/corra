use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, bail};
use corra_hub::storage::{
    AccessEnds, Cond, Lease, LeaseStore, Lost, Put, Timing, holding, keep, release, take,
};

#[derive(Default)]
struct Bucket {
    object: Mutex<Option<(Lease, String)>>,
    down: AtomicBool,
    puts: tokio::sync::watch::Sender<usize>,
    ends: AccessEnds,
}

fn content_tag(lease: &Lease) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(lease).unwrap().hash(&mut h);
    format!("\"{:x}\"", h.finish())
}

#[async_trait::async_trait]
impl LeaseStore for Bucket {
    fn ends(&self) -> &AccessEnds {
        &self.ends
    }

    async fn get(&self) -> Result<Option<(Lease, String)>> {
        if self.down.load(Ordering::SeqCst) {
            bail!("unreachable");
        }
        Ok(self.object.lock().unwrap().clone())
    }

    async fn put(&self, lease: &Lease, cond: Cond) -> Result<Put> {
        if self.down.load(Ordering::SeqCst) {
            bail!("unreachable");
        }
        let mut obj = self.object.lock().unwrap();
        let ok = match (&cond, &*obj) {
            (Cond::Absent, None) => true,
            (Cond::Match(want), Some((_, tag))) => want == tag,
            _ => false,
        };
        if !ok {
            return Ok(Put::Conflict);
        }
        *obj = Some((lease.clone(), content_tag(lease)));
        self.puts.send_modify(|n| *n += 1);
        Ok(Put::Done)
    }
}

const FAST: Timing = Timing {
    renew: Duration::from_millis(20),
    give_up: Duration::from_millis(150),
    stale_ms: 300,
    poll: Duration::from_millis(10),
};

fn left_stale(b: &Bucket, holder: &str) {
    let lease = Lease {
        holder: holder.into(),
        at: corra_proto::now_ms() - FAST.stale_ms - 1,
        released: false,
        access_ends: 0,
    };
    let tag = content_tag(&lease);
    *b.object.lock().unwrap() = Some((lease, tag));
}

fn holder(b: &Bucket) -> Option<String> {
    b.object
        .lock()
        .unwrap()
        .as_ref()
        .map(|(l, _)| l.holder.clone())
}

#[tokio::test(start_paused = true)]
async fn the_second_hub_waits_while_the_first_renews_and_takes_over_at_handover() {
    let b = Arc::new(Bucket::default());
    take(b.as_ref(), "one", FAST).await.unwrap();
    let released = Arc::new(AtomicBool::new(false));
    let first = {
        let (b, r) = (b.clone(), released.clone());
        tokio::spawn(async move { keep(b.as_ref(), "one", FAST, &r).await })
    };
    let second = {
        let b = b.clone();
        tokio::spawn(async move { take(b.as_ref(), "two", FAST).await })
    };
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!second.is_finished(), "took the lease from a live hub");
    assert_eq!(holder(&b).as_deref(), Some("one"));

    released.store(true, Ordering::SeqCst);
    assert_eq!(first.await.unwrap(), None);
    release(b.as_ref(), "one").await.unwrap();
    tokio::time::timeout(Duration::from_millis(200), second)
        .await
        .expect("a released lease wasn't taken at once")
        .unwrap()
        .unwrap();
    assert_eq!(holder(&b).as_deref(), Some("two"));
}

#[tokio::test]
async fn a_stale_lease_is_taken_and_its_old_holder_stops() {
    let b = Arc::new(Bucket::default());
    left_stale(&b, "one");
    take(b.as_ref(), "two", FAST).await.unwrap();
    assert_eq!(holder(&b).as_deref(), Some("two"));
    let never = AtomicBool::new(false);
    assert_eq!(
        keep(b.as_ref(), "one", FAST, &never).await,
        Some(Lost::TakenBy("two".into()))
    );
}

#[tokio::test(start_paused = true)]
async fn a_hub_that_cant_renew_stops_before_its_lease_goes_stale() {
    let b = Arc::new(Bucket::default());
    take(b.as_ref(), "one", FAST).await.unwrap();
    b.down.store(true, Ordering::SeqCst);
    let never = AtomicBool::new(false);
    let stopped = tokio::time::timeout(
        Duration::from_millis(FAST.stale_ms as u64),
        keep(b.as_ref(), "one", FAST, &never),
    )
    .await;
    assert_eq!(stopped, Ok(Some(Lost::Unreachable)));
}

#[tokio::test(start_paused = true)]
async fn two_hubs_starting_at_once_get_one_lease() {
    let mut trials = tokio::task::JoinSet::new();
    for _ in 0..50 {
        trials.spawn(async {
            let b = Arc::new(Bucket::default());
            let racers: Vec<_> = ["one", "two", "three"]
                .into_iter()
                .map(|h| {
                    let b = b.clone();
                    tokio::spawn(async move {
                        tokio::time::timeout(Duration::from_millis(100), take(b.as_ref(), h, FAST))
                            .await
                            .is_ok()
                    })
                })
                .collect();
            let mut won = 0;
            for r in racers {
                won += r.await.unwrap() as usize;
            }
            won
        });
    }
    while let Some(won) = trials.join_next().await {
        assert_eq!(won.unwrap(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn a_hub_renews_its_lease_while_it_restores() {
    let b = Arc::new(Bucket::default());
    take(b.as_ref(), "one", FAST).await.unwrap();
    let mut puts = b.puts.subscribe();
    let taken = *puts.borrow_and_update();
    let restored = Arc::new(tokio::sync::Notify::new());
    let restoring = {
        let (b, restored) = (b.clone(), restored.clone());
        tokio::spawn(async move {
            holding(b.as_ref(), "one", FAST, async {
                restored.notified().await;
                Ok(())
            })
            .await
        })
    };
    let renewals = 20;
    puts.wait_for(|n| *n >= taken + renewals).await.unwrap();
    assert!(!restoring.is_finished());
    restored.notify_one();
    restoring.await.unwrap().unwrap();
    assert_eq!(holder(&b).as_deref(), Some("one"));
}

#[tokio::test(start_paused = true)]
async fn a_restore_stops_when_another_hub_takes_the_lease() {
    let b = Arc::new(Bucket::default());
    take(b.as_ref(), "one", FAST).await.unwrap();
    let restoring = {
        let b = b.clone();
        tokio::spawn(async move {
            holding(
                b.as_ref(),
                "one",
                FAST,
                std::future::pending::<Result<()>>(),
            )
            .await
        })
    };
    left_stale(&b, "two");
    restoring.await.unwrap().unwrap_err();
    assert_eq!(holder(&b).as_deref(), Some("two"));
}

#[tokio::test]
async fn a_hub_cant_release_a_lease_it_lost() {
    let b = Bucket::default();
    left_stale(&b, "one");
    take(&b, "two", FAST).await.unwrap();
    assert!(release(&b, "one").await.is_err());
    assert_eq!(holder(&b).as_deref(), Some("two"));
}

#[tokio::test]
async fn the_lease_carries_how_often_access_ended_to_the_next_hub() {
    let st = Bucket::default();
    assert_eq!(take(&st, "one", FAST).await.unwrap(), 0);
    let (mut lease, tag) = st.get().await.unwrap().unwrap();
    lease.access_ends = 7;
    st.put(&lease, Cond::Match(tag)).await.unwrap();
    release(&st, "one").await.unwrap();
    assert_eq!(take(&st, "two", FAST).await.unwrap(), 7);
    let (held, _) = st.get().await.unwrap().unwrap();
    assert_eq!((held.holder.as_str(), held.access_ends), ("two", 7));
}

#[tokio::test]
async fn ended_access_reaches_the_lease_at_once_and_not_at_the_next_renewal() {
    let st = Arc::new(Bucket::default());
    let slow = Timing {
        renew: Duration::from_secs(3600),
        ..FAST
    };
    take(st.as_ref(), "one", slow).await.unwrap();
    let mut puts = st.puts.subscribe();
    let kept = st.clone();
    let keeping = tokio::spawn(async move {
        let never = AtomicBool::new(false);
        keep(kept.as_ref(), "one", slow, &never).await
    });
    puts.wait_for(|n| *n >= 2).await.unwrap();
    st.ends().note(9);
    tokio::time::timeout(Duration::from_secs(5), puts.wait_for(|n| *n >= 3))
        .await
        .expect("the lease waited for its next renewal")
        .unwrap();
    assert_eq!(st.get().await.unwrap().unwrap().0.access_ends, 9);
    keeping.abort();
}
