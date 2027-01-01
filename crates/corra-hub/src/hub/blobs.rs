mod inline;
mod storing;

use std::sync::Arc;

use anyhow::Result;
use axum::body::{Body, Bytes};
use corra_host::{Load, Priority};
use corra_proto::{Event, InputPart, now_ms};

use super::Hub;
use crate::blobs::{self, Content, GRACE_MS, Reading, Spooled, sha256_hex};
use crate::storage::BlobUpload;

pub(super) use inline::event_images;
pub(super) use storing::{Roomed, Sending, kib, tried_by};

const SWEEP_BATCH: usize = 500;
pub const IMAGE_BLOB_BYTES: u64 = 64 << 20;

#[derive(Debug)]
pub enum Refused {
    TooBig,
    NotItsHash,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::TooBig => write!(f, "an image blob is at most {} MB", IMAGE_BLOB_BYTES >> 20),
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
        let _claim = self.sending.claim_when_free(sha256).await;
        self.wait_out_deleting(sha256).await?;
        let stored = self
            .transfers
            .run(Priority::Waited, Load::in_memory(0), || async {
                storing::tried_by(self.store.verify(sha256, size).await)
            })
            .await?;
        if !stored {
            return Ok(false);
        }
        let sha = sha256.to_string();
        let now = now_ms();
        self.db
            .write(move |c| blobs::record(c, &sha, size, now))
            .await
    }

    pub async fn event_image(&self, sha256: &str) -> Result<Option<Reading>> {
        let sha = sha256.to_string();
        if !self
            .db
            .read(move |c| blobs::used_by_images(c, &sha))
            .await?
        {
            return Ok(None);
        }
        self.store.open(sha256).await.map(Some)
    }

    pub(crate) async fn release_blob(&self, sha256: String) -> Result<()> {
        if !crate::blobs::is_sha256(&sha256) {
            return Ok(());
        }
        let _claim = self.sending.claim_when_free(&sha256).await;
        let removing = sha256.clone();
        if !self
            .db
            .write(move |c| blobs::delete_if_unused(c, &removing))
            .await?
        {
            return Ok(());
        }
        self.store.remove(&sha256).await?;
        self.db.write(move |c| blobs::forget(c, &sha256)).await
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
        let mut gone = 0;
        loop {
            let before = gone;
            gone += self.delete_doomed(cutoff).await?;
            if gone == before || *self.subscribe_shutdown().borrow() {
                break;
            }
        }
        Ok(gone + self.sweep_unrecorded(now).await?)
    }

    async fn delete_doomed(&self, cutoff: i64) -> Result<usize> {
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
        Ok(gone)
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
                if !self
                    .db
                    .write(move |c| blobs::claim_rowless(c, &claiming, now))
                    .await?
                {
                    continue;
                }
                if self.sending.claimed(&sha) {
                    self.db.write(move |c| blobs::forget(c, &sha)).await?;
                    continue;
                }
                self.delete_blob(sha).await?;
                gone += 1;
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
