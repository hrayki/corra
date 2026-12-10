use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use corra_proto::files::SessionFile;
use corra_proto::{Event, ThreadId, now_ms};
use tokio::sync::OwnedMutexGuard;

use super::Hub;
use crate::blobs::sha256_hex;
use crate::session_files as files;

const PACE: u64 = 4 << 20;
const IN_FLIGHT: usize = 4;
const IMAGE_BATCH: usize = 4;

pub(super) struct Pace {
    per_second: Option<u64>,
    started: Instant,
    sent: u64,
}

impl Pace {
    pub(super) fn free() -> Self {
        Pace {
            per_second: None,
            started: Instant::now(),
            sent: 0,
        }
    }

    fn limited(per_second: u64) -> Self {
        Pace {
            per_second: Some(per_second),
            ..Pace::free()
        }
    }

    async fn sent(&mut self, n: usize) {
        self.sent += n as u64;
        let Some(rate) = self.per_second else {
            return;
        };
        let due = Duration::from_secs_f64(self.sent as f64 / rate as f64);
        if let Some(wait) = due.checked_sub(self.started.elapsed()) {
            tokio::time::sleep(wait).await;
        }
    }
}

impl Hub {
    pub(super) async fn files_lock(&self, thread: ThreadId) -> OwnedMutexGuard<()> {
        let lock: Arc<tokio::sync::Mutex<()>> = self
            .session_locks
            .lock()
            .unwrap()
            .entry(thread)
            .or_default()
            .clone();
        lock.lock_owned().await
    }

    pub async fn move_old_data(&self) -> Result<()> {
        let waiting = self.db.read(files::all_waiting).await?;
        if self.move_all(&waiting).await && self.db.shrink().await? {
            tracing::info!("shrank the database file");
        }
        Ok(())
    }

    async fn move_all(&self, waiting: &[ThreadId]) -> bool {
        let mut pace = if self.store.is_remote() {
            Pace::limited(PACE)
        } else {
            Pace::free()
        };
        let shutdown = self.subscribe_shutdown();
        let mut moved = 0;
        for thread in waiting {
            if *shutdown.borrow() {
                return false;
            }
            match self.move_old_thread(*thread, &mut pace).await {
                Ok(()) => moved += 1,
                Err(e) => {
                    tracing::warn!(%thread, "couldn't move the thread's old files and images: {e:#}")
                }
            }
        }
        if moved > 0 {
            tracing::info!("moved the old files and images of {moved} threads into the blob store");
        }
        moved == waiting.len()
    }

    pub(crate) async fn files_ready(&self, thread: ThreadId) -> Result<()> {
        if !self
            .db
            .read(move |c| files::waiting_to_move(c, thread))
            .await?
        {
            return Ok(());
        }
        self.move_old_thread(thread, &mut Pace::free()).await
    }

    async fn move_old_thread(&self, thread: ThreadId, pace: &mut Pace) -> Result<()> {
        let _moving = self.files_lock(thread).await;
        if !self
            .db
            .read(move |c| files::waiting_to_move(c, thread))
            .await?
        {
            return Ok(());
        }
        for path in self.db.read(move |c| files::old_paths(c, thread)).await? {
            self.move_old_file(thread, path, pace).await?;
        }
        self.move_old_images(thread, pace).await?;
        self.db.write(move |c| files::done_moving(c, thread)).await
    }

    async fn move_old_file(&self, thread: ThreadId, path: String, pace: &mut Pace) -> Result<()> {
        let asked = path.clone();
        let parts = self
            .db
            .read(move |c| files::old_parts(c, thread, &asked))
            .await?;
        let mut file = SessionFile {
            path: path.clone(),
            size: 0,
            chunks: vec![],
        };
        let mut carry: Vec<u8> = Vec::new();
        for part in parts {
            let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(IN_FLIGHT * 2);
            let asked = path.clone();
            let reading = self.db.read(move |c| {
                files::old_part_chunks(c, thread, &asked, part, carry, |piece| {
                    tx.blocking_send(piece).is_ok()
                })
            });
            let (read, stored) = tokio::join!(reading, self.store_from(rx, &mut file, pace));
            stored?;
            carry = read?;
        }
        if !carry.is_empty() {
            let size = carry.len();
            file.chunks.push(self.store_chunk(carry).await?);
            file.size += size as u64;
        }
        let now = now_ms();
        self.db
            .write(move |c| files::moved(c, thread, &file, now))
            .await
    }

    async fn store_from(
        &self,
        mut rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
        file: &mut SessionFile,
        pace: &mut Pace,
    ) -> Result<()> {
        let mut batch = Vec::with_capacity(IN_FLIGHT);
        while rx.recv_many(&mut batch, IN_FLIGHT).await > 0 {
            let size: usize = batch.iter().map(Vec::len).sum();
            let puts: Vec<_> = batch
                .drain(..)
                .map(|piece| self.store_chunk(piece))
                .collect();
            file.chunks
                .extend(futures_util::future::try_join_all(puts).await?);
            file.size += size as u64;
            pace.sent(size).await;
        }
        Ok(())
    }

    async fn store_chunk(&self, piece: Vec<u8>) -> Result<String> {
        let size = piece.len() as u64;
        let sha = sha256_hex(&piece);
        self.put_blob_as(&sha, piece).await?;
        if !self.store.verify(&sha, size).await? {
            bail!("chunk {sha} didn't read back whole");
        }
        Ok(sha)
    }

    async fn move_old_images(&self, thread: ThreadId, pace: &mut Pace) -> Result<()> {
        let mut after = 0;
        loop {
            let batch = self.db.image_events(thread, after, IMAGE_BATCH).await?;
            let Some((last, _)) = batch.last() else {
                return Ok(());
            };
            after = *last;
            for (seq, data) in batch {
                let size = data.len();
                self.move_event_images(thread, seq, data).await?;
                pace.sent(size).await;
            }
        }
    }

    async fn move_event_images(&self, thread: ThreadId, seq: i64, data: String) -> Result<()> {
        let Ok(original) = serde_json::from_str::<Event>(&data) else {
            return Ok(());
        };
        if serde_json::from_str::<serde_json::Value>(&data)? != serde_json::to_value(&original)? {
            tracing::warn!(%thread, seq, "left an event's images inline: it holds more than this hub reads");
            return Ok(());
        }
        let mut event = original.clone();
        self.store_images(&mut event).await?;
        if event == original {
            return Ok(());
        }
        let mut check = event.clone();
        for part in check.parts_mut() {
            self.resolve_images(std::slice::from_mut(part)).await?;
        }
        if check != original {
            tracing::warn!(%thread, seq, "left an event's images inline: it didn't read back as it was");
            return Ok(());
        }
        self.db.replace_event(thread, seq, data, &event).await?;
        Ok(())
    }
}
