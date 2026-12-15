use std::time::Duration;

use std::sync::Arc;

use anyhow::{Result, bail};
use axum::body::{Body, Bytes};
use corra_host::{Priority, Rank, Tried};
use corra_proto::{Event, InputPart, now_ms};
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use futures_util::{Stream, StreamExt};
use tokio::sync::mpsc;

use super::Hub;
use crate::blobs::{self, Content, GRACE_MS, Reading, Spooled, Store, Wrote, sha256_hex};
use crate::storage::{Answered, BlobUpload};

const SWEEP_BATCH: usize = 500;
const BOOKKEEPING: usize = 256;
pub const IMAGE_BLOB_BYTES: u64 = 64 << 20;

#[derive(Debug)]
pub enum Refused {
    TooBig,
    NotItsHash,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::TooBig => write!(f, "an image blob is at most {IMAGE_BLOB_BYTES} bytes"),
            Refused::NotItsHash => write!(f, "the image doesn't match its hash"),
        }
    }
}

impl std::error::Error for Refused {}

impl Hub {
    pub async fn put_blob(&self, bytes: Vec<u8>) -> Result<String> {
        let sha = sha256_hex(&bytes);
        self.put_blob_as(&sha, bytes.into()).await?;
        Ok(sha)
    }

    pub(crate) async fn put_blob_as(&self, sha256: &str, bytes: Bytes) -> Result<()> {
        self.put_blobs(
            vec![(sha256.to_string(), Content::Bytes(bytes))],
            Priority::Waited,
        )
        .await
    }

    pub(crate) async fn spool(&self, body: Body, limit: u64) -> Result<Option<Spooled>> {
        self.store.spool(body.into_data_stream(), limit).await
    }

    pub(crate) async fn put_spooled(&self, spooled: Spooled) -> Result<String> {
        let sha256 = spooled.sha256.clone();
        self.put_blobs(
            vec![(sha256.clone(), Content::Spooled(Arc::new(spooled)))],
            Priority::Waited,
        )
        .await?;
        Ok(sha256)
    }

    pub(crate) async fn put_blobs(
        &self,
        items: Vec<(String, Content)>,
        rank: impl Rank,
    ) -> Result<()> {
        self.store_blobs(futures_util::stream::iter(items), rank)
            .await
    }

    pub(crate) async fn store_blobs(
        &self,
        items: impl Stream<Item = (String, Content)> + Send + 'static,
        rank: impl Rank,
    ) -> Result<()> {
        let mut later = self.store_some(items.boxed(), rank.clone()).await?;
        for _ in 0..600 {
            if later.is_empty() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            let again = futures_util::stream::iter(later).boxed();
            later = self.store_some(again, rank.clone()).await?;
        }
        bail!("blobs stayed half deleted for a minute")
    }

    async fn store_some(
        &self,
        items: BoxStream<'static, (String, Content)>,
        rank: impl Rank,
    ) -> Result<Vec<(String, Content)>> {
        let (to_send, sending) = mpsc::channel::<(String, Content)>(BOOKKEEPING);
        let (to_record, recording) = mpsc::channel(BOOKKEEPING);
        let (held_later, (recorded_later, existed), ()) = tokio::try_join!(
            self.hold_all(items, to_send),
            self.record_all(recording),
            self.send_all(sending, to_record, rank.clone()),
        )?;
        let confirming = self.transfers.flow(
            rank,
            jobs(futures_util::stream::iter(existed), &self.store, confirm),
            false,
        );
        let mut confirming = std::pin::pin!(confirming);
        while let Some(confirmed) = confirming.next().await {
            confirmed?;
        }
        Ok(held_later.into_iter().chain(recorded_later).collect())
    }

    async fn hold_all(
        &self,
        items: BoxStream<'static, (String, Content)>,
        to_send: mpsc::Sender<(String, Content)>,
    ) -> Result<Vec<(String, Content)>> {
        let mut later = vec![];
        let mut batches = items.ready_chunks(BOOKKEEPING);
        while let Some(batch) = batches.next().await {
            let shas: Vec<String> = batch.iter().map(|(sha, _)| sha.clone()).collect();
            let held = self.db.write(move |c| blobs::hold(c, &shas)).await?;
            for (item, held) in batch.into_iter().zip(held) {
                match held {
                    Some(true) => {}
                    Some(false) => later.push(item),
                    None if to_send.send(item).await.is_err() => return Ok(later),
                    None => {}
                }
            }
        }
        Ok(later)
    }

    async fn send_all(
        &self,
        sending: mpsc::Receiver<(String, Content)>,
        to_record: mpsc::Sender<(String, Content, Wrote)>,
        rank: impl Rank,
    ) -> Result<()> {
        let items = futures_util::stream::unfold(sending, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let sent = self
            .transfers
            .flow(rank, jobs(items, &self.store, write), false);
        let mut sent = std::pin::pin!(sent);
        while let Some(wrote) = sent.next().await {
            if to_record.send(wrote?).await.is_err() {
                break;
            }
        }
        Ok(())
    }

    async fn record_all(
        &self,
        mut recording: mpsc::Receiver<(String, Content, Wrote)>,
    ) -> Result<(Vec<(String, Content)>, Vec<(String, Content)>)> {
        let (mut later, mut existed) = (vec![], vec![]);
        let mut batch = Vec::with_capacity(BOOKKEEPING);
        while recording.recv_many(&mut batch, BOOKKEEPING).await > 0 {
            let rows: Vec<(String, u64)> = batch
                .iter()
                .map(|(sha, content, _): &(String, Content, Wrote)| (sha.clone(), content.size()))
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
            for ((sha, content, wrote), usable) in batch.drain(..).zip(usable) {
                if !usable {
                    later.push((sha, content));
                } else if wrote == Wrote::Existed {
                    existed.push((sha, content));
                }
            }
        }
        Ok((later, existed))
    }

    pub async fn blob(&self, sha256: &str) -> Result<Vec<u8>> {
        self.store.read(sha256).await
    }

    pub async fn open_blob(&self, sha256: &str) -> Result<Reading> {
        self.store.open(sha256).await
    }

    pub async fn blob_sizes(&self, shas: Vec<String>) -> Result<Vec<Option<u64>>> {
        self.db.read(move |c| blobs::sizes(c, &shas)).await
    }

    pub fn blob_upload_link(&self, sha256: &str) -> Result<Option<BlobUpload>> {
        self.store.upload_link(sha256)
    }

    pub fn blob_download_link(&self, sha256: &str) -> Option<String> {
        self.store.download_link(sha256)
    }

    pub async fn adopt_blob(&self, sha256: &str, size: u64) -> Result<bool> {
        if !self.store.is_remote() {
            return Ok(false);
        }
        let sha = sha256.to_string();
        let now = now_ms();
        if !self
            .db
            .write(move |c| blobs::record(c, &sha, size, now))
            .await?
        {
            return Ok(false);
        }
        if self.store.verify(sha256, size).await? {
            return Ok(true);
        }
        let sha = sha256.to_string();
        self.db.write(move |c| blobs::drop_unused(c, &sha)).await?;
        Ok(false)
    }

    pub async fn event_image(&self, sha256: &str) -> Result<Option<Reading>> {
        let sha = sha256.to_string();
        if !self
            .db
            .read(move |c| blobs::used_by_events(c, &sha))
            .await?
        {
            return Ok(None);
        }
        self.store.open(sha256).await.map(Some)
    }

    pub(crate) async fn have_blob(&self, sha256: &str, size: u64) -> Result<bool> {
        let have = self.blob_sizes(vec![sha256.to_string()]).await?;
        if have.first().copied().flatten() == Some(size) {
            return Ok(true);
        }
        self.adopt_blob(sha256, size).await
    }

    pub async fn confirm_images(&self, event: &mut Event) -> Result<()> {
        for part in event.parts_mut() {
            if let InputPart::File { hub_copy, .. } = part {
                *hub_copy = None;
                continue;
            }
            let InputPart::StoredImage(image) = part else {
                continue;
            };
            let mut here = true;
            for (sha256, size) in image.blobs() {
                here = here && self.have_blob(&sha256, size).await?;
            }
            if !here {
                tracing::warn!(
                    "an event names image {} that isn't in the blob store",
                    image.sha256
                );
                let name = image.name.clone().unwrap_or_else(|| "An image".into());
                *part = InputPart::Text {
                    text: format!("[{name} didn't reach the hub, so it can't be shown]"),
                };
            }
        }
        Ok(())
    }

    pub async fn put_image_blob(&self, sha256: &str, body: Body) -> Result<()> {
        let Some(spooled) = self.spool(body, IMAGE_BLOB_BYTES).await? else {
            return Err(Refused::TooBig.into());
        };
        if spooled.sha256 != sha256 {
            return Err(Refused::NotItsHash.into());
        }
        self.put_spooled(spooled).await.map(drop)
    }

    pub async fn sweep_blobs(&self, now: i64) -> Result<usize> {
        self.db.write(move |c| blobs::mark_orphans(c, now)).await?;
        let cutoff = now - GRACE_MS;
        let doomed = self
            .db
            .read(move |c| blobs::doomed(c, cutoff, SWEEP_BATCH))
            .await?;
        let mut gone = 0;
        for sha in doomed {
            let marking = sha.clone();
            if !self
                .db
                .write(move |c| blobs::start_deleting(c, &marking, cutoff))
                .await?
            {
                continue;
            }
            self.delete_blob(sha).await?;
            gone += 1;
        }
        Ok(gone + self.sweep_unrecorded(now).await?)
    }

    async fn sweep_unrecorded(&self, now: i64) -> Result<usize> {
        let cutoff = now - GRACE_MS;
        let mut gone = 0;
        let mut after = None;
        loop {
            let (page, next) = self.store.list(after).await?;
            let old: Vec<String> = page
                .into_iter()
                .filter(|l| l.modified_ms < cutoff)
                .map(|l| l.sha256)
                .collect();
            let unrecorded = self.db.read(move |c| blobs::rowless(c, &old)).await?;
            for sha in unrecorded {
                let claiming = sha.clone();
                if self
                    .db
                    .write(move |c| blobs::claim_rowless(c, &claiming, now))
                    .await?
                {
                    self.delete_blob(sha).await?;
                    gone += 1;
                }
            }
            match next {
                Some(n) => after = Some(n),
                None => return Ok(gone),
            }
        }
    }

    async fn delete_blob(&self, sha256: String) -> Result<()> {
        self.store.remove(&sha256).await?;
        self.db.write(move |c| blobs::forget(c, &sha256)).await
    }
}

type Job<T> = Box<dyn FnMut() -> BoxFuture<'static, Tried<T, anyhow::Error>> + Send>;

fn jobs<T, Fut>(
    items: impl Stream<Item = (String, Content)> + Send + 'static,
    store: &Store,
    act: fn(Store, String, Content) -> Fut,
) -> impl Stream<Item = (u64, Job<T>)> + Send + Unpin + 'static
where
    Fut: Future<Output = Result<T>> + Send + 'static,
    T: 'static,
{
    let store = store.clone();
    items
        .map(move |(sha, content)| {
            let store = store.clone();
            let bytes = content.size();
            let job: Job<T> = Box::new(move || {
                let tried = act(store.clone(), sha.clone(), content.clone());
                Box::pin(async move { tried_by(tried.await) })
            });
            (bytes, job)
        })
        .boxed()
}

async fn write(store: Store, sha256: String, content: Content) -> Result<(String, Content, Wrote)> {
    let wrote = store.write(&sha256, content.clone()).await?;
    Ok((sha256, content, wrote))
}

async fn confirm(store: Store, sha256: String, content: Content) -> Result<()> {
    let size = content.size();
    if store.verify(&sha256, size).await? {
        return Ok(());
    }
    store.write(&sha256, content).await?;
    if !store.verify(&sha256, size).await? {
        bail!("blob {sha256} doesn't read back as it was written");
    }
    Ok(())
}

fn tried_by<T>(result: Result<T>) -> Tried<T, anyhow::Error> {
    let e = match result {
        Ok(out) => return Tried::Done(out),
        Err(e) => e,
    };
    if let Some(status) = e.downcast_ref::<Answered>().map(|a| a.0.as_u16()) {
        return Tried::answered(status, e);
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
