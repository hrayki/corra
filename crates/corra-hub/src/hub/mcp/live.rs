use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use corra_mcp::{Auth, Client, Error, Limits, Offers, Options, Wanted};
use corra_proto::mcp::{McpDef, McpServer};
use corra_proto::*;
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::saved::{self, Logins, Saved};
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
    watched: bool,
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
        !fresh.watched && fresh.until.is_none_or(|until| until <= now)
    }

    fn stop_watching(&self) {
        if let Some(watch) = self.watch.lock().unwrap().take() {
            watch.abort();
        }
        self.fresh.lock().unwrap().watched = false;
    }

    fn quiet(&self) -> bool {
        self.calls.load(Ordering::SeqCst) == 0 && self.used.lock().unwrap().elapsed() > QUIET_CLOSES
    }
}

fn definitions<T: serde::Serialize>(listed: Vec<T>) -> Vec<McpDef> {
    let read = |one: T| serde_json::from_value(serde_json::to_value(one).ok()?).ok();
    listed.into_iter().filter_map(read).collect()
}

async fn read_lists(client: &Client) -> Result<(McpServer, Option<Duration>), Error> {
    let server = client.server().await?;
    let (tools, prompts, resources, templates) = tokio::try_join!(
        client.tools(),
        client.prompts(),
        client.resources(),
        client.resource_templates()
    )?;
    let fresh_for = [
        tools.fresh_for,
        prompts.fresh_for,
        resources.fresh_for,
        templates.fresh_for,
    ];
    let shortest = fresh_for.into_iter().min().flatten();
    let lists = McpServer {
        name: String::new(),
        title: server.about.and_then(|about| about.title),
        instructions: server.instructions,
        tools: definitions(tools.items),
        resources: definitions(resources.items),
        resource_templates: definitions(templates.items),
        prompts: definitions(prompts.items),
        unavailable: None,
    };
    Ok((lists, shortest))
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

pub(super) fn trouble(s: &Saved, error: &Error, now: i64) -> Option<McpState> {
    let signed_out = || match s.sign_in {
        McpSignInKind::None | McpSignInKind::Browser => McpState::SignIn { since: now },
        McpSignInKind::Token => McpState::Token { since: now },
    };
    match error {
        Error::SignInNeeded => Some(signed_out()),
        Error::MoreScopes(_) if s.sign_in == McpSignInKind::Browser => {
            Some(McpState::SignIn { since: now })
        }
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
            ..options(&s.url, self.auth_of(s).await?)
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
        let read = Box::pin(read_lists(&live.client)).await;
        let read = read.and_then(|(lists, fresh)| {
            let text = corra_core::json(&lists);
            if text.len() > LARGEST_LISTS {
                return Err(Error::TooLarge);
            }
            Ok((lists, text, fresh))
        });
        let (lists, text, fresh_for) = match read {
            Ok(read) => read,
            Err(error) => {
                live.fresh.lock().unwrap().away = Some(Instant::now());
                let now = now_ms();
                let state = trouble(s, &error, now).unwrap_or_else(|| McpState::Away {
                    since: now,
                    why: error.to_string(),
                });
                self.set_mcp_state(s, state).await;
                return Err(error);
            }
        };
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
            if let Some(live) = of.upgrade() {
                live.fresh.lock().unwrap().watched = whole;
            }
            while watch.next().await.is_ok() {
                while tokio::time::timeout(CHANGES_SETTLE, watch.next())
                    .await
                    .is_ok()
                {}
                let (Some(hub), Some(live)) = (hub.upgrade(), of.upgrade()) else {
                    return;
                };
                if let Err(e) = live.client.refresh().await {
                    tracing::debug!(
                        server = s.name,
                        "couldn't drop an MCP server's old lists: {e}"
                    );
                }
                if hub.read_mcp(&s, Why::Changed).await.is_err() {
                    live.fresh.lock().unwrap().watched = false;
                    return;
                }
            }
            if let (Some(hub), Some(live)) = (hub.upgrade(), of.upgrade()) {
                live.fresh.lock().unwrap().watched = false;
                if let Err(e) = hub.read_mcp(&s, Why::Changed).await {
                    tracing::debug!(server = s.name, "an MCP server's stream ended: {e}");
                }
            }
        });
        *watch = Some(task.abort_handle());
    }
}
