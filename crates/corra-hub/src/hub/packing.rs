use std::collections::{HashMap, VecDeque};

use anyhow::{Context, Result, bail};
use axum::body::Bytes;
use corra_core::packed::WORTH_PACKING;
use corra_host::{Load, Priority, packs};
use corra_proto::files::{CHUNK, InPack, PACK};
use futures_util::TryStreamExt;
use rusqlite::{Connection, params};

use super::{Hub, blobs};
use crate::blobs::{Content, sha256_hex};
use crate::session_files::{self as files, Stretch};

const QUIET_MS: i64 = 24 * 3600 * 1000;
const EVENTS_AT_ONCE: i64 = 1 << 20;
const BETWEEN_EVENTS: std::time::Duration = std::time::Duration::from_millis(25);

#[derive(Default)]
pub(super) struct Unpacked(tokio::sync::Mutex<VecDeque<(String, Bytes)>>);

fn pack_events(c: &Connection, thread: &str, after: i64) -> rusqlite::Result<Option<i64>> {
    let last: Option<i64> = c
        .prepare_cached(
            "SELECT seq, octet_length(packed) FROM events
             WHERE thread = ?1 AND seq > ?2 AND typeof(packed) = 'text' AND octet_length(packed) >= ?3 ORDER BY seq",
        )?
        .query_map(params![thread, after, WORTH_PACKING], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?
        .scan(0, |bytes, row| {
            (*bytes < EVENTS_AT_ONCE).then(|| {
                row.map(|(seq, size)| {
                    *bytes += size;
                    seq
                })
            })
        })
        .last()
        .transpose()?;
    match last {
        Some(last) => c
            .prepare_cached(
                "UPDATE events SET packed = pack(packed)
                 WHERE thread = ?1 AND seq > ?2 AND seq <= ?3 AND typeof(packed) = 'text' AND octet_length(packed) >= ?4",
            )?
            .execute(params![thread, after, last, WORTH_PACKING])?,
        None => c.execute("DELETE FROM events_to_pack WHERE thread = ?1", [thread])?,
    };
    Ok(last)
}

impl Hub {
    pub async fn pack_old_events(&self) -> Result<()> {
        let shutdown = self.subscribe_shutdown();
        let waiting: Vec<String> = self
            .db
            .read(|c| {
                c.prepare("SELECT thread FROM events_to_pack ORDER BY thread")?
                    .query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()
            })
            .await?;
        for thread in &waiting {
            let mut after = Some(0);
            while let Some(seq) = after {
                if *shutdown.borrow() {
                    return Ok(());
                }
                let thread = thread.clone();
                after = self.db.write(move |c| pack_events(c, &thread, seq)).await?;
                if after.is_some() {
                    tokio::time::sleep(BETWEEN_EVENTS).await;
                }
            }
        }
        if !waiting.is_empty() {
            tracing::info!("packed the events of {} threads", waiting.len());
        }
        Ok(())
    }

    pub async fn pack_session_files(&self, now: i64) -> Result<usize> {
        self.unpacked.0.lock().await.clear();
        let shutdown = self.subscribe_shutdown();
        let waiting = self
            .db
            .read(move |c| files::to_pack(c, now - QUIET_MS))
            .await?;
        let mut packed = 0;
        for stretch in waiting {
            if *shutdown.borrow() {
                break;
            }
            match self.pack_stretch(&stretch).await {
                Ok(()) => packed += 1,
                Err(e) => tracing::warn!(
                    thread = stretch.thread,
                    "couldn't pack {} from chunk {}: {e:#}",
                    stretch.path,
                    stretch.first
                ),
            }
        }
        Ok(packed)
    }

    async fn pack_stretch(&self, stretch: &Stretch) -> Result<()> {
        let of = stretch.clone();
        let held = self.db.read(move |c| files::stretch(c, &of)).await?;
        let raw = self.chunks_together(&held).await?;
        let (raw, packed) = tokio::task::spawn_blocking(move || {
            let packed = packs::pack(&raw)?;
            anyhow::Ok((raw, Bytes::from(packed)))
        })
        .await??;
        let (pack, size) = (sha256_hex(&packed), packed.len() as u64);
        self.put_blobs(
            vec![(pack.clone(), Content::Bytes(packed))],
            Priority::Background,
        )
        .await?;
        let back = self.background_read(pack.clone(), size).await?;
        let same =
            tokio::task::spawn_blocking(move || anyhow::Ok(packs::unpack(&back, PACK)? == raw))
                .await??;
        if !same {
            bail!("the pack doesn't hold what went into it");
        }
        let (of, shas) = (stretch.clone(), held.into_iter().map(|(sha, _)| sha));
        let shas: Vec<String> = shas.collect();
        self.db
            .write(move |c| files::pack_stretch(c, &of, &shas, &pack))
            .await
    }

    async fn chunks_together(&self, held: &[(String, Option<InPack>)]) -> Result<Vec<u8>> {
        let mut blobs: HashMap<String, bool> = HashMap::new();
        for (sha, place) in held {
            match place {
                Some(p) => blobs.insert(p.pack.clone(), true),
                None => blobs.insert(sha.clone(), false),
            };
        }
        let store = self.store.clone();
        let jobs = blobs.into_iter().map(move |(sha, packed)| {
            let store = store.clone();
            let load = Load::in_memory(if packed { PACK } else { CHUNK });
            (load, move || {
                let (store, sha) = (store.clone(), sha.clone());
                async move {
                    let read = store.read(&sha).await;
                    blobs::tried_by(read.map(|bytes| (sha, packed, bytes)))
                }
            })
        });
        let read = self.transfers.flow(
            Priority::Background,
            futures_util::stream::iter(jobs),
            false,
        );
        let read: Vec<(String, bool, Vec<u8>)> = read.try_collect().await?;
        let held = held.to_vec();
        tokio::task::spawn_blocking(move || {
            let opened = read.into_iter().map(|(sha, packed, bytes)| {
                let bytes = if packed {
                    packs::unpack(&bytes, PACK)?
                } else {
                    bytes
                };
                Ok((sha, bytes))
            });
            let opened = opened.collect::<Result<HashMap<String, Vec<u8>>>>()?;
            let mut raw = Vec::with_capacity(held.len() * CHUNK as usize);
            for (sha, place) in &held {
                let blob = place.as_ref().map_or(sha, |p| &p.pack);
                let bytes = opened.get(blob).context("a chunk wasn't read")?;
                let chunk = match place {
                    Some(p) => p.chunk(bytes).unwrap_or_default(),
                    None => bytes,
                };
                if sha256_hex(chunk) != *sha {
                    bail!("chunk {sha} doesn't read back as it was saved");
                }
                raw.extend_from_slice(chunk);
            }
            Ok(raw)
        })
        .await?
    }

    async fn background_read(&self, sha: String, size: u64) -> Result<Vec<u8>> {
        self.transfers
            .run(Priority::Background, Load::in_memory(size), || async {
                blobs::tried_by(self.store.read(&sha).await)
            })
            .await
    }

    pub(super) async fn chunk_in_pack(&self, sha: &str, place: &InPack) -> Result<Bytes> {
        let mut open = self.unpacked.0.lock().await;
        let known = open.iter().position(|(pack, _)| *pack == place.pack);
        let bytes = match known.and_then(|i| open.remove(i)) {
            Some((_, bytes)) => bytes,
            None => {
                let packed = self.blob(&place.pack).await?;
                let bytes = tokio::task::spawn_blocking(move || packs::unpack(&packed, PACK));
                Bytes::from(bytes.await??)
            }
        };
        open.push_front((place.pack.clone(), bytes.clone()));
        let mut room = self.host.budget();
        open.retain(|(_, bytes)| {
            let left = room.checked_sub(bytes.len() as u64);
            room = left.unwrap_or(0);
            left.is_some()
        });
        let chunk = place.chunk(&bytes).unwrap_or_default();
        if sha256_hex(chunk) != sha {
            bail!("chunk {sha} isn't where its pack {} has it", place.pack);
        }
        Ok(bytes.slice_ref(chunk))
    }
}
