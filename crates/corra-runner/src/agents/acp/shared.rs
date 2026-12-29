use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;
use tokio::sync::mpsc;

use super::AcpAgent;
use crate::agents::SessionCtx;
use crate::agents::child::JsonlChild;

static PROCESSES: LazyLock<Mutex<HashMap<String, Vec<Arc<Process>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(super) enum ProcMsg {
    Json(Value),
}

pub(super) enum Out {
    Send { value: Value },
    Kill,
}

pub(super) struct Process {
    id: u64,
    key: String,
    program: &'static str,
    tx: mpsc::UnboundedSender<Out>,
    pub state: Arc<Mutex<Route>>,
    pub init: OnceCell<Result<Value, String>>,
    done: Arc<tokio::sync::Notify>,
}

pub(super) struct Route {
    dead: bool,
    exit_code: Option<Option<i32>>,
    stderr_tail: String,
    attached: HashMap<u64, Attached>,
    pending: HashMap<u64, Pending>,
    sessions: HashMap<String, u64>,
    children: HashMap<String, u64>,
    next_req: u64,
    next_attachment: u64,
}

struct Attached {
    tx: mpsc::UnboundedSender<ProcMsg>,
    folder: PathBuf,
}

struct Pending {
    attachment: u64,
    bind_result: bool,
    bind_request: Option<String>,
}

pub(super) struct Link {
    pub proc: Arc<Process>,
    pub attachment: u64,
    inbox: mpsc::UnboundedReceiver<ProcMsg>,
    code: Option<Option<i32>>,
    released: bool,
}

impl Link {
    pub fn reserve(&mut self, method: &str, params: &Value) -> u64 {
        let mut st = self.proc.state.lock().unwrap();
        st.next_req += 1;
        let id = st.next_req;
        let (bind_request, bind_result) = match method {
            "session/load" | "session/resume" => {
                let sid = params["sessionId"].as_str().map(String::from);
                if let Some(sid) = &sid
                    && st
                        .session_owner(sid)
                        .is_none_or(|owner| owner == self.attachment)
                {
                    st.sessions.insert(sid.clone(), self.attachment);
                }
                (sid, true)
            }
            "session/new" | "session/fork" => (None, true),
            _ => (None, false),
        };
        st.pending.insert(
            id,
            Pending {
                attachment: self.attachment,
                bind_result,
                bind_request,
            },
        );
        id
    }

    pub fn cancel_request(&mut self, id: u64) {
        self.proc.state.lock().unwrap().pending.remove(&id);
    }

    pub fn send(&self, value: Value) -> Result<()> {
        self.proc
            .tx
            .send(Out::Send { value })
            .map_err(|_| anyhow!("{} closed", self.proc.program))
    }

    pub async fn next(&mut self) -> Result<Option<Value>> {
        match self.inbox.recv().await {
            Some(ProcMsg::Json(v)) => Ok(Some(v)),
            None => {
                self.code = Some(self.proc.state.lock().unwrap().exit_code.flatten());
                Ok(None)
            }
        }
    }

    pub async fn tail(&self) -> String {
        if self.code.is_none() {
            let dead = self.proc.state.lock().unwrap().dead;
            if !dead {
                let notified = self.proc.done.notified();
                match tokio::time::timeout(Duration::from_millis(500), notified).await {
                    Ok(()) => {}
                    Err(_) => {
                        tracing::debug!("{}'s end of output took too long", self.proc.program)
                    }
                }
            }
        }
        self.proc.state.lock().unwrap().stderr_tail.clone()
    }

    pub fn wait_code(&self) -> Option<i32> {
        self.code
            .flatten()
            .or_else(|| self.proc.state.lock().unwrap().exit_code.flatten())
    }

    pub fn release(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let last = {
            let mut st = self.proc.state.lock().unwrap();
            st.attached.remove(&self.attachment);
            st.pending.retain(|_, p| p.attachment != self.attachment);
            st.sessions.retain(|_, a| *a != self.attachment);
            st.children.retain(|_, a| *a != self.attachment);
            st.attached.is_empty()
        };
        if last {
            forget(&self.proc.key, self.proc.id);
            if self.proc.tx.send(Out::Kill).is_err() {
                tracing::debug!("{}'s process already stopped", self.proc.program);
            }
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.release();
    }
}

pub(super) fn key(agent: &dyn AcpAgent, ctx: &SessionCtx) -> String {
    let scope = match ctx.spec.project {
        Some(p) => format!("project:{p}"),
        None => format!("cwd:{}", ctx.cwd.display()),
    };
    let mut h = Sha256::new();
    h.update(
        serde_json::to_vec(&(
            agent.kind().as_str(),
            &scope,
            &ctx.spec.agent_env,
            &ctx.spec.context,
            &ctx.spec.rules,
            &ctx.spec.shared,
            ctx.spec.github_sign_in,
            &ctx.hub_url,
            &ctx.git_proxy,
        ))
        .unwrap_or_default(),
    );
    let sum = h.finalize();
    let hex: String = sum.iter().map(|b| format!("{b:02x}")).collect();
    format!("{scope}:{}", &hex[..32])
}

fn forget(key: &str, id: u64) {
    let Ok(mut map) = PROCESSES.lock() else {
        return;
    };
    if let Some(running) = map.get_mut(key) {
        running.retain(|p| p.id != id);
        if running.is_empty() {
            map.remove(key);
        }
    }
}

fn attach_to(proc: &Arc<Process>, state: &mut Route, folder: PathBuf) -> Link {
    state.next_attachment += 1;
    let attachment = state.next_attachment;
    let (tx, inbox) = mpsc::unbounded_channel();
    state.attached.insert(attachment, Attached { tx, folder });
    Link {
        proc: proc.clone(),
        attachment,
        inbox,
        code: None,
        released: false,
    }
}

pub(super) fn attach_or_spawn<F>(
    key: String,
    folder: &Path,
    program: &'static str,
    spawn: F,
) -> Result<Link>
where
    F: FnOnce() -> Result<JsonlChild>,
{
    let folder = folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf());
    let mut map = PROCESSES.lock().unwrap();
    for proc in map.get(&key).into_iter().flatten() {
        let mut st = proc.state.lock().unwrap();
        if !st.dead && st.attached.values().all(|a| a.folder != folder) {
            return Ok(attach_to(proc, &mut st, folder));
        }
    }
    let child = spawn()?;
    let (tx, out_rx) = mpsc::unbounded_channel();
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let state = Arc::new(Mutex::new(Route {
        dead: false,
        exit_code: None,
        stderr_tail: String::new(),
        attached: HashMap::new(),
        pending: HashMap::new(),
        sessions: HashMap::new(),
        children: HashMap::new(),
        next_req: 0,
        next_attachment: 0,
    }));
    let done = Arc::new(tokio::sync::Notify::new());
    let proc = Arc::new(Process {
        id,
        key: key.clone(),
        program,
        tx,
        state: state.clone(),
        init: OnceCell::new(),
        done: done.clone(),
    });
    let mut st = state.lock().unwrap();
    let link = attach_to(&proc, &mut st, folder);
    drop(st);
    map.entry(key.clone()).or_default().push(proc);
    drop(map);
    tokio::spawn(actor(child, key, id, state, out_rx, done));
    Ok(link)
}

async fn actor(
    mut io: JsonlChild,
    key: String,
    id: u64,
    state: Arc<Mutex<Route>>,
    mut outgoing: mpsc::UnboundedReceiver<Out>,
    done: Arc<tokio::sync::Notify>,
) {
    loop {
        tokio::select! {
            msg = io.next_json() => {
                match msg {
                    Ok(Some(v)) => dispatch(&state, v),
                    Ok(None) | Err(_) => break,
                }
            }
            cmd = outgoing.recv() => {
                match cmd {
                    Some(Out::Send { value }) => {
                        if io.write_json(&value).await.is_err() {
                            break;
                        }
                    }
                    Some(Out::Kill) | None => {
                        io.kill().await;
                        break;
                    }
                }
            }
        }
    }
    let code = io.wait().await.ok().and_then(|s| s.code());
    let tail = io.stderr_tail().await;
    finish(&state, &key, id, code, tail, &done);
}

fn finish(
    state: &Mutex<Route>,
    key: &str,
    id: u64,
    code: Option<i32>,
    tail: String,
    done: &tokio::sync::Notify,
) {
    {
        let mut st = state.lock().unwrap();
        st.dead = true;
        st.exit_code = Some(code);
        st.stderr_tail = tail;
        st.attached.clear();
        st.pending.clear();
        st.sessions.clear();
        st.children.clear();
    }
    forget(key, id);
    done.notify_waiters();
}

fn send_one(st: &Route, attachment: u64, msg: Value) {
    if let Some(to) = st.attached.get(&attachment)
        && to.tx.send(ProcMsg::Json(msg)).is_err()
    {
        tracing::debug!("a shared ACP session stopped listening");
    }
}

fn broadcast(st: &Route, msg: &Value) {
    for to in st.attached.values() {
        if to.tx.send(ProcMsg::Json(msg.clone())).is_err() {
            tracing::debug!("a shared ACP session stopped listening");
        }
    }
}

fn dispatch(state: &Mutex<Route>, msg: Value) {
    let mut st = state.lock().unwrap();
    if st.dead {
        return;
    }
    if msg.get("method").and_then(Value::as_str).is_some() {
        let params = &msg["params"];
        let root = params["rootSessionId"].as_str();
        let child = params["childSessionId"].as_str();
        if let Some(sid) = params["sessionId"].as_str() {
            if let Some(owner) = st.session_owner(sid) {
                send_one(&st, owner, msg);
            }
            return;
        }
        if root.is_some() || child.is_some() {
            let owner = root
                .and_then(|s| st.session_owner(s))
                .or_else(|| child.and_then(|s| st.session_owner(s)));
            if let (Some(owner), Some(child)) = (owner, child) {
                st.children.insert(child.to_string(), owner);
            }
            if let Some(owner) = owner {
                send_one(&st, owner, msg);
            }
            return;
        }
        broadcast(&st, &msg);
        return;
    }
    let Some(id) = msg.get("id").and_then(Value::as_u64) else {
        return;
    };
    let Some(pending) = st.pending.remove(&id) else {
        return;
    };
    if msg.get("error").is_some() {
        if let Some(bound) = &pending.bind_request
            && st.sessions.get(bound) == Some(&pending.attachment)
        {
            st.sessions.remove(bound);
        }
    } else if pending.bind_result
        && let Some(sid) = msg["result"]["sessionId"].as_str()
    {
        let unowned = st
            .session_owner(sid)
            .is_none_or(|owner| owner == pending.attachment);
        if unowned {
            st.sessions.insert(sid.to_string(), pending.attachment);
        }
    }
    send_one(&st, pending.attachment, msg);
}

impl Route {
    fn session_owner(&self, sid: &str) -> Option<u64> {
        self.sessions
            .get(sid)
            .copied()
            .or_else(|| self.children.get(sid).copied())
    }
}
