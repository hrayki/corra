use std::path::Path;
use std::time::Duration;

use anyhow::{Result, anyhow};
use corra_proto::*;
use serde_json::{Value, json};

use super::found::{detached, opened};
use super::settings::apply_settings;
use super::{Acp, AcpAgent, State, absorb_choice_updates};
use crate::agents::title::clean_title;
use crate::agents::{Env, Titled};

const ASKING_FOR: Duration = Duration::from_secs(90);

pub async fn title(agent: &'static dyn AcpAgent, prompt: String, env: Env) -> Result<Titled> {
    let name = agent.kind().name();
    let model = HarnessInfo::of(agent.kind())
        .title_model
        .ok_or_else(|| anyhow!("{name} has no model to title threads with"))?;
    let dir = crate::agents::title::folder();
    std::fs::create_dir_all(&dir)?;
    let asked = tokio::time::timeout(ASKING_FOR, ask(agent, &dir, model, prompt, env))
        .await
        .unwrap_or_else(|_| Err(anyhow!("{name} took too long to title the thread")));
    if let Err(e) = std::fs::remove_dir_all(&dir) {
        tracing::warn!("couldn't remove {}: {e}", dir.display());
    }
    asked
}

async fn ask(
    agent: &'static dyn AcpAgent,
    dir: &Path,
    model: String,
    prompt: String,
    env: Env,
) -> Result<Titled> {
    let (ctx, _seen) = detached(agent, dir.to_path_buf(), env);
    let mut acp = opened(agent, &ctx).await?;
    let made = acp
        .call(
            "session/new",
            json!({ "cwd": dir.to_string_lossy(), "mcpServers": [] }),
        )
        .await?
        .map_err(|(_, m)| anyhow!("{} couldn't start a session: {m}", agent.kind().name()));
    let asked = match made {
        Ok(made) => said(&ctx, &mut acp, agent, &made, model, &prompt).await,
        Err(e) => Err(e),
    };
    acp.kill().await;
    if let Ok((session, _)) = &asked {
        agent.forget(dir, session);
    }
    let (_, titled) = asked?;
    titled
}

async fn said(
    ctx: &crate::agents::SessionCtx,
    acp: &mut Acp,
    agent: &'static dyn AcpAgent,
    made: &Value,
    model: String,
    prompt: &str,
) -> Result<(String, Result<Titled>)> {
    let session = made["sessionId"]
        .as_str()
        .ok_or_else(|| anyhow!("{} started a session without an id", agent.kind().name()))?
        .to_string();
    let mut st = State::new(ctx, agent, &[]);
    st.session = session.clone();
    st.choices.read(made);
    absorb_choice_updates(acp, &mut st);
    let settings = AgentSettings {
        model: Some(model.clone()),
        effort: Some("low".into()),
        permission_mode: None,
    };
    if let Err(e) = apply_settings(ctx, acp, &mut st, settings, true).await {
        return Ok((session, Err(e)));
    }
    acp.early.clear();
    let replied = acp
        .call(
            "session/prompt",
            json!({ "sessionId": session, "prompt": [{ "type": "text", "text": prompt }] }),
        )
        .await?;
    let titled = replied
        .map_err(|(_, m)| anyhow!("{} couldn't title the thread: {m}", agent.kind().name()))
        .and_then(|r| {
            let text = reply_text(acp.early.drain(..), &session);
            let title = clean_title(&text)
                .ok_or_else(|| anyhow!("{}'s title was empty", agent.kind().name()))?;
            Ok(Titled {
                title,
                models: vec![usage_of(&r["usage"], model)],
            })
        });
    Ok((session, titled))
}

fn reply_text(msgs: impl IntoIterator<Item = Value>, session: &str) -> String {
    msgs.into_iter()
        .filter(|m| {
            m["method"] == "session/update"
                && m["params"]["sessionId"] == session
                && m["params"]["update"]["sessionUpdate"] == "agent_message_chunk"
        })
        .filter_map(|m| {
            m["params"]["update"]["content"]["text"]
                .as_str()
                .map(String::from)
        })
        .collect()
}

fn usage_of(u: &Value, model: String) -> ModelUsage {
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    ModelUsage {
        model,
        input_tokens: n("inputTokens"),
        output_tokens: n("outputTokens"),
        cache_read_tokens: n("cachedReadTokens"),
        cache_write_tokens: n("cachedWriteTokens"),
        cost_usd: None,
    }
}
