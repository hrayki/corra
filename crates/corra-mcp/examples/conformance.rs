use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use corra_mcp::model::{JsonObject, Tool};
use corra_mcp::{
    Answer, Auth, Caller, Client, Error, Identity, Login, LoginStore, Machine, MachineKey, Offers,
    Options, PastedClient, Protocol, Question, SigningKey,
};
use serde_json::{Map, Value, json};

const DOCUMENT: &str = "https://conformance-test.local/client-metadata.json";
const MOST_SIGN_INS: usize = 2;

#[derive(Default)]
struct Memory(Mutex<Option<Login>>);

#[async_trait]
impl LoginStore for Memory {
    async fn load(&self) -> Result<Option<Login>, String> {
        Ok(self.0.lock().map_err(|e| e.to_string())?.clone())
    }

    async fn save(&self, login: &Login) -> Result<(), String> {
        *self.0.lock().map_err(|e| e.to_string())? = Some(login.clone());
        Ok(())
    }
}

struct Person;

#[async_trait]
impl Caller for Person {
    fn whose(&self) -> Option<String> {
        Some("the suite".to_string())
    }

    async fn ask(&self, question: Question) -> Answer {
        let Question::Form { schema, .. } = question else {
            return Answer::Accept(Map::new());
        };
        let fields = schema["properties"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let filled = fields.into_iter().filter_map(|(name, field)| {
            let value = field
                .get("default")
                .cloned()
                .or_else(|| match field["type"].as_str() {
                    Some("boolean") => Some(json!(true)),
                    Some("string") => Some(json!("test")),
                    Some("number" | "integer") => Some(json!(1)),
                    _ => None,
                })?;
            Some((name, value))
        });
        Answer::Accept(filled.collect())
    }
}

fn arguments(tool: &Tool) -> JsonObject {
    let schema = Value::Object(tool.input_schema.as_ref().clone());
    let required = schema["required"].as_array().cloned().unwrap_or_default();
    required
        .iter()
        .filter_map(Value::as_str)
        .map(|name| {
            let value = match schema["properties"][name]["type"].as_str() {
                Some("number" | "integer") => json!(1),
                Some("boolean") => json!(true),
                _ => json!("test"),
            };
            (name.to_string(), value)
        })
        .collect()
}

async fn sign_in(client: &Client, context: &Value) -> Result<()> {
    let text = |name: &str| context[name].as_str().map(String::from);
    let identity = Identity {
        name: "conformance-client".to_string(),
        redirect: "http://localhost:3000/callback".to_string(),
        home: None,
        document: Some(DOCUMENT.to_string()),
        client: text("client_id").map(|id| PastedClient {
            id,
            secret: text("client_secret"),
        }),
    };
    let started = client.start_sign_in(&identity).await?;
    let browser = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let page = browser.get(&started.url).send().await?;
    let back = page
        .headers()
        .get("location")
        .and_then(|l| l.to_str().ok())
        .context("the sign-in page led nowhere")?;
    client.finish_sign_in(started.pending, back).await?;
    Ok(())
}

async fn use_every_tool(client: &Client, context: &Value, scenario: &str) -> Result<()> {
    let tools = client.tools().await?.items;
    if scenario == "json-schema-2020-12-preservation" {
        let kept = tools.iter().find(|t| t.name == "json_schema_2020_12_tool");
        let schema = &kept.context("the tool isn't listed")?.input_schema;
        let echoed = json!({ "schema": schema.as_ref() });
        let echoed = echoed.as_object().cloned().unwrap_or_default();
        client
            .call_tool("json_schema_echo", echoed, Arc::new(Person))
            .await?;
        return Ok(());
    }
    if let Some(calls) = context["toolCalls"].as_array() {
        for call in calls {
            let name = call["name"].as_str().unwrap_or_default();
            let arguments = call["arguments"].as_object().cloned().unwrap_or_default();
            client.call_tool(name, arguments, Arc::new(Person)).await?;
        }
        return Ok(());
    }
    for tool in &tools {
        let called = client
            .call_tool(&tool.name, arguments(tool), Arc::new(Person))
            .await;
        if let Err(error) = called {
            if matches!(error, Error::SignInNeeded | Error::MoreScopes(_)) {
                return Err(error.into());
            }
            eprintln!("{}: {error}", tool.name);
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let server = std::env::args().next_back().context("name a server")?;
    let scenario = std::env::var("MCP_CONFORMANCE_SCENARIO").unwrap_or_default();
    let version = std::env::var("MCP_CONFORMANCE_PROTOCOL_VERSION").ok();
    let context = std::env::var("MCP_CONFORMANCE_CONTEXT").unwrap_or_default();
    let context: Value = serde_json::from_str(&context).unwrap_or_default();
    let auth = match context["client_id"].as_str() {
        Some(id) if scenario.starts_with("auth/client-credentials") => Auth::Machine(Machine {
            client_id: id.to_string(),
            key: match context["private_key_pem"].as_str() {
                Some(pem) => MachineKey::Signed {
                    key: SigningKey::Es256(pem.to_string()),
                    key_id: None,
                },
                None => MachineKey::Secret(
                    context["client_secret"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                ),
            },
            scopes: Vec::new(),
        }),
        _ if scenario.starts_with("auth/") => Auth::SignIn(Arc::new(Memory::default())),
        _ => Auth::None,
    };
    let client = Client::new(Options {
        known: version
            .filter(|v| v.as_str() < "2026-07-28" && std::env::var_os("PROBE").is_none())
            .map(Protocol::Handshake),
        offers: Offers {
            questions: true,
            apps: false,
        },
        ..Options::new(server, auth)
    })?;
    for _ in 0..=MOST_SIGN_INS {
        match use_every_tool(&client, &context, &scenario).await {
            Ok(()) => return Ok(()),
            Err(error) => match error.downcast_ref::<Error>() {
                Some(Error::SignInNeeded | Error::MoreScopes(_)) => {
                    sign_in(&client, &context).await?;
                }
                _ => return Err(error),
            },
        }
    }
    bail!("the server never had enough")
}
