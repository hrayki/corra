use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, params};

use crate::storage::{BlobUpload, Storage};

pub const GRACE_MS: i64 = 7 * 24 * 3600 * 1000;
const LINK_TTL: Duration = Duration::from_secs(900);

#[derive(Clone)]
pub struct Store {
    place: Arc<Place>,
    http: reqwest::Client,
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

fn checksum_of(sha256: &str) -> Result<String> {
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
        }
    }

    pub async fn write(&self, sha256: &str, bytes: Vec<u8>) -> Result<()> {
        match self.place.as_ref() {
            Place::Folder(root) => {
                let path = object_path(root, sha256)?;
                tokio::task::spawn_blocking(move || write_file(&path, &bytes)).await?
            }
            Place::Bucket(st) => {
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
            Place::Bucket(st) => Ok(st.blob_size(&self.http, sha256).await? == Some(size)),
        }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self.place.as_ref(), Place::Bucket(_))
    }

    pub async fn uploaded_size(&self, sha256: &str) -> Result<Option<u64>> {
        match self.place.as_ref() {
            Place::Folder(_) => Ok(None),
            Place::Bucket(st) => st.blob_size(&self.http, sha256).await,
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
    format!(
        "NOT EXISTS (SELECT 1 FROM event_blobs WHERE blob = {sha}) AND NOT EXISTS (SELECT 1 FROM session_chunks WHERE blob = {sha})"
    )
}

pub fn deleting(c: &Connection, sha256: &str) -> rusqlite::Result<Option<bool>> {
    c.query_row(
        "SELECT deleting <> 0 FROM blobs WHERE sha256 = ?1",
        [sha256],
        |r| r.get(0),
    )
    .optional()
}

pub fn keep(c: &Connection, sha256: &str) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE blobs SET orphaned_at = NULL WHERE sha256 = ?1 AND orphaned_at IS NOT NULL",
        [sha256],
    )?;
    Ok(())
}

pub fn record(c: &Connection, sha256: &str, size: u64, now: i64) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO blobs (sha256, size, created_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (sha256) DO UPDATE SET orphaned_at = NULL",
        params![sha256, size as i64, now],
    )?;
    Ok(())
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
