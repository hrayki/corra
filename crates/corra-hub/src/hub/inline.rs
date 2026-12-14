use anyhow::Result;
use corra_proto::files::hub_copy_path;
use corra_proto::images::ImageRef;
use corra_proto::inline::{self, Inline};
use corra_proto::{InputPart, ThreadId};
use rusqlite::params;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::Hub;

const WAITING: [&str; 2] = ["queue", "deliveries"];

impl Hub {
    pub async fn keep_seen_images(&self, v: &mut Value) -> Result<usize> {
        let mut n = 0;
        for slot in inline::inline_images(v) {
            let Some(found) = inline::read(slot) else {
                continue;
            };
            let media_type = found.media_type.clone();
            let (sha256, size) = self.keep_inline(found).await?;
            *slot = serde_json::to_value(InputPart::StoredImage(ImageRef {
                media_type,
                sha256,
                size,
                name: None,
                width: None,
                height: None,
                path: None,
                thumb: None,
            }))?;
            n += 1;
        }
        Ok(n)
    }

    pub async fn keep_sent_images(&self, thread: ThreadId, v: &mut Value) -> Result<usize> {
        let mut n = 0;
        for slot in inline::inline_images(v) {
            let Some(found) = inline::read(slot) else {
                continue;
            };
            n += 1;
            let name = found.name(n);
            let media_type = found.media_type.clone();
            let (sha256, size) = self.keep_inline(found).await?;
            *slot = serde_json::to_value(InputPart::File {
                path: hub_copy_path(thread, &name, &sha256),
                name,
                size,
                media_type: Some(media_type),
                hub_copy: Some(sha256),
            })?;
        }
        Ok(n)
    }

    async fn keep_inline(&self, found: Inline) -> Result<(String, u64)> {
        if !found.readable {
            tracing::warn!(
                "an old inline image isn't base64, so its blob keeps the text exactly as it was"
            );
        }
        let size = found.bytes.len() as u64;
        Ok((self.put_blob(found.bytes).await?, size))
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
        let thread = v["thread"]
            .as_str()
            .and_then(|t| t.parse().ok())
            .unwrap_or_else(ThreadId::nil);
        if self.keep_sent_images(thread, &mut v).await? == 0 {
            return Err(first.into());
        }
        Ok(serde_json::from_value(v)?)
    }

    pub async fn keep_waiting_images(&self) -> Result<usize> {
        let mut n = 0;
        for table in WAITING {
            let rows: Vec<(i64, String, String)> = self
                .db
                .read(move |c| {
                    c.prepare(&format!(
                        "SELECT rowid, thread, input FROM {table} WHERE input LIKE '%\"type\":\"image\"%'"
                    ))?
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect()
                })
                .await?;
            for (row, thread, was) in rows {
                let Ok(id) = thread.parse() else {
                    continue;
                };
                let mut input: Value = serde_json::from_str(&was)?;
                if self.keep_sent_images(id, &mut input).await? == 0 {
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
                n += 1;
            }
        }
        Ok(n)
    }
}
