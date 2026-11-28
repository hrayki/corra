use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde::{Deserialize, Serialize};

use super::Hub;

const SECRET: &str = "env.";
const META: &str = "env_meta:";

const MANAGER_KEYS: &[(&str, &str, &str)] = &[
    ("railway.token", "RAILWAY_API_TOKEN", "Railway"),
    ("cloudflare.token", "CLOUDFLARE_API_TOKEN", "Cloudflare"),
    (
        "cloudflare.account_id",
        "CLOUDFLARE_ACCOUNT_ID",
        "Cloudflare account ID",
    ),
];

#[derive(Serialize, Deserialize)]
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
    fn env_meta(&self, key: &str) -> Meta {
        self.db
            .kv_get(&format!("{META}{key}"))
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| Meta {
                label: key.to_string(),
                var: key.to_string(),
            })
    }

    fn env_keys(&self) -> Result<Vec<String>> {
        Ok(self
            .secrets
            .names()?
            .into_iter()
            .filter_map(|n| n.strip_prefix(SECRET).map(String::from))
            .collect())
    }

    fn env_exists(&self, key: &str) -> bool {
        self.secrets
            .get(&format!("{SECRET}{key}"))
            .ok()
            .flatten()
            .is_some()
    }

    pub fn env_var_of(&self, key: &str) -> String {
        self.env_meta(key).var
    }

    pub fn env_secrets(&self) -> Result<Vec<EnvSecret>> {
        let mut out: Vec<EnvSecret> = self
            .env_keys()?
            .into_iter()
            .map(|key| {
                let m = self.env_meta(&key);
                EnvSecret {
                    label: m.label,
                    var: m.var,
                    key,
                }
            })
            .collect();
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
                        self.env_meta(other).label
                    );
                }
            }
        }
        if let Some(v) = value {
            self.secrets.set(&format!("{SECRET}{key}"), v)?;
        }
        self.db.kv_set(
            &format!("{META}{key}"),
            &serde_json::to_string(&Meta {
                label: label.to_string(),
                var: var.to_string(),
            })?,
        )?;
        self.env_secrets()?
            .into_iter()
            .find(|e| e.key == key)
            .ok_or_else(|| anyhow!("the secret didn't save"))
    }

    pub fn delete_env(&self, key: &str) -> Result<()> {
        self.secrets.delete(&format!("{SECRET}{key}"))?;
        self.db.kv_delete(&format!("{META}{key}"))?;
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

    pub fn move_manager_keys(&self) -> Result<()> {
        for (old, var, label) in MANAGER_KEYS {
            let Some(value) = self.secrets.get(old)? else {
                continue;
            };
            let value = value.trim().to_string();
            if !value.is_empty() {
                let same = self.env_keys()?.into_iter().find(|k| {
                    self.env_var_of(k) == *var
                        && self
                            .secrets
                            .get(&format!("{SECRET}{k}"))
                            .ok()
                            .flatten()
                            .is_some_and(|v| v.trim() == value)
                });
                let key = match same {
                    Some(k) => k,
                    None => {
                        let named = self
                            .db
                            .projects()?
                            .iter()
                            .any(|p| p.env.iter().any(|e| e == var));
                        let key = if self.env_exists(var) || named {
                            new_id().to_string()
                        } else {
                            var.to_string()
                        };
                        let taken = self
                            .env_secrets()?
                            .iter()
                            .any(|e| e.label.eq_ignore_ascii_case(label));
                        let label = if taken {
                            format!("{label} (manager)")
                        } else {
                            label.to_string()
                        };
                        self.secrets.set(&format!("{SECRET}{key}"), &value)?;
                        self.db.kv_set(
                            &format!("{META}{key}"),
                            &serde_json::to_string(&Meta {
                                label,
                                var: var.to_string(),
                            })?,
                        )?;
                        key
                    }
                };
                for mut p in self.db.projects()?.into_iter().filter(|p| p.trusted) {
                    if p.env.iter().any(|e| self.env_var_of(e) == *var) {
                        continue;
                    }
                    p.env.push(key.clone());
                    self.db.update_project(&p)?;
                    self.publish_project(&p);
                }
            }
            self.secrets.delete(old)?;
            tracing::info!("moved {old} into the saved env vars as {var}");
        }
        Ok(())
    }
}
