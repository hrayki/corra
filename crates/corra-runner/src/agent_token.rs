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
    pub expires_at: Option<i64>,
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

    #[test]
    fn a_lost_hub_fails_every_waiting_token() {
        let mut pending = Pending::default();
        let (reply, mut answer) = oneshot::channel();
        pending.add(reply);
        pending.disconnected();
        assert!(answer.try_recv().unwrap().is_err());
    }
}
