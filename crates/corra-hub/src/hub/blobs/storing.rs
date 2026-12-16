use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, bail};
use corra_host::{Load, Rank, Tried};
use corra_proto::now_ms;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use futures_util::{Stream, StreamExt};
use tokio::sync::{Notify, OwnedSemaphorePermit, mpsc};

use crate::blobs::{self, Content, Store, Wrote};
use crate::hub::Hub;
use crate::storage::Answered;

const BOOKKEEPING: usize = 256;
const HALF_DELETED_TRIES: usize = 600;
const HALF_DELETED_WAIT: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(in crate::hub) struct Sending(Arc<Mutex<HashMap<String, Arc<Notify>>>>);

pub(in crate::hub) struct Claim {
    sending: Arc<Mutex<HashMap<String, Arc<Notify>>>>,
    sha256: String,
    _room: Option<OwnedSemaphorePermit>,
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
            _room: None,
        })
    }

    pub(in crate::hub) fn claimed(&self, sha256: &str) -> bool {
        self.0.lock().unwrap().contains_key(sha256)
    }

    pub(in crate::hub) async fn claim_when_free(&self, sha256: &str) -> Claim {
        loop {
            if let Some(claim) = self.claim(sha256) {
                return claim;
            }
            self.wait_for(sha256).await;
        }
    }

    async fn wait_for(&self, sha: &str) {
        let notify = self.0.lock().unwrap().get(sha).cloned();
        let Some(notify) = notify else {
            return;
        };
        let notified = notify.notified();
        let mut notified = std::pin::pin!(notified);
        notified.as_mut().enable();
        let still = self
            .0
            .lock()
            .unwrap()
            .get(sha)
            .is_some_and(|n| Arc::ptr_eq(n, &notify));
        if still {
            notified.await;
        }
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
pub(in crate::hub) type Roomed = (String, Content, Option<OwnedSemaphorePermit>);
type Claimed = (String, Content, Arc<Claim>);

#[derive(Debug)]
struct Unconfirmed(String);

impl std::fmt::Display for Unconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "blob {} doesn't read back as it was written", self.0)
    }
}

impl std::error::Error for Unconfirmed {}

pub(in crate::hub) fn kib(bytes: u64) -> u32 {
    u32::try_from(bytes >> 10).unwrap_or(u32::MAX).max(1)
}

impl Hub {
    pub(crate) async fn put_blobs(&self, items: Vec<Item>, rank: impl Rank) -> Result<()> {
        let items = futures_util::stream::iter(items).map(|(sha, content)| (sha, content, None));
        self.store_blobs(items, rank).await
    }

    pub(in crate::hub) async fn store_blobs(
        &self,
        items: impl Stream<Item = Roomed> + Send + 'static,
        rank: impl Rank,
    ) -> Result<()> {
        let (to_send, sending) = mpsc::channel::<Claimed>(BOOKKEEPING);
        let (to_record, recording) = mpsc::channel::<Claimed>(BOOKKEEPING);
        tokio::try_join!(
            self.hold_all(items.boxed(), to_send),
            self.record_all(recording, rank.clone()),
            self.send_all(sending, to_record, rank),
        )?;
        Ok(())
    }

    async fn hold_all(
        &self,
        items: BoxStream<'static, Roomed>,
        to_send: mpsc::Sender<Claimed>,
    ) -> Result<()> {
        let mut batches = items.ready_chunks(BOOKKEEPING);
        while let Some(batch) = batches.next().await {
            let (mut claimed, mut taken) = (vec![], vec![]);
            for (sha, content, room) in batch {
                match self.sending.claim(&sha) {
                    Some(mut claim) => {
                        claim._room = room;
                        claimed.push((sha, content, Arc::new(claim)));
                    }
                    None => taken.push((sha, content, room)),
                }
            }
            let shas: Vec<String> = claimed.iter().map(|(sha, ..)| sha.clone()).collect();
            let held = self.db.write(move |c| blobs::hold(c, &shas)).await?;
            let mut half_deleted = vec![];
            for (item, held) in claimed.into_iter().zip(held) {
                match held {
                    Some(true) => {}
                    Some(false) => half_deleted.push(item),
                    None if to_send.send(item).await.is_err() => return Ok(()),
                    None => {}
                }
            }
            for item in half_deleted {
                if self.needs_sending(&item.0, Some(false)).await?
                    && to_send.send(item).await.is_err()
                {
                    return Ok(());
                }
            }
            for (sha, content, room) in taken {
                let mut claim = self.sending.claim_when_free(&sha).await;
                let held = self.hold_one(&sha).await?;
                if !self.needs_sending(&sha, held).await? {
                    continue;
                }
                claim._room = room;
                if to_send.send((sha, content, Arc::new(claim))).await.is_err() {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    pub(in crate::hub) async fn wait_out_deleting(&self, sha: &str) -> Result<()> {
        let held = self.hold_one(sha).await?;
        self.needs_sending(sha, held).await.map(drop)
    }

    async fn needs_sending(&self, sha: &str, mut held: Option<bool>) -> Result<bool> {
        for _ in 0..HALF_DELETED_TRIES {
            match held {
                Some(true) => return Ok(false),
                None => return Ok(true),
                Some(false) => tokio::time::sleep(HALF_DELETED_WAIT).await,
            }
            held = self.hold_one(sha).await?;
        }
        bail!("blob {sha} stayed half deleted for a minute")
    }

    async fn hold_one(&self, sha: &str) -> Result<Option<bool>> {
        let shas = vec![sha.to_string()];
        let mut held = self.db.write(move |c| blobs::hold(c, &shas)).await?;
        Ok(held.pop().flatten())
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
        .map(move |item| sending_job(store.clone(), item))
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

    async fn record_all(
        &self,
        mut recording: mpsc::Receiver<Claimed>,
        rank: impl Rank,
    ) -> Result<()> {
        let mut batch = Vec::with_capacity(BOOKKEEPING);
        let mut again = futures_util::stream::FuturesUnordered::new();
        let mut open = true;
        while open || !again.is_empty() {
            tokio::select! {
                Some(stored) = again.next(), if !again.is_empty() => stored?,
                n = recording.recv_many(&mut batch, BOOKKEEPING), if open => {
                    if n == 0 {
                        open = false;
                        continue;
                    }
                    let usable = self.record(&batch).await?;
                    for (item, usable) in batch.drain(..).zip(usable) {
                        if !usable {
                            again.push(self.store_again(item, rank.clone()));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    async fn record(&self, items: &[Claimed]) -> Result<Vec<bool>> {
        let rows: Vec<(String, u64)> = items
            .iter()
            .map(|(sha, content, _)| (sha.clone(), content.size()))
            .collect();
        let now = now_ms();
        self.db
            .write(move |c| -> rusqlite::Result<Vec<bool>> {
                rows.iter()
                    .map(|(sha, size)| blobs::record(c, sha, *size, now))
                    .collect()
            })
            .await
    }

    async fn store_again(&self, item: Claimed, rank: impl Rank) -> Result<()> {
        if !self.needs_sending(&item.0, Some(false)).await? {
            return Ok(());
        }
        let job = sending_job(self.store.clone(), item);
        let sent = self
            .transfers
            .flow(rank, futures_util::stream::iter([job]), false);
        let item = std::pin::pin!(sent)
            .next()
            .await
            .expect("one transfer gives one result")?;
        if self.record(std::slice::from_ref(&item)).await?.pop() != Some(true) {
            bail!("blob {} was deleted again while it was stored", item.0);
        }
        Ok(())
    }
}

type Job = Box<dyn FnMut() -> BoxFuture<'static, Tried<Claimed, anyhow::Error>> + Send>;

fn sending_job(store: Store, (sha256, content, claim): Claimed) -> (Load, Job) {
    let load = match &content {
        Content::Bytes(b) => Load::in_memory(b.len() as u64),
        Content::Spooled(s) => Load::streamed(s.size),
    };
    let job: Job = Box::new(move || {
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
    });
    (load, job)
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::body::Bytes;
    use corra_host::{Host, Priority, UNIT};

    use super::*;
    use crate::blobs::sha256_hex;

    struct Counted {
        bytes: Vec<u8>,
        live: Arc<AtomicUsize>,
    }

    impl AsRef<[u8]> for Counted {
        fn as_ref(&self) -> &[u8] {
            &self.bytes
        }
    }

    impl Drop for Counted {
        fn drop(&mut self) {
            self.live.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn a_chunk_keeps_its_room_in_the_move_until_it_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        let host = Host {
            cores: 1,
            memory: 256 << 20,
        };
        let room = (host.budget() / UNIT) as usize;
        let db = crate::db::Db::open(
            &dir.path().join("corra.db"),
            crate::db::Checkpoints::Sqlite,
            || {},
        )
        .unwrap();
        let secrets = crate::secrets::Secrets::open(db.clone(), dir.path())
            .await
            .unwrap();
        let hub = Hub::for_host(
            host,
            db,
            crate::providers::Providers::new("http://127.0.0.1".into()),
            secrets,
            dir.path().to_path_buf(),
            Store::new(dir.path(), None),
        );
        let mut shut = vec![];
        while shut.len() < hub.transfers.allowed() {
            shut.push(
                hub.transfers
                    .slot(Priority::Waited, Load::in_memory(UNIT))
                    .await,
            );
        }
        let live = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let (pulled, mut pulls) = tokio::sync::watch::channel(0usize);
        let chunks = futures_util::stream::iter(0..room * 3).then({
            let (live, most, pool) = (live.clone(), most.clone(), hub.move_room.clone());
            move |i| {
                let mut bytes = vec![0u8; UNIT as usize];
                bytes[..8].copy_from_slice(&(i as u64).to_le_bytes());
                let sha = sha256_hex(&bytes);
                let now = live.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now, Ordering::SeqCst);
                pulled.send_modify(|n| *n += 1);
                let (live, pool) = (live.clone(), pool.clone());
                async move {
                    let held = pool.acquire_many_owned(kib(UNIT)).await.ok();
                    let content = Content::Bytes(Bytes::from_owner(Counted { bytes, live }));
                    (sha, content, held)
                }
            }
        });
        let storing = tokio::spawn({
            let hub = hub.clone();
            async move { hub.store_blobs(chunks, Priority::Background).await }
        });
        pulls.wait_for(|n| *n >= room).await.unwrap();
        drop(shut);
        storing.await.unwrap().unwrap();
        assert_eq!(live.load(Ordering::SeqCst), 0);
        let most = most.load(Ordering::SeqCst);
        assert!(
            most <= room + 1,
            "the move held {most} chunks at once with room for {room}"
        );
    }
}
