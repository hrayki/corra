use corra_proto::{AgentKind, LoginKey, MachineId, Thread};
use sha2::Digest;

use crate::hub::Hub;

const MACHINE: &str = "machine:";

pub fn of_login(var: &str, value: &str) -> String {
    let digest = sha2::Sha256::digest(format!("{var}={value}\n").as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn of_sign_in(agent: AgentKind, id: Option<&str>) -> Option<String> {
    let id = id.map(str::trim).filter(|id| !id.is_empty())?;
    let login = agent
        .logins()
        .iter()
        .copied()
        .flatten()
        .find(|l| l.on_hub)?;
    Some(of_login(login.var, id))
}

pub fn of_machine(machine: Option<MachineId>) -> String {
    let id = machine.map(|m| m.to_string()).unwrap_or_default();
    format!("{MACHINE}{id}")
}

pub fn on_a_machine(account: &str) -> bool {
    account.starts_with(MACHINE)
}

impl Hub {
    pub(crate) async fn login_account(
        &self,
        agent: AgentKind,
        env: &[(String, String)],
    ) -> Option<String> {
        let logins: Vec<LoginKey> = agent.logins().concat();
        for login in logins {
            let given = env
                .iter()
                .rev()
                .find(|(var, _)| var == login.var)
                .map(|(_, value)| value.trim())
                .filter(|value| !value.is_empty());
            let value = match given {
                Some("1") if login.on_hub => match self.plan(agent) {
                    Some(plan) => plan.account_part().await,
                    None => None,
                },
                Some(id) if login.on_hub => self.account_plan(agent, id).account_part().await,
                other => other.map(String::from),
            };
            if let Some(value) = value {
                return Some(of_login(login.var, &value));
            }
        }
        None
    }

    pub(crate) async fn session_account(
        &self,
        agent: AgentKind,
        machine: Option<MachineId>,
        env: &[(String, String)],
    ) -> String {
        self.login_account(agent, env)
            .await
            .unwrap_or_else(|| of_machine(machine))
    }

    pub async fn hub_account(&self, agent: AgentKind) -> Option<String> {
        match self.agent_env_with_keys(agent, true).await {
            Ok(env) => self.login_account(agent, &env).await,
            Err(e) => {
                tracing::warn!("couldn't read {}'s logins: {e:#}", agent.name());
                None
            }
        }
    }

    pub async fn thread_account(&self, t: &Thread, agent: AgentKind) -> String {
        let account = t.settings.other_account().filter(|_| t.agent == agent);
        let logins = match t.machine {
            Some(m) => self.agent_env_on(agent, m, account).await,
            None => self.agent_env_with(agent, true, account).await,
        };
        let mut env = logins.unwrap_or_else(|e| {
            tracing::warn!("couldn't read {}'s logins: {e:#}", agent.name());
            vec![]
        });
        if let Ok(Some(p)) = self.db().project(t.project).await {
            match self.project_env(&p).await {
                Ok(given) => env.extend(given),
                Err(e) => tracing::warn!("couldn't tell a thread's account by its env vars: {e:#}"),
            }
        }
        self.session_account(agent, t.machine, &env).await
    }
}
