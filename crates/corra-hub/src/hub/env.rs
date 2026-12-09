use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use rusqlite::OptionalExtension;

use super::Hub;
use crate::db::Readable;

const SECRET: &str = "env.";

pub fn is_credential(name: &str) -> bool {
    !(name.starts_with(SECRET)
        || name.starts_with("machine_token.")
        || name.starts_with("push.")
        || name == crate::github_auth::SECRET
        || name == "key-check")
}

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

impl Hub {
    fn env_meta(&self, key: &str) -> Option<Meta> {
        self.db
            .with(|c| {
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
            .ok()
            .flatten()
    }

    fn env_exists(&self, key: &str) -> bool {
        self.env_meta(key).is_some()
    }

    pub fn env_var_of(&self, key: &str) -> String {
        self.env_meta(key)
            .map_or_else(|| key.to_string(), |m| m.var)
    }

    pub fn set_credential(&self, name: &str, value: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty()
            || !is_credential(name)
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        {
            bail!("a credential name may use letters, digits, '.', '_' and '-'");
        }
        self.providers.check_credential(name, value)?;
        self.secrets.set(name, value.trim())?;
        self.credential_changed(name);
        Ok(())
    }

    pub fn delete_credential(&self, name: &str) -> Result<()> {
        if !is_credential(name) {
            bail!("there's no credential called {name}");
        }
        self.secrets.delete(name)?;
        self.credential_changed(name);
        Ok(())
    }

    pub fn credential_names(&self) -> Result<Vec<String>> {
        Ok(self
            .secrets
            .names()?
            .into_iter()
            .filter(|n| is_credential(n))
            .collect())
    }

    fn exa_key(&self) -> Result<Option<String>> {
        Ok(self
            .secrets
            .get(crate::exa::SECRET_NAME)?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()))
    }

    pub async fn exa_tools(&self) -> Vec<ToolDef> {
        match self.exa_key() {
            Ok(Some(key)) => self.exa.defs(&self.http, key).await,
            Ok(None) => Vec::new(),
            Err(e) => {
                tracing::warn!("couldn't read {}: {e:#}", crate::exa::SECRET_NAME);
                Vec::new()
            }
        }
    }

    pub async fn exa_call(
        &self,
        tool: &str,
        input: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let key = self.exa_key()?;
        self.exa.call(&self.http, key, tool, input).await
    }

    pub fn set_exa_url(&self, url: String) {
        self.exa.set_url(url);
    }

    fn credential_changed(&self, name: &str) {
        if name == "claude.token" {
            self.usage.reset(AgentKind::Claude);
            crate::usage::publish_current(self, AgentKind::Claude);
        }
        if name == crate::exa::SECRET_NAME {
            self.exa.invalidate();
        }
    }

    pub fn env_secrets(&self) -> Result<Vec<EnvSecret>> {
        let mut out: Vec<EnvSecret> = self.db.with(|c| {
            c.prepare("SELECT key, label, var FROM env_vars")?
                .query_map([], |r| {
                    Ok(EnvSecret {
                        key: r.get(0)?,
                        label: r.get(1)?,
                        var: r.get(2)?,
                    })
                })?
                .readable("the env vars")
        })?;
        out.sort_by_key(|e| (e.label.to_lowercase(), e.key.clone()));
        Ok(out)
    }

    pub fn save_env(
        &self,
        key: Option<&str>,
        label: &str,
        var: &str,
        value: Option<&str>,
    ) -> Result<EnvSecret> {
        let label = label.trim();
        let var = var.trim();
        if label.is_empty() {
            bail!("give the secret a label");
        }
        if !valid_var(var) {
            bail!(
                "an env var name may use letters, digits and '_', and doesn't start with a digit"
            );
        }
        let value = value.filter(|v| !v.is_empty());
        let others = self.env_secrets()?;
        if let Some(o) = others
            .iter()
            .find(|o| Some(o.key.as_str()) != key && o.label.eq_ignore_ascii_case(label))
        {
            bail!("a secret is already labeled {}", o.label);
        }
        let key = match key {
            Some(k) => {
                if !self.env_exists(k) {
                    bail!("no such secret");
                }
                k.to_string()
            }
            None => {
                if value.is_none() {
                    bail!("give the secret a value");
                }
                new_id().to_string()
            }
        };
        if self.env_var_of(&key) != var {
            for p in self.db.projects()?.iter().filter(|p| p.env.contains(&key)) {
                if let Some(other) = p
                    .env
                    .iter()
                    .find(|e| **e != key && self.env_var_of(e) == var)
                {
                    bail!(
                        "{} already gets {var} from {}",
                        p.name,
                        self.env_meta(other)
                            .map_or_else(|| other.clone(), |m| m.label)
                    );
                }
            }
        }
        if let Some(v) = value {
            self.secrets.set(&format!("{SECRET}{key}"), v)?;
        }
        self.db.with(|c| {
            c.execute(
                "INSERT INTO env_vars (key, label, var) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO UPDATE SET label = excluded.label, var = excluded.var",
                [&key, label, var],
            )
        })?;
        self.env_secrets()?
            .into_iter()
            .find(|e| e.key == key)
            .ok_or_else(|| anyhow!("the secret didn't save"))
    }

    pub fn delete_env(&self, key: &str) -> Result<()> {
        self.secrets.delete(&format!("{SECRET}{key}"))?;
        self.db
            .with(|c| c.execute("DELETE FROM env_vars WHERE key = ?1", [key]))?;
        for mut p in self.db.projects()? {
            if p.env.iter().any(|e| e == key) {
                p.env.retain(|e| e != key);
                self.db.update_project(&p)?;
                self.publish_project(&p);
            }
        }
        Ok(())
    }

    pub fn resolve_env(&self, refs: &[String], loose: bool) -> Result<Vec<String>> {
        let all = self.env_secrets()?;
        let mut out: Vec<String> = vec![];
        for r in refs.iter().map(|r| r.trim()).filter(|r| !r.is_empty()) {
            let key = if !loose || all.iter().any(|e| e.key == r) {
                r.to_string()
            } else {
                let by_var: Vec<&EnvSecret> = all.iter().filter(|e| e.var == r).collect();
                let by_label: Vec<&EnvSecret> = all
                    .iter()
                    .filter(|e| e.label.eq_ignore_ascii_case(r))
                    .collect();
                match (&by_var[..], &by_label[..]) {
                    ([one], _) | ([], [one]) => one.key.clone(),
                    ([], []) => r.to_string(),
                    _ => bail!(
                        "more than one secret sets {r}; name one by its label: {}",
                        by_var
                            .iter()
                            .map(|e| e.label.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                }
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

    pub fn project_env(&self, p: &Project) -> Vec<(String, String)> {
        p.env
            .iter()
            .filter_map(|key| {
                let v = self.secrets.get(&format!("{SECRET}{key}")).ok().flatten()?;
                Some((self.env_var_of(key), v))
            })
            .collect()
    }
}
