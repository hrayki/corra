use std::collections::BTreeSet;

use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};

use super::{Reach, find_project, find_thread, text, tool};
use crate::hub::HubRef;
use crate::hub::mcp::{McpChange, NewMcp};

const SETTINGS: &str = "Settings › Accounts › MCP servers";

pub(super) fn defs() -> Vec<ToolDef> {
    let server = json!({ "type": "string", "description": "A saved MCP server's name." });
    vec![
        tool(
            "mcp.list",
            "List the MCP servers saved in Settings: state, and the projects, managers and threads that have each. With server, one server's tools too: whether each only reads, and whether it's on. Tokens and sign-ins can't be read.",
            json!({ "server": server }),
            &[],
        ),
        tool(
            "mcp.save",
            "Save a new MCP server, or change a saved one. It reaches nobody until mcp.give. Where it needs a sign-in in the browser, only the user can give that; the answer says so.",
            json!({
                "server": { "type": "string", "description": "The saved server to change. Leave out to add one." },
                "url": { "type": "string", "description": "Like https://mcp.example.com/mcp; required for a new one. Keys in it after the ? are kept secret and shown as [hidden]. Another host than before drops its token or sign-in." },
                "name": { "type": "string", "description": "Short, lowercase: agents see its tools under it. Defaults to one made from the address." },
                "file": { "type": "string", "description": "A file on this machine that holds the server's token, like the one secret.request returns. Never write the token in the chat." },
                "header": { "type": "string", "description": "The header the token goes in, as it is, like X-API-Key. Defaults to Authorization with Bearer." },
                "tools_off": { "type": "array", "items": { "type": "string" }, "description": "The tools nobody can use; replaces the old list." }
            }),
            &[],
        ),
        tool(
            "mcp.give",
            "Give a saved MCP server to a project, so all its threads have it, or to one thread or manager; or take it away. It holds from their next message on.",
            json!({
                "server": server,
                "project": { "type": "string" },
                "thread": { "type": "string", "description": "A thread's or manager's id, or its last 6 or more characters." },
                "given": { "type": "boolean", "description": "False to take it away." }
            }),
            &["server"],
        ),
        tool(
            "mcp.remove",
            "Remove a saved MCP server with its token or sign-in, from everyone who has it.",
            json!({ "server": server }),
            &["server"],
        ),
    ]
}

pub(super) async fn run(
    hub: &HubRef,
    caller: &Thread,
    action: &str,
    input: &Value,
) -> Result<Value> {
    match action {
        "mcp.list" => list(hub, input).await,
        "mcp.save" => save(hub, caller, input).await,
        "mcp.give" => give(hub, caller, input).await,
        "mcp.remove" => {
            let s = find(hub, &text(input, "server")?).await?;
            hub.remove_mcp(s.id).await?;
            Ok(json!({ "removed": s.name }))
        }
        _ => bail!("unknown tool {action}"),
    }
}

pub(super) async fn find(hub: &HubRef, name: &str) -> Result<McpServerInfo> {
    let all = hub.mcp_infos().await?;
    let names: Vec<String> = all.iter().map(|s| s.name.clone()).collect();
    let mut all = all.into_iter();
    all.find(|s| s.name.eq_ignore_ascii_case(name.trim()) || s.id.to_string() == name)
        .ok_or_else(|| {
            if names.is_empty() {
                return anyhow!("no MCP servers are saved yet; mcp.save adds one");
            }
            anyhow!(
                "no MCP server is named {name}; there are: {}",
                names.join(", ")
            )
        })
}

fn state_line(s: &McpServerInfo) -> String {
    match &s.state {
        McpState::Fine => match &s.wants_more {
            Some(more) => format!(
                "fine, but some calls want a permission its sign-in doesn't have: {}; the user can sign in again under {SETTINGS}",
                more.scopes.join(" ")
            ),
            None => "fine".to_string(),
        },
        McpState::SignIn { .. } => {
            format!("waits for the user to sign in under {SETTINGS}")
        }
        McpState::Token { .. } => "needs a new token".to_string(),
        McpState::Client { issuer, .. } => {
            format!("waits for the user to add a client ID from {issuer} under {SETTINGS}")
        }
        McpState::Away { why, .. } => format!("doesn't answer: {why}"),
    }
}

async fn shown(hub: &HubRef, s: &McpServerInfo, whole: bool) -> Result<Value> {
    let homes = hub.homes().await?;
    let mut projects = vec![];
    for id in &s.projects {
        projects.extend(hub.db().project(*id).await?.map(|p| p.name));
    }
    let (mut managers, mut threads) = (vec![], vec![]);
    for id in &s.threads {
        let Some(t) = hub.db().thread(*id).await? else {
            continue;
        };
        let list = if homes.contains(&t.project) {
            &mut managers
        } else {
            &mut threads
        };
        list.push(json!({ "thread": t.id, "title": t.title }));
    }
    let mut out = json!({
        "server": s.name,
        "url": s.url,
        "state": state_line(s),
        "projects": projects,
        "managers": managers,
        "threads": threads,
        "tools": s.tools.len(),
    });
    if whole {
        out["tools"] = json!(
            s.tools
                .iter()
                .map(|t| json!({ "name": t.name, "about": t.about, "only_reads": t.reads, "on": t.on }))
                .collect::<Vec<_>>()
        );
    }
    Ok(out)
}

async fn list(hub: &HubRef, input: &Value) -> Result<Value> {
    if let Some(name) = input["server"].as_str() {
        return shown(hub, &find(hub, name).await?, true).await;
    }
    let mut out = vec![];
    for s in hub.mcp_infos().await? {
        out.push(shown(hub, &s, false).await?);
    }
    Ok(json!(out))
}

async fn key_in(hub: &HubRef, caller: &Thread, input: &Value) -> Result<Option<McpKey>> {
    let header = input["header"].as_str();
    let Some(file) = input["file"].as_str() else {
        if header.is_some() {
            bail!("header goes with file, the path of a file that holds the token");
        }
        return Ok(None);
    };
    let token = crate::own::value_in_file(hub, caller, file).await?;
    Ok(Some(match header {
        Some(name) => McpKey::Header {
            name: name.to_string(),
            value: token,
        },
        None => McpKey::Token { token },
    }))
}

async fn add(
    hub: &HubRef,
    key: Option<McpKey>,
    name: Option<String>,
    url: String,
) -> Result<McpServerInfo> {
    let (key, name) = if let (Some(key), Some(name)) = (&key, &name) {
        (key.clone(), name.clone())
    } else {
        let found = hub.look_mcp(Some(url.clone()), None).await?;
        let key = match (key, found.needs) {
            (Some(key), _) => key,
            (None, McpNeeds::Nothing) => McpKey::None,
            (None, McpNeeds::SignIn | McpNeeds::Client) => McpKey::Browser { client: None },
            (None, McpNeeds::Token) => bail!(
                "this server wants a token: get it with secret.request and give its path as file"
            ),
        };
        (key, name.unwrap_or(found.name))
    };
    hub.add_mcp(NewMcp { url, name, key }).await
}

async fn save(hub: &HubRef, caller: &Thread, input: &Value) -> Result<Value> {
    let given = |name: &str| input[name].as_str().map(String::from);
    let key = key_in(hub, caller, input).await?;
    let (name, url) = (given("name"), given("url"));
    let s = match input["server"].as_str() {
        Some(server) => {
            let s = find(hub, server).await?;
            if name.is_none() && url.is_none() && key.is_none() {
                s
            } else {
                hub.change_mcp(s.id, McpChange { name, url, key }).await?
            }
        }
        None => {
            let url = url.ok_or_else(|| {
                anyhow!("url is required for a new server; to change one, name it in server")
            })?;
            add(hub, key, name, url).await?
        }
    };
    if let Some(off) = input["tools_off"].as_array() {
        switch_off(hub, &s, off).await?;
    }
    let s = hub.mcp_info(s.id).await?;
    shown(hub, &s, true).await
}

async fn switch_off(hub: &HubRef, s: &McpServerInfo, off: &[Value]) -> Result<()> {
    let off: BTreeSet<&str> = off.iter().filter_map(Value::as_str).collect();
    let there = |name: &str| s.tools.iter().any(|t| t.name == name);
    let unknown: Vec<&str> = off.iter().copied().filter(|n| !there(n)).collect();
    if !unknown.is_empty() {
        bail!(
            "{} is saved, but it has no tool {}, so none was switched",
            s.name,
            unknown.join(" or ")
        );
    }
    for t in &s.tools {
        let on = !off.contains(t.name.as_str());
        if on != t.on {
            hub.switch_mcp_tool(s.id, t.name.clone(), on).await?;
        }
    }
    Ok(())
}

async fn give(hub: &HubRef, caller: &Thread, input: &Value) -> Result<Value> {
    let s = find(hub, &text(input, "server")?).await?;
    let given = input["given"].as_bool().unwrap_or(true);
    let to = match (input["project"].as_str(), input["thread"].as_str()) {
        (Some(name), None) => McpHolder::Project(find_project(hub, name).await?.id),
        (None, Some(key)) => {
            let from = hub.project_of(caller).await?;
            McpHolder::Thread(
                find_thread(hub, key, caller, &from, Reach::Control)
                    .await?
                    .id,
            )
        }
        _ => bail!("say who it's for: a project or a thread"),
    };
    hub.give_mcp(s.id, to, given).await?;
    shown(hub, &hub.mcp_info(s.id).await?, false).await
}
