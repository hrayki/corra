use anyhow::{Result, anyhow};
use corra_proto::runner::AgentLaunch;
use corra_proto::{AgentKind, HarnessInfo};
use serde_json::Value;
use tokio::process::Command;

use super::files::session_base;
use super::turns::model_usage;
use super::{claude_bin, telemetry_env};
use crate::agents::Titled;
use crate::agents::title::{Scratch, clean_title};

pub async fn title(prompt: &str, launch: AgentLaunch) -> Result<Titled> {
    let mut scratch = Scratch::new()?;
    scratch.on_drop(|dir| {
        let base = session_base(dir);
        if let Err(e) = std::fs::remove_dir_all(&base)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("couldn't remove {}: {e}", base.display());
        }
    });
    ask(scratch.path(), prompt, launch).await
}

async fn ask(dir: &std::path::Path, prompt: &str, launch: AgentLaunch) -> Result<Titled> {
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
    .envs(launch.env)
    .stdin(std::process::Stdio::null())
    .kill_on_drop(true);
    telemetry_env(&mut cmd, launch.telemetry);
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
