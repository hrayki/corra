use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

use crate::app::{Found, HubSettings, LastReply, Searched, SkillDetails, UsageReport};
use crate::files::SessionFile;
use crate::{
    AgentAccount, AgentKind, AgentPick, AgentUsage, EnvSecret, Event, FoldBlock, GithubSignIn,
    HubVersion, MachineId, McpFound, McpServerInfo, McpSignIn, PlanSignIn, Project, ProviderInfo,
    Queued, Server, ServerLine, ServerOffers, SetupLog, StoredEvent, Thread, ThreadId,
};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct History {
    pub events: Vec<StoredEvent>,
    pub from_seq: i64,
    pub earlier: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub folds: Option<Vec<FoldBlock>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Subscribed {
    pub last_seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub sending: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional, as = "Option<Vec<GivenBack>>"))]
    pub given_back: Vec<GivenBack>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct GivenBack {
    pub stop: String,
    pub messages: Vec<Queued>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Sent {
    pub queued: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Interrupted {
    pub unsent: Vec<Queued>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Deletion {
    pub unsaved: Vec<ThreadId>,
}

impl Deletion {
    pub fn kept_for(unsaved: &[Thread]) -> Deletion {
        Deletion {
            unsaved: unsaved.iter().map(|t| t.id).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Woken {
    pub machine: MachineId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ProjectRuntime {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub stage: Option<String>,
    pub setups: Vec<SetupLog>,
    pub env_injected: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct GithubRepo {
    pub full_name: String,
    pub private: bool,
    pub description: Option<String>,
    pub pushed_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ChecksSummary {
    pub total: u32,
    pub failing: u32,
    pub pending: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct BranchPr {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub draft: bool,
    pub state: String,
    pub head: String,
    pub base: String,
    pub checks: Option<ChecksSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundSession {
    pub agent: AgentKind,
    pub id: String,
    pub cwd: String,
    pub title: String,
    pub updated_at: i64,
    pub repo: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Missed {
    pub agent: AgentKind,
    pub error: String,
    #[serde(default)]
    pub sign_in: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct AgentSignIn {
    pub attempt: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSessions {
    pub sessions: Vec<FoundSession>,
    #[serde(default)]
    pub missed: Vec<Missed>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Moved {
    pub moved: u32,
    pub stayed: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Alike {
    pub repo: String,
    pub others: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Brought {
    pub cwd: String,
    pub title: String,
    pub updated_at: i64,
    pub history: Vec<(i64, Event)>,
    pub files: Vec<SessionFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct PairingCode {
    pub code: String,
    pub expires_in: u64,
    pub hub_url: String,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct TermOpened {
    pub term: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct TermScreen {
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ChangedFile {
    pub path: String,
    pub added: u64,
    pub removed: u64,
    pub binary: bool,
    pub untracked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct RepoChanges {
    pub repo: String,
    pub base: String,
    pub branch: Option<String>,
    pub files: Vec<ChangedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct FolderEntry {
    pub name: String,
    pub path: String,
    pub git: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Folders {
    pub path: String,
    pub exists: bool,
    pub git: bool,
    pub parent: Option<String>,
    pub home: String,
    pub entries: Vec<FolderEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct DirEntry {
    pub name: String,
    pub dir: bool,
    pub link: bool,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct DirListing {
    pub path: String,
    pub entries: Vec<DirEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct FileContent {
    pub path: String,
    pub size: u64,
    pub truncated: bool,
    pub text: Option<String>,
    pub base64: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Download {
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct GitOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct DbStats {
    pub db_bytes: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct PushKey {
    pub key: String,
    pub on: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum SignInMethod {
    Key,
    Pair,
    Cli,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum DeviceForm {
    Phone,
    Tablet,
    Desktop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct SignedIn {
    pub id: String,
    pub current: bool,
    pub push: bool,
    pub method: SignInMethod,
    pub title: String,
    pub form: Option<DeviceForm>,
    pub created: i64,
    pub used: Option<i64>,
    pub expires: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct AppReplies {
    pub subscribe: Subscribed,
    pub earlier: History,
    pub find: Found,
    pub search: Searched,
    pub last_replies: Vec<LastReply>,
    pub event_detail: StoredEvent,
    pub page_ask: crate::mcp::PageAnswer,
    pub fold_events: Vec<StoredEvent>,
    pub unsubscribe: (),
    pub create_project: Project,
    pub add_repo: (),
    pub remove_repo: Project,
    pub delete_project: (),
    pub wake_project: Woken,
    pub sleep_project: (),
    pub set_project_icon: Project,
    pub remove_project_icon: Project,
    pub rerun_setup: SetupLog,
    pub dismiss_setup_failure: (),
    pub project_setup_log: ProjectRuntime,
    pub reset_machine: Deletion,
    pub list_repos: Vec<GithubRepo>,
    pub list_env: Vec<EnvSecret>,
    pub set_env: EnvSecret,
    pub delete_env: (),
    pub list_mcp: Vec<McpServerInfo>,
    pub look_mcp: McpFound,
    pub add_mcp: McpServerInfo,
    pub change_mcp: McpServerInfo,
    pub switch_mcp_tool: (),
    pub give_mcp: (),
    pub sign_in_mcp: McpSignIn,
    pub sign_out_mcp: (),
    pub try_mcp: McpServerInfo,
    pub remove_mcp: (),
    pub update_machine: (),
    pub create_pairing_code: PairingCode,
    pub update_runner: (),
    pub fork_thread: Thread,
    pub rewind_thread: (),
    pub switch_agent: (),
    pub add_account: AgentAccount,
    pub change_account: (),
    pub sign_in_account: (),
    pub remove_account: (),
    pub add_server: ServerLine,
    pub server_offers: ServerOffers,
    pub rent_server: Server,
    pub unpushed_work: Vec<crate::Unpushed>,
    pub rename_server: (),
    pub remove_server: (),
    pub db_stats: DbStats,
    pub hub_version: HubVersion,
    pub check_agents: (),
    pub update_agent: (),
    pub switch_hub: (),
    pub sessions: Vec<SignedIn>,
    pub revoke_session: (),
    pub get_settings: HubSettings,
    pub set_settings: HubSettings,
    pub set_skill: HubSettings,
    pub get_skill: SkillDetails,
    pub delete_skill: HubSettings,
    pub prepare_dictation: crate::app::Speech,
    pub dictate: (),
    pub cancel_dictation: (),
    pub set_pick: Vec<AgentPick>,
    pub refresh_usage: Vec<AgentUsage>,
    pub usage_stats: UsageReport,
    pub create_thread: Thread,
    pub create_manager: Thread,
    pub make_manager: Thread,
    pub set_manager_rules: (),
    pub end_manager: Thread,
    pub send: Sent,
    pub delete_thread: (),
    pub unqueue: (),
    pub interrupt: Interrupted,
    pub took_back: (),
    pub mark_seen: (),
    pub mark_unread: (),
    pub set_resume: (),
    pub cancel_reminder: (),
    pub stop_agent: (),
    pub respond: (),
    pub answer_secret: (),
    pub update_thread: (),
    pub set_secret: (),
    pub delete_secret: (),
    pub list_secrets: Vec<String>,
    pub github_auth: GithubSignIn,
    pub github_sign_in: GithubSignIn,
    pub github_cancel_sign_in: GithubSignIn,
    pub github_sign_out: GithubSignIn,
    pub plan_auth: PlanSignIn,
    pub plan_sign_in: PlanSignIn,
    pub plan_cancel_sign_in: PlanSignIn,
    pub plan_sign_out: PlanSignIn,
    pub list_providers: Vec<ProviderInfo>,
    pub phone_status: crate::PhoneStatus,
    pub phone_open: crate::PhoneStatus,
    pub phone_close: crate::PhoneStatus,
    pub phone_input: (),
    pub phone: serde_json::Value,
    pub phone_take_over: crate::PhoneStatus,
    pub presence: (),
    pub push_key: PushKey,
    pub push_subscribe: (),
    pub push_unsubscribe: (),
    pub push_test: (),
    pub ping: (),
    pub use_hub: (),
    pub destroy_machine: Deletion,
    pub remove_machine: (),
    pub update_project: Project,
    pub list_dir: DirListing,
    pub changes: Vec<RepoChanges>,
    pub thread_pr: Option<BranchPr>,
    pub list_folders: Folders,
    pub move_thread: Moved,
    pub threads_alike: Option<Alike>,
    pub look_for_threads: (),
    pub bring_threads: (),
    pub leave_threads: (),
    pub agent_sign_in: AgentSignIn,
    pub agent_finish_sign_in: (),
    pub agent_cancel_sign_in: (),
    pub term_open: TermOpened,
    pub term_attach: TermScreen,
    pub term_input: (),
    pub term_resize: (),
    pub term_close: (),
    pub read_file: FileContent,
    pub prepare_download: Download,
    pub git: GitOutput,
}

#[cfg(all(test, feature = "ts"))]
mod tests {
    use crate::app::AppCall;
    use ts_rs::{Config, TS};

    fn top_level_fields(decl: &str) -> Vec<String> {
        let body = &decl[decl.find('{').unwrap() + 1..decl.rfind('}').unwrap()];
        let mut depth = 0;
        let mut out = vec![];
        let mut start = 0;
        for (i, c) in body.char_indices() {
            match c {
                '{' | '<' | '(' | '[' => depth += 1,
                '}' | '>' | ')' | ']' => depth -= 1,
                ':' if depth == 0 => {
                    let name = body[start..i].trim().trim_start_matches(',').trim();
                    out.push(name.to_string());
                }
                ',' if depth == 0 => start = i,
                _ => {}
            }
        }
        out
    }

    #[test]
    fn no_app_call_has_a_field_the_request_envelope_already_carries() {
        let decl = AppCall::decl(&Config::new());
        let mut clashing = vec![];
        for variant in decl.split("{ \"op\": \"").skip(1) {
            let op = variant.split('"').next().unwrap();
            let mut depth = 1;
            let end = variant
                .char_indices()
                .find(|&(_, c)| {
                    depth += match c {
                        '{' => 1,
                        '}' => -1,
                        _ => 0,
                    };
                    depth == 0
                })
                .map_or(variant.len(), |(i, _)| i);
            let fields = top_level_fields(&format!("{{{}}}", &variant[..end]));
            if fields.iter().any(|f| f.trim_end_matches('?') == "id") {
                clashing.push(op.to_string());
            }
        }
        assert!(
            clashing.is_empty(),
            "{clashing:?} name a field `id`, which AppRequest's own id hides"
        );
    }
}
