mod ask;
mod live;
pub(super) mod saved;
mod servers;
mod signing;

pub use servers::{McpChange, NewMcp};
pub use signing::CameBack;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use corra_proto::forms;
use corra_proto::mcp::{
    AppPage, MCP_QUESTION, MCP_SERVERS, McpError, McpServer, PageAnswer, Progress, in_order,
};
use corra_proto::runner::{HubMsg, MAX_MESSAGE, WaitingCall};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use self::saved::Saved;
use super::approvals::Asked;
use super::requests::{CallRef, CallRoute, RequestId};
use super::{Hub, HubRef};

const ROOM: usize = MAX_MESSAGE - (64 << 10);
const NEEDS_UPDATE: &str = "This thread's MCP servers are left out, since its machine runs an older version of Corra's runner. They come back with the next message after it has updated.";

#[derive(Default)]
pub(super) struct Mcp {
    live: tokio::sync::Mutex<HashMap<McpServerId, Arc<live::Live>>>,
    running: Mutex<HashMap<(MachineId, u64), Running>>,
    told: Mutex<HashSet<(MachineId, ThreadId)>>,
    publishing: tokio::sync::Mutex<()>,
    address: std::sync::OnceLock<String>,
}

struct Running {
    thread: ThreadId,
    route: CallRef,
    work: AbortHandle,
}

pub(super) struct Talk {
    hub: HubRef,
    thread: Thread,
    saved: Saved,
    shown_as: String,
    turn: String,
    route: Option<CallRef>,
    asking: AtomicUsize,
    refused: AtomicBool,
    task: Mutex<Option<String>>,
}

pub struct McpCall {
    pub id: u64,
    pub thread: ThreadId,
    pub turn: String,
    pub server: String,
    pub method: String,
    pub params: Value,
}

struct Question {
    hub: HubRef,
    thread: ThreadId,
    id: uuid::Uuid,
    open: bool,
}

impl Drop for Question {
    fn drop(&mut self) {
        if !self.open || self.hub.requests.take(self.id).is_none() {
            return;
        }
        self.hub.requests.drop_all(self.id);
        let (hub, thread, id) = (self.hub.clone(), self.thread, self.id);
        tokio::spawn(async move { hub.take_back(thread, id).await });
    }
}

impl Talk {
    pub fn progress(&self, now: Progress) {
        if let Some(route) = &self.route {
            route.send(HubMsg::McpProgress { id: route.id, now });
        }
    }

    pub async fn elicit(&self, params: &Value) -> Value {
        let Some(route) = &self.route else {
            return json!({ "action": "cancel" });
        };
        let said = params["message"].as_str().unwrap_or_default();
        let message = json!(format!("{}: {said}", self.shown_as));
        let schema = &params["requestedSchema"];
        let asked = forms::of_tool(&message, &params["url"], schema, &Value::Null);
        let Some((form, questions)) = asked else {
            return json!({ "action": "decline" });
        };
        self.asking.fetch_add(1, Ordering::Relaxed);
        let request = AgentRequest::Question {
            questions,
            form: Some(Box::new(form.shown(&self.saved.name, params))),
        };
        let answer = self.question(route, request, params).await;
        self.asking.fetch_sub(1, Ordering::Relaxed);
        form.reply(&answer.unwrap_or_else(|e| {
            tracing::warn!("an MCP server's question didn't get an answer: {e:#}");
            RequestResponse::Cancelled
        }))
    }

    async fn question(
        &self,
        route: &CallRef,
        request: AgentRequest,
        params: &Value,
    ) -> Result<RequestResponse> {
        let (hub, thread, id) = (&self.hub, self.thread.id, new_id());
        let answer = hub.requests.wait(id);
        let mut question = Question {
            hub: hub.clone(),
            thread,
            id,
            open: true,
        };
        let asked = Asked {
            turn: &self.turn,
            action: MCP_QUESTION,
            request,
            input: params.clone(),
        };
        hub.open_request(id, thread, asked, Some(route)).await?;
        let answer = answer.await;
        question.open = false;
        self.says_it_waits();
        let answer = answer.map_err(|_| anyhow!("the question was dropped"))?;
        let Some(answer) = answer else {
            return Ok(RequestResponse::Cancelled);
        };
        Ok(serde_json::from_str(&answer)?)
    }

    fn says_it_waits(&self) {
        let task = self.task.lock().unwrap().is_some();
        if let Some(route) = self.route.as_ref().filter(|_| task) {
            route.send(HubMsg::CallWaits {
                id: route.id,
                request: format!("mcp-{}", route.id),
            });
        }
    }

    async fn left(&self) {
        let Some(route) = &self.route else {
            return std::future::pending().await;
        };
        route.gone().await;
        if self.asking.load(Ordering::Relaxed) > 0 || self.task.lock().unwrap().is_some() {
            std::future::pending().await
        }
    }
}

fn fits(answer: Value) -> Result<Value, McpError> {
    let size = serde_json::to_vec(&answer).map_or(0, |v| v.len());
    if size <= ROOM {
        return Ok(answer);
    }
    Err(McpError::new(
        McpError::FAILED,
        format!(
            "the answer was {} MiB, over the {} MiB Corra carries",
            size >> 20,
            MAX_MESSAGE >> 20
        ),
    ))
}

fn not_given(server: &str) -> McpError {
    McpError::new(
        McpError::REFUSED,
        format!("this thread doesn't have the MCP server {server} any more"),
    )
}

impl Hub {
    async fn saved_servers(&self, t: &Thread) -> Result<Vec<Saved>> {
        let (thread, project) = (t.id, t.project);
        self.db
            .read(move |c| saved::of_thread(c, thread, project))
            .await
    }

    async fn servers_of(self: &Arc<Self>, t: &Thread) -> Vec<McpServer> {
        let all = self.saved_servers(t).await.unwrap_or_else(|e| {
            tracing::warn!(thread = %t.id, "couldn't read a thread's MCP servers: {e:#}");
            vec![]
        });
        let each = all.iter().map(|s| self.server_to_give(s));
        in_order(futures_util::future::join_all(each).await)
    }

    async fn server_to_give(self: &Arc<Self>, s: &Saved) -> McpServer {
        let (s, lists) = match self.current_lists(s).await {
            Ok(now) => now,
            Err(e) => {
                tracing::warn!(server = s.name, "couldn't read an MCP server: {e:#}");
                (s.clone(), None)
            }
        };
        let unlisted = lists.is_none();
        let id = s.id;
        let off = self.db.read(move |c| saved::tools_off(c, id)).await;
        let mut given = lists.map_or_else(McpServer::default, |l| McpServer::clone(&l));
        match off {
            Ok(off) => given.tools.retain(|t| !off.contains(&t.name)),
            Err(e) => {
                tracing::warn!(server = s.name, "couldn't read which tools are off: {e:#}");
                given.tools.clear();
            }
        }
        given.unavailable = ask::why_not(&s, unlisted);
        given.instance = Some(s.key);
        given.name = s.name;
        given
    }

    async fn given(&self, t: &Thread, server: &str) -> Result<Saved, McpError> {
        let all = self.saved_servers(t).await;
        all.unwrap_or_else(|e| {
            tracing::warn!(thread = %t.id, "couldn't read a thread's MCP servers: {e:#}");
            vec![]
        })
        .into_iter()
        .find(|s| s.name == server)
        .ok_or_else(|| not_given(server))
    }

    pub(super) async fn servers_for(
        self: &Arc<Self>,
        t: &Thread,
        machine: MachineId,
    ) -> Vec<McpServer> {
        let servers = self.servers_of(t).await;
        let old = self.runner_api(machine).is_some_and(|a| a < MCP_SERVERS);
        let told = (machine, t.id);
        if !old || servers.is_empty() {
            self.mcp.told.lock().unwrap().remove(&told);
            return servers;
        }
        if self.mcp.told.lock().unwrap().insert(told) {
            self.hub_notice(t.id, NoticeLevel::Warning, NEEDS_UPDATE)
                .await;
        }
        vec![]
    }

    pub(crate) async fn mcp_call(
        self: &Arc<Self>,
        machine: MachineId,
        tx: &mpsc::UnboundedSender<HubMsg>,
        call: McpCall,
    ) {
        let McpCall {
            id,
            thread,
            turn,
            server,
            method,
            params,
        } = call;
        let route = CallRoute::new(machine, id, tx.clone());
        let owned = self.db.thread(thread).await.ok().flatten();
        let Some(thread) = owned.filter(|t| t.machine == Some(machine)) else {
            return route.answer(Err(McpError::new(McpError::REFUSED, "not your thread")));
        };
        let hub = self.clone();
        self.run_mcp_call(thread.id, route.clone(), async move {
            let saved = hub.given(&thread, &server).await?;
            let talk = hub.talk(thread, saved, turn, Some(route)).await;
            tokio::select! {
                answer = ask::ask(&talk, &method, params) => answer.and_then(fits),
                () = talk.left() => Err(McpError::new(McpError::FAILED, "the machine left")),
            }
        });
    }

    async fn talk(
        self: &Arc<Self>,
        thread: Thread,
        saved: Saved,
        turn: String,
        route: Option<CallRef>,
    ) -> Arc<Talk> {
        let lists = self.known_lists(&saved).await;
        let title = lists.and_then(|l| l.title.clone());
        Arc::new(Talk {
            hub: self.clone(),
            thread,
            shown_as: title.unwrap_or_else(|| saved.name.clone()),
            saved,
            turn,
            route,
            asking: AtomicUsize::new(0),
            refused: AtomicBool::new(false),
            task: Mutex::default(),
        })
    }

    fn run_mcp_call(
        self: &Arc<Self>,
        thread: ThreadId,
        route: CallRef,
        work: impl Future<Output = Result<Value, McpError>> + Send + 'static,
    ) {
        let at = (route.machine, route.id);
        let (hub, to) = (self.clone(), route.clone());
        let work = async move {
            let answer = work.await;
            hub.forget_route(&to);
            hub.mcp.running.lock().unwrap().remove(&at);
            if to.closed() {
                return;
            }
            hub.drop_mcp_task(at.0, at.1).await;
            to.answer(answer);
        };
        let mut running = self.mcp.running.lock().unwrap();
        let now = Running {
            thread,
            route,
            work: tokio::spawn(work).abort_handle(),
        };
        if let Some(before) = running.insert(at, now) {
            before.work.abort();
        }
    }

    async fn drop_mcp_task(&self, machine: MachineId, call: u64) -> Option<saved::Task> {
        let taken = self
            .db
            .write(move |c| saved::take_task(c, machine, call))
            .await;
        taken.unwrap_or_else(|e| {
            tracing::warn!("couldn't forget an MCP server's task: {e:#}");
            None
        })
    }

    pub(crate) async fn mcp_cancel(self: &Arc<Self>, machine: MachineId, id: u64) {
        let stopped = self.mcp.running.lock().unwrap().remove(&(machine, id));
        let Some(Running { thread, work, .. }) = stopped else {
            return;
        };
        let asked = self.requests.take_asked_by(machine, id);
        work.abort();
        for question in asked {
            self.take_back(thread, question).await;
        }
        self.end_mcp_task(machine, id).await;
    }

    async fn end_mcp_task(self: &Arc<Self>, machine: MachineId, call: u64) {
        let Some(task) = self.drop_mcp_task(machine, call).await else {
            return;
        };
        let hub = self.clone();
        tokio::spawn(async move {
            let server = task.server;
            let saved = hub.db.read(move |c| saved::one(c, server)).await;
            let Ok(Some(saved)) = saved else { return };
            let Ok(live) = hub.live(&saved).await else {
                return;
            };
            if let Err(e) = live.client.cancel_task(&task.task).await {
                tracing::debug!(
                    server = saved.name,
                    "couldn't cancel an MCP server's task: {e}"
                );
            }
        });
    }

    pub(super) async fn resume_mcp_call(
        self: &Arc<Self>,
        machine: MachineId,
        waiting: &WaitingCall,
        tx: &mpsc::UnboundedSender<HubMsg>,
    ) -> bool {
        let at = (machine, waiting.id);
        if let Some(running) = self.mcp.running.lock().unwrap().get(&at) {
            if running.thread != waiting.thread {
                return false;
            }
            running.route.reconnect(tx.clone());
            return true;
        }
        let tasks = self.db.read(move |c| saved::tasks_of(c, machine)).await;
        let tasks = tasks.unwrap_or_else(|e| {
            tracing::warn!("couldn't read the tasks of MCP servers: {e:#}");
            vec![]
        });
        let mut mine = tasks.into_iter();
        let Some(task) = mine.find(|t| t.call == waiting.id && t.thread == waiting.thread) else {
            return false;
        };
        if let Some(question) = RequestId::hub_id(&waiting.request)
            && self.approval(&waiting.request).await.is_some()
        {
            self.take_back(task.thread, question).await;
        }
        let server = task.server;
        let saved = self.db.read(move |c| saved::one(c, server)).await;
        let thread = self.db.thread(task.thread).await;
        let (Ok(Some(saved)), Ok(Some(thread))) = (saved, thread) else {
            return false;
        };
        let route = CallRoute::new(machine, waiting.id, tx.clone());
        let hub = self.clone();
        self.run_mcp_call(thread.id, route.clone(), async move {
            hub.given(&thread, &saved.name).await?;
            let talk = hub.talk(thread, saved, task.turn, Some(route)).await;
            *talk.task.lock().unwrap() = Some(task.task.clone());
            ask::resume(&talk, &task.task).await.and_then(fits)
        });
        true
    }

    pub(super) async fn end_mcp_tasks_but(
        self: &Arc<Self>,
        machine: MachineId,
        waited_for: &HashSet<u64>,
    ) -> Result<()> {
        let tasks = self.db.read(move |c| saved::tasks_of(c, machine)).await?;
        for task in tasks.iter().filter(|t| !waited_for.contains(&t.call)) {
            self.mcp_cancel(machine, task.call).await;
            self.end_mcp_task(machine, task.call).await;
        }
        Ok(())
    }

    async fn take_back(&self, thread: ThreadId, question: uuid::Uuid) {
        if let Err(e) = self.cancel_hub_request(thread, question).await {
            tracing::warn!(%thread, "couldn't take back an MCP server's question: {e:#}");
        }
    }

    pub(crate) async fn page_ask(
        self: &Arc<Self>,
        thread: ThreadId,
        seq: i64,
        method: &str,
        params: Value,
    ) -> Result<PageAnswer> {
        self.thread_ready(thread).await?;
        let t = self.db.thread(thread).await?;
        let t = t.ok_or_else(|| anyhow!("no such thread"))?;
        let stored = self.db.event_at(thread, seq).await?;
        let page = stored.and_then(|e| page_of(e.event));
        let page = page.ok_or_else(|| anyhow!("no such page"))?;
        let answer = self.answer_page(t, &page, method, params).await;
        Ok(match answer {
            Ok(result) => PageAnswer {
                result: Some(result),
                error: None,
            },
            Err(error) => PageAnswer {
                result: None,
                error: Some(error),
            },
        })
    }

    async fn answer_page(
        self: &Arc<Self>,
        thread: Thread,
        page: &AppPage,
        method: &str,
        params: Value,
    ) -> Result<Value, McpError> {
        let saved = self.given(&thread, &page.server).await?;
        if page.instance != Some(saved.key) {
            return Err(McpError::new(
                McpError::REFUSED,
                format!(
                    "{} has changed since this page was shown; its tool has to run again to show a new one",
                    page.server
                ),
            ));
        }
        match method {
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default();
                let lists = self.known_lists(&saved).await;
                let mut tools = lists.iter().flat_map(|l| &l.tools);
                if !tools.any(|t| t.name == name && t.for_pages()) {
                    return Err(McpError::new(
                        McpError::REFUSED,
                        format!("{} has no tool {name} for its pages", page.server),
                    ));
                }
            }
            "resources/read" => {}
            other => {
                return Err(McpError::new(
                    McpError::UNKNOWN,
                    format!("a page can't ask for {other}"),
                ));
            }
        }
        let talk = self.talk(thread, saved, String::new(), None).await;
        ask::ask(&talk, method, params).await.and_then(fits)
    }
}

fn page_of(event: Event) -> Option<Box<AppPage>> {
    let (Event::ItemStarted { item, .. } | Event::ItemCompleted { item, .. }) = event else {
        return None;
    };
    if let ItemBody::App { page } = item.body {
        Some(page)
    } else {
        None
    }
}
