use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use corra_core::threads::ThreadChange;
use corra_proto::app::{AppCall, HubToApp, LocalState};
use corra_proto::reply::{Interrupted, Sent, TermOpened, TermScreen};
use corra_proto::runner::{RunnerMsg, RunnerRequest};
use corra_proto::*;
use serde_json::Value;
use tokio::sync::mpsc;

use super::commands::Send;
use super::machine::{disk_used_mb, memory_limit_mb};
use super::{HeldPrompt, OutTx, Runner};
use crate::agents::SessionCmd;
use crate::files;
use crate::local::socket::send_app_msg;

pub(super) type Subs = Arc<Mutex<HashSet<ThreadId>>>;

pub(super) struct NewThread {
    pub(super) client_id: Option<String>,
    pub(super) agent: AgentKind,
    pub(super) cwd: Option<String>,
    pub(super) settings: AgentSettings,
    pub(super) input: Vec<InputPart>,
    pub(super) project: ProjectId,
}

pub(super) struct Client {
    pub(super) id: u64,
    pub(super) tx: mpsc::UnboundedSender<String>,
}

impl Client {
    pub(super) fn send(&self, msg: &HubToApp) {
        send_app_msg(&self.tx, msg);
    }

    pub(super) fn ok(&self, v: Value) {
        self.send(&HubToApp::Reply {
            id: self.id,
            ok: Some(v),
            err: None,
        });
    }

    pub(super) fn err(&self, e: impl std::fmt::Display) {
        self.send(&HubToApp::Reply {
            id: self.id,
            ok: None,
            err: Some(e.to_string()),
        });
    }

    pub(super) fn answer<T: serde::Serialize>(&self, r: anyhow::Result<T>) {
        match r.and_then(|v| Ok(serde_json::to_value(v)?)) {
            Ok(v) => self.ok(v),
            Err(e) => self.err(format!("{e:#}")),
        }
    }
}

fn resolve_local_path(cwd: &str, path: &str) -> String {
    if path.is_empty() || path == "." {
        cwd.to_string()
    } else if path.starts_with('/') || path.starts_with("~/") || path == "~" {
        path.to_string()
    } else {
        format!("{}/{path}", cwd.trim_end_matches('/'))
    }
}

fn local_title_from(input: &[InputPart]) -> String {
    let text = input
        .iter()
        .find_map(|p| match p {
            InputPart::Text { text } => {
                let t = text.trim();
                (!t.is_empty()).then_some(t)
            }
            InputPart::StoredImage(_) | InputPart::File { .. } => None,
        })
        .unwrap_or("Local thread");
    let first_line = text.lines().next().unwrap_or("Local thread").trim();
    let short: String = first_line.chars().take(60).collect();
    if short.is_empty() {
        "Local thread".into()
    } else {
        short
    }
}

fn host_name() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("HOSTNAME")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "this-computer".into())
}

impl Runner {
    pub(super) fn local_machine(&self) -> Machine {
        let name = host_name();
        let info = Some(MachineInfo {
            hostname: name.clone(),
            os: std::env::consts::OS.into(),
            cpus: std::thread::available_parallelism()
                .map(|n| n.get() as u32)
                .unwrap_or(1),
            memory_mb: memory_limit_mb(),
            runner_version: env!("CARGO_PKG_VERSION").to_string(),
            runner_build: self.upgrade.own_build(),
            runner_api: Some(RUNNER_API),
            home: files::home().to_string_lossy().to_string(),
            agents: self.agents.known().unwrap_or_default(),
            disk_used_mb: disk_used_mb(),
        });
        Machine {
            id: self.log.machine_id(),
            name,
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            status: MachineStatus::Connected,
            project: None,
            size: String::new(),
            disk_gb: None,
            info,
            created_at: 0,
            last_seen: Some(now_ms()),
            update_pending: false,
            sleeping: false,
            ephemeral: false,
            expires_at: None,
            use_hub_logins: false,
            apply_setup: false,
        }
    }

    pub(super) fn local_project(&self, machine: &Machine) -> Project {
        Project {
            id: self.log.project_id(),
            name: machine.name.clone(),
            icon: None,
            repos: vec![],
            default_machine: Some(machine.id),
            computer: Some(machine.id),
            provider: EXISTING_PROVIDER.into(),
            kind: None,
            size: String::new(),
            disk_gb: None,
            settings: AgentSettings::default(),
            path: Some("~".into()),
            rules: String::new(),
            tools: vec![],
            packages: vec![],
            script: String::new(),
            env: vec![],
            allow_main: false,
            trusted: false,
            created_at: 0,
        }
    }

    pub(super) fn local_state(&self, hub_connected: bool) -> LocalState {
        LocalState {
            hub_connected,
            hub_url: self.hub_url.clone(),
            unsynced_events: self.log.unsynced_event_count().unwrap_or(0),
            machine_id: Some(self.log.machine_id()),
            project_id: Some(self.log.project_id()),
            recent_folders: self.log.recent_folders(20),
        }
    }

    pub(super) fn local_settings(&self) -> LocalState {
        self.local_state(self.hub_up)
    }
    pub(super) fn is_own_thread(&self, thread: ThreadId) -> bool {
        let me = self.log.machine_id();
        let Some(copy) = self.log.copy() else {
            return false;
        };
        self.log.is_seeded(thread)
            || copy
                .thread(thread)
                .ok()
                .flatten()
                .is_some_and(|t| t.machine == Some(me))
    }

    pub(super) fn thread_cwd_any(&self, thread: ThreadId) -> Option<String> {
        let me = self.log.machine_id();
        let copy = self.log.copy()?;
        let t = copy.thread(thread).ok().flatten()?;
        if self.log.is_seeded(thread) || t.machine == Some(me) {
            Some(t.cwd)
        } else {
            None
        }
    }

    pub(super) fn offline_thread(&self, mut t: Thread) -> Thread {
        if let Some(own) = self.log.own_thread(t.id) {
            t.status = own.status;
            if own.session_id.is_some() {
                t.session_id = own.session_id;
            }
        }
        if let Some(s) = self.sessions.get(&t.id) {
            t.status = s.status;
        }
        if self.is_own_thread(t.id)
            && let Some(last) = self.log.unacked_last_seq(t.id)
        {
            t.last_seq = t.last_seq.max(last);
        }
        t
    }

    pub(super) fn forward_local_term(&mut self, msg: &RunnerMsg) {
        if let RunnerMsg::TermOutput { term, data } = msg
            && let Some(&thread) = self.local_terms.get(term)
        {
            self.push(HubToApp::TermOutput {
                thread,
                term: term.clone(),
                data: data.clone(),
            });
        } else if let RunnerMsg::TermExit { term } = msg
            && let Some(thread) = self.local_terms.remove(term)
        {
            self.push(HubToApp::TermExit {
                thread,
                term: term.clone(),
            });
        }
    }

    pub(super) fn handle_local_call(
        &mut self,
        id: u64,
        call: AppCall,
        client_tx: mpsc::UnboundedSender<String>,
    ) {
        let client = Client { id, tx: client_tx };
        if matches!(call, AppCall::Presence { .. }) {
            client.ok(Value::Null);
        } else if matches!(call, AppCall::GetSettings) {
            client.answer(Ok(self.local_settings()));
        } else if matches!(call, AppCall::ListProviders) {
            client.answer(Ok(vec![ProviderInfo::existing()]));
        } else {
            needs_hub(&client);
        }
    }

    pub(super) fn thread_call(&mut self, client: &Client, call: AppCall) {
        if let AppCall::Interrupt { thread } = call {
            self.interrupt(thread, None);
            client.answer(Ok(Interrupted { unsent: vec![] }));
        } else if let AppCall::StopAgent { thread, tool } = call {
            self.cmd(thread, SessionCmd::StopTask { tool });
            client.ok(Value::Null);
        } else if let AppCall::Respond {
            thread,
            request,
            response,
        } = call
        {
            self.cmd(thread, SessionCmd::Respond { request, response });
            client.ok(Value::Null);
        }
    }

    pub(super) fn term_call(&mut self, client: &Client, call: AppCall) {
        if let AppCall::TermOpen { thread, cols, rows } = call {
            self.open_local_term(client, thread, cols, rows);
        } else if let AppCall::TermAttach { term, .. } = call {
            let data = self.terms.scrollback(&term);
            client.answer(data.map(|data| TermScreen { data }));
        } else if let AppCall::TermInput { term, data, .. } = call {
            self.terms.input(&term, &data);
            client.ok(Value::Null);
        } else if let AppCall::TermResize {
            term, cols, rows, ..
        } = call
        {
            self.terms.resize(&term, cols, rows);
            client.ok(Value::Null);
        } else if let AppCall::TermClose { term, .. } = call {
            self.terms.close(&term);
            self.local_terms.remove(&term);
            client.ok(Value::Null);
        }
    }

    pub(super) fn create_thread(
        &mut self,
        client: &Client,
        subs: &Subs,
        new: NewThread,
        tx: Option<&OutTx>,
    ) {
        let NewThread {
            client_id,
            agent,
            cwd,
            settings,
            input,
            project,
        } = new;
        let tid = match client_id.as_deref().map(client_thread).transpose() {
            Ok(tid) => tid.unwrap_or_else(new_id),
            Err(e) => return client.err(e),
        };
        let made = self
            .copy
            .as_ref()
            .and_then(|copy| copy.thread(tid).ok().flatten());
        if let Some(made) = made {
            subs.lock().unwrap().insert(tid);
            if !input.is_empty() {
                self.send(
                    Send {
                        thread: tid,
                        id: tid.to_string(),
                        spec: None,
                        input,
                        settings: None,
                    },
                    tx,
                );
            }
            return client.answer(Ok(self.offline_thread(made)));
        }
        let taken = self.has_message(tid, &tid.to_string(), None);
        let now = now_ms();
        let cwd = cwd
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| "~".into());
        let title = local_title_from(&input);
        let status = if let Some(s) = self.sessions.get(&tid) {
            s.status
        } else if input.is_empty() || taken {
            ThreadStatus::Idle
        } else {
            ThreadStatus::Starting
        };
        let thread = Thread {
            id: tid,
            project,
            title,
            agent,
            machine: Some(self.log.machine_id()),
            session_id: None,
            cwd: cwd.clone(),
            settings: settings.clone(),
            status,
            last_seq: 0,
            last_reply_seq: 0,
            seen_seq: 0,
            created_at: now,
            updated_at: now,
            pinned_at: None,
            settled_at: None,
            hidden_at: None,
            started_by: None,
            nested: false,
            worktree: None,
        };
        let Some(copy) = &self.copy else {
            client.err("no such thread");
            return;
        };
        if let Err(e) = copy.seed_thread(&thread) {
            client.err(format!("{e:#}"));
            return;
        }
        self.log.status(tid, status);
        self.log.folder(&cwd);
        subs.lock().unwrap().insert(tid);
        self.push(HubToApp::Thread {
            thread: thread.clone(),
        });
        if let Some(out) = tx
            && let Ok(Some(row)) = copy.thread(tid)
        {
            let row = self.offline_thread(row);
            out.send(super::sync_local_thread_msg(&row));
        }
        if input.is_empty() || taken {
            client.answer(Ok(self.offline_thread(thread)));
            return;
        }
        let spec = StartSpec {
            thread: tid,
            agent,
            cwd,
            extra_dirs: vec![],
            resume_session: None,
            settings,
            next_seq: 1,
            tools: vec![],
            repos: vec![],
            agent_env: vec![],
            fork_of: None,
            account: None,
            resume_at: None,
            context: None,
            shared: None,
            rules: String::new(),
            github_sign_in: false,
            images: Default::default(),
            project: None,
        };
        let first = HeldPrompt {
            id: tid.to_string(),
            spec: None,
            input,
            settings: None,
        };
        self.start(spec, Some(first), tx);
        client.answer(Ok(thread));
    }

    pub(super) fn local_send(
        &mut self,
        client: &Client,
        thread: ThreadId,
        client_id: Option<&str>,
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
        tx: Option<&OutTx>,
    ) {
        if self
            .sessions
            .get(&thread)
            .is_some_and(|s| !s.pending.is_empty())
        {
            client.err("Local history could not be saved. Try again when storage is available.");
            return;
        }
        self.name_from_first(thread, &input, tx);
        let settings = settings.map(|s| {
            let mut merged = self
                .copy
                .as_ref()
                .and_then(|copy| copy.thread(thread).ok().flatten())
                .map(|t| t.settings)
                .unwrap_or_default();
            merged.merge(&s);
            merged
        });
        let sent = self.send(
            Send {
                thread,
                id: message_id(client_id),
                spec: None,
                input,
                settings,
            },
            tx,
        );
        if sent {
            client.answer(Ok(Sent { queued: false }));
        } else {
            client.err("no such thread");
        }
    }

    fn name_from_first(&mut self, thread: ThreadId, input: &[InputPart], tx: Option<&OutTx>) {
        let Some(copy) = &self.copy else {
            return;
        };
        let placeholder = local_title_from(&[]);
        let title = local_title_from(input);
        let unnamed = matches!(
            copy.thread(thread),
            Ok(Some(t)) if t.last_seq == 0 && t.title == placeholder
        );
        if !unnamed || title == placeholder {
            return;
        }
        match copy.change(
            thread,
            &ThreadChange {
                title: Some(title.clone()),
                ..Default::default()
            },
        ) {
            Ok(applied) => {
                if let Some(t) = applied.into_thread() {
                    let t = self.offline_thread(t);
                    self.push(HubToApp::Thread { thread: t });
                } else {
                    return;
                }
            }
            Err(e) => {
                tracing::warn!(%thread, "couldn't name the local thread: {e:#}");
                return;
            }
        }
        if let Some(tx) = tx {
            tx.send(RunnerMsg::Titled { thread, title });
        }
    }

    fn open_local_term(&mut self, client: &Client, thread: ThreadId, cols: u16, rows: u16) {
        let cwd = self.thread_cwd_any(thread).unwrap_or_else(|| "~".into());
        let term = new_id().to_string();
        let opened = self.terms.open(
            term.clone(),
            &files::expand(&cwd),
            cols,
            rows,
            &[],
            self.bg_tx.clone(),
        );
        match opened {
            Ok(()) => {
                self.local_terms.insert(term.clone(), thread);
                client.answer(Ok(TermOpened { term }));
            }
            Err(e) => client.err(format!("{e:#}")),
        }
    }

    pub(super) fn spawn_local_request(&self, client: Client, req: RunnerRequest) {
        let hub_url = self.hub_url.clone();
        let token = self.hub_token.clone();
        let git_token = self.git_token();
        tokio::spawn(async move {
            client.answer(files::handle(req, &hub_url, &token, &git_token).await);
        });
    }
}

pub(super) fn needs_hub(client: &Client) {
    client.err("this action needs the hub to be connected");
}

pub(super) fn file_request_with_cwd(
    call: AppCall,
    mut cwd_for: impl FnMut(ThreadId) -> Option<String>,
) -> Result<RunnerRequest, &'static str> {
    if let AppCall::ListFolders { path, .. } = call {
        return Ok(RunnerRequest::Folders { path });
    }
    let (AppCall::ListDir { thread, .. }
    | AppCall::ReadFile { thread, .. }
    | AppCall::Changes { thread }
    | AppCall::Git { thread, .. }) = &call
    else {
        return Err("this action needs the hub to be connected");
    };
    let thread = *thread;
    let cwd = cwd_for(thread).ok_or("no such thread")?;
    if let AppCall::ListDir { path, .. } = call {
        Ok(RunnerRequest::ListDir {
            path: resolve_local_path(&cwd, &path),
        })
    } else if let AppCall::ReadFile { path, .. } = call {
        Ok(RunnerRequest::ReadFile {
            path: resolve_local_path(&cwd, &path),
            max_bytes: 4 << 20,
        })
    } else if let AppCall::Git { repo, args, .. } = call {
        let cwd = match repo.as_deref() {
            None | Some(".") | Some("") => cwd,
            Some(r) if !r.contains("..") && !r.starts_with('/') => format!("{cwd}/{r}"),
            Some(_) => return Err("bad repo name"),
        };
        Ok(RunnerRequest::Git { cwd, args })
    } else {
        Ok(RunnerRequest::Changes { cwd })
    }
}
