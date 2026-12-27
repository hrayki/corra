use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
const PART: i64 = 8 << 20;

#[cfg(target_os = "linux")]
fn read_ahead(path: &Path) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let file = std::fs::File::open(path)?;
    let size = i64::try_from(file.metadata()?.len()).unwrap_or(i64::MAX);
    let mut at = 0;
    while at < size {
        let e =
            unsafe { libc::posix_fadvise(file.as_raw_fd(), at, PART, libc::POSIX_FADV_WILLNEED) };
        if e != 0 {
            return Err(std::io::Error::from_raw_os_error(e));
        }
        at += PART;
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn read_ahead(_: &Path) -> std::io::Result<()> {
    Ok(())
}

pub fn files(list: impl FnOnce() -> Vec<PathBuf> + Send + 'static) {
    tokio::task::spawn_blocking(move || {
        let mut seen = HashSet::new();
        for path in list() {
            if seen.insert(path.clone())
                && let Err(e) = read_ahead(&path)
            {
                tracing::debug!("couldn't read {} ahead: {e}", path.display());
            }
        }
    });
}
