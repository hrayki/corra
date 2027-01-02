use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::mcp::{MCP_SERVERS, McpError, Progress};
use crate::reply::FoundSession;
use crate::settings::BYPASS_EVERYTHING;
use crate::{
    AgentAvailability, AgentKind, AgentSettings, AgentUsage, Delta, Event, InputPart, Machine,
    MachineId, MachineInfo, Project, ProjectId, REACHES_GITHUB, RELEASED_RUNNER_API,
    RequestResponse, SharedSession, StartSpec, Thread, ThreadId, ThreadStatus, UpdateWait,
    WORK_API,
};

pub const MAX_MESSAGE: usize = 64 << 20;
pub const HUB_PING_INTERVAL: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MachineSetup {
    pub project: crate::ProjectId,
    pub name: String,
    pub cwd: String,
    pub repos: Vec<crate::Repo>,
    pub script: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub script_held: bool,
    pub env: Vec<(String, String)>,
    pub skills: Option<Vec<Skill>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Skill {
    pub name: String,
    pub files: Vec<SkillFileRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillFileRef {
    pub path: String,
    pub sha256: String,
    pub size: u64,
    pub executable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum RunnerMsg {
    TunnelOpen {
        id: String,
        port: u16,
    },
    TunnelData {
        id: String,
        data: String,
    },
    TunnelTook {
        id: String,
        bytes: u64,
    },
    TunnelClose {
        id: String,
    },
    PhoneVideo {
        width: u32,
        height: u32,
    },
    PhoneFrame {
        data: String,
        config: bool,
        key: bool,
    },
    Hello {
        protocol: u32,
        info: MachineInfo,
        threads: Vec<RunningThread>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        waiting: Vec<WaitingCall>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unsaved: Vec<ThreadId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fresh: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        copy: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        terms: Vec<String>,
    },
    Event {
        thread: ThreadId,
        seq: i64,
        ts: i64,
        event: Event,
    },
    Delta {
        thread: ThreadId,
        turn: String,
        item: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
        delta: Delta,
    },
    ThreadStatus {
        thread: ThreadId,
        status: ThreadStatus,
    },
    Status {
        thread: ThreadId,
        status: Value,
    },
    AgentUsage {
        usage: AgentUsage,
    },
    Agents {
        agents: Vec<AgentAvailability>,
    },
    TermOutput {
        term: String,
        data: String,
    },
    TermExit {
        term: String,
    },
    ThreadEnded {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Took {
        delivery: String,
    },
    DiskFull {
        thread: ThreadId,
    },
    Titled {
        thread: ThreadId,
        title: String,
    },
    Saved {
        thread: ThreadId,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Reply {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ok: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        err: Option<String>,
    },
    Call {
        id: u64,
        thread: ThreadId,
        #[serde(default)]
        turn: String,
        action: String,
        input: Value,
    },
    McpCall {
        id: u64,
        thread: ThreadId,
        #[serde(default)]
        turn: String,
        server: String,
        method: String,
        params: Value,
    },
    McpCancel {
        id: u64,
    },
    AgentToken {
        id: u64,
        agent: AgentKind,
        #[serde(default)]
        force_refresh: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
    },
    SyncLocalThread {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
        title: String,
        agent: AgentKind,
        cwd: String,
        settings: AgentSettings,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        created_at: i64,
        updated_at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned_at: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        settled_at: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hidden_at: Option<i64>,
    },
    Pull {
        after: i64,
    },
    Fetch {
        thread: ThreadId,
        after: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_ts: Option<i64>,
    },
    Change {
        id: String,
        at: String,
        change: CopyChange,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum CopyItem {
    Thread {
        n: i64,
        thread: Thread,
        clocks: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_at: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_ts: Option<i64>,
    },
    ThreadGone {
        n: i64,
        thread: ThreadId,
    },
    ThreadOut {
        n: i64,
        thread: ThreadId,
    },
    Project {
        n: i64,
        project: Project,
    },
    ProjectGone {
        n: i64,
        project: ProjectId,
    },
    Machine {
        n: i64,
        machine: Machine,
    },
    MachineGone {
        n: i64,
        machine: MachineId,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopiedEvent {
    pub seq: i64,
    pub ts: i64,
    #[serde(flatten)]
    pub event: Event,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_seq: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum CopyChange {
    Update {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        settled: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hidden: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        settings: Option<AgentSettings>,
    },
    Delete {
        thread: ThreadId,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitingCall {
    pub id: u64,
    pub thread: ThreadId,
    pub request: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunningThread {
    pub thread: ThreadId,
    pub last_seq: i64,
    pub status: ThreadStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commands: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalSession {
    pub thread: ThreadId,
    pub agent: AgentKind,
    pub cwd: String,
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum HubMsg {
    TunnelOpen {
        id: String,
        port: u16,
    },
    TunnelData {
        id: String,
        data: String,
    },
    TunnelTook {
        id: String,
        bytes: u64,
    },
    TunnelClose {
        id: String,
    },
    PhoneInput {
        input: crate::PhoneInput,
    },
    PhoneStop,
    Welcome {
        machine: crate::MachineId,
        acks: Vec<(ThreadId, i64)>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runner: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_token: Option<String>,
        #[serde(default)]
        managed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        github: Option<GhSignIn>,
        #[serde(default)]
        access: Vec<String>,
    },
    Shared {
        shared: SharedSession,
    },
    Ack {
        thread: ThreadId,
        seq: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hub_seq: Option<i64>,
    },
    Pulled {
        items: Vec<CopyItem>,
        last: i64,
        more: bool,
    },
    Fetched {
        thread: ThreadId,
        start: i64,
        events: Vec<CopiedEvent>,
        last_seq: i64,
        more: bool,
    },
    Changed {
        n: i64,
    },
    ChangeDone {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    SaveSessions {
        sessions: Vec<LocalSession>,
    },
    Prompt {
        spec: Box<StartSpec>,
        input: Vec<InputPart>,
        delivery: String,
    },
    Interrupt {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<String>,
    },
    StopTask {
        thread: ThreadId,
        tool: String,
    },
    SignIn {
        thread: ThreadId,
        request: String,
        code: String,
    },
    Respond {
        thread: ThreadId,
        request: String,
        response: RequestResponse,
    },
    Settings {
        thread: ThreadId,
        settings: AgentSettings,
    },
    Stop {
        thread: ThreadId,
    },
    CleanupUploads {
        thread: ThreadId,
    },
    TermInput {
        term: String,
        data: String,
    },
    TermResize {
        term: String,
        cols: u16,
        rows: u16,
    },
    TermClose {
        term: String,
    },
    Request {
        id: u64,
        body: RunnerRequest,
    },
    CallResult {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ok: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        err: Option<String>,
    },
    CallWaits {
        id: u64,
        request: String,
    },
    McpProgress {
        id: u64,
        now: Progress,
    },
    McpResult {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ok: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        err: Option<McpError>,
    },
    Github {
        sign_in: GhSignIn,
    },
    AgentToken {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at: Option<i64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GhSignIn {
    Given(GithubAccount),
    Withheld { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubAccount {
    pub login: String,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentEnv {
    pub agent: AgentKind,
    #[serde(flatten)]
    pub launch: AgentLaunch,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLaunch {
    #[serde(default)]
    pub env: Vec<(String, String)>,
    #[serde(default)]
    pub telemetry: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RunnerRequest {
    ListDir {
        path: String,
    },
    ReadFile {
        path: String,
        max_bytes: u64,
    },
    StatFile {
        path: String,
    },
    StreamFile {
        transfer: String,
        path: String,
    },
    ReceiveUpload {
        transfer: String,
        thread: ThreadId,
        name: String,
    },
    Git {
        cwd: String,
        args: Vec<String>,
    },
    Names {
        cwd: String,
    },
    Prepare {
        setup: Box<MachineSetup>,
        force: bool,
    },
    Rewind {
        cwd: String,
        thread: ThreadId,
        turn: String,
        #[serde(default)]
        turns: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<AgentKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    },
    TermOpen {
        term: String,
        cwd: String,
        cols: u16,
        rows: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<crate::ProjectId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        github_sign_in: bool,
    },
    TermAttach {
        term: String,
    },
    Secret {
        thread: ThreadId,
        name: String,
        value: String,
    },
    Phone {
        action: crate::PhoneOp,
    },
    Changes {
        cwd: String,
    },
    WorktreeAdd {
        cwd: String,
        name: String,
        branch: String,
    },
    WorktreeRemove {
        cwd: String,
        dest: String,
        branch: String,
        delete_branch: bool,
        force: bool,
    },
    WorktreeClean {
        dest: String,
    },
    WorkSummary {
        cwd: String,
    },
    Unpushed {
        root: String,
    },
    Folders {
        path: String,
    },
    AgentSessions {
        agents: Vec<AgentEnv>,
    },
    BringSession {
        thread: ThreadId,
        session: FoundSession,
        elsewhere: bool,
        #[serde(flatten)]
        launch: AgentLaunch,
    },
    Stop {
        thread: ThreadId,
    },
    AgentUsage {
        agent: AgentKind,
    },
    UpdateRunner,
    CheckAgents,
    UpdateAgent {
        agent: AgentKind,
    },
    AgentModels {
        agent: AgentKind,
        #[serde(flatten)]
        launch: AgentLaunch,
    },
    Title {
        agent: AgentKind,
        prompt: String,
        #[serde(flatten)]
        launch: AgentLaunch,
    },
    AgentSignIn {
        id: String,
        agent: AgentKind,
        #[serde(flatten)]
        launch: AgentLaunch,
    },
    AgentSignInCode {
        id: String,
        code: String,
    },
    AgentSignInStop {
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RunnerUpdateReply {
    UpToDate {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failed: Option<String>,
    },
    Updating,
    Waiting {
        on: UpdateWait,
    },
}

impl HubMsg {
    pub fn fit_runner(&mut self, api: u32) {
        if api < MCP_SERVERS {
            if let HubMsg::Prompt { spec, .. } = self {
                spec.mcp.clear();
            } else if let HubMsg::Fetched { events, .. } = self {
                for e in events {
                    e.event.without_pages();
                }
            }
        }
        if api < 13 {
            self.said_mut(|input| {
                for p in input {
                    if let Some(text) = p.sender_line() {
                        *p = InputPart::Text { text };
                    }
                }
            });
        }
        if let HubMsg::SaveSessions { sessions } = self {
            sessions.retain(|s| s.agent.since() <= api);
        } else if let HubMsg::Request {
            body: RunnerRequest::AgentSessions { agents },
            ..
        } = self
        {
            agents.retain(|a| a.agent.since() <= api);
        }
        if api < 11 {
            self.said_mut(|input| input.retain(|p| *p != InputPart::Dictated));
        }
        if api >= 8 {
            return;
        }
        if let HubMsg::Fetched { events, .. } = self {
            for e in events {
                e.event.shown_as_download();
            }
            return;
        }
        let settings = if let HubMsg::Prompt { spec, .. } = self {
            &mut spec.settings
        } else if let HubMsg::Settings { settings, .. } = self {
            settings
        } else {
            return;
        };
        if settings.permission_mode.as_deref() == Some(BYPASS_EVERYTHING) {
            settings.permission_mode = Some("bypassPermissions".into());
        }
    }

    fn said_mut(&mut self, change: impl Fn(&mut Vec<InputPart>)) {
        if let HubMsg::Prompt { input, .. } = self {
            change(input);
        } else if let HubMsg::Fetched { events, .. } = self {
            events
                .iter_mut()
                .filter_map(|e| e.event.said_mut())
                .for_each(change);
        }
    }

    pub fn to_wire(&self, api: u32) -> serde_json::Result<String> {
        let HubMsg::Pulled { items, .. } = self else {
            return serde_json::to_string(self);
        };
        if api >= crate::RUNNER_API {
            return serde_json::to_string(self);
        }
        let mut msg = serde_json::to_value(self)?;
        for (i, item) in items.iter().enumerate() {
            if let CopyItem::Project { .. } = item
                && let Some(Value::Object(o)) = msg.pointer_mut(&format!("/items/{i}/project"))
                && api < REACHES_GITHUB
            {
                o.insert("allow_main".into(), Value::Bool(false));
                if api < 10 {
                    o.insert("tools".into(), Value::Array(vec![]));
                    o.insert("packages".into(), Value::Array(vec![]));
                }
            }
        }
        crate::newer::without_newer_agents(&mut msg, api);
        serde_json::to_string(&msg)
    }

    pub fn since(&self) -> u32 {
        match self {
            HubMsg::TunnelOpen { .. }
            | HubMsg::TunnelData { .. }
            | HubMsg::TunnelClose { .. }
            | HubMsg::PhoneInput { .. }
            | HubMsg::PhoneStop
            | HubMsg::Welcome { .. }
            | HubMsg::Ack { .. }
            | HubMsg::Interrupt { .. }
            | HubMsg::StopTask { .. }
            | HubMsg::SignIn { .. }
            | HubMsg::Respond { .. }
            | HubMsg::Settings { .. }
            | HubMsg::Stop { .. }
            | HubMsg::TermInput { .. }
            | HubMsg::TermResize { .. }
            | HubMsg::TermClose { .. }
            | HubMsg::CallResult { .. } => 1,
            HubMsg::CallWaits { .. } | HubMsg::CleanupUploads { .. } => 2,
            HubMsg::SaveSessions { .. } | HubMsg::Github { .. } | HubMsg::AgentToken { .. } => 3,
            HubMsg::Pulled { .. }
            | HubMsg::Fetched { .. }
            | HubMsg::Changed { .. }
            | HubMsg::ChangeDone { .. } => 4,
            HubMsg::Prompt { spec, .. } => WORK_API.max(spec.agent.since()),
            HubMsg::Shared { .. } => 5,
            HubMsg::TunnelTook { .. } => 15,
            HubMsg::McpProgress { .. } | HubMsg::McpResult { .. } => MCP_SERVERS,
            HubMsg::Request { body, .. } => body.since(),
        }
    }
}

impl RunnerRequest {
    fn agent(&self) -> Option<AgentKind> {
        if let RunnerRequest::AgentUsage { agent }
        | RunnerRequest::UpdateAgent { agent }
        | RunnerRequest::AgentModels { agent, .. }
        | RunnerRequest::Title { agent, .. }
        | RunnerRequest::AgentSignIn { agent, .. } = self
        {
            return Some(*agent);
        }
        if let RunnerRequest::BringSession { session, .. } = self {
            return Some(session.agent);
        }
        if let RunnerRequest::Rewind { agent, .. } = self {
            return *agent;
        }
        None
    }

    pub fn since(&self) -> u32 {
        self.kind_since()
            .max(self.agent().map_or(RELEASED_RUNNER_API, |a| a.since()))
    }

    fn kind_since(&self) -> u32 {
        match self {
            RunnerRequest::ListDir { .. }
            | RunnerRequest::ReadFile { .. }
            | RunnerRequest::Git { .. }
            | RunnerRequest::TermOpen { .. }
            | RunnerRequest::TermAttach { .. }
            | RunnerRequest::Phone { .. }
            | RunnerRequest::Secret { .. }
            | RunnerRequest::Changes { .. }
            | RunnerRequest::Folders { .. }
            | RunnerRequest::UpdateRunner => 1,
            RunnerRequest::StatFile { .. }
            | RunnerRequest::StreamFile { .. }
            | RunnerRequest::ReceiveUpload { .. }
            | RunnerRequest::WorktreeAdd { .. }
            | RunnerRequest::WorktreeRemove { .. }
            | RunnerRequest::WorkSummary { .. }
            | RunnerRequest::Stop { .. }
            | RunnerRequest::AgentUsage { .. }
            | RunnerRequest::Title { .. } => 2,
            RunnerRequest::AgentSignIn { .. }
            | RunnerRequest::AgentSignInCode { .. }
            | RunnerRequest::AgentSignInStop { .. } => 4,
            RunnerRequest::Rewind { agent, .. } => agent.map_or(1, |a| a.harness().rewinds_since),
            RunnerRequest::Prepare { .. } => WORK_API,
            RunnerRequest::CheckAgents
            | RunnerRequest::UpdateAgent { .. }
            | RunnerRequest::AgentModels { .. } => 6,
            RunnerRequest::AgentSessions { .. }
            | RunnerRequest::BringSession { .. }
            | RunnerRequest::WorktreeClean { .. } => 9,
            RunnerRequest::Names { .. } => 11,
            RunnerRequest::Unpushed { .. } => 12,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentUpdate;

    #[test]
    fn an_older_runner_gets_the_bypass_mode_it_knows() {
        for (api, mode, told) in [
            (7, "bypassEverything", "bypassPermissions"),
            (8, "bypassEverything", "bypassEverything"),
            (7, "plan", "plan"),
        ] {
            let mut msg = HubMsg::Settings {
                thread: crate::new_id(),
                settings: AgentSettings {
                    permission_mode: Some(mode.into()),
                    ..Default::default()
                },
            };
            msg.fit_runner(api);
            let sent = serde_json::to_value(&msg).unwrap();
            assert_eq!(sent["settings"]["permission_mode"], told, "{api} {mode}");
        }
    }

    #[test]
    fn an_older_runner_gets_only_the_message_parts_it_can_read() {
        let input = vec![
            InputPart::Dictated,
            InputPart::Sender {
                thread: crate::new_id(),
                title: "Doors".into(),
                project: "house".into(),
            },
            InputPart::Text {
                text: "Open the door.".into(),
            },
        ];
        let started = crate::Event::TurnStarted {
            turn: "t".into(),
            input,
            settings: AgentSettings::default(),
            cause: None,
        };
        for (api, kept, names_sender) in [
            (5, false, false),
            (10, false, false),
            (11, true, false),
            (12, true, false),
            (13, true, true),
        ] {
            let mut msg = HubMsg::Fetched {
                thread: crate::new_id(),
                start: 1,
                events: vec![CopiedEvent {
                    seq: 1,
                    ts: 1,
                    event: started.clone(),
                    runner_seq: None,
                }],
                last_seq: 1,
                more: false,
            };
            msg.fit_runner(api);
            let sent = serde_json::to_string(&msg).unwrap();
            assert_eq!(sent.contains("dictated"), kept, "{api} {sent}");
            assert!(sent.contains("Open the door."));
            assert_eq!(sent.contains(r#""type":"sender""#), names_sender, "{api}");
            assert!(sent.contains("Doors"), "{api} {sent}");
        }
    }

    #[test]
    fn an_older_runner_still_reads_a_copied_project() {
        let project: crate::Project = serde_json::from_value(serde_json::json!({
            "id": crate::new_id(), "name": "p", "repos": [], "provider": "modal", "size": "",
            "settings": {}, "rules": "", "script": "", "env": [], "trusted": false, "created_at": 1
        }))
        .unwrap();
        let copied = HubMsg::Pulled {
            items: vec![CopyItem::Project { n: 1, project }],
            last: 1,
            more: false,
        };
        for (api, main, lists) in [(9, true, true), (16, true, false), (17, false, false)] {
            let sent: Value = serde_json::from_str(&copied.to_wire(api).unwrap()).unwrap();
            let p = &sent["items"][0]["project"];
            assert_eq!(p["allow_main"].is_boolean(), main, "{api}");
            assert_eq!(p["packages"].is_array(), lists, "{api}");
        }
    }

    #[test]
    fn an_older_hub_and_stored_machine_info_still_read() {
        let welcome: HubMsg = serde_json::from_str(
            r#"{"t":"welcome","machine":"01a223da-7d75-7006-b96f-623a0f665dee","acks":[]}"#,
        )
        .unwrap();
        assert!(matches!(welcome, HubMsg::Welcome { managed: false, .. }));

        let stored: MachineInfo = serde_json::from_str(
            r#"{"hostname":"h","os":"Ubuntu 24.04","cpus":1,"memory_mb":1024,"runner_version":"0.1.0","home":"/root","agents":[{"kind":"claude","version":"2.1.330 (Claude Code)"},{"kind":"antigravity"},{"kind":"claude","version":"2.1.330","update":{"state":"failed","to":"2.1.332","error":"no space left"}}]}"#,
        )
        .unwrap();
        assert_eq!(stored.agents.len(), 3);
        assert_eq!(stored.agents[0].update, None);
        assert_eq!(
            stored.agents[2].update,
            Some(AgentUpdate::Failed {
                to: Some("2.1.332".into()),
                error: "no space left".into(),
            })
        );
    }
}
