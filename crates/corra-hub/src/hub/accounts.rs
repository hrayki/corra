use anyhow::{Result, anyhow, bail};
use corra_core::Readable;
use corra_proto::app::HubToApp;
use corra_proto::*;
use rusqlite::{OptionalExtension, params};

use super::{Hub, Outbound};

const NAME_MAX: usize = 40;

struct Stored {
    id: String,
    agent: AgentKind,
    name: String,
    login: LoginKey,
}

fn login_of(agent: AgentKind, key: &str) -> Option<LoginKey> {
    agent
        .logins()
        .iter()
        .copied()
        .flatten()
        .find(|l| l.key == key)
        .copied()
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Option<Stored>> {
    let (agent, key): (String, String) = (r.get(1)?, r.get(3)?);
    let Some(agent) = AgentKind::parse(&agent) else {
        return Ok(None);
    };
    let (id, name) = (r.get(0)?, r.get(2)?);
    Ok(login_of(agent, &key).map(|login| Stored {
        id,
        agent,
        name,
        login,
    }))
}

fn named(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        bail!("give the account a name");
    }
    if name.chars().count() > NAME_MAX {
        bail!("an account's name can have at most {NAME_MAX} characters");
    }
    Ok(name.to_string())
}

fn pasted(value: Option<&str>) -> Option<String> {
    value
        .map(|v| v.split_whitespace().collect::<String>())
        .filter(|v| !v.is_empty())
}

impl Hub {
    async fn stored_accounts(&self) -> Result<Vec<Stored>> {
        let rows = self
            .db
            .read(|c| {
                c.prepare(
                    "SELECT id, agent, name, key FROM agent_accounts ORDER BY created_at, id",
                )?
                .query_map([], row)?
                .readable("the agent accounts")
            })
            .await?;
        Ok(rows.into_iter().flatten().collect())
    }

    async fn stored_account(&self, id: &str) -> Result<Stored> {
        let id = id.to_string();
        self.db
            .read(move |c| {
                c.query_row(
                    "SELECT id, agent, name, key FROM agent_accounts WHERE id = ?1",
                    [id],
                    row,
                )
                .optional()
            })
            .await?
            .flatten()
            .ok_or_else(|| anyhow!("this account was removed; pick another one in the model menu"))
    }

    async fn shown(&self, a: Stored) -> AgentAccount {
        let (ready, sign_in) = if a.login.on_hub {
            let plan = self.account_plan(a.agent, &a.id);
            (plan.usable().await, Some(plan.status().await))
        } else {
            let saved = self.secrets.get(&crate::keys::account(&a.id)).await;
            (saved.is_ok_and(|v| v.is_some()), None)
        };
        let usage = match self.account_part_of(&a).await {
            Some(account) => crate::usage::load_account(self, a.agent, account).await,
            None => None,
        };
        AgentAccount {
            id: a.id,
            agent: a.agent,
            name: a.name,
            key: a.login.key.to_string(),
            ready,
            sign_in,
            usage,
        }
    }

    async fn account_part_of(&self, a: &Stored) -> Option<String> {
        let login = self.account_login(a.agent, &a.id).await.ok()?;
        self.login_account(a.agent, &[login]).await
    }

    pub(crate) async fn plan_sign_ins(&self, agent: AgentKind) -> Vec<crate::plan::Plan> {
        let mut all: Vec<_> = self.plan(agent).into_iter().collect();
        for a in self.stored_accounts().await.unwrap_or_default() {
            if a.login.on_hub && a.agent == agent {
                all.push(self.account_plan(agent, &a.id));
            }
        }
        all
    }

    pub async fn accounts(&self) -> Vec<AgentAccount> {
        let stored = self.stored_accounts().await.unwrap_or_else(|e| {
            tracing::warn!("couldn't read the agent accounts: {e:#}");
            vec![]
        });
        let mut out = Vec::with_capacity(stored.len());
        for a in stored {
            out.push(self.shown(a).await);
        }
        out
    }

    pub(crate) async fn publish_accounts(&self) {
        self.publish(Outbound::All(HubToApp::Accounts {
            accounts: self.accounts().await,
        }));
    }

    pub(crate) fn account_plan(&self, agent: AgentKind, id: &str) -> crate::plan::Plan {
        let auth = self
            .account_sign_ins
            .lock()
            .unwrap()
            .entry(id.to_string())
            .or_insert_with(|| {
                let me = self.me.clone();
                std::sync::Arc::new(self.plans[&agent].like(move |_| {
                    if let Some(hub) = me.upgrade() {
                        tokio::spawn(async move { hub.publish_accounts().await });
                    }
                }))
            })
            .clone();
        crate::plan::Plan::new(
            auth,
            crate::keys::account(id),
            self.secrets.clone(),
            self.http.clone(),
        )
    }

    pub(crate) async fn keep_sign_ins_fresh(&self) {
        for agent in self.plans.keys() {
            for plan in self.plan_sign_ins(*agent).await {
                plan.keep_fresh().await;
            }
        }
    }

    pub(super) async fn account_login(
        &self,
        agent: AgentKind,
        id: &str,
    ) -> Result<(String, String)> {
        let a = self.stored_account(id).await?;
        if a.agent != agent {
            bail!("{} is an account of {}", a.name, a.agent.name());
        }
        let var = a.login.var.to_string();
        if a.login.on_hub {
            if !self.account_plan(agent, id).usable().await {
                bail!(
                    "{} isn't signed in; sign in under Settings › Accounts",
                    a.name
                );
            }
            return Ok((var, id.to_string()));
        }
        let value = pasted(
            self.secrets
                .get(&crate::keys::account(id))
                .await?
                .as_deref(),
        )
        .ok_or_else(|| anyhow!("{} has no key; add it under Settings › Accounts", a.name))?;
        Ok((var, value))
    }

    pub(super) async fn still_there(
        &self,
        agent: AgentKind,
        account: Option<String>,
    ) -> Option<String> {
        let id = account.filter(|a| a != MAIN_ACCOUNT)?;
        let known = self
            .stored_account(&id)
            .await
            .is_ok_and(|a| a.agent == agent);
        known.then_some(id)
    }

    pub(super) async fn account_on(&self, machine: MachineId, id: &str) -> Result<bool> {
        Ok(self
            .db
            .threads_on_machine(machine)
            .await?
            .iter()
            .any(|t| t.settings.other_account() == Some(id)))
    }

    pub async fn add_account(
        &self,
        agent: AgentKind,
        name: &str,
        key: &str,
        value: Option<&str>,
    ) -> Result<AgentAccount> {
        let name = named(name)?;
        let login = login_of(agent, key)
            .ok_or_else(|| anyhow!("{} can't sign in with {key}", agent.name()))?;
        let value = pasted(value);
        if !login.on_hub && value.is_none() {
            bail!("paste the account's key");
        }
        self.free_name(agent, &name, None).await?;
        let id = new_id().to_string();
        if let Some(value) = value {
            self.secrets.set(&crate::keys::account(&id), &value).await?;
        }
        let stored = Stored {
            id: id.clone(),
            agent,
            name: name.clone(),
            login,
        };
        self.db
            .write(move |c| {
                c.execute(
                    "INSERT INTO agent_accounts (id, agent, name, key, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, agent.as_str(), name, login.key, now_ms()],
                )
            })
            .await?;
        if login.on_hub
            && let Err(e) = self.account_plan(agent, &stored.id).start().await
        {
            self.remove_account(&stored.id).await?;
            return Err(e);
        }
        self.publish_accounts().await;
        Ok(self.shown(stored).await)
    }

    async fn free_name(&self, agent: AgentKind, name: &str, but: Option<&str>) -> Result<()> {
        let accounts = self.stored_accounts().await?;
        let taken = |a: &Stored| a.agent == agent && a.name == name && Some(a.id.as_str()) != but;
        if accounts.iter().any(taken) {
            bail!("{} already has an account called {name}", agent.name());
        }
        Ok(())
    }

    pub async fn change_account(
        &self,
        id: &str,
        name: Option<&str>,
        value: Option<&str>,
    ) -> Result<()> {
        let a = self.stored_account(id).await?;
        let value = pasted(value);
        if a.login.on_hub && value.is_some() {
            bail!("{} signs in to a plan, not with a key", a.name);
        }
        if let Some(name) = name {
            let (id, name) = (a.id.clone(), named(name)?);
            self.free_name(a.agent, &name, Some(&id)).await?;
            self.db
                .write(move |c| {
                    c.execute(
                        "UPDATE agent_accounts SET name = ?2 WHERE id = ?1",
                        params![id, name],
                    )
                })
                .await?;
        }
        if let Some(value) = value {
            self.secrets
                .set(&crate::keys::account(&a.id), &value)
                .await?;
        }
        self.publish_accounts().await;
        Ok(())
    }

    pub async fn sign_in_account(&self, id: &str, cancel: bool) -> Result<()> {
        let a = self.stored_account(id).await?;
        if !a.login.on_hub {
            bail!("{} uses a key, not a sign-in", a.name);
        }
        let login = self.account_plan(a.agent, &a.id);
        if cancel {
            login.cancel().await;
        } else {
            login.start().await?;
        }
        self.publish_accounts().await;
        Ok(())
    }

    pub async fn remove_account(&self, id: &str) -> Result<()> {
        let a = self.stored_account(id).await?;
        if a.login.on_hub {
            self.account_plan(a.agent, &a.id).cancel().await;
        }
        self.account_sign_ins.lock().unwrap().remove(&a.id);
        let row = a.id.clone();
        self.db
            .write(move |c| c.execute("DELETE FROM agent_accounts WHERE id = ?1", [row]))
            .await?;
        self.secrets.delete(&crate::keys::account(&a.id)).await?;
        self.publish_accounts().await;
        Ok(())
    }
}
