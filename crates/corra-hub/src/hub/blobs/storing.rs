use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, bail};
use corra_host::{Load, Rank, Tried};
use corra_proto::now_ms;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use futures_util::{Stream, StreamExt};
use tokio::sync::{Notify, mpsc};

use crate::blobs::{self, Content, Store, Wrote};
use crate::hub::Hub;
use crate::storage::Answered;

const BOOKKEEPING: usize = 256;
const HALF_DELETED_TRIES: usize = 600;

#[derive(Default)]
pub(in crate::hub) struct Sending(Arc<Mutex<HashMap<String, Arc<Notify>>>>);

struct Claim {
    sending: Arc<Mutex<HashMap<String, Arc<Notify>>>>,
    sha256: String,
}

impl Sending {
    fn claim(&self, sha256: &str) -> Option<Claim> {
        let mut sending = self.0.lock().unwrap();
        if sending.contains_key(sha256) {
            return None;
        }
        sending.insert(sha256.to_string(), Arc::new(Notify::new()));
        Some(Claim {
            sending: self.0.clone(),
            sha256: sha256.to_string(),
        })
    }

    async fn wait_for(&self, shas: &[String]) -> bool {
        let mut waited = false;
        for sha in shas {
            let notify = self.0.lock().unwrap().get(sha).cloned();
            let Some(notify) = notify else {
                continue;
            };
            let notified = notify.notified();
            let mut notified = std::pin::pin!(notified);
            notified.as_mut().enable();
            if self.0.lock().unwrap().contains_key(sha) {
                notified.await;
            }
            waited = true;
        }
        waited
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let notify = self.sending.lock().unwrap().remove(&self.sha256);
        if let Some(notify) = notify {
            notify.notify_waiters();
        }
    }
}

type Item = (String, Content);
type Claimed = (String, Content, Arc<Claim>);

#[derive(Debug)]
struct Unconfirmed(String);

impl std::fmt::Display for Unconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "blob {} doesn't read back as it was written", self.0)
    }
}

impl std::error::Error for Unconfirmed {}

impl Hub {
    pub(crate) async fn put_blobs(&self, items: Vec<Item>, rank: impl Rank) -> Result<()> {
        self.store_blobs(futures_util::stream::iter(items), rank)
            .await
    }

    pub(crate) async fn store_blobs(
        &self,
        items: impl Stream<Item = Item> + Send + 'static,
        rank: impl Rank,
    ) -> Result<()> {
        let mut later = self.store_some(items.boxed(), rank.clone()).await?;
        let mut half_deleted = 0;
        while !later.is_empty() {
            let shas: Vec<String> = later.iter().map(|(sha, _)| sha.clone()).collect();
            if !self.sending.wait_for(&shas).await {
                half_deleted += 1;
                if half_deleted == HALF_DELETED_TRIES {
                    bail!("blobs stayed half deleted for a minute");
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let again = futures_util::stream::iter(later).boxed();
            later = self.store_some(again, rank.clone()).await?;
        }
        Ok(())
    }

    async fn store_some(
        &self,
        items: BoxStream<'static, Item>,
        rank: impl Rank,
    ) -> Result<Vec<Item>> {
        let (to_send, sending) = mpsc::channel::<Claimed>(BOOKKEEPING);
        let (to_record, recording) = mpsc::channel::<Claimed>(BOOKKEEPING);
        let (held_later, recorded_later, ()) = tokio::try_join!(
            self.hold_all(items, to_send),
            self.record_all(recording),
            self.send_all(sending, to_record, rank),
        )?;
        Ok(held_later.into_iter().chain(recorded_later).collect())
    }

    async fn hold_all(
        &self,
        items: BoxStream<'static, Item>,
        to_send: mpsc::Sender<Claimed>,
    ) -> Result<Vec<Item>> {
        let mut later = vec![];
        let mut batches = items.ready_chunks(BOOKKEEPING);
        while let Some(batch) = batches.next().await {
            let shas: Vec<String> = batch.iter().map(|(sha, _)| sha.clone()).collect();
            let held = self.db.write(move |c| blobs::hold(c, &shas)).await?;
            for ((sha, content), held) in batch.into_iter().zip(held) {
                let claim = match held {
                    Some(true) => continue,
                    Some(false) => None,
                    None => self.sending.claim(&sha),
                };
                let Some(claim) = claim else {
                    later.push((sha, content));
                    continue;
                };
                if to_send.send((sha, content, Arc::new(claim))).await.is_err() {
                    return Ok(later);
                }
            }
        }
        Ok(later)
    }

    async fn send_all(
        &self,
        sending: mpsc::Receiver<Claimed>,
        to_record: mpsc::Sender<Claimed>,
        rank: impl Rank,
    ) -> Result<()> {
        let store = self.store.clone();
        let jobs = futures_util::stream::unfold(sending, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        })
        .map(move |(sha, content, claim)| {
            let load = match &content {
                Content::Bytes(b) => Load::in_memory(b.len() as u64),
                Content::Spooled(s) => Load::streamed(s.size),
            };
            let job = sending_job(store.clone(), sha, content, claim);
            (load, job)
        })
        .boxed();
        let sent = self.transfers.flow(rank, jobs, false);
        let mut sent = std::pin::pin!(sent);
        while let Some(sent) = sent.next().await {
            if to_record.send(sent?).await.is_err() {
                break;
            }
        }
        Ok(())
    }

    async fn record_all(&self, mut recording: mpsc::Receiver<Claimed>) -> Result<Vec<Item>> {
        let mut later = vec![];
        let mut batch = Vec::with_capacity(BOOKKEEPING);
        while recording.recv_many(&mut batch, BOOKKEEPING).await > 0 {
            let rows: Vec<(String, u64)> = batch
                .iter()
                .map(|(sha, content, _): &Claimed| (sha.clone(), content.size()))
                .collect();
            let now = now_ms();
            let usable = self
                .db
                .write(move |c| -> rusqlite::Result<Vec<bool>> {
                    rows.iter()
                        .map(|(sha, size)| blobs::record(c, sha, *size, now))
                        .collect()
                })
                .await?;
            for ((sha, content, claim), usable) in batch.drain(..).zip(usable) {
                drop(claim);
                if !usable {
                    later.push((sha, content));
                }
            }
        }
        Ok(later)
    }
}

type Job = Box<dyn FnMut() -> BoxFuture<'static, Tried<Claimed, anyhow::Error>> + Send>;

fn sending_job(store: Store, sha256: String, content: Content, claim: Arc<Claim>) -> Job {
    Box::new(move || {
        let (store, sha256, content) = (store.clone(), sha256.clone(), content.clone());
        let claim = claim.clone();
        Box::pin(async move {
            match tried_by(write_and_confirm(&store, &sha256, &content).await) {
                Tried::Done(()) => Tried::Done((sha256, content, claim)),
                Tried::Throttled(e) => Tried::Throttled(e),
                Tried::Failed(e) => Tried::Failed(e),
                Tried::Refused(e) => Tried::Refused(e),
            }
        })
    })
}

async fn write_and_confirm(store: &Store, sha256: &str, content: &Content) -> Result<()> {
    if store.write(sha256, content.clone()).await? == Wrote::Created {
        return Ok(());
    }
    let size = content.size();
    if store.verify(sha256, size).await? {
        return Ok(());
    }
    store.write(sha256, content.clone()).await?;
    if !store.verify(sha256, size).await? {
        return Err(Unconfirmed(sha256.to_string()).into());
    }
    Ok(())
}

fn tried_by<T>(result: Result<T>) -> Tried<T, anyhow::Error> {
    let e = match result {
        Ok(out) => return Tried::Done(out),
        Err(e) => e,
    };
    match e
        .downcast_ref::<Answered>()
        .map(|a| (a.status.as_u16(), a.timed_out))
    {
        Some((_, true)) => return Tried::Throttled(e),
        Some((status, false)) => return Tried::answered(status, e),
        None => {}
    }
    if e.is::<Unconfirmed>() {
        return Tried::Failed(e);
    }
    let sent = e
        .chain()
        .find_map(|c| c.downcast_ref::<reqwest::Error>())
        .map(reqwest::Error::is_timeout);
    match sent {
        Some(true) => Tried::Throttled(e),
        Some(false) => Tried::Failed(e),
        None => Tried::Refused(e),
    }
}
