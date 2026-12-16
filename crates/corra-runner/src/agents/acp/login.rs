use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

pub struct Login {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
}

impl Login {
    pub async fn start(mut cmd: Command, program: &str) -> Result<(Login, String)> {
        let mut child = cmd
            .spawn()
            .with_context(|| format!("starting {program} acp --login"))?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
        let mut out =
            BufReader::new(child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?).lines();
        let url = tokio::time::timeout(Duration::from_secs(60), async {
            while let Ok(Some(l)) = out.next_line().await {
                if let Some(u) = l.split_whitespace().find(|w| w.starts_with("https://")) {
                    return Some(u.to_string());
                }
            }
            None
        })
        .await
        .ok()
        .flatten()
        .ok_or_else(|| anyhow!("{program} didn't print a sign-in link"))?;
        Ok((Login { child, stdin }, url))
    }

    pub async fn finish(&mut self, code: &str) -> Result<Option<String>> {
        self.stdin
            .write_all(format!("{}\n", code.trim()).as_bytes())
            .await?;
        self.stdin.flush().await?;
        let status = tokio::time::timeout(Duration::from_secs(90), self.child.wait()).await;
        let mut err = String::new();
        if let Some(mut e) = self.child.stderr.take()
            && let Ok(Err(e)) =
                tokio::time::timeout(Duration::from_secs(2), e.read_to_string(&mut err)).await
        {
            tracing::debug!("couldn't read the sign-in's errors: {e}");
        }
        if matches!(status, Ok(Ok(s)) if s.success()) {
            return Ok(None);
        }
        self.stop().await;
        Ok(Some(
            err.lines()
                .last()
                .map(|l| l.trim().trim_end_matches('.'))
                .filter(|l| !l.is_empty())
                .map(|l| format!(": {l}"))
                .unwrap_or_default(),
        ))
    }

    pub async fn stop(&mut self) {
        if let Err(e) = self.child.kill().await {
            tracing::debug!("couldn't stop the sign-in: {e}");
        }
    }
}
