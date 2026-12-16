use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

#[derive(Clone)]
pub struct Shelf {
    dir: PathBuf,
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Shelf {
    pub fn here() -> Shelf {
        Shelf::at(crate::paths::shelf_dir())
    }

    pub fn at(dir: PathBuf) -> Shelf {
        Shelf { dir }
    }

    pub fn path(&self, sha256: &str) -> Option<PathBuf> {
        is_sha256(sha256).then(|| self.dir.join(&sha256[..2]).join(sha256))
    }

    pub fn has(&self, sha256: &str) -> bool {
        self.path(sha256).is_some_and(|p| p.is_file())
    }

    pub fn put(&self, bytes: &[u8]) -> Result<String> {
        let sha = hex(&Sha256::digest(bytes));
        let path = self.path(&sha).context("a sha256 names every blob")?;
        if !path.is_file() {
            write_new(&path, |f| f.write_all(bytes))?;
        }
        Ok(sha)
    }

    pub fn put_file(&self, src: &Path) -> Result<(String, u64)> {
        let mut hash = Sha256::new();
        let mut size = 0u64;
        let mut f = std::fs::File::open(src)?;
        let mut buf = vec![0u8; 1 << 16];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            size += n as u64;
        }
        let sha = hex(&hash.finalize());
        let path = self.path(&sha).context("a sha256 names every blob")?;
        if !path.is_file() {
            write_new(&path, |out| {
                std::io::copy(&mut std::fs::File::open(src)?, out).map(|_| ())
            })?;
            if self.read(&sha).is_err() {
                bail!("{} changed while it was being read", src.display());
            }
        }
        Ok((sha, size))
    }

    pub fn read(&self, sha256: &str) -> Result<Vec<u8>> {
        let path = self
            .path(sha256)
            .with_context(|| format!("{sha256} isn't a sha256"))?;
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        if hex(&Sha256::digest(&bytes)) != sha256 {
            bail!("{} doesn't match its name", path.display());
        }
        Ok(bytes)
    }

    pub fn sweep(&self, older_than: std::time::Duration, keep: &std::collections::HashSet<String>) {
        let Ok(dirs) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let now = std::time::SystemTime::now();
        for dir in dirs.flatten() {
            let Ok(files) = std::fs::read_dir(dir.path()) else {
                continue;
            };
            for f in files.flatten() {
                if f.file_name().to_str().is_some_and(|n| keep.contains(n)) {
                    continue;
                }
                let old = f
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| now.duration_since(t).ok())
                    .is_some_and(|age| age > older_than);
                if old && let Err(e) = std::fs::remove_file(f.path()) {
                    tracing::debug!("couldn't remove {}: {e}", f.path().display());
                }
            }
        }
    }
}

fn write_new(
    path: &Path,
    fill: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> Result<()> {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().context("a blob path has a folder")?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}",
        std::process::id(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    let mut f = std::fs::File::create(&tmp)?;
    let written = fill(&mut f).and_then(|()| f.sync_all());
    drop(f);
    if let Err(e) = written {
        if let Err(rm) = std::fs::remove_file(&tmp) {
            tracing::debug!("couldn't remove {}: {rm}", tmp.display());
        }
        return Err(e.into());
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}
