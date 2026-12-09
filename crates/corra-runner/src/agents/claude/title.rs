use anyhow::{Result, anyhow};
use serde_json::Value;
use tokio::process::Command;

use super::claude_bin;

pub async fn title(prompt: &str, env: Vec<(String, String)>) -> Result<String> {
    let dir = std::env::temp_dir().join("corra-title");
    std::fs::create_dir_all(&dir)?;
    let mut cmd = Command::new(claude_bin());
    cmd.args([
        "-p",
        "--model",
        "haiku",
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
    .current_dir(&dir)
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
    if v["is_error"] == true {
        return Err(anyhow!("Claude couldn't title the thread: {}", v["result"]));
    }
    clean_title(v["result"].as_str().unwrap_or_default())
        .ok_or_else(|| anyhow!("Claude's title was empty"))
}

pub(super) fn clean_title(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line
        .trim_start_matches(|c: char| c == '#' || c.is_whitespace())
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '*' | '“' | '”'))
        .trim_end_matches('.')
        .trim();
    let line = line
        .strip_prefix("Title:")
        .or_else(|| line.strip_prefix("title:"))
        .unwrap_or(line)
        .trim();
    (!line.is_empty() && line.chars().count() <= 80).then(|| line.to_string())
}

#[cfg(test)]
mod title_tests {
    use super::clean_title;

    #[test]
    fn a_title_comes_out_bare_however_the_model_wraps_it() {
        assert_eq!(
            clean_title("\"Split the session store\"\n").as_deref(),
            Some("Split the session store")
        );
        assert_eq!(
            clean_title("Title: Fix the flaky login test.").as_deref(),
            Some("Fix the flaky login test")
        );
        assert_eq!(
            clean_title("**Web Push on Android**").as_deref(),
            Some("Web Push on Android")
        );
        assert_eq!(clean_title("\n\n  "), None);
        assert_eq!(clean_title(&"x".repeat(81)), None);
    }
}
