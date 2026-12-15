use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use axum::body::Bytes;
use corra_proto::files::SessionFile;
use corra_proto::{Event, ThreadId, now_ms};
use serde_json::Value;
use tokio::sync::OwnedMutexGuard;

use super::Hub;
use crate::blobs::{Content, sha256_hex};
use crate::db::Shrink;
use crate::schema;
use crate::session_files as files;

const PACE: u64 = 4 << 20;
const IN_FLIGHT: usize = 4;
const HURRIED: usize = 32;
const UPGRADE_BATCH: usize = 200;

pub(super) struct Pace {
    per_second: Option<u64>,
    started: Instant,
    sent: u64,
}

impl Pace {
    fn free() -> Self {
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

#[derive(Default)]
pub(super) struct Hurried(std::sync::Mutex<HashMap<ThreadId, usize>>);

struct Hurry<'a> {
    set: &'a Hurried,
    thread: ThreadId,
}

impl Hurried {
    fn hurry(&self, thread: ThreadId) -> Hurry<'_> {
        *self.0.lock().unwrap().entry(thread).or_default() += 1;
        Hurry { set: self, thread }
    }

    fn any(&self) -> bool {
        !self.0.lock().unwrap().is_empty()
    }
}

impl Drop for Hurry<'_> {
    fn drop(&mut self) {
        let mut hurried = self.set.0.lock().unwrap();
        if let Some(n) = hurried.get_mut(&self.thread) {
            *n -= 1;
            if *n == 0 {
                hurried.remove(&self.thread);
            }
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

    pub async fn move_old_data(&self) -> Result<bool> {
        self.upgrade_tool_calls().await?;
        let waiting = self.db.read(files::all_waiting).await?;
        if !self.move_all(&waiting).await {
            tracing::info!(
                "some threads' old files and images are still to move; trying again in 10 minutes"
            );
            return Ok(false);
        }
        self.db.recount_uncounted().await?;
        self.shrink_once_moved().await
    }

    pub async fn shrink_database(&self) -> Result<Shrink> {
        self.db.shrink(self.connected_machines()).await
    }

    async fn shrink_once_moved(&self) -> Result<bool> {
        match self.shrink_database().await? {
            Shrink::NotNeeded => {}
            Shrink::TurnRunning => {
                tracing::info!(
                    "a turn is running, so the database file shrinks on a try 10 minutes from now"
                );
                return Ok(false);
            }
            Shrink::Done(took) => tracing::info!(
                "shrank the database file, holding writes for {:.1} s",
                took.as_secs_f64()
            ),
        }
        Ok(true)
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

    pub async fn upgrade_tool_calls(&self) -> Result<()> {
        let waiting = self.db.read(schema::tool_calls_to_upgrade).await?;
        if waiting.is_empty() {
            return Ok(());
        }
        let began = Instant::now();
        let shutdown = self.subscribe_shutdown();
        let mut done = 0;
        for thread in waiting {
            if *shutdown.borrow() {
                break;
            }
            match self.upgrade_thread_tool_calls(thread.clone()).await {
                Ok(()) => done += 1,
                Err(e) => {
                    tracing::warn!(%thread, "couldn't bring the thread's tool calls up to date: {e:#}")
                }
            }
        }
        tracing::info!(
            "brought the tool calls of {done} threads up to date in {:.1} s",
            began.elapsed().as_secs_f64()
        );
        Ok(())
    }

    async fn upgrade_thread_tool_calls(&self, thread: String) -> Result<()> {
        let id = thread.clone();
        let changes = self
            .db
            .read(move |c| schema::thread_tool_call_changes(c, &id))
            .await?;
        for batch in changes.chunks(UPGRADE_BATCH) {
            let batch = batch.to_vec();
            self.db
                .write(move |tx| schema::apply_tool_call_changes(tx, &batch))
                .await?;
        }
        self.db
            .write(move |tx| schema::tool_calls_upgraded(tx, &thread))
            .await
    }

    pub async fn thread_ready(&self, thread: ThreadId) -> Result<()> {
        let id = thread.to_string();
        if self
            .db
            .read(move |c| schema::tool_calls_waiting(c, &id))
            .await?
        {
            self.upgrade_thread_tool_calls(thread.to_string()).await?;
        }
        if !self
            .db
            .read(move |c| files::waiting_to_move(c, thread))
            .await?
        {
            return Ok(());
        }
        let _hurry = self.hurried.hurry(thread);
        self.move_old_images(thread, &mut Pace::free()).await
    }

    pub(crate) async fn files_ready(&self, thread: ThreadId) -> Result<()> {
        let _hurry = self.hurried.hurry(thread);
        if !self
            .db
            .read(move |c| files::files_waiting(c, thread))
            .await?
        {
            return Ok(());
        }
        self.move_old_files(thread, &mut Pace::free()).await
    }

    async fn move_old_thread(&self, thread: ThreadId, pace: &mut Pace) -> Result<()> {
        if !self
            .db
            .read(move |c| files::waiting_to_move(c, thread))
            .await?
        {
            return Ok(());
        }
        self.move_old_files(thread, pace).await?;
        self.move_old_images(thread, pace).await?;
        self.db.write(move |c| files::done_moving(c, thread)).await
    }

    async fn move_old_files(&self, thread: ThreadId, pace: &mut Pace) -> Result<()> {
        let _moving = self.files_lock(thread).await;
        for path in self.db.read(move |c| files::old_paths(c, thread)).await? {
            self.move_old_file(thread, path, pace).await?;
        }
        Ok(())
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
            let _reading = self.old_part.lock().await;
            let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(HURRIED * 2);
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
            let sha = sha256_hex(&carry);
            file.size += carry.len() as u64;
            self.put_blob_as(&sha, carry.into()).await?;
            file.chunks.push(sha);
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
        let mut batch = Vec::with_capacity(HURRIED);
        loop {
            let hurried = self.hurried.any();
            let n = if hurried { HURRIED } else { IN_FLIGHT };
            while let Some(room) = n.checked_sub(batch.len()).filter(|r| *r > 0) {
                if rx.recv_many(&mut batch, room).await == 0 {
                    break;
                }
            }
            if batch.is_empty() {
                return Ok(());
            }
            let pieces: Vec<(String, Content)> = batch
                .drain(..)
                .map(|piece| (sha256_hex(&piece), Content::Bytes(Bytes::from(piece))))
                .collect();
            let size: u64 = pieces.iter().map(|(_, b)| b.size()).sum();
            file.chunks
                .extend(pieces.iter().map(|(sha, _)| sha.clone()));
            file.size += size;
            self.put_blobs(pieces, n).await?;
            if !hurried {
                pace.sent(size as usize).await;
            }
        }
    }

    async fn move_old_images(&self, thread: ThreadId, pace: &mut Pace) -> Result<()> {
        let mut after = 0;
        while let Some((seq, data)) = self.db.next_image_event(thread, after).await? {
            after = seq;
            let size = data.len();
            self.move_event_images(thread, seq, data).await?;
            pace.sent(size).await;
        }
        self.db.recount_held_images(thread).await
    }

    async fn move_event_images(&self, thread: ThreadId, seq: i64, data: String) -> Result<()> {
        let Ok(mut v) = serde_json::from_str::<Value>(&data) else {
            tracing::warn!(%thread, seq, "an event naming old images isn't JSON, so it stays as it was");
            return Ok(());
        };
        if self.keep_seen_images(&mut v).await? == 0 {
            return Ok(());
        }
        match serde_json::from_value::<Event>(v) {
            Ok(event) => {
                self.db.replace_event(thread, seq, data, &event).await?;
            }
            Err(e) => tracing::warn!(
                %thread,
                seq,
                "an event with old images doesn't read even with its images moved, so it stays as it was: {e}"
            ),
        }
        Ok(())
    }
}
