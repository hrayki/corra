use std::time::Duration;

use anyhow::{Result, anyhow};
use corra_proto::{AgentKind, HarnessInfo, ModelUsage};
use serde_json::json;

use super::super::{Env, Titled};
use super::client;
use crate::agents::title::{Scratch, clean_title};

const ASKING_FOR: Duration = Duration::from_secs(90);

pub async fn title(
    prompt: String,
    env: Env,
    tokens: Option<crate::agent_token::Client>,
) -> Result<Titled> {
    let model = HarnessInfo::of(AgentKind::Codex)
        .title_model
        .ok_or_else(|| anyhow!("Codex has no model to title threads with"))?;
    let mut scratch = Scratch::new()?;
    tokio::time::timeout(ASKING_FOR, ask(&mut scratch, model, prompt, env, tokens))
        .await
        .unwrap_or_else(|_| Err(anyhow!("Codex took too long to title the thread")))
}

async fn ask(
    scratch: &mut Scratch,
    model: String,
    prompt: String,
    env: Env,
    tokens: Option<crate::agent_token::Client>,
) -> Result<Titled> {
    let dir = scratch.path().to_path_buf();
    let telemetry_off = super::telemetry_off(&env, None);
    let mut rpc = client::open(&env, tokens, &dir, telemetry_off).await?;
    let titled = ask_in(&mut rpc, &dir, &model, &prompt).await;
    rpc.kill().await;
    titled
}

async fn ask_in(
    rpc: &mut client::Rpc,
    dir: &std::path::Path,
    model: &str,
    prompt: &str,
) -> Result<Titled> {
    let settings = corra_proto::AgentSettings {
        model: Some(model.to_string()),
        effort: Some("low".into()),
        permission_mode: None,
    };
    let (approval, sandbox, _) = super::mode_policy(settings.permission_mode.as_deref());
    let started = rpc
        .call(
            "thread/start",
            json!({
                "cwd": dir.to_string_lossy(),
                "model": model,
                "approvalPolicy": approval,
                "sandbox": sandbox,
                "ephemeral": true,
            }),
        )
        .await?
        .map_err(|(_, m)| anyhow!("Codex couldn't start a session: {m}"))?;
    let thread_id = started["thread"]["id"]
        .as_str()
        .ok_or_else(|| anyhow!("Codex started a session without an id"))?
        .to_string();
    let mut text = String::new();
    let mut usage = ModelUsage {
        model: model.to_string(),
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_usd: None,
        reasoning_tokens: None,
    };
    let turn_id = rpc
        .request(
            "turn/start",
            json!({
                "threadId": thread_id,
                "input": [{ "type": "text", "text": prompt, "text_elements": [] }],
                "model": model,
                "effort": "low",
            }),
        )
        .await?;
    loop {
        let Some(msg) = rpc.read().await? else {
            break;
        };
        if msg["id"].as_u64() == Some(turn_id) && msg.get("method").is_none() {
            if let Some(e) = msg.get("error") {
                return Err(anyhow!(
                    "Codex couldn't title the thread: {}",
                    e["message"].as_str().unwrap_or("")
                ));
            }
            continue;
        }
        match msg["method"].as_str() {
            Some("item/agentMessage/delta") => {
                if let Some(d) = msg["params"]["delta"].as_str() {
                    text.push_str(d);
                }
            }
            Some("item/completed") => {
                let item = &msg["params"]["item"];
                if item["type"] == "agentMessage"
                    && let Some(t) = item["text"].as_str()
                {
                    text = t.to_string();
                }
            }
            Some("thread/tokenUsage/updated") => {
                usage = super::stream::model_usage(
                    &msg["params"]["tokenUsage"]["last"],
                    model.to_string(),
                );
            }
            Some("account/chatgptAuthTokens/refresh") => {
                let id = msg["id"].clone();
                match rpc.auth.refresh().await {
                    Ok(creds) => {
                        rpc.reply(&id, super::auth::refresh_result(&creds)).await?;
                    }
                    Err(e) => rpc.reply_error(&id, -32000, &e).await?,
                }
            }
            Some("turn/completed") => break,
            _ => {}
        }
    }
    let title = clean_title(&text).ok_or_else(|| anyhow!("Codex's title was empty"))?;
    Ok(Titled {
        title,
        models: vec![usage],
    })
}
