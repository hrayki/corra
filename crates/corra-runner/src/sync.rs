use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use corra_host::{Load, Priority, Transfers, Tried};
use corra_proto::files::{CHUNK, Links, Missing, Needed, SessionFile, Upload};
use corra_proto::{AgentKind, ThreadId};
use futures_util::{StreamExt, TryStreamExt};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

pub struct Syncer {
    net: Arc<Net>,
    transfers: Transfers,
    sent: std::sync::Mutex<HashMap<(ThreadId, String), Hashed>>,
    locks: std::sync::Mutex<HashMap<ThreadId, Arc<Mutex<()>>>>,
}

pub type SyncRef = Arc<Syncer>;

const PARTIAL: &str = ".corra-restore";
const LINKS_AT_ONCE: usize = 1000;
const FILE_COST: u64 = 64 << 10;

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

struct Net {
    http: reqwest::Client,
    bucket: reqwest::Client,
    base: String,
    token: String,
}

pub(crate) async fn timed_out(r: reqwest::Response) -> bool {
    let status = r.status().as_u16();
    corra_host::bucket_timed_out(status, &r.text().await.unwrap_or_default())
}

pub(crate) fn unsent<T>(e: reqwest::Error) -> Tried<T, anyhow::Error> {
    if e.is_timeout() {
        Tried::Throttled(e.into())
    } else {
        Tried::Failed(e.into())
    }
}

#[derive(Clone)]
enum Source {
    File(PathBuf, u64),
    Copy(Arc<std::fs::File>),
    Bytes(Arc<Vec<u8>>),
}

impl Source {
    async fn chunk(&self, idx: usize) -> Result<Vec<u8>> {
        match self {
            Source::File(path, size) => {
                let path = path.clone();
                let left = size.saturating_sub(idx as u64 * CHUNK).min(CHUNK) as usize;
                let mut bytes =
                    tokio::task::spawn_blocking(move || read_chunk(&path, idx)).await??;
                bytes.truncate(left);
                Ok(bytes)
            }
            Source::Copy(file) => {
                let file = file.clone();
                Ok(tokio::task::spawn_blocking(move || chunk_at(&file, idx)).await??)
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
    sent: Option<Hashed>,
}

fn is_append_only(rel: &str) -> bool {
    rel.ends_with(".jsonl")
}

fn is_database(rel: &str) -> bool {
    rel.ends_with(".db") || rel.ends_with(".sqlite")
}

fn is_sqlite_shm(rel: &str) -> bool {
    rel.strip_suffix("-shm").is_some_and(is_database)
}

fn sqlite_sidecar_parent(rel: &str) -> Option<&str> {
    rel.strip_suffix("-wal")
        .or_else(|| rel.strip_suffix("-journal"))
        .filter(|base| is_database(base))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn hash_file(path: &Path, keep: &[String]) -> std::io::Result<Hashed> {
    hash_open(&mut std::fs::File::open(path)?, keep)
}

fn hash_open(f: &mut std::fs::File, keep: &[String]) -> std::io::Result<Hashed> {
    let mut size = keep.len() as u64 * CHUNK;
    f.seek(SeekFrom::Start(size))?;
    let mut chunks = keep.to_vec();
    let mut buf = vec![0u8; CHUNK as usize];
    loop {
        let n = read_full(f, &mut buf)?;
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

fn chunk_at(file: &std::fs::File, idx: usize) -> std::io::Result<Vec<u8>> {
    use std::os::unix::fs::FileExt;
    let at = idx as u64 * CHUNK;
    let left = file.metadata()?.len().saturating_sub(at).min(CHUNK);
    let mut buf = vec![0u8; left as usize];
    file.read_exact_at(&mut buf, at)?;
    Ok(buf)
}

enum Origin {
    Hub(Option<String>),
    Old(usize),
    New(usize),
}

struct Step {
    sha: String,
    size: u64,
    origin: Origin,
}

enum Piece {
    Fetched(Vec<u8>),
    At(PathBuf, usize),
}

fn plan(
    f: &SessionFile,
    mine: &HashMap<String, usize>,
    links: &HashMap<String, String>,
) -> Vec<Step> {
    let mut first: HashMap<&str, usize> = HashMap::new();
    let sizes = f.chunk_sizes().unwrap_or_default();
    let mut steps = Vec::with_capacity(f.chunks.len());
    for (i, (sha, size)) in f.chunks.iter().zip(sizes).enumerate() {
        let origin = if let Some(&old) = mine.get(sha) {
            Origin::Old(old)
        } else if let Some(&new) = first.get(sha.as_str()) {
            Origin::New(new)
        } else {
            first.insert(sha, i);
            Origin::Hub(links.get(sha).cloned())
        };
        steps.push(Step {
            sha: sha.clone(),
            size,
            origin,
        });
    }
    steps
}

struct Partial(PathBuf);

impl Partial {
    fn beside(path: &Path) -> Partial {
        let name = corra_proto::new_id();
        Partial(path.with_file_name(format!(".{name}{PARTIAL}")))
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.0)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("couldn't remove {}: {e}", self.0.display());
        }
    }
}

async fn write_in_order<G, Fut>(
    steps: Vec<Step>,
    old: &Path,
    into: &Path,
    transfers: &Transfers,
    get: G,
    copied: impl Fn(u64),
) -> Result<std::fs::File>
where
    G: Fn(String, Option<String>) -> Fut + Clone + Send + Sync + 'static,
    Fut: std::future::Future<Output = Tried<Vec<u8>, anyhow::Error>> + Send + 'static,
{
    let mut out = None;
    let fetches: Vec<(String, u64, Option<String>)> = steps
        .iter()
        .filter_map(|step| match &step.origin {
            Origin::Hub(link) => Some((step.sha.clone(), step.size, link.clone())),
            Origin::Old(_) | Origin::New(_) => None,
        })
        .collect();
    let jobs = futures_util::stream::iter(fetches).map(move |(sha, size, link)| {
        let get = get.clone();
        (Load::in_memory(size), move || {
            get(sha.clone(), link.clone())
        })
    });
    let mut fetched = std::pin::pin!(transfers.flow(Priority::Waited, jobs, true));
    for step in steps {
        let piece = match step.origin {
            Origin::Hub(_) => Piece::Fetched(
                fetched
                    .next()
                    .await
                    .ok_or_else(|| anyhow!("a chunk to fetch went missing"))??,
            ),
            Origin::Old(i) => Piece::At(old.to_path_buf(), i),
            Origin::New(i) => Piece::At(into.to_path_buf(), i),
        };
        let (file, into, sha) = (old.to_path_buf(), into.to_path_buf(), step.sha);
        out = tokio::task::spawn_blocking(move || -> Result<Option<std::fs::File>> {
            use std::io::Write;
            let bytes = match piece {
                Piece::Fetched(bytes) => bytes,
                Piece::At(path, idx) => read_chunk(&path, idx)?,
            };
            if sha256_hex(&bytes) != sha {
                bail!("a chunk of {} changed while it was read", file.display());
            }
            let mut out = match out {
                Some(out) => out,
                None => started(&into)?,
            };
            out.write_all(&bytes)?;
            Ok(Some(out))
        })
        .await??;
        copied(step.size);
    }
    match out {
        Some(out) => Ok(out),
        None => Ok(started(into)?),
    }
}

fn started(into: &Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = into.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::File::create(into)
}

#[derive(Default)]
struct Lacking {
    files: Vec<SessionFile>,
    databases: Vec<Vec<SessionFile>>,
    emptied: Vec<SessionFile>,
}

fn lacking(base: &Path, remote: HashMap<String, SessionFile>) -> std::io::Result<Lacking> {
    let mut out = Lacking::default();
    let mut databases: std::collections::BTreeMap<String, Vec<SessionFile>> =
        std::collections::BTreeMap::new();
    for (rel, f) in remote {
        if is_sqlite_shm(&rel) {
            continue;
        }
        if let Some(db) = sqlite_sidecar_parent(&rel) {
            if !base.join(db).exists() {
                if f.size == 0 {
                    out.emptied.push(f);
                } else {
                    databases.entry(db.to_string()).or_default().insert(0, f);
                }
            }
            continue;
        }
        let path = base.join(&rel);
        if is_database(&rel) {
            if !path.exists() {
                for suffix in ["-shm", "-wal", "-journal"] {
                    remove_stale(&base.join(format!("{rel}{suffix}")))?;
                }
                databases.entry(rel).or_default().push(f);
            }
            continue;
        }
        let here = match std::fs::metadata(&path) {
            Ok(m) => !is_append_only(&rel) || m.len() >= f.size,
            Err(_) => false,
        };
        if !here {
            out.files.push(f);
        }
    }
    out.files.sort_by(|a, b| a.path.cmp(&b.path));
    out.databases = databases.into_values().collect();
    Ok(out)
}

struct Copying<'a> {
    done: std::sync::atomic::AtomicU64,
    whole: u64,
    told: &'a (dyn Fn(u8) + Send + Sync),
}

impl Copying<'_> {
    fn add(&self, n: u64) {
        let done = self.done.fetch_add(n, std::sync::atomic::Ordering::Relaxed) + n;
        (self.told)((done * 100 / self.whole.max(1)).min(100) as u8);
    }
}

async fn remove_dirs(dirs: &[PathBuf]) {
    for dir in dirs {
        if let Err(e) = tokio::fs::remove_dir_all(dir).await
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("couldn't remove the old {}: {e}", dir.display());
        }
    }
}

fn chunks_of(changed: &[Changed]) -> HashMap<&str, (&Source, usize)> {
    let mut at: HashMap<&str, (&Source, usize)> = HashMap::new();
    for c in changed {
        for (i, sha) in c.hashed.chunks.iter().enumerate() {
            at.entry(sha.as_str()).or_insert((&c.source, i));
        }
    }
    at
}

impl Syncer {
    pub fn new(hub: &str, token: &str, transfers: Transfers) -> SyncRef {
        Arc::new(Syncer {
            net: Arc::new(Net {
                http: crate::tls::hub_http_client(Some(std::time::Duration::from_secs(120))),
                bucket: crate::tls::third_party_http_builder()
                    .timeout(std::time::Duration::from_secs(120))
                    .build()
                    .expect("bucket http client"),
                base: hub.trim_end_matches('/').to_string(),
                token: token.to_string(),
            }),
            transfers,
            sent: std::sync::Mutex::new(HashMap::new()),
            locks: std::sync::Mutex::new(HashMap::new()),
        })
    }

    fn lock(&self, thread: ThreadId) -> Arc<Mutex<()>> {
        let mut locks = self.locks.lock().unwrap();
        locks.retain(|_, held| Arc::strong_count(held) > 1);
        locks.entry(thread).or_default().clone()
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

    pub fn remember_only(&self, runs: impl Fn(ThreadId) -> bool) {
        self.sent.lock().unwrap().retain(|(t, _), _| runs(*t));
    }

    async fn remote(
        &self,
        agent: AgentKind,
        thread: ThreadId,
    ) -> Result<HashMap<String, SessionFile>> {
        let net = &self.net;
        let list = || {
            let asked = net
                .http
                .get(format!("{}/runner/files/{thread}", net.base))
                .query(&[("agent", agent.as_str())])
                .bearer_auth(&net.token);
            answer(asked, "the list of its files")
        };
        let files: Vec<SessionFile> = self
            .transfers
            .run(Priority::Waited, Load::in_memory(0), list)
            .await?;
        if let Some(bad) = files.iter().find(|f| f.chunk_sizes().is_none()) {
            bail!(
                "the hub listed {} with chunks that don't fit its size",
                bad.path
            );
        }
        Ok(files.into_iter().map(|f| (f.path.clone(), f)).collect())
    }

    pub async fn upload(
        &self,
        agent: AgentKind,
        thread: ThreadId,
        base: &Path,
        files: Vec<PathBuf>,
    ) -> Result<()> {
        self.upload_after(agent, thread, base, async { Ok(files) })
            .await
    }

    pub async fn upload_after(
        &self,
        agent: AgentKind,
        thread: ThreadId,
        base: &Path,
        files: impl Future<Output = Result<Vec<PathBuf>>>,
    ) -> Result<()> {
        let lock = self.lock(thread);
        let _g = lock.lock().await;
        let files = files.await?;
        let mut items: Vec<(String, PathBuf)> = files
            .into_iter()
            .filter_map(|file| {
                let rel = file.strip_prefix(base).ok()?.to_string_lossy().to_string();
                (!is_sqlite_shm(&rel) && !rel.ends_with(PARTIAL)).then_some((rel, file))
            })
            .collect();
        items.sort_by_key(|(rel, _)| sqlite_sidecar_parent(rel).is_none());
        let present: HashSet<String> = items.iter().map(|(rel, _)| rel.clone()).collect();
        let mut remote: Option<HashMap<String, SessionFile>> = None;
        let mut changed = vec![];
        let mut dbs = vec![];
        for (rel, file) in items {
            if is_database(&rel) {
                dbs.push(rel.clone());
            }
            let sent = match self.get_sent(thread, &rel) {
                Some(s) => Some(s),
                None => {
                    if remote.is_none() {
                        remote = Some(self.remote(agent, thread).await?);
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
            let (source, hashed) = match snapshot(file, keep).await {
                Ok(read) => read,
                Err(e) if gone(&e) => continue,
                Err(e) => return Err(e.context(format!("reading {rel}"))),
            };
            if sent.as_ref() != Some(&hashed) {
                changed.push(Changed {
                    rel,
                    source,
                    hashed,
                    sent,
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
                            remote = Some(self.remote(agent, thread).await?);
                        }
                        remote.as_ref().unwrap().get(&side).map(Hashed::of)
                    }
                };
                if sent.is_some_and(|s| s.size > 0) {
                    changed.push(Changed {
                        rel: side,
                        source: Source::Bytes(Arc::default()),
                        hashed: Hashed::default(),
                        sent: None,
                    });
                }
            }
        }
        if changed.is_empty() {
            return Ok(());
        }
        self.push(agent, thread, &changed).await
    }

    pub async fn offer(
        &self,
        thread: ThreadId,
        base: &Path,
        files: Vec<PathBuf>,
    ) -> Result<Vec<SessionFile>> {
        let mut held = vec![];
        for file in files {
            let rel = file.strip_prefix(base)?.to_string_lossy().to_string();
            if is_sqlite_shm(&rel) {
                continue;
            }
            let (source, hashed) = snapshot(file, vec![]).await?;
            held.push(Changed {
                rel,
                source,
                hashed,
                sent: None,
            });
        }
        self.send_missing(thread, &held, &chunks_of(&held)).await?;
        Ok(held.iter().map(|c| c.hashed.file(&c.rel)).collect())
    }

    async fn send_missing(
        &self,
        thread: ThreadId,
        changed: &[Changed],
        at: &HashMap<&str, (&Source, usize)>,
    ) -> Result<()> {
        let there: HashSet<&String> = changed
            .iter()
            .filter_map(|c| c.sent.as_ref())
            .flat_map(|sent| &sent.chunks)
            .collect();
        let fresh = at.keys().map(|sha| sha.to_string());
        let chunks: Vec<String> = fresh.filter(|sha| !there.contains(sha)).collect();
        if chunks.is_empty() {
            return Ok(());
        }
        let net = &self.net;
        let r = net
            .http
            .post(format!("{}/runner/chunks/{thread}", net.base))
            .bearer_auth(&net.token)
            .json(&Needed { chunks })
            .send()
            .await?;
        if !r.status().is_success() {
            bail!("hub answered {} for the chunks it lacks", r.status());
        }
        let missing: Missing = r.json().await?;
        self.send_chunks(thread, &missing, at).await
    }

    async fn push(&self, agent: AgentKind, thread: ThreadId, changed: &[Changed]) -> Result<()> {
        let at = chunks_of(changed);
        self.send_missing(thread, changed, &at).await?;
        let net = &self.net;
        let files: Vec<SessionFile> = changed.iter().map(|c| c.hashed.file(&c.rel)).collect();
        for attempt in 0..2 {
            let r = net
                .http
                .put(format!("{}/runner/files/{thread}", net.base))
                .query(&[("agent", agent.as_str())])
                .bearer_auth(&net.token)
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
            let send = (
                sha.clone(),
                source.clone(),
                missing.uploads.get(sha).cloned(),
            );
            let net = self.net.clone();
            sends.push((Load::in_memory(CHUNK), move || {
                let (net, (sha, source, link)) = (net.clone(), send.clone());
                async move { net.send_chunk(thread, sha, source, idx, link).await }
            }));
        }
        let sent = self.transfers.flow(
            Priority::Background,
            futures_util::stream::iter(sends),
            false,
        );
        let mut sent = std::pin::pin!(sent);
        while let Some(done) = sent.next().await {
            done?;
        }
        Ok(())
    }

    pub async fn restore(&self, agent: AgentKind, thread: ThreadId, base: &Path) -> Result<usize> {
        self.restore_replacing(agent, thread, base, &[], &|_| {})
            .await
    }

    pub async fn restore_replacing(
        &self,
        agent: AgentKind,
        thread: ThreadId,
        base: &Path,
        stale: &[PathBuf],
        told: &(dyn Fn(u8) + Send + Sync),
    ) -> Result<usize> {
        let locked = self.lock(thread).lock_owned().await;
        let stale = stale.to_vec();
        let _locked = tokio::spawn(async move {
            remove_dirs(&stale).await;
            locked
        })
        .await?;
        let remote = self.remote(agent, thread).await?;
        let lacks = {
            let base = base.to_path_buf();
            tokio::task::spawn_blocking(move || lacking(&base, remote)).await??
        };
        for f in &lacks.emptied {
            self.set_sent(thread, &f.path, Hashed::of(f));
        }
        let all = || lacks.files.iter().chain(lacks.databases.iter().flatten());
        let links = self.links(thread, all()).await?;
        let copying = Copying {
            done: Default::default(),
            whole: all().map(|f| f.size + FILE_COST).sum(),
            told,
        };
        let restored = all().count();
        let alone = lacks.files.iter().map(|f| vec![f.clone()]).collect();
        let mut failed = None;
        for units in [alone, lacks.databases.clone()] {
            let mut going = futures_util::stream::iter(units)
                .map(|unit: Vec<SessionFile>| {
                    let (links, copying) = (&links, &copying);
                    async move {
                        for f in unit {
                            self.fetch(thread, &f, base, links, copying)
                                .await
                                .with_context(|| format!("copying {}", f.path))?;
                            self.set_sent(thread, &f.path, Hashed::of(&f));
                        }
                        anyhow::Ok(())
                    }
                })
                .buffer_unordered(self.transfers.most());
            while let Some(done) = going.next().await {
                if let Err(e) = done {
                    failed.get_or_insert(e);
                }
            }
        }
        match failed {
            Some(e) => Err(e),
            None => Ok(restored),
        }
    }

    async fn fetch(
        &self,
        thread: ThreadId,
        f: &SessionFile,
        base: &Path,
        links: &HashMap<String, String>,
        copying: &Copying<'_>,
    ) -> Result<()> {
        let path = base.join(&f.path);
        let local = {
            let p = path.clone();
            tokio::task::spawn_blocking(move || hash_file(&p, &[]).unwrap_or_default()).await?
        };
        let mine: HashMap<String, usize> = local
            .chunks
            .into_iter()
            .enumerate()
            .map(|(i, sha)| (sha, i))
            .collect();
        let net = self.net.clone();
        let get = move |sha: String, link: Option<String>| {
            let net = net.clone();
            async move { net.get_chunk(thread, sha, link).await }
        };
        let steps = plan(f, &mine, links);
        let partial = Partial::beside(&path);
        let out = write_in_order(steps, &path, &partial.0, &self.transfers, get, |n| {
            copying.add(n)
        })
        .await?;
        let (from, size) = (partial.0.clone(), f.size);
        tokio::task::spawn_blocking(move || -> Result<()> {
            out.sync_all()?;
            if out.metadata()?.len() != size {
                bail!("it came back the wrong size");
            }
            std::fs::rename(&from, &path)?;
            Ok(())
        })
        .await??;
        copying.add(FILE_COST);
        Ok(())
    }

    async fn links(
        &self,
        thread: ThreadId,
        files: impl Iterator<Item = &SessionFile>,
    ) -> Result<HashMap<String, String>> {
        let wanted: HashSet<&String> = files.flat_map(|f| &f.chunks).collect();
        let wanted: Vec<String> = wanted.into_iter().cloned().collect();
        let batches: Vec<Vec<String>> = wanted.chunks(LINKS_AT_ONCE).map(Vec::from).collect();
        futures_util::stream::iter(batches)
            .map(|some| async move {
                let load = Load::in_memory(0);
                self.transfers
                    .run(Priority::Waited, load, || self.net.links(thread, &some))
                    .await
            })
            .buffer_unordered(self.transfers.most())
            .try_fold(HashMap::new(), |mut all, some| async move {
                all.extend(some.links);
                Ok(all)
            })
            .await
    }
}

impl Net {
    async fn send_chunk(
        &self,
        thread: ThreadId,
        sha: String,
        source: Source,
        idx: usize,
        link: Option<Upload>,
    ) -> Tried<(), anyhow::Error> {
        let bytes = match source.chunk(idx).await {
            Ok(bytes) if sha256_hex(&bytes) == sha => bytes,
            Ok(_) => return Tried::Refused(anyhow!("a file changed while it was being sent")),
            Err(e) => return Tried::Refused(e),
        };
        let sent = match link {
            Some(up) => {
                let mut req = self.bucket.put(&up.url).body(bytes);
                for (k, v) in &up.headers {
                    req = req.header(k, v);
                }
                req.send().await
            }
            None => {
                self.http
                    .put(format!("{}/runner/chunk/{thread}/{sha}", self.base))
                    .bearer_auth(&self.token)
                    .body(bytes)
                    .send()
                    .await
            }
        };
        let r = match sent {
            Ok(r) => r,
            Err(e) => return unsent(e),
        };
        let status = r.status();
        if status.is_success() || status == reqwest::StatusCode::PRECONDITION_FAILED {
            return Tried::Done(());
        }
        if status == reqwest::StatusCode::CONFLICT {
            return Tried::Failed(anyhow!(
                "chunk {sha} was being written by another upload at the same time"
            ));
        }
        if timed_out(r).await {
            return Tried::Throttled(anyhow!(
                "the bucket stopped waiting for chunk {sha}'s bytes"
            ));
        }
        Tried::answered(
            status.as_u16(),
            anyhow!("uploading chunk {sha} got {status}"),
        )
    }

    async fn links(&self, thread: ThreadId, chunks: &[String]) -> Tried<Links, anyhow::Error> {
        let asked = self
            .http
            .post(format!("{}/runner/chunks/{thread}/links", self.base))
            .bearer_auth(&self.token)
            .json(&Needed {
                chunks: chunks.to_vec(),
            });
        answer(asked, "links to its chunks").await
    }

    async fn get_chunk(
        &self,
        thread: ThreadId,
        sha: String,
        link: Option<String>,
    ) -> Tried<Vec<u8>, anyhow::Error> {
        let sent = match link {
            Some(url) => match self.bucket.get(url).send().await {
                Ok(r) if r.status() == reqwest::StatusCode::FORBIDDEN => {
                    let fresh = match self.links(thread, std::slice::from_ref(&sha)).await {
                        Tried::Done(mut fresh) => fresh.links.remove(&sha),
                        Tried::Throttled(e) => return Tried::Throttled(e),
                        Tried::Failed(e) => return Tried::Failed(e),
                        Tried::Refused(e) => return Tried::Refused(e),
                    };
                    match fresh {
                        Some(url) => self.bucket.get(url).send().await,
                        None => Ok(r),
                    }
                }
                sent => sent,
            },
            None => {
                self.http
                    .get(format!("{}/runner/chunk/{thread}/{sha}", self.base))
                    .bearer_auth(&self.token)
                    .send()
                    .await
            }
        };
        let r = match sent {
            Ok(r) => r,
            Err(e) => return unsent(e),
        };
        let status = r.status();
        if !status.is_success() {
            return Tried::answered(
                status.as_u16(),
                anyhow!("fetching chunk {sha} got {status}"),
            );
        }
        let bytes = match r.bytes().await {
            Ok(bytes) => bytes.to_vec(),
            Err(e) => return unsent(e),
        };
        if sha256_hex(&bytes) != sha {
            return Tried::Failed(anyhow!("chunk {sha} came back damaged"));
        }
        Tried::Done(bytes)
    }
}

async fn answer<T: serde::de::DeserializeOwned>(
    asked: reqwest::RequestBuilder,
    what: &str,
) -> Tried<T, anyhow::Error> {
    let r = match asked.send().await {
        Ok(r) => r,
        Err(e) => return unsent(e),
    };
    let status = r.status();
    if !status.is_success() {
        return Tried::answered(status.as_u16(), anyhow!("hub answered {status} for {what}"));
    }
    match r.json().await {
        Ok(out) => Tried::Done(out),
        Err(e) => unsent(e),
    }
}

async fn snapshot(file: PathBuf, keep: Vec<String>) -> Result<(Source, Hashed)> {
    tokio::task::spawn_blocking(move || {
        if is_append_only(&file.to_string_lossy()) {
            let grown = std::fs::metadata(&file)?.len() >= keep.len() as u64 * CHUNK;
            let hashed = hash_file(&file, if grown { &keep } else { &[] })?;
            return Ok((Source::File(file, hashed.size), hashed));
        }
        if std::fs::metadata(&file)?.len() > CHUNK {
            match copied(&file) {
                Ok((copy, hashed)) => return Ok((Source::Copy(Arc::new(copy)), hashed)),
                Err(e) => tracing::warn!("couldn't copy {} to send it: {e}", file.display()),
            }
        }
        let data = std::fs::read(&file)?;
        let hashed = hash_bytes(&data);
        Ok((Source::Bytes(Arc::new(data)), hashed))
    })
    .await?
}

fn copied(file: &Path) -> std::io::Result<(std::fs::File, Hashed)> {
    let mut from = std::fs::File::open(file)?;
    let nameless = Partial::beside(file);
    let mut copy = std::fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&nameless.0)?;
    drop(nameless);
    std::io::copy(&mut from, &mut copy)?;
    let hashed = hash_open(&mut copy, &[])?;
    Ok((copy, hashed))
}

fn gone(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

fn remove_stale(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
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
pub(crate) mod tests {
    use super::*;

    pub(crate) const TIMED_OUT: &str =
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>RequestTimeout</Code></Error>";

    pub(crate) async fn bucket_answering(answers: Vec<(u16, &'static str)>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/blob", listener.local_addr().unwrap());
        tokio::spawn(async move {
            for (status, body) in answers {
                let (mut conn, _) = listener.accept().await.unwrap();
                let mut asked = Vec::new();
                let mut buf = [0u8; 65536];
                let body_at = loop {
                    let n = conn.read(&mut buf).await.unwrap();
                    asked.extend_from_slice(&buf[..n]);
                    if let Some(at) = asked.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let head = String::from_utf8_lossy(&asked[..body_at]).to_ascii_lowercase();
                let length: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .map_or(0, |v| v.trim().parse().unwrap());
                while asked.len() < body_at + length {
                    let n = conn.read(&mut buf).await.unwrap();
                    asked.extend_from_slice(&buf[..n]);
                }
                conn.write_all(
                    format!(
                        "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            }
        });
        url
    }

    #[tokio::test]
    async fn a_chunk_another_upload_is_writing_at_once_or_too_slowly_is_tried_again() {
        let url = bucket_answering(vec![
            (409, ""),
            (400, TIMED_OUT),
            (400, "<Error><Code>InvalidArgument</Code></Error>"),
            (412, ""),
        ])
        .await;
        let net = Net {
            http: crate::tls::hub_http_client(None),
            bucket: crate::tls::third_party_http_builder().build().unwrap(),
            base: "http://127.0.0.1:9".into(),
            token: String::new(),
        };
        let data = Arc::new(noise(1000, 3));
        let sha = sha256_hex(&data);
        let link = Upload {
            url,
            headers: vec![("if-none-match".into(), "*".into())],
        };
        let thread = corra_proto::new_id();
        let send = || {
            net.send_chunk(
                thread,
                sha.clone(),
                Source::Bytes(data.clone()),
                0,
                Some(link.clone()),
            )
        };
        assert!(matches!(send().await, Tried::Failed(_)));
        assert!(matches!(send().await, Tried::Throttled(_)));
        assert!(matches!(send().await, Tried::Refused(_)));
        assert!(matches!(send().await, Tried::Done(())));
    }

    #[tokio::test]
    async fn a_link_that_ran_out_is_asked_for_again() {
        let sha = sha256_hex(b"the chunk");
        let fresh = bucket_answering(vec![(200, "the chunk")]).await;
        let links = serde_json::json!({ "links": { sha.clone(): fresh } }).to_string();
        let old = bucket_answering(vec![(403, "expired"), (200, links.leak())]).await;
        let net = Net {
            http: crate::tls::hub_http_client(None),
            bucket: crate::tls::third_party_http_builder().build().unwrap(),
            base: old.trim_end_matches("/blob").into(),
            token: String::new(),
        };
        let got = net.get_chunk(corra_proto::new_id(), sha, Some(old)).await;
        assert!(matches!(got, Tried::Done(bytes) if bytes == b"the chunk"));
    }

    #[tokio::test]
    async fn a_session_file_that_grows_while_it_is_sent_sends_what_was_hashed() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("session.jsonl");
        std::fs::write(&file, noise(CHUNK as usize + 1000, 5)).unwrap();
        let (source, hashed) = snapshot(file.clone(), vec![]).await.unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(&noise(500, 6))
            .unwrap();
        let net = Net {
            http: crate::tls::hub_http_client(None),
            bucket: crate::tls::third_party_http_builder().build().unwrap(),
            base: "http://127.0.0.1:9".into(),
            token: String::new(),
        };
        let link = Upload {
            url: bucket_answering(vec![(200, "")]).await,
            headers: vec![],
        };
        let last = hashed.chunks.len() - 1;
        let sent = net
            .send_chunk(
                corra_proto::new_id(),
                hashed.chunks[last].clone(),
                source,
                last,
                Some(link),
            )
            .await;
        assert!(matches!(sent, Tried::Done(())));
    }

    #[tokio::test]
    async fn a_database_that_changes_while_it_is_sent_sends_what_was_hashed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("conv.db");
        let before = noise(2 * CHUNK as usize + 1000, 5);
        std::fs::write(&file, &before).unwrap();
        let (source, hashed) = snapshot(file.clone(), vec![]).await.unwrap();
        assert!(matches!(source, Source::Copy(_)), "it was held in memory");
        std::fs::write(&file, noise(500, 6)).unwrap();
        let mut sent = vec![];
        for (i, sha) in hashed.chunks.iter().enumerate() {
            let chunk = source.chunk(i).await.unwrap();
            assert_eq!(&sha256_hex(&chunk), sha);
            sent.extend(chunk);
        }
        assert!(sent == before);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn an_old_wal_never_lands_beside_a_database_that_is_already_here() {
        let dir = tempfile::tempdir().unwrap();
        let held = || -> HashMap<String, SessionFile> {
            ["s/session.sqlite", "s/session.sqlite-wal", "s/meta.json"]
                .map(|path| {
                    let f = SessionFile {
                        path: path.into(),
                        size: 10,
                        chunks: vec!["c".into()],
                    };
                    (path.to_string(), f)
                })
                .into()
        };
        let wanted = |l: Lacking| -> Vec<String> {
            let all = l.files.into_iter().chain(l.databases.into_iter().flatten());
            all.map(|f| f.path).collect()
        };
        assert_eq!(
            wanted(lacking(dir.path(), held()).unwrap()),
            ["s/meta.json", "s/session.sqlite-wal", "s/session.sqlite"]
        );
        std::fs::create_dir(dir.path().join("s")).unwrap();
        std::fs::write(dir.path().join("s/session.sqlite"), b"newer").unwrap();
        assert_eq!(
            wanted(lacking(dir.path(), held()).unwrap()),
            ["s/meta.json"]
        );
    }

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
        let data = Arc::new(data);
        let gets = Arc::new(std::sync::Mutex::new(vec![]));
        let get = {
            let (data, gets, into, first) =
                (data.clone(), gets.clone(), into.clone(), first.clone());
            move |sha: String, _: Option<String>| {
                let written = std::fs::metadata(&into).unwrap().len() / CHUNK;
                let at = first[&sha];
                gets.lock().unwrap().push((sha, at, written as usize));
                let bytes = data[at * chunk..((at + 1) * chunk).min(data.len())].to_vec();
                async move { Tried::<_, anyhow::Error>::Done(bytes) }
            }
        };
        let whole = SessionFile {
            path: "conv.db".into(),
            size: data.len() as u64,
            chunks: chunks.clone(),
        };
        let steps = plan(&whole, &mine, &HashMap::new());
        let from_hub: Vec<usize> = (0..steps.len())
            .filter(|&i| matches!(steps[i].origin, Origin::Hub(_)))
            .collect();
        let ahead = 4;
        let transfers = Transfers::new(ahead, ahead as u64 * CHUNK, corra_host::Strain::default());
        drop(
            write_in_order(steps, &old, &into, &transfers, get, |_| {})
                .await
                .unwrap(),
        );

        assert_eq!(std::fs::read(&into).unwrap(), *data);
        let gets = gets.lock().unwrap().clone();
        let fetched: HashSet<&String> = gets.iter().map(|(sha, _, _)| sha).collect();
        assert_eq!(
            (gets.len(), fetched.len()),
            (21, 21),
            "the 20 distinct middle chunks and the short last one, each once"
        );
        for (n, (_, at, written)) in gets.iter().enumerate() {
            let fetched_and_written = from_hub.iter().filter(|&&i| i < *written).count();
            assert!(
                n - fetched_and_written < ahead,
                "chunk {at} was fetched with only {written} written"
            );
        }
    }
}
