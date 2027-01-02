use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as Shelf};

use reqwest::header::{AUTHORIZATION, HeaderName, HeaderValue};
use tokio::sync::{Mutex, MutexGuard};
use url::Url;

use super::grant::{self, Refusal};
use super::{Auth, Challenge, Login, LoginStore, Machine, Tokens, discovery, now};
use crate::error::{Error, Result};
use crate::net::Net;

pub(crate) struct Credentials {
    pub(super) net: Net,
    pub(super) server: Url,
    pub(super) auth: Auth,
    typed: Vec<(HeaderName, HeaderValue)>,
    pub(super) held: Mutex<Held>,
    attempts: AtomicU64,
    challenge: Shelf<Option<Challenge>>,
    secrets: Shelf<Vec<String>>,
}

#[derive(Default)]
pub(super) struct Held {
    loaded: bool,
    unsaved: bool,
    pub(super) login: Option<Login>,
    failed: Option<Error>,
}

pub(crate) struct Keys {
    pub(crate) headers: Vec<(HeaderName, HeaderValue)>,
    pub(crate) token: Option<String>,
}

impl Credentials {
    pub(crate) fn new(net: Net, server: Url, auth: Auth) -> Result<Credentials> {
        let typed = match &auth {
            Auth::Headers(headers) => headers
                .iter()
                .map(|(name, value)| typed_header(name, value))
                .collect::<Result<_>>()?,
            Auth::None | Auth::SignIn(_) | Auth::Machine(_) => Vec::new(),
        };
        let secrets = match &auth {
            Auth::Headers(headers) => headers
                .iter()
                .flat_map(|(_, value)| value.split_whitespace().map(String::from))
                .collect(),
            Auth::Machine(machine) => machine.secrets(),
            Auth::None | Auth::SignIn(_) => Vec::new(),
        };
        let asked = server.query_pairs().map(|(_, value)| value.into_owned());
        let query = server.query().unwrap_or_default().split('&');
        let as_sent = query.map(|one| one.split_once('=').map_or(one, |(_, v)| v).to_string());
        let secrets = asked.chain(as_sent).chain(secrets).collect();
        Ok(Credentials {
            net,
            server,
            auth,
            typed,
            held: Mutex::default(),
            attempts: AtomicU64::new(0),
            challenge: Shelf::default(),
            secrets: Shelf::new(secrets),
        })
    }

    pub(crate) async fn keys(self: &Arc<Self>) -> Result<Keys> {
        let mut headers = self.typed.clone();
        let token = self.token().await?;
        if let Some(token) = &token {
            headers.push((AUTHORIZATION, hidden(&format!("Bearer {token}"))?));
        }
        Ok(Keys { headers, token })
    }

    async fn token(self: &Arc<Self>) -> Result<Option<String>> {
        match &self.auth {
            Auth::None | Auth::Headers(_) => return Ok(None),
            Auth::SignIn(_) | Auth::Machine(_) => {}
        }
        {
            let held = self.held().await?;
            let tokens = held.login.as_ref().and_then(|login| login.tokens.as_ref());
            match (tokens, &self.auth) {
                (None, Auth::Machine(_)) => {}
                (None, _) => return Ok(None),
                (Some(tokens), _) if tokens.renew_at.is_none_or(|at| now() < at) => {
                    return Ok(Some(tokens.access.clone()));
                }
                (Some(tokens), Auth::SignIn(_)) if tokens.refresh.is_none() => {
                    return Ok(Some(tokens.access.clone()));
                }
                (Some(_), _) => {}
            }
        }
        self.renew(None).await.map(Some)
    }

    pub(crate) async fn renew(self: &Arc<Self>, refused: Option<String>) -> Result<String> {
        let before = self.attempts.load(Ordering::SeqCst);
        let this = self.clone();
        tokio::spawn(async move { this.renew_once(refused, before).await })
            .await
            .map_err(|_| Error::SignIn("renewing the sign-in broke off".to_string()))?
    }

    async fn renew_once(&self, refused: Option<String>, before: u64) -> Result<String> {
        let mut held = self.held().await?;
        let tokens = held.login.as_ref().and_then(|login| login.tokens.as_ref());
        if let Some(tokens) = tokens {
            let good = match &refused {
                Some(refused) => tokens.access != *refused,
                None => tokens.renew_at.is_none_or(|at| now() < at),
            };
            if good {
                return Ok(tokens.access.clone());
            }
        }
        if self.attempts.load(Ordering::SeqCst) != before
            && let Some(error) = &held.failed
        {
            return Err(error.clone());
        }
        let renewed = match &self.auth {
            Auth::SignIn(_) => self.refresh(&mut held, refused.is_none()).await,
            Auth::Machine(machine) => self.ask_again(&mut held, machine).await,
            Auth::None | Auth::Headers(_) => Err(Error::SignInNeeded),
        };
        held.failed = renewed.as_ref().err().cloned();
        self.attempts.fetch_add(1, Ordering::SeqCst);
        renewed
    }

    async fn refresh(&self, held: &mut Held, still_taken: bool) -> Result<String> {
        let mut login = held.login.clone().ok_or(Error::SignInNeeded)?;
        let Some(Tokens {
            access,
            refresh: Some(refresh),
            scopes,
            ends_at,
            ..
        }) = login.tokens.clone()
        else {
            return Err(Error::SignInNeeded);
        };
        let form = vec![
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", refresh.clone()),
            ("resource", login.resource.clone()),
        ];
        match grant::tokens(&self.net, &login.token_url, &login.client, form).await {
            Ok(mut tokens) => {
                tokens.refresh = tokens.refresh.or(Some(refresh));
                tokens.scopes = tokens.scopes.or(scopes);
                let access = tokens.access.clone();
                login.tokens = Some(tokens);
                self.keep(held, login).await;
                Ok(access)
            }
            Err(Refusal::Grant) => {
                login.tokens = None;
                self.keep(held, login).await;
                Err(Error::SignInNeeded)
            }
            Err(Refusal::Client) => {
                login.tokens = None;
                login.client.ends_at = Some(0);
                self.keep(held, login).await;
                Err(Error::SignInNeeded)
            }
            Err(Refusal::Other(error)) => {
                let why = self.scrub(&error.to_string());
                tracing::warn!(issuer = login.issuer, why, "couldn't renew an MCP sign-in");
                if still_taken && ends_at.is_none_or(|at| now() < at) {
                    return Ok(access);
                }
                if let Error::SignIn(_) = error {
                    return Err(Error::SignInNeeded);
                }
                Err(error)
            }
        }
    }

    async fn ask_again(&self, held: &mut Held, machine: &Machine) -> Result<String> {
        let found = discovery::find(&self.net, &self.server, &self.challenge_or_ask().await?).await;
        let found = found?;
        let mut scopes = machine.scopes.clone();
        if scopes.is_empty() {
            scopes = found.scopes.clone();
        }
        let tokens = machine
            .tokens(&self.net, &found.server, &found.resource, &scopes)
            .await
            .map_err(Refusal::into_error)?;
        let access = tokens.access.clone();
        let login = Login {
            client: machine.registered(&found.server),
            issuer: found.server.issuer,
            resource: found.resource,
            scopes,
            redirect: String::new(),
            token_url: found.server.token,
            revoke_url: found.server.revoke,
            tokens: Some(tokens),
        };
        self.know(&login);
        held.login = Some(login);
        Ok(access)
    }

    pub(crate) async fn settled(&self) {
        if let Err(error) = self.held().await {
            tracing::warn!("couldn't read an MCP sign-in: {error}");
        }
    }

    pub(super) async fn held(&self) -> Result<MutexGuard<'_, Held>> {
        let mut held = self.held.lock().await;
        if let Auth::SignIn(store) = &self.auth {
            if !held.loaded {
                held.login = store.load().await.map_err(Error::Store)?;
                held.loaded = true;
                if let Some(login) = &held.login {
                    self.know(login);
                }
            }
            if held.unsaved
                && let Some(login) = held.login.clone()
            {
                held.unsaved = !saved(store.as_ref(), &login).await;
            }
        }
        Ok(held)
    }

    pub(super) async fn keep(&self, held: &mut Held, login: Login) {
        self.know(&login);
        if let Auth::SignIn(store) = &self.auth {
            held.unsaved = !saved(store.as_ref(), &login).await;
        }
        held.login = Some(login);
    }

    pub(crate) async fn refused(
        self: &Arc<Self>,
        header: Option<&str>,
        sent: Option<String>,
    ) -> Result<()> {
        self.note(Challenge::read(header.unwrap_or_default()));
        match (&self.auth, sent) {
            (Auth::SignIn(_) | Auth::Machine(_), Some(token)) => {
                self.renew(Some(token)).await.map(|_| ())
            }
            _ => Err(Error::SignInNeeded),
        }
    }

    pub(crate) async fn forbidden(&self, header: Option<&str>) -> Error {
        let challenge = Challenge::read(header.unwrap_or_default());
        if !challenge.wants_more_scopes() {
            return Error::Forbidden;
        }
        let wanted = challenge.scopes.clone();
        self.note(challenge);
        if let Ok(mut held) = self.held().await
            && let Some(mut login) = held.login.clone()
        {
            let granted = login.tokens.as_ref().and_then(|t| t.scopes.as_ref());
            if !wanted.is_empty() && granted.is_some_and(|has| covers(has, &wanted)) {
                return Error::Forbidden;
            }
            if !covers(&login.scopes, &wanted) {
                add(&mut login.scopes, &wanted);
                self.keep(&mut held, login).await;
            }
        }
        Error::MoreScopes(wanted)
    }

    fn note(&self, challenge: Challenge) {
        *shelf(&self.challenge) = Some(challenge);
    }

    pub(super) async fn challenge_or_ask(&self) -> Result<Challenge> {
        if let Some(challenge) = shelf(&self.challenge).clone() {
            return Ok(challenge);
        }
        let request = self
            .net
            .typed
            .post(self.server.clone())
            .header("accept", "application/json, text/event-stream")
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/list",
                "params": {},
            }));
        let response = self.net.knock(request).await?;
        let said: Vec<&str> = response
            .headers()
            .get_all("www-authenticate")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect();
        let challenge = Challenge::read(&said.join(", "));
        self.note(challenge.clone());
        Ok(challenge)
    }

    pub(crate) async fn sign_out(&self) -> Result<()> {
        let mut held = self.held().await?;
        let Some(mut login) = held.login.clone() else {
            return Ok(());
        };
        let tokens = login.tokens.take();
        if let (Some(tokens), Some(place)) = (tokens, &login.revoke_url) {
            let token = tokens.refresh.unwrap_or(tokens.access);
            if let Err(error) = grant::revoke(&self.net, place, &login.client, &token).await {
                let why = self.scrub(&error.to_string());
                tracing::warn!(issuer = login.issuer, why, "couldn't revoke an MCP sign-in");
            }
        }
        self.keep(&mut held, login).await;
        if held.unsaved {
            return Err(Error::Store("it stays until it can be saved".to_string()));
        }
        Ok(())
    }

    fn know(&self, login: &Login) {
        let mut secrets = shelf(&self.secrets);
        let tokens = login.tokens.iter();
        let found = tokens
            .flat_map(|t| [Some(&t.access), t.refresh.as_ref()])
            .chain([login.client.secret.as_ref()])
            .flatten();
        for secret in found {
            if !secrets.contains(secret) {
                secrets.push(secret.clone());
            }
        }
        let extra = secrets.len().saturating_sub(MOST_SECRETS);
        secrets.drain(..extra);
    }

    pub(crate) fn clean(&self, mut error: Error) -> Error {
        if let Error::Server { message, data, .. } = &mut error {
            *message = self.scrub(message);
            if let Some(data) = data {
                *data = serde_json::from_str(&self.scrub(&data.to_string())).unwrap_or_default();
            }
        }
        if let Error::Protocol(why) | Error::SignIn(why) = &mut error {
            *why = self.scrub(why);
        }
        error
    }

    pub(crate) fn scrub(&self, text: &str) -> String {
        let secrets = shelf(&self.secrets);
        secrets
            .iter()
            .filter(|secret| secret.len() >= SHORTEST_SECRET)
            .fold(text.to_string(), |text, secret| {
                text.replace(secret.as_str(), "[hidden]")
            })
    }
}

const MOST_SECRETS: usize = 64;
const SHORTEST_SECRET: usize = 8;

async fn saved(store: &dyn LoginStore, login: &Login) -> bool {
    let result = store.save(login).await;
    if let Err(why) = &result {
        tracing::error!(why, "couldn't store an MCP sign-in; trying again later");
    }
    result.is_ok()
}

fn shelf<T>(shelf: &Shelf<T>) -> std::sync::MutexGuard<'_, T> {
    shelf.lock().unwrap_or_else(|held| held.into_inner())
}

fn covers(has: &[String], wanted: &[String]) -> bool {
    wanted.iter().all(|scope| has.contains(scope))
}

pub(super) fn add(scopes: &mut Vec<String>, more: &[String]) {
    for scope in more {
        if !scopes.contains(scope) {
            scopes.push(scope.clone());
        }
    }
}

fn hidden(value: &str) -> Result<HeaderValue> {
    let mut value = HeaderValue::from_str(value)
        .map_err(|_| Error::Settings("the key has characters no header can hold".to_string()))?;
    value.set_sensitive(true);
    Ok(value)
}

const RESERVED: [&str; 6] = [
    "accept",
    "content-type",
    "host",
    "last-event-id",
    "mcp-protocol-version",
    "mcp-session-id",
];

fn typed_header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue)> {
    let parsed = name
        .trim()
        .parse::<HeaderName>()
        .ok()
        .filter(|name| !RESERVED.contains(&name.as_str()))
        .ok_or_else(|| Error::Settings(format!("{name} can't be set as a header")))?;
    Ok((parsed, hidden(value.trim())?))
}
