use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};
use corra_proto::ThreadId;
use corra_proto::files::{CHUNK, Links, Missing, Needed, SessionFile, Upload};
use futures_util::{StreamExt, TryStreamExt};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

const PARALLEL: usize = 4;

pub struct Syncer {
    http: reqwest::Client,
    bucket: reqwest::Client,
    base: String,
    token: String,
    sent: std::sync::Mutex<HashMap<(ThreadId, String), Hashed>>,
    locks: std::sync::Mutex<HashMap<ThreadId, Arc<Mutex<()>>>>,
    legacy: AtomicBool,
}

pub type SyncRef = Arc<Syncer>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Hashed {
    size: u64,
    chunks: Vec<String>,
}

impl Hashed {
    fn of(f: &SessionFile) -> Self {
        Hashed {
            size: f.size,
            chunks: f.chunks.clone(),
        }
    }

    fn file(&self, path: &str) -> SessionFile {
        SessionFile {
            path: path.to_string(),
            size: self.size,
            chunks: self.chunks.clone(),
        }
    }
}

enum Source {
    File(PathBuf),
    Bytes(Arc<Vec<u8>>),
}

impl Source {
    async fn chunk(&self, idx: usize) -> Result<Vec<u8>> {
        match self {
            Source::File(path) => {
                let path = path.clone();
                Ok(tokio::task::spawn_blocking(move || read_chunk(&path, idx)).await??)
            }
            Source::Bytes(data) => {
                let start = (idx as u64 * CHUNK) as usize;
                let end = (start + CHUNK as usize).min(data.len());
                Ok(data.get(start..end).unwrap_or_default().to_vec())
            }
        }
    }

    async fn whole(&self) -> Result<Vec<u8>> {
        match self {
            Source::File(path) => Ok(tokio::fs::read(path).await?),
            Source::Bytes(data) => Ok(data.as_ref().clone()),
        }
    }
}

struct Changed {
    rel: String,
    source: Source,
    hashed: Hashed,
    had: u64,
}

fn is_append_only(rel: &str) -> bool {
    rel.ends_with(".jsonl")
}

fn is_sqlite_shm(rel: &str) -> bool {
    rel.ends_with(".db-shm")
}

fn sqlite_sidecar_parent(rel: &str) -> Option<&str> {
    rel.strip_suffix("-wal")
        .or_else(|| rel.strip_suffix("-journal"))
        .filter(|base| base.ends_with(".db"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn hash_file(path: &Path, keep: &[String]) -> std::io::Result<Hashed> {
    let mut f = std::fs::File::open(path)?;
    let mut size = keep.len() as u64 * CHUNK;
    f.seek(SeekFrom::Start(size))?;
    let mut chunks = keep.to_vec();
    let mut buf = vec![0u8; CHUNK as usize];
    loop {
        let n = read_full(&mut f, &mut buf)?;
        if n == 0 {
            break;
        }
        chunks.push(sha256_hex(&buf[..n]));
        size += n as u64;
        if n < buf.len() {
            break;
        }
    }
    Ok(Hashed { size, chunks })
}

fn hash_bytes(data: &[u8]) -> Hashed {
    Hashed {
        size: data.len() as u64,
        chunks: data.chunks(CHUNK as usize).map(sha256_hex).collect(),
    }
}

fn read_full(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

fn read_chunk(path: &Path, idx: usize) -> std::io::Result<Vec<u8>> {
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(idx as u64 * CHUNK))?;
    let mut buf = vec![0u8; CHUNK as usize];
    let n = read_full(&mut f, &mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

impl Syncer {
    pub fn new(hub: &str, token: &str) -> SyncRef {
        Arc::new(Syncer {
            http: crate::tls::hub_http_client(Some(std::time::Duration::from_secs(120))),
            bucket: crate::tls::third_party_http_builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .expect("bucket http client"),
            base: hub.trim_end_matches('/').to_string(),
            token: token.to_string(),
            sent: std::sync::Mutex::new(HashMap::new()),
            locks: std::sync::Mutex::new(HashMap::new()),
            legacy: AtomicBool::new(false),
        })
    }

    fn lock(&self, thread: ThreadId) -> Arc<Mutex<()>> {
        self.locks
            .lock()
            .unwrap()
            .entry(thread)
            .or_default()
            .clone()
    }

    fn get_sent(&self, thread: ThreadId, rel: &str) -> Option<Hashed> {
        self.sent
            .lock()
            .unwrap()
            .get(&(thread, rel.to_string()))
            .cloned()
    }

    fn set_sent(&self, thread: ThreadId, rel: &str, hashed: Hashed) {
        self.sent
            .lock()
            .unwrap()
            .insert((thread, rel.to_string()), hashed);
    }

    async fn remote(&self, thread: ThreadId) -> Result<HashMap<String, SessionFile>> {
        let r = self
            .http
            .get(format!("{}/runner/files/{thread}", self.base))
            .bearer_auth(&self.token)
            .send()
            .await?;
        if !r.status().is_success() {
            bail!("hub answered {}", r.status());
        }
        let files: Vec<SessionFile> = r.json().await?;
        if files.iter().any(|f| f.chunk_sizes().is_none()) {
            self.legacy.store(true, Ordering::Relaxed);
        }
        Ok(files.into_iter().map(|f| (f.path.clone(), f)).collect())
    }

    pub async fn upload(&self, thread: ThreadId, base: &Path, files: Vec<PathBuf>) -> Result<()> {
        let lock = self.lock(thread);
        let _g = lock.lock().await;
        let mut items: Vec<(String, PathBuf)> = files
            .into_iter()
            .filter_map(|file| {
                let rel = file.strip_prefix(base).ok()?.to_string_lossy().to_string();
                (!is_sqlite_shm(&rel)).then_some((rel, file))
            })
            .collect();
        items.sort_by_key(|(rel, _)| sqlite_sidecar_parent(rel).is_none());
        let present: HashSet<String> = items.iter().map(|(rel, _)| rel.clone()).collect();
        let mut remote: Option<HashMap<String, SessionFile>> = None;
        let mut changed = vec![];
        let mut dbs = vec![];
        for (rel, file) in items {
            if rel.ends_with(".db") {
                dbs.push(rel.clone());
            }
            let sent = match self.get_sent(thread, &rel) {
                Some(s) => Some(s),
                None => {
                    if remote.is_none() {
                        remote = Some(self.remote(thread).await?);
                    }
                    remote.as_ref().unwrap().get(&rel).map(Hashed::of)
                }
            };
            let keep = match &sent {
                Some(s) if is_append_only(&rel) => s
                    .chunks
                    .get(..(s.size / CHUNK) as usize)
                    .map(<[String]>::to_vec)
                    .unwrap_or_default(),
                _ => vec![],
            };
            let Ok((source, hashed)) = snapshot(file, keep).await else {
                continue;
            };
            if sent.as_ref() != Some(&hashed) {
                changed.push(Changed {
                    rel,
                    source,
                    hashed,
                    had: sent.map_or(0, |s| s.size),
                });
            }
        }
        for db in dbs {
            for suffix in ["-wal", "-journal"] {
                let side = format!("{db}{suffix}");
                if present.contains(&side) {
                    continue;
                }
                let sent = match self.get_sent(thread, &side) {
                    Some(s) => Some(s),
                    None => {
                        if remote.is_none() {
                            remote = Some(self.remote(thread).await?);
                        }
                        remote.as_ref().unwrap().get(&side).map(Hashed::of)
                    }
                };
                if let Some(had) = sent.map(|s| s.size).filter(|n| *n > 0) {
                    changed.push(Changed {
                        rel: side,
                        source: Source::Bytes(Arc::default()),
                        hashed: Hashed::default(),
                        had,
                    });
                }
            }
        }
        if changed.is_empty() {
            return Ok(());
        }
        if self.legacy.load(Ordering::Relaxed) {
            return self.push_whole(thread, &changed).await;
        }
        self.push(thread, &changed).await
    }

    async fn push(&self, thread: ThreadId, changed: &[Changed]) -> Result<()> {
        let mut at: HashMap<&str, (&Source, usize)> = HashMap::new();
        for c in changed {
            for (i, sha) in c.hashed.chunks.iter().enumerate() {
                at.entry(sha.as_str()).or_insert((&c.source, i));
            }
        }
        let r = self
            .http
            .post(format!("{}/runner/chunks/{thread}", self.base))
            .bearer_auth(&self.token)
            .json(&Needed {
                chunks: at.keys().map(|s| s.to_string()).collect(),
            })
            .send()
            .await?;
        if r.status() == reqwest::StatusCode::NOT_FOUND {
            self.legacy.store(true, Ordering::Relaxed);
            return self.push_whole(thread, changed).await;
        }
        if !r.status().is_success() {
            bail!("hub answered {} for the chunks it lacks", r.status());
        }
        let missing: Missing = r.json().await?;
        self.send_chunks(thread, &missing, &at).await?;
        let files: Vec<SessionFile> = changed.iter().map(|c| c.hashed.file(&c.rel)).collect();
        for attempt in 0..2 {
            let r = self
                .http
                .put(format!("{}/runner/files/{thread}", self.base))
                .bearer_auth(&self.token)
                .json(&files)
                .send()
                .await?;
            if r.status().is_success() {
                for c in changed {
                    self.set_sent(thread, &c.rel, c.hashed.clone());
                }
                return Ok(());
            }
            if r.status() != reqwest::StatusCode::CONFLICT || attempt == 1 {
                bail!("hub answered {} saving the files", r.status());
            }
            let still: Missing = r.json().await?;
            self.send_chunks(thread, &still, &at).await?;
        }
        Ok(())
    }

    async fn send_chunks(
        &self,
        thread: ThreadId,
        missing: &Missing,
        at: &HashMap<&str, (&Source, usize)>,
    ) -> Result<()> {
        let mut sends = Vec::with_capacity(missing.missing.len());
        for sha in &missing.missing {
            let Some((source, idx)) = at.get(sha.as_str()).copied() else {
                bail!("the hub asked for chunk {sha}, which isn't here");
            };
            sends.push(self.send_chunk(thread, sha, source, idx, missing.uploads.get(sha)));
        }
        futures_util::stream::iter(sends)
            .buffer_unordered(PARALLEL)
            .try_collect::<()>()
            .await
    }

    async fn send_chunk(
        &self,
        thread: ThreadId,
        sha: &str,
        source: &Source,
        idx: usize,
        link: Option<&Upload>,
    ) -> Result<()> {
        let bytes = source.chunk(idx).await?;
        if sha256_hex(&bytes) != sha {
            bail!("a file changed while it was being sent");
        }
        let r = match link {
            Some(up) => {
                let mut req = self.bucket.put(&up.url).body(bytes);
                for (k, v) in &up.headers {
                    req = req.header(k, v);
                }
                req.send().await?
            }
            None => {
                self.http
                    .put(format!("{}/runner/chunk/{thread}/{sha}", self.base))
                    .bearer_auth(&self.token)
                    .body(bytes)
                    .send()
                    .await?
            }
        };
        if !r.status().is_success() && r.status() != reqwest::StatusCode::PRECONDITION_FAILED {
            bail!("uploading chunk {sha} got {}", r.status());
        }
        Ok(())
    }

    async fn push_whole(&self, thread: ThreadId, changed: &[Changed]) -> Result<()> {
        for c in changed {
            let data = c.source.whole().await?;
            if is_append_only(&c.rel) && c.had == data.len() as u64 {
                self.set_sent(thread, &c.rel, c.hashed.clone());
                continue;
            }
            let grew = is_append_only(&c.rel) && c.had > 0 && (c.had as usize) < data.len();
            if !grew || !self.put_tail(thread, &c.rel, &data, c.had).await? {
                self.put_whole(thread, &c.rel, data).await?;
            }
            self.set_sent(thread, &c.rel, c.hashed.clone());
        }
        Ok(())
    }

    async fn put_tail(&self, thread: ThreadId, rel: &str, data: &[u8], from: u64) -> Result<bool> {
        let r = self
            .http
            .put(format!("{}/runner/file/{thread}", self.base))
            .query(&[("path", rel), ("offset", &from.to_string())])
            .bearer_auth(&self.token)
            .body(data[from as usize..].to_vec())
            .send()
            .await?;
        if r.status() == reqwest::StatusCode::CONFLICT {
            return Ok(false);
        }
        if !r.status().is_success() {
            bail!("hub answered {} for {rel}", r.status());
        }
        Ok(true)
    }

    async fn put_whole(&self, thread: ThreadId, rel: &str, data: Vec<u8>) -> Result<()> {
        let r = self
            .http
            .put(format!("{}/runner/file/{thread}", self.base))
            .query(&[("path", rel), ("offset", "0"), ("replace", "true")])
            .bearer_auth(&self.token)
            .body(data)
            .send()
            .await?;
        if !r.status().is_success() {
            bail!("hub answered {} for {rel}", r.status());
        }
        Ok(())
    }

    pub async fn restore(
        &self,
        thread: ThreadId,
        base: &Path,
        force_mutable: bool,
    ) -> Result<usize> {
        let lock = self.lock(thread);
        let _g = lock.lock().await;
        let remote = self.remote(thread).await?;
        let mut restored_dbs = HashSet::new();
        for rel in remote.keys() {
            if rel.starts_with("work/") || !rel.ends_with(".db") {
                continue;
            }
            if force_mutable || !tokio::fs::try_exists(base.join(rel)).await.unwrap_or(false) {
                restored_dbs.insert(rel.clone());
            }
        }
        let mut ordered: Vec<SessionFile> = remote.into_values().collect();
        ordered.sort_by_key(|f| (sqlite_sidecar_parent(&f.path).is_some(), f.path.clone()));
        let mut n = 0;
        for f in ordered {
            let rel = f.path.clone();
            if rel.starts_with("work/") || is_sqlite_shm(&rel) {
                continue;
            }
            let path = base.join(&rel);
            if let Some(parent_db) = sqlite_sidecar_parent(&rel) {
                if !restored_dbs.contains(parent_db) {
                    continue;
                }
                if f.size == 0 {
                    remove_stale(&path).await?;
                    self.set_sent(thread, &rel, Hashed::of(&f));
                    continue;
                }
            } else if is_append_only(&rel) {
                let local = tokio::fs::metadata(&path)
                    .await
                    .map(|m| m.len())
                    .unwrap_or(0);
                if local >= f.size {
                    continue;
                }
            } else if rel.ends_with(".db") {
                if !restored_dbs.contains(&rel) {
                    continue;
                }
            } else if !force_mutable && tokio::fs::try_exists(&path).await.unwrap_or(false) {
                continue;
            }
            if rel.ends_with(".db") {
                for suffix in ["-shm", "-wal", "-journal"] {
                    remove_stale(&base.join(format!("{rel}{suffix}"))).await?;
                }
            }
            self.fetch(thread, &f, &path).await?;
            self.set_sent(thread, &rel, Hashed::of(&f));
            n += 1;
        }
        Ok(n)
    }

    async fn fetch(&self, thread: ThreadId, f: &SessionFile, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        if self.legacy.load(Ordering::Relaxed) {
            let bytes = self
                .get_whole(thread, &f.path)
                .await?
                .with_context(|| format!("the hub lost {}", f.path))?;
            tokio::fs::write(path, bytes).await?;
            return Ok(());
        }
        let local = {
            let p = path.to_path_buf();
            tokio::task::spawn_blocking(move || hash_file(&p, &[]).unwrap_or_default()).await?
        };
        let mine: HashMap<String, usize> = local
            .chunks
            .iter()
            .enumerate()
            .map(|(i, sha)| (sha.clone(), i))
            .collect();
        let wanted: Vec<String> = f
            .chunks
            .iter()
            .filter(|sha| !mine.contains_key(*sha))
            .cloned()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let links = self.links(thread, &wanted).await?;
        let gets: Vec<_> = wanted
            .into_iter()
            .map(|sha| {
                let link = links.links.get(&sha).cloned();
                self.get_named_chunk(thread, sha, link)
            })
            .collect();
        let fetched: HashMap<String, Vec<u8>> = futures_util::stream::iter(gets)
            .buffer_unordered(PARALLEL)
            .try_collect()
            .await?;
        let tmp = path.with_file_name(format!(
            ".{}.corra-restore",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
        let (from, into, chunks, size) =
            (path.to_path_buf(), tmp.clone(), f.chunks.clone(), f.size);
        tokio::task::spawn_blocking(move || -> Result<()> {
            use std::io::Write;
            let mut out = std::fs::File::create(&into)?;
            for sha in &chunks {
                let bytes = match fetched.get(sha) {
                    Some(b) => b.clone(),
                    None => read_chunk(&from, mine[sha])?,
                };
                if sha256_hex(&bytes) != *sha {
                    bail!("a chunk of {} changed while it was read", from.display());
                }
                out.write_all(&bytes)?;
            }
            out.sync_all()?;
            if out.metadata()?.len() != size {
                bail!("{} came back the wrong size", from.display());
            }
            std::fs::rename(&into, &from)?;
            Ok(())
        })
        .await?
        .inspect_err(|_| {
            if let Err(e) = std::fs::remove_file(&tmp)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("couldn't remove {}: {e}", tmp.display());
            }
        })
    }

    async fn links(&self, thread: ThreadId, wanted: &[String]) -> Result<Links> {
        if wanted.is_empty() {
            return Ok(Links::default());
        }
        let r = self
            .http
            .post(format!("{}/runner/chunks/{thread}/links", self.base))
            .bearer_auth(&self.token)
            .json(&Needed {
                chunks: wanted.to_vec(),
            })
            .send()
            .await?;
        if !r.status().is_success() {
            bail!("hub answered {} for chunk links", r.status());
        }
        Ok(r.json().await?)
    }

    async fn get_named_chunk(
        &self,
        thread: ThreadId,
        sha: String,
        link: Option<String>,
    ) -> Result<(String, Vec<u8>)> {
        let bytes = self.get_chunk(thread, &sha, link).await?;
        Ok((sha, bytes))
    }

    async fn get_chunk(
        &self,
        thread: ThreadId,
        sha: &str,
        link: Option<String>,
    ) -> Result<Vec<u8>> {
        let r = match link {
            Some(url) => self.bucket.get(url).send().await?,
            None => {
                self.http
                    .get(format!("{}/runner/chunk/{thread}/{sha}", self.base))
                    .bearer_auth(&self.token)
                    .send()
                    .await?
            }
        };
        if !r.status().is_success() {
            bail!("fetching chunk {sha} got {}", r.status());
        }
        let bytes = r.bytes().await?.to_vec();
        if sha256_hex(&bytes) != sha {
            bail!("chunk {sha} came back damaged");
        }
        Ok(bytes)
    }

    async fn get_whole(&self, thread: ThreadId, rel: &str) -> Result<Option<Vec<u8>>> {
        let r = self
            .http
            .get(format!("{}/runner/file/{thread}", self.base))
            .query(&[("path", rel)])
            .bearer_auth(&self.token)
            .send()
            .await?;
        if r.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !r.status().is_success() {
            bail!("hub answered {} for {rel}", r.status());
        }
        Ok(Some(r.bytes().await?.to_vec()))
    }
}

impl Syncer {
    pub async fn put_file(&self, thread: ThreadId, rel: &str, data: Vec<u8>) -> Result<()> {
        let changed = [Changed {
            rel: rel.to_string(),
            hashed: hash_bytes(&data),
            source: Source::Bytes(Arc::new(data)),
            had: 0,
        }];
        if self.legacy.load(Ordering::Relaxed) {
            return self.push_whole(thread, &changed).await;
        }
        self.push(thread, &changed).await
    }

    pub async fn get_file(&self, thread: ThreadId, rel: &str) -> Result<Option<Vec<u8>>> {
        self.get_whole(thread, rel).await
    }

    pub async fn list_prefix(&self, thread: ThreadId, prefix: &str) -> Result<Vec<String>> {
        Ok(self
            .remote(thread)
            .await?
            .into_keys()
            .filter(|k| k.starts_with(prefix))
            .collect())
    }
}

async fn snapshot(file: PathBuf, keep: Vec<String>) -> Result<(Source, Hashed)> {
    tokio::task::spawn_blocking(move || {
        if is_append_only(&file.to_string_lossy()) {
            let grown = std::fs::metadata(&file)?.len() >= keep.len() as u64 * CHUNK;
            let hashed = hash_file(&file, if grown { &keep } else { &[] })?;
            return Ok((Source::File(file), hashed));
        }
        let data = std::fs::read(&file)?;
        let hashed = hash_bytes(&data);
        Ok((Source::Bytes(Arc::new(data)), hashed))
    })
    .await?
}

async fn remove_stale(path: &Path) -> Result<()> {
    match tokio::fs::remove_file(path).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(anyhow::Error::new(e).context(format!("removing {}", path.display())))
        }
        _ => Ok(()),
    }
}

pub fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}
