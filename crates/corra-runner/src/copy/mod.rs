mod schema;
pub mod store;
pub mod sync;

use std::borrow::Borrow;
use std::path::{Path, PathBuf};

use anyhow::Result;
use corra_core::threads::{Applied, ThreadChange};
use corra_proto::ThreadId;

pub use store::{Copy, Pending, Pulled};
pub use sync::Sync;

pub fn db_path(local_db: &Path) -> PathBuf {
    local_db
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join("copy.db")
}

pub fn change(copy: &Copy, thread: ThreadId, change: impl Borrow<ThreadChange>) -> Result<Applied> {
    copy.change(thread, change)
}

pub fn delete(copy: &Copy, thread: ThreadId) -> Result<()> {
    copy.delete(thread)
}
