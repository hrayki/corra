use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::runner::{HubMsg, WaitingCall};
use corra_proto::*;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};

use super::Hub;
use crate::db::{Readable, from_json, json, opt_uuid, uuid};

const RESTARTED: &str = "The hub restarted while this waited for a yes, so the request was cancelled. Ask the agent to try again.";
const DROPPED: &str = "The agent stopped waiting for this when its machine lost the connection to the hub, so the request was cancelled. Ask the agent to try again.";
const NOT_BACK: &str = "The agent's machine hasn't reconnected since the hub restarted, so this can't go through yet. Try again in a moment.";

#[derive(Clone, Debug)]
pub struct Approval {
    pub thread: ThreadId,
    pub machine: Option<MachineId>,
    pub turn: String,
    pub action: String,
    pub input: Value,
    pub call: Option<u64>,
}

fn row_approval(r: &rusqlite::Row) -> rusqlite::Result<(String, Approval)> {
    Ok((
        r.get(0)?,
        Approval {
            thread: uuid(r.get(1)?),
            machine: opt_uuid(r.get(2)?),
            turn: r.get(3)?,
            action: r.get(4)?,
            input: from_json(5, r.get(5)?)?,
            call: r.get::<_, Option<i64>>(6)?.map(|c| c as u64),
        },
    ))
}

const APPROVAL_COLUMNS: &str =
    "SELECT id, thread, machine, turn, action, input, call FROM approvals";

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

    fn send(&self, msg: HubMsg) {
        let _ = self.tx.lock().unwrap().send(msg);
    }

    fn closed(&self) -> bool {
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

pub type PushAnswer = watch::Receiver<Option<Result<(), String>>>;

impl Hub {
    pub fn approval(&self, id: &str) -> Option<Approval> {
        let found = self.db.with(|c| {
            c.query_row(
                &format!("{APPROVAL_COLUMNS} WHERE id = ?1"),
                [id],
                row_approval,
            )
            .optional()
        });
        found
            .unwrap_or_else(|e| {
                tracing::warn!(approval = id, "couldn't read an approval: {e:#}");
                None
            })
            .map(|(_, a)| a)
    }

    fn approvals(&self) -> Result<Vec<(String, Approval)>> {
        self.db.with(|c| {
            c.prepare(APPROVAL_COLUMNS)?
                .query_map([], row_approval)?
                .readable("the approvals")
        })
    }

    fn forget_approval(&self, id: &str) {
        if let Err(e) = self
            .db
            .with(|c| c.execute("DELETE FROM approvals WHERE id = ?1", [id]))
        {
            tracing::warn!(approval = id, "couldn't forget an approval: {e:#}");
        }
    }

    pub fn forget_route(&self, route: &CallRef) {
        self.routes
            .lock()
            .unwrap()
            .retain(|_, r| !Arc::ptr_eq(r, route));
    }

    fn wait_answer(&self, id: &str) -> oneshot::Receiver<RequestResponse> {
        let (tx, rx) = oneshot::channel();
        self.hub_requests.lock().unwrap().insert(id.to_string(), tx);
        self.attached.notify_waiters();
        rx
    }

    fn wait_secret(&self, id: &str) -> oneshot::Receiver<Option<String>> {
        let (tx, rx) = oneshot::channel();
        self.secret_requests
            .lock()
            .unwrap()
            .insert(id.to_string(), tx);
        self.attached.notify_waiters();
        rx
    }

    fn has_waiter(&self, id: &str) -> bool {
        self.hub_requests.lock().unwrap().contains_key(id)
            || self.secret_requests.lock().unwrap().contains_key(id)
    }

    #[allow(clippy::too_many_arguments)]
    fn open_approval(
        &self,
        id: &str,
        thread: ThreadId,
        turn: &str,
        action: &str,
        shown: Value,
        input: Value,
        route: Option<&CallRef>,
    ) -> Result<()> {
        if route.is_some_and(|r| r.closed()) {
            bail!("the machine's connection to the hub dropped");
        }
        let machine = match route {
            Some(r) => Some(r.machine),
            None => self.db.thread(thread)?.and_then(|t| t.machine),
        };
        let a = Approval {
            thread,
            machine,
            turn: turn.to_string(),
            action: action.to_string(),
            input,
            call: route.map(|r| r.id),
        };
        self.db.with(|c| {
            c.execute(
                "INSERT INTO approvals (id, thread, machine, turn, action, input, call) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    id,
                    a.thread.to_string(),
                    a.machine.map(|m| m.to_string()),
                    a.turn,
                    a.action,
                    json(&a.input),
                    a.call.map(|c| c as i64)
                ],
            )
        })?;
        if let Some(r) = route {
            self.routes
                .lock()
                .unwrap()
                .insert(id.to_string(), r.clone());
        }
        let opened = self.append(
            thread,
            None,
            now_ms(),
            Event::Request {
                id: id.to_string(),
                turn: turn.to_string(),
                request: AgentRequest::HubAction {
                    action: action.to_string(),
                    input: shown,
                },
            },
        );
        if let Err(e) = opened {
            self.forget_approval(id);
            self.routes.lock().unwrap().remove(id);
            return Err(e);
        }
        if let Some(r) = route {
            r.send(HubMsg::CallWaits {
                id: r.id,
                request: id.to_string(),
            });
        }
        Ok(())
    }

    pub async fn ask(
        &self,
        thread: ThreadId,
        turn: &str,
        action: &str,
        input: &Value,
    ) -> Result<RequestResponse> {
        self.ask_with(thread, turn, action, input, input.clone(), None)
            .await
    }

    pub async fn ask_with(
        &self,
        thread: ThreadId,
        turn: &str,
        action: &str,
        shown: &Value,
        input: Value,
        route: Option<&CallRef>,
    ) -> Result<RequestResponse> {
        let id = format!("hub-{}", new_id());
        let rx = self.wait_answer(&id);
        if let Err(e) = self.open_approval(&id, thread, turn, action, shown.clone(), input, route) {
            self.hub_requests.lock().unwrap().remove(&id);
            return Err(e);
        }
        rx.await.map_err(|_| anyhow!("the request was dropped"))
    }

    pub async fn ask_secret(
        &self,
        thread: ThreadId,
        turn: &str,
        name: &str,
        why: &str,
    ) -> Result<Option<String>> {
        self.ask_secret_with(thread, turn, name, why, None).await
    }

    pub async fn ask_secret_with(
        &self,
        thread: ThreadId,
        turn: &str,
        name: &str,
        why: &str,
        route: Option<&CallRef>,
    ) -> Result<Option<String>> {
        let id = format!("hub-{}", new_id());
        let rx = self.wait_secret(&id);
        let shown = json!({ "name": name, "why": why });
        if let Err(e) = self.open_approval(
            &id,
            thread,
            turn,
            "secret.request",
            shown.clone(),
            shown,
            route,
        ) {
            self.secret_requests.lock().unwrap().remove(&id);
            return Err(e);
        }
        rx.await.map_err(|_| anyhow!("the request was dropped"))
    }

    pub fn ask_push(
        self: &Arc<Self>,
        thread: ThreadId,
        turn: &str,
        shown: &Value,
        key: &str,
        branch: &str,
    ) -> Result<PushAnswer> {
        let id = format!("hub-{}", new_id());
        let answer = self.push_waiter(&id, key, branch);
        let input = json!({ "key": key, "branch": branch });
        if let Err(e) =
            self.open_approval(&id, thread, turn, "git.push", shown.clone(), input, None)
        {
            if let Some(tx) = self.hub_requests.lock().unwrap().remove(&id) {
                let _ = tx.send(RequestResponse::Cancelled);
            }
            return Err(e);
        }
        Ok(answer)
    }

    fn push_waiter(self: &Arc<Self>, id: &str, key: &str, branch: &str) -> PushAnswer {
        let answer = self.wait_answer(id);
        let (tx, rx) = watch::channel(None);
        self.git_pending
            .lock()
            .unwrap()
            .insert(key.to_string(), rx.clone());
        let hub = self.clone();
        let (key, branch) = (key.to_string(), branch.to_string());
        tokio::spawn(async move {
            let result = match answer.await {
                Ok(RequestResponse::Allow { .. }) => {
                    let _ = hub.db.with(|c| {
                        c.execute(
                            "INSERT INTO push_grants (key, at) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET at = excluded.at",
                            rusqlite::params![key, now_ms()],
                        )
                    });
                    Ok(())
                }
                Ok(RequestResponse::Deny { message }) => Err(message
                    .unwrap_or_else(|| format!("the push to {branch} or a tag was declined"))),
                _ => Err("the push was cancelled".to_string()),
            };
            let _ = tx.send(Some(result));
            hub.git_pending.lock().unwrap().remove(&key);
        });
        rx
    }

    pub(crate) fn cancel_hub_request(&self, thread: ThreadId, id: &str) -> Result<()> {
        let secret = self.secret_requests.lock().unwrap().remove(id);
        let ask = self.hub_requests.lock().unwrap().remove(id);
        self.forget_approval(id);
        self.append(
            thread,
            None,
            now_ms(),
            Event::RequestResolved {
                id: id.to_string(),
                response: RequestResponse::Cancelled,
            },
        )?;
        if let Some(tx) = secret {
            let _ = tx.send(None);
        }
        if let Some(tx) = ask {
            let _ = tx.send(RequestResponse::Cancelled);
        }
        Ok(())
    }

    pub(crate) fn hub_request_pending(&self, id: &str) -> bool {
        self.has_waiter(id) || self.approval(id).is_some()
    }

    pub(crate) fn answer_hub(
        &self,
        thread: ThreadId,
        request: String,
        response: RequestResponse,
    ) -> Result<()> {
        if self.approval(&request).is_some_and(|a| a.thread != thread) {
            bail!("That request is no longer waiting.");
        }
        if let Some(tx) = self.secret_requests.lock().unwrap().remove(&request) {
            let response = match response {
                RequestResponse::Allow { .. } => RequestResponse::Cancelled,
                other => other,
            };
            self.forget_approval(&request);
            self.append(
                thread,
                None,
                now_ms(),
                Event::RequestResolved {
                    id: request,
                    response,
                },
            )?;
            let _ = tx.send(None);
            return Ok(());
        }
        if let Some(tx) = self.hub_requests.lock().unwrap().remove(&request) {
            self.forget_approval(&request);
            self.append(
                thread,
                None,
                now_ms(),
                Event::RequestResolved {
                    id: request,
                    response: response.clone(),
                },
            )?;
            let _ = tx.send(response);
            return Ok(());
        }
        self.not_waiting(thread, &request)
    }

    pub(crate) fn answer_hub_secret(
        &self,
        thread: ThreadId,
        request: String,
        value: String,
    ) -> Result<()> {
        if self.approval(&request).is_some_and(|a| a.thread != thread) {
            bail!("that request is no longer waiting");
        }
        let Some(tx) = self.secret_requests.lock().unwrap().remove(&request) else {
            return self.not_waiting(thread, &request);
        };
        self.forget_approval(&request);
        self.append(
            thread,
            None,
            now_ms(),
            Event::RequestResolved {
                id: request,
                response: RequestResponse::Allow { always: false },
            },
        )?;
        let _ = tx.send(Some(value));
        Ok(())
    }

    fn not_waiting(&self, thread: ThreadId, request: &str) -> Result<()> {
        if self.approval(request).is_some() && self.request_open(thread, request)? {
            bail!("{NOT_BACK}");
        }
        bail!("That request is no longer waiting.")
    }

    pub async fn until_attached(&self, request: &str) {
        if !request.starts_with("hub-") {
            return;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let attached = self.attached.notified();
            tokio::pin!(attached);
            attached.as_mut().enable();
            if self.has_waiter(request) || self.approval(request).is_none() {
                return;
            }
            if tokio::time::timeout_at(deadline, attached).await.is_err() {
                return;
            }
        }
    }

    pub fn restore_requests(self: &Arc<Self>) -> Result<()> {
        for (id, a) in self.approvals()? {
            if !self.request_open(a.thread, &id)? {
                self.forget_approval(&id);
            }
        }
        for t in self.db.threads()? {
            let ids = self.open_request_ids(t.id)?;
            for id in ids.into_iter().filter(|id| id.starts_with("hub-")) {
                let a = self.approval(&id).filter(|a| a.thread == t.id);
                if let Some(a) = &a {
                    if a.action == "git.push"
                        && let (Some(key), Some(branch)) =
                            (a.input["key"].as_str(), a.input["branch"].as_str())
                    {
                        self.push_waiter(&id, key, branch);
                        continue;
                    }
                    if a.action != "git.push"
                        && a.call.is_some()
                        && a.machine.is_some()
                        && a.machine == t.machine
                    {
                        continue;
                    }
                }
                self.cancel_hub_request(t.id, &id)?;
                self.hub_notice(t.id, NoticeLevel::Warning, RESTARTED);
            }
        }
        Ok(())
    }

    pub fn resume_calls(
        self: &Arc<Self>,
        machine: MachineId,
        waiting: Vec<WaitingCall>,
        tx: &mpsc::UnboundedSender<HubMsg>,
    ) -> Result<()> {
        let mut declared = HashSet::new();
        for w in waiting {
            declared.insert(w.request.clone());
            let owned =
                matches!(self.db.thread(w.thread), Ok(Some(t)) if t.machine == Some(machine));
            if owned && self.reattach(machine, &w, tx) {
                let _ = tx.send(HubMsg::CallWaits {
                    id: w.id,
                    request: w.request,
                });
                continue;
            }
            let why = self.lost_call(w.thread, &w.request, owned)?;
            let _ = tx.send(HubMsg::CallResult {
                id: w.id,
                ok: None,
                err: Some(why),
            });
        }
        for (id, a) in self.approvals()? {
            if a.machine == Some(machine)
                && a.action != "git.push"
                && !declared.contains(&id)
                && self.request_open(a.thread, &id)?
            {
                self.cancel_hub_request(a.thread, &id)?;
                self.hub_notice(a.thread, NoticeLevel::Warning, DROPPED);
            }
        }
        Ok(())
    }

    fn reattach(
        self: &Arc<Self>,
        machine: MachineId,
        w: &WaitingCall,
        tx: &mpsc::UnboundedSender<HubMsg>,
    ) -> bool {
        let live = self.routes.lock().unwrap().get(&w.request).cloned();
        if let Some(route) = live {
            if route.machine != machine || route.id != w.id {
                return false;
            }
            *route.tx.lock().unwrap() = tx.clone();
            return true;
        }
        let Some(a) = self.approval(&w.request) else {
            return false;
        };
        if a.thread != w.thread
            || a.machine != Some(machine)
            || a.call != Some(w.id)
            || self.has_waiter(&w.request)
            || !self.request_open(w.thread, &w.request).unwrap_or(false)
        {
            return false;
        }
        let waiter = match a.action.as_str() {
            "secret.request" => Waiter::Secret(self.wait_secret(&w.request)),
            action if crate::tools::asks(action) => Waiter::Answer(self.wait_answer(&w.request)),
            _ => return false,
        };
        let route = CallRoute::new(machine, w.id, tx.clone());
        self.routes
            .lock()
            .unwrap()
            .insert(w.request.clone(), route.clone());
        let hub = self.clone();
        tokio::spawn(async move {
            let result = crate::tools::resume(&hub, a, waiter).await;
            route.reply(result);
            hub.forget_route(&route);
        });
        true
    }

    fn lost_call(&self, thread: ThreadId, request: &str, owned: bool) -> Result<String> {
        if !owned {
            return Ok("That request is no longer waiting.".into());
        }
        if self.request_open(thread, request)? {
            self.cancel_hub_request(thread, request)?;
            self.hub_notice(thread, NoticeLevel::Warning, DROPPED);
        }
        Ok(match self.db.request_resolution(thread, request)? {
            Some(RequestResponse::Allow { .. }) => "The user allowed this, but the hub restarted before its result came back, so it may or may not have gone through. Check before trying again.".into(),
            Some(RequestResponse::Deny { message }) => {
                message.unwrap_or_else(|| "The user declined this.".into())
            }
            _ => "The request was cancelled.".into(),
        })
    }
}
