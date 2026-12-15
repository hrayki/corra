use std::collections::HashSet;

use anyhow::Result;
use corra_proto::reply::History;
use corra_proto::*;

use crate::hub::Hub;

pub const TAIL_MAX_EVENTS: i64 = 600;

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

fn turn_outcome_name(o: TurnOutcome) -> &'static str {
    match o {
        TurnOutcome::Completed => "completed",
        TurnOutcome::Interrupted => "interrupted",
        TurnOutcome::Failed => "failed",
    }
}

fn notice_level_name(l: NoticeLevel) -> &'static str {
    match l {
        NoticeLevel::Info => "info",
        NoticeLevel::Warning => "warning",
        NoticeLevel::Error => "error",
    }
}

pub fn event_tag(ev: &StoredEvent) -> String {
    let ts = ev.ts;
    match &ev.event {
        Event::Session { session_id, .. } => format!("{ts}:session:{session_id}"),
        Event::TurnStarted { turn, .. } => format!("{ts}:turn_started:{turn}"),
        Event::ItemStarted { turn, item } => format!("{ts}:item_started:{turn}:{}", item.id),
        Event::ItemCompleted { turn, item } => format!("{ts}:item_completed:{turn}:{}", item.id),
        Event::Request { id, turn, .. } => format!("{ts}:request:{turn}:{id}"),
        Event::RequestResolved { id, .. } => format!("{ts}:request_resolved:{id}"),
        Event::TurnCompleted { turn, outcome, .. } => {
            format!("{ts}:turn_completed:{turn}:{}", turn_outcome_name(*outcome))
        }
        Event::SettingsChanged { .. } => format!("{ts}:settings_changed"),
        Event::Checkpoint { turn, .. } => format!("{ts}:checkpoint:{turn}"),
        Event::Status { .. } => format!("{ts}:status"),
        Event::Compacted { trigger, .. } => {
            format!("{ts}:compacted:{}", trigger.as_deref().unwrap_or(""))
        }
        Event::Notice { level, text } => {
            let head: String = text.chars().take(32).collect();
            format!("{ts}:notice:{}:{head}", notice_level_name(*level))
        }
        Event::Unread { item } => format!("{ts}:unread:{item}"),
    }
}

impl Hub {
    fn tail_bounds(
        starts: &[i64],
        end_seq: i64,
        turns: usize,
        max_events: Option<i64>,
    ) -> (i64, bool) {
        if starts.is_empty() || turns == 0 {
            return (0, false);
        }
        if let Some(cap) = max_events {
            let mut keep = 1;
            while keep < starts.len() && keep < turns {
                if end_seq.saturating_sub(starts[keep]) + 1 > cap {
                    return (starts[keep - 1], true);
                }
                keep += 1;
            }
            if starts.len() > keep {
                return (starts[keep - 1], true);
            }
            return (0, false);
        }
        match starts.get(turns) {
            Some(_) => (starts[turns - 1], true),
            None => (0, false),
        }
    }

    pub async fn history_before(
        &self,
        thread: ThreadId,
        before: i64,
        turns: i64,
    ) -> Result<History> {
        self.history_window(thread, before, turns, None).await
    }

    pub(crate) async fn history_window(
        &self,
        thread: ThreadId,
        before: i64,
        turns: i64,
        max_events: Option<i64>,
    ) -> Result<History> {
        self.images_ready(thread).await?;
        let starts = self
            .db
            .turn_starts_before(thread, before, turns + 1)
            .await?;
        let end_seq = if before == i64::MAX {
            self.db
                .thread(thread)
                .await?
                .map(|t| t.last_seq)
                .unwrap_or(0)
        } else {
            before.saturating_sub(1)
        };
        let (from, earlier) =
            Self::tail_bounds(&starts, end_seq, turns.max(0) as usize, max_events);
        self.load_window(thread, from, before, earlier).await
    }

    pub async fn tail_window_if_needed(
        &self,
        thread: ThreadId,
        after: i64,
        last: i64,
        turns: i64,
    ) -> Result<Option<History>> {
        if after > 0 && after >= last {
            return Ok(None);
        }
        let starts = self
            .db
            .turn_starts_before(thread, i64::MAX, turns + 1)
            .await?;
        let (from, earlier) =
            Self::tail_bounds(&starts, last, turns.max(0) as usize, Some(TAIL_MAX_EVENTS));
        if after > 0 && (!earlier || after >= from - 1) {
            return Ok(None);
        }
        Ok(Some(
            self.load_window(thread, from, i64::MAX, earlier).await?,
        ))
    }

    async fn load_window(
        &self,
        thread: ThreadId,
        from: i64,
        before: i64,
        earlier: bool,
    ) -> Result<History> {
        let mut events = self.db.events_between(thread, from, before).await?;
        if earlier
            && before == i64::MAX
            && let Some(s) = self.db.last_of_kind_before(thread, "session", from).await?
        {
            events.insert(0, s);
        }
        Ok(History {
            events,
            from_seq: from,
            earlier,
        })
    }
}
