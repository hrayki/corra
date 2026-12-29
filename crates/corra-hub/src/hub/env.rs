use anyhow::{Context, Result, anyhow, bail};
use corra_proto::app::HubToApp;
use corra_proto::*;
use rusqlite::OptionalExtension;

use super::{Hub, Outbound};
use corra_core::Readable;

struct Meta {
    label: String,
    var: String,
}

fn valid_var(var: &str) -> bool {
    var.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub enum EnvChange {
    Keys(Vec<String>),
    Named(Vec<String>),
    Attach(String),
    Detach(String),
}

impl EnvChange {
    pub(super) fn apply(self, env: &mut Vec<String>, keys: Vec<String>, vars: &[EnvSecret]) {
        let var = |k: &str| vars.iter().find(|e| e.key == k).map(|e| e.var.as_str());
        match self {
            EnvChange::Keys(_) | EnvChange::Named(_) => *env = keys,
            EnvChange::Attach(key) => {
                env.retain(|k| *k != key && (var(k).is_none() || var(k) != var(&key)));
                env.push(key);
            }
            EnvChange::Detach(key) => env.retain(|k| *k != key),
        }
    }
}

pub fn env_named<'a>(all: &'a [EnvSecret], name: &str) -> Result<Option<&'a EnvSecret>> {
    let name = name.trim();
    if let Some(e) = all.iter().find(|e| e.key == name) {
        return Ok(Some(e));
    }
    let by_var: Vec<&EnvSecret> = all.iter().filter(|e| e.var == name).collect();
    let by_label: Vec<&EnvSecret> = all
        .iter()
        .filter(|e| e.label.eq_ignore_ascii_case(name))
        .collect();
    match (&by_var[..], &by_label[..]) {
        ([one], _) | ([], [one]) => Ok(Some(one)),
        ([], []) => Ok(None),
        _ => bail!(
            "more than one saved env var sets {name}; name one by its label: {}",
            by_var
                .iter()
                .map(|e| e.label.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub fn no_env(all: &[EnvSecret], name: &str) -> anyhow::Error {
    let labels: Vec<&str> = all.iter().map(|e| e.label.as_str()).collect();
    match labels.as_slice() {
        [] => anyhow!("no saved env var is labeled {name} or sets it; none are saved"),
        labels => anyhow!(
            "no saved env var is labeled {name} or sets it; there are {}",
            labels.join(", ")
        ),
    }
}

impl Hub {
    async fn env_meta(&self, key: &str) -> Option<Meta> {
        let key = key.to_owned();
        self.db
            .read(move |c| {
                c.query_row(
                    "SELECT label, var FROM env_vars WHERE key = ?1",
                    [key],
                    |r| {
                        Ok(Meta {
                            label: r.get(0)?,
                            var: r.get(1)?,
                        })
                    },
                )
                .optional()
            })
            .await
            .ok()
            .flatten()
    }

    async fn env_exists(&self, key: &str) -> bool {
        self.env_meta(key).await.is_some()
    }

    pub async fn env_var_of(&self, key: &str) -> String {
        self.env_meta(key)
            .await
            .map_or_else(|| key.to_string(), |m| m.var)
    }

    fn in_settings(&self, name: &str) -> bool {
        crate::keys::kind_of(name, &self.providers.key_names()).is_some_and(|k| k.set_in_settings())
    }

    pub async fn set_credential(&self, name: &str, value: &str) -> Result<()> {
        let name = name.trim();
        if !self.in_settings(name) {
            bail!("Settings has no key called {name}");
        }
        self.providers.verify_credential(self, name, value).await?;
        self.providers
            .check_account(self, name, Some(value))
            .await?;
        self.check_rented(name, value).await?;
        self.secrets.set(name, value.trim()).await?;
        self.credential_changed(name).await;
        Ok(())
    }

    pub async fn delete_credential(&self, name: &str) -> Result<()> {
        if !self.in_settings(name) {
            bail!("Settings has no key called {name}");
        }
        self.providers.check_account(self, name, None).await?;
        self.secrets.delete(name).await?;
        self.credential_changed(name).await;
        Ok(())
    }

    pub async fn credential_names(&self) -> Result<Vec<String>> {
        Ok(self
            .secrets
            .names()
            .await?
            .into_iter()
            .filter(|n| self.in_settings(n))
            .collect())
    }

    pub(super) async fn exa_key(&self) -> Result<Option<String>> {
        Ok(self
            .secrets
            .get(crate::keys::EXA)
            .await?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()))
    }

    pub async fn exa_tools(&self) -> Vec<ToolDef> {
        match self.exa_key().await {
            Ok(Some(key)) => self.exa.defs(&self.http, key).await,
            Ok(None) => Vec::new(),
            Err(e) => {
                tracing::warn!("couldn't read {}: {e:#}", crate::keys::EXA);
                Vec::new()
            }
        }
    }

    async fn exa_call(
        &self,
        tool: &str,
        input: serde_json::Value,
    ) -> Result<(serde_json::Value, f64)> {
        let key = self.exa_key().await?;
        self.exa.call_priced(&self.http, key, tool, input).await
    }

    pub async fn exa_call_for(
        &self,
        thread: ThreadId,
        project: ProjectId,
        tool: &str,
        input: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let (out, usd) = self.exa_call(tool, input).await?;
        if let Err(e) = self
            .db
            .record_exa_call(
                thread,
                project,
                corra_proto::now_ms(),
                tool.to_string(),
                usd,
            )
            .await
        {
            tracing::warn!("couldn't record an Exa call's price: {e:#}");
        }
        Ok(out)
    }

    pub fn set_exa_url(&self, url: String) {
        self.exa.set_url(url);
    }

    async fn credential_changed(&self, name: &str) {
        for agent in crate::keys::agents_signing_in_with(name) {
            crate::usage::login_changed(self, agent).await;
        }
        if name == crate::keys::EXA {
            self.exa.invalidate();
        }
    }

    pub async fn env_secrets(&self) -> Result<Vec<EnvSecret>> {
        let mut out: Vec<EnvSecret> = self
            .db
            .read(move |c| {
                c.prepare("SELECT key, label, var FROM env_vars")?
                    .query_map([], |r| {
                        Ok(EnvSecret {
                            key: r.get(0)?,
                            label: r.get(1)?,
                            var: r.get(2)?,
                        })
                    })?
                    .readable("the env vars")
            })
            .await?;
        out.sort_by_key(|e| (e.label.to_lowercase(), e.key.clone()));
        Ok(out)
    }

    pub async fn save_env(
        self: &std::sync::Arc<Self>,
        key: Option<&str>,
        label: &str,
        var: &str,
        value: Option<&str>,
    ) -> Result<EnvSecret> {
        let label = label.trim();
        let var = var.trim();
        if label.is_empty() {
            bail!("give the env var a label");
        }
        if !valid_var(var) {
            bail!(
                "an env var name may use letters, digits and '_', and doesn't start with a digit"
            );
        }
        let value = value.filter(|v| !v.is_empty());
        let others = self.env_secrets().await?;
        if let Some(o) = others
            .iter()
            .find(|o| Some(o.key.as_str()) != key && o.label.eq_ignore_ascii_case(label))
        {
            bail!("an env var is already labeled {}", o.label);
        }
        let key = match key {
            Some(k) => {
                if !self.env_exists(k).await {
                    bail!("no such env var");
                }
                k.to_string()
            }
            None => {
                if value.is_none() {
                    bail!("give the env var a value");
                }
                new_id().to_string()
            }
        };
        if self.env_var_of(&key).await != var {
            for p in self
                .db
                .projects()
                .await?
                .iter()
                .filter(|p| p.env.contains(&key))
            {
                let mut other = None;
                for e in p.env.iter().filter(|e| **e != key) {
                    if self.env_var_of(e).await == var {
                        other = Some(e);
                        break;
                    }
                }
                if let Some(other) = other {
                    bail!(
                        "{} already gets {var} from {}",
                        p.name,
                        self.env_meta(other)
                            .await
                            .map_or_else(|| other.clone(), |m| m.label)
                    );
                }
            }
        }
        let name = crate::keys::env_value(&key);
        let sealed = value.map(|v| self.secrets.seal(v)).transpose()?;
        let row = [key.clone(), label.to_string(), var.to_string()];
        let save = move |c: &rusqlite::Transaction| {
            if let Some(sealed) = &sealed {
                crate::secrets::keep(c, &name, sealed)?;
            }
            c.execute(
                "INSERT INTO env_vars (key, label, var) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO UPDATE SET label = excluded.label, var = excluded.var",
                row,
            )
            .map(drop)
        };
        let was = self.env_meta(&key).await;
        if value.is_none() && was.is_some_and(|m| m.label == label && m.var == var) {
            self.db.write(move |c| save(c)).await?;
        } else {
            self.change_env(&key, AccessEnd::Changed, save).await?;
        }
        self.publish_env()
            .await?
            .into_iter()
            .find(|e| e.key == key)
            .ok_or_else(|| anyhow!("the env var didn't save"))
    }

    async fn publish_env(&self) -> Result<Vec<EnvSecret>> {
        let env = self.env_secrets().await?;
        self.publish(Outbound::All(HubToApp::EnvVars { env: env.clone() }));
        Ok(env)
    }

    pub async fn delete_env(self: &std::sync::Arc<Self>, key: &str) -> Result<()> {
        let row = key.to_owned();
        self.change_env(key, AccessEnd::Removed, move |c| {
            c.execute("DELETE FROM env_vars WHERE key = ?1", [&row])?;
            crate::secrets::forget(c, &crate::keys::env_value(&row))
        })
        .await?;
        self.publish_env().await?;
        for p in self.db.projects().await? {
            if !p.env.iter().any(|e| e == key) {
                continue;
            }
            let gone = key.to_owned();
            if let Some((p, ())) = self
                .db
                .change_project(p.id, move |p| {
                    if !p.env.contains(&gone) {
                        return Ok(None);
                    }
                    p.env.retain(|e| *e != gone);
                    Ok(Some(()))
                })
                .await?
            {
                self.publish_project(p.id).await;
            }
        }
        self.drop_lost_access().await
    }

    pub async fn keys_of(&self, change: &EnvChange) -> Result<Vec<String>> {
        match change {
            EnvChange::Keys(refs) => self.resolve_env(refs, false).await,
            EnvChange::Named(refs) => self.resolve_env(refs, true).await,
            EnvChange::Attach(key) => Ok(vec![key.clone()]),
            EnvChange::Detach(_) => Ok(vec![]),
        }
    }

    pub async fn resolve_env(&self, refs: &[String], by_name: bool) -> Result<Vec<String>> {
        let all = self.env_secrets().await?;
        let mut out: Vec<String> = vec![];
        for r in refs.iter().map(|r| r.trim()).filter(|r| !r.is_empty()) {
            let key = if by_name {
                let named = env_named(&all, r)?.ok_or_else(|| no_env(&all, r))?;
                named.key.clone()
            } else {
                r.to_string()
            };
            if !out.contains(&key) {
                out.push(key);
            }
        }
        let var = |k: &str| {
            all.iter()
                .find(|e| e.key == k)
                .map(|e| e.var.clone())
                .unwrap_or_else(|| k.to_string())
        };
        let label = |k: &str| {
            all.iter()
                .find(|e| e.key == k)
                .map(|e| e.label.clone())
                .unwrap_or_else(|| k.to_string())
        };
        for (i, a) in out.iter().enumerate() {
            if let Some(b) = out[..i].iter().find(|b| var(b) == var(a)) {
                bail!(
                    "{} and {} both set {}; a project takes one",
                    label(b),
                    label(a),
                    var(a)
                );
            }
        }
        Ok(out)
    }

    pub async fn project_env(&self, p: &Project) -> Result<Vec<(String, String)>> {
        let mut out = Vec::with_capacity(p.env.len());
        for key in &p.env {
            let var = self.env_var_of(key).await;
            let value = self.secrets.get(&crate::keys::env_value(key)).await;
            if let Some(v) = value.with_context(|| format!("reading the env var {var}"))? {
                out.push((var, v));
            }
        }
        Ok(out)
    }
}
