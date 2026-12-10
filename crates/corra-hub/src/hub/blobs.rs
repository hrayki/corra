use std::time::Duration;

use anyhow::{Result, bail};
use axum::body::Bytes;
use corra_proto::{Event, InputPart, now_ms};
use futures_util::{StreamExt, TryStreamExt};

use super::Hub;
use crate::blobs::{self, GRACE_MS, Wrote, sha256_hex};
use crate::storage::BlobUpload;

const SWEEP_BATCH: usize = 500;

impl Hub {
    pub async fn put_blob(&self, bytes: Vec<u8>) -> Result<String> {
        let sha = sha256_hex(&bytes);
        self.put_blob_as(&sha, bytes.into()).await?;
        Ok(sha)
    }

    pub(crate) async fn put_blob_as(&self, sha256: &str, bytes: Bytes) -> Result<()> {
        self.put_blobs(vec![(sha256.to_string(), bytes)], 1).await
    }

    pub(crate) async fn put_blobs(
        &self,
        mut items: Vec<(String, Bytes)>,
        in_flight: usize,
    ) -> Result<()> {
        for _ in 0..600 {
            let shas: Vec<String> = items.iter().map(|(sha, _)| sha.clone()).collect();
            let states = self.db.read(move |c| blobs::states(c, &shas)).await?;
            let mut later = vec![];
            let mut kept = vec![];
            let mut absent = vec![];
            for (item, state) in items.into_iter().zip(states) {
                match state {
                    Some(false) => kept.push(item),
                    Some(true) => later.push(item),
                    None => absent.push(item),
                }
            }
            if !kept.is_empty() {
                let shas: Vec<String> = kept.iter().map(|(sha, _)| sha.clone()).collect();
                let held = self
                    .db
                    .write(move |c| -> rusqlite::Result<Vec<bool>> {
                        shas.iter().map(|sha| blobs::keep(c, sha)).collect()
                    })
                    .await?;
                later.extend(
                    kept.into_iter()
                        .zip(held)
                        .filter(|(_, h)| !h)
                        .map(|(i, _)| i),
                );
            }
            let stored: Vec<(String, Bytes, Wrote)> = futures_util::stream::iter(absent)
                .map(|(sha, bytes)| async move {
                    let wrote = self.store.write(&sha, bytes.clone()).await?;
                    anyhow::Ok((sha, bytes, wrote))
                })
                .buffer_unordered(in_flight.max(1))
                .try_collect()
                .await?;
            let rows: Vec<(String, u64)> = stored
                .iter()
                .map(|(sha, bytes, _)| (sha.clone(), bytes.len() as u64))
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
            let mut existed = vec![];
            for ((sha, bytes, wrote), usable) in stored.into_iter().zip(usable) {
                if !usable {
                    later.push((sha, bytes));
                } else if wrote == Wrote::Existed {
                    existed.push((sha, bytes));
                }
            }
            futures_util::stream::iter(existed)
                .map(|(sha, bytes)| self.confirm(sha, bytes))
                .buffer_unordered(in_flight.max(1))
                .try_collect::<()>()
                .await?;
            if later.is_empty() {
                return Ok(());
            }
            items = later;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        bail!("blobs stayed half deleted for a minute")
    }

    async fn confirm(&self, sha256: String, bytes: Bytes) -> Result<()> {
        let size = bytes.len() as u64;
        if self.store.verify(&sha256, size).await? {
            return Ok(());
        }
        self.store.write(&sha256, bytes).await?;
        if !self.store.verify(&sha256, size).await? {
            bail!("blob {sha256} doesn't read back as it was written");
        }
        Ok(())
    }

    pub async fn blob(&self, sha256: &str) -> Result<Vec<u8>> {
        self.store.read(sha256).await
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

    pub async fn event_image(&self, sha256: &str) -> Result<Option<Vec<u8>>> {
        let sha = sha256.to_string();
        if !self
            .db
            .read(move |c| blobs::used_by_events(c, &sha))
            .await?
        {
            return Ok(None);
        }
        self.store.read(sha256).await.map(Some)
    }

    pub async fn store_images(&self, event: &mut Event) -> Result<()> {
        use base64::Engine;
        for part in event.parts_mut() {
            let InputPart::Image { media_type, data } = part else {
                continue;
            };
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.as_bytes())
            else {
                continue;
            };
            if base64::engine::general_purpose::STANDARD.encode(&bytes) != *data {
                continue;
            }
            let size = bytes.len() as u64;
            let sha256 = self.put_blob(bytes).await?;
            *part = InputPart::StoredImage {
                media_type: std::mem::take(media_type),
                sha256,
                size,
            };
        }
        Ok(())
    }

    pub async fn resolve_images(&self, parts: &mut [InputPart]) -> Result<()> {
        use base64::Engine;
        for part in parts {
            let InputPart::StoredImage {
                media_type, sha256, ..
            } = part
            else {
                continue;
            };
            let data =
                base64::engine::general_purpose::STANDARD.encode(self.store.read(sha256).await?);
            *part = InputPart::Image {
                media_type: std::mem::take(media_type),
                data,
            };
        }
        Ok(())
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
