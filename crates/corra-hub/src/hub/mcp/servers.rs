use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use corra_mcp::{Auth, Client, Error, PastedClient, Way};
use corra_proto::app::HubToApp;
use corra_proto::mcp::McpDef;
use corra_proto::*;
use url::Url;

use super::live::{Why, options};
use super::saved::{self, Saved};
use super::signing::OneSignIn;
use crate::hub::{Hub, Outbound};
use crate::keys::{self, McpPart};
use crate::secrets;

const LONGEST_NAME: usize = 32;
const LONGEST_ABOUT: usize = 160;

pub struct NewMcp {
    pub url: String,
    pub name: String,
    pub key: McpKey,
}

#[derive(Default)]
pub struct McpChange {
    pub name: Option<String>,
    pub url: Option<String>,
    pub key: Option<McpKey>,
}

struct Keys {
    sign_in: McpSignInKind,
    client_id: Option<String>,
    sealed: Vec<(McpPart, String)>,
}

fn plain_name(said: &str) -> String {
    let mut name = String::new();
    for c in said.trim().chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            name.push(c.to_ascii_lowercase());
        } else if !name.ends_with('-') && !name.is_empty() {
            name.push('-');
        }
    }
    let cut: String = name.chars().take(LONGEST_NAME).collect();
    cut.trim_end_matches('-').to_string()
}

fn named(said: &str) -> Result<String> {
    let name = plain_name(said);
    if name.is_empty() {
        bail!("give the server a name with a letter or digit in it");
    }
    if name == "corra" {
        bail!("corra is the name of Corra's own tools; pick another");
    }
    Ok(name)
}

fn address(said: &str) -> Result<Url> {
    let said = said.trim();
    let whole = if said.contains("://") {
        said.to_string()
    } else {
        format!("https://{said}")
    };
    Url::parse(&whole)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        .ok_or_else(|| anyhow!("{said} isn't an address; it looks like https://example.com/mcp"))
}

fn guessed_name(title: Option<&str>, url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    let from_host = || {
        if !matches!(url.host(), Some(url::Host::Domain(_))) {
            return "server".to_string();
        }
        let parts: Vec<&str> = host.split('.').collect();
        let given = parts.iter().rev().skip(1).find(|p| {
            !matches!(
                **p,
                "mcp" | "www" | "api" | "com" | "co" | "github" | "googleapis"
            )
        });
        given.map_or(host, |p| *p).to_string()
    };
    let title = title.map(plain_name).filter(|t| !t.is_empty());
    title.unwrap_or_else(|| plain_name(&from_host()))
}

pub(super) fn headers(key: &McpKey) -> Option<Vec<(String, String)>> {
    match key {
        McpKey::Token { token } => Some(vec![(
            "authorization".to_string(),
            format!("Bearer {}", token.trim()),
        )]),
        McpKey::Header { name, value } => {
            Some(vec![(name.trim().to_string(), value.trim().to_string())])
        }
        McpKey::None | McpKey::Browser { .. } => None,
    }
}

fn about(tool: &McpDef) -> String {
    let said = tool.get("description").as_str().unwrap_or_default();
    let line = said.split_whitespace().collect::<Vec<_>>().join(" ");
    let end = line.find(". ").unwrap_or(line.len());
    let sentence = line[..end].trim_end_matches('.');
    if sentence.chars().count() <= LONGEST_ABOUT {
        return sentence.to_string();
    }
    let cut: String = sentence.chars().take(LONGEST_ABOUT).collect();
    format!("{}…", cut.trim_end())
}

impl Hub {
    fn mcp_keys(&self, key: &McpKey) -> Result<Keys> {
        let seal = |part: McpPart, value: String| -> Result<(McpPart, String)> {
            Ok((part, self.secrets.seal(&value)?))
        };
        if let Some(headers) = headers(key) {
            if headers
                .iter()
                .any(|(name, value)| name.is_empty() || value.is_empty())
            {
                bail!("the token is empty");
            }
            return Ok(Keys {
                sign_in: McpSignInKind::Token,
                client_id: None,
                sealed: vec![seal(McpPart::Headers, corra_core::json(&headers))?],
            });
        }
        let McpKey::Browser { client } = key else {
            return Ok(Keys {
                sign_in: McpSignInKind::None,
                client_id: None,
                sealed: vec![],
            });
        };
        let id = client.as_ref().map(|c| c.id.trim().to_string());
        let secret = client.as_ref().and_then(|c| c.secret.as_deref());
        let secret = secret.map(str::trim).filter(|s| !s.is_empty());
        Ok(Keys {
            sign_in: McpSignInKind::Browser,
            client_id: id.filter(|id| !id.is_empty()),
            sealed: match secret {
                Some(secret) => vec![seal(McpPart::Client, secret.to_string())?],
                None => vec![],
            },
        })
    }

    pub(super) async fn saved_mcp(&self, server: McpServerId) -> Result<Saved> {
        let found = self.db.read(move |c| saved::one(c, server)).await?;
        found.ok_or_else(|| anyhow!("that MCP server was removed"))
    }

    pub async fn mcp_infos(&self) -> Result<Vec<McpServerInfo>> {
        let (all, mut given) = self
            .db
            .read(|c| -> rusqlite::Result<_> { Ok((saved::all(c)?, saved::given(c)?)) })
            .await?;
        let mut out = Vec::with_capacity(all.len());
        for s in all {
            let given = given.remove(&s.id);
            out.push(self.mcp_info_of(s, given).await?);
        }
        Ok(out)
    }

    pub async fn mcp_info(&self, server: McpServerId) -> Result<McpServerInfo> {
        let infos = self.mcp_infos().await?;
        let mut infos = infos.into_iter();
        infos
            .find(|s| s.id == server)
            .ok_or_else(|| anyhow!("that MCP server was removed"))
    }

    async fn mcp_info_of(&self, s: Saved, given: Option<saved::Given>) -> Result<McpServerInfo> {
        let lists = self.live(&s).await?.lists();
        let id = s.id;
        let off = self.db.read(move |c| saved::tools_off(c, id)).await?;
        let tools = lists.iter().flat_map(|l| &l.tools).map(|t| McpToolInfo {
            title: t.get("title").as_str().map(String::from),
            about: about(t),
            reads: t.get("annotations")["readOnlyHint"] == true,
            on: !off.contains(&t.name),
            name: t.name.clone(),
        });
        let (projects, threads) = given.map_or_else(Default::default, |g| (g.projects, g.threads));
        Ok(McpServerInfo {
            id: s.id,
            name: s.name,
            title: lists.as_ref().and_then(|l| l.title.clone()),
            url: s.url,
            sign_in: s.sign_in,
            client_id: s.client_id,
            signed_in_at: s.signed_in_at,
            answered_at: s.answered_at,
            state: s.state,
            projects,
            threads,
            tools: tools.collect(),
        })
    }

    pub(in crate::hub) async fn publish_mcp(&self) {
        let _newest_last = self.mcp.publishing.lock().await;
        match self.mcp_infos().await {
            Ok(servers) => self.publish(Outbound::All(HubToApp::McpServers { servers })),
            Err(e) => tracing::warn!("couldn't tell the apps about the MCP servers: {e:#}"),
        }
    }

    pub async fn look_mcp(&self, url: String) -> Result<McpFound> {
        let url = address(&url)?;
        let once = Arc::new(OneSignIn::default());
        let client = Client::new(options(url.as_str(), Auth::SignIn(once)))?;
        let answered = async {
            let server = client.server().await?;
            client.tools().await?;
            Ok::<_, Error>(server)
        };
        let answered = answered.await;
        let found = |needs: McpNeeds, can_sign_in: bool, title: Option<&str>, issuer| McpFound {
            needs,
            can_sign_in,
            name: guessed_name(title, &url),
            issuer,
            back: self.mcp_back(),
        };
        let offer = client.sign_in_offer(&self.mcp_identity(None).await).await;
        let found = match (answered, offer) {
            (Ok(server), offer) => {
                let offer = offer.ok().filter(|offer| offer.named);
                let about = server.about.as_ref();
                let title = about.map(|a| a.title.as_deref().unwrap_or(&a.name));
                found(
                    McpNeeds::Nothing,
                    offer.is_some(),
                    title,
                    offer.map(|o| o.issuer),
                )
            }
            (Err(Error::SignInNeeded), Ok(offer)) => {
                let needs = match offer.way {
                    Way::Ready => McpNeeds::SignIn,
                    Way::PastedClient => McpNeeds::Client,
                };
                found(needs, true, None, Some(offer.issuer))
            }
            (Err(Error::SignInNeeded), Err(Error::NoSignIn)) => {
                found(McpNeeds::Token, false, None, None)
            }
            (Err(Error::SignInNeeded), Err(why)) => {
                tracing::info!("an MCP server's sign-in can't be used: {why}");
                found(McpNeeds::Token, false, None, None)
            }
            (Err(Error::Unreachable(why)), _) => bail!("{} can't be reached: {why}", url.as_str()),
            (Err(Error::Protocol(_) | Error::Server { .. }), _) => {
                bail!("no MCP server answers at {}", url.as_str())
            }
            (Err(e), _) => return Err(e.into()),
        };
        client.close().await;
        Ok(found)
    }

    async fn free_mcp_name(&self, name: &str, but: Option<McpServerId>) -> Result<String> {
        let name = named(name)?;
        let all = self.db.read(saved::all).await?;
        if all.iter().any(|s| s.name == name && Some(s.id) != but) {
            bail!("an MCP server is named {name} already");
        }
        Ok(name)
    }

    async fn takes(&self, url: &Url, headers: Vec<(String, String)>) -> Result<()> {
        let client = Client::new(options(url.as_str(), Auth::Headers(headers)))?;
        let tried = client.tools().await;
        client.close().await;
        match tried {
            Ok(_) => Ok(()),
            Err(Error::SignInNeeded | Error::Forbidden) => {
                bail!("the server doesn't take this token")
            }
            Err(e) => Err(e.into()),
        }
    }

    pub async fn add_mcp(self: &Arc<Self>, new: NewMcp) -> Result<McpServerInfo> {
        let url = address(&new.url)?;
        let name = self.free_mcp_name(&new.name, None).await?;
        let keys = self.mcp_keys(&new.key)?;
        if let Some(headers) = headers(&new.key) {
            self.takes(&url, headers).await?;
        }
        let s = Saved {
            id: new_id(),
            name,
            url: url.to_string(),
            sign_in: keys.sign_in,
            key: new_id(),
            client_id: keys.client_id,
            signed_in_at: None,
            protocol: None,
            answered_at: None,
            state: match keys.sign_in {
                McpSignInKind::Browser => McpState::SignIn { since: now_ms() },
                McpSignInKind::None | McpSignInKind::Token => McpState::Fine,
            },
        };
        let (row, sealed) = (s.clone(), keys.sealed);
        self.db
            .write(move |c| -> rusqlite::Result<()> {
                saved::insert(c, &row)?;
                keep_keys(c, row.key, &sealed)
            })
            .await?;
        if s.sign_in != McpSignInKind::Browser
            && let Err(e) = self.read_mcp(&s, Why::Due).await
        {
            tracing::info!(server = s.name, "a new MCP server didn't answer: {e}");
        }
        self.publish_mcp().await;
        self.mcp_info(s.id).await
    }

    pub async fn change_mcp(
        self: &Arc<Self>,
        server: McpServerId,
        change: McpChange,
    ) -> Result<McpServerInfo> {
        let before = self.saved_mcp(server).await?;
        let mut s = before.clone();
        if let Some(name) = &change.name {
            s.name = self.free_mcp_name(name, Some(server)).await?;
        }
        let url = match &change.url {
            Some(url) => address(url)?,
            None => address(&before.url)?,
        };
        let moved = url.as_str() != before.url;
        if !moved && change.key.is_none() {
            self.db.write(move |c| saved::change(c, &s)).await?;
            self.publish_mcp().await;
            return self.mcp_info(server).await;
        }
        let same_place = address(&before.url)?.origin() == url.origin();
        let kept = keys::mcp(before.key, McpPart::Headers);
        let mut sealed = vec![];
        s.key = new_id();
        s.protocol = None;
        s.state = McpState::Fine;
        if let Some(key) = &change.key {
            let keys = self.mcp_keys(key)?;
            if let Some(headers) = headers(key) {
                self.takes(&url, headers).await?;
            }
            (s.sign_in, s.client_id, sealed) = (keys.sign_in, keys.client_id, keys.sealed);
        } else if let (true, Some(headers)) = (same_place, self.secrets.get(&kept).await?) {
            sealed = vec![(McpPart::Headers, self.secrets.seal(&headers)?)];
        } else {
            s.client_id = None;
        }
        s.url = url.to_string();
        match s.sign_in {
            McpSignInKind::Browser => {
                s.signed_in_at = None;
                s.state = McpState::SignIn { since: now_ms() };
            }
            McpSignInKind::Token if sealed.is_empty() => {
                s.state = McpState::Token { since: now_ms() };
            }
            McpSignInKind::None | McpSignInKind::Token => {}
        }
        self.live(&before).await?.client.settled().await;
        let (row, old) = (s.clone(), before.key);
        self.db
            .write(move |c| -> rusqlite::Result<()> {
                saved::change(c, &row)?;
                saved::forget_keys(c, old)?;
                keep_keys(c, row.key, &sealed)
            })
            .await?;
        self.leave_mcp(&before).await;
        if !s.needs_the_user()
            && let Err(e) = self.read_mcp(&s, Why::Due).await
        {
            tracing::info!(server = s.name, "a changed MCP server didn't answer: {e}");
        }
        self.publish_mcp().await;
        self.mcp_info(server).await
    }

    async fn leave_mcp(&self, s: &Saved) {
        let Some(live) = self.hang_up_mcp(s.id).await else {
            return;
        };
        let name = s.name.clone();
        tokio::spawn(async move {
            if let Err(e) = live.client.sign_out().await {
                tracing::info!(server = name, "couldn't sign out of an MCP server: {e}");
            }
        });
    }

    pub async fn switch_mcp_tool(&self, server: McpServerId, tool: String, on: bool) -> Result<()> {
        self.saved_mcp(server).await?;
        self.db
            .write(move |c| saved::switch_tool(c, server, &tool, on))
            .await?;
        self.publish_mcp().await;
        Ok(())
    }

    pub async fn give_mcp(&self, server: McpServerId, to: McpHolder, given: bool) -> Result<()> {
        self.saved_mcp(server).await?;
        if given {
            match to {
                McpHolder::Project(id) => {
                    let p = self.db.project(id).await?;
                    let p = p.ok_or_else(|| anyhow!("no such project"))?;
                    if p.trusted {
                        bail!("a manager has MCP servers of its own; give it to the manager");
                    }
                }
                McpHolder::Thread(id) => {
                    let t = self.db.thread(id).await?;
                    t.ok_or_else(|| anyhow!("no such thread"))?;
                }
            }
        }
        self.db
            .write(move |c| saved::give(c, server, to, given))
            .await?;
        self.publish_mcp().await;
        Ok(())
    }

    pub async fn mcp_there(&self, servers: &[McpServerId]) -> Result<()> {
        for server in servers {
            self.saved_mcp(*server).await?;
        }
        Ok(())
    }

    pub async fn try_mcp(self: &Arc<Self>, server: McpServerId) -> Result<McpServerInfo> {
        let s = self.saved_mcp(server).await?;
        if let Err(e) = self.read_mcp(&s, Why::Changed).await {
            tracing::info!(server = s.name, "an MCP server still doesn't answer: {e}");
        }
        self.mcp_info(server).await
    }

    pub async fn remove_mcp(&self, server: McpServerId) -> Result<()> {
        let s = self.saved_mcp(server).await?;
        self.live(&s).await?.client.settled().await;
        let gone = s.clone();
        self.db.write(move |c| saved::remove(c, &gone)).await?;
        self.leave_mcp(&s).await;
        self.publish_mcp().await;
        Ok(())
    }

    pub(super) async fn pasted_client(&self, s: &Saved) -> Result<Option<PastedClient>> {
        let Some(id) = s.client_id.clone() else {
            return Ok(None);
        };
        let secret = self.secrets.get(&keys::mcp(s.key, McpPart::Client)).await?;
        Ok(Some(PastedClient { id, secret }))
    }
}

fn keep_keys(
    c: &rusqlite::Connection,
    key: uuid::Uuid,
    sealed: &[(McpPart, String)],
) -> rusqlite::Result<()> {
    sealed
        .iter()
        .try_for_each(|(part, sealed)| secrets::keep(c, &keys::mcp(key, *part), sealed))
}
