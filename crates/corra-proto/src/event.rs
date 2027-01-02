use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(feature = "ts")]
use ts_rs::TS;

use crate::{AgentSettings, InputPart, ThreadId};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct FoldRange {
    pub from_seq: i64,
    pub to_seq: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct FoldBlock {
    pub turn: String,
    pub at: u32,
    pub steps: u32,
    #[serde(default)]
    pub tools: Vec<String>,
    pub ranges: Vec<FoldRange>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct StoredEvent {
    pub seq: i64,
    pub ts: i64,
    #[serde(flatten)]
    pub event: Event,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum Event {
    Session {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        model: Option<String>,
        cwd: String,
        tools: Vec<String>,
        slash_commands: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        permission_mode: Option<String>,
        models: Vec<crate::Choice>,
        efforts: Vec<crate::Choice>,
        modes: Vec<crate::Choice>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        harness: Option<Box<crate::HarnessInfo>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        version: Option<String>,
    },
    TurnStarted {
        turn: String,
        input: Vec<InputPart>,
        settings: AgentSettings,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        cause: Option<String>,
    },
    ItemStarted {
        turn: String,
        item: Item,
    },
    ItemCompleted {
        turn: String,
        item: Item,
    },
    Request {
        id: String,
        turn: String,
        request: AgentRequest,
    },
    RequestResolved {
        id: String,
        response: RequestResponse,
    },
    TurnCompleted {
        turn: String,
        outcome: TurnOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        usage: Option<Usage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        anchor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        resets_at: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        session_lost: bool,
    },
    SettingsChanged {
        settings: AgentSettings,
    },
    Checkpoint {
        turn: String,
        repos: Vec<RepoCheckpoint>,
    },
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        context: Option<ContextUse>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        background: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        agents: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        working: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        commands: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        work: Option<Vec<BackgroundWork>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        starting: Option<String>,
    },
    Compacted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        trigger: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        pre_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        duration_ms: Option<u64>,
    },
    Notice {
        level: NoticeLevel,
        text: String,
    },
    Unread {
        item: String,
    },
}

impl Event {
    pub fn is_transient(&self) -> bool {
        matches!(self, Event::Status { .. })
    }

    pub fn message(&self) -> Option<&str> {
        if let Event::TurnStarted {
            turn, cause: None, ..
        } = self
        {
            return Some(turn);
        }
        let Event::ItemCompleted { item, .. } = self else {
            return None;
        };
        let ItemBody::UserMessage { .. } = item.body else {
            return None;
        };
        item.id
            .strip_suffix(":input")
            .filter(|_| item.parent.is_none())
    }

    pub fn work(work: Vec<BackgroundWork>) -> Event {
        let agents = work.iter().map(|w| w.id.clone()).collect();
        let working = work.iter().filter(|w| w.kind == WorkKind::Agent).count() as u32;
        let commands = work.iter().filter(|w| w.kind == WorkKind::Command).count() as u32;
        Event::Status {
            context: None,
            background: None,
            agents: Some(agents),
            working: Some(working),
            commands: Some(commands),
            work: Some(work),
            starting: None,
        }
    }

    pub fn starting(doing: impl Into<String>) -> Event {
        Event::Status {
            context: None,
            background: None,
            agents: None,
            working: None,
            commands: None,
            work: None,
            starting: Some(doing.into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum WorkKind {
    Agent,
    Command,
    Wait,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct BackgroundWork {
    pub id: String,
    pub kind: WorkKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub until: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Subagent {
    pub description: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub effort: Option<String>,
    pub background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub session: Option<String>,
}

impl Subagent {
    pub fn of_agent_call(name: &str, input: &Value) -> Option<Self> {
        if name != "Agent" && name != "Task" {
            return None;
        }
        let s = |k: &str| {
            input[k]
                .as_str()
                .filter(|v| !v.is_empty())
                .map(String::from)
        };
        Some(Subagent {
            description: s("description").unwrap_or_else(|| "Agent".into()),
            prompt: s("prompt").unwrap_or_default(),
            kind: s("subagent_type"),
            model: s("model"),
            effort: s("effort"),
            background: input["run_in_background"] == true,
            session: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ModelUsage {
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub reasoning_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct RepoCheckpoint {
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub before: Option<String>,
    pub after: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub branch: Option<String>,
    pub files: Vec<FileChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct FileChange {
    pub path: String,
    pub added: u32,
    pub removed: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum TurnOutcome {
    Completed,
    Interrupted,
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub reasoning_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelUsage>,
}

impl Usage {
    pub fn of_model(&self, model: String) -> ModelUsage {
        ModelUsage {
            model,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            cost_usd: self.cost_usd,
            reasoning_tokens: self.reasoning_tokens,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ContextUse {
    pub used_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub window_tokens: Option<u64>,
}

impl Event {
    pub fn hold_images(
        &self,
        held: &mut crate::images::HeldImages,
        limits: &crate::images::ImageLimits,
    ) {
        let Event::ItemCompleted { item, .. } = self else {
            return;
        };
        if let ItemBody::Compaction { error: None, .. } = item.body {
            held.compacted();
            return;
        }
        let images = self.images();
        if let ItemBody::UserMessage { .. } = item.body {
            held.message(&images, limits);
            return;
        }
        for image in images {
            held.add(image, limits);
        }
    }

    pub(crate) fn shown_as_download(&mut self) {
        let Event::ItemCompleted { item, .. } = self else {
            return;
        };
        if let ItemBody::Shown { file, title } = &item.body {
            item.body = ItemBody::Download {
                path: file.path.clone().unwrap_or_default(),
                name: file.name.clone().unwrap_or_default(),
                dir: false,
                size: Some(file.size),
                label: title.clone(),
            };
        }
    }

    pub(crate) fn said_mut(&mut self) -> Option<&mut Vec<InputPart>> {
        if let Event::TurnStarted { input, .. } = self {
            Some(input)
        } else if let Event::ItemStarted { item, .. } | Event::ItemCompleted { item, .. } = self
            && let ItemBody::UserMessage { content } = &mut item.body
        {
            Some(content)
        } else {
            None
        }
    }

    pub fn blobs(&self) -> Vec<(String, u64)> {
        let shown = if let Event::ItemCompleted { item, .. } = self
            && let ItemBody::Shown { file, .. } = &item.body
        {
            file.blobs()
        } else {
            vec![]
        };
        self.sent_blobs().into_iter().chain(shown).collect()
    }

    pub fn sent_blobs(&self) -> Vec<(String, u64)> {
        let (images, files) = (self.images(), self.files());
        let all = images.into_iter().chain(files);
        all.flat_map(|i| i.blobs()).collect()
    }

    fn files(&self) -> Vec<&crate::images::ImageRef> {
        let (Event::ItemStarted { item, .. } | Event::ItemCompleted { item, .. }) = self else {
            return vec![];
        };
        if let ItemBody::App { page } = &item.body {
            return page.result.iter().chain([&page.html]).collect();
        }
        if let ItemBody::ToolCall {
            output: Some(output),
            ..
        } = &item.body
        {
            return output.parts.iter().filter_map(|p| p.file()).collect();
        }
        vec![]
    }

    pub fn images(&self) -> Vec<&crate::images::ImageRef> {
        self.parts()
            .into_iter()
            .filter_map(|p| match p {
                InputPart::StoredImage(i) => Some(i),
                InputPart::Dictated
                | InputPart::Sender { .. }
                | InputPart::Text { .. }
                | InputPart::File { .. } => None,
            })
            .collect()
    }

    pub fn parts(&self) -> Vec<&InputPart> {
        if let Event::TurnStarted { input, .. } = self {
            return input.iter().collect();
        }
        let (Event::ItemStarted { item, .. } | Event::ItemCompleted { item, .. }) = self else {
            return vec![];
        };
        match &item.body {
            ItemBody::UserMessage { content } => content.iter().collect(),
            ItemBody::ToolCall { output, .. } => {
                output.iter().flat_map(|o| o.images.iter()).collect()
            }
            ItemBody::AgentMessage { .. }
            | ItemBody::Reasoning { .. }
            | ItemBody::Todos { .. }
            | ItemBody::TaskResult { .. }
            | ItemBody::AgentInfo { .. }
            | ItemBody::Compaction { .. }
            | ItemBody::Download { .. }
            | ItemBody::Shown { .. }
            | ItemBody::App { .. } => vec![],
        }
    }

    pub fn parts_mut(&mut self) -> Vec<&mut InputPart> {
        if let Event::TurnStarted { input, .. } = self {
            return input.iter_mut().collect();
        }
        let (Event::ItemStarted { item, .. } | Event::ItemCompleted { item, .. }) = self else {
            return vec![];
        };
        match &mut item.body {
            ItemBody::UserMessage { content } => content.iter_mut().collect(),
            ItemBody::ToolCall { output, .. } => output
                .iter_mut()
                .flat_map(|o| o.images.iter_mut())
                .collect(),
            ItemBody::AgentMessage { .. }
            | ItemBody::Reasoning { .. }
            | ItemBody::Todos { .. }
            | ItemBody::TaskResult { .. }
            | ItemBody::AgentInfo { .. }
            | ItemBody::Compaction { .. }
            | ItemBody::Download { .. }
            | ItemBody::Shown { .. }
            | ItemBody::App { .. } => vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Item {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub parent: Option<String>,
    #[serde(flatten)]
    pub body: ItemBody,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(tag = "type", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum ItemBody {
    UserMessage {
        content: Vec<InputPart>,
    },
    AgentMessage {
        text: String,
    },
    Reasoning {
        text: String,
    },
    ToolCall {
        name: String,
        input: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        output: Option<ToolOutput>,
        status: ToolStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        subagent: Option<Box<Subagent>>,
    },
    Todos {
        todos: Vec<Todo>,
    },
    TaskResult {
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        summary: Option<String>,
        text: String,
    },
    AgentInfo {
        background: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        tool_uses: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        duration_ms: Option<u64>,
    },
    Compaction {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        trigger: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        pre_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        post_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        duration_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        error: Option<String>,
    },
    Download {
        path: String,
        name: String,
        dir: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        size: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        label: Option<String>,
    },
    Shown {
        file: Box<crate::images::ImageRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        title: Option<String>,
    },
    App {
        page: Box<crate::mcp::AppPage>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ToolOutput {
    pub text: String,
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<InputPart>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional, as = "Option<Vec<crate::mcp::ToolPart>>"))]
    pub parts: Vec<crate::mcp::ToolPart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub deferred: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum ToolStatus {
    Running,
    Completed,
    Failed,
    Denied,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Todo {
    pub content: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub active_form: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(tag = "type", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum AgentRequest {
    ToolApproval {
        tool: String,
        input: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        tool_call: Option<String>,
        #[serde(default)]
        for_session: bool,
    },
    Question {
        questions: Vec<Question>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        form: Option<Box<AskedForm>>,
    },
    PlanApproval {
        plan: String,
    },
    HubAction {
        action: String,
        input: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Question {
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub header: Option<String>,
    pub options: Vec<QuestionOption>,
    pub multi_select: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
    pub options_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct AskedForm {
    pub server: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub url: Option<String>,
    pub fields: Vec<AskedField>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct AskedField {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub about: Option<String>,
    pub kind: AskedKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional, as = "Option<Vec<AskedOption>>"))]
    pub options: Vec<AskedOption>,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional, as = "Option<Vec<String>>"))]
    pub default: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub max: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum AskedKind {
    Text,
    Number,
    WholeNumber,
    Email,
    Link,
    Date,
    DateTime,
    YesNo,
    One,
    Many,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct AskedOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub about: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(tag = "type", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum RequestResponse {
    Allow {
        always: bool,
    },
    Deny {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        message: Option<String>,
    },
    Answers {
        answers: Vec<Vec<String>>,
    },
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(tag = "type", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum Delta {
    Text { text: String },
    Reasoning { text: String },
    ToolInput { json: String },
    Progress { now: crate::mcp::Progress },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct LiveDelta {
    pub thread: ThreadId,
    pub turn: String,
    pub item: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub parent: Option<String>,
    pub delta: Delta,
}
