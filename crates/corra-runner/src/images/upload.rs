use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_host::{Load, Priority, Transfers, Tried};
use corra_proto::ThreadId;
use corra_proto::files::{CHUNK, Missing, Needed, Upload};
use futures_util::StreamExt;

use super::Shelf;
use crate::sync::{timed_out, unsent};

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
    transfers: Transfers,
}

impl Sender {
    pub fn new(hub: &str, token: &str, shelf: Shelf, transfers: Transfers) -> Sender {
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
                transfers,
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
        let jobs: Vec<_> = missing
            .into_iter()
            .map(|sha| {
                let (me, link) = (self.clone(), uploads.remove(&sha));
                let size = me
                    .inner
                    .shelf
                    .path(&sha)
                    .and_then(|path| std::fs::metadata(path).ok())
                    .map_or(CHUNK, |m| m.len());
                (Load::in_memory(size), move || {
                    let (me, sha, link) = (me.clone(), sha.clone(), link.clone());
                    async move { me.put(thread, sha, link).await }
                })
            })
            .collect();
        let sent = me
            .transfers
            .flow(Priority::Waited, futures_util::stream::iter(jobs), false);
        let mut sent = std::pin::pin!(sent);
        let mut refused = vec![];
        while let Some(put) = sent.next().await {
            refused.extend(put?);
        }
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
    ) -> Tried<Option<String>, anyhow::Error> {
        let me = &self.inner;
        let shelf = me.shelf.clone();
        let wanted = sha.clone();
        let read = tokio::task::spawn_blocking(move || shelf.read(&wanted))
            .await
            .map_err(anyhow::Error::from)
            .and_then(|read| read);
        let bytes = match read {
            Ok(bytes) => bytes,
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() != std::io::ErrorKind::NotFound)
                    || e.is::<tokio::task::JoinError>() =>
            {
                return Tried::Refused(e);
            }
            Err(e) => {
                tracing::warn!(%thread, "image {sha} can't be read from the shelf, so it shows a notice in its place: {e:#}");
                return Tried::Done(Some(sha));
            }
        };
        let sent = match link {
            Some(up) => {
                let mut req = me.bucket.put(&up.url).body(bytes);
                for (k, v) in &up.headers {
                    req = req.header(k, v);
                }
                req.send().await
            }
            None => {
                me.hub
                    .put(format!("{}/runner/blob/{thread}/{sha}", me.base))
                    .bearer_auth(&me.token)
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
            return Tried::Done(None);
        }
        if status == reqwest::StatusCode::CONFLICT {
            return Tried::Failed(anyhow!(
                "image {sha} was being written by another upload at the same time"
            ));
        }
        if timed_out(r).await {
            return Tried::Throttled(anyhow!(
                "the bucket stopped waiting for image {sha}'s bytes"
            ));
        }
        if refused(status) {
            tracing::warn!(%thread, "the hub refused image {sha} with {status}; it shows a notice in its place");
            return Tried::Done(Some(sha));
        }
        Tried::answered(
            status.as_u16(),
            anyhow!("uploading image {sha} got {status}"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_image_another_upload_is_writing_at_once_or_too_slowly_is_tried_again_not_given_up()
    {
        let url = crate::sync::tests::bucket_answering(vec![
            (409, ""),
            (400, crate::sync::tests::TIMED_OUT),
            (412, ""),
        ])
        .await;
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf::at(dir.path().to_path_buf());
        let sha = shelf.put(b"an image").unwrap();
        let sender = Sender::new(
            "http://127.0.0.1:9",
            "",
            shelf,
            Transfers::for_host(corra_host::Host::read()),
        );
        let link = Upload {
            url,
            headers: vec![("if-none-match".into(), "*".into())],
        };
        let thread = corra_proto::new_id();
        let put = || sender.put(thread, sha.clone(), Some(link.clone()));
        assert!(matches!(put().await, Tried::Failed(_)));
        assert!(matches!(put().await, Tried::Throttled(_)));
        assert!(matches!(put().await, Tried::Done(None)));
    }
}
