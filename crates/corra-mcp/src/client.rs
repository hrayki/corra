use std::sync::{Arc, Mutex as Shelf};
use std::time::Duration;

use rmcp::model::{
    ArgumentInfo, CallToolRequest, CallToolRequestParams, CallToolResult, CancelTaskParams,
    ClientRequest, CompleteRequestParams, CompletionContext, CompletionInfo, GetPromptRequest,
    GetPromptRequestParams, GetPromptResult, GetTaskParams, GetTaskRequest, GetTaskResult,
    Implementation, InputRequest, InputRequests, InputResponses, JsonObject, ListToolsRequest,
    PaginatedRequestParams, Prompt, ReadResourceRequest, ReadResourceRequestParams,
    ReadResourceResult, Reference, Resource, ResourceTemplate, ServerCapabilities, ServerResult,
    Task, TaskPayload, Tool, UpdateTaskParams,
};
use rmcp::service::ServiceError;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio::time::Instant;
use url::Url;

use crate::apps::{self, App, AppReply, FromApp};
use crate::ask::{self, Caller};
use crate::calls::{Call, Limits};
use crate::error::{Error, HEADER_MISMATCH, LINK_NEEDED, METHOD_NOT_FOUND, Result, shorten};
use crate::http::Http;
use crate::icons::{self, Picture};
use crate::link::{Endpoint, Link, Offers, Protocol, failed};
use crate::net::Net;
use crate::signin::{Auth, Credentials, Identity, PendingSignIn, SignIn, SignInOffer};
use crate::watch::{Wanted, Watch};
use rmcp::model::Icon;

const MOST_ROUNDS: usize = 20;
const MOST_LISTED: usize = 5_000;
const MOST_PAGES_TO_LEARN: usize = 20;
const LARGEST_LIST: usize = 16 << 20;
const LONGEST_DESCRIPTION: usize = 16 << 10;
const LONGEST_INSTRUCTIONS: usize = 32 << 10;
const LONGEST_NAME: usize = 256;
const SHORTEST_POLL: Duration = Duration::from_millis(200);
const USUAL_POLL: Duration = Duration::from_secs(2);
const LONGEST_POLL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct Options {
    pub url: String,
    pub auth: Auth,
    pub known: Option<Protocol>,
    pub offers: Offers,
    pub limits: Limits,
}

impl Options {
    pub fn new(url: impl Into<String>, auth: Auth) -> Options {
        Options {
            url: url.into(),
            auth,
            known: None,
            offers: Offers::default(),
            limits: Limits::default(),
        }
    }
}

#[derive(Clone)]
pub struct Client(Arc<Inner>);

struct Inner {
    endpoint: Endpoint,
    net: Net,
    limits: Limits,
    known: Shelf<Option<Protocol>>,
    link: Mutex<Option<Arc<Link>>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Server {
    pub about: Option<Implementation>,
    pub instructions: Option<String>,
    pub capabilities: ServerCapabilities,
    pub protocol: Protocol,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Listed<T> {
    pub items: Vec<T>,
    pub fresh_for: Option<Duration>,
}

impl<T> Listed<T> {
    fn empty() -> Listed<T> {
        Listed {
            items: Vec::new(),
            fresh_for: None,
        }
    }
}

impl Client {
    pub fn new(options: Options) -> Result<Client> {
        let url = Url::parse(options.url.trim())
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
            .ok_or_else(|| Error::Settings("the address must start with https://".to_string()))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(Error::Settings(
                "put the key in its own field, not in the address".to_string(),
            ));
        }
        let net = Net::new(url.clone())?;
        let credentials = Arc::new(Credentials::new(net.clone(), url.clone(), options.auth)?);
        let endpoint = Endpoint {
            http: Http {
                client: net.typed.clone(),
                credentials,
                ear: None,
            },
            url,
            largest: options.limits.answer_bytes,
            app: Implementation::new("corra", env!("CARGO_PKG_VERSION")),
            offers: options.offers,
        };
        Ok(Client(Arc::new(Inner {
            endpoint,
            net,
            limits: options.limits,
            known: Shelf::new(options.known),
            link: Mutex::default(),
        })))
    }

    fn credentials(&self) -> &Arc<Credentials> {
        &self.0.endpoint.http.credentials
    }

    pub(crate) fn clean(&self, error: Error) -> Error {
        self.credentials().clean(error)
    }

    pub(crate) fn limits(&self) -> &Limits {
        &self.0.limits
    }

    pub(crate) async fn link(&self) -> Result<Arc<Link>> {
        let mut link = self.0.link.lock().await;
        if let Some(link) = link.as_ref().filter(|link| link.alive()) {
            return Ok(link.clone());
        }
        let known = self.known();
        let made = Arc::new(self.0.endpoint.connect(known.as_ref()).await?);
        *self.0.known.lock().unwrap_or_else(|k| k.into_inner()) = Some(made.protocol.clone());
        *link = Some(made.clone());
        Ok(made)
    }

    fn known(&self) -> Option<Protocol> {
        let known = self.0.known.lock().unwrap_or_else(|k| k.into_inner());
        known.clone()
    }

    pub async fn close(&self) {
        if let Some(link) = self.0.link.lock().await.take() {
            link.hang_up();
        }
    }

    pub async fn settled(&self) {
        self.credentials().settled().await;
    }

    pub async fn server(&self) -> Result<Server> {
        let link = self.link().await?;
        let info = link.info();
        Ok(Server {
            about: info.server_info.clone(),
            instructions: info
                .instructions
                .as_deref()
                .map(|text| shorten(text, LONGEST_INSTRUCTIONS)),
            capabilities: info.capabilities.clone(),
            protocol: link.protocol.clone(),
        })
    }

    pub async fn refresh(&self) -> Result<()> {
        self.link().await?.peer().clear_response_cache().await;
        Ok(())
    }

    pub async fn tools(&self) -> Result<Listed<Tool>> {
        let link = self.link().await?;
        let ask = |page| link.peer().list_tools(page);
        let mut tools = self
            .list(ask, |page| (page.tools, page.next_cursor, page.ttl_ms))
            .await?;
        tools.items.retain_mut(|tool| {
            tool.description = tool
                .description
                .take()
                .map(|text| shorten(&text, LONGEST_DESCRIPTION).into());
            named_well(&tool.name)
        });
        Ok(tools)
    }

    pub async fn prompts(&self) -> Result<Listed<Prompt>> {
        let link = self.link().await?;
        if link.info().capabilities.prompts.is_none() {
            return Ok(Listed::empty());
        }
        let ask = |page| link.peer().list_prompts(page);
        self.list(ask, |page| (page.prompts, page.next_cursor, page.ttl_ms))
            .await
    }

    pub async fn resources(&self) -> Result<Listed<Resource>> {
        let link = self.link().await?;
        if link.info().capabilities.resources.is_none() {
            return Ok(Listed::empty());
        }
        let ask = |page| link.peer().list_resources(page);
        self.list(ask, |page| (page.resources, page.next_cursor, page.ttl_ms))
            .await
    }

    pub async fn resource_templates(&self) -> Result<Listed<ResourceTemplate>> {
        let link = self.link().await?;
        if link.info().capabilities.resources.is_none() {
            return Ok(Listed::empty());
        }
        let ask = |page| link.peer().list_resource_templates(page);
        self.list(ask, |page| {
            (page.resource_templates, page.next_cursor, page.ttl_ms)
        })
        .await
    }

    async fn list<P, T: serde::Serialize, F>(
        &self,
        ask: impl Fn(Option<PaginatedRequestParams>) -> F,
        open: impl Fn(P) -> (Vec<T>, Option<String>, Option<u64>),
    ) -> Result<Listed<T>>
    where
        F: Future<Output = Result<P, ServiceError>>,
    {
        let reading = async {
            let mut list = Listed::empty();
            let (mut ends, mut size) = (None, 0);
            let mut params = PaginatedRequestParams::default();
            loop {
                let page = match ask(Some(params.clone())).await.map_err(failed) {
                    Ok(page) => page,
                    Err(error) if error.code() == Some(METHOD_NOT_FOUND) => return Ok(list),
                    Err(error) => return Err(self.clean(error)),
                };
                let (items, cursor, ttl) = open(page);
                let ttl = ttl.and_then(|ms| Instant::now().checked_add(Duration::from_millis(ms)));
                ends = if list.items.is_empty() {
                    ttl
                } else {
                    ends.min(ttl)
                };
                size += serde_json::to_vec(&items).map_or(0, |items| items.len());
                list.items.extend(items);
                if list.items.len() > MOST_LISTED || size > LARGEST_LIST {
                    return Err(Error::TooLarge);
                }
                if cursor.is_none() {
                    list.fresh_for = ends.map(|ends| ends - Instant::now());
                    return Ok(list);
                }
                params.cursor = cursor;
            }
        };
        tokio::time::timeout(self.0.limits.list, reading)
            .await
            .map_err(|_| Error::TimedOut)?
    }

    pub async fn complete(
        &self,
        what: Reference,
        argument: &str,
        typed: &str,
        others: std::collections::HashMap<String, String>,
    ) -> Result<CompletionInfo> {
        let link = self.link().await?;
        let mut params = CompleteRequestParams::new(what, ArgumentInfo::new(argument, typed));
        if !others.is_empty() {
            params = params.with_context(CompletionContext::with_arguments(others));
        }
        let answer = tokio::time::timeout(self.0.limits.list, link.peer().complete(params))
            .await
            .map_err(|_| Error::TimedOut)?;
        answer
            .map(|answer| answer.completion)
            .map_err(|error| self.clean(failed(error)))
    }

    pub async fn watch(&self, wanted: &Wanted) -> Result<Watch> {
        Watch::start(self.clone(), wanted).await
    }

    pub async fn call_tool(
        &self,
        name: &str,
        arguments: JsonObject,
        caller: Arc<dyn Caller>,
    ) -> Result<CallToolResult> {
        let params = CallToolRequestParams::new(name.to_string()).with_arguments(arguments);
        self.during(caller, |link, call| async move {
            if link.modern() {
                let ready = link.tools_known.get_or_try_init(|| learn_tools(&link));
                if ready.await.is_err() {
                    tracing::debug!("calling an MCP tool without having seen the list");
                }
            }
            let answer = self.rounds(&link, Asking::Tool(params), &call).await?;
            if let ServerResult::CreateTaskResult(made) = answer {
                return self.follow(&link, made.task, &call).await;
            }
            if matches!(
                answer,
                ServerResult::EmptyResult(_) | ServerResult::TaskAckResult(_)
            ) {
                return Ok(CallToolResult::default());
            }
            let ServerResult::CallToolResult(result) = answer else {
                return Err(no_answer("tools/call"));
            };
            Ok(result)
        })
        .await
    }

    pub async fn resume_task(
        &self,
        task_id: &str,
        caller: Arc<dyn Caller>,
    ) -> Result<CallToolResult> {
        self.during(caller, |link, call| async move {
            let task = self.task(&link, task_id, &call).await?;
            self.settle(&link, task, &call).await
        })
        .await
    }

    pub async fn cancel_task(&self, task_id: &str) -> Result<()> {
        let link = self.link().await?;
        let asking = link.peer().cancel_task(CancelTaskParams::new(task_id));
        tokio::time::timeout(self.0.limits.list, asking)
            .await
            .map_err(|_| Error::TimedOut)?
            .map_err(|error| self.clean(failed(error)))
    }

    pub async fn prompt(
        &self,
        name: &str,
        arguments: JsonObject,
        caller: Arc<dyn Caller>,
    ) -> Result<GetPromptResult> {
        let mut params = GetPromptRequestParams::new(name);
        params.arguments = (!arguments.is_empty()).then_some(arguments);
        self.during(caller, |link, call| async move {
            let answer = self.rounds(&link, Asking::Prompt(params), &call).await?;
            let ServerResult::GetPromptResult(result) = answer else {
                return Err(no_answer("prompts/get"));
            };
            Ok(result)
        })
        .await
    }

    pub async fn read(&self, uri: &str, caller: Arc<dyn Caller>) -> Result<ReadResourceResult> {
        let params = ReadResourceRequestParams::new(uri);
        self.during(caller, |link, call| async move {
            let answer = self.rounds(&link, Asking::Resource(params), &call).await?;
            let ServerResult::ReadResourceResult(result) = answer else {
                return Err(no_answer("resources/read"));
            };
            Ok(result)
        })
        .await
    }

    async fn during<T, F>(
        &self,
        caller: Arc<dyn Caller>,
        work: impl FnOnce(Arc<Link>, Arc<Call>) -> F,
    ) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        let link = self.link().await?;
        let call = Call::new(caller, &self.0.limits);
        let _over = call.over.clone().drop_guard();
        let _runs = link.calls.runs(&call);
        let result = tokio::select! {
            result = work(link, call.clone()) => result,
            () = call.out_of_time() => Err(Error::TimedOut),
        };
        result.map_err(|error| self.clean(error))
    }

    async fn rounds(
        &self,
        link: &Link,
        mut asking: Asking,
        call: &Arc<Call>,
    ) -> Result<ServerResult> {
        let (mut listed_again, mut links_opened) = (false, false);
        let mut waits = 0u32;
        for _ in 0..MOST_ROUNDS {
            let answer = link.send(asking.request(), call).await;
            call.heard();
            match answer {
                Ok(ServerResult::InputRequiredResult(more)) => {
                    let questions = more.input_requests.unwrap_or_default();
                    if questions.is_empty() {
                        let Some(state) = more.request_state else {
                            return Err(no_answer("a request for more"));
                        };
                        tokio::time::sleep(backoff(waits)).await;
                        waits += 1;
                        asking.retry(None, Some(state));
                        continue;
                    }
                    let answers = self.answer(questions, call).await?;
                    asking.retry(Some(answers), more.request_state);
                }
                Ok(result) => return Ok(result),
                Err(error) if error.code() == Some(HEADER_MISMATCH) && !listed_again => {
                    listed_again = true;
                    learn_tools(link).await?;
                }
                Err(error) if error.code() == Some(LINK_NEEDED) && !links_opened => {
                    links_opened = true;
                    if !self.open_links(&error, call).await {
                        return Err(error);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(Error::Protocol("it never stops asking".to_string()))
    }

    async fn answer(&self, questions: InputRequests, call: &Arc<Call>) -> Result<InputResponses> {
        let _asking = call.asking();
        let mut answers = InputResponses::new();
        for (key, question) in questions {
            let InputRequest::Elicitation(asked) = question else {
                return Err(Error::Protocol(
                    "it asked for a model's answer or for folders, which Corra doesn't offer"
                        .to_string(),
                ));
            };
            let said = ask::put(call.caller.as_ref(), asked.params).await;
            let said = serde_json::to_value(said).map_err(|_| no_answer("a question"))?;
            answers.insert(key, said);
        }
        Ok(answers)
    }

    async fn open_links(&self, error: &Error, call: &Arc<Call>) -> bool {
        let Error::Server {
            data: Some(data), ..
        } = error
        else {
            return false;
        };
        let links = data["elicitations"].as_array().cloned().unwrap_or_default();
        let _asking = call.asking();
        let mut opened = false;
        for link in links {
            let Ok(asked) = serde_json::from_value(link) else {
                return false;
            };
            let said = ask::put(call.caller.as_ref(), asked).await;
            if said.action != rmcp::model::ElicitationAction::Accept {
                return false;
            }
            opened = true;
        }
        opened
    }

    async fn task(&self, link: &Link, id: &str, call: &Arc<Call>) -> Result<GetTaskResult> {
        let request = GetTaskRequest::new(GetTaskParams::new(id));
        let answer = link.send(ClientRequest::GetTaskRequest(request), call);
        let ServerResult::GetTaskResult(task) = answer.await? else {
            return Err(no_answer("tasks/get"));
        };
        Ok(task)
    }

    async fn follow(&self, link: &Link, task: Task, call: &Arc<Call>) -> Result<CallToolResult> {
        call.caller.task(&task);
        tokio::time::sleep(poll_after(&task)).await;
        let task = self.task(link, &task.task_id, call).await?;
        self.settle(link, task, call).await
    }

    async fn settle(
        &self,
        link: &Link,
        mut found: GetTaskResult,
        call: &Arc<Call>,
    ) -> Result<CallToolResult> {
        let mut answered = std::collections::HashSet::new();
        loop {
            call.heard();
            let task = found.task.task.clone();
            call.caller.task(&task);
            let payload = found.task.payload;
            if let TaskPayload::Completed { result } = payload {
                return serde_json::from_value(Value::Object(result))
                    .map_err(|_| no_answer("a finished task"));
            }
            if let TaskPayload::Failed { error } = payload {
                let error = serde_json::from_value(Value::Object(error));
                return Err(error.map_or_else(|_| no_answer("a failed task"), Error::from_server));
            }
            if let TaskPayload::Cancelled = payload {
                return Err(Error::Cancelled);
            }
            if let TaskPayload::InputRequired { input_requests } = payload {
                let fresh: InputRequests = input_requests
                    .into_iter()
                    .filter(|(key, _)| !answered.contains(key))
                    .collect();
                if !fresh.is_empty() {
                    answered.extend(fresh.keys().cloned());
                    let answers = self.answer(fresh, call).await?;
                    let update = UpdateTaskParams::new(task.task_id.clone(), answers);
                    link.peer().update_task(update).await.map_err(failed)?;
                }
            }
            tokio::time::sleep(poll_after(&task)).await;
            found = self.task(link, &task.task_id, call).await?;
        }
    }

    pub async fn icon(&self, icon: &Icon) -> Result<Picture> {
        icons::fetch(&self.0.net, icon).await
    }

    pub async fn app(&self, uri: &str) -> Result<App> {
        if !uri.starts_with("ui://") {
            return Err(Error::Protocol("an app's address starts with ui://".into()));
        }
        let page = self.read(uri, Arc::new(())).await?;
        let (mut app, has_settings) = apps::read(uri, page.contents)?;
        if !has_settings {
            let listed = self.resources().await?;
            app.settings = apps::listed_settings(&listed.items, uri).unwrap_or_default();
        }
        Ok(app)
    }

    pub async fn from_app(&self, message: &Value, caller: Arc<dyn Caller>) -> AppReply {
        match apps::hear(message) {
            FromApp::ForTheHost => AppReply::ForTheHost,
            FromApp::Told => AppReply::Nothing,
            FromApp::Broken(answer) => AppReply::Send(answer),
            FromApp::Asked(asked) => {
                let result = self.serve_app(&asked.method, &asked.params, caller).await;
                AppReply::Send(apps::answer(&asked.id, result))
            }
        }
    }

    async fn serve_app(
        &self,
        method: &str,
        params: &Value,
        caller: Arc<dyn Caller>,
    ) -> Result<Value> {
        let text = |name: &str| {
            params[name].as_str().ok_or_else(|| Error::Server {
                code: -32602,
                message: format!("{method} needs its {name}"),
                data: None,
            })
        };
        match method {
            "ping" => Ok(json!({})),
            "tools/call" => {
                let name = text("name")?;
                let tools = self.tools().await?;
                let open = tools
                    .items
                    .iter()
                    .any(|t| t.name == name && apps::for_apps(t));
                if !open {
                    return Err(Error::Server {
                        code: -32602,
                        message: format!("{name} isn't open to apps"),
                        data: None,
                    });
                }
                let arguments = params["arguments"].as_object().cloned().unwrap_or_default();
                value(self.call_tool(name, arguments, caller).await?)
            }
            "tools/list" => {
                let mut tools = self.tools().await?.items;
                tools.retain(apps::for_apps);
                Ok(json!({ "tools": tools }))
            }
            "resources/read" => value(self.read(text("uri")?, caller).await?),
            "resources/list" => Ok(json!({ "resources": self.resources().await?.items })),
            "resources/templates/list" => {
                let templates = self.resource_templates().await?.items;
                Ok(json!({ "resourceTemplates": templates }))
            }
            "prompts/list" => Ok(json!({ "prompts": self.prompts().await?.items })),
            _ => Err(Error::Server {
                code: METHOD_NOT_FOUND,
                message: format!("{method} isn't open to apps"),
                data: None,
            }),
        }
    }

    pub async fn sign_in_offer(&self, identity: &Identity) -> Result<SignInOffer> {
        let offer = self.credentials().offer(identity).await;
        offer.map_err(|error| self.clean(error))
    }

    pub async fn start_sign_in(&self, identity: &Identity) -> Result<SignIn> {
        let started = self.credentials().start(identity).await;
        started.map_err(|error| self.clean(error))
    }

    pub async fn finish_sign_in(&self, pending: PendingSignIn, callback: &str) -> Result<()> {
        let finished = self.credentials().finish(pending, callback).await;
        finished.map_err(|error| self.clean(error))?;
        *self.0.link.lock().await = None;
        Ok(())
    }

    pub async fn sign_out(&self) -> Result<()> {
        self.close().await;
        self.credentials().sign_out().await
    }
}

enum Asking {
    Tool(CallToolRequestParams),
    Prompt(GetPromptRequestParams),
    Resource(ReadResourceRequestParams),
}

impl Asking {
    fn request(&self) -> ClientRequest {
        match self.clone_params() {
            Asking::Tool(params) => ClientRequest::CallToolRequest(CallToolRequest::new(params)),
            Asking::Prompt(params) => {
                ClientRequest::GetPromptRequest(GetPromptRequest::new(params))
            }
            Asking::Resource(params) => {
                ClientRequest::ReadResourceRequest(ReadResourceRequest::new(params))
            }
        }
    }

    fn clone_params(&self) -> Asking {
        match self {
            Asking::Tool(params) => Asking::Tool(params.clone()),
            Asking::Prompt(params) => Asking::Prompt(params.clone()),
            Asking::Resource(params) => Asking::Resource(params.clone()),
        }
    }

    fn retry(&mut self, answers: Option<InputResponses>, state: Option<String>) {
        let (input_responses, request_state) = match self {
            Asking::Tool(p) => (&mut p.input_responses, &mut p.request_state),
            Asking::Prompt(p) => (&mut p.input_responses, &mut p.request_state),
            Asking::Resource(p) => (&mut p.input_responses, &mut p.request_state),
        };
        *input_responses = answers;
        *request_state = state;
    }
}

async fn learn_tools(link: &Link) -> Result<()> {
    let mut cursor = None;
    for _ in 0..MOST_PAGES_TO_LEARN {
        let mut params = PaginatedRequestParams::default();
        params.cursor = cursor;
        let request = ListToolsRequest::with_param(params);
        let answer = link
            .peer()
            .send_request(ClientRequest::ListToolsRequest(request))
            .await;
        let ServerResult::ListToolsResult(page) = answer.map_err(failed)? else {
            return Err(no_answer("tools/list"));
        };
        if page.next_cursor.is_none() {
            return Ok(());
        }
        cursor = page.next_cursor;
    }
    Ok(())
}

fn poll_after(task: &Task) -> Duration {
    task.poll_interval_ms
        .map_or(USUAL_POLL, Duration::from_millis)
        .clamp(SHORTEST_POLL, LONGEST_POLL)
}

fn backoff(waits: u32) -> Duration {
    (SHORTEST_POLL * 2u32.saturating_pow(waits)).min(Duration::from_secs(10))
}

fn named_well(name: &str) -> bool {
    !name.is_empty() && name.len() <= LONGEST_NAME && !name.chars().any(char::is_control)
}

fn no_answer(what: &str) -> Error {
    Error::Protocol(format!("{what} came back with something else"))
}

fn value(result: impl serde::Serialize) -> Result<Value> {
    serde_json::to_value(result).map_err(|_| no_answer("the server"))
}
