use std::time::{Duration, Instant};

use anyhow::Result;
use corra_proto::app::{Searched, SearchedThread};
use corra_proto::{Thread, now_ms};

use super::Hub;
use crate::search::{Ask, FoundThreads, search};

const THREADS: usize = 20;
const HITS: usize = 2;
const CONTEXT: usize = 220;
const LOOK_AGAIN: Duration = Duration::from_secs(60);

impl Hub {
    pub async fn search(&self, query: String) -> Result<Searched> {
        let ask = Ask {
            query,
            page: 1,
            per_page: THREADS,
            hits: HITS,
            room: CONTEXT,
            now: now_ms(),
            ..Default::default()
        };
        let found = self.search_among(self.db.threads().await?, ask).await?;
        Ok(Searched {
            threads: found
                .threads
                .into_iter()
                .map(|t| SearchedThread {
                    thread: t.thread,
                    hits: t.hits,
                })
                .collect(),
            indexed: found.indexed,
        })
    }

    pub(crate) async fn search_among(&self, among: Vec<Thread>, ask: Ask) -> Result<FoundThreads> {
        self.db.read(move |c| search(c, &among, &ask)).await
    }

    pub async fn index_messages(&self) -> Result<()> {
        let began = Instant::now();
        let shutdown = self.subscribe_shutdown();
        let mut batches = 0;
        while !*shutdown.borrow() {
            let step = Instant::now();
            if !self.db.index_some().await? {
                break;
            }
            batches += 1;
            tokio::time::sleep(step.elapsed()).await;
        }
        if batches > 1 {
            tracing::info!(
                "indexed the messages of threads that were behind, in {batches} steps and {:.1} s",
                began.elapsed().as_secs_f64()
            );
        }
        Ok(())
    }

    pub async fn tidy_search(&self) -> Result<()> {
        if !self.db.search_untidy().await? {
            return Ok(());
        }
        let shutdown = self.subscribe_shutdown();
        let mut first = true;
        while !*shutdown.borrow() {
            let step = Instant::now();
            if self.db.tidy_search(first).await? {
                break;
            }
            first = false;
            tokio::time::sleep(step.elapsed()).await;
        }
        Ok(())
    }

    pub(crate) async fn keep_messages_indexed(&self) {
        let mut shutdown = self.subscribe_shutdown();
        while !*shutdown.borrow() {
            if let Err(e) = self.index_messages().await {
                tracing::warn!("couldn't index messages for search, trying again soon: {e:#}");
            }
            tokio::select! {
                _ = shutdown.changed() => {}
                () = self.db.search_behind() => {}
                () = tokio::time::sleep(LOOK_AGAIN) => {}
            }
        }
    }
}
