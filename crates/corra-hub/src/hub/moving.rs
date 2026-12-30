use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use corra_host::{Priority, Rank};
use corra_proto::files::SessionFile;
use corra_proto::{ThreadId, now_ms};
use tokio::sync::OwnedMutexGuard;

use super::{Hub, blobs};
use crate::blobs::{Content, sha256_hex};
use crate::schema;
use crate::session_files as files;
use crate::shrink::{Quiet, Shrink, shrink};

const RENAME_BYTES: usize = 4 << 20;
const MOVED_BATCH: u64 = 4 << 20;
const BATCH_HOLDS: u64 = 3;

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

fn background(hurried: Arc<Hurried>) -> impl Rank {
    move || {
        if hurried.any() {
            Priority::Waited
        } else {
            Priority::Background
        }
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
        lock_of(&self.session_locks, thread).await
    }

    async fn ready_lock(&self, thread: ThreadId) -> OwnedMutexGuard<()> {
        lock_of(&self.readying, thread).await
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
        Ok(true)
    }

    pub async fn shrink_database(&self) -> Result<Shrink> {
        let moving = !self.db.read(files::all_waiting).await?.is_empty();
        shrink(
            &self.db,
            Quiet {
                connected: self.connected_machines(),
                app_in_use: self.app_in_use(),
                moving,
            },
            &self.shrink_tries,
        )
        .await
    }

    async fn move_all(&self, waiting: &[ThreadId]) -> bool {
        let shutdown = self.subscribe_shutdown();
        let mut moved = 0;
        for thread in waiting {
            if *shutdown.borrow() {
                return false;
            }
            match self.move_old_thread(*thread).await {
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
            done += usize::from(self.upgrade_thread_tool_calls(&thread).await);
        }
        tracing::info!(
            "brought the tool calls of {done} threads up to date in {:.1} s",
            began.elapsed().as_secs_f64()
        );
        Ok(())
    }

    async fn upgrade_thread_tool_calls(&self, thread: &str) -> bool {
        let Ok(id) = thread.parse::<ThreadId>() else {
            tracing::warn!(
                thread,
                "a thread waiting for its tool calls to be renamed has no usable id"
            );
            return false;
        };
        let _ready = self.ready_lock(id).await;
        match self.rename_tool_calls(id).await {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(%thread, "couldn't bring the thread's tool calls up to date: {e:#}");
                false
            }
        }
    }

    async fn rename_tool_calls(&self, thread: ThreadId) -> Result<()> {
        let id = thread.to_string();
        let asked = id.clone();
        if !self
            .db
            .read(move |c| schema::tool_calls_waiting(c, &asked))
            .await?
        {
            return Ok(());
        }
        for kind in schema::TOOL_CALL_KINDS {
            let mut after = 0;
            loop {
                let asked = id.clone();
                let page = self
                    .db
                    .read(move |c| schema::tool_call_page(c, &asked, kind, after, RENAME_BYTES))
                    .await?;
                let next = page.next;
                if !page.changes.is_empty() {
                    self.db
                        .write(move |tx| schema::apply_tool_call_changes(tx, &page.changes))
                        .await?;
                }
                match next {
                    Some(seq) => after = seq,
                    None => break,
                }
            }
        }
        self.db
            .write(move |tx| schema::tool_calls_upgraded(tx, &id))
            .await
    }

    pub async fn thread_ready(&self, thread: ThreadId) -> Result<()> {
        let _hurry = self.hurried.hurry(thread);
        let _ready = self.ready_lock(thread).await;
        self.rename_tool_calls(thread).await?;
        if !self
            .db
            .read(move |c| files::waiting_to_move(c, thread))
            .await?
        {
            return Ok(());
        }
        self.move_old_images(thread, Priority::Waited)
            .await
            .map(drop)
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
        self.move_old_files(thread, Priority::Waited)
            .await
            .map(drop)
    }

    async fn move_old_thread(&self, thread: ThreadId) -> Result<()> {
        if !self
            .db
            .read(move |c| files::waiting_to_move(c, thread))
            .await?
        {
            return Ok(());
        }
        let began = Instant::now();
        let rank = background(self.hurried.clone());
        let files = self.move_old_files(thread, rank.clone()).await?;
        let images = {
            let _ready = self.ready_lock(thread).await;
            self.move_old_images(thread, rank).await?
        };
        self.db
            .write(move |c| files::done_moving(c, thread))
            .await?;
        let took = began.elapsed().as_secs_f64();
        tracing::info!(
            %thread,
            "moved {:.1} MB of old files and {images} events' images in {took:.1} s ({:.2} MB/s), {} transfers at once",
            files as f64 / 1e6,
            files as f64 / 1e6 / took.max(1e-3),
            self.transfers.allowed(),
        );
        Ok(())
    }

    async fn move_old_files(&self, thread: ThreadId, rank: impl Rank) -> Result<u64> {
        let _moving = self.files_lock(thread).await;
        let paths = self.db.read(move |c| files::old_paths(c, thread)).await?;
        let (tx, rx) = tokio::sync::mpsc::channel(self.host.most_at_once());
        let pieces = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|piece| (piece, rx))
        });
        let (read, stored) = tokio::join!(
            self.read_old_files(thread, paths, tx),
            self.store_blobs(pieces, rank)
        );
        stored?;
        let read = read?;
        let moved = read.iter().map(|f| f.size).sum();
        let mut batch = vec![];
        let mut batch_bytes = 0;
        for (i, file) in read.iter().enumerate() {
            batch_bytes += file.size;
            batch.push(file.clone());
            if batch_bytes >= MOVED_BATCH || i + 1 == read.len() {
                let (files, now) = (std::mem::take(&mut batch), now_ms());
                batch_bytes = 0;
                self.db
                    .write(move |c| {
                        files
                            .iter()
                            .try_for_each(|file| files::moved(c, thread, file, now))
                    })
                    .await?;
            }
        }
        Ok(moved)
    }

    async fn read_old_files(
        &self,
        thread: ThreadId,
        paths: Vec<String>,
        tx: tokio::sync::mpsc::Sender<blobs::Roomed>,
    ) -> Result<Vec<SessionFile>> {
        let mut read = vec![];
        for path in paths {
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
                if tx.is_closed() {
                    return Ok(read);
                }
                let _reading = self.old_part.lock().await;
                let (asked, tx, room) = (path.clone(), tx.clone(), self.move_room.clone());
                let (rest, pieces) = self
                    .db
                    .read(move |c| {
                        let mut pieces = vec![];
                        let rest =
                            files::old_part_chunks(c, thread, &asked, part, carry, |piece| {
                                let sha = sha256_hex(&piece);
                                pieces.push((sha.clone(), piece.len() as u64));
                                let held = tokio::runtime::Handle::current()
                                    .block_on(
                                        room.clone()
                                            .acquire_many_owned(blobs::kib(piece.len() as u64)),
                                    )
                                    .ok();
                                tx.blocking_send((sha, Content::Bytes(piece.into()), held))
                                    .is_ok()
                            })?;
                        Ok::<_, rusqlite::Error>((rest, pieces))
                    })
                    .await?;
                carry = rest;
                for (sha, size) in pieces {
                    file.size += size;
                    file.chunks.push(sha);
                }
            }
            if !carry.is_empty() {
                let sha = sha256_hex(&carry);
                file.size += carry.len() as u64;
                file.chunks.push(sha.clone());
                let held = self
                    .move_room
                    .clone()
                    .acquire_many_owned(blobs::kib(carry.len() as u64))
                    .await
                    .ok();
                if tx
                    .send((sha, Content::Bytes(carry.into()), held))
                    .await
                    .is_err()
                {
                    return Ok(read);
                }
            }
            read.push(file);
        }
        Ok(read)
    }

    async fn move_old_images(&self, thread: ThreadId, rank: impl Rank) -> Result<usize> {
        let mut after = 0;
        let mut changed = 0;
        let whole = self.host.budget();
        let share = whole / 4;
        loop {
            let mut room = self.move_room.acquire_many(blobs::kib(share)).await?;
            let events = self
                .db
                .read(move |c| files::image_events(c, thread, after, share / BATCH_HOLDS))
                .await?;
            let Some(&(last, _)) = events.last() else {
                break;
            };
            after = last;
            let text: u64 = events.iter().map(|(_, data)| data.len() as u64).sum();
            if text * BATCH_HOLDS > share {
                drop(room);
                room = self
                    .move_room
                    .acquire_many(blobs::kib((text * BATCH_HOLDS).min(whole)))
                    .await?;
            }
            let (replaced, images) =
                tokio::task::spawn_blocking(move || blobs::event_images(thread, events)).await?;
            self.put_blobs(images, rank.clone()).await?;
            if !replaced.is_empty() {
                changed += self.db.replace_events(thread, replaced).await?;
            }
            drop(room);
        }
        self.db.recount_held_images(thread).await?;
        Ok(changed)
    }
}

pub(super) async fn lock_of<K: Eq + std::hash::Hash>(
    locks: &std::sync::Mutex<HashMap<K, Arc<tokio::sync::Mutex<()>>>>,
    key: K,
) -> OwnedMutexGuard<()> {
    let lock = locks.lock().unwrap().entry(key).or_default().clone();
    lock.lock_owned().await
}

pub(super) fn free_lock_of<K: Eq + std::hash::Hash>(
    locks: &std::sync::Mutex<HashMap<K, Arc<tokio::sync::Mutex<()>>>>,
    key: K,
) -> Option<OwnedMutexGuard<()>> {
    let lock = locks.lock().unwrap().entry(key).or_default().clone();
    lock.try_lock_owned().ok()
}
