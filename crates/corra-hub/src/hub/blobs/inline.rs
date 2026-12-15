use std::collections::HashMap;

use anyhow::Result;
use corra_host::{Priority, Rank};
use corra_proto::InputPart;
use corra_proto::files::hub_copy_path;
use corra_proto::images::ImageRef;
use corra_proto::inline::{self, Inline};
use rusqlite::params;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::blobs::{Content, sha256_hex};
use crate::hub::Hub;

const WAITING: [&str; 2] = ["queue", "deliveries"];

impl Hub {
    pub async fn keep_seen_images(&self, v: &mut Value) -> Result<usize> {
        let kept = self
            .keep_images_seen_in(std::slice::from_mut(v), Priority::Waited)
            .await?;
        Ok(kept.iter().sum())
    }

    pub(in crate::hub) async fn keep_images_seen_in(
        &self,
        values: &mut [Value],
        rank: impl Rank,
    ) -> Result<Vec<usize>> {
        let mut slots = vec![];
        let mut found = vec![];
        let mut counts = vec![0; values.len()];
        for (i, v) in values.iter_mut().enumerate() {
            for slot in inline::inline_images(v) {
                if let Some(image) = inline::read(slot) {
                    slots.push(slot);
                    found.push(image);
                    counts[i] += 1;
                }
            }
        }
        let kept = self.keep_inline(found, rank).await?;
        for (slot, (media_type, sha256, size)) in slots.iter_mut().zip(kept) {
            **slot = serde_json::to_value(InputPart::StoredImage(ImageRef {
                media_type,
                sha256,
                size,
                name: None,
                width: None,
                height: None,
                path: None,
                thumb: None,
            }))?;
        }
        Ok(counts)
    }

    pub async fn keep_sent_images(&self, v: &mut Value) -> Result<usize> {
        let mut slots = inline::inline_images(v);
        let mut found = vec![];
        let mut names = vec![];
        slots.retain(|slot| {
            let Some(image) = inline::read(slot) else {
                return false;
            };
            names.push(image.name(names.len() + 1));
            found.push(image);
            true
        });
        let kept = self.keep_inline(found, Priority::Waited).await?;
        for ((slot, name), (media_type, sha256, size)) in slots.iter_mut().zip(names).zip(kept) {
            **slot = serde_json::to_value(InputPart::File {
                path: hub_copy_path(&name, &sha256),
                name,
                size,
                media_type: Some(media_type),
                hub_copy: Some(sha256),
            })?;
        }
        Ok(slots.len())
    }

    async fn keep_inline(
        &self,
        found: Vec<Inline>,
        rank: impl Rank,
    ) -> Result<Vec<(String, String, u64)>> {
        let mut kept = Vec::with_capacity(found.len());
        let mut blobs = HashMap::new();
        for image in found {
            if !image.readable {
                tracing::warn!(
                    "an old inline image isn't base64, so its blob keeps the text exactly as it was"
                );
            }
            let sha256 = sha256_hex(&image.bytes);
            kept.push((image.media_type, sha256.clone(), image.bytes.len() as u64));
            blobs.insert(sha256, Content::Bytes(image.bytes.into()));
        }
        self.put_blobs(blobs.into_iter().collect(), rank).await?;
        Ok(kept)
    }

    pub async fn read_seen<T: DeserializeOwned>(&self, text: &str) -> Result<T> {
        let first = match serde_json::from_str(text) {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        let mut v: Value = serde_json::from_str(text)?;
        if self.keep_seen_images(&mut v).await? == 0 {
            return Err(first.into());
        }
        Ok(serde_json::from_value(v)?)
    }

    pub async fn read_sent<T: DeserializeOwned>(&self, text: &str) -> Result<T> {
        let first = match serde_json::from_str(text) {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        let mut v: Value = serde_json::from_str(text)?;
        if self.keep_sent_images(&mut v).await? == 0 {
            return Err(first.into());
        }
        Ok(serde_json::from_value(v)?)
    }

    pub async fn keep_waiting_images(&self) {
        if let Err(e) = self.keep_images_of_waiting_messages().await {
            tracing::warn!(
                "couldn't move the images of messages on their way into the blob store: {e:#}"
            );
        }
    }

    async fn keep_images_of_waiting_messages(&self) -> Result<()> {
        for table in WAITING {
            let rows: Vec<(i64, String)> = self
                .db
                .read(move |c| {
                    c.prepare(&format!(
                        "SELECT rowid, input FROM {table} WHERE input LIKE '%\"type\":\"image\"%'"
                    ))?
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect()
                })
                .await?;
            for (row, was) in rows {
                let mut input: Value = serde_json::from_str(&was)?;
                if self.keep_sent_images(&mut input).await? == 0 {
                    continue;
                }
                let now = input.to_string();
                self.db
                    .write(move |c| {
                        c.execute(
                            &format!(
                                "UPDATE {table} SET input = ?3 WHERE rowid = ?1 AND input = ?2"
                            ),
                            params![row, was, now],
                        )
                    })
                    .await?;
            }
        }
        Ok(())
    }
}
