use corra_proto::*;
use serde_json::{Value, json};

use super::State;

pub(super) struct Tool {
    pub(super) kind: String,
    pub(super) raw: String,
    pub(super) name: String,
    pub(super) input: Value,
    pub(super) output: String,
    pub(super) subagent: Option<Subagent>,
}

pub(super) fn tool_name(kind: &str, call: &Value) -> String {
    match kind {
        "execute" => "Bash".into(),
        "read" => "Read".into(),
        "edit" => "Edit".into(),
        "delete" => "Delete".into(),
        "move" => "Move".into(),
        "search" => "Grep".into(),
        "fetch" => "WebFetch".into(),
        "think" => "Think".into(),
        "switch_mode" => "SwitchMode".into(),
        _ => call["title"]
            .as_str()
            .filter(|t| !t.is_empty())
            .map_or_else(|| "Tool".into(), canonical_tool_name),
    }
}

pub(super) fn tool_input(kind: &str, call: &Value) -> Value {
    let mut input = object_or_empty(&call["rawInput"]);
    let title = call["title"]
        .as_str()
        .filter(|t| !t.is_empty() && Some(*t) != call["name"].as_str());
    if let Some(t) = title {
        input["title"] = json!(t);
    }
    let loc_path = call["locations"][0]["path"]
        .as_str()
        .filter(|p| !p.is_empty());
    if let Some(p) = loc_path {
        input["path"] = json!(p);
    }
    match kind {
        "execute" => {
            let cmd = input["command"]
                .as_str()
                .or_else(|| input["CommandLine"].as_str())
                .or(title)
                .map(String::from);
            if let Some(c) = cmd {
                if let Some(t) = title
                    && t != c
                    && input["description"].is_null()
                {
                    input["description"] = json!(t);
                }
                input["command"] = json!(c);
            }
        }
        "read" | "edit" | "delete" | "move" => {
            let fp = input["file_path"]
                .as_str()
                .or(loc_path)
                .or_else(|| input["path"].as_str())
                .or_else(|| input["Path"].as_str())
                .or_else(|| input["AbsolutePath"].as_str())
                .or_else(|| input["TargetFile"].as_str())
                .or(title)
                .map(String::from);
            if let Some(fp) = fp {
                input["file_path"] = json!(fp);
            }
            if input["old_string"].is_null()
                && let Some(old) = input["TargetContent"].as_str().map(String::from)
            {
                input["old_string"] = json!(old);
            }
            if input["new_string"].is_null()
                && let Some(new) = input["ReplacementContent"].as_str().map(String::from)
            {
                input["new_string"] = json!(new);
            }
        }
        "search" => {
            let pat = input["pattern"]
                .as_str()
                .or_else(|| input["query"].as_str())
                .or_else(|| input["Query"].as_str())
                .or(title)
                .map(String::from);
            if let Some(pat) = pat {
                input["pattern"] = json!(pat);
            }
        }
        "fetch" => {
            let url = input["url"]
                .as_str()
                .or_else(|| input["Url"].as_str())
                .or(title)
                .map(String::from);
            if let Some(url) = url {
                input["url"] = json!(url);
            }
        }
        _ => {}
    }
    let ended = matches!(call["status"].as_str(), Some("completed" | "failed"));
    if input["description"].is_null() && !ended {
        let body = output_text(call);
        if !body.is_empty() && Some(body.as_str()) != title {
            input["description"] = json!(body);
        }
    }
    input
}

pub(super) fn output_text(update: &Value) -> String {
    let mut out = vec![];
    for c in update["content"].as_array().into_iter().flatten() {
        match c["type"].as_str() {
            Some("content") => {
                if let Some(t) = c["content"]["text"].as_str() {
                    out.push(t.to_string());
                }
            }
            Some("diff") => out.push(format!(
                "Changed {}",
                c["path"].as_str().unwrap_or("a file")
            )),
            _ => {}
        }
    }
    if out.is_empty()
        && let Some(raw) = update.get("rawOutput").filter(|v| !v.is_null())
    {
        out.push(raw.as_str().map_or_else(|| raw.to_string(), String::from));
    }
    out.join("\n")
}

pub(super) fn tool_view(st: &State, kind: &str, u: &Value) -> (String, Value, Option<Subagent>) {
    let raw = &u["rawInput"];
    if let (Some(server), Some(tool)) = (raw["server"].as_str(), raw["tool"].as_str()) {
        let args = raw
            .get("arguments")
            .filter(|a| a.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        return (mcp_tool_name(server, tool), args, None);
    }
    let named = u["name"].as_str().filter(|n| !n.is_empty());
    let input = || object_or_empty(raw);
    if let Some(n) = named
        && let Some(sub) = st.agent.subagent(n, raw)
    {
        let mut input = input();
        input["description"] = json!(sub.description);
        input["prompt"] = json!(sub.prompt);
        return ("Agent".into(), input, Some(sub));
    }
    let renamed = |raw: &str| {
        let c = canonical_tool_name(raw);
        (c != raw.trim() && c.contains('.')).then_some(c)
    };
    let mcp = named
        .and_then(renamed)
        .or_else(|| renamed(u["title"].as_str().unwrap_or_default()))
        .or_else(|| {
            let n = named?;
            st.servers.iter().find_map(|s| {
                n.strip_prefix(s.as_str())?
                    .strip_prefix('_')
                    .map(|t| mcp_tool_name(s, t))
            })
        });
    if let Some(name) = mcp {
        return (name, input(), None);
    }
    (tool_name(kind, u), tool_input(kind, u), None)
}

pub(super) fn object_or_empty(v: &Value) -> Value {
    if v.is_object() { v.clone() } else { json!({}) }
}
