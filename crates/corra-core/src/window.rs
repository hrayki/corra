use std::collections::HashSet;

use corra_proto::*;

const SLIM_OUTPUT_BYTES: usize = 256;
const SLIM_INPUT_BYTES: usize = 256;
const RUNNING_INPUT_BYTES: usize = 2048;
const SLIM_FIELD_BYTES: usize = 200;
const SUMMARY_INPUT_KEYS: &[&str] = &[
    "file_path",
    "path",
    "Path",
    "AbsolutePath",
    "TargetFile",
    "notebook_path",
    "command",
    "CommandLine",
    "pattern",
    "query",
    "Query",
    "description",
    "title",
    "url",
    "Url",
    "urls",
    "glob",
    "name",
    "subagent_type",
    "Role",
    "subject",
    "taskId",
    "status",
    "skill",
    "instructions",
    "prompt",
    "message",
    "id",
];

fn keep_tool_verbatim(name: &str) -> bool {
    matches!(
        name,
        "Agent"
            | "Task"
            | "invoke_subagent"
            | "corra.threads_start"
            | "corra.files_download"
            | "AskUserQuestion"
    )
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

fn slim_tool_input(input: &mut serde_json::Value, limit: usize) -> bool {
    let serialized_len = serde_json::to_string(input).map(|s| s.len()).unwrap_or(0);
    if serialized_len <= limit {
        return false;
    }
    if let serde_json::Value::Object(map) = input {
        let mut slim = serde_json::Map::new();
        for &key in SUMMARY_INPUT_KEYS {
            if let Some(v) = map.get(key) {
                let kept = if let serde_json::Value::String(s) = v {
                    serde_json::Value::String(truncate_utf8(s, SLIM_FIELD_BYTES))
                } else {
                    v.clone()
                };
                slim.insert(key.to_string(), kept);
            }
        }
        *map = slim;
    } else {
        *input = serde_json::Value::Null;
    }
    true
}

fn mark_deferred(output: &mut Option<ToolOutput>) {
    match output {
        Some(out) => out.deferred = Some(true),
        None => {
            *output = Some(ToolOutput {
                text: String::new(),
                is_error: false,
                images: vec![],
                deferred: Some(true),
            });
        }
    }
}

fn slim_tool_call(name: &str, input: &mut serde_json::Value, output: &mut Option<ToolOutput>) {
    if keep_tool_verbatim(name) {
        return;
    }
    let trimmed_input = slim_tool_input(input, SLIM_INPUT_BYTES);
    let heavy_output = output
        .as_ref()
        .is_some_and(|o| o.text.len() > SLIM_OUTPUT_BYTES || !o.images.is_empty());
    if !trimmed_input && !heavy_output {
        return;
    }
    if heavy_output && let Some(out) = output {
        out.text.clear();
        out.images.clear();
    }
    mark_deferred(output);
}

fn stub_item_body(body: &mut ItemBody) {
    match body {
        ItemBody::ToolCall {
            name: _,
            input,
            output,
            status,
            subagent,
        } => {
            *input = serde_json::Value::Null;
            *output = None;
            *status = ToolStatus::Running;
            *subagent = None;
        }
        ItemBody::AgentMessage { text } | ItemBody::Reasoning { text } => text.clear(),
        ItemBody::Todos { todos } => todos.clear(),
        ItemBody::TaskResult {
            status: _,
            summary,
            text,
        } => {
            *summary = None;
            text.clear();
        }
        ItemBody::UserMessage { .. }
        | ItemBody::AgentInfo { .. }
        | ItemBody::Compaction { .. }
        | ItemBody::Download { .. } => {}
    }
}

pub fn slim_events(events: &mut [StoredEvent]) {
    let completed: HashSet<String> = events
        .iter()
        .filter_map(|ev| {
            if let Event::ItemCompleted { item, .. } = &ev.event {
                Some(item.id.clone())
            } else {
                None
            }
        })
        .collect();
    for ev in events.iter_mut() {
        if let Event::ItemStarted { item, .. } = &mut ev.event {
            if completed.contains(&item.id) {
                stub_item_body(&mut item.body);
            } else if let ItemBody::ToolCall {
                name,
                input,
                output,
                ..
            } = &mut item.body
                && !keep_tool_verbatim(name)
                && slim_tool_input(input, RUNNING_INPUT_BYTES)
            {
                mark_deferred(output);
            }
        } else if let Event::ItemCompleted { item, .. } = &mut ev.event
            && let ItemBody::ToolCall {
                name,
                input,
                output,
                ..
            } = &mut item.body
        {
            slim_tool_call(name, input, output);
        }
    }
}
