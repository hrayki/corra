use std::time::Duration;

use anyhow::{Result, bail};
use corra_proto::{Event, InputPart, now_ms};

use super::Hub;
use crate::blobs::{self, GRACE_MS, sha256_hex};
use crate::storage::BlobUpload;

const SWEEP_BATCH: usize = 500;

impl Hub {
    pub async fn put_blob(&self, bytes: Vec<u8>) -> Result<String> {
        let sha = sha256_hex(&bytes);
        self.put_blob_as(&sha, bytes).await?;
        Ok(sha)
    }

    pub(crate) async fn put_blob_as(&self, sha256: &str, bytes: Vec<u8>) -> Result<()> {
        for _ in 0..600 {
            let sha = sha256.to_string();
            match self.db.read(move |c| blobs::deleting(c, &sha)).await? {
                Some(false) => {
                    let sha = sha256.to_string();
                    return self.db.write(move |c| blobs::keep(c, &sha)).await;
                }
                Some(true) => tokio::time::sleep(Duration::from_millis(100)).await,
                None => {
                    let size = bytes.len() as u64;
                    self.store.write(sha256, bytes).await?;
                    let sha = sha256.to_string();
                    let now = now_ms();
                    return self
                        .db
                        .write(move |c| blobs::record(c, &sha, size, now))
                        .await;
                }
            }
        }
        bail!("blob {sha256} stayed half deleted for a minute")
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
        if self.store.uploaded_size(sha256).await? != Some(size) {
            return Ok(false);
        }
        let sha = sha256.to_string();
        let now = now_ms();
        self.db
            .write(move |c| blobs::record(c, &sha, size, now))
            .await?;
        Ok(true)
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
            self.store.remove(&sha).await?;
            self.db.write(move |c| blobs::forget(c, &sha)).await?;
            gone += 1;
        }
        Ok(gone)
    }
}
