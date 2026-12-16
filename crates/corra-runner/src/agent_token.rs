use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::AgentKind;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};

pub const COMMAND: &str = "agent-token";

const WAIT: Duration = Duration::from_secs(25);

pub type Reply = oneshot::Sender<Result<String, String>>;

pub struct Ask {
    pub agent: AgentKind,
    pub reply: Reply,
}

#[derive(Default)]
pub struct Pending {
    asks: HashMap<u64, Reply>,
    last: u64,
}

impl Pending {
    pub fn add(&mut self, reply: Reply) -> u64 {
        self.last += 1;
        self.asks.insert(self.last, reply);
        self.last
    }

    pub fn finish(&mut self, id: u64, result: Result<String, String>) {
        if let Some(reply) = self.asks.remove(&id)
            && reply.send(result).is_err()
        {
            tracing::debug!("an agent stopped waiting for its token");
        }
    }

    pub fn disconnected(&mut self) {
        for (_, reply) in self.asks.drain() {
            if reply.send(Err(crate::calls::LOST.into())).is_err() {
                tracing::debug!("an agent stopped waiting for its token");
            }
        }
    }
}

pub fn args(agent: AgentKind) -> Vec<String> {
    vec![
        COMMAND.into(),
        agent.as_str().into(),
        crate::paths::agent_token_socket()
            .to_string_lossy()
            .into_owned(),
    ]
}

pub fn serve(path: &Path, asks: mpsc::UnboundedSender<Ask>) -> Result<tokio::task::JoinHandle<()>> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("couldn't remove the old {}: {e}", path.display());
    }
    let listener = UnixListener::bind(path)?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(answer(stream, asks.clone()));
        }
    }))
}

async fn answer(stream: UnixStream, asks: mpsc::UnboundedSender<Ask>) {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    let given = match tokio::time::timeout(WAIT, lines.next_line()).await {
        Ok(Ok(Some(line))) => line,
        _ => return,
    };
    let result = token_for(&given, &asks).await;
    let mut line = match result {
        Ok(token) => json!({ "token": token }),
        Err(error) => json!({ "error": error }),
    }
    .to_string();
    line.push('\n');
    if let Err(e) = write.write_all(line.as_bytes()).await {
        tracing::debug!("an agent left before its token: {e}");
    }
}

async fn token_for(given: &str, asks: &mpsc::UnboundedSender<Ask>) -> Result<String, String> {
    let agent = serde_json::from_str::<Value>(given)
        .ok()
        .and_then(|v| v["agent"].as_str().and_then(AgentKind::parse))
        .ok_or_else(|| "name the agent that needs a token".to_string())?;
    let (reply, answer) = oneshot::channel();
    asks.send(Ask { agent, reply })
        .map_err(|_| "the runner stopped handing out tokens".to_string())?;
    tokio::time::timeout(WAIT, answer)
        .await
        .map_err(|_| "the hub took too long to hand out a token".to_string())?
        .map_err(|_| "the runner dropped the request".to_string())?
}

pub async fn fetch(agent: &str, path: &str) -> Result<String> {
    let stream = UnixStream::connect(path)
        .await
        .map_err(|e| anyhow!("couldn't reach Corra's runner at {path}: {e}"))?;
    let (read, mut write) = stream.into_split();
    let mut ask = json!({ "agent": agent }).to_string();
    ask.push('\n');
    write.write_all(ask.as_bytes()).await?;
    let line = tokio::time::timeout(WAIT + Duration::from_secs(5), async {
        BufReader::new(read).lines().next_line().await
    })
    .await
    .map_err(|_| anyhow!("Corra's runner took too long to answer"))??
    .ok_or_else(|| anyhow!("Corra's runner hung up"))?;
    let v: Value = serde_json::from_str(&line)?;
    if let Some(token) = v["token"].as_str().filter(|t| !t.is_empty()) {
        return Ok(token.to_string());
    }
    bail!("{}", v["error"].as_str().unwrap_or("Corra gave no token"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_agent_gets_its_token_from_the_runner_and_an_error_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-token.sock");
        let (tx, mut asks) = mpsc::unbounded_channel();
        let server = serve(&path, tx).unwrap();
        let mode = std::fs::metadata(&path).unwrap();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode.permissions()) & 0o777,
            0o600
        );
        let hub = tokio::spawn(async move {
            let first = asks.recv().await.unwrap();
            assert_eq!(first.agent, AgentKind::Codex);
            first.reply.send(Ok("at-1".into())).unwrap();
            let second = asks.recv().await.unwrap();
            second
                .reply
                .send(Err("the hub isn't signed in".into()))
                .unwrap();
        });
        let at = path.to_string_lossy().into_owned();
        assert_eq!(fetch("codex", &at).await.unwrap(), "at-1");
        let refused = fetch("codex", &at).await.unwrap_err();
        assert!(
            format!("{refused}").contains("isn't signed in"),
            "{refused}"
        );
        let unnamed = fetch("nobody", &at).await.unwrap_err();
        assert!(format!("{unnamed}").contains("name the agent"), "{unnamed}");
        hub.await.unwrap();
        server.abort();
    }

    #[test]
    fn a_lost_hub_fails_every_waiting_token() {
        let mut pending = Pending::default();
        let (reply, mut answer) = oneshot::channel();
        let id = pending.add(reply);
        assert_eq!(id, 1);
        pending.disconnected();
        assert_eq!(answer.try_recv().unwrap(), Err(crate::calls::LOST.into()));
        pending.finish(id, Ok("late".into()));
    }
}
