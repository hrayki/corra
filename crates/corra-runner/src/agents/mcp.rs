use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use corra_proto::{ThreadId, ToolDef};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;

use super::HubCall;

pub const SERVER: &str = "corra";

pub type CurrentTurn = Arc<Mutex<Option<String>>>;

#[derive(Clone)]
pub struct Tools {
    thread: ThreadId,
    defs: Arc<Vec<ToolDef>>,
    hub: mpsc::UnboundedSender<HubCall>,
}

pub enum Answer {
    Now(Value),
    Later(BoxFuture<'static, Value>),
    Nothing,
}

impl Tools {
    pub fn new(thread: ThreadId, defs: Vec<ToolDef>, hub: mpsc::UnboundedSender<HubCall>) -> Tools {
        Tools {
            thread,
            defs: Arc::new(defs),
            hub,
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
                    return Answer::Now(reply(
                        json!({ "content": [{ "type": "text", "text": format!("unknown tool {name}") }], "isError": true }),
                    ));
                };
                let args = msg["params"]["arguments"].clone();
                let (tx, rx) = tokio::sync::oneshot::channel();
                let call = HubCall {
                    thread: self.thread,
                    turn: turn(),
                    action: def.action.clone(),
                    input: if args.is_null() { json!({}) } else { args },
                    reply: tx,
                };
                if self.hub.send(call).is_err() {
                    tracing::warn!("the runner stopped taking calls to the hub");
                }
                Answer::Later(Box::pin(async move {
                    json!({ "jsonrpc": "2.0", "id": id, "result": tool_result(rx.await) })
                }))
            }
            "ping" => Answer::Now(reply(json!({}))),
            other => Answer::Now(
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("no method {other}") } }),
            ),
        }
    }
}

pub struct McpServer {
    pub path: PathBuf,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for McpServer {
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
    crate::files::home().join(".corra/mcp")
}

pub fn serve(tools: Tools, turn: CurrentTurn, dir: &std::path::Path) -> Result<McpServer> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = dir.join(format!("{}.sock", tools.thread));
    if let Err(e) = std::fs::remove_file(&path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("couldn't remove the old {}: {e}", path.display());
    }
    let listener = UnixListener::bind(&path)?;
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(connection(stream, tools.clone(), turn.clone()));
        }
    });
    Ok(McpServer { path, task })
}

async fn connection(stream: UnixStream, tools: Tools, turn: CurrentTurn) {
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
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match tools.answer(&msg, || turn.lock().unwrap().clone().unwrap_or_default()) {
            Answer::Now(v) => send(&tx, v),
            Answer::Later(f) => {
                let tx = tx.clone();
                tokio::spawn(async move { send(&tx, f.await) });
            }
            Answer::Nothing => {}
        }
    }
    drop(tx);
    if let Err(e) = writer.await {
        tracing::debug!("an MCP connection's writer stopped: {e}");
    }
}

pub fn tool_result(
    r: Result<Result<Value, String>, tokio::sync::oneshot::error::RecvError>,
) -> Value {
    match r {
        Ok(Ok(v)) => match (v["image"]["data"].as_str(), v["image"]["mime"].as_str()) {
            (Some(data), Some(mime)) => json!({ "content": [
                { "type": "text", "text": v["text"].as_str().unwrap_or_default() },
                { "type": "image", "data": data, "mimeType": mime }
            ] }),
            _ => {
                let text = match &v {
                    Value::String(s) => s.clone(),
                    other => serde_json::to_string_pretty(other).unwrap_or_default(),
                };
                json!({ "content": [{ "type": "text", "text": text }] })
            }
        },
        Ok(Err(e)) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
        Err(_) => {
            json!({ "content": [{ "type": "text", "text": "the call was dropped" }], "isError": true })
        }
    }
}

pub fn shared_mcp_path() -> PathBuf {
    crate::files::home().join(".corra/kit/shared/mcp.json")
}

pub fn acp_shared_servers(path: &std::path::Path) -> Vec<Value> {
    let Ok(bytes) = std::fs::read(path) else {
        return vec![];
    };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
        return vec![];
    };
    let Some(map) = v["mcpServers"].as_object() else {
        return vec![];
    };
    let mut out = vec![];
    for (name, cfg) in map {
        if name == SERVER {
            continue;
        }
        let Some(command) = cfg["command"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let args: Vec<Value> = cfg["args"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a.as_str().map(|s| json!(s)))
            .collect();
        let env: Vec<Value> = cfg["env"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some(json!({ "name": k, "value": v.as_str()? })))
            .collect();
        out.push(json!({
            "name": name,
            "command": command,
            "args": args,
            "env": env,
        }));
    }
    out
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
        let tools = Tools::new(
            thread,
            vec![ToolDef {
                action: "threads.list".into(),
                description: "List threads".into(),
                input_schema: json!({ "type": "object" }),
            }],
            hub,
        );
        let turn = CurrentTurn::default();
        *turn.lock().unwrap() = Some("t1".into());
        let server = serve(tools, turn, dir.path()).unwrap();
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

    #[test]
    fn acp_shared_servers_converts_claude_format_and_skips_corra() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&json!({
                "mcpServers": {
                    "corra": { "command": "corra-runner", "args": ["mcp"] },
                    "docs": {
                        "command": "npx",
                        "args": ["-y", "docs-mcp"],
                        "env": { "API_KEY": "secret" }
                    },
                    "empty": { "args": [] }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let servers = acp_shared_servers(&path);
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0]["name"], "docs");
        assert_eq!(servers[0]["command"], "npx");
        assert_eq!(servers[0]["args"], json!(["-y", "docs-mcp"]));
        assert_eq!(
            servers[0]["env"],
            json!([{ "name": "API_KEY", "value": "secret" }])
        );
        assert!(acp_shared_servers(&dir.path().join("missing.json")).is_empty());
    }
}
