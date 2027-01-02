use std::collections::VecDeque;
use std::sync::{Arc, Mutex as Shelf};
use std::time::Duration;

use rmcp::model::{ServerNotification, SubscribeRequestParams, SubscriptionFilter};
use rmcp::service::{ServiceError, Subscription};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::Instant;

use crate::client::Client;
use crate::error::{Error, Result};
use crate::link::{Link, failed};

const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(300);
const STEADY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Tools,
    Prompts,
    Resources,
    Resource(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    pub tools: bool,
    pub prompts: bool,
    pub resources: bool,
    pub each: Vec<String>,
}

impl Wanted {
    fn nothing(&self) -> bool {
        *self == Wanted::default()
    }

    fn changes(&self) -> impl Iterator<Item = Change> + '_ {
        let lists = [
            (self.tools, Change::Tools),
            (self.prompts, Change::Prompts),
            (self.resources, Change::Resources),
        ];
        let each = self.each.iter().cloned().map(Change::Resource);
        let lists = lists.into_iter().filter(|(wanted, _)| *wanted);
        lists.map(|(_, change)| change).chain(each)
    }

    fn includes(&self, change: &Change) -> bool {
        match change {
            Change::Tools => self.tools,
            Change::Prompts => self.prompts,
            Change::Resources => self.resources,
            Change::Resource(uri) => self.each.iter().any(|each| {
                uri.strip_prefix(each.as_str()).is_some_and(|rest| {
                    rest.is_empty() || each.ends_with('/') || rest.starts_with('/')
                })
            }),
        }
    }
}

enum Stream {
    Listening(Box<Subscription>),
    Broadcast(broadcast::Receiver<Change>),
}

struct Open {
    link: Arc<Link>,
    stream: Stream,
    since: Instant,
}

#[derive(Clone, Default)]
pub struct Hearing(Arc<Shelf<Option<Arc<Link>>>>);

impl Hearing {
    pub fn is_open(&self) -> bool {
        self.link().as_ref().is_some_and(|link| link.hears())
    }

    fn link(&self) -> std::sync::MutexGuard<'_, Option<Arc<Link>>> {
        self.0.lock().unwrap_or_else(|held| held.into_inner())
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        *self.hearing.link() = None;
    }
}

pub struct Watch {
    client: Client,
    hearing: Hearing,
    covered: Wanted,
    open: Option<Open>,
    missed: VecDeque<Change>,
    wait: Duration,
    again_at: Instant,
}

impl Watch {
    pub(crate) async fn start(client: Client, wanted: &Wanted) -> Result<Watch> {
        let link = client.link().await?;
        let (open, covered) = open(&client, link, wanted).await?;
        let mut watch = Watch {
            client,
            hearing: Hearing::default(),
            covered,
            open: None,
            missed: VecDeque::new(),
            wait: FIRST_WAIT,
            again_at: Instant::now(),
        };
        watch.hears(open);
        Ok(watch)
    }

    fn hears(&mut self, open: Option<Open>) {
        *self.hearing.link() = open.as_ref().map(|open| open.link.clone());
        self.open = open;
    }

    pub fn hearing(&self) -> Hearing {
        self.hearing.clone()
    }

    pub fn covers(&self) -> &Wanted {
        &self.covered
    }

    pub async fn next(&mut self) -> Result<Change> {
        if self.covered.nothing() {
            return std::future::pending().await;
        }
        loop {
            if let Some(change) = self.missed.pop_front() {
                return Ok(change);
            }
            let Some(open) = &mut self.open else {
                self.open_again().await?;
                continue;
            };
            let heard = match &mut open.stream {
                Stream::Listening(subscription) => match subscription.next().await {
                    Ok(Some(said)) => Some(read(said)),
                    Err(ServiceError::SubscriptionLagged { .. }) | Ok(None) | Err(_) => None,
                },
                Stream::Broadcast(changes) => {
                    let changed = tokio::select! {
                        changed = changes.recv() => changed,
                        () = gone(&open.link) => Err(RecvError::Closed),
                    };
                    match changed {
                        Ok(change) => Some(vec![change]),
                        Err(RecvError::Lagged(_)) => Some(self.covered.changes().collect()),
                        Err(RecvError::Closed) => None,
                    }
                }
            };
            match heard {
                Some(changes) => {
                    let wanted = changes.into_iter().filter(|c| self.covered.includes(c));
                    self.missed.extend(wanted);
                }
                None => {
                    if open.since.elapsed() > STEADY {
                        self.wait = FIRST_WAIT;
                    }
                    self.again_at = Instant::now() + self.wait;
                    self.wait = (self.wait * 2).min(LONGEST_WAIT);
                    self.hears(None);
                }
            }
        }
    }

    async fn open_again(&mut self) -> Result<()> {
        tokio::time::sleep_until(self.again_at).await;
        let reopened = async {
            let link = self.client.link().await?;
            open(&self.client, link, &self.covered).await
        };
        match reopened.await {
            Ok((open, _)) => {
                self.hears(open);
                self.missed.extend(self.covered.changes());
            }
            Err(error @ (Error::SignInNeeded | Error::MoreScopes(_) | Error::Forbidden)) => {
                return Err(error);
            }
            Err(_) => {}
        }
        if self.open.is_none() {
            self.again_at = Instant::now() + self.wait;
            self.wait = (self.wait * 2).min(LONGEST_WAIT);
        }
        Ok(())
    }
}

async fn gone(link: &Link) {
    while link.alive() {
        tokio::time::sleep(FIRST_WAIT).await;
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the library may add kinds of this at any time"
)]
fn read(said: ServerNotification) -> Vec<Change> {
    match said {
        ServerNotification::ToolListChangedNotification(_) => vec![Change::Tools],
        ServerNotification::PromptListChangedNotification(_) => vec![Change::Prompts],
        ServerNotification::ResourceListChangedNotification(_) => vec![Change::Resources],
        ServerNotification::ResourceUpdatedNotification(said) => {
            vec![Change::Resource(said.params.uri)]
        }
        _ => Vec::new(),
    }
}

async fn open(client: &Client, link: Arc<Link>, wanted: &Wanted) -> Result<(Option<Open>, Wanted)> {
    let info = link.info();
    let can = &info.capabilities;
    let resources = can.resources.as_ref();
    let mut covered = Wanted {
        tools: wanted.tools && can.tools.as_ref().and_then(|t| t.list_changed) == Some(true),
        prompts: wanted.prompts && can.prompts.as_ref().and_then(|p| p.list_changed) == Some(true),
        resources: wanted.resources && resources.and_then(|r| r.list_changed) == Some(true),
        each: match resources.and_then(|r| r.subscribe) {
            Some(true) => wanted.each.clone(),
            Some(false) | None => Vec::new(),
        },
    };
    if covered.nothing() {
        return Ok((None, covered));
    }
    let limit = client.limits().list;
    let stream = if link.modern() {
        let listening = link.peer().listen(filter(&covered));
        let subscription = tokio::time::timeout(limit, listening)
            .await
            .map_err(|_| Error::TimedOut)?
            .map_err(|error| client.clean(failed(error)))?;
        covered = accepted(subscription.acknowledged());
        Stream::Listening(Box::new(subscription))
    } else {
        let changes = link.changes.subscribe();
        let subscribing = subscribe(&link, &covered.each);
        tokio::time::timeout(limit, subscribing)
            .await
            .map_err(|_| Error::TimedOut)?
            .map_err(|error| client.clean(failed(error)))?;
        Stream::Broadcast(changes)
    };
    let open = Open {
        link,
        stream,
        since: Instant::now(),
    };
    Ok((Some(open), covered))
}

#[expect(
    deprecated,
    reason = "servers older than 2026-07-28 know no other way to follow one resource"
)]
async fn subscribe(link: &Link, each: &[String]) -> Result<(), ServiceError> {
    for uri in each {
        link.peer()
            .subscribe(SubscribeRequestParams::new(uri))
            .await?;
    }
    Ok(())
}

fn filter(wanted: &Wanted) -> SubscriptionFilter {
    let mut filter = SubscriptionFilter::new();
    filter.tools_list_changed = wanted.tools.then_some(true);
    filter.prompts_list_changed = wanted.prompts.then_some(true);
    filter.resources_list_changed = wanted.resources.then_some(true);
    filter.resource_subscriptions = (!wanted.each.is_empty()).then(|| wanted.each.clone());
    filter
}

fn accepted(filter: &SubscriptionFilter) -> Wanted {
    Wanted {
        tools: filter.tools_list_changed == Some(true),
        prompts: filter.prompts_list_changed == Some(true),
        resources: filter.resources_list_changed == Some(true),
        each: filter.resource_subscriptions.clone().unwrap_or_default(),
    }
}
