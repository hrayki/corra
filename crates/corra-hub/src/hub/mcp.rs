mod stand_in;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Result, anyhow};
use async_trait::async_trait;
use corra_proto::forms;
use corra_proto::mcp::{
    AppPage, MCP_QUESTION, MCP_SERVERS, McpError, McpServer, PageAnswer, Progress, in_order,
};
use corra_proto::runner::{HubMsg, MAX_MESSAGE};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::approvals::Asked;
use super::requests::{CallRef, CallRoute};
use super::{Hub, HubRef};

const ROOM: usize = MAX_MESSAGE - (64 << 10);
const NEEDS_UPDATE: &str = "This thread's MCP servers are left out, since its machine runs an older version of Corra's runner. They come back with the next message after it has updated.";

#[async_trait]
pub trait Servers: Send + Sync {
    async fn of(&self, hub: &HubRef, thread: &Thread) -> Vec<McpServer>;

    async fn ask(&self, talk: &Talk, method: &str, params: Value) -> Result<Value, McpError>;
}

pub(super) struct Mcp {
    servers: RwLock<Option<Arc<dyn Servers>>>,
    running: Mutex<HashMap<(MachineId, u64), (ThreadId, AbortHandle)>>,
    told: Mutex<HashSet<(MachineId, ThreadId)>>,
}

impl Default for Mcp {
    fn default() -> Mcp {
        Mcp {
            servers: RwLock::new(stand_in::from_env()),
            running: Mutex::default(),
            told: Mutex::default(),
        }
    }
}

pub struct Talk {
    pub hub: HubRef,
    pub thread: Thread,
    pub server: McpServer,
    turn: String,
    route: Option<CallRef>,
    asking: AtomicUsize,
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
        let message = json!(format!("{}: {said}", self.server.shown_as()));
        let schema = &params["requestedSchema"];
        let asked = forms::of_tool(&message, &params["url"], schema, &Value::Null);
        let Some((form, questions)) = asked else {
            return json!({ "action": "decline" });
        };
        self.asking.fetch_add(1, Ordering::Relaxed);
        let request = AgentRequest::Question {
            questions,
            form: Some(Box::new(form.shown(&self.server.name, params))),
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
        let answer = answer.map_err(|_| anyhow!("the question was dropped"))?;
        let Some(answer) = answer else {
            return Ok(RequestResponse::Cancelled);
        };
        Ok(serde_json::from_str(&answer)?)
    }

    async fn left(&self) {
        let Some(route) = &self.route else {
            return std::future::pending().await;
        };
        route.gone().await;
        if self.asking.load(Ordering::Relaxed) > 0 {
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
    pub fn set_servers(&self, servers: Arc<dyn Servers>) {
        *self.mcp.servers.write().unwrap() = Some(servers);
    }

    fn mcp_servers(&self) -> Option<Arc<dyn Servers>> {
        self.mcp.servers.read().unwrap().clone()
    }

    async fn servers_of(self: &Arc<Self>, t: &Thread) -> Vec<McpServer> {
        match self.mcp_servers() {
            Some(servers) => in_order(servers.of(self, t).await),
            None => vec![],
        }
    }

    async fn given(self: &Arc<Self>, t: &Thread, server: &str) -> Result<McpServer, McpError> {
        let mut given = self.servers_of(t).await.into_iter();
        given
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

    async fn ask_server(
        &self,
        talk: &Talk,
        method: &str,
        params: Value,
    ) -> Result<Value, McpError> {
        let servers = self.mcp_servers();
        let servers = servers.ok_or_else(|| not_given(&talk.server.name))?;
        fits(servers.ask(talk, method, params).await?)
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
        let (hub, owner) = (self.clone(), thread.id);
        let work = async move {
            match hub.given(&thread, &server).await {
                Ok(server) => {
                    let talk = Talk {
                        hub: hub.clone(),
                        thread,
                        server,
                        turn,
                        route: Some(route.clone()),
                        asking: AtomicUsize::new(0),
                    };
                    tokio::select! {
                        answer = hub.ask_server(&talk, &method, params) => route.answer(answer),
                        () = talk.left() => {}
                    }
                }
                Err(e) => route.answer(Err(e)),
            }
            hub.forget_route(&route);
            hub.mcp.running.lock().unwrap().remove(&(machine, id));
        };
        let mut running = self.mcp.running.lock().unwrap();
        let task = (owner, tokio::spawn(work).abort_handle());
        if let Some((_, before)) = running.insert((machine, id), task) {
            before.abort();
        }
    }

    pub(crate) async fn mcp_cancel(&self, machine: MachineId, id: u64) {
        let stopped = self.mcp.running.lock().unwrap().remove(&(machine, id));
        let Some((thread, task)) = stopped else {
            return;
        };
        let asked = self.requests.take_asked_by(machine, id);
        task.abort();
        for question in asked {
            self.take_back(thread, question).await;
        }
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
        let server = self.given(&thread, &page.server).await?;
        match method {
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default();
                let mut tools = server.tools.iter();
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
        let talk = Talk {
            hub: self.clone(),
            thread,
            server,
            turn: String::new(),
            route: None,
            asking: AtomicUsize::new(0),
        };
        self.ask_server(&talk, method, params).await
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
