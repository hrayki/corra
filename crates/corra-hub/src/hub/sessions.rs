use std::collections::BTreeMap;

use anyhow::{Result, bail};
use corra_proto::files::{CHUNK, Links, Missing, SessionFile, Upload};
use corra_proto::{AgentKind, StoredEvent, Thread, ThreadId, now_ms};
use futures_util::{StreamExt, TryStreamExt};

use super::Hub;
use crate::blobs::{Reading, is_sha256, sha256_hex};
use crate::session_files as files;

impl Hub {
    pub async fn session_files(
        &self,
        thread: ThreadId,
        agent: Option<AgentKind>,
    ) -> Result<Vec<SessionFile>> {
        self.files_ready(thread).await?;
        self.db.read(move |c| files::list(c, thread, agent)).await
    }

    pub async fn missing_chunks(&self, mut chunks: Vec<String>) -> Result<Missing> {
        chunks.sort();
        chunks.dedup();
        if let Some(bad) = chunks.iter().find(|c| !is_sha256(c)) {
            bail!("{bad} isn't a sha256");
        }
        let sizes = self.chunk_sizes(chunks.clone()).await?;
        let missing: Vec<String> = chunks
            .into_iter()
            .zip(sizes)
            .filter_map(|(sha, size)| size.is_none().then_some(sha))
            .collect();
        let mut uploads = BTreeMap::new();
        if !missing.is_empty() {
            self.store.ready().await?;
        }
        for sha in &missing {
            if let Some(up) = self.blob_upload_link(sha)? {
                uploads.insert(
                    sha.clone(),
                    Upload {
                        url: up.url,
                        headers: up.headers,
                    },
                );
            }
        }
        Ok(Missing { missing, uploads })
    }

    pub async fn put_chunk(&self, sha256: &str, bytes: axum::body::Bytes) -> Result<()> {
        if bytes.len() as u64 > CHUNK {
            bail!("a chunk is at most {CHUNK} bytes");
        }
        if sha256_hex(&bytes) != sha256 {
            bail!("the chunk doesn't match its hash");
        }
        self.put_blob_as(sha256, bytes).await
    }

    pub async fn save_session_files(
        &self,
        thread: ThreadId,
        agent: Option<AgentKind>,
        files: Vec<SessionFile>,
    ) -> Result<Result<(), Vec<String>>> {
        self.files_ready(thread).await?;
        if let Err(missing) = self.chunks_here(&files).await? {
            return Ok(Err(missing));
        }
        let _writing = self.files_lock(thread).await;
        let now = now_ms();
        self.db
            .write(move |c| files::save(c, thread, agent, &files, now))
            .await?;
        Ok(Ok(()))
    }

    pub(crate) async fn keep_brought(
        &self,
        t: Thread,
        events: Vec<StoredEvent>,
        files: Vec<SessionFile>,
        repo: Option<String>,
    ) -> Result<()> {
        if self.chunks_here(&files).await?.is_err() {
            bail!("its session files didn't all reach the hub");
        }
        if t.is_open()
            && let Some(machine) = t.machine
        {
            self.keep_thread_apart(&t, machine).await?;
        }
        self.db.insert_brought(&t, events, files, repo).await?;
        self.publish_thread(t.id).await;
        Ok(())
    }

    async fn chunks_here(&self, files: &[SessionFile]) -> Result<Result<(), Vec<String>>> {
        let mut wanted = vec![];
        for f in files {
            let Some(sizes) = f.chunk_sizes() else {
                bail!(
                    "{} lists {} chunks for {} bytes",
                    f.path,
                    f.chunks.len(),
                    f.size
                );
            };
            if let Some(bad) = f.chunks.iter().find(|c| !is_sha256(c)) {
                bail!("{bad} isn't a sha256");
            }
            wanted.extend(f.chunks.iter().cloned().zip(sizes));
        }
        let have = self
            .chunk_sizes(wanted.iter().map(|(sha, _)| sha.clone()).collect())
            .await?;
        let mut unknown = BTreeMap::new();
        for ((sha, want), have) in wanted.into_iter().zip(have) {
            match have {
                Some(n) if n == want => {}
                Some(n) => bail!("chunk {sha} is {n} bytes where {want} were expected"),
                None => {
                    unknown.insert(sha, want);
                }
            }
        }
        let mut missing: Vec<String> = futures_util::stream::iter(unknown)
            .map(|(sha, size)| async move {
                let adopted = self.adopt_blob(&sha, size).await?;
                anyhow::Ok((!adopted).then_some(sha))
            })
            .buffer_unordered(self.transfers.most())
            .try_filter_map(|missing| async move { Ok(missing) })
            .try_collect()
            .await?;
        if !missing.is_empty() {
            missing.sort();
            return Ok(Err(missing));
        }
        Ok(Ok(()))
    }

    async fn chunk_sizes(&self, shas: Vec<String>) -> Result<Vec<Option<u64>>> {
        self.db.read(move |c| files::chunk_sizes(c, &shas)).await
    }

    pub async fn session_chunk(&self, thread: ThreadId, sha256: &str) -> Result<Option<Reading>> {
        let asked = vec![sha256.to_string()];
        let mut held = self
            .db
            .read(move |c| files::where_held(c, thread, asked))
            .await?;
        Ok(match held.pop() {
            None => None,
            Some((sha, None)) => Some(self.open_blob(&sha).await?),
            Some((sha, Some(place))) => {
                let bytes = self.chunk_in_pack(&sha, &place).await?;
                Some(futures_util::stream::once(async { Ok(bytes) }).boxed())
            }
        })
    }

    pub async fn chunk_links(&self, thread: ThreadId, chunks: Vec<String>) -> Result<Links> {
        let held = self
            .db
            .read(move |c| files::where_held(c, thread, chunks))
            .await?;
        let mut out = Links::default();
        for (sha, place) in held {
            let blob = place.as_ref().map_or(&sha, |p| &p.pack);
            if !out.links.contains_key(blob)
                && let Some(url) = self.blob_download_link(blob)
            {
                out.links.insert(blob.clone(), url);
            }
            if let Some(place) = place {
                out.packed.insert(sha, place);
            }
        }
        Ok(out)
    }
}
