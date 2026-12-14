use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use corra_proto::ThreadId;
use corra_proto::files::{Missing, Needed, Upload};
use futures_util::{StreamExt, TryStreamExt};

use super::Shelf;

const PARALLEL: usize = 4;

pub struct Sent {
    pub here: Vec<String>,
    pub lost: Vec<String>,
    pub refused: Vec<String>,
}

fn refused(status: reqwest::StatusCode) -> bool {
    status.is_client_error()
        && !matches!(
            status,
            reqwest::StatusCode::REQUEST_TIMEOUT | reqwest::StatusCode::TOO_MANY_REQUESTS
        )
}

#[derive(Clone)]
pub struct Sender {
    inner: Arc<Inner>,
}

struct Inner {
    hub: reqwest::Client,
    bucket: reqwest::Client,
    base: String,
    token: String,
    shelf: Shelf,
}

impl Sender {
    pub fn new(hub: &str, token: &str, shelf: Shelf) -> Sender {
        Sender {
            inner: Arc::new(Inner {
                hub: crate::tls::hub_http_client(Some(Duration::from_secs(300))),
                bucket: crate::tls::third_party_http_builder()
                    .timeout(Duration::from_secs(300))
                    .build()
                    .expect("bucket http client"),
                base: hub.trim_end_matches('/').to_string(),
                token: token.to_string(),
                shelf,
            }),
        }
    }

    pub async fn send(&self, thread: ThreadId, blobs: Vec<String>) -> Result<Sent> {
        let (here, lost): (Vec<String>, Vec<String>) =
            blobs.into_iter().partition(|sha| self.inner.shelf.has(sha));
        if here.is_empty() {
            return Ok(Sent {
                here,
                lost,
                refused: vec![],
            });
        }
        let me = &self.inner;
        let r = me
            .hub
            .post(format!("{}/runner/chunks/{thread}", me.base))
            .bearer_auth(&me.token)
            .json(&Needed {
                chunks: here.clone(),
            })
            .send()
            .await?;
        if refused(r.status()) {
            tracing::warn!(%thread, "the hub refused this thread's images with {}; it shows a notice in their place", r.status());
            return Ok(Sent {
                here: vec![],
                lost,
                refused: here,
            });
        }
        if !r.status().is_success() {
            bail!("the hub answered {} for the images it lacks", r.status());
        }
        let Missing {
            missing,
            mut uploads,
        } = r.json().await?;
        let jobs: Vec<(String, Option<Upload>)> = missing
            .into_iter()
            .map(|sha| {
                let link = uploads.remove(&sha);
                (sha, link)
            })
            .collect();
        let refused: Vec<String> = futures_util::stream::iter(jobs)
            .map(|(sha, link)| {
                let me = self.clone();
                async move { me.put(thread, sha, link).await }
            })
            .buffer_unordered(PARALLEL)
            .try_filter_map(|r| async move { Ok(r) })
            .try_collect()
            .await?;
        let here = here.into_iter().filter(|s| !refused.contains(s)).collect();
        Ok(Sent {
            here,
            lost,
            refused,
        })
    }

    async fn put(
        &self,
        thread: ThreadId,
        sha: String,
        link: Option<Upload>,
    ) -> Result<Option<String>> {
        let me = &self.inner;
        let shelf = me.shelf.clone();
        let wanted = sha.clone();
        let bytes = match tokio::task::spawn_blocking(move || shelf.read(&wanted)).await? {
            Ok(bytes) => bytes,
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() != std::io::ErrorKind::NotFound) =>
            {
                return Err(e);
            }
            Err(e) => {
                tracing::warn!(%thread, "image {sha} can't be read from the shelf, so it shows a notice in its place: {e:#}");
                return Ok(Some(sha));
            }
        };
        let r = match link {
            Some(up) => {
                let mut req = me.bucket.put(&up.url).body(bytes);
                for (k, v) in &up.headers {
                    req = req.header(k, v);
                }
                req.send().await?
            }
            None => {
                me.hub
                    .put(format!("{}/runner/blob/{thread}/{sha}", me.base))
                    .bearer_auth(&me.token)
                    .body(bytes)
                    .send()
                    .await?
            }
        };
        if r.status().is_success() || r.status() == reqwest::StatusCode::PRECONDITION_FAILED {
            return Ok(None);
        }
        if refused(r.status()) {
            tracing::warn!(%thread, "the hub refused image {sha} with {}; it shows a notice in its place", r.status());
            return Ok(Some(sha));
        }
        bail!("uploading image {sha} got {}", r.status());
    }
}
