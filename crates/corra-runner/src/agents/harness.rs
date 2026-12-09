use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use corra_proto::{AgentKind, AgentUsage};
use futures_util::future::BoxFuture;

use super::SessionCtx;

pub trait Harness: Sync {
    fn kind(&self) -> AgentKind;

    fn installed(&self) -> Option<PathBuf>;

    fn session_base(&self, cwd: &Path) -> PathBuf;

    fn session_files(&self, cwd: &Path, session: &str) -> Vec<PathBuf>;

    fn run(&'static self, ctx: SessionCtx) -> BoxFuture<'static, ()>;

    fn usage(&'static self) -> BoxFuture<'static, Result<AgentUsage>> {
        let name = self.kind().name();
        Box::pin(async move { bail!("{name} doesn't report its usage to corra") })
    }
}
