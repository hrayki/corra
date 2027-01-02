use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow};
use corra_mcp::{
    Auth, Client, Error, Hearing, Limits, Listed, Offers, Options, SignInOffer, Wanted, Way,
};
use corra_proto::mcp::{McpDef, McpServer};
use corra_proto::*;
use tokio::task::AbortHandle;
use tokio::time::Instant;
use url::Url;

use super::saved::{self, Logins, Saved};
use super::servers;
use crate::hub::Hub;
use crate::keys::{self, McpPart};

const LARGEST_LISTS: usize = 4 << 20;
const MESSAGE_WAITS: Duration = Duration::from_secs(4);
const FIRST_LISTS_WAIT: Duration = Duration::from_secs(30);
const AWAY_REST: Duration = Duration::from_secs(30);
const QUIET_CLOSES: Duration = Duration::from_secs(30 * 60);
const NOTES_EVERY: Duration = Duration::from_secs(60);
const CHANGES_SETTLE: Duration = Duration::from_millis(300);

pub(super) struct Live {
    pub(super) key: uuid::Uuid,
    pub(super) client: Client,
    lists: Mutex<Option<Arc<McpServer>>>,
    fresh: Mutex<Fresh>,
    listing: tokio::sync::Mutex<()>,
    used: Mutex<Instant>,
    calls: AtomicUsize,
    watch: Mutex<Option<AbortHandle>>,
    noted: Mutex<Option<Instant>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Why {
    Due,
    Changed,
}

#[derive(Default)]
struct Fresh {
    until: Option<Instant>,
    heard: Option<Hearing>,
    away: Option<Instant>,
}

pub(super) struct InUse<'a>(&'a Live);

impl Drop for InUse<'_> {
    fn drop(&mut self) {
        self.0.calls.fetch_sub(1, Ordering::SeqCst);
        *self.0.used.lock().unwrap() = Instant::now();
    }
}

impl Live {
    pub(super) fn lists(&self) -> Option<Arc<McpServer>> {
        self.lists.lock().unwrap().clone()
    }

    pub(super) fn in_use(&self) -> InUse<'_> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        InUse(self)
    }

    fn due(&self) -> bool {
        let fresh = self.fresh.lock().unwrap();
        let now = Instant::now();
        if fresh.away.is_some_and(|at| now < at + AWAY_REST) {
            return false;
        }
        let hears = fresh.heard.as_ref().is_some_and(Hearing::is_open);
        !hears && fresh.until.is_none_or(|until| until <= now)
    }

    fn stop_watching(&self) {
        if let Some(watch) = self.watch.lock().unwrap().take() {
            watch.abort();
        }
    }

    fn quiet(&self) -> bool {
        self.calls.load(Ordering::SeqCst) == 0 && self.used.lock().unwrap().elapsed() > QUIET_CLOSES
    }
}

fn definitions<T: serde::Serialize>(listed: Vec<T>) -> Vec<McpDef> {
    let read = |one: T| serde_json::from_value(serde_json::to_value(one).ok()?).ok();
    listed.into_iter().filter_map(read).collect()
}

struct Read {
    lists: McpServer,
    fresh_for: Option<Duration>,
    lacks: Option<Vec<String>>,
}

fn if_allowed<T>(
    listed: Result<Listed<T>, Error>,
    lacks: &mut Option<Vec<String>>,
) -> Result<Listed<T>, Error> {
    let refused = match listed {
        Err(Error::MoreScopes(scopes)) => Some(scopes),
        Err(Error::Forbidden) => None,
        listed => return listed,
    };
    if let Some(scopes) = refused {
        lacks.get_or_insert_default().extend(scopes);
    }
    Ok(Listed {
        items: vec![],
        fresh_for: Some(Duration::MAX),
    })
}

async fn read_lists(client: &Client) -> Result<Read, Error> {
    let server = client.server().await?;
    let (tools, prompts, resources, templates) = tokio::join!(
        client.tools(),
        client.prompts(),
        client.resources(),
        client.resource_templates()
    );
    let mut lacks = None;
    let tools = tools?;
    let prompts = if_allowed(prompts, &mut lacks)?;
    let resources = if_allowed(resources, &mut lacks)?;
    let templates = if_allowed(templates, &mut lacks)?;
    let fresh_for = [
        tools.fresh_for,
        prompts.fresh_for,
        resources.fresh_for,
        templates.fresh_for,
    ];
    let lists = McpServer {
        name: String::new(),
        instance: None,
        title: server.about.and_then(|about| about.title),
        instructions: server.instructions,
        tools: definitions(tools.items),
        resources: definitions(resources.items),
        resource_templates: definitions(templates.items),
        prompts: definitions(prompts.items),
        unavailable: None,
    };
    Ok(Read {
        lists,
        fresh_for: fresh_for.into_iter().min().flatten(),
        lacks,
    })
}

pub(super) fn options(url: &str, auth: Auth) -> Options {
    Options {
        offers: Offers {
            questions: true,
            apps: true,
        },
        limits: Limits::default(),
        ..Options::new(url, auth)
    }
}

pub(super) fn wanted_by(
    offer: Result<SignInOffer, Error>,
) -> Result<(McpNeeds, Option<String>), Error> {
    match offer {
        Ok(offer) => {
            let needs = match offer.way {
                Way::Ready => McpNeeds::SignIn,
                Way::PastedClient => McpNeeds::Client,
            };
            Ok((needs, Some(offer.issuer)))
        }
        Err(Error::NoSignIn) => Ok((McpNeeds::Token, None)),
        Err(why @ (Error::Unreachable(_) | Error::TimedOut | Error::Busy { .. })) => Err(why),
        Err(why) => {
            tracing::info!("an MCP server's sign-in can't be used: {why}");
            Ok((McpNeeds::Token, None))
        }
    }
}

fn trouble(s: &Saved, error: &Error, now: i64) -> Option<McpState> {
    match error {
        Error::SignInNeeded => Some(match s.sign_in {
            McpSignInKind::None | McpSignInKind::Browser => McpState::SignIn { since: now },
            McpSignInKind::Token => McpState::Token { since: now },
        }),
        Error::ClientNeeded { issuer } => Some(McpState::Client {
            since: now,
            issuer: issuer.clone(),
        }),
        Error::NoSignIn => Some(McpState::Token { since: now }),
        Error::Unreachable(_) | Error::Blocked(_) => Some(McpState::Away {
            since: now,
            why: error.to_string(),
        }),
        Error::MoreScopes(_)
        | Error::SignIn(_)
        | Error::Forbidden
        | Error::Busy { .. }
        | Error::TimedOut
        | Error::TooLarge
        | Error::Server { .. }
        | Error::Cancelled
        | Error::Protocol(_)
        | Error::Store(_)
        | Error::Settings(_) => None,
    }
}

impl Hub {
    async fn auth_of(&self, s: &Saved) -> Result<Auth> {
        Ok(match s.sign_in {
            McpSignInKind::None => Auth::None,
            McpSignInKind::Token => {
                let name = keys::mcp(s.key, McpPart::Headers);
                match self.secrets.get(&name).await? {
                    Some(headers) => Auth::Headers(serde_json::from_str(&headers)?),
                    None => Auth::None,
                }
            }
            McpSignInKind::Browser => Auth::SignIn(Arc::new(Logins {
                db: self.db.clone(),
                secrets: self.secrets.clone(),
                key: s.key,
            })),
        })
    }

    pub(super) async fn known_lists(&self, s: &Saved) -> Option<Arc<McpServer>> {
        let running = self.mcp.live.lock().await.get(&s.id).cloned();
        if let Some(live) = running.filter(|live| live.key == s.key) {
            return live.lists();
        }
        let key = s.key;
        let lists = self.db.read(move |c| saved::lists(c, key)).await;
        let lists = lists.unwrap_or_else(|e| {
            tracing::warn!(
                server = s.name,
                "couldn't read what an MCP server has: {e:#}"
            );
            None
        });
        lists.map(Arc::new)
    }

    pub(super) async fn whole_url(&self, s: &Saved) -> Result<Url> {
        let mut url = Url::parse(&s.url)?;
        if servers::hides(&s.url) {
            let query = self.secrets.get(&keys::mcp(s.key, McpPart::Query)).await?;
            let query = query.ok_or_else(|| anyhow!("the keys in its address are gone"))?;
            url.set_query(Some(&query));
        }
        Ok(url)
    }

    pub(super) async fn trouble_with(&self, s: &Saved, error: &Error) -> Option<McpState> {
        let now = now_ms();
        if s.sign_in != McpSignInKind::None || !matches!(error, Error::SignInNeeded) {
            return trouble(s, error, now);
        }
        Some(match self.way_in(s).await {
            Ok((McpNeeds::Client, Some(issuer))) => McpState::Client { since: now, issuer },
            Ok((McpNeeds::SignIn, _)) => McpState::SignIn { since: now },
            Ok((McpNeeds::Token | McpNeeds::Client | McpNeeds::Nothing, _)) => {
                McpState::Token { since: now }
            }
            Err(e) => McpState::Away {
                since: now,
                why: format!("it wants a sign-in or a token, and its sign-in didn't answer: {e}"),
            },
        })
    }

    async fn way_in(&self, s: &Saved) -> Result<(McpNeeds, Option<String>)> {
        let (client, _) = self.apart(self.whole_url(s).await?.as_str())?;
        let me = self.mcp_identity(self.pasted_client(s).await?).await;
        Ok(wanted_by(client.sign_in_offer(&me).await)?)
    }

    pub(super) async fn lacks(&self, s: &Saved, scopes: &[String]) {
        let (key, now, scopes) = (s.key, now_ms(), scopes.to_vec());
        let noted = self
            .db
            .write(move |c| saved::wants_more(c, key, now, &scopes))
            .await;
        match noted {
            Ok(true) => self.publish_mcp().await,
            Ok(false) => {}
            Err(e) => tracing::warn!(
                server = s.name,
                "couldn't note what an MCP server wants: {e:#}"
            ),
        }
    }

    pub(super) async fn live(&self, s: &Saved) -> Result<Arc<Live>> {
        let mut all = self.mcp.live.lock().await;
        if let Some(live) = all.get(&s.id)
            && live.key == s.key
        {
            return Ok(live.clone());
        }
        let key = s.key;
        let lists = self.db.read(move |c| saved::lists(c, key)).await?;
        let client = Client::new(Options {
            known: s.protocol.clone(),
            ..options(self.whole_url(s).await?.as_str(), self.auth_of(s).await?)
        })?;
        let live = Arc::new(Live {
            key,
            client,
            lists: Mutex::new(lists.map(Arc::new)),
            fresh: Mutex::default(),
            listing: tokio::sync::Mutex::new(()),
            used: Mutex::new(Instant::now()),
            calls: AtomicUsize::new(0),
            watch: Mutex::default(),
            noted: Mutex::default(),
        });
        if let Some(before) = all.insert(s.id, live.clone()) {
            before.stop_watching();
        }
        Ok(live)
    }

    pub(super) async fn hang_up_mcp(&self, server: McpServerId) -> Option<Arc<Live>> {
        let live = self.mcp.live.lock().await.remove(&server)?;
        live.stop_watching();
        Some(live)
    }

    pub async fn rest_mcp(&self) {
        let quiet: Vec<Arc<Live>> = {
            let all = self.mcp.live.lock().await;
            all.values().filter(|live| live.quiet()).cloned().collect()
        };
        for live in quiet {
            live.stop_watching();
            live.client.close().await;
        }
    }

    pub async fn settle_mcp(&self) {
        let all: Vec<Arc<Live>> = self.mcp.live.lock().await.values().cloned().collect();
        futures_util::future::join_all(all.iter().map(|live| live.client.settled())).await;
    }

    pub(super) async fn current_lists(
        self: &Arc<Self>,
        s: &Saved,
    ) -> Result<(Saved, Option<Arc<McpServer>>)> {
        let live = self.live(s).await?;
        if s.needs_the_user() || !live.due() {
            return Ok((s.clone(), live.lists()));
        }
        let most = if live.lists().is_some() {
            MESSAGE_WAITS
        } else {
            FIRST_LISTS_WAIT
        };
        let (hub, id) = (self.clone(), s.clone());
        let reading = tokio::spawn(async move { hub.read_mcp(&id, Why::Due).await });
        match tokio::time::timeout(most, reading).await {
            Ok(Ok(Ok(()) | Err(_))) => {}
            Ok(Err(e)) => tracing::warn!(server = s.name, "reading an MCP server broke off: {e}"),
            Err(_) => tracing::info!(server = s.name, "an MCP server is slow; going on without"),
        }
        let id = s.id;
        let now = self.db.read(move |c| saved::one(c, id)).await?;
        Ok((now.unwrap_or_else(|| s.clone()), live.lists()))
    }

    pub(super) async fn read_mcp(self: &Arc<Self>, s: &Saved, why: Why) -> Result<(), Error> {
        let store = |e: anyhow::Error| Error::Store(format!("{e:#}"));
        let live = self.live(s).await.map_err(store)?;
        let before = live.lists();
        let _alone = live.listing.lock().await;
        if why == Why::Due && !live.due() {
            return Ok(());
        }
        let _in_use = live.in_use();
        let read = Box::pin(async {
            if why == Why::Changed {
                live.client.refresh().await?;
            }
            read_lists(&live.client).await
        });
        let read = read.await.and_then(|read| {
            let text = corra_core::json(&read.lists);
            if text.len() > LARGEST_LISTS {
                return Err(Error::TooLarge);
            }
            Ok((read, text))
        });
        let (read, text) = match read {
            Ok(read) => read,
            Err(error) => {
                live.fresh.lock().unwrap().away = Some(Instant::now());
                if let Error::MoreScopes(scopes) = &error {
                    self.lacks(s, scopes).await;
                }
                let state = self.trouble_with(s, &error).await;
                let state = state.unwrap_or_else(|| McpState::Away {
                    since: now_ms(),
                    why: error.to_string(),
                });
                self.set_mcp_state(s, state).await;
                return Err(error);
            }
        };
        let Read {
            lists,
            fresh_for,
            lacks,
        } = read;
        if let Some(scopes) = lacks {
            self.lacks(s, &scopes).await;
        }
        {
            let mut fresh = live.fresh.lock().unwrap();
            fresh.until = fresh_for.and_then(|most| Instant::now().checked_add(most));
            fresh.away = None;
        }
        let changed = before.as_deref() != Some(&lists);
        if changed {
            *live.lists.lock().unwrap() = Some(Arc::new(lists));
            let key = s.key;
            let saved = self
                .db
                .write(move |c| saved::set_lists(c, key, &text))
                .await;
            saved.map_err(store)?;
        }
        self.mcp_answered(s, &live).await;
        if changed {
            self.publish_mcp().await;
        }
        self.watch_mcp(s, &live);
        Ok(())
    }

    pub(super) async fn mcp_answered(&self, s: &Saved, live: &Live) {
        {
            let mut noted = live.noted.lock().unwrap();
            if s.state == McpState::Fine && noted.is_some_and(|at| at.elapsed() < NOTES_EVERY) {
                return;
            }
            *noted = Some(Instant::now());
        }
        live.fresh.lock().unwrap().away = None;
        let Ok(server) = live.client.server().await else {
            return;
        };
        let (key, now) = (s.key, now_ms());
        let noted = self
            .db
            .write(move |c| saved::answered(c, key, now, &server.protocol))
            .await;
        if let Err(e) = noted {
            tracing::warn!(
                server = s.name,
                "couldn't note an MCP server's answer: {e:#}"
            );
        }
        self.set_mcp_state(s, McpState::Fine).await;
    }

    pub(super) async fn set_mcp_state(&self, s: &Saved, state: McpState) {
        let (key, kept) = (s.key, state.clone());
        let set = self
            .db
            .write(move |c| saved::set_state(c, key, &kept))
            .await;
        match set {
            Ok(true) => {
                tracing::info!(server = s.name, ?state, "an MCP server's state changed");
                self.publish_mcp().await;
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(
                server = s.name,
                "couldn't keep an MCP server's state: {e:#}"
            ),
        }
    }

    fn watch_mcp(self: &Arc<Self>, s: &Saved, live: &Arc<Live>) {
        let mut watch = live.watch.lock().unwrap();
        if watch.as_ref().is_some_and(|w| !w.is_finished()) {
            return;
        }
        let (hub, s, of) = (Arc::downgrade(self), s.clone(), Arc::downgrade(live));
        let client = live.client.clone();
        let task = tokio::spawn(async move {
            let wanted = Wanted {
                tools: true,
                prompts: true,
                resources: true,
                each: vec![],
            };
            let Ok(mut watch) = client.watch(&wanted).await else {
                return;
            };
            let covers = watch.covers().clone();
            if covers == Wanted::default() {
                return;
            }
            let whole = of.upgrade().and_then(|live| live.lists()).is_some_and(|l| {
                covers.tools
                    && (covers.prompts || l.prompts.is_empty())
                    && (covers.resources
                        || (l.resources.is_empty() && l.resource_templates.is_empty()))
            });
            if let Some(live) = of.upgrade().filter(|_| whole) {
                live.fresh.lock().unwrap().heard = Some(watch.hearing());
            }
            while watch.next().await.is_ok() {
                while tokio::time::timeout(CHANGES_SETTLE, watch.next())
                    .await
                    .is_ok()
                {}
                let (Some(hub), Some(live)) = (hub.upgrade(), of.upgrade()) else {
                    return;
                };
                drop(live);
                if hub.read_mcp(&s, Why::Changed).await.is_err() {
                    return;
                }
            }
            if let (Some(hub), true) = (hub.upgrade(), of.strong_count() > 0)
                && let Err(e) = hub.read_mcp(&s, Why::Changed).await
            {
                tracing::debug!(server = s.name, "an MCP server's stream ended: {e}");
            }
        });
        *watch = Some(task.abort_handle());
    }
}
