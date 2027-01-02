use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow, bail};
use corra_mcp::{Auth, Client, Error, Identity, Login, LoginStore, PastedClient, PendingSignIn};
use corra_proto::*;

use super::live::{Why, options};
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

    pub(super) fn apart(&self, url: &str) -> Result<(Client, Arc<OneSignIn>)> {
        let login = Arc::new(OneSignIn::default());
        let client = Client::new(options(url, Auth::SignIn(login.clone())))?;
        Ok((client, login))
    }

    async fn signs_in_with(&self, s: &Saved) -> Result<(Client, Option<Arc<OneSignIn>>)> {
        if s.sign_in == McpSignInKind::Browser {
            return Ok((self.live(s).await?.client.clone(), None));
        }
        let (client, login) = self.apart(self.whole_url(s).await?.as_str())?;
        Ok((client, Some(login)))
    }

    pub async fn sign_in_mcp(self: &Arc<Self>, server: McpServerId) -> Result<McpSignIn> {
        let s = self.saved_mcp(server).await?;
        let me = self.mcp_identity(self.pasted_client(&s).await?).await;
        let (client, _) = self.signs_in_with(&s).await?;
        let started = match client.start_sign_in(&me).await {
            Ok(started) => started,
            Err(Error::ClientNeeded { issuer }) => {
                let since = now_ms();
                let why = format!(
                    "{issuer} only knows apps registered there by hand, so it needs a client ID"
                );
                self.still_needs(&s, McpState::Client { since, issuer })
                    .await;
                bail!(why);
            }
            Err(Error::Settings(_)) if !self.address().starts_with("https://") => bail!(
                "to sign in, Corra has to be at an https address or on this computer, and it's at {}",
                self.address()
            ),
            Err(Error::NoSignIn) => {
                self.still_needs(&s, McpState::Token { since: now_ms() })
                    .await;
                bail!("{} has no sign-in; it takes a token", s.name)
            }
            Err(e) => return Err(e.into()),
        };
        let sealed = self.secrets.seal(&corra_core::json(&started.pending))?;
        let (key, now) = (s.key, now_ms());
        self.db
            .write(move |c| saved::asks_for_a_sign_in(c, key, now, &sealed))
            .await?;
        self.publish_mcp().await;
        Ok(McpSignIn { url: started.url })
    }

    async fn still_needs(&self, s: &Saved, state: McpState) {
        if s.needs_the_user() {
            self.set_mcp_state(s, state).await;
        }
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
            if crate::hub::hash_token(pending.state()) != crate::hub::hash_token(state) {
                continue;
            }
            let (key, asked_at) = (s.key, s.asked_at);
            let ours = self
                .db
                .write(move |c| saved::take_sign_in(c, key, asked_at))
                .await?;
            return Ok(ours.then_some((s, pending)));
        }
        Ok(None)
    }

    pub async fn mcp_came_back(self: &Arc<Self>, query: &str) -> Result<CameBack> {
        let mut said = url::form_urlencoded::parse(query.as_bytes());
        let state = said.find(|(name, _)| name == "state");
        let Some((_, state)) = state.filter(|(_, state)| !state.is_empty()) else {
            return Ok(CameBack::Unknown);
        };
        let Some((s, pending)) = self.pending_mcp(&state).await? else {
            return Ok(CameBack::Unknown);
        };
        let server = self.known_lists(&s).await.and_then(|l| l.title.clone());
        let server = server.unwrap_or_else(|| s.name.clone());
        let finished = self.finish_mcp(&s, pending, query).await;
        let failed = match finished {
            Ok(Ok(())) => None,
            Ok(Err(why)) => Some(why),
            Err(e) => {
                self.sign_in_failed(&s, "something broke in Corra; its log says what")
                    .await;
                return Err(e);
            }
        };
        if let Some(why) = failed {
            tracing::info!(server = s.name, "signing in to an MCP server failed: {why}");
            self.sign_in_failed(&s, &why).await;
            return Ok(CameBack::Failed { server, why });
        }
        self.publish_mcp().await;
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

    async fn sign_in_failed(&self, s: &Saved, why: &str) {
        let (key, kept) = (s.key, why.to_string());
        let noted = self
            .db
            .write(move |c| saved::sign_in_failed(c, key, &kept))
            .await;
        if let Err(e) = noted {
            tracing::warn!(server = s.name, "couldn't note a failed sign-in: {e:#}");
        }
        self.publish_mcp().await;
    }

    async fn finish_mcp(
        &self,
        s: &Saved,
        pending: PendingSignIn,
        query: &str,
    ) -> Result<Result<(), String>> {
        let (client, apart) = self.signs_in_with(s).await?;
        if let Err(e) = client.finish_sign_in(pending, query).await {
            return Ok(Err(plainly(e)));
        }
        let (key, now) = (s.key, now_ms());
        let Some(login) = apart else {
            self.db
                .write(move |c| saved::signed_in(c, key, now))
                .await?;
            return Ok(Ok(()));
        };
        let tried = client.tools().await;
        client.close().await;
        if let Err(e) = tried {
            return Ok(Err(format!(
                "the server didn't take the sign-in: {}",
                plainly(e)
            )));
        }
        let login = login.0.lock().unwrap().clone();
        let login = login.ok_or_else(|| anyhow!("the sign-in left nothing to keep"))?;
        let sealed = self.secrets.seal(&corra_core::json(&login))?;
        let to = new_id();
        let switched = self
            .db
            .write(move |c| saved::switch_to_browser(c, key, to, now, &sealed))
            .await?;
        if !switched {
            return Ok(Err("the server was changed meanwhile".to_string()));
        }
        self.hang_up_mcp(s.id).await;
        Ok(Ok(()))
    }

    pub(crate) async fn end_old_mcp_sign_ins(&self) {
        let before = now_ms() - ANSWER_WITHIN;
        match self.db.write(move |c| saved::run_out(c, before)).await {
            Ok(0) => {}
            Ok(_) => self.publish_mcp().await,
            Err(e) => tracing::warn!("couldn't end old sign-ins to MCP servers: {e:#}"),
        }
    }

    pub async fn sign_out_mcp(&self, server: McpServerId) -> Result<()> {
        let s = self.saved_mcp(server).await?;
        if s.sign_in != McpSignInKind::Browser {
            bail!("{} has no sign-in to end", s.name);
        }
        let live = self.live(&s).await?;
        live.client.sign_out().await?;
        let key = s.key;
        self.db.write(move |c| saved::wants_no_more(c, key)).await?;
        let state = McpState::SignIn { since: now_ms() };
        self.set_mcp_state(&s, state).await;
        Ok(())
    }
}

fn plainly(e: Error) -> String {
    match e {
        Error::SignIn(why) => why,
        Error::SignInNeeded
        | Error::MoreScopes(_)
        | Error::ClientNeeded { .. }
        | Error::NoSignIn
        | Error::Forbidden
        | Error::Unreachable(_)
        | Error::Busy { .. }
        | Error::TimedOut
        | Error::TooLarge
        | Error::Blocked(_)
        | Error::Server { .. }
        | Error::Cancelled
        | Error::Protocol(_)
        | Error::Store(_)
        | Error::Settings(_) => e.to_string(),
    }
}
