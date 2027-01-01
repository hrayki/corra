use corra_proto::runner::RunnerRequest;
use corra_proto::{AgentKind, AgentUsage, MachineId, ThreadStatus, now_ms};
use futures_util::future::BoxFuture;

use super::accounts::of_machine;
use super::{DURING_TURNS_MS, ON_OPEN_MS, ingest_usage};
use crate::hub::{Hub, HubRef};

async fn machine_of(hub: &Hub, agent: AgentKind, working_only: bool) -> Option<MachineId> {
    let mut threads: Vec<_> = hub
        .db()
        .threads()
        .await
        .ok()?
        .into_iter()
        .filter(|t| {
            t.agent == agent
                && t.hidden_at.is_none()
                && t.machine.is_some_and(|m| hub.runner_connected(m))
        })
        .collect();
    let working = |s: ThreadStatus| matches!(s, ThreadStatus::Running | ThreadStatus::Waiting);
    if working_only {
        threads.retain(|t| working(t.status));
    }
    threads.sort_by_key(|t| (!working(t.status), -t.updated_at));
    threads.first().and_then(|t| t.machine)
}

pub fn check<'a>(
    hub: &'a HubRef,
    during_turns: bool,
    agent: AgentKind,
    key: &'static str,
) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        let api_key = hub
            .secrets()
            .get(key)
            .await
            .ok()
            .flatten()
            .is_some_and(|k| !k.trim().is_empty());
        if api_key {
            return;
        }
        let Some(machine) = machine_of(hub, agent, during_turns).await else {
            return;
        };
        let gap = if during_turns {
            DURING_TURNS_MS
        } else {
            ON_OPEN_MS
        };
        if !hub.claim_usage_check(agent, now_ms(), gap) {
            return;
        }
        let hub = hub.clone();
        tokio::spawn(async move {
            let asked = RunnerRequest::AgentUsage { agent };
            match hub
                .runner_request(machine, asked)
                .await
                .and_then(|v| serde_json::from_value::<AgentUsage>(v).map_err(anyhow::Error::from))
            {
                Ok(u) => {
                    ingest_usage(&hub, of_machine(Some(machine)), u).await;
                }
                Err(e) => tracing::debug!("checking {}'s usage failed: {e:#}", agent.name()),
            }
        });
    })
}
