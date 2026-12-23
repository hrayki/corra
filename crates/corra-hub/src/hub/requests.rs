use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use corra_proto::runner::HubMsg;
use corra_proto::*;
use serde_json::Value;
use tokio::sync::{Notify, mpsc, oneshot, watch};

const SIGN_IN: &str = "signin-";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RequestId {
    Hub(uuid::Uuid),
    SignIn(String),
    Agent(String),
}

impl RequestId {
    pub fn hub_id(id: &str) -> Option<uuid::Uuid> {
        match RequestId::parse(id) {
            RequestId::Hub(u) => Some(u),
            RequestId::SignIn(_) | RequestId::Agent(_) => None,
        }
    }

    pub fn parse(id: &str) -> RequestId {
        if let Some(u) = id.strip_prefix(HUB_REQUEST).and_then(|u| u.parse().ok()) {
            return RequestId::Hub(u);
        }
        if id.starts_with(SIGN_IN) {
            return RequestId::SignIn(id.to_string());
        }
        RequestId::Agent(id.to_string())
    }

    pub fn is_hubs(&self) -> bool {
        matches!(self, RequestId::Hub(_))
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            RequestId::Hub(u) => write!(f, "{HUB_REQUEST}{u}"),
            RequestId::SignIn(id) | RequestId::Agent(id) => f.write_str(id),
        }
    }
}

pub struct CallRoute {
    pub machine: MachineId,
    pub id: u64,
    tx: Mutex<mpsc::UnboundedSender<HubMsg>>,
}

pub type CallRef = Arc<CallRoute>;

impl CallRoute {
    pub fn new(machine: MachineId, id: u64, tx: mpsc::UnboundedSender<HubMsg>) -> CallRef {
        Arc::new(CallRoute {
            machine,
            id,
            tx: Mutex::new(tx),
        })
    }

    pub(super) fn send(&self, msg: HubMsg) {
        if self.tx.lock().unwrap().send(msg).is_err() {
            tracing::debug!(machine = %self.machine, "a call's machine had gone when its message was sent");
        }
    }

    pub(super) fn reconnect(&self, tx: mpsc::UnboundedSender<HubMsg>) {
        *self.tx.lock().unwrap() = tx;
    }

    pub(super) fn closed(&self) -> bool {
        self.tx.lock().unwrap().is_closed()
    }

    pub fn reply(&self, result: Result<Value>) {
        let (ok, err) = match result {
            Ok(v) => (Some(v), None),
            Err(e) => (None, Some(format!("{e:#}"))),
        };
        self.send(HubMsg::CallResult {
            id: self.id,
            ok,
            err,
        });
    }
}

pub enum Waiter {
    Answer(oneshot::Receiver<RequestResponse>),
    Secret(oneshot::Receiver<Option<String>>),
}

pub(super) enum Answerer {
    Answer(oneshot::Sender<RequestResponse>),
    Secret(oneshot::Sender<Option<String>>),
}

impl Answerer {
    pub(super) fn cancel(self) {
        let gone = match self {
            Answerer::Answer(tx) => tx.send(RequestResponse::CANCELLED).is_err(),
            Answerer::Secret(tx) => tx.send(None).is_err(),
        };
        if gone {
            tracing::debug!("a cancelled request had nobody waiting on it");
        }
    }
}

#[derive(Default)]
struct Open {
    answer: Option<Answerer>,
    route: Option<CallRef>,
}

pub type PushAnswer = watch::Receiver<Option<Result<(), String>>>;

type RunnerReply = oneshot::Sender<Result<Value, String>>;

struct Answered {
    thread: ThreadId,
    response: RequestResponse,
    conn: u64,
    at: Instant,
}

const ANSWER_STANDS_FOR: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Requests {
    open: Mutex<HashMap<uuid::Uuid, Open>>,
    attached: Notify,
    answered: Mutex<HashMap<String, Answered>>,
    pushes: tokio::sync::Mutex<HashMap<String, PushAnswer>>,
    pub(super) access: tokio::sync::Mutex<()>,
    runner: Mutex<HashMap<u64, (MachineId, RunnerReply)>>,
}

impl Requests {
    pub(super) fn wait(&self, id: uuid::Uuid, secret: bool) -> Waiter {
        let (answer, waiter) = if secret {
            let (tx, rx) = oneshot::channel();
            (Answerer::Secret(tx), Waiter::Secret(rx))
        } else {
            let (tx, rx) = oneshot::channel();
            (Answerer::Answer(tx), Waiter::Answer(rx))
        };
        self.open.lock().unwrap().entry(id).or_default().answer = Some(answer);
        self.attached.notify_waiters();
        waiter
    }

    pub(super) fn waiting(&self, id: uuid::Uuid) -> bool {
        self.open
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|o| o.answer.is_some())
    }

    pub(super) fn take(&self, id: uuid::Uuid) -> Option<Answerer> {
        let mut open = self.open.lock().unwrap();
        let entry = open.get_mut(&id)?;
        let answer = entry.answer.take();
        if entry.route.is_none() {
            open.remove(&id);
        }
        answer
    }

    pub(super) fn take_secret(&self, id: uuid::Uuid) -> Option<oneshot::Sender<Option<String>>> {
        let mut open = self.open.lock().unwrap();
        let entry = open.get_mut(&id)?;
        let Some(Answerer::Secret(tx)) = entry.answer.take_if(|a| matches!(a, Answerer::Secret(_)))
        else {
            return None;
        };
        if entry.route.is_none() {
            open.remove(&id);
        }
        Some(tx)
    }

    pub(super) fn take_all(&self, id: uuid::Uuid) -> Option<Answerer> {
        self.open.lock().unwrap().remove(&id).and_then(|o| o.answer)
    }

    pub(super) fn set_route(&self, id: uuid::Uuid, route: CallRef) {
        self.open.lock().unwrap().entry(id).or_default().route = Some(route);
    }

    pub(super) fn route(&self, id: uuid::Uuid) -> Option<CallRef> {
        self.open
            .lock()
            .unwrap()
            .get(&id)
            .and_then(|o| o.route.clone())
    }

    pub(super) fn forget_route(&self, route: &CallRef) {
        self.open.lock().unwrap().retain(|_, o| {
            if o.route.as_ref().is_some_and(|r| Arc::ptr_eq(r, route)) {
                o.route = None;
            }
            o.answer.is_some() || o.route.is_some()
        });
    }

    pub(super) async fn until_waiting<F: std::future::Future<Output = bool>>(
        &self,
        id: uuid::Uuid,
        gone: impl Fn() -> F,
    ) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let attached = self.attached.notified();
            tokio::pin!(attached);
            attached.as_mut().enable();
            if self.waiting(id) || gone().await {
                return;
            }
            if tokio::time::timeout_at(deadline, attached).await.is_err() {
                return;
            }
        }
    }

    pub(super) fn answer_once(
        &self,
        request: &str,
        thread: ThreadId,
        response: &RequestResponse,
        conn: u64,
    ) -> bool {
        let mut answered = self.answered.lock().unwrap();
        if answered
            .get(request)
            .is_some_and(|a| a.at.elapsed() < ANSWER_STANDS_FOR)
        {
            return false;
        }
        let answer = Answered {
            thread,
            response: response.clone(),
            conn,
            at: Instant::now(),
        };
        answered.insert(request.to_string(), answer);
        true
    }

    pub(super) fn unanswer(&self, request: &str) {
        self.answered.lock().unwrap().remove(request);
    }

    pub(super) fn forget_answers(&self, thread: ThreadId) {
        self.answered
            .lock()
            .unwrap()
            .retain(|_, a| a.thread != thread);
    }

    pub(super) fn answers_before(
        &self,
        thread: ThreadId,
        conn: u64,
    ) -> Vec<(String, RequestResponse)> {
        let mut answered = self.answered.lock().unwrap();
        answered
            .iter_mut()
            .filter(|(_, a)| a.thread == thread && a.conn != conn)
            .map(|(request, a)| {
                a.conn = conn;
                (request.clone(), a.response.clone())
            })
            .collect()
    }

    pub(super) async fn push(
        &self,
        key: &str,
        ask: impl std::future::Future<Output = Result<Option<PushAnswer>>>,
    ) -> Result<Option<PushAnswer>> {
        let mut pushes = self.pushes.lock().await;
        if let Some(rx) = pushes.get(key) {
            return Ok(Some(rx.clone()));
        }
        let asked = ask.await?;
        if let Some(rx) = &asked {
            pushes.insert(key.to_string(), rx.clone());
        }
        Ok(asked)
    }

    pub(super) async fn pushed(&self, key: &str) {
        self.pushes.lock().await.remove(key);
    }

    pub(super) fn send_runner(
        &self,
        id: u64,
        machine: MachineId,
    ) -> oneshot::Receiver<Result<Value, String>> {
        let (tx, rx) = oneshot::channel();
        self.runner.lock().unwrap().insert(id, (machine, tx));
        rx
    }

    pub(super) fn drop_runner(&self, id: u64) {
        self.runner.lock().unwrap().remove(&id);
    }

    pub(super) fn drop_machine(&self, machine: MachineId) {
        self.runner
            .lock()
            .unwrap()
            .retain(|_, (m, _)| *m != machine);
    }

    pub(super) fn runner_answered(&self, machine: MachineId, id: u64) -> Option<RunnerReply> {
        let mut waiting = self.runner.lock().unwrap();
        match waiting.get(&id) {
            Some((m, _)) if *m == machine => waiting.remove(&id).map(|(_, tx)| tx),
            Some(_) => {
                tracing::warn!(%machine, "a machine answered a request that wasn't sent to it");
                None
            }
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_keep_their_wire_form() {
        let hub = RequestId::Hub(new_id());
        assert_eq!(RequestId::parse(&hub.to_string()), hub);
        assert!(hub.is_hubs());
        for id in ["toolu_01", "hub-not-a-uuid", "signin-claude-1"] {
            let parsed = RequestId::parse(id);
            assert!(!parsed.is_hubs(), "{id}");
            assert_eq!(parsed.to_string(), id);
        }
        assert!(matches!(
            RequestId::parse("signin-claude-1"),
            RequestId::SignIn(_)
        ));
    }
}
