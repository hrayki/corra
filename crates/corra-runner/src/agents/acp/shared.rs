use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow};
use corra_proto::AgentKind;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio::sync::{OnceCell, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

use super::AcpAgent;
use crate::agents::SessionCtx;
use crate::agents::child::JsonlChild;

pub(super) type ReadGuard = OwnedRwLockReadGuard<()>;
pub(crate) type WriteGuard = OwnedRwLockWriteGuard<()>;

static PROCESSES: LazyLock<Mutex<HashMap<String, Arc<Process>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static GATE: LazyLock<Arc<RwLock<()>>> = LazyLock::new(|| Arc::new(RwLock::new(())));
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) async fn exclusive() -> WriteGuard {
    GATE.clone().write_owned().await
}

pub(super) async fn shared_read() -> ReadGuard {
    GATE.clone().read_owned().await
}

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
    kind: AgentKind,
    program: &'static str,
    tx: mpsc::UnboundedSender<Out>,
    pub state: Arc<Mutex<Route>>,
    pub init: OnceCell<Result<Value, String>>,
    done: Arc<tokio::sync::Notify>,
}

impl Process {
    pub fn startup_done(&self) {
        let guard = self.state.lock().unwrap().startup.take();
        drop(guard);
    }

    pub fn take_startup(&self) -> Option<ReadGuard> {
        self.state.lock().unwrap().startup.take()
    }
}

pub(super) struct Route {
    dead: bool,
    exit_code: Option<Option<i32>>,
    stderr_tail: String,
    attached: HashMap<u64, mpsc::UnboundedSender<ProcMsg>>,
    pending: HashMap<u64, Pending>,
    sessions: HashMap<String, u64>,
    children: HashMap<String, u64>,
    next_req: u64,
    next_attachment: u64,
    startup: Option<ReadGuard>,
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
    pub guards: HashMap<u64, ReadGuard>,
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
                if let Some(sid) = &sid {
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
            Some(ProcMsg::Json(v)) => {
                if v.get("method").is_none()
                    && let Some(id) = v.get("id").and_then(Value::as_u64)
                {
                    self.guards.remove(&id);
                }
                Ok(Some(v))
            }
            None => {
                self.guards.clear();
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
        self.guards.clear();
        let last = {
            let mut st = self.proc.state.lock().unwrap();
            st.attached.remove(&self.attachment);
            st.pending.retain(|_, p| p.attachment != self.attachment);
            st.sessions.retain(|_, a| *a != self.attachment);
            st.children.retain(|_, a| *a != self.attachment);
            let last = st.attached.is_empty();
            if last {
                st.startup.take();
            }
            last
        };
        if last {
            if let Ok(mut map) = PROCESSES.lock()
                && map
                    .get(&self.proc.key)
                    .is_some_and(|p| p.id == self.proc.id)
            {
                map.remove(&self.proc.key);
            }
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

fn attach_to(proc: &Arc<Process>, state: &mut Route) -> Link {
    state.next_attachment += 1;
    let attachment = state.next_attachment;
    let (tx, inbox) = mpsc::unbounded_channel();
    state.attached.insert(attachment, tx);
    Link {
        proc: proc.clone(),
        attachment,
        inbox,
        guards: HashMap::new(),
        code: None,
        released: false,
    }
}

pub(super) fn attach_or_spawn<F>(
    key: String,
    kind: AgentKind,
    program: &'static str,
    guard: ReadGuard,
    spawn: F,
) -> Result<Link>
where
    F: FnOnce() -> Result<JsonlChild>,
{
    let mut map = PROCESSES.lock().unwrap();
    if let Some(proc) = map.get(&key).cloned() {
        let mut st = proc.state.lock().unwrap();
        if !st.dead {
            let link = attach_to(&proc, &mut st);
            drop(st);
            drop(map);
            drop(guard);
            return Ok(link);
        }
        drop(st);
        map.remove(&key);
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
        startup: Some(guard),
    }));
    let done = Arc::new(tokio::sync::Notify::new());
    let proc = Arc::new(Process {
        id,
        key: key.clone(),
        kind,
        program,
        tx,
        state: state.clone(),
        init: OnceCell::new(),
        done: done.clone(),
    });
    let mut st = state.lock().unwrap();
    let link = attach_to(&proc, &mut st);
    drop(st);
    map.insert(key.clone(), proc);
    drop(map);
    tokio::spawn(actor(child, key, id, state, out_rx, done));
    Ok(link)
}

pub(super) fn attach_existing(kind: AgentKind) -> Option<Link> {
    let map = PROCESSES.lock().unwrap();
    for proc in map.values() {
        if proc.kind != kind {
            continue;
        }
        let mut st = proc.state.lock().unwrap();
        if !st.dead {
            return Some(attach_to(proc, &mut st));
        }
    }
    None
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
        st.startup.take();
        st.attached.clear();
        st.pending.clear();
        st.sessions.clear();
        st.children.clear();
    }
    if let Ok(mut map) = PROCESSES.lock()
        && map.get(key).is_some_and(|p| p.id == id)
    {
        map.remove(key);
    }
    done.notify_waiters();
}

fn send_one(st: &Route, attachment: u64, msg: Value) {
    if let Some(tx) = st.attached.get(&attachment)
        && tx.send(ProcMsg::Json(msg)).is_err()
    {
        tracing::debug!("a shared ACP session stopped listening");
    }
}

fn broadcast(st: &Route, msg: &Value) {
    for tx in st.attached.values() {
        if tx.send(ProcMsg::Json(msg.clone())).is_err() {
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
        st.sessions.insert(sid.to_string(), pending.attachment);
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
