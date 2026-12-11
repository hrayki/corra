use anyhow::{Result, anyhow};
use corra_proto::{AgentKind, HarnessInfo};
use serde_json::Value;
use tokio::process::Command;

use super::claude_bin;
use super::files::session_base;
use super::turns::model_usage;
use crate::agents::title::clean_title;
use crate::agents::{Env, Titled};

pub async fn title(prompt: &str, env: Env) -> Result<Titled> {
    let dir = crate::agents::title::folder();
    std::fs::create_dir_all(&dir)?;
    let asked = ask(&dir, prompt, env).await;
    for gone in [session_base(&dir), dir] {
        if let Err(e) = std::fs::remove_dir_all(&gone)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("couldn't remove {}: {e}", gone.display());
        }
    }
    asked
}

async fn ask(dir: &std::path::Path, prompt: &str, env: Env) -> Result<Titled> {
    let model = HarnessInfo::of(AgentKind::Claude)
        .title_model
        .unwrap_or_default();
    let mut cmd = Command::new(claude_bin());
    cmd.args([
        "-p",
        "--model",
        model.as_str(),
        "--output-format",
        "json",
        "--tools",
        "",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--setting-sources",
        "",
        "--strict-mcp-config",
    ])
    .arg(prompt)
    .current_dir(dir)
    .envs(env)
    .stdin(std::process::Stdio::null())
    .kill_on_drop(true);
    let out = tokio::time::timeout(std::time::Duration::from_secs(90), cmd.output())
        .await
        .map_err(|_| anyhow!("Claude took too long to title the thread"))??;
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|_| {
        anyhow!(
            "Claude didn't answer: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )
    })?;
    let models = model_usage(&v["modelUsage"]);
    if v["is_error"] == true {
        return Err(anyhow!("Claude couldn't title the thread: {}", v["result"]));
    }
    let title = clean_title(v["result"].as_str().unwrap_or_default())
        .ok_or_else(|| anyhow!("Claude's title was empty"))?;
    Ok(Titled { title, models })
}
