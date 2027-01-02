use std::sync::{Arc, Mutex};

use anyhow::{Result, bail};
use corra_mcp::{Error, Identity, Login, LoginStore, PastedClient, PendingSignIn};
use corra_proto::*;

use super::live::Why;
use super::saved::{self, Saved};
use crate::hub::Hub;
use crate::keys::{self, McpPart};

const BACK: &str = "/mcp/signed-in";
const DOCUMENT: &str = "/mcp/client.json";
const ANSWER_WITHIN: i64 = 10 * 60 * 1000;

#[derive(Default)]
pub(super) struct OneSignIn(Mutex<Option<Login>>);

#[async_trait::async_trait]
impl LoginStore for OneSignIn {
    async fn load(&self) -> Result<Option<Login>, String> {
        Ok(self.0.lock().unwrap().clone())
    }

    async fn save(&self, login: &Login) -> Result<(), String> {
        *self.0.lock().unwrap() = Some(login.clone());
        Ok(())
    }
}

pub enum CameBack {
    SignedIn(String),
    Failed { server: String, why: String },
    Unknown,
}

fn document_for(s: &Identity) -> Identity {
    Identity {
        client: None,
        ..s.clone()
    }
}

impl Hub {
    pub fn set_address(&self, url: &str) {
        let url = url.trim_end_matches('/').to_string();
        if self.mcp.address.set(url).is_err() {
            tracing::warn!("the hub's address was already set");
        }
    }

    fn address(&self) -> &str {
        self.mcp.address.get().map_or("", String::as_str)
    }

    pub(super) fn mcp_back(&self) -> String {
        format!("{}{BACK}", self.address())
    }

    fn named_by_document(&self) -> Identity {
        Identity {
            name: "Corra".to_string(),
            redirect: self.mcp_back(),
            home: Some(env!("CARGO_PKG_REPOSITORY").to_string()),
            document: Some(format!("{}{DOCUMENT}", self.address())),
            client: None,
        }
    }

    pub fn mcp_client_document(&self) -> Option<serde_json::Value> {
        let secure = self.address().starts_with("https://");
        secure.then(|| document_for(&self.named_by_document()).document_json())
    }

    pub(super) async fn mcp_identity(&self, client: Option<PastedClient>) -> Identity {
        let me = self.named_by_document();
        let open = corra_mcp::open_to_everyone(self.address()).await;
        Identity {
            document: me.document.clone().filter(|_| open),
            client,
            ..me
        }
    }

    pub async fn sign_in_mcp(self: &Arc<Self>, server: McpServerId) -> Result<McpSignIn> {
        let _one_at_a_time = self.mcp.signing.lock().await;
        let mut s = self.saved_mcp(server).await?;
        if s.sign_in != McpSignInKind::Browser {
            let key = McpKey::Browser { client: None };
            let change = super::McpChange {
                key: Some(key),
                ..Default::default()
            };
            self.change_mcp(server, change).await?;
            s = self.saved_mcp(server).await?;
        }
        let me = self.mcp_identity(self.pasted_client(&s).await?).await;
        let live = self.live(&s).await?;
        let started = match live.client.start_sign_in(&me).await {
            Ok(started) => started,
            Err(Error::ClientNeeded { issuer }) => {
                let since = now_ms();
                let state = McpState::Client {
                    since,
                    issuer: issuer.clone(),
                };
                self.set_mcp_state(&s, state).await;
                bail!("{issuer} only knows apps registered there by hand, so it needs a client ID");
            }
            Err(Error::Settings(_)) if !self.address().starts_with("https://") => bail!(
                "to sign in, Corra has to be at an https address or on this computer, and it's at {}",
                self.address()
            ),
            Err(Error::NoSignIn) => bail!("{} has no sign-in; it takes a token", s.name),
            Err(e) => return Err(e.into()),
        };
        let sealed = self.secrets.seal(&corra_core::json(&started.pending))?;
        let (key, now) = (s.key, now_ms());
        self.db
            .write(move |c| saved::asks_for_a_sign_in(c, key, now, &sealed))
            .await?;
        Ok(McpSignIn { url: started.url })
    }

    async fn pending_mcp(&self, state: &str) -> Result<Option<(Saved, PendingSignIn)>> {
        let since = now_ms() - ANSWER_WITHIN;
        let waiting = self
            .db
            .read(move |c| saved::waiting_for_a_sign_in(c, since))
            .await?;
        for s in waiting {
            let name = keys::mcp(s.key, McpPart::Pending);
            let Some(kept) = self.secrets.get(&name).await? else {
                continue;
            };
            let pending: PendingSignIn = serde_json::from_str(&kept)?;
            if crate::hub::hash_token(pending.state()) == crate::hub::hash_token(state) {
                self.secrets.delete(&name).await?;
                return Ok(Some((s, pending)));
            }
        }
        Ok(None)
    }

    pub async fn mcp_came_back(self: &Arc<Self>, query: &str) -> Result<CameBack> {
        let mut said = url::form_urlencoded::parse(query.as_bytes());
        let state = said.find(|(name, _)| name == "state");
        let Some((_, state)) = state.filter(|(_, state)| !state.is_empty()) else {
            return Ok(CameBack::Unknown);
        };
        let _one_at_a_time = self.mcp.signing.lock().await;
        let Some((s, pending)) = self.pending_mcp(&state).await? else {
            return Ok(CameBack::Unknown);
        };
        let live = self.live(&s).await?;
        let server = live.lists().and_then(|l| l.title.clone());
        let server = server.unwrap_or_else(|| s.name.clone());
        if let Err(e) = live.client.finish_sign_in(pending, query).await {
            tracing::info!(server = s.name, "signing in to an MCP server failed: {e}");
            self.publish_mcp().await;
            let why = e.to_string();
            return Ok(CameBack::Failed { server, why });
        }
        let (key, now) = (s.key, now_ms());
        self.db
            .write(move |c| saved::signed_in(c, key, now))
            .await?;
        let (hub, id) = (self.clone(), s.id);
        tokio::spawn(async move {
            let Ok(s) = hub.saved_mcp(id).await else {
                return;
            };
            if let Err(e) = hub.read_mcp(&s, Why::Changed).await {
                tracing::info!(server = s.name, "signed in, but the lists didn't come: {e}");
            }
            hub.publish_mcp().await;
        });
        Ok(CameBack::SignedIn(server))
    }

    pub async fn sign_out_mcp(&self, server: McpServerId) -> Result<()> {
        let s = self.saved_mcp(server).await?;
        if s.sign_in != McpSignInKind::Browser {
            bail!("{} has no sign-in to end", s.name);
        }
        let live = self.live(&s).await?;
        live.client.sign_out().await?;
        let state = McpState::SignIn { since: now_ms() };
        self.set_mcp_state(&s, state).await;
        Ok(())
    }
}
