use anyhow::Result;
use corra_proto::{AgentKind, AgentUsage, ThreadStatus, UsageWindow, now_ms};
use futures_util::future::BoxFuture;

use super::{DURING_TURNS_MS, ON_OPEN_MS, ingest_usage};
use crate::hub::HubRef;
use crate::plan::{Plan, Service};

pub type Load = fn(HubRef, Plan) -> BoxFuture<'static, Result<(String, Vec<UsageWindow>)>>;

pub fn check<'a>(
    hub: &'a HubRef,
    during_turns: bool,
    service: Service,
    source: &'static str,
    load: Load,
) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        let agent = service.agent();
        let mut sign_ins = vec![];
        for plan in hub.plan_sign_ins(agent).await {
            if plan.usable().await {
                sign_ins.push(plan);
            }
        }
        if sign_ins.is_empty() {
            return;
        }
        if during_turns && !working(hub, agent).await {
            return;
        }
        let gap = if during_turns {
            DURING_TURNS_MS
        } else {
            ON_OPEN_MS
        };
        if !hub.claim_usage_check(agent, now_ms(), gap) {
            return;
        }
        for plan in sign_ins {
            let hub = hub.clone();
            tokio::spawn(async move {
                match load(hub.clone(), plan).await {
                    Ok((account, windows)) => {
                        let usage = AgentUsage {
                            source: Some(source.into()),
                            account: None,
                            agent,
                            updated_at: now_ms(),
                            windows,
                            error: None,
                            refreshable: true,
                            complete: true,
                        };
                        ingest_usage(&hub, account, usage).await;
                    }
                    Err(e) => tracing::debug!("checking {}'s usage failed: {e:#}", agent.name()),
                }
            });
        }
    })
}

async fn working(hub: &HubRef, agent: AgentKind) -> bool {
    hub.db().threads().await.is_ok_and(|threads| {
        threads.iter().any(|t| {
            t.agent == agent
                && t.hidden_at.is_none()
                && matches!(t.status, ThreadStatus::Running | ThreadStatus::Waiting)
        })
    })
}
