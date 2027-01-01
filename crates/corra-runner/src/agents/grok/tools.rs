use std::time::Duration;

use corra_proto::Subagent;
use serde_json::{Map, Value, json};

const OTHER: &str = "Other";

fn standard(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "execute" => "execute",
        "write" | "edit" => "edit",
        "read" => "read",
        "search" => "search",
        "delete" => "delete",
        "web_fetch" => "fetch",
        _ => return None,
    })
}

fn known(name: &str) -> Option<&'static str> {
    Some(match name {
        "glob" => "Glob",
        "search_tool" => "ToolSearch",
        "CreatePlan" => "ExitPlanMode",
        "Execute" => "Script",
        "get_command_or_subagent_output" => "ManageCommands",
        "kill_command_or_subagent" => "TaskStop",
        "ListMcpResources" => "ListResources",
        "FetchMcpResource" => "ReadResource",
        "web_search" => "WebSearch",
        _ => return None,
    })
}

fn split_glob(asked: &str) -> (Option<&str>, &str) {
    let special = asked.find(['*', '?', '[', '{']).unwrap_or(asked.len());
    match asked[..special].rfind('/') {
        Some(at) => (Some(&asked[..at]), &asked[at + 1..]),
        None => (None, asked),
    }
}

pub fn wait_of(name: &str, input: &Value) -> Option<Duration> {
    let waits = name == "get_command_or_subagent_output"
        && input["task_ids"]
            .as_array()
            .is_some_and(|ids| ids.iter().all(|id| id == ""));
    let ms = input["timeout_ms"].as_u64().filter(|_| waits)?;
    Some(Duration::from_millis(ms))
}

pub fn translate(u: &mut Value) -> bool {
    let mut about = u["_meta"]["x.ai/tool"].clone();
    if about.is_null()
        && let Some(name) = u["title"].as_str().filter(|n| known(n).is_some())
    {
        about = json!({ "name": name });
    }
    let waits = wait_of(about["name"].as_str().unwrap_or_default(), &u["rawInput"]);
    if let Some(name) = about["name"].as_str() {
        u["name"] = json!(name);
        let kind = about["kind"].as_str().unwrap_or_default();
        match standard(kind) {
            Some(kind) => {
                u["kind"] = json!(kind);
                u["title"] = Value::Null;
            }
            None => {
                u["title"] = match known(name).or(about["label"].as_str()) {
                    Some(label) => json!(label),
                    None => u["title"].take(),
                };
            }
        }
    }
    if let Some(input) = u["rawInput"].as_object_mut() {
        input.remove("variant");
        if about["name"] == "glob"
            && let Some(asked) = input.remove("target_directory")
        {
            let (path, pattern) = split_glob(asked.as_str().unwrap_or_default());
            input.insert("pattern".into(), json!(pattern));
            if let Some(path) = path {
                input.insert("path".into(), json!(path));
            }
        }
        for (theirs, ours) in [("target_file", "file_path"), ("glob_pattern", "pattern")] {
            if let Some(v) = input.remove(theirs) {
                input.insert(ours.into(), v);
            }
        }
    }
    if let Some(wait) = waits {
        u["title"] = json!("Wait");
        u["rawInput"]["seconds"] = json!(wait.as_secs_f64());
    }
    let ended = matches!(u["status"].as_str(), Some("completed" | "failed"));
    let raw = u["rawOutput"].take();
    if let Some(content) = u["content"].as_array_mut() {
        content.retain(|c| c["type"] == "diff" || (ended && c["content"]["type"] == "text"));
    }
    if ended && u["content"].as_array().is_none_or(|c| c.is_empty()) {
        let (text, pictures) = pictures(&output(&raw));
        let parts = std::iter::once(json!({ "type": "text", "text": text })).chain(pictures);
        u["content"] = parts
            .map(|p| json!({ "type": "content", "content": p }))
            .collect();
    }
    if ended && let Some(broke) = broke(&raw) {
        u["status"] = json!("failed");
        if let Some(Value::String(said)) = u.pointer_mut("/content/0/content/text") {
            *said = format!("{}\n{broke}", said.trim_end()).trim_start().into();
        }
    }
    ended
}

fn pictures(said: &str) -> (String, Vec<Value>) {
    let (mut text, mut pictures) = (vec![], vec![]);
    for line in said.split('\n') {
        let data = line
            .strip_prefix("data:")
            .and_then(|l| l.split_once(";base64,"))
            .filter(|(kind, _)| kind.starts_with("image/"));
        match data {
            Some((kind, data)) => {
                pictures.push(json!({ "type": "image", "mimeType": kind, "data": data }));
            }
            None => text.push(line),
        }
    }
    (text.join("\n"), pictures)
}

fn broke(raw: &Value) -> Option<String> {
    if raw["type"] != "Bash" {
        return None;
    }
    if raw["timed_out"] == true {
        return Some("It ran out of time.".into());
    }
    if let Some(signal) = raw["signal"].as_str() {
        return Some(format!("Stopped by {signal}."));
    }
    let code = raw["exit_code"].as_i64().filter(|c| *c != 0)?;
    Some(format!("Exit code: {code}"))
}

fn found(raw: &Value) -> String {
    let files = raw["file_matches"].as_array().into_iter().flatten();
    let lines: Vec<String> = files
        .flat_map(|f| {
            let path = f["path"].as_str().unwrap_or_default();
            let matches = f["matches"].as_array().into_iter().flatten();
            matches.map(move |m| format!("{path}:{}:{}", m["line_number"], text(&m["content"])))
        })
        .collect();
    if lines.is_empty() {
        bytes(&raw["stdout"])
    } else {
        lines.join("\n")
    }
}

fn bytes(raw: &Value) -> String {
    let bytes = raw.as_array().into_iter().flatten();
    let bytes: Vec<u8> = bytes.filter_map(|b| b.as_u64()?.try_into().ok()).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn output(raw: &Value) -> String {
    match raw["type"].as_str() {
        Some("MCP") => {
            let said = raw["output"].as_object().and_then(|o| o.values().next());
            said.map(text).unwrap_or_default()
        }
        Some("Text") => text(&raw["text"]),
        Some("ListDir") => text(&raw["Content"]["content"]),
        Some("GrepSearch") => found(raw),
        Some("SearchReplace") => text(&raw["EditsApplied"]["tool_output_for_prompt"]),
        _ => text(&raw["content"]),
    }
}

fn text(v: &Value) -> String {
    match v.as_str() {
        Some(said) => said.to_string(),
        None if v.is_null() => String::new(),
        None => v.to_string(),
    }
}

pub fn mcp_call(name: &str, input: &Value) -> Option<(String, Value)> {
    if name != "use_tool" {
        return None;
    }
    let (server, tool) = input["tool_name"].as_str()?.split_once("__")?;
    let args = &input["tool_input"];
    let args = if args.is_object() {
        args.clone()
    } else {
        json!({})
    };
    Some((corra_proto::mcp_tool_name(server, tool), args))
}

pub fn subagent(name: &str, input: &Value) -> Option<Subagent> {
    if name != "spawn_subagent" {
        return None;
    }
    let said = |k: &str| {
        input[k]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(String::from)
    };
    Some(Subagent {
        description: said("description").unwrap_or_else(|| "Subagent".into()),
        prompt: said("prompt").unwrap_or_default(),
        kind: said("subagent_type"),
        model: said("model"),
        effort: None,
        background: false,
        session: None,
    })
}

pub fn sent_to_background(u: &Value) -> Option<String> {
    let said = u["content"][0]["content"]["text"].as_str()?;
    let rest = said.strip_prefix("Subagent started in background.")?;
    let id = rest.split_once("subagent_id: ")?.1;
    id.split_whitespace().next().map(String::from)
}

fn asked(q: &Value) -> &str {
    q["question"].as_str().unwrap_or_default()
}

pub fn form(questions: &[Value]) -> Value {
    let mut fields = Map::new();
    for (n, q) in questions.iter().enumerate() {
        let options: Vec<Value> = q["options"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|o| json!({ "const": o["label"], "title": o["label"], "description": o["description"] }))
            .collect();
        let field = if q["multiSelect"] == true {
            json!({ "type": "array", "description": asked(q), "items": { "anyOf": options } })
        } else {
            json!({ "type": "string", "description": asked(q), "oneOf": options })
        };
        fields.insert(format!("q{n}"), field);
        fields.insert(format!("q{n}_other"), json!({ "type": "string" }));
    }
    json!({ "type": "object", "properties": fields })
}

pub fn answers(questions: &[Value], said: &Value) -> Value {
    if said["action"] != "accept" {
        return json!({ "outcome": "cancelled" });
    }
    let (mut answers, mut notes) = (Map::new(), Map::new());
    for (n, q) in questions.iter().enumerate() {
        let picked = &said["content"][format!("q{n}")];
        let many = picked.as_array().cloned();
        let one = || picked.as_str().map(|label| json!(label));
        let mut labels = many.unwrap_or_else(|| one().into_iter().collect());
        if let Some(typed) = said["content"][format!("q{n}_other")].as_str() {
            labels.push(json!(OTHER));
            notes.insert(asked(q).into(), json!({ "notes": typed }));
        }
        if !labels.is_empty() {
            answers.insert(asked(q).into(), json!(labels));
        }
    }
    json!({ "outcome": "accepted", "answers": answers, "annotations": notes })
}

pub fn plan_text(plan: &str) -> &str {
    let rest = plan
        .strip_prefix("---\n")
        .and_then(|p| p.split_once("\n---\n"));
    rest.map_or(plan, |(_, plan)| plan).trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ended(name: &str, kind: &str, input: Value, raw: Value, content: Value) -> Value {
        let mut u = json!({
            "_meta": { "x.ai/tool": { "kind": kind, "label": "Theirs", "name": name } },
            "kind": "other",
            "rawInput": input,
            "rawOutput": raw,
            "content": content,
            "status": "completed",
            "title": "Theirs",
        });
        assert!(translate(&mut u));
        u
    }

    fn said(u: &Value) -> &Value {
        &u["content"][0]["content"]["text"]
    }

    #[test]
    fn what_a_search_found_shows_from_the_fields_grok_puts_it_in() {
        let search = |raw: Value| ended("grep", "search", json!({}), raw, Value::Null);
        let lines = search(
            json!({ "type": "GrepSearch", "stdout": [], "file_matches": [{ "path": "/p/a.txt", "matches": [{ "content": "two", "line_number": 2 }, { "content": "two!", "line_number": 9 }] }] }),
        );
        assert_eq!(said(&lines), "/p/a.txt:2:two\n/p/a.txt:9:two!");
        let names = search(
            json!({ "type": "GrepSearch", "file_matches": [], "stdout": [46, 47, 97, 46, 116, 120, 116] }),
        );
        assert_eq!(said(&names), "./a.txt");

        let listed = ended(
            "glob",
            "list",
            json!({ "target_directory": "/p/src/**/*.txt" }),
            json!({ "type": "ListDir", "Content": { "absolute_root_path": "/p/src", "content": "a.txt\nb.txt" } }),
            Value::Null,
        );
        assert_eq!(listed["title"], "Glob");
        assert_eq!(
            listed["rawInput"],
            json!({ "path": "/p/src", "pattern": "**/*.txt" })
        );
        assert_eq!(said(&listed), "a.txt\nb.txt");
    }

    #[test]
    fn a_command_that_broke_shows_as_failed_though_grok_calls_it_completed() {
        let ran = |more: Value, text: &str| {
            let mut raw =
                json!({ "type": "Bash", "exit_code": 0, "signal": null, "timed_out": false });
            raw.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            let content =
                json!([{ "type": "content", "content": { "type": "text", "text": text } }]);
            ended("run_terminal_command", "execute", json!({}), raw, content)
        };
        let fine = ran(json!({}), "fine\n");
        assert_eq!(
            (&fine["status"], said(&fine)),
            (&json!("completed"), &json!("fine\n"))
        );
        let broke = ran(json!({ "exit_code": 4 }), "out\nerr\n");
        assert_eq!(
            (&broke["status"], said(&broke)),
            (&json!("failed"), &json!("out\nerr\nExit code: 4"))
        );
        let silent = ran(json!({ "exit_code": 3 }), "");
        assert_eq!(said(&silent), "Exit code: 3");
        let killed = ran(json!({ "exit_code": null, "signal": "SIGKILL" }), "");
        assert_eq!(
            (&killed["status"], said(&killed)),
            (&json!("failed"), &json!("Stopped by SIGKILL."))
        );
    }

    #[test]
    fn a_picture_in_an_mcp_answer_leaves_its_text() {
        let u = ended(
            "use_tool",
            "use_tool",
            json!({ "tool_name": "shots__take_screenshot", "tool_input": {} }),
            json!({ "type": "MCP", "output": { "OkayOutput": "The page.\ndata:image/png;base64,iVBORw0K" } }),
            Value::Null,
        );
        assert_eq!(said(&u), "The page.");
        assert_eq!(
            u["content"][1]["content"],
            json!({ "type": "image", "mimeType": "image/png", "data": "iVBORw0K" })
        );
    }

    #[test]
    fn waiting_for_nothing_in_particular_is_a_wait() {
        let asked = |ids: Value| {
            let mut u = json!({
                "rawInput": { "task_ids": ids, "timeout_ms": 60000 },
                "sessionUpdate": "tool_call",
                "title": "get_command_or_subagent_output",
            });
            translate(&mut u);
            let waits = wait_of(u["name"].as_str().unwrap(), &u["rawInput"]);
            (u["title"].clone(), waits.map(|w| w.as_secs()))
        };
        assert_eq!(asked(json!([""])), (json!("Wait"), Some(60)));
        assert_eq!(asked(json!(["call_2"])), (json!("ManageCommands"), None));
    }
}
