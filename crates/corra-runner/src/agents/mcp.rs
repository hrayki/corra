pub mod answer;
mod ask;
mod given;

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow};
use corra_proto::images::ImageRef;
use corra_proto::mcp::{McpReach, Progress, in_order};
use corra_proto::{AgentKind, HarnessInfo, ThreadId, ToolDef, mcp_tool_name};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};

pub use ask::{McpAnswer, McpAsk, McpCall};
pub use given::Given;

use super::{HubCall, SessionCtx};

pub const SERVER: &str = "corra";
pub const LONGEST_CALL: Duration = Duration::from_secs(24 * 3600);
const STILL_WAITING_EVERY: Duration = Duration::from_secs(20);
const INSTRUCTIONS: &str = "Corra is the app this thread runs in. Its tools start, message and read other threads, wake this one later or when CI is done even after its machine slept, make a GitHub repo, show the user files, and ask them for a secret. To wait or be reminded, use reminders_set or github_checks rather than a scheduler or sleep of your own, which stops when the machine sleeps.";

pub type CurrentTurn = Arc<Mutex<Option<String>>>;

#[derive(Clone)]
pub struct Tools {
    thread: ThreadId,
    defs: Arc<Vec<ToolDef>>,
    hub: mpsc::UnboundedSender<HubCall>,
    looks: Looks,
}

#[derive(Clone)]
pub struct Looks {
    pub out: super::session::Out,
    pub agent: AgentKind,
    pub shelf: crate::images::Shelf,
    pub parks_results: bool,
}

pub struct Called {
    pub tool: String,
    pub input: Value,
}

impl Looks {
    async fn image(&self, path: &str) -> Result<(Value, ImageRef)> {
        use base64::Engine;
        let limits = HarnessInfo::of(self.agent)
            .images
            .of(self.out.model().as_deref())
            .clone();
        let share = crate::images::share(&limits, &self.out.held(), 1)
            .ok_or_else(|| anyhow!("the conversation already holds as many images as it takes"))?;
        let file = crate::paths::expand(path);
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let shelf = &self.shelf;
        let want = crate::images::Wanted {
            path: &file,
            name: &name,
            shown_path: path,
            limits: &limits,
            share,
        };
        let image = crate::images::take_one(want, shelf).await?;
        let data = base64::engine::general_purpose::STANDARD.encode(shelf.read(&image.sha256)?);
        let block = json!({ "type": "image", "data": data, "mimeType": image.media_type });
        Ok((block, image))
    }

    fn park(&self, called: Called, text: &str, image: Option<ImageRef>) {
        if self.parks_results {
            self.out
                .park_tool_result(called.tool, called.input, text.into(), image);
        }
    }
}

#[derive(Clone, Default)]
pub struct Notify {
    to: Option<(mpsc::UnboundedSender<Value>, Value)>,
    last: Arc<Mutex<f64>>,
}

impl Notify {
    fn of(msg: &Value, tx: &mpsc::UnboundedSender<Value>) -> Notify {
        let token = msg["params"]["_meta"]["progressToken"].clone();
        Notify {
            to: (!token.is_null()).then(|| (tx.clone(), token)),
            last: Arc::default(),
        }
    }

    fn progress(&self, now: &Progress) {
        let Some((tx, token)) = &self.to else {
            return;
        };
        let mut last = self.last.lock().unwrap();
        *last = if now.progress > *last {
            now.progress
        } else {
            *last + 0.001
        };
        let mut params = json!({ "progressToken": token, "progress": *last });
        if let Some(total) = now.total {
            params["total"] = json!(total);
        }
        if let Some(message) = &now.message {
            params["message"] = json!(message);
        }
        let note =
            json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": params });
        if tx.send(note).is_err() {
            tracing::debug!("an MCP client left before it heard of progress");
        }
    }
}

#[derive(Clone)]
pub enum Server {
    Corra(Tools),
    Given(Given),
}

impl Server {
    pub fn name(&self) -> &str {
        match self {
            Server::Corra(_) => SERVER,
            Server::Given(given) => given.name(),
        }
    }

    pub fn asks_first(&self) -> bool {
        matches!(self, Server::Given(_))
    }

    pub fn answer(&self, msg: &Value, turn: impl FnOnce() -> String, notify: Notify) -> Answer {
        match self {
            Server::Corra(tools) => tools.answer(msg, turn),
            Server::Given(given) => given.answer(msg, turn, notify),
        }
    }
}

pub fn servers(ctx: &SessionCtx, parks_results: bool) -> Vec<Server> {
    let looks = Looks {
        out: ctx.out.clone(),
        agent: ctx.spec.agent,
        shelf: crate::images::Shelf::here(),
        parks_results,
    };
    let mut all = vec![];
    if !ctx.spec.tools.is_empty() {
        let (defs, hub) = (ctx.spec.tools.clone(), ctx.hub.clone());
        let tools = Tools::new(ctx.spec.thread, defs, hub, looks.clone());
        all.push(Server::Corra(tools));
    }
    let given = in_order(ctx.spec.mcp.clone()).into_iter();
    all.extend(
        given
            .filter(|s| s.name != SERVER)
            .map(|s| Server::Given(Given::of(ctx, s, looks.clone()))),
    );
    all
}

pub fn prompt_lines(ctx: &SessionCtx) -> String {
    let reach: McpReach = HarnessInfo::of(ctx.spec.agent).mcp;
    let servers = in_order(ctx.spec.mcp.clone());
    given::prompt_lines(&servers, &reach, |name| called(ctx, name))
}

fn called(ctx: &SessionCtx, name: &str) -> String {
    super::harness(ctx.spec.agent).server_name(&ctx.cwd, name)
}

#[derive(Default)]
pub struct Running {
    tasks: JoinSet<()>,
    open: HashMap<String, AbortHandle>,
}

impl Running {
    pub fn start(
        &mut self,
        server: &Server,
        msg: &Value,
        task: impl Future<Output = ()> + Send + 'static,
    ) {
        if !server.asks_first() {
            tokio::spawn(task);
            return;
        }
        while self.tasks.try_join_next().is_some() {}
        self.open.retain(|_, task| !task.is_finished());
        let key = format!("{} {}", server.name(), msg["id"]);
        self.open.insert(key, self.tasks.spawn(task));
    }

    pub fn heard(&mut self, server: &Server, msg: &Value) {
        if msg["method"] != "notifications/cancelled" {
            return;
        }
        let key = format!("{} {}", server.name(), msg["params"]["requestId"]);
        if let Some(task) = self.open.remove(&key) {
            task.abort();
        }
    }
}

pub enum Answer {
    Now(Value),
    Later(BoxFuture<'static, Value>),
    Nothing,
}

impl Tools {
    pub fn new(
        thread: ThreadId,
        defs: Vec<ToolDef>,
        hub: mpsc::UnboundedSender<HubCall>,
        looks: Looks,
    ) -> Tools {
        Tools {
            thread,
            defs: Arc::new(defs),
            hub,
            looks,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }

    pub fn answer(&self, msg: &Value, turn: impl FnOnce() -> String) -> Answer {
        let Some(id) = msg.get("id").filter(|v| !v.is_null()).cloned() else {
            return Answer::Nothing;
        };
        let reply = |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
        match msg["method"].as_str().unwrap_or("") {
            "initialize" => {
                let version = msg["params"]["protocolVersion"]
                    .as_str()
                    .unwrap_or("2025-06-18");
                Answer::Now(reply(json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "instructions": INSTRUCTIONS,
                    "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") }
                })))
            }
            "tools/list" => {
                let list: Vec<Value> = self
                    .defs
                    .iter()
                    .map(|t| json!({ "name": t.mcp_name(), "description": t.description, "inputSchema": t.input_schema }))
                    .collect();
                Answer::Now(reply(json!({ "tools": list })))
            }
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or_default();
                let Some(def) = self.defs.iter().find(|t| t.mcp_name() == name) else {
                    let here: Vec<String> = self.defs.iter().map(ToolDef::mcp_name).collect();
                    let text = format!(
                        "There is no tool {name}. The tools here: {}.",
                        here.join(", ")
                    );
                    return Answer::Now(reply(
                        json!({ "content": [{ "type": "text", "text": text }], "isError": true }),
                    ));
                };
                let args = msg["params"]["arguments"].clone();
                let input = if args.is_null() { json!({}) } else { args };
                let called = Called {
                    tool: mcp_tool_name(SERVER, &def.mcp_name()),
                    input: input.clone(),
                };
                let (tx, rx) = tokio::sync::oneshot::channel();
                let call = HubCall {
                    thread: self.thread,
                    turn: turn(),
                    action: def.action.clone(),
                    input,
                    reply: tx,
                };
                if self.hub.send(call).is_err() {
                    tracing::warn!("the runner stopped taking calls to the hub");
                }
                let looks = self.looks.clone();
                Answer::Later(Box::pin(async move {
                    json!({ "jsonrpc": "2.0", "id": id, "result": tool_result(rx.await, &looks, called).await })
                }))
            }
            "ping" => Answer::Now(reply(json!({}))),
            other => Answer::Now(
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("no method {other}") } }),
            ),
        }
    }
}

pub struct Socket {
    pub name: String,
    pub asks_first: bool,
    pub path: PathBuf,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.task.abort();
        if let Err(e) = std::fs::remove_file(&self.path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("couldn't remove {}: {e}", self.path.display());
        }
    }
}

pub fn socket_dir() -> PathBuf {
    crate::paths::home().join(".corra/mcp")
}

impl Socket {
    pub fn command(&self) -> Result<(String, [String; 2])> {
        let exe = std::env::current_exe()?.to_string_lossy().into_owned();
        let args = [
            "mcp-bridge".into(),
            self.path.to_string_lossy().into_owned(),
        ];
        Ok((exe, args))
    }
}

pub fn serve_all(ctx: &SessionCtx, turn: &CurrentTurn) -> Result<Vec<Socket>> {
    let thread = ctx.spec.thread;
    let all = servers(ctx, true).into_iter().enumerate();
    all.map(|(n, server)| {
        let file = match server {
            Server::Corra(_) => format!("{thread}.sock"),
            Server::Given(_) => format!("{thread}.{n}.sock"),
        };
        serve(server, turn.clone(), &socket_dir(), &file)
    })
    .collect()
}

fn serve(server: Server, turn: CurrentTurn, dir: &std::path::Path, file: &str) -> Result<Socket> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = dir.join(file);
    if let Err(e) = std::fs::remove_file(&path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("couldn't remove the old {}: {e}", path.display());
    }
    let listener = UnixListener::bind(&path)?;
    let (name, asks_first) = (server.name().to_string(), server.asks_first());
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(connection(stream, server.clone(), turn.clone()));
        }
    });
    Ok(Socket {
        name,
        asks_first,
        path,
        task,
    })
}

async fn connection(stream: UnixStream, server: Server, turn: CurrentTurn) {
    let (read, write) = stream.into_split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut write = write;
        while let Some(v) = rx.recv().await {
            let mut line = v.to_string();
            line.push('\n');
            if write.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    let send = |tx: &mpsc::UnboundedSender<Value>, v: Value| {
        if tx.send(v).is_err() {
            tracing::debug!("an MCP client left before its answer");
        }
    };
    let mut running = Running::default();
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let notify = Notify::of(&msg, &tx);
        let now = || turn.lock().unwrap().clone().unwrap_or_default();
        match server.answer(&msg, now, notify.clone()) {
            Answer::Now(v) => send(&tx, v),
            Answer::Later(f) => {
                let tx = tx.clone();
                running.start(&server, &msg, async move {
                    send(&tx, answered(f, &notify).await);
                });
            }
            Answer::Nothing => running.heard(&server, &msg),
        }
    }
    drop(running);
    drop(tx);
    if let Err(e) = writer.await {
        tracing::debug!("an MCP connection's writer stopped: {e}");
    }
}

async fn answered(mut answer: BoxFuture<'static, Value>, notify: &Notify) -> Value {
    let mut waited = tokio::time::interval(STILL_WAITING_EVERY);
    waited.tick().await;
    loop {
        tokio::select! {
            v = &mut answer => return v,
            _ = waited.tick() => notify.progress(&Progress::default()),
        }
    }
}

pub async fn tool_result(
    r: Result<Result<Value, String>, tokio::sync::oneshot::error::RecvError>,
    looks: &Looks,
    called: Called,
) -> Value {
    let said = |text: String| json!({ "type": "text", "text": text });
    match r {
        Ok(Ok(Value::String(s))) => {
            looks.park(called, &s, None);
            json!({ "content": [said(s)] })
        }
        Ok(Ok(v)) => {
            let image = v["image"]["path"].as_str().map(String::from);
            let text = v.to_string();
            let Some(path) = image else {
                looks.park(called, &text, None);
                return json!({ "content": [said(text)] });
            };
            match looks.image(&path).await {
                Ok((block, image)) => {
                    looks.park(called, &text, Some(image));
                    json!({ "content": [said(text), block] })
                }
                Err(e) => {
                    let text = format!("{text}\n\nIt couldn't come back as an image: {e:#}");
                    looks.park(called, &text, None);
                    json!({ "content": [said(text)] })
                }
            }
        }
        Ok(Err(e)) => {
            looks.park(called, &e, None);
            json!({ "content": [said(e)], "isError": true })
        }
        Err(_) => json!({ "content": [said("the call was dropped".into())], "isError": true }),
    }
}

pub async fn bridge(path: &str) -> Result<()> {
    let stream = UnixStream::connect(path).await?;
    let (mut read, mut write) = stream.into_split();
    let mut stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    tokio::select! {
        r = tokio::io::copy(&mut stdin, &mut write) => { r?; }
        r = tokio::io::copy(&mut read, &mut stdout) => { r?; }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn ask(w: &mut tokio::net::unix::OwnedWriteHalf, msg: Value) {
        let mut l = msg.to_string();
        l.push('\n');
        w.write_all(l.as_bytes()).await.unwrap();
    }

    async fn heard(
        lines: &mut tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
    ) -> Value {
        let l = tokio::time::timeout(std::time::Duration::from_secs(5), lines.next_line())
            .await
            .expect("the server went quiet")
            .unwrap()
            .expect("the server hung up");
        serde_json::from_str(&l).unwrap()
    }

    #[tokio::test]
    async fn a_tool_call_over_the_socket_reaches_the_hub_in_the_current_turn_and_answers_its_id() {
        let dir = tempfile::tempdir().unwrap();
        let thread = corra_proto::new_id();
        let (hub, mut calls) = mpsc::unbounded_channel::<HubCall>();
        let (out, _events) = mpsc::unbounded_channel();
        let tools = Tools::new(
            thread,
            vec![ToolDef {
                action: "threads.list".into(),
                description: "List threads".into(),
                input_schema: json!({ "type": "object" }),
            }],
            hub,
            Looks {
                out: super::super::session::Out::new(out),
                agent: AgentKind::Claude,
                shelf: crate::images::Shelf::at(dir.path().join("shelf")),
                parks_results: false,
            },
        );
        let turn = CurrentTurn::default();
        *turn.lock().unwrap() = Some("t1".into());
        let server = serve(Server::Corra(tools), turn, dir.path(), "corra.sock").unwrap();
        let (r, mut w) = UnixStream::connect(&server.path)
            .await
            .unwrap()
            .into_split();
        let mut lines = BufReader::new(r).lines();

        ask(&mut w, json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26" } })).await;
        let init = heard(&mut lines).await;
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], SERVER);

        ask(
            &mut w,
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await;
        ask(
            &mut w,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        )
        .await;
        let list = heard(&mut lines).await;
        assert_eq!(list["id"], 2);
        assert_eq!(list["result"]["tools"][0]["name"], "threads_list");

        ask(&mut w, json!({ "jsonrpc": "2.0", "id": "c", "method": "tools/call", "params": { "name": "threads_list" } })).await;
        let call = tokio::time::timeout(std::time::Duration::from_secs(5), calls.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (call.thread, call.turn.as_str(), call.action.as_str()),
            (thread, "t1", "threads.list")
        );
        assert_eq!(call.input, json!({}));
        call.reply.send(Ok(json!("two threads"))).unwrap();
        let answered = heard(&mut lines).await;
        assert_eq!(answered["id"], "c");
        assert_eq!(answered["result"]["content"][0]["text"], "two threads");

        ask(
            &mut w,
            json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" }),
        )
        .await;
        assert_eq!(heard(&mut lines).await["error"]["code"], -32601);
        let path = server.path.clone();
        drop(server);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn a_fetched_image_comes_back_as_an_image_the_agent_can_take() {
        use base64::Engine;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big.png");
        image::RgbImage::from_fn(2700, 900, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 90])
        })
        .save(&file)
        .unwrap();
        let (out, _events) = mpsc::unbounded_channel();
        let looks = Looks {
            out: super::super::session::Out::new(out),
            agent: AgentKind::Claude,
            shelf: crate::images::Shelf::at(dir.path().join("shelf")),
            parks_results: true,
        };
        let path = file.to_string_lossy().into_owned();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tx.send(Ok(json!({ "path": path, "image": { "path": path } })))
            .unwrap();
        let args = json!({ "thread": "a1b2c3", "path": "big.png" });
        let called = Called {
            tool: "corra.files_fetch".into(),
            input: args.clone(),
        };
        let result = tool_result(rx.await, &looks, called).await;
        let content = result["content"].as_array().unwrap();
        assert!(content[0]["text"].as_str().unwrap().contains("big.png"));
        assert_eq!(content[1]["type"], "image");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(content[1]["data"].as_str().unwrap())
            .unwrap();
        let shown = image::load_from_memory(&bytes).unwrap();
        let limits = HarnessInfo::of(AgentKind::Claude).images.of(None).clone();
        assert!(shown.width().max(shown.height()) <= limits.long_edge);
        assert!(bytes.len() as u64 <= limits.image_bytes);
        assert_eq!(looks.out.held().all.count, 1);
        assert_eq!(
            looks
                .out
                .take_tool_result("corra.files_fetch", &args)
                .map(|r| r.images.len()),
            Some(1)
        );
        assert_eq!(looks.out.held().all.count, 0);
    }
}
