use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, params};

use axum::body::Bytes;

use crate::storage::{BlobUpload, Storage};
pub use crate::storage::{Listed, Wrote};

pub const GRACE_MS: i64 = 7 * 24 * 3600 * 1000;
const LINK_TTL: Duration = Duration::from_secs(900);

#[derive(Clone)]
pub struct Store {
    place: Arc<Place>,
    http: reqwest::Client,
    checked: Arc<tokio::sync::OnceCell<()>>,
}

enum Place {
    Folder(PathBuf),
    Bucket(Arc<Storage>),
}

pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn checksum_of(sha256: &str) -> Result<String> {
    use base64::Engine;
    if !is_sha256(sha256) {
        bail!("{sha256} isn't a sha256");
    }
    let mut digest = [0u8; 32];
    for (i, b) in digest.iter_mut().enumerate() {
        *b = u8::from_str_radix(&sha256[2 * i..2 * i + 2], 16)?;
    }
    Ok(base64::engine::general_purpose::STANDARD.encode(digest))
}

impl Store {
    pub fn new(data: &Path, storage: Option<Arc<Storage>>) -> Self {
        let place = match storage {
            Some(st) => Place::Bucket(st),
            None => Place::Folder(data.join("blobs")),
        };
        Store {
            place: Arc::new(place),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(120))
                .build()
                .expect("http client"),
            checked: Arc::default(),
        }
    }

    pub async fn ready(&self) -> Result<()> {
        let Place::Bucket(st) = self.place.as_ref() else {
            return Ok(());
        };
        self.checked
            .get_or_try_init(|| async {
                let wrong = checksum_of(&sha256_hex(b"not what is sent"))?;
                if st.checks_sha256(&self.http, wrong).await? {
                    return Ok(());
                }
                bail!(
                    "the storage bucket accepts objects that don't match the sha256 they're sent with, so Corra keeps no blobs in it"
                )
            })
            .await
            .map(|_| ())
    }

    pub async fn write(&self, sha256: &str, bytes: Bytes) -> Result<Wrote> {
        match self.place.as_ref() {
            Place::Folder(root) => {
                let path = object_path(root, sha256)?;
                tokio::task::spawn_blocking(move || write_file(&path, &bytes)).await??;
                Ok(Wrote::Created)
            }
            Place::Bucket(st) => {
                self.ready().await?;
                st.put_blob(&self.http, sha256, checksum_of(sha256)?, bytes)
                    .await
            }
        }
    }

    pub async fn read(&self, sha256: &str) -> Result<Vec<u8>> {
        let bytes = match self.place.as_ref() {
            Place::Folder(root) => {
                let path = object_path(root, sha256)?;
                tokio::task::spawn_blocking(move || std::fs::read(&path))
                    .await?
                    .with_context(|| format!("reading blob {sha256}"))?
            }
            Place::Bucket(st) => st
                .get_blob(&self.http, sha256)
                .await?
                .ok_or_else(|| anyhow!("blob {sha256} is missing from the bucket"))?,
        };
        if sha256_hex(&bytes) != sha256 {
            bail!("blob {sha256} doesn't match its hash");
        }
        Ok(bytes)
    }

    pub async fn remove(&self, sha256: &str) -> Result<()> {
        match self.place.as_ref() {
            Place::Folder(root) => {
                let path = object_path(root, sha256)?;
                tokio::task::spawn_blocking(move || match std::fs::remove_file(&path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                })
                .await??;
                Ok(())
            }
            Place::Bucket(st) => st.delete_blob(&self.http, sha256).await,
        }
    }

    pub async fn verify(&self, sha256: &str, size: u64) -> Result<bool> {
        match self.place.as_ref() {
            Place::Folder(_) => Ok(match self.read(sha256).await {
                Ok(bytes) => bytes.len() as u64 == size,
                Err(_) => false,
            }),
            Place::Bucket(st) => {
                self.ready().await?;
                let want = checksum_of(sha256)?;
                Ok(match st.blob_head(&self.http, sha256).await? {
                    Some((n, sum)) => n == size && sum.is_some_and(|s| s == want),
                    None => false,
                })
            }
        }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self.place.as_ref(), Place::Bucket(_))
    }

    pub async fn list(&self, after: Option<String>) -> Result<(Vec<Listed>, Option<String>)> {
        match self.place.as_ref() {
            Place::Folder(root) => {
                let root = root.clone();
                tokio::task::spawn_blocking(move || list_folder(&root, after)).await?
            }
            Place::Bucket(st) => {
                let (mut listed, next) = st.list_blobs(&self.http, after).await?;
                listed.retain(|l| is_sha256(&l.sha256));
                Ok((listed, next))
            }
        }
    }

    pub fn upload_link(&self, sha256: &str) -> Result<Option<BlobUpload>> {
        match self.place.as_ref() {
            Place::Folder(_) => Ok(None),
            Place::Bucket(st) => Ok(Some(st.blob_upload(sha256, checksum_of(sha256)?, LINK_TTL))),
        }
    }

    pub fn download_link(&self, sha256: &str) -> Option<String> {
        match self.place.as_ref() {
            Place::Folder(_) => None,
            Place::Bucket(st) => Some(st.blob_download(sha256, LINK_TTL)),
        }
    }
}

fn object_path(root: &Path, sha256: &str) -> Result<PathBuf> {
    if !is_sha256(sha256) {
        bail!("{sha256} isn't a sha256");
    }
    Ok(root.join(&sha256[..2]).join(sha256))
}

fn list_folder(root: &Path, after: Option<String>) -> Result<(Vec<Listed>, Option<String>)> {
    let mut dirs: Vec<String> = match std::fs::read_dir(root) {
        Ok(rd) => rd
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.len() == 2 && is_sha256(&format!("{n:0<64}")))
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(e.into()),
    };
    dirs.sort();
    let Some(dir) = dirs
        .into_iter()
        .find(|d| after.as_ref().is_none_or(|a| d > a))
    else {
        return Ok((vec![], None));
    };
    let mut listed = vec![];
    for e in std::fs::read_dir(root.join(&dir))?.flatten() {
        let Ok(sha256) = e.file_name().into_string() else {
            continue;
        };
        if !is_sha256(&sha256) {
            continue;
        }
        let modified = e.metadata()?.modified()?;
        let modified_ms = modified
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        listed.push(Listed {
            sha256,
            modified_ms,
        });
    }
    Ok((listed, Some(dir)))
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let dir = path
        .parent()
        .ok_or_else(|| anyhow!("a blob path has no folder"))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}.{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("blob"),
        std::process::id(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)?;
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

fn unreferenced(sha: &str) -> String {
    let waiting = |table: &str| {
        format!(
            "NOT EXISTS (SELECT 1 FROM {table}, json_each({table}.input) p WHERE json_extract(p.value, '$.hub_copy') = {sha})"
        )
    };
    format!(
        "NOT EXISTS (SELECT 1 FROM event_blobs WHERE blob = {sha}) AND NOT EXISTS (SELECT 1 FROM session_chunks WHERE blob = {sha}) AND {} AND {}",
        waiting("queue"),
        waiting("deliveries")
    )
}

pub fn hold(c: &Connection, shas: &[String]) -> rusqlite::Result<Vec<Option<bool>>> {
    let mut q = c.prepare_cached(
        "UPDATE blobs SET orphaned_at = NULL WHERE sha256 = ?1 AND deleting = 0 RETURNING 1",
    )?;
    let mut found = c.prepare_cached("SELECT 1 FROM blobs WHERE sha256 = ?1")?;
    shas.iter()
        .map(|sha| {
            if q.query_row([sha], |_| Ok(())).optional()?.is_some() {
                return Ok(Some(true));
            }
            Ok(found.exists([sha])?.then_some(false))
        })
        .collect()
}

pub fn record(c: &Connection, sha256: &str, size: u64, now: i64) -> rusqlite::Result<bool> {
    c.execute(
        "INSERT INTO blobs (sha256, size, created_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (sha256) DO UPDATE SET orphaned_at = NULL",
        params![sha256, size as i64, now],
    )?;
    c.query_row(
        "SELECT deleting = 0 FROM blobs WHERE sha256 = ?1",
        [sha256],
        |r| r.get(0),
    )
}

pub fn drop_unused(c: &Connection, sha256: &str) -> rusqlite::Result<()> {
    let unused = unreferenced("?1");
    c.execute(
        &format!("DELETE FROM blobs WHERE sha256 = ?1 AND deleting = 0 AND {unused}"),
        [sha256],
    )?;
    Ok(())
}

pub fn rowless(c: &Connection, shas: &[String]) -> rusqlite::Result<Vec<String>> {
    let mut q = c.prepare_cached("SELECT EXISTS (SELECT 1 FROM blobs WHERE sha256 = ?1)")?;
    let mut out = vec![];
    for sha in shas {
        if !q.query_row([sha], |r| r.get::<_, bool>(0))? {
            out.push(sha.clone());
        }
    }
    Ok(out)
}

pub fn claim_rowless(c: &Connection, sha256: &str, now: i64) -> rusqlite::Result<bool> {
    c.execute(
        "INSERT INTO blobs (sha256, size, created_at, orphaned_at, deleting) VALUES (?1, 0, ?2, ?2, 1)
         ON CONFLICT (sha256) DO NOTHING",
        params![sha256, now],
    )
    .map(|n| n == 1)
}

pub fn sizes(c: &Connection, shas: &[String]) -> rusqlite::Result<Vec<Option<u64>>> {
    let mut q = c.prepare_cached("SELECT size FROM blobs WHERE sha256 = ?1 AND deleting = 0")?;
    shas.iter()
        .map(|sha| {
            q.query_row([sha], |r| r.get::<_, i64>(0))
                .optional()
                .map(|n| n.map(|n| n as u64))
        })
        .collect()
}

pub fn mark_orphans(c: &Connection, now: i64) -> rusqlite::Result<usize> {
    let unused = unreferenced("sha256");
    c.execute(
        &format!(
            "UPDATE blobs SET orphaned_at = ?1 WHERE orphaned_at IS NULL AND deleting = 0 AND {unused}"
        ),
        [now],
    )
}

pub fn doomed(c: &Connection, cutoff: i64, limit: usize) -> rusqlite::Result<Vec<String>> {
    c.prepare("SELECT sha256 FROM blobs WHERE orphaned_at < ?1 OR deleting = 1 LIMIT ?2")?
        .query_map(params![cutoff, limit as i64], |r| r.get(0))?
        .collect()
}

pub fn start_deleting(c: &Connection, sha256: &str, cutoff: i64) -> rusqlite::Result<bool> {
    let unused = unreferenced("?1");
    c.execute(
        &format!(
            "UPDATE blobs SET deleting = 1 WHERE sha256 = ?1 AND (deleting = 1 OR (orphaned_at < ?2 AND {unused}))"
        ),
        params![sha256, cutoff],
    )
    .map(|n| n > 0)
}

pub fn forget(c: &Connection, sha256: &str) -> rusqlite::Result<()> {
    c.execute(
        "DELETE FROM blobs WHERE sha256 = ?1 AND deleting = 1",
        [sha256],
    )?;
    Ok(())
}

pub fn used_by_events(c: &Connection, sha256: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM event_blobs WHERE blob = ?1)",
        [sha256],
        |r| r.get(0),
    )
}
