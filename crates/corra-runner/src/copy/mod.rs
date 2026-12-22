pub(crate) mod hubs;
mod schema;
pub mod store;
pub mod sync;

use std::borrow::Borrow;

use anyhow::Result;
use corra_core::threads::{Applied, ThreadChange};
use corra_proto::ThreadId;

pub use crate::local::state::OwnThread;
pub use store::{Copy, Pending, Pulled};
pub use sync::Sync;

pub fn change(copy: &Copy, thread: ThreadId, change: impl Borrow<ThreadChange>) -> Result<Applied> {
    copy.change(thread, change)
}

pub fn delete(copy: &Copy, thread: ThreadId) -> Result<()> {
    copy.delete(thread)
}
