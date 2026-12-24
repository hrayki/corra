use std::path::Path;

use anyhow::{Result, bail};
use base64::Engine;
use corra_proto::AgentKind;
use serde_json::{Value, json};

use super::{CHATGPT_AUTH, CODEX_ACCESS_TOKEN, OPENAI_API_KEY, REFUSED, SIGN_IN, given_var};
use crate::agent_token::{AgentCredentials, Client};

#[derive(Clone)]
pub enum Auth {
    ChatgptTokens {
        client: Client,
    },
    AccessToken {
        token: String,
        account_id: Option<String>,
        plan_type: Option<String>,
    },
    ApiKey {
        key: String,
    },
    Local,
}

pub fn auth_for(env: &[(String, String)], tokens: Option<Client>) -> Result<Auth> {
    if let Some(which) = given_var(env, CHATGPT_AUTH).filter(|v| v.trim() != "0") {
        let account = Some(which).filter(|v| v != "1");
        return match tokens {
            Some(client) => Ok(Auth::ChatgptTokens {
                client: client.of_account(account),
            }),
            None => bail!("{}", SIGN_IN),
        };
    }
    if let Some(token) = given_var(env, CODEX_ACCESS_TOKEN) {
        let (account_id, plan_type) = jwt_claims(&token);
        return Ok(Auth::AccessToken {
            token,
            account_id,
            plan_type,
        });
    }
    if let Some(key) = given_var(env, OPENAI_API_KEY) {
        return Ok(Auth::ApiKey { key });
    }
    Ok(Auth::Local)
}

pub fn drop_written_key(home: &Path, given: &[(String, String)]) {
    let Ok(Auth::ApiKey { key }) = auth_for(given, None) else {
        return;
    };
    let file = home.join("auth.json");
    let same_key = std::fs::read(&file)
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .is_some_and(|v| v["OPENAI_API_KEY"] == key.as_str() && v["tokens"].is_null());
    if !same_key {
        return;
    }
    match std::fs::remove_file(&file) {
        Ok(()) => tracing::info!("removed the API key an older Corra wrote to Codex's login file"),
        Err(e) => tracing::warn!("couldn't remove Codex's old login file: {e}"),
    }
}

pub fn jwt_claims(token: &str) -> (Option<String>, Option<String>) {
    let payload = token.split('.').nth(1).unwrap_or_default();
    let padded = {
        let mut s = payload.to_string();
        while !s.len().is_multiple_of(4) {
            s.push('=');
        }
        s
    };
    let Ok(bytes) = base64::engine::general_purpose::URL_SAFE.decode(&padded) else {
        return (None, None);
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return (None, None);
    };
    let auth = value["https://api.openai.com/auth"].clone();
    let text = |v: &Value, k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(String::from);
    (
        text(&auth, "chatgpt_account_id").or_else(|| text(&value, "chatgpt_account_id")),
        text(&auth, "chatgpt_plan_type").or_else(|| text(&value, "chatgpt_plan_type")),
    )
}

impl Auth {
    pub async fn login_params(&self) -> Result<Value> {
        match self {
            Auth::ChatgptTokens { client } => {
                let creds = client
                    .get(AgentKind::Codex, false)
                    .await
                    .map_err(|e| anyhow::anyhow!(e))?;
                Ok(tokens_login(&creds))
            }
            Auth::AccessToken {
                token,
                account_id,
                plan_type,
            } => Ok(json!({
                "type": "chatgptAuthTokens",
                "accessToken": token,
                "chatgptAccountId": account_id.clone().unwrap_or_default(),
                "chatgptPlanType": plan_type,
            })),
            Auth::ApiKey { key } => Ok(json!({ "type": "apiKey", "apiKey": key })),
            Auth::Local => Ok(Value::Null),
        }
    }

    pub async fn refresh(&self) -> Result<AgentCredentials, String> {
        match self {
            Auth::ChatgptTokens { client } => client.get(AgentKind::Codex, true).await,
            Auth::AccessToken { .. } => Err(
                "Codex's access token expired, and Corra can't refresh it. Update CODEX_ACCESS_TOKEN in Settings → Accounts."
                    .into(),
            ),
            Auth::ApiKey { .. } | Auth::Local => {
                Err("Codex asked Corra to refresh a token Corra doesn't hold.".into())
            }
        }
    }

    pub fn login_refused(&self, message: &str) -> String {
        match self {
            Auth::ApiKey { .. } => format!("{REFUSED} ({message})"),
            Auth::ChatgptTokens { .. } | Auth::AccessToken { .. } | Auth::Local => {
                format!("Codex couldn't sign in to OpenAI: {message}")
            }
        }
    }
}

pub fn tokens_login(creds: &AgentCredentials) -> Value {
    json!({
        "type": "chatgptAuthTokens",
        "accessToken": creds.token,
        "chatgptAccountId": creds.account_id.clone().unwrap_or_default(),
        "chatgptPlanType": creds.plan_type,
    })
}

pub fn refresh_result(creds: &AgentCredentials) -> Value {
    json!({
        "accessToken": creds.token,
        "chatgptAccountId": creds.account_id.clone().unwrap_or_default(),
        "chatgptPlanType": creds.plan_type,
    })
}
