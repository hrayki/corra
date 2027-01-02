use std::path::Path;

use corra_proto::*;
use serde_json::{Value, json};

use crate::agents::acp::{ASKED, SCRIPT};
use crate::agents::mcp;

#[derive(Clone)]
pub(super) struct Tool {
    pub(super) raw: String,
    pub(super) name: String,
    pub(super) input: Value,
    pub(super) subagent: Option<Subagent>,
    pub(super) turn: String,
    pub(super) called: bool,
}

fn object(v: &Value) -> Value {
    if v.is_object() { v.clone() } else { json!({}) }
}

fn renamed(input: &mut Value, names: &[(&str, &str)]) {
    for (theirs, ours) in names {
        if input[*ours].is_null()
            && let Some(v) = input.get(*theirs).cloned()
        {
            input[*ours] = v;
        }
    }
}

pub(super) fn view(folder: &Path, tool: &str, input: &Value) -> (String, Value) {
    let mut input = object(input);
    let file: &[(&str, &str)] = &[
        ("path", "file_path"),
        ("oldString", "old_string"),
        ("newString", "new_string"),
    ];
    let name = match tool {
        "shell" | "bash" => "Bash",
        "read" => {
            renamed(&mut input, file);
            "Read"
        }
        "edit" | "patch" => {
            renamed(&mut input, file);
            "Edit"
        }
        "write" => {
            renamed(&mut input, file);
            "Write"
        }
        "glob" => "Glob",
        "grep" => "Grep",
        "webfetch" => "WebFetch",
        "websearch" => "WebSearch",
        "fetch" => "WebFetch",
        "search" => "ToolSearch",
        "skill" => {
            renamed(&mut input, &[("id", "skill"), ("name", "skill")]);
            "Skill"
        }
        "question" => ASKED,
        "execute" => SCRIPT,
        "subagent" => "Agent",
        "opencode.list_mcp_resources" | "opencode_list_mcp_resources" => "ListResources",
        "opencode.read_mcp_resource" | "opencode_read_mcp_resource" => "ReadResource",
        other => return (outside(other), input),
    };
    if let Some(path) = input["file_path"].as_str() {
        input["file_path"] = json!(folder.join(path).to_string_lossy());
    }
    (name.to_string(), input)
}

fn outside(tool: &str) -> String {
    match tool
        .strip_prefix(mcp::SERVER)
        .and_then(|t| t.strip_prefix('_'))
    {
        Some(t) => mcp_tool_name(mcp::SERVER, t),
        None => canonical_tool_name(tool),
    }
}

pub(super) fn subagent(input: &Value) -> Subagent {
    let s = |k: &str| {
        let text = input[k].as_str().map(str::trim).filter(|v| !v.is_empty());
        text.map(String::from)
    };
    Subagent {
        description: s("description").unwrap_or_else(|| "Subagent".into()),
        prompt: s("prompt").unwrap_or_default(),
        kind: s("agent"),
        model: s("model"),
        effort: None,
        background: true,
        session: None,
    }
}

pub(super) fn add_changes(folder: &Path, input: &mut Value, metadata: &Value) {
    let changes: Vec<Value> = metadata["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| change(folder, f))
        .collect();
    if !changes.is_empty() {
        input["changes"] = json!(changes);
    }
}

fn change(folder: &Path, file: &Value) -> Option<Value> {
    let path = folder.join(file["file"].as_str()?);
    let patch = file["patch"].as_str().unwrap_or_default();
    let hunks = match patch.find("@@") {
        Some(at) => &patch[at..],
        None => "",
    };
    let side = |sign: char| -> String {
        let lines = hunks.lines().filter(|l| !l.starts_with("@@"));
        lines
            .filter_map(|l| l.strip_prefix(sign))
            .map(|l| format!("{l}\n"))
            .collect()
    };
    let (kind, diff) = match file["status"].as_str() {
        Some("added") => ("add", side('+')),
        Some("deleted") => ("delete", side('-')),
        _ => ("update", hunks.to_string()),
    };
    Some(json!({ "path": path.to_string_lossy(), "kind": { "type": kind }, "diff": diff }))
}

pub(super) fn broke(metadata: &Value) -> bool {
    metadata["exit"].as_f64().is_some_and(|code| code != 0.0)
}

pub(super) fn text_of(content: &Value) -> String {
    let parts = content.as_array().into_iter().flatten();
    let said: Vec<&str> = parts.filter_map(|p| p["text"].as_str()).collect();
    said.join("\n")
}

pub(super) struct Call {
    pub(super) name: String,
    pub(super) input: Value,
    pub(super) failed: bool,
    pub(super) kid: Option<String>,
}

pub(super) fn calls(folder: &Path, metadata: &Value) -> Vec<Call> {
    let calls = metadata["toolCalls"].as_array().into_iter().flatten();
    calls
        .filter_map(|c| {
            let (name, input) = view(folder, c["tool"].as_str()?, &c["input"]);
            Some(Call {
                name,
                input,
                failed: c["status"] != "completed" || broke(&c["metadata"]),
                kid: c["metadata"]["sessionID"].as_str().map(String::from),
            })
        })
        .collect()
}

pub(super) fn as_events(part: &Value) -> Vec<(&'static str, Value)> {
    let state = &part["state"];
    let (id, name) = (&part["id"], &part["name"]);
    let mut out = vec![
        (
            "session.tool.input.started",
            json!({ "id": id, "name": name }),
        ),
        (
            "session.tool.called",
            json!({ "id": id, "input": state["input"] }),
        ),
    ];
    out.push((
        "session.tool.progress",
        json!({ "id": id, "metadata": state["metadata"] }),
    ));
    let ended = json!({
        "id": id,
        "content": state["content"],
        "metadata": state["metadata"],
        "error": state["error"],
    });
    match state["status"].as_str() {
        Some("completed") => out.push(("session.tool.success", ended)),
        Some("error") => out.push(("session.tool.failed", ended)),
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_patch_from_opencode_shows_as_the_change_it_makes() {
        let head = "Index: a\n===\n--- a\n+++ a\n";
        let files = json!({ "files": [
            { "file": "new.txt", "status": "added", "patch": format!("{head}@@ -0,0 +1,2 @@\n+one\n+two\n") },
            { "file": "a.rs", "status": "modified", "patch": format!("{head}@@ -1,2 +1,2 @@\n one\n-two\n+2\n") },
            { "file": "old", "status": "deleted", "patch": format!("{head}@@ -1,1 +0,0 @@\n-gone\n") },
        ] });
        let mut input = json!({});
        add_changes(Path::new("/w"), &mut input, &files);
        assert_eq!(
            input["changes"],
            json!([
                { "path": "/w/new.txt", "kind": { "type": "add" }, "diff": "one\ntwo\n" },
                { "path": "/w/a.rs", "kind": { "type": "update" }, "diff": "@@ -1,2 +1,2 @@\n one\n-two\n+2\n" },
                { "path": "/w/old", "kind": { "type": "delete" }, "diff": "gone\n" },
            ])
        );
    }

    #[test]
    fn corra_s_own_tools_keep_their_name_wherever_opencode_calls_them() {
        let named = |tool: &str| view(Path::new("/w"), tool, &json!({})).0;
        assert_eq!(named("corra_threads_list"), "corra.threads_list");
        assert_eq!(named("corra.threads_list"), "corra.threads_list");
        assert_eq!(named("linear_get_issue"), "linear_get_issue");
    }
}
