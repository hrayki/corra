use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use super::claude_bin;
use super::system::models_of;
use crate::agents::title::Scratch;
use crate::agents::{Env, Listed};

pub async fn choices(env: Env) -> Result<Listed> {
    let scratch = Scratch::new()?;
    let mut child = Command::new(claude_bin())
        .args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--setting-sources",
            "",
            "--strict-mcp-config",
        ])
        .current_dir(scratch.path())
        .envs(env)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(anyhow!("Claude Code started without its pipes"));
    };
    let ask = json!({
        "type": "control_request",
        "request_id": "models",
        "request": { "subtype": "initialize" },
    });
    stdin.write_all(format!("{ask}\n").as_bytes()).await?;
    stdin.flush().await?;
    let mut lines = BufReader::new(stdout).lines();
    while let Some(line) = lines.next_line().await? {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if msg["type"] != "control_response" {
            continue;
        }
        let models = models_of(&msg["response"]["response"]);
        child.kill().await?;
        return Ok(Listed {
            model: None,
            models,
            modes: vec![],
        });
    }
    Err(anyhow!("Claude Code stopped before it listed its models"))
}
