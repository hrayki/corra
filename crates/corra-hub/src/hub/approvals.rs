use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use corra_proto::runner::{HubMsg, WaitingCall};
use corra_proto::*;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use super::Hub;
use super::requests::{Answerer, CallRef, CallRoute, PushAnswer, RequestId, Waiter};
use corra_core::{Readable, from_json, json, opt_uuid, uuid};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeldUp {
    Call,
    Push,
    Nothing,
}

impl HeldUp {
    pub(super) fn by(action: &str) -> HeldUp {
        match action {
            "git.push" => HeldUp::Push,
            ACCESS_REQUEST => HeldUp::Nothing,
            _ => HeldUp::Call,
        }
    }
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

impl Hub {
    pub async fn approval(&self, id: &str) -> Option<Approval> {
        let key = id.to_owned();
        let found = self
            .db
            .read(move |c| {
                c.query_row(
                    &format!("{APPROVAL_COLUMNS} WHERE id = ?1"),
                    [key],
                    row_approval,
                )
                .optional()
            })
            .await;
        found
            .unwrap_or_else(|e| {
                tracing::warn!(approval = id, "couldn't read an approval: {e:#}");
                None
            })
            .map(|(_, a)| a)
    }

    async fn approvals(&self) -> Result<Vec<(String, Approval)>> {
        self.db
            .read(move |c| {
                c.prepare(APPROVAL_COLUMNS)?
                    .query_map([], row_approval)?
                    .readable("the approvals")
            })
            .await
    }

    pub(super) async fn forget_approval(&self, id: &str) {
        let key = id.to_owned();
        if let Err(e) = self
            .db
            .write(move |c| c.execute("DELETE FROM approvals WHERE id = ?1", [key]))
            .await
        {
            tracing::warn!(approval = id, "couldn't forget an approval: {e:#}");
        }
    }

    pub fn forget_route(&self, route: &CallRef) {
        self.requests.forget_route(route);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn open_approval(
        &self,
        id: uuid::Uuid,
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
            None => self.db.thread(thread).await?.and_then(|t| t.machine),
        };
        let wire = RequestId::Hub(id).to_string();
        let a = Approval {
            thread,
            machine,
            turn: turn.to_string(),
            action: action.to_string(),
            input,
            call: route.map(|r| r.id),
        };
        let key = wire.clone();
        self.db.write(move |c| {
            if let Some(repo) = a.input["lent"].as_str()
                && !super::access::repo_lent(c, a.thread, repo)?
            {
                bail!("this thread's access to {repo} has ended");
            }
            c.execute(
                "INSERT INTO approvals (id, thread, machine, turn, action, input, call) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    key,
                    a.thread.to_string(),
                    a.machine.map(|m| m.to_string()),
                    a.turn,
                    a.action,
                    json(&a.input),
                    a.call.map(|c| c as i64)
                ],
            )?;
            Ok(())
        }).await?;
        if let Some(r) = route {
            self.requests.set_route(id, r.clone());
        }
        let opened = self
            .append(
                thread,
                None,
                now_ms(),
                Event::Request {
                    id: wire.clone(),
                    turn: turn.to_string(),
                    request: AgentRequest::HubAction {
                        action: action.to_string(),
                        input: shown,
                    },
                },
            )
            .await;
        if let Err(e) = opened {
            self.forget_approval(&wire).await;
            return Err(e);
        }
        if let Some(r) = route {
            r.send(HubMsg::CallWaits {
                id: r.id,
                request: wire,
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
        let id = new_id();
        let Waiter::Answer(rx) = self.requests.wait(id, false) else {
            bail!("the request was dropped");
        };
        if let Err(e) = self
            .open_approval(id, thread, turn, action, shown.clone(), input, route)
            .await
        {
            self.requests.take_all(id);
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
        let id = new_id();
        let Waiter::Secret(rx) = self.requests.wait(id, true) else {
            bail!("the request was dropped");
        };
        let shown = json!({ "name": name, "why": why });
        if let Err(e) = self
            .open_approval(
                id,
                thread,
                turn,
                "secret.request",
                shown.clone(),
                shown,
                route,
            )
            .await
        {
            self.requests.take_all(id);
            return Err(e);
        }
        rx.await.map_err(|_| anyhow!("the request was dropped"))
    }

    pub async fn push_answer(
        self: &Arc<Self>,
        key: &str,
        branch: &str,
        lent: Option<&str>,
        asker: impl std::future::Future<Output = Option<(ThreadId, String, Value)>>,
    ) -> Result<Option<PushAnswer>> {
        self.requests
            .push(key, async {
                let Some((thread, turn, shown)) = asker.await else {
                    return Ok(None);
                };
                let id = new_id();
                let lender = lent.map(|repo| (thread, repo.to_string()));
                let answer = self.push_waiter(id, key, branch, lender);
                let input = json!({ "key": key, "branch": branch, "lent": lent });
                if let Err(e) = self
                    .open_approval(id, thread, &turn, "git.push", shown, input, None)
                    .await
                {
                    if let Some(waiting) = self.requests.take_all(id) {
                        waiting.cancel();
                    }
                    return Err(e);
                }
                Ok(Some(answer))
            })
            .await
    }

    fn push_waiter(
        self: &Arc<Self>,
        id: uuid::Uuid,
        key: &str,
        branch: &str,
        lent: Option<(ThreadId, String)>,
    ) -> PushAnswer {
        let answer = self.requests.wait(id, false);
        let (tx, rx) = watch::channel(None);
        let hub = self.clone();
        let (key, branch) = (key.to_string(), branch.to_string());
        tokio::spawn(async move {
            let said = match answer {
                Waiter::Answer(rx) => rx.await.ok(),
                Waiter::Secret(_) => None,
            };
            let result = match said {
                Some(RequestResponse::Allow { .. }) => {
                    let granted = key.clone();
                    let lender = lent.clone();
                    let kept = hub.db.write(move |c| {
                        if let Some((thread, repo)) = &lender
                            && !super::access::repo_lent(c, *thread, repo)?
                        {
                            return Ok(false);
                        }
                        c.execute(
                            "INSERT INTO push_grants (key, at) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET at = excluded.at",
                            params![granted, now_ms()],
                        )?;
                        Ok::<_, rusqlite::Error>(true)
                    }).await;
                    match (kept, lent) {
                        (Ok(false), Some((_, repo))) => {
                            Err(format!("this thread's access to {repo} has ended"))
                        }
                        (Ok(_), _) => Ok(()),
                        (Err(e), _) => {
                            tracing::warn!("couldn't record a push that was allowed: {e:#}");
                            Ok(())
                        }
                    }
                }
                Some(RequestResponse::Deny { message }) => Err(message
                    .unwrap_or_else(|| format!("the push to {branch} or a tag was declined"))),
                _ => Err("the push was cancelled".to_string()),
            };
            let _ = tx.send(Some(result));
            hub.requests.pushed(&key).await;
        });
        rx
    }

    pub(crate) async fn cancel_hub_request(&self, thread: ThreadId, id: uuid::Uuid) -> Result<()> {
        let waiting = self.requests.take(id);
        let wire = RequestId::Hub(id).to_string();
        self.forget_approval(&wire).await;
        Box::pin(self.append(
            thread,
            None,
            now_ms(),
            Event::RequestResolved {
                id: wire,
                response: RequestResponse::CANCELLED,
            },
        ))
        .await?;
        if let Some(w) = waiting {
            w.cancel();
        }
        Ok(())
    }

    pub(crate) async fn hub_request_pending(&self, id: uuid::Uuid) -> bool {
        self.requests.waiting(id)
            || self
                .approval(&RequestId::Hub(id).to_string())
                .await
                .is_some()
    }

    pub(crate) async fn answer_hub(
        &self,
        thread: ThreadId,
        request: uuid::Uuid,
        response: RequestResponse,
        shown: Option<AccessAsk>,
    ) -> Result<()> {
        let wire = RequestId::Hub(request).to_string();
        if let Some(a) = self.approval(&wire).await {
            if a.thread != thread {
                bail!("That request is no longer waiting.");
            }
            if HeldUp::by(&a.action) == HeldUp::Nothing
                && let Some(hub) = self.me()
            {
                return Box::pin(hub.answer_access(thread, request, response, shown)).await;
            }
        }
        let Some(answer) = self.requests.take(request) else {
            return self.not_waiting(thread, &wire).await;
        };
        self.forget_approval(&wire).await;
        match answer {
            Answerer::Secret(tx) => {
                let response = match response {
                    RequestResponse::Allow { .. } => RequestResponse::CANCELLED,
                    other => other,
                };
                self.append(
                    thread,
                    None,
                    now_ms(),
                    Event::RequestResolved { id: wire, response },
                )
                .await?;
                let _ = tx.send(None);
            }
            Answerer::Answer(tx) => {
                self.append(
                    thread,
                    None,
                    now_ms(),
                    Event::RequestResolved {
                        id: wire,
                        response: response.clone(),
                    },
                )
                .await?;
                let _ = tx.send(response);
            }
        }
        Ok(())
    }

    pub(crate) async fn answer_hub_secret(
        &self,
        thread: ThreadId,
        request: uuid::Uuid,
        value: String,
    ) -> Result<()> {
        let wire = RequestId::Hub(request).to_string();
        if self
            .approval(&wire)
            .await
            .is_some_and(|a| a.thread != thread)
        {
            bail!("that request is no longer waiting");
        }
        let Some(tx) = self.requests.take_secret(request) else {
            return self.not_waiting(thread, &wire).await;
        };
        self.forget_approval(&wire).await;
        self.append(
            thread,
            None,
            now_ms(),
            Event::RequestResolved {
                id: wire,
                response: RequestResponse::Allow { always: false },
            },
        )
        .await?;
        let _ = tx.send(Some(value));
        Ok(())
    }

    async fn not_waiting(&self, thread: ThreadId, request: &str) -> Result<()> {
        if self.approval(request).await.is_some() && self.request_open(thread, request).await? {
            bail!("{NOT_BACK}");
        }
        bail!("That request is no longer waiting.")
    }

    pub async fn until_attached(&self, request: &str) {
        let Some(id) = RequestId::hub_id(request) else {
            return;
        };
        self.requests
            .until_waiting(id, || async move {
                self.approval(request)
                    .await
                    .is_none_or(|a| HeldUp::by(&a.action) == HeldUp::Nothing)
            })
            .await;
    }

    pub async fn restore_requests(self: &Arc<Self>) -> Result<()> {
        for (id, a) in self.approvals().await? {
            if !self.request_open(a.thread, &id).await? {
                self.forget_approval(&id).await;
            }
        }
        self.restore_notes().await?;
        self.tell_untold().await?;
        for t in self.db.threads().await? {
            let ids = self.open_request_ids(t.id).await?;
            for (wire, id) in ids
                .into_iter()
                .filter_map(|w| RequestId::hub_id(&w).map(|u| (w, u)))
            {
                let a = self.approval(&wire).await.filter(|a| a.thread == t.id);
                if let Some(a) = &a {
                    let holds_up = HeldUp::by(&a.action);
                    if holds_up == HeldUp::Nothing {
                        continue;
                    }
                    if holds_up == HeldUp::Push
                        && let (Some(key), Some(branch)) =
                            (a.input["key"].as_str(), a.input["branch"].as_str())
                    {
                        let lent = a.input["lent"].as_str().map(|r| (t.id, r.to_string()));
                        self.requests
                            .push(key, async {
                                Ok(Some(self.push_waiter(id, key, branch, lent.clone())))
                            })
                            .await?;
                        continue;
                    }
                    if holds_up == HeldUp::Call
                        && a.call.is_some()
                        && a.machine.is_some()
                        && a.machine == t.machine
                    {
                        continue;
                    }
                }
                self.cancel_hub_request(t.id, id).await?;
                self.hub_notice(t.id, NoticeLevel::Warning, RESTARTED).await;
            }
        }
        Ok(())
    }

    pub async fn resume_calls(
        self: &Arc<Self>,
        machine: MachineId,
        waiting: Vec<WaitingCall>,
        tx: &mpsc::UnboundedSender<HubMsg>,
    ) -> Result<()> {
        let mut declared = HashSet::new();
        for w in waiting {
            declared.insert(w.request.clone());
            let owned =
                matches!(self.db.thread(w.thread).await, Ok(Some(t)) if t.machine == Some(machine));
            if owned && self.reattach(machine, &w, tx).await {
                let _ = tx.send(HubMsg::CallWaits {
                    id: w.id,
                    request: w.request,
                });
                continue;
            }
            let why = self.lost_call(w.thread, &w.request, owned).await?;
            let _ = tx.send(HubMsg::CallResult {
                id: w.id,
                ok: None,
                err: Some(why),
            });
        }
        for (id, a) in self.approvals().await? {
            if a.machine == Some(machine)
                && HeldUp::by(&a.action) == HeldUp::Call
                && !declared.contains(&id)
                && self.request_open(a.thread, &id).await?
                && let Some(u) = RequestId::hub_id(&id)
            {
                self.cancel_hub_request(a.thread, u).await?;
                self.hub_notice(a.thread, NoticeLevel::Warning, DROPPED)
                    .await;
            }
        }
        Ok(())
    }

    async fn reattach(
        self: &Arc<Self>,
        machine: MachineId,
        w: &WaitingCall,
        tx: &mpsc::UnboundedSender<HubMsg>,
    ) -> bool {
        let Some(id) = RequestId::hub_id(&w.request) else {
            return false;
        };
        let live = self.requests.route(id);
        if let Some(route) = live {
            if route.machine != machine || route.id != w.id {
                return false;
            }
            route.reconnect(tx.clone());
            return true;
        }
        let Some(a) = self.approval(&w.request).await else {
            return false;
        };
        if a.thread != w.thread
            || a.machine != Some(machine)
            || a.call != Some(w.id)
            || self.requests.waiting(id)
            || !self
                .request_open(w.thread, &w.request)
                .await
                .unwrap_or(false)
        {
            return false;
        }
        let waiter = match a.action.as_str() {
            "secret.request" => self.requests.wait(id, true),
            action if crate::tools::asks(action) => self.requests.wait(id, false),
            _ => return false,
        };
        let route = CallRoute::new(machine, w.id, tx.clone());
        self.requests.set_route(id, route.clone());
        let hub = self.clone();
        tokio::spawn(async move {
            let result = crate::tools::resume(&hub, a, waiter).await;
            route.reply(result);
            hub.forget_route(&route);
        });
        true
    }

    async fn lost_call(&self, thread: ThreadId, request: &str, owned: bool) -> Result<String> {
        if !owned {
            return Ok("That request is no longer waiting.".into());
        }
        if self.request_open(thread, request).await?
            && let Some(id) = RequestId::hub_id(request)
        {
            self.cancel_hub_request(thread, id).await?;
            self.hub_notice(thread, NoticeLevel::Warning, DROPPED).await;
        }
        Ok(match self.db.request_resolution(thread, request).await? {
            Some(RequestResponse::Allow { .. }) => "The user allowed this, but the hub restarted before its result came back, so it may or may not have gone through. Check before trying again.".into(),
            Some(RequestResponse::Deny { message }) => {
                message.unwrap_or_else(|| "The user declined this.".into())
            }
            _ => "The request was cancelled.".into(),
        })
    }
}
