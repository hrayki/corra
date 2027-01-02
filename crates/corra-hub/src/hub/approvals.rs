use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use corra_proto::mcp::MCP_QUESTION;
use corra_proto::runner::{HubMsg, WaitingCall};
use corra_proto::*;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::Hub;
use super::requests::{CallRef, CallRoute, RequestId};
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

pub(super) struct Asked<'a> {
    pub(super) turn: &'a str,
    pub(super) action: &'a str,
    pub(super) request: AgentRequest,
    pub(super) input: Value,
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
        let request = AgentRequest::HubAction {
            action: action.to_string(),
            input: shown,
        };
        let asked = Asked {
            turn,
            action,
            request,
            input,
        };
        self.open_request(id, thread, asked, route).await
    }

    pub(super) async fn open_request(
        &self,
        id: uuid::Uuid,
        thread: ThreadId,
        asked: Asked<'_>,
        route: Option<&CallRef>,
    ) -> Result<()> {
        let Asked {
            turn,
            action,
            request,
            input,
        } = asked;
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
            )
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
                    request,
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
        let value = self.requests.wait(id);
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
            self.requests.drop_all(id);
            return Err(e);
        }
        value.await.map_err(|_| anyhow!("the request was dropped"))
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
                response: RequestResponse::Cancelled,
            },
        ))
        .await?;
        if let Some(w) = waiting {
            let _ = w.send(None);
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
    ) -> Result<()> {
        let wire = RequestId::Hub(request).to_string();
        let mut asked = false;
        if let Some(a) = self.approval(&wire).await {
            asked = a.action == MCP_QUESTION;
            if a.thread != thread {
                bail!("That request is no longer waiting.");
            }
        }
        let Some(answer) = self.requests.take(request) else {
            return self.not_waiting(thread, &wire).await;
        };
        self.forget_approval(&wire).await;
        let response = match response {
            RequestResponse::Allow { .. } => RequestResponse::Cancelled,
            other => other,
        };
        let said = asked.then(|| json(&response));
        self.append(
            thread,
            None,
            now_ms(),
            Event::RequestResolved { id: wire, response },
        )
        .await?;
        let _ = answer.send(said);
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
        let Some(tx) = self.requests.take(request) else {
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

    pub(super) async fn cancel_requests_left_open(&self, thread: ThreadId) -> Result<()> {
        for id in self.open_request_ids(thread).await? {
            let waits = self.approval(&id).await.is_some_and(|a| a.thread == thread);
            if let Some(hub_id) = RequestId::hub_id(&id).filter(|_| !waits) {
                self.cancel_hub_request(thread, hub_id).await?;
            }
        }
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
            .until_waiting(id, || async move { self.approval(request).await.is_none() })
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
        for (thread, wire) in self.db.read(corra_core::events::open_hub_requests).await? {
            let Some(id) = RequestId::hub_id(&wire) else {
                continue;
            };
            let a = self.approval(&wire).await.filter(|a| a.thread == thread);
            if let Some(a) = &a
                && a.call.is_some()
                && a.machine.is_some()
                && a.machine == self.machine_of(thread).await
            {
                continue;
            }
            self.cancel_hub_request(thread, id).await?;
            self.hub_notice(thread, NoticeLevel::Warning, RESTARTED)
                .await;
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
        self.end_mcp_tasks_but(machine, &waiting.iter().map(|w| w.id).collect())
            .await?;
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
        if self.resume_mcp_call(machine, w, tx).await {
            return true;
        }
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
        if a.action != "secret.request" {
            return false;
        }
        let waiter = self.requests.wait(id);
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
