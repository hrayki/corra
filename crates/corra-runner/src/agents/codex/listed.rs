use anyhow::{Result, anyhow};
use corra_proto::{AgentKind, HarnessInfo};
use serde_json::{Value, json};

use super::client;
use super::stream::models_of;
use crate::agents::title::Scratch;
use crate::agents::{Env, Listed};

pub async fn choices(env: Env, tokens: Option<crate::agent_token::Client>) -> Result<Listed> {
    let scratch = Scratch::new()?;
    let telemetry_off = super::telemetry_off(&env, None);
    let mut rpc = client::open(&env, tokens, scratch.path(), telemetry_off).await?;
    let models = rpc.call("model/list", json!({})).await;
    rpc.kill().await;
    let models = models?.map_err(|(_, m)| anyhow!("Codex couldn't list its models: {m}"))?;
    Ok(Listed {
        model: default_model(&models),
        models: models_of(&models),
        modes: HarnessInfo::of(AgentKind::Codex).modes,
    })
}

pub(super) fn default_model(models: &Value) -> Option<String> {
    models["data"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|m| m["isDefault"] == true)
        .and_then(|m| m["model"].as_str().map(String::from))
}
