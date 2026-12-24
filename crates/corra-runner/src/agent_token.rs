use std::collections::HashMap;
use std::time::Duration;

use corra_proto::AgentKind;
use tokio::sync::{mpsc, oneshot};

const WAIT: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCredentials {
    pub token: String,
    pub account_id: Option<String>,
    pub plan_type: Option<String>,
}

pub type Reply = oneshot::Sender<Result<AgentCredentials, String>>;

pub struct Ask {
    pub agent: AgentKind,
    pub force_refresh: bool,
    pub account: Option<String>,
    pub reply: Reply,
}

#[derive(Clone)]
pub struct Client {
    asks: mpsc::UnboundedSender<Ask>,
    account: Option<String>,
}

impl Client {
    pub fn new(asks: mpsc::UnboundedSender<Ask>) -> Client {
        Client {
            asks,
            account: None,
        }
    }

    pub fn of_account(self, account: Option<String>) -> Client {
        Client { account, ..self }
    }

    pub async fn get(
        &self,
        agent: AgentKind,
        force_refresh: bool,
    ) -> Result<AgentCredentials, String> {
        let (reply, answer) = oneshot::channel();
        self.asks
            .send(Ask {
                agent,
                force_refresh,
                account: self.account.clone(),
                reply,
            })
            .map_err(|_| "the runner stopped handing out tokens".to_string())?;
        tokio::time::timeout(WAIT, answer)
            .await
            .map_err(|_| "the hub took too long to hand out a token".to_string())?
            .map_err(|_| "the runner dropped the request".to_string())?
    }
}

#[derive(Default)]
pub struct Pending {
    asks: HashMap<u64, Reply>,
    last: u64,
}

impl Pending {
    pub fn add(&mut self, reply: Reply) -> u64 {
        self.last += 1;
        self.asks.insert(self.last, reply);
        self.last
    }

    pub fn finish(&mut self, id: u64, result: Result<AgentCredentials, String>) {
        if let Some(reply) = self.asks.remove(&id)
            && reply.send(result).is_err()
        {
            tracing::debug!("an agent stopped waiting for its token");
        }
    }

    pub fn disconnected(&mut self) {
        for (_, reply) in self.asks.drain() {
            if reply.send(Err(crate::calls::LOST.into())).is_err() {
                tracing::debug!("an agent stopped waiting for its token");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_client_gets_credentials_from_the_runner_and_forwards_force_refresh() {
        let (tx, mut asks) = mpsc::unbounded_channel();
        let client = Client::new(tx);
        let hub = tokio::spawn(async move {
            let first = asks.recv().await.unwrap();
            assert_eq!(first.agent, AgentKind::Codex);
            assert!(!first.force_refresh);
            first
                .reply
                .send(Ok(AgentCredentials {
                    token: "at-1".into(),
                    account_id: Some("acct-1".into()),
                    plan_type: Some("plus".into()),
                }))
                .unwrap();
            let second = asks.recv().await.unwrap();
            assert!(second.force_refresh);
            second
                .reply
                .send(Err("the hub isn't signed in".into()))
                .unwrap();
        });
        let got = client.get(AgentKind::Codex, false).await.unwrap();
        assert_eq!(got.token, "at-1");
        assert_eq!(got.account_id.as_deref(), Some("acct-1"));
        assert_eq!(got.plan_type.as_deref(), Some("plus"));
        let refused = client.get(AgentKind::Codex, true).await.unwrap_err();
        assert!(refused.contains("isn't signed in"), "{refused}");
        hub.await.unwrap();
    }

    #[test]
    fn a_lost_hub_fails_every_waiting_token() {
        let mut pending = Pending::default();
        let (reply, mut answer) = oneshot::channel();
        let id = pending.add(reply);
        assert_eq!(id, 1);
        pending.disconnected();
        assert_eq!(answer.try_recv().unwrap(), Err(crate::calls::LOST.into()));
        pending.finish(
            id,
            Ok(AgentCredentials {
                token: "late".into(),
                account_id: None,
                plan_type: None,
            }),
        );
    }
}
