use std::collections::HashMap;

use anyhow::Result;
use corra_host::Priority;
use corra_proto::files::hub_copy_path;
use corra_proto::images::ImageRef;
use corra_proto::inline::{self, Inline};
use corra_proto::{Event, InputPart, ThreadId};
use rusqlite::params;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::blobs::{Content, sha256_hex};
use crate::hub::Hub;

const WAITING: [&str; 2] = ["queue", "deliveries"];

#[derive(Clone, Copy)]
enum Kept {
    Seen,
    Sent,
}

type Blobs = HashMap<String, Content>;
type Replaced = Vec<(i64, String, Event)>;

fn take_images(v: &mut Value, kept: Kept, blobs: &mut Blobs) -> Result<usize> {
    let mut n = 0;
    for slot in inline::inline_images(v) {
        let Some(image) = inline::read(slot) else {
            continue;
        };
        n += 1;
        if !image.readable {
            tracing::warn!(
                "an old inline image isn't base64, so its blob keeps the text exactly as it was"
            );
        }
        let sha256 = sha256_hex(&image.bytes);
        let size = image.bytes.len() as u64;
        let name = image.name(n);
        let Inline {
            media_type, bytes, ..
        } = image;
        *slot = serde_json::to_value(match kept {
            Kept::Seen => InputPart::StoredImage(ImageRef {
                media_type,
                sha256: sha256.clone(),
                size,
                name: None,
                width: None,
                height: None,
                path: None,
                thumb: None,
            }),
            Kept::Sent => InputPart::File {
                path: hub_copy_path(&name, &sha256),
                name,
                size,
                media_type: Some(media_type),
                hub_copy: Some(sha256.clone()),
            },
        })?;
        blobs.insert(sha256, Content::Bytes(bytes.into()));
    }
    Ok(n)
}

pub(in crate::hub) fn event_images(
    thread: ThreadId,
    events: Vec<(i64, String)>,
) -> (Replaced, Vec<(String, Content)>) {
    let mut blobs = HashMap::new();
    let mut replaced = vec![];
    for (seq, was) in events {
        let Ok(mut v) = serde_json::from_str::<Value>(&was) else {
            tracing::warn!(%thread, seq, "an event naming old images isn't JSON, so it stays as it was");
            continue;
        };
        match take_images(&mut v, Kept::Seen, &mut blobs) {
            Ok(0) => continue,
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(%thread, seq, "an event's old images couldn't be taken out, so it stays as it was: {e}");
                continue;
            }
        }
        match serde_json::from_value::<Event>(v) {
            Ok(event) => replaced.push((seq, was, event)),
            Err(e) => tracing::warn!(
                %thread,
                seq,
                "an event with old images doesn't read even with its images moved, so it stays as it was: {e}"
            ),
        }
    }
    (replaced, blobs.into_iter().collect())
}

impl Hub {
    pub async fn keep_seen_images(&self, v: &mut Value) -> Result<usize> {
        self.keep_images(v, Kept::Seen).await
    }

    pub async fn keep_sent_images(&self, v: &mut Value) -> Result<usize> {
        self.keep_images(v, Kept::Sent).await
    }

    async fn keep_images(&self, v: &mut Value, kept: Kept) -> Result<usize> {
        let mut owned = std::mem::take(v);
        let (owned, taken, blobs) = tokio::task::spawn_blocking(move || {
            let mut blobs = HashMap::new();
            let taken = take_images(&mut owned, kept, &mut blobs);
            (owned, taken, blobs)
        })
        .await?;
        *v = owned;
        let taken = taken?;
        if taken > 0 {
            self.put_blobs(blobs.into_iter().collect(), Priority::Waited)
                .await?;
        }
        Ok(taken)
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
