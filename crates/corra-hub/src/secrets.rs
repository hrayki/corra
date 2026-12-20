use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

use rusqlite::OptionalExtension;

use crate::db::Db;

#[derive(Clone)]
pub struct Secrets {
    cipher: XChaCha20Poly1305,
    key: [u8; 32],
    db: Db,
}

impl Secrets {
    pub async fn open(db: Db, data: &Path) -> Result<Self> {
        let key = match std::env::var("CORRA_MASTER_KEY") {
            Ok(k) => STANDARD
                .decode(k.trim())
                .context("CORRA_MASTER_KEY must be base64")?,
            Err(_) => {
                let path = data.join("master.key");
                if path.exists() {
                    STANDARD.decode(std::fs::read_to_string(&path)?.trim())?
                } else {
                    use rand::RngExt;
                    let mut k = [0u8; 32];
                    rand::rng().fill(&mut k);
                    use std::io::Write;
                    use std::os::unix::fs::OpenOptionsExt;
                    let mut f = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&path)?;
                    f.write_all(STANDARD.encode(k).as_bytes())?;
                    tracing::warn!(
                        "no CORRA_MASTER_KEY set; made one in {}. Keep it out of backups of the database.",
                        path.display()
                    );
                    k.to_vec()
                }
            }
        };
        let key_arr: [u8; 32] = key
            .try_into()
            .map_err(|_| anyhow!("the master key must be 32 bytes"))?;
        let s = Secrets {
            cipher: XChaCha20Poly1305::new_from_slice(&key_arr).map_err(|_| anyhow!("bad key"))?,
            key: key_arr,
            db,
        };
        s.check_key().await?;
        Ok(s)
    }

    pub async fn usage_fingerprint(
        &self,
        chatgpt_part: Option<String>,
        agent: corra_proto::AgentKind,
    ) -> Option<String> {
        let mut parts: Vec<(String, String)> = Vec::new();
        for group in agent.logins() {
            for key in group.iter() {
                if key.on_hub {
                    if let Some(part) = &chatgpt_part {
                        parts.push((key.var.to_string(), part.clone()));
                    }
                } else if let Ok(Some(value)) = self.get(key.key).await {
                    let value = value.trim().to_string();
                    if !value.is_empty() {
                        parts.push((key.var.to_string(), value));
                    }
                }
            }
        }
        corra_proto::usage_account(&parts)
    }

    pub fn derive_hex(&self, label: &str, data: &[u8]) -> String {
        let hk = hkdf::Hkdf::<sha2::Sha256>::new(Some(&self.key), data);
        let mut out = [0u8; 32];
        hk.expand(label.as_bytes(), &mut out)
            .expect("32-byte HKDF expand");
        out.iter().map(|b| format!("{b:02x}")).collect()
    }

    async fn check_key(&self) -> Result<()> {
        match self.get(crate::keys::KEY_CHECK).await {
            Ok(Some(_)) => Ok(()),
            Ok(None) => {
                if let Some(first) = self.names().await?.into_iter().next() {
                    self.get(&first).await.map_err(|_| {
                        anyhow!("the master key doesn't open the saved credentials: CORRA_MASTER_KEY and master.key differ, or the key changed")
                    })?;
                }
                self.set(crate::keys::KEY_CHECK, "corra").await
            }
            Err(_) => bail!(
                "the master key doesn't open the saved credentials: CORRA_MASTER_KEY and master.key differ, or the key changed"
            ),
        }
    }

    pub async fn set(&self, name: &str, value: &str) -> Result<()> {
        use rand::RngExt;
        let mut nonce = [0u8; 24];
        rand::rng().fill(&mut nonce);
        let ct = self
            .cipher
            .encrypt(&XNonce::from(nonce), value.as_bytes())
            .map_err(|_| anyhow!("encryption failed"))?;
        let sealed = format!("{}.{}", STANDARD.encode(nonce), STANDARD.encode(ct));
        let name = name.to_string();
        self.db
            .write(move |c| {
                c.execute(
                    "INSERT INTO secrets (name, sealed) VALUES (?1, ?2) ON CONFLICT(name) DO UPDATE SET sealed = excluded.sealed",
                    [name, sealed],
                )
                .map(|_| ())
            })
            .await
    }

    pub async fn get(&self, name: &str) -> Result<Option<String>> {
        let key = name.to_string();
        let sealed: Option<String> = self
            .db
            .read(move |c| {
                c.query_row("SELECT sealed FROM secrets WHERE name = ?1", [key], |r| {
                    r.get(0)
                })
                .optional()
            })
            .await?;
        let Some(v) = sealed else {
            return Ok(None);
        };
        let (n, c) = v
            .split_once('.')
            .ok_or_else(|| anyhow!("bad secret record"))?;
        let nonce = XNonce::try_from(STANDARD.decode(n)?.as_slice())
            .map_err(|_| anyhow!("bad secret record"))?;
        let pt = self
            .cipher
            .decrypt(&nonce, STANDARD.decode(c)?.as_ref())
            .map_err(|_| anyhow!("can't decrypt {name}: wrong master key?"))?;
        Ok(Some(String::from_utf8(pt)?))
    }

    pub async fn delete(&self, name: &str) -> Result<()> {
        let name = name.to_string();
        self.db
            .write(move |c| {
                c.execute("DELETE FROM secrets WHERE name = ?1", [name])
                    .map(|_| ())
            })
            .await
    }

    pub async fn names(&self) -> Result<Vec<String>> {
        self.db
            .read(move |c| {
                c.prepare("SELECT name FROM secrets WHERE name != ?1 ORDER BY name")?
                    .query_map([crate::keys::KEY_CHECK], |r| r.get(0))?
                    .collect()
            })
            .await
    }
}
