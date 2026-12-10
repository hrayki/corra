use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, bail};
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
}

struct Changed {
    rel: String,
    source: Source,
    hashed: Hashed,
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

enum Origin {
    Hub(Option<String>),
    Old(usize),
    New(usize),
}

struct Step {
    sha: String,
    origin: Origin,
}

enum Piece {
    Fetched(Vec<u8>),
    At(PathBuf, usize),
}

fn plan(chunks: &[String], mine: &HashMap<String, usize>, links: &Links) -> Vec<Step> {
    let mut first: HashMap<&str, usize> = HashMap::new();
    let mut steps = Vec::with_capacity(chunks.len());
    for (i, sha) in chunks.iter().enumerate() {
        let origin = if let Some(&old) = mine.get(sha) {
            Origin::Old(old)
        } else if let Some(&new) = first.get(sha.as_str()) {
            Origin::New(new)
        } else {
            first.insert(sha, i);
            Origin::Hub(links.links.get(sha).cloned())
        };
        steps.push(Step {
            sha: sha.clone(),
            origin,
        });
    }
    steps
}

async fn write_in_order<G, Fut>(
    steps: Vec<Step>,
    old: &Path,
    into: &Path,
    get: G,
) -> Result<std::fs::File>
where
    G: Fn(String, Option<String>) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>>>,
{
    use futures_util::future::{Either, TryFutureExt, ready};
    let mut out = std::fs::File::create(into)?;
    let mut arriving = futures_util::stream::iter(steps.into_iter().map(|step| {
        let sha = step.sha.clone();
        match step.origin {
            Origin::Hub(link) => Either::Left(get(step.sha, link).map_ok(Piece::Fetched)),
            Origin::Old(i) => Either::Right(ready(Ok(Piece::At(old.to_path_buf(), i)))),
            Origin::New(i) => Either::Right(ready(Ok(Piece::At(into.to_path_buf(), i)))),
        }
        .map_ok(move |piece| (sha, piece))
    }))
    .buffered(PARALLEL);
    while let Some((sha, piece)) = arriving.try_next().await? {
        let file = old.to_path_buf();
        out = tokio::task::spawn_blocking(move || -> Result<std::fs::File> {
            use std::io::Write;
            let bytes = match piece {
                Piece::Fetched(bytes) => bytes,
                Piece::At(path, idx) => read_chunk(&path, idx)?,
            };
            if sha256_hex(&bytes) != sha {
                bail!("a chunk of {} changed while it was read", file.display());
            }
            out.write_all(&bytes)?;
            Ok(out)
        })
        .await??;
    }
    Ok(out)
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
        if let Some(bad) = files.iter().find(|f| f.chunk_sizes().is_none()) {
            bail!(
                "the hub listed {} with chunks that don't fit its size",
                bad.path
            );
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
                if sent.is_some_and(|s| s.size > 0) {
                    changed.push(Changed {
                        rel: side,
                        source: Source::Bytes(Arc::default()),
                        hashed: Hashed::default(),
                    });
                }
            }
        }
        if changed.is_empty() {
            return Ok(());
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
        let tmp = path.with_file_name(format!(
            ".{}.corra-restore",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
        let steps = plan(&f.chunks, &mine, &links);
        let get = |sha: String, link: Option<String>| async move {
            self.get_chunk(thread, &sha, link).await
        };
        let (from, size) = (path.to_path_buf(), f.size);
        async {
            let out = write_in_order(steps, &from, &tmp, get).await?;
            let into = tmp.clone();
            tokio::task::spawn_blocking(move || -> Result<()> {
                out.sync_all()?;
                if out.metadata()?.len() != size {
                    bail!("{} came back the wrong size", from.display());
                }
                std::fs::rename(&into, &from)?;
                Ok(())
            })
            .await?
        }
        .await
        .inspect_err(|_| {
            if let Err(e) = std::fs::remove_file(&tmp)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("couldn't remove {}: {e}", tmp.display());
            }
        })
    }

    async fn fetch_chunks(
        &self,
        thread: ThreadId,
        wanted: Vec<String>,
    ) -> Result<HashMap<String, Vec<u8>>> {
        let links = self.links(thread, &wanted).await?;
        let gets: Vec<_> = wanted
            .into_iter()
            .map(|sha| {
                let link = links.links.get(&sha).cloned();
                self.get_named_chunk(thread, sha, link)
            })
            .collect();
        futures_util::stream::iter(gets)
            .buffer_unordered(PARALLEL)
            .try_collect()
            .await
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
}

impl Syncer {
    pub async fn put_file(&self, thread: ThreadId, rel: &str, data: Vec<u8>) -> Result<()> {
        let changed = [Changed {
            rel: rel.to_string(),
            hashed: hash_bytes(&data),
            source: Source::Bytes(Arc::new(data)),
        }];
        self.push(thread, &changed).await
    }

    pub async fn get_file(&self, thread: ThreadId, rel: &str) -> Result<Option<Vec<u8>>> {
        let Some(f) = self.remote(thread).await?.remove(rel) else {
            return Ok(None);
        };
        let wanted: Vec<String> = f
            .chunks
            .iter()
            .cloned()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let fetched = self.fetch_chunks(thread, wanted).await?;
        let mut out = Vec::with_capacity(f.size as usize);
        for sha in &f.chunks {
            out.extend_from_slice(&fetched[sha]);
        }
        if out.len() as u64 != f.size {
            bail!("{rel} came back {} bytes, not {}", out.len(), f.size);
        }
        Ok(Some(out))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: u32) -> Vec<u8> {
        let mut x = seed.wrapping_add(1);
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 24) as u8
            })
            .collect()
    }

    #[tokio::test]
    async fn a_restore_writes_chunks_as_they_arrive_and_fetches_each_once() {
        let chunk = CHUNK as usize;
        let seeds: Vec<u32> = [0, 1]
            .into_iter()
            .chain(10..30)
            .chain([10, 11, 0])
            .collect();
        let mut data: Vec<u8> = seeds.iter().flat_map(|s| noise(chunk, *s)).collect();
        data.extend(noise(1000, 99));
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("conv.db");
        let into = dir.path().join(".conv.db.corra-restore");
        std::fs::write(&old, &data[..2 * chunk]).unwrap();

        let chunks = hash_bytes(&data).chunks;
        let first: HashMap<String, usize> = chunks
            .iter()
            .enumerate()
            .rev()
            .map(|(i, sha)| (sha.clone(), i))
            .collect();
        let mine: HashMap<String, usize> = hash_file(&old, &[])
            .unwrap()
            .chunks
            .into_iter()
            .enumerate()
            .map(|(i, sha)| (sha, i))
            .collect();
        let gets = std::sync::Mutex::new(vec![]);
        let get = |sha: String, _: Option<String>| {
            let written = std::fs::metadata(&into).unwrap().len() / CHUNK;
            let at = first[&sha];
            gets.lock().unwrap().push((sha, at, written as usize));
            let bytes = data[at * chunk..((at + 1) * chunk).min(data.len())].to_vec();
            async move { Ok(bytes) }
        };
        let steps = plan(&chunks, &mine, &Links::default());
        drop(write_in_order(steps, &old, &into, get).await.unwrap());

        assert_eq!(std::fs::read(&into).unwrap(), data);
        let gets = gets.into_inner().unwrap();
        let fetched: HashSet<&String> = gets.iter().map(|(sha, _, _)| sha).collect();
        assert_eq!(
            (gets.len(), fetched.len()),
            (21, 21),
            "the 20 distinct middle chunks and the short last one, each once"
        );
        for (_, at, written) in &gets {
            assert!(
                *at < written + PARALLEL,
                "chunk {at} was fetched with only {written} written"
            );
        }
    }
}
