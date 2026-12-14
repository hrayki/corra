use anyhow::{Result, anyhow};
use corra_proto::ThreadId;
use corra_proto::reply::DirListing;
use corra_proto::runner::RunnerRequest;

use super::Hub;

pub fn resolve(cwd: &str, path: &str) -> String {
    if path.starts_with('/') || path.starts_with('~') {
        path.to_string()
    } else if path.is_empty() || path == "." {
        cwd.to_string()
    } else {
        format!("{}/{}", cwd.trim_end_matches('/'), path)
    }
}

impl Hub {
    pub async fn list_dir(&self, thread: ThreadId, path: &str) -> Result<DirListing> {
        let (t, m) = self.machine_for_thread(thread).await?;
        let listing = self
            .runner_request(
                m,
                RunnerRequest::ListDir {
                    path: resolve(&t.cwd, path),
                },
            )
            .await?;
        Ok(serde_json::from_value(listing)?)
    }

    pub async fn prepare_download(&self, thread: ThreadId, path: &str) -> Result<String> {
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        Ok(self.downloads().prepare(thread, resolve(&t.cwd, path)))
    }
}
