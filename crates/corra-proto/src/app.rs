use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(feature = "ts")]
use ts_rs::TS;

use crate::{
    AgentAccount, AgentKind, AgentPick, AgentSettings, AgentUsage, FoldBlock, FoldRange, InputPart,
    LiveDelta, Machine, MachineId, McpHolder, McpKey, McpServerId, McpServerInfo, Project,
    ProjectId, ProviderInfo, RequestResponse, Server, ServerId, SetupLog, StoredEvent, Thread,
    ThreadId, ToolStatus,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct AppRequest {
    pub id: u64,
    #[serde(flatten)]
    pub body: AppCall,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(tag = "op", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum AppCall {
    Subscribe {
        thread: ThreadId,
        after_seq: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        tail: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        after_ts: Option<i64>,
    },
    Earlier {
        thread: ThreadId,
        before_seq: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        to_seq: Option<i64>,
    },
    Find {
        thread: ThreadId,
        query: String,
    },
    Search {
        query: String,
    },
    LastReplies {
        threads: Vec<ThreadId>,
    },
    EventDetail {
        thread: ThreadId,
        seq: i64,
    },
    PageAsk {
        thread: ThreadId,
        seq: i64,
        method: String,
        params: Value,
    },
    FoldEvents {
        thread: ThreadId,
        ranges: Vec<FoldRange>,
    },
    Unsubscribe {
        thread: ThreadId,
    },
    CreateProject {
        name: String,
        #[serde(default)]
        repos: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        machine: Option<MachineId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        provider: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        size: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        disk_gb: Option<u32>,
        #[serde(default)]
        rules: String,
        #[serde(default)]
        script: String,
        #[serde(default)]
        env: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        permission_mode: Option<String>,
    },
    AddRepo {
        project: ProjectId,
        github: String,
    },
    RemoveRepo {
        project: ProjectId,
        name: String,
    },
    DeleteProject {
        project: ProjectId,
    },
    WakeProject {
        project: ProjectId,
    },
    SleepProject {
        project: ProjectId,
    },
    SetProjectIcon {
        project: ProjectId,
        png: String,
    },
    RemoveProjectIcon {
        project: ProjectId,
    },
    RerunSetup {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        machine: Option<MachineId>,
    },
    DismissSetupFailure {
        project: ProjectId,
        machine: MachineId,
    },
    ProjectSetupLog {
        project: ProjectId,
    },
    ResetMachine {
        project: ProjectId,
        #[serde(default)]
        anyway: bool,
    },
    ListRepos,
    ListEnv,
    SetEnv {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        key: Option<String>,
        label: String,
        var: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        value: Option<String>,
    },
    DeleteEnv {
        key: String,
    },
    ListMcp,
    LookMcp {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        server: Option<McpServerId>,
    },
    AddMcp {
        url: String,
        name: String,
        key: McpKey,
    },
    ChangeMcp {
        server: McpServerId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        key: Option<McpKey>,
    },
    SwitchMcpTool {
        server: McpServerId,
        tool: String,
        on: bool,
    },
    GiveMcp {
        server: McpServerId,
        to: McpHolder,
        given: bool,
    },
    SignInMcp {
        server: McpServerId,
    },
    SignOutMcp {
        server: McpServerId,
    },
    TryMcp {
        server: McpServerId,
    },
    RemoveMcp {
        server: McpServerId,
    },
    UpdateMachine {
        machine: MachineId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        use_hub_logins: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        apply_setup: Option<bool>,
    },
    CreatePairingCode {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        name: Option<String>,
    },
    UpdateRunner {
        machine: MachineId,
    },
    ForkThread {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        turn: Option<String>,
    },
    RewindThread {
        thread: ThreadId,
        turn: String,
    },
    SwitchAgent {
        thread: ThreadId,
        agent: AgentKind,
        #[serde(default)]
        settings: AgentSettings,
    },
    AddAccount {
        agent: AgentKind,
        name: String,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        value: Option<String>,
    },
    ChangeAccount {
        account: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        value: Option<String>,
    },
    SignInAccount {
        account: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
        cancel: bool,
    },
    RemoveAccount {
        account: String,
    },
    AddServer,
    ServerOffers {
        from: String,
    },
    RentServer {
        from: String,
        region: String,
        plan: String,
        name: String,
    },
    RenameServer {
        server: ServerId,
        name: String,
    },
    RemoveServer {
        server: ServerId,
        #[serde(default)]
        forget: bool,
    },
    DbStats,
    HubVersion {
        #[serde(default)]
        check: bool,
    },
    CheckAgents,
    UpdateAgent {
        machine: MachineId,
        agent: AgentKind,
    },
    SwitchHub {
        version: String,
    },
    Sessions,
    RevokeSession {
        session: String,
    },
    GetSettings,
    SetSettings {
        settings: SettingChange,
    },
    PrepareDictation {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        thread: Option<ThreadId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        project: Option<ProjectId>,
    },
    Dictate(Box<DictatedAudio>),
    CancelDictation {
        dictation: String,
    },
    SetSkill {
        name: String,
        files: Vec<SkillFile>,
    },
    GetSkill {
        name: String,
    },
    DeleteSkill {
        name: String,
    },
    SetPick {
        agent: AgentKind,
        settings: AgentSettings,
    },
    RefreshUsage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        agent: Option<AgentKind>,
    },
    UsageStats {
        range: UsageRange,
        #[serde(default)]
        filter: UsageFilter,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        thread: Option<ThreadId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        zone: Option<String>,
    },
    CreateThread {
        project: ProjectId,
        agent: AgentKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        machine: Option<MachineId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        cwd: Option<String>,
        settings: AgentSettings,
        input: Vec<InputPart>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        fresh: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        max_hours: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        client_id: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional, as = "Option<Vec<McpServerId>>"))]
        mcp: Vec<McpServerId>,
    },
    CreateManager {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        rules: Option<String>,
        place: ManagerPlace,
        agent: AgentKind,
        settings: AgentSettings,
        input: Vec<InputPart>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        client_id: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional, as = "Option<Vec<McpServerId>>"))]
        mcp: Vec<McpServerId>,
    },
    MakeManager {
        thread: ThreadId,
        place: ManagerPlace,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        rules: Option<String>,
    },
    SetManagerRules {
        thread: ThreadId,
        rules: String,
    },
    EndManager {
        thread: ThreadId,
        project: ProjectId,
    },
    Send {
        thread: ThreadId,
        input: Vec<InputPart>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        settings: Option<AgentSettings>,
        #[serde(default)]
        queue: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        client_id: Option<String>,
    },
    DeleteThread {
        thread: ThreadId,
    },
    Unqueue {
        thread: ThreadId,
        item: String,
        #[serde(default)]
        send: bool,
    },
    Interrupt {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        turn: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        stop: Option<String>,
    },
    TookBack {
        thread: ThreadId,
        stop: String,
    },
    MarkSeen {
        thread: ThreadId,
        seq: i64,
    },
    MarkUnread {
        thread: ThreadId,
    },
    SetResume {
        thread: ThreadId,
        on: bool,
    },
    CancelReminder {
        thread: ThreadId,
        reminder: String,
    },
    StopAgent {
        thread: ThreadId,
        tool: String,
    },
    Respond {
        thread: ThreadId,
        request: String,
        response: RequestResponse,
    },
    AnswerSecret {
        thread: ThreadId,
        request: String,
        value: String,
    },
    UpdateThread {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        pinned: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        settled: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        hidden: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        settings: Option<AgentSettings>,
    },
    SetSecret {
        name: String,
        value: String,
    },
    DeleteSecret {
        name: String,
    },
    ListSecrets,
    GithubAuth,
    GithubSignIn,
    GithubCancelSignIn,
    GithubSignOut,
    PlanAuth {
        agent: AgentKind,
    },
    PlanSignIn {
        agent: AgentKind,
    },
    PlanCancelSignIn {
        agent: AgentKind,
    },
    PlanSignOut {
        agent: AgentKind,
    },
    ListProviders,
    PhoneStatus,
    PhoneOpen,
    PhoneClose,
    PhoneInput {
        input: crate::PhoneInput,
    },
    Phone {
        action: crate::PhoneOp,
    },
    PhoneTakeOver,
    Presence {
        focused: bool,
    },
    PushKey,
    PushSubscribe {
        endpoint: String,
        p256dh: String,
        auth: String,
    },
    PushUnsubscribe,
    PushTest,
    Ping,
    UseHub {
        token: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
        catches_up: bool,
    },
    DestroyMachine {
        machine: MachineId,
        #[serde(default)]
        anyway: bool,
    },
    RemoveMachine {
        machine: MachineId,
    },
    UpdateProject {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        repos: Option<Vec<crate::Repo>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        default_machine: Option<MachineId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        rules: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        script: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        env: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        provider: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        size: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        disk_gb: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        settings: Option<AgentSettings>,
    },
    ListDir {
        thread: ThreadId,
        path: String,
    },
    Changes {
        thread: ThreadId,
    },
    ThreadPr {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        repo: Option<String>,
        branch: String,
    },
    ListFolders {
        machine: MachineId,
        #[serde(default)]
        path: String,
    },
    MoveThread {
        thread: ThreadId,
        project: ProjectId,
        #[serde(default)]
        alike: bool,
    },
    UnpushedWork {
        project: ProjectId,
    },
    ThreadsAlike {
        thread: ThreadId,
    },
    LookForThreads {
        machine: MachineId,
    },
    BringThreads {
        machine: MachineId,
    },
    LeaveThreads {
        machine: MachineId,
    },
    AgentSignIn {
        machine: MachineId,
        agent: AgentKind,
    },
    AgentFinishSignIn {
        machine: MachineId,
        attempt: String,
        code: String,
    },
    AgentCancelSignIn {
        machine: MachineId,
        attempt: String,
    },
    TermOpen {
        thread: ThreadId,
        cols: u16,
        rows: u16,
    },
    TermAttach {
        thread: ThreadId,
        term: String,
    },
    TermInput {
        thread: ThreadId,
        term: String,
        data: String,
    },
    TermResize {
        thread: ThreadId,
        term: String,
        cols: u16,
        rows: u16,
    },
    TermClose {
        thread: ThreadId,
        term: String,
    },
    ReadFile {
        thread: ThreadId,
        path: String,
    },
    PrepareDownload {
        thread: ThreadId,
        path: String,
    },
    Git {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        repo: Option<String>,
        args: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(tag = "on", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum ManagerPlace {
    New {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        provider: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        size: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        disk_gb: Option<u32>,
    },
    Shared {
        project: ProjectId,
    },
    Computer {
        machine: MachineId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        path: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct HubSettings {
    pub retention_days: Option<u32>,
    pub auto_settle_days: Option<u32>,
    pub auto_resume: bool,
    pub compact_idle: bool,
    pub compact_over: u64,
    pub auto_compact_window: AutoCompact,
    pub notify: NotifyKinds,
    pub agents: SharedAgentSettings,
    #[serde(default)]
    pub phone: bool,
    #[serde(default = "default_phone_size")]
    pub phone_size: String,
    #[serde(default = "default_idle_minutes")]
    pub idle_minutes: u32,
    #[serde(default = "default_max_temporary_machines_per_project")]
    pub max_temporary_machines_per_project: u32,
    #[serde(default = "default_max_temporary_machines_total")]
    pub max_temporary_machines_total: u32,
    #[serde(default = "default_max_rented_servers")]
    pub max_rented_servers: u32,
    #[serde(default = "default_max_rental_cost")]
    pub max_rental_cost: u32,
    #[serde(default)]
    pub speech_model: SpeechModel,
    #[serde(default)]
    pub speech_language: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum SpeechModel {
    #[default]
    Nano,
    Large,
    Qwen,
}

impl SpeechModel {
    pub const ALL: [SpeechModel; 3] = [SpeechModel::Nano, SpeechModel::Large, SpeechModel::Qwen];

    pub fn as_str(self) -> &'static str {
        match self {
            SpeechModel::Nano => "nano",
            SpeechModel::Large => "large",
            SpeechModel::Qwen => "qwen",
        }
    }

    pub fn named(name: &str) -> Option<SpeechModel> {
        SpeechModel::ALL.into_iter().find(|m| m.as_str() == name)
    }
}

pub const SPEECH_LANGUAGES: [&str; 14] = [
    "ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh",
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Speech {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub ready: Option<SpeechModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub getting: Option<SpeechDownload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub cannot: Option<String>,
    pub sizes: Vec<SpeechSize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct SpeechDownload {
    pub model: SpeechModel,
    pub got: u64,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct SpeechSize {
    pub model: SpeechModel,
    pub size: u64,
    pub fits: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct DictatedAudio {
    pub dictation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub thread: Option<ThreadId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub project: Option<ProjectId>,
    pub from: u64,
    pub pcm: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
    pub last: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Dictated {
    pub dictation: String,
    pub start: u64,
    pub settled: String,
    pub settled_to: u64,
    pub rest: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
    pub hearing: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
    pub wordless: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct SharedAgentSettings {
    pub rules: String,
    pub skills: Vec<SkillInfo>,
    pub git_name: String,
    pub git_email: String,
    pub memory: bool,
    pub attribution: bool,
    pub telemetry: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct SkillInfo {
    pub name: String,
    pub description: Option<String>,
    pub files: u32,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct SkillFile {
    pub path: String,
    pub data: String,
    #[serde(default)]
    pub executable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct SkillDetails {
    pub name: String,
    pub files: Vec<SkillFileDetails>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct SkillFileDetails {
    pub path: String,
    pub size: u64,
    pub executable: bool,
    pub data: String,
}

impl Default for HubSettings {
    fn default() -> Self {
        HubSettings {
            retention_days: Some(30),
            auto_settle_days: Some(3),
            auto_resume: true,
            compact_idle: true,
            compact_over: 200_000,
            auto_compact_window: AutoCompact::Auto,
            notify: NotifyKinds {
                needs: true,
                done: true,
                failed: true,
            },
            agents: SharedAgentSettings::default(),
            phone: false,
            phone_size: default_phone_size(),
            idle_minutes: DEFAULT_IDLE_MINUTES,
            max_temporary_machines_per_project: DEFAULT_MAX_TEMPORARY_MACHINES_PER_PROJECT,
            max_temporary_machines_total: DEFAULT_MAX_TEMPORARY_MACHINES_TOTAL,
            max_rented_servers: DEFAULT_MAX_RENTED_SERVERS,
            max_rental_cost: DEFAULT_MAX_RENTAL_COST,
            speech_model: SpeechModel::default(),
            speech_language: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum AutoCompact {
    Auto,
    Off,
    Tokens(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct NotifyKinds {
    pub needs: bool,
    pub done: bool,
    pub failed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum SettingChange {
    RetentionDays(Option<u32>),
    AutoSettleDays(Option<u32>),
    AutoResume(bool),
    CompactIdle(bool),
    CompactOver(u64),
    AutoCompactWindow(AutoCompact),
    Notify(NotifyKinds),
    AgentRules(String),
    GitIdentity { name: String, email: String },
    AgentMemory(bool),
    AiAttribution(bool),
    AgentTelemetry(bool),
    Phone(bool),
    PhoneSize(String),
    IdleMinutes(u32),
    MaxTemporaryMachinesPerProject(u32),
    MaxTemporaryMachinesTotal(u32),
    MaxRentedServers(u32),
    MaxRentalCost(u32),
    SpeechModel(SpeechModel),
    SpeechLanguage(Option<String>),
}

pub const DEFAULT_IDLE_MINUTES: u32 = 15;
pub const MIN_IDLE_MINUTES: u32 = 1;
pub const MAX_IDLE_MINUTES: u32 = 24 * 60;
pub const DEFAULT_MAX_TEMPORARY_MACHINES_PER_PROJECT: u32 = 3;
pub const DEFAULT_MAX_TEMPORARY_MACHINES_TOTAL: u32 = 6;
pub const MAX_TEMPORARY_MACHINES: u32 = 100;
pub const DEFAULT_MAX_RENTED_SERVERS: u32 = 2;
pub const MAX_RENTED_SERVERS: u32 = 10;
pub const DEFAULT_MAX_RENTAL_COST: u32 = 50;
pub const MAX_RENTAL_COST: u32 = 10_000;

fn default_idle_minutes() -> u32 {
    DEFAULT_IDLE_MINUTES
}

fn default_max_temporary_machines_per_project() -> u32 {
    DEFAULT_MAX_TEMPORARY_MACHINES_PER_PROJECT
}

fn default_max_temporary_machines_total() -> u32 {
    DEFAULT_MAX_TEMPORARY_MACHINES_TOTAL
}

fn default_max_rented_servers() -> u32 {
    DEFAULT_MAX_RENTED_SERVERS
}

fn default_max_rental_cost() -> u32 {
    DEFAULT_MAX_RENTAL_COST
}

fn temporary_machine_limit(what: &str, n: u32) -> Result<u32, String> {
    if !(1..=MAX_TEMPORARY_MACHINES).contains(&n) {
        return Err(format!(
            "temporary machines {what} must be between 1 and {MAX_TEMPORARY_MACHINES}"
        ));
    }
    Ok(n)
}

pub const PHONE_SIZES: &[(u32, u32)] = &[(4, 8), (4, 16), (4, 32), (8, 32), (8, 64)];

pub fn phone_sizes() -> Vec<String> {
    PHONE_SIZES
        .iter()
        .map(|(cpu, memory_gb)| format!("{cpu}x{memory_gb}"))
        .collect()
}

pub fn phone_size_ok(size: &str) -> bool {
    let Some((cpu, memory)) = size.split_once('x') else {
        return false;
    };
    match (cpu.trim().parse::<u32>(), memory.trim().parse::<u32>()) {
        (Ok(c), Ok(m)) => PHONE_SIZES.contains(&(c, m)),
        _ => false,
    }
}

fn default_phone_size() -> String {
    "4x8".into()
}

pub const MIN_AUTO_COMPACT_WINDOW: u64 = 100_000;

impl AutoCompact {
    pub fn limit(self) -> Option<u64> {
        match self {
            AutoCompact::Auto => None,
            AutoCompact::Off => Some(0),
            AutoCompact::Tokens(n) => Some(n),
        }
    }

    pub fn from_limit(limit: Option<u64>) -> AutoCompact {
        match limit {
            None => AutoCompact::Auto,
            Some(0) => AutoCompact::Off,
            Some(n) => AutoCompact::Tokens(n),
        }
    }
}

impl HubSettings {
    pub fn change(&mut self, change: SettingChange) -> Result<(), String> {
        let days = |d: Option<u32>| match d {
            Some(0) => Err("a number of days is at least 1, or nothing to turn it off".to_string()),
            d => Ok(d),
        };
        match change {
            SettingChange::RetentionDays(d) => self.retention_days = days(d)?,
            SettingChange::AutoSettleDays(d) => self.auto_settle_days = days(d)?,
            SettingChange::AutoResume(on) => self.auto_resume = on,
            SettingChange::CompactIdle(on) => self.compact_idle = on,
            SettingChange::CompactOver(0) => return Err("compact over at least 1 token".into()),
            SettingChange::CompactOver(n) => self.compact_over = n,
            SettingChange::AutoCompactWindow(AutoCompact::Tokens(n))
                if n < MIN_AUTO_COMPACT_WINDOW =>
            {
                return Err(format!(
                    "an auto-compact window is at least {MIN_AUTO_COMPACT_WINDOW} tokens"
                ));
            }
            SettingChange::AutoCompactWindow(w) => self.auto_compact_window = w,
            SettingChange::Notify(kinds) => self.notify = kinds,
            SettingChange::AgentRules(r) => self.agents.rules = r,
            SettingChange::GitIdentity { name, email } => {
                let (name, email) = (name.trim(), email.trim());
                if name.contains(['<', '>', '\n']) || email.contains(['<', '>', '\n', ' ']) {
                    return Err("a git name or email can't hold <, > or a line break".into());
                }
                self.agents.git_name = name.into();
                self.agents.git_email = email.into();
            }
            SettingChange::AgentMemory(on) => self.agents.memory = on,
            SettingChange::AiAttribution(on) => self.agents.attribution = on,
            SettingChange::AgentTelemetry(on) => self.agents.telemetry = on,
            SettingChange::Phone(on) => self.phone = on,
            SettingChange::PhoneSize(size) => {
                let size = size.trim();
                if !phone_size_ok(size) {
                    return Err(format!(
                        "{size} isn't a phone size: give CPUs x GB, like 4x8"
                    ));
                }
                self.phone_size = size.to_string();
            }
            SettingChange::IdleMinutes(minutes) => {
                if !(MIN_IDLE_MINUTES..=MAX_IDLE_MINUTES).contains(&minutes) {
                    return Err(format!(
                        "idle machines sleep after between {MIN_IDLE_MINUTES} and {MAX_IDLE_MINUTES} minutes"
                    ));
                }
                self.idle_minutes = minutes;
            }
            SettingChange::MaxTemporaryMachinesPerProject(n) => {
                self.max_temporary_machines_per_project =
                    temporary_machine_limit("per project", n)?;
            }
            SettingChange::MaxTemporaryMachinesTotal(n) => {
                self.max_temporary_machines_total = temporary_machine_limit("in total", n)?;
            }
            SettingChange::MaxRentedServers(n) if n > MAX_RENTED_SERVERS => {
                return Err(format!(
                    "agents rent at most {MAX_RENTED_SERVERS} servers at once"
                ));
            }
            SettingChange::MaxRentedServers(n) => self.max_rented_servers = n,
            SettingChange::MaxRentalCost(n) if !(1..=MAX_RENTAL_COST).contains(&n) => {
                return Err(format!(
                    "the most a rented server may cost is between 1 and {MAX_RENTAL_COST}"
                ));
            }
            SettingChange::MaxRentalCost(n) => self.max_rental_cost = n,
            SettingChange::SpeechModel(model) => self.speech_model = model,
            SettingChange::SpeechLanguage(Some(l)) if !SPEECH_LANGUAGES.contains(&l.as_str()) => {
                return Err(format!("dictation doesn't know the language {l}"));
            }
            SettingChange::SpeechLanguage(language) => self.speech_language = language,
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum UsageRange {
    Day,
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
    All,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct UsageFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub agent: Option<AgentKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub project: Option<ProjectId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum UsageStep {
    Hour,
    Day,
    Week,
    Month,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct UsageTotals {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub reported_usd: f64,
    pub estimated_usd: f64,
    pub calls_usd: f64,
    pub unpriced_tokens: u64,
    pub turns: u64,
    pub timed_turns: u64,
    pub duration_ms: u64,
    pub compactions: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct UsageGroup {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub name: Option<String>,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct UsageBucket {
    pub start: i64,
    pub end: i64,
    pub agents: Vec<UsageGroup>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ThreadUsage {
    pub thread: ThreadId,
    pub project: ProjectId,
    pub agent: AgentKind,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct MachineSpend {
    pub machine: MachineId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub project: Option<ProjectId>,
    pub provider: String,
    pub provider_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub kind: Option<String>,
    pub size: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub disk_gb: Option<u32>,
    pub awake_ms: u64,
    pub asleep_ms: u64,
    pub usd: f64,
    #[serde(default)]
    pub at_most: bool,
    #[serde(default)]
    pub billed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ExaSpend {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub thread: Option<ThreadId>,
    pub project: ProjectId,
    pub calls: u64,
    pub searches: u64,
    pub fetches: u64,
    pub usd: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct UsageReport {
    pub range: UsageRange,
    pub filter: UsageFilter,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub since: Option<i64>,
    pub until: i64,
    pub step: UsageStep,
    pub buckets: Vec<UsageBucket>,
    pub totals: UsageTotals,
    pub agents: Vec<UsageGroup>,
    pub models: Vec<UsageGroup>,
    pub projects: Vec<UsageGroup>,
    pub threads: Vec<ThreadUsage>,
    pub more_threads: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub machines: Vec<MachineSpend>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exa: Vec<ExaSpend>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Found {
    pub hits: Vec<FindHit>,
    pub capped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct FindHit {
    pub seq: i64,
    pub n: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct LastReply {
    pub thread: ThreadId,
    pub seq: i64,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Searched {
    pub threads: Vec<SearchedThread>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub indexed: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct SearchedThread {
    pub thread: ThreadId,
    pub hits: Vec<SearchHit>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct SearchHit {
    pub seq: i64,
    pub ts: i64,
    pub who: Speaker,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub agent: Option<AgentKind>,
    pub context: Vec<ContextPart>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum Speaker {
    User,
    Agent,
    Thread,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ContextPart {
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub marked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct LocalState {
    pub hub_connected: bool,
    pub hub_url: String,
    pub unsynced_events: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub machine_id: Option<MachineId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub project_id: Option<ProjectId>,
    pub recent_folders: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Step {
    pub name: String,
    pub input: Value,
    pub status: ToolStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(tag = "t", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum HubToApp {
    Reply {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        ok: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        err: Option<String>,
    },
    Snapshot {
        projects: Vec<Project>,
        #[serde(default)]
        deleted_projects: Vec<crate::DeletedProject>,
        machines: Vec<Machine>,
        threads: Vec<Thread>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        build: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        settings: Option<HubSettings>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        local: Option<LocalState>,
        #[serde(default)]
        providers: Vec<ProviderInfo>,
        #[serde(default)]
        picks: Vec<AgentPick>,
        #[serde(default)]
        harnesses: Vec<crate::HarnessInfo>,
        #[serde(default)]
        logins: Vec<AgentKind>,
        #[serde(default)]
        accounts: Vec<AgentAccount>,
        #[serde(default)]
        servers: Vec<Server>,
        #[serde(default)]
        choices: Vec<crate::AgentChoices>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        phone: Option<Box<crate::PhoneStatus>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        speech: Option<Box<Speech>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        sent: Option<BTreeMap<ThreadId, i64>>,
    },
    Speech {
        speech: Speech,
    },
    Dictated(Dictated),
    Settings {
        settings: HubSettings,
    },
    Picks {
        picks: Vec<AgentPick>,
    },
    Accounts {
        accounts: Vec<AgentAccount>,
    },
    Servers {
        servers: Vec<Server>,
    },
    EnvVars {
        env: Vec<crate::EnvSecret>,
    },
    McpServers {
        servers: Vec<McpServerInfo>,
    },
    Logins {
        logins: Vec<AgentKind>,
    },
    Choices {
        choices: Vec<crate::AgentChoices>,
    },
    Project {
        project: Project,
    },
    ProjectRemoved {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        kept: Option<crate::DeletedProject>,
    },
    ProjectStatus {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        stage: Option<String>,
        setups: Vec<SetupLog>,
    },
    Machine {
        machine: Machine,
    },
    Thread {
        thread: Thread,
    },
    Events {
        thread: ThreadId,
        events: Vec<StoredEvent>,
    },
    Window {
        thread: ThreadId,
        events: Vec<StoredEvent>,
        from_seq: i64,
        earlier: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        folds: Option<Vec<FoldBlock>>,
    },
    Delta {
        delta: LiveDelta,
    },
    Status {
        thread: ThreadId,
        status: Value,
    },
    ThreadRemoved {
        thread: ThreadId,
    },
    Reset {
        thread: ThreadId,
    },
    Queue {
        thread: ThreadId,
        items: Vec<crate::Queued>,
    },
    NotSent {
        thread: ThreadId,
        client_id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        input: Vec<InputPart>,
    },
    TakenBack {
        thread: ThreadId,
        messages: Vec<String>,
    },
    Usage {
        usage: AgentUsage,
    },
    Sent {
        thread: ThreadId,
        at: i64,
    },
    Working {
        thread: ThreadId,
        agents: u32,
        #[serde(default)]
        commands: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        since: Option<i64>,
    },
    Doing {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        step: Option<Step>,
    },
    HubUpdate {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        version: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        changes: Option<String>,
    },
    Notify {
        notice: Value,
    },
    SignedOut,
    TermOutput {
        thread: ThreadId,
        term: String,
        data: String,
    },
    TermExit {
        thread: ThreadId,
        term: String,
    },
    PlanAuth {
        agent: AgentKind,
        auth: crate::PlanSignIn,
    },
    GithubAuth {
        auth: crate::GithubSignIn,
    },
    PhoneStatus {
        status: crate::PhoneStatus,
    },
    PhoneVideo {
        machine: MachineId,
        width: u32,
        height: u32,
    },
    PhoneFrame {
        machine: MachineId,
        data: String,
        config: bool,
        key: bool,
    },
}
