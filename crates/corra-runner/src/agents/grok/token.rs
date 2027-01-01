use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use anyhow::{Context, Result, bail};
use corra_proto::{AgentKind, now_ms};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

use crate::agent_token::Client;

const ISSUER: &str = "https://auth.x.ai";
const REFRESH: &str = "GROK_AUTH_EXPIRED";

static OFFERED: LazyLock<Mutex<HashMap<String, PathBuf>>> = LazyLock::new(Default::default);

pub(super) fn offer(account: &str, tokens: &Client) -> Result<()> {
    let mut offered = OFFERED.lock().unwrap();
    if offered.get(account).is_some_and(|path| path.exists()) {
        return Ok(());
    }
    let dir = crate::agents::mcp::socket_dir();
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let path = dir.join(format!("grok-{account}.sock"));
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path).context("offering Grok Build its sign-in")?;
    tokio::spawn(serve(listener, tokens.clone()));
    offered.insert(account.to_string(), path);
    Ok(())
}

pub(super) fn command(account: &str) -> Option<String> {
    let path = OFFERED.lock().unwrap().get(account)?.clone();
    let runner = std::env::current_exe().ok()?;
    Some(format!("{} grok-token {}", quoted(&runner), quoted(&path)))
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

async fn serve(listener: UnixListener, tokens: Client) {
    while let Ok((mut asks, _)) = listener.accept().await {
        let tokens = tokens.clone();
        tokio::spawn(async move {
            let mut wants = [0u8; 1];
            if asks.read_exact(&mut wants).await.is_err() {
                return;
            }
            let given = tokens.get(AgentKind::Grok, wants[0] == b'r').await;
            let answer = match given {
                Ok(t) => told(&t.token, t.expires_at, now_ms()),
                Err(why) => json!({ "error": why }),
            };
            if let Err(e) = asks.write_all(answer.to_string().as_bytes()).await {
                tracing::debug!("Grok Build stopped waiting for its token: {e}");
            }
        });
    }
}

fn told(token: &str, expires_at: Option<i64>, now: i64) -> Value {
    let lasts = expires_at.map(|at| ((at - now) / 1000).max(1));
    json!({ "access_token": token, "expires_in": lasts, "issuer": ISSUER })
}

pub fn print(path: &str) -> Result<()> {
    let mut hub = std::os::unix::net::UnixStream::connect(path).context("asking Corra")?;
    let refresh = std::env::var(REFRESH).is_ok_and(|v| v == "1");
    hub.write_all(if refresh { b"r" } else { b"n" })?;
    let mut answer = String::new();
    hub.read_to_string(&mut answer)?;
    let answer: Value = serde_json::from_str(&answer).context("reading Corra's answer")?;
    if let Some(why) = answer["error"].as_str() {
        bail!("{why}");
    }
    println!("{answer}");
    Ok(())
}
