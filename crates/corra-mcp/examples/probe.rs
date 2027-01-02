use std::sync::Arc;

use anyhow::{Context, Result};
use corra_mcp::model::JsonObject;
use corra_mcp::{App, Auth, Client, Offers, Options, app_of};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let mut said = std::env::args().skip(1);
    let url = said.next().context("name a server")?;
    let auth = match std::env::var("MCP_TOKEN") {
        Ok(token) => Auth::token(&token),
        Err(_) => Auth::None,
    };
    let client = Client::new(Options {
        offers: Offers {
            questions: false,
            apps: true,
        },
        ..Options::new(url, auth)
    })?;
    let server = client.server().await?;
    let about = server
        .about
        .as_ref()
        .map(|about| format!("{} {}", about.name, about.version));
    println!("{:?}: {}", server.protocol, about.unwrap_or_default());
    println!(
        "instructions: {} characters",
        server.instructions.unwrap_or_default().len()
    );
    let tools = client.tools().await?;
    println!("tools, fresh for {:?}:", tools.fresh_for);
    for tool in &tools.items {
        let app = app_of(tool)
            .map(|uri| format!(" with {uri}"))
            .unwrap_or_default();
        println!("  {}{app}", tool.name);
    }
    println!("prompts: {}", client.prompts().await?.items.len());
    println!("resources: {}", client.resources().await?.items.len());
    println!(
        "templates: {}",
        client.resource_templates().await?.items.len()
    );
    let apps = tools.items.iter().filter_map(app_of);
    for uri in apps.collect::<std::collections::BTreeSet<_>>() {
        let App { html, settings, .. } = client.app(&uri).await?;
        println!(
            "{uri}: {} characters, {}",
            html.len(),
            settings.content_security_policy()
        );
    }
    if let Some(tool) = said.next() {
        let arguments: JsonObject = serde_json::from_str(&said.next().unwrap_or("{}".into()))?;
        let answer = client.call_tool(&tool, arguments, Arc::new(())).await?;
        println!("{}", serde_json::to_string_pretty(&answer)?);
    }
    Ok(())
}
