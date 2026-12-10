use std::collections::BTreeMap;

use anyhow::{Result, bail};
use corra_proto::files::{CHUNK, Links, Missing, SessionFile, Upload};
use corra_proto::{ThreadId, now_ms};

use super::Hub;
use crate::blobs::{is_sha256, sha256_hex};
use crate::session_files as files;

impl Hub {
    pub async fn session_files(&self, thread: ThreadId) -> Result<Vec<SessionFile>> {
        self.files_ready(thread).await?;
        self.db.read(move |c| files::list(c, thread)).await
    }

    pub async fn missing_chunks(&self, mut chunks: Vec<String>) -> Result<Missing> {
        chunks.sort();
        chunks.dedup();
        if let Some(bad) = chunks.iter().find(|c| !is_sha256(c)) {
            bail!("{bad} isn't a sha256");
        }
        let sizes = self.blob_sizes(chunks.clone()).await?;
        let missing: Vec<String> = chunks
            .into_iter()
            .zip(sizes)
            .filter_map(|(sha, size)| size.is_none().then_some(sha))
            .collect();
        let mut uploads = BTreeMap::new();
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

    pub async fn put_chunk(&self, sha256: &str, bytes: Vec<u8>) -> Result<()> {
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
        files: Vec<SessionFile>,
    ) -> Result<Result<(), Vec<String>>> {
        self.files_ready(thread).await?;
        let mut wanted = vec![];
        for f in &files {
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
            .blob_sizes(wanted.iter().map(|(sha, _)| sha.clone()).collect())
            .await?;
        let mut missing = vec![];
        for ((sha, want), have) in wanted.iter().zip(have) {
            match have {
                Some(n) if n == *want => {}
                Some(n) => bail!("chunk {sha} is {n} bytes where {want} were expected"),
                None if self.adopt_blob(sha, *want).await? => {}
                None => missing.push(sha.clone()),
            }
        }
        if !missing.is_empty() {
            missing.sort();
            missing.dedup();
            return Ok(Err(missing));
        }
        let _writing = self.files_lock(thread).await;
        let now = now_ms();
        self.db
            .write(move |c| files::save(c, thread, &files, now))
            .await?;
        Ok(Ok(()))
    }

    pub async fn session_chunk(&self, thread: ThreadId, sha256: &str) -> Result<Option<Vec<u8>>> {
        let sha = sha256.to_string();
        if !self
            .db
            .read(move |c| files::uses_chunk(c, thread, &sha))
            .await?
        {
            return Ok(None);
        }
        self.blob(sha256).await.map(Some)
    }

    pub async fn chunk_links(&self, thread: ThreadId, chunks: Vec<String>) -> Result<Links> {
        let mut links = BTreeMap::new();
        for sha in chunks {
            let asked = sha.clone();
            if !self
                .db
                .read(move |c| files::uses_chunk(c, thread, &asked))
                .await?
            {
                continue;
            }
            if let Some(url) = self.blob_download_link(&sha) {
                links.insert(sha, url);
            }
        }
        Ok(Links { links })
    }

    pub async fn read_session_file(&self, thread: ThreadId, path: &str) -> Result<Option<Vec<u8>>> {
        self.files_ready(thread).await?;
        let p = path.to_string();
        let Some(f) = self.db.read(move |c| files::one(c, thread, &p)).await? else {
            return Ok(None);
        };
        let mut out = Vec::with_capacity(f.size as usize);
        for sha in &f.chunks {
            out.extend(self.blob(sha).await?);
        }
        if out.len() as u64 != f.size {
            bail!("{path} reassembled to {} bytes, not {}", out.len(), f.size);
        }
        Ok(Some(out))
    }

    pub async fn write_session_file(
        &self,
        thread: ThreadId,
        path: &str,
        bytes: &[u8],
    ) -> Result<u64> {
        self.files_ready(thread).await?;
        let _writing = self.files_lock(thread).await;
        let file = self.chunked(path, bytes, vec![], 0).await?;
        let size = file.size;
        let now = now_ms();
        self.db
            .write(move |c| files::save(c, thread, &[file], now))
            .await?;
        Ok(size)
    }

    pub async fn append_session_file(
        &self,
        thread: ThreadId,
        path: &str,
        offset: u64,
        bytes: &[u8],
    ) -> Result<Result<u64, u64>> {
        self.files_ready(thread).await?;
        let _writing = self.files_lock(thread).await;
        let p = path.to_string();
        let now_file = self
            .db
            .read(move |c| files::one(c, thread, &p))
            .await?
            .unwrap_or(SessionFile {
                path: path.to_string(),
                size: 0,
                chunks: vec![],
            });
        if now_file.size != offset {
            return Ok(Err(now_file.size));
        }
        let full = (now_file.size / CHUNK) as usize;
        let mut tail = match now_file.chunks.get(full) {
            Some(sha) => self.blob(sha).await?,
            None => vec![],
        };
        tail.extend_from_slice(bytes);
        let kept = now_file.chunks[..full].to_vec();
        let file = self.chunked(path, &tail, kept, full as u64 * CHUNK).await?;
        let size = file.size;
        let now = now_ms();
        self.db
            .write(move |c| files::save(c, thread, &[file], now))
            .await?;
        Ok(Ok(size))
    }

    async fn chunked(
        &self,
        path: &str,
        bytes: &[u8],
        mut chunks: Vec<String>,
        before: u64,
    ) -> Result<SessionFile> {
        for piece in bytes.chunks(CHUNK as usize) {
            chunks.push(self.put_blob(piece.to_vec()).await?);
        }
        Ok(SessionFile {
            path: path.to_string(),
            size: before + bytes.len() as u64,
            chunks,
        })
    }
}
