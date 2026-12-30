use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use futures_util::StreamExt;
use serde_json::Value;
use tokio::sync::{MutexGuard, Notify, mpsc, watch};

use crate::agents::child::JsonlChild;

const STARTS_IN: Duration = Duration::from_secs(60);
const ANSWERS_IN: Duration = Duration::from_secs(60);
const CLOSES_IN: Duration = Duration::from_secs(3);
const RECONNECTS_AFTER: Duration = Duration::from_millis(200);
const MOST_RECONNECTS: u32 = 50;
const MOST_STARTS: u32 = 3;
pub(super) const PASSWORD: &str = "OPENCODE_PASSWORD";

const HEARD: &[&str] = &[
    "agent.updated",
    "command.updated",
    "experimental.job.updated",
    "form.cancelled",
    "form.created",
    "form.replied",
    "location.shutdown",
    "mcp.status.changed",
    "model.updated",
    "permission.asked",
    "permission.replied",
    "plugin.updated",
    "provider.updated",
    "session.agent.selected",
    "session.compaction.ended",
    "session.compaction.failed",
    "session.compaction.started",
    "session.created",
    "session.execution.failed",
    "session.execution.interrupted",
    "session.execution.started",
    "session.execution.succeeded",
    "session.inbox.delivered",
    "session.model.selected",
    "session.reasoning.delta",
    "session.reasoning.ended",
    "session.reasoning.started",
    "session.renamed",
    "session.retry.scheduled",
    "session.step.ended",
    "session.step.failed",
    "session.step.started",
    "session.text.delta",
    "session.text.ended",
    "session.text.started",
    "session.tool.called",
    "session.tool.failed",
    "session.tool.input.delta",
    "session.tool.input.started",
    "session.tool.progress",
    "session.tool.success",
    "shell.created",
    "shell.exited",
];

static SERVERS: LazyLock<Mutex<HashMap<String, Vec<Arc<Server>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static FIRST_START: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static NEXT: AtomicU64 = AtomicU64::new(1);

pub(super) enum Heard {
    Event(Value),
    Missed,
}

#[derive(Clone, Debug)]
enum Start {
    Starting,
    Ready(String),
    Failed(String),
}

pub(super) struct Server {
    id: u64,
    key: String,
    http: reqwest::Client,
    password: String,
    start: watch::Sender<Start>,
    route: Mutex<Route>,
    stop: Notify,
}

#[derive(Default)]
struct Route {
    dead: bool,
    code: Option<i32>,
    tail: String,
    attached: HashMap<u64, Attached>,
    sessions: HashMap<String, u64>,
    shells: HashMap<String, u64>,
    next: u64,
}

struct Attached {
    tx: mpsc::UnboundedSender<Heard>,
    folder: PathBuf,
}

pub(super) struct Link {
    pub(super) server: Arc<Server>,
    attachment: u64,
    folder: PathBuf,
    inbox: mpsc::UnboundedReceiver<Heard>,
}

#[derive(Debug)]
pub(super) struct Refused(String);

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

fn canonical(folder: &Path) -> PathBuf {
    folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf())
}

pub(super) fn attach(
    key: String,
    folder: &Path,
    password: String,
    spawn: impl FnMut(&str) -> Result<JsonlChild> + Send + 'static,
) -> Result<Link> {
    let folder = canonical(folder);
    let mut all = SERVERS.lock().unwrap();
    for server in all.get(&key).into_iter().flatten() {
        let mut route = server.route.lock().unwrap();
        if !route.dead && route.attached.values().all(|a| a.folder != folder) {
            return Ok(attach_to(server, &mut route, folder));
        }
    }
    let server = Arc::new(Server {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        key: key.clone(),
        http: crate::tls::third_party_http_builder().no_proxy().build()?,
        password,
        start: watch::Sender::new(Start::Starting),
        route: Mutex::default(),
        stop: Notify::new(),
    });
    let link = attach_to(&server, &mut server.route.lock().unwrap(), folder);
    all.entry(key).or_default().push(server.clone());
    drop(all);
    tokio::spawn(keep(server, spawn));
    Ok(link)
}

fn attach_to(server: &Arc<Server>, route: &mut Route, folder: PathBuf) -> Link {
    route.next += 1;
    let attachment = route.next;
    let (tx, inbox) = mpsc::unbounded_channel();
    let attached = Attached {
        tx,
        folder: folder.clone(),
    };
    route.attached.insert(attachment, attached);
    Link {
        server: server.clone(),
        attachment,
        folder,
        inbox,
    }
}

fn forget(server: &Server) {
    let mut all = SERVERS.lock().unwrap();
    if let Some(running) = all.get_mut(&server.key) {
        running.retain(|s| s.id != server.id);
        if running.is_empty() {
            all.remove(&server.key);
        }
    }
}

async fn keep(server: Arc<Server>, mut spawn: impl FnMut(&str) -> Result<JsonlChild>) {
    let mut tries = 0;
    let (code, tail, failed) = loop {
        tries += 1;
        let first = FIRST_START.lock().await;
        let first = (!database_made()).then_some(first);
        let mut io = match spawn(&server.password) {
            Ok(io) => io,
            Err(e) => break (None, String::new(), format!("{e:#}")),
        };
        let mut stopped = false;
        let failed = tokio::select! {
            () = server.stop.notified() => {
                stopped = true;
                None
            }
            served = serve(&server, &mut io, first) => served.err(),
        };
        io.close(CLOSES_IN).await;
        let code = io.wait().await.ok().and_then(|s| s.code());
        let tail = io.stderr_tail().await;
        let began = !matches!(*server.start.borrow(), Start::Starting);
        if stopped || began || tries == MOST_STARTS {
            let failed = failed.map_or_else(|| "it stopped".into(), |e| format!("{e:#}"));
            break (code, tail, failed);
        }
        tracing::warn!("OpenCode's server didn't start, trying again: {tail}");
    };
    forget(&server);
    *server.route.lock().unwrap() = Route {
        dead: true,
        code,
        tail,
        ..Route::default()
    };
    server.start.send_if_modified(|s| {
        let waiting = matches!(s, Start::Starting);
        if waiting {
            *s = Start::Failed(failed);
        }
        waiting
    });
}

fn database_made() -> bool {
    super::database::folder().is_none_or(|f| f.join("opencode.db").exists())
}

async fn serve(
    server: &Arc<Server>,
    io: &mut JsonlChild,
    first: Option<MutexGuard<'_, ()>>,
) -> Result<()> {
    let said = tokio::time::timeout(STARTS_IN, io.next_json())
        .await
        .map_err(|_| anyhow!("OpenCode's server took too long to start"))??;
    let Some(url) = said.as_ref().and_then(|s| s["url"].as_str()) else {
        bail!("OpenCode's server didn't start");
    };
    let mut events = server.listen(url).await?;
    drop(first);
    server.start.send_replace(Start::Ready(url.to_string()));
    loop {
        tokio::select! {
            said = io.next_json() => {
                if !matches!(said, Ok(Some(_))) {
                    return Ok(());
                }
            }
            event = events.next() => match event {
                Some(event) => server.route.lock().unwrap().tell(event),
                None => {
                    events = server.listen_again(url).await?;
                    server.route.lock().unwrap().missed();
                }
            }
        }
    }
}

struct Events {
    body: futures_util::stream::BoxStream<'static, reqwest::Result<Vec<u8>>>,
    buf: Vec<u8>,
}

impl Events {
    async fn next(&mut self) -> Option<Value> {
        let mut seen = 0;
        loop {
            while let Some(at) = self.buf[seen..].iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=seen + at).collect();
                seen = 0;
                if let Some(data) = line.strip_prefix(b"data:")
                    && let Ok(event) = serde_json::from_slice(data)
                {
                    return Some(event);
                }
            }
            seen = self.buf.len();
            match self.body.next().await {
                Some(Ok(more)) => self.buf.extend_from_slice(&more),
                Some(Err(e)) => {
                    tracing::debug!("OpenCode's events stopped: {e}");
                    return None;
                }
                None => return None,
            }
        }
    }
}

impl Server {
    async fn listen(&self, url: &str) -> Result<Events> {
        let types: Vec<(&str, &str)> = HEARD.iter().map(|t| ("types", *t)).collect();
        let said = self
            .http
            .get(format!("{url}/api/event"))
            .basic_auth("opencode", Some(&self.password))
            .query(&types)
            .send()
            .await?
            .error_for_status()?;
        Ok(Events {
            body: said.bytes_stream().map(|b| b.map(|b| b.to_vec())).boxed(),
            buf: vec![],
        })
    }

    async fn listen_again(&self, url: &str) -> Result<Events> {
        let mut tries = 0;
        loop {
            tokio::time::sleep(RECONNECTS_AFTER).await;
            tries += 1;
            match self.listen(url).await {
                Err(e) if tries < MOST_RECONNECTS => {
                    tracing::debug!("couldn't hear OpenCode's events again: {e:#}");
                }
                heard => return heard,
            }
        }
    }

    async fn url(&self) -> Result<String, Refused> {
        let mut start = self.start.subscribe();
        let now = start
            .wait_for(|s| !matches!(s, Start::Starting))
            .await
            .map(|s| s.clone());
        match now {
            Ok(Start::Ready(url)) => Ok(url),
            Ok(Start::Failed(why)) => Err(Refused(why)),
            Ok(Start::Starting) | Err(_) => Err(Refused("OpenCode's server stopped".into())),
        }
    }

    async fn ask(
        &self,
        method: reqwest::Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Value, Refused> {
        let said = self.send(method, path, query, body).await?;
        Ok(serde_json::from_slice(&said).unwrap_or_default())
    }

    async fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Vec<u8>, Refused> {
        let url = self.url().await?;
        let failed = |e: reqwest::Error| {
            Refused(format!(
                "OpenCode's server didn't answer: {}",
                e.without_url()
            ))
        };
        let mut req = self
            .http
            .request(method, format!("{url}{path}"))
            .basic_auth("opencode", Some(&self.password))
            .timeout(ANSWERS_IN)
            .query(query);
        if let Some(body) = body {
            req = req.json(body);
        }
        let said = req.send().await.map_err(failed)?;
        let status = said.status();
        let bytes = said.bytes().await.map_err(failed)?;
        if status.is_success() {
            return Ok(bytes.to_vec());
        }
        let value: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        Err(Refused(match value["message"].as_str() {
            Some(message) => message.to_string(),
            None => format!("OpenCode's server answered {status}"),
        }))
    }

    pub(super) async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, Refused> {
        self.ask(reqwest::Method::GET, path, query, None).await
    }

    pub(super) async fn post(&self, path: &str, body: Value) -> Result<Value, Refused> {
        self.ask(reqwest::Method::POST, path, &[], Some(&body))
            .await
    }

    pub(super) async fn post_with(
        &self,
        path: &str,
        query: &[(&str, &str)],
        body: Value,
    ) -> Result<Value, Refused> {
        self.ask(reqwest::Method::POST, path, query, Some(&body))
            .await
    }

    pub(super) async fn patch(&self, path: &str, body: Value) -> Result<Value, Refused> {
        self.ask(reqwest::Method::PATCH, path, &[], Some(&body))
            .await
    }

    pub(super) async fn put(
        &self,
        path: &str,
        query: &[(&str, &str)],
        body: Value,
    ) -> Result<Value, Refused> {
        self.ask(reqwest::Method::PUT, path, query, Some(&body))
            .await
    }

    pub(super) async fn delete(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Value, Refused> {
        self.ask(reqwest::Method::DELETE, path, query, None).await
    }
}

impl Link {
    pub(super) async fn next(&mut self) -> Option<Heard> {
        self.inbox.recv().await
    }

    pub(super) fn folder(&self) -> String {
        self.folder.to_string_lossy().into_owned()
    }

    pub(super) fn own(&self, session: &str) {
        let mut route = self.server.route.lock().unwrap();
        route.sessions.insert(session.to_string(), self.attachment);
    }

    pub(super) fn ended(&self) -> (Option<i32>, String) {
        let route = self.server.route.lock().unwrap();
        (route.code, route.tail.clone())
    }

    pub(super) async fn over(&self) -> (Option<i32>, String) {
        for _ in 0..50 {
            if self.server.route.lock().unwrap().dead {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.ended()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let last = {
            let mut route = self.server.route.lock().unwrap();
            route.attached.remove(&self.attachment);
            route.sessions.retain(|_, a| *a != self.attachment);
            route.shells.retain(|_, a| *a != self.attachment);
            route.attached.is_empty()
        };
        if last {
            forget(&self.server);
            self.server.stop.notify_one();
        }
    }
}

impl Route {
    fn send(&self, to: u64, heard: Heard) {
        if let Some(a) = self.attached.get(&to)
            && a.tx.send(heard).is_err()
        {
            tracing::debug!("an OpenCode session stopped listening");
        }
    }

    fn missed(&self) {
        for a in self.attached.values() {
            if a.tx.send(Heard::Missed).is_err() {
                tracing::debug!("an OpenCode session stopped listening");
            }
        }
    }

    fn owner(&mut self, event: &Value) -> Option<u64> {
        let data = &event["data"];
        match event["type"].as_str()? {
            "session.created" => {
                let owner = *self.sessions.get(data["parentID"].as_str()?)?;
                let child = data["sessionID"].as_str()?.to_string();
                self.sessions.insert(child, owner);
                Some(owner)
            }
            "shell.created" => {
                let of = data["info"]["metadata"]["sessionID"].as_str()?;
                let owner = *self.sessions.get(of)?;
                let shell = data["info"]["id"].as_str()?.to_string();
                self.shells.insert(shell, owner);
                Some(owner)
            }
            "shell.exited" => self.shells.remove(data["id"].as_str()?),
            "form.created" => {
                let of = data["form"]["sessionID"].as_str()?;
                self.sessions.get(of).copied()
            }
            "experimental.job.updated" => {
                let of = data["info"]["sessionID"].as_str()?;
                self.sessions.get(of).copied()
            }
            _ => self.sessions.get(data["sessionID"].as_str()?).copied(),
        }
    }

    fn tell(&mut self, event: Value) {
        if let Some(owner) = self.owner(&event) {
            self.send(owner, Heard::Event(event));
            return;
        }
        let kind = event["type"].as_str().unwrap_or_default();
        if kind.starts_with("session.") || kind.starts_with("shell.") {
            return;
        }
        let Some(folder) = event["location"]["directory"].as_str() else {
            return;
        };
        let folder = canonical(Path::new(folder));
        let there = self.attached.iter().find(|(_, a)| a.folder == folder);
        if let Some(to) = there.map(|(id, _)| *id) {
            self.send(to, Heard::Event(event));
        }
    }
}

pub(super) fn part(id: &str) -> String {
    id.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}
