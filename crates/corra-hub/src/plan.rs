use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use corra_proto::{PlanSignIn, now_ms};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::secrets::Secrets;

pub mod chatgpt;
pub mod grok;
mod service;

pub use service::Service;
use service::{Ask, Body, Started};

const FRESH_FOR_MS: i64 = 5 * 60 * 1000;
const KEEP_ALIVE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const TIMEOUT: Duration = Duration::from_secs(15);
const FAILS_FOR: Duration = Duration::from_secs(5);
const UNUSABLE: [&str; 6] = [
    "invalid_grant",
    "invalid_refresh_token",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
    "token_expired",
];
const SLOWER_BY: Duration = Duration::from_secs(5);
const EXPIRED_CODE: &str = "The code expired before it was entered. Start again.";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub plan_type: Option<String>,
    #[serde(default)]
    pub tokens: Option<Tokens>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default)]
    pub id_token: String,
    pub expires_at: i64,
    pub saved_at: i64,
    #[serde(default)]
    pub ended: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlanCredentials {
    pub access_token: String,
    pub account_id: Option<String>,
    pub plan_type: Option<String>,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Claims {
    pub subject: Option<String>,
    pub email: Option<String>,
    pub account_id: Option<String>,
    pub plan_type: Option<String>,
}

struct Attempt {
    user_code: String,
    url: String,
    expires_at: i64,
}

type Publish = Box<dyn Fn(PlanSignIn) + Send + Sync>;
type LoginHook = Arc<dyn Fn() + Send + Sync>;

struct Failure {
    at: tokio::time::Instant,
    refresh_token: String,
    why: String,
}

pub struct PlanAuth {
    service: Service,
    issuer: Mutex<String>,
    backend: Mutex<String>,
    flow: Mutex<(u64, Option<Attempt>)>,
    error: Mutex<Option<String>>,
    writing: tokio::sync::Mutex<()>,
    last_refresh: Mutex<Option<tokio::time::Instant>>,
    last_failure: Mutex<Option<Failure>>,
    publish: Publish,
    on_login: Mutex<Option<LoginHook>>,
}

#[derive(Clone)]
pub struct Plan {
    auth: Arc<PlanAuth>,
    key: String,
    secrets: Secrets,
    http: reqwest::Client,
}

impl PlanAuth {
    pub fn new(service: Service, publish: impl Fn(PlanSignIn) + Send + Sync + 'static) -> Self {
        let from = |(var, default): (&str, &str)| {
            std::env::var(var)
                .ok()
                .map(|v| v.trim().trim_end_matches('/').to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| default.into())
        };
        let [issuer, backend] = service.addresses().map(from);
        PlanAuth {
            service,
            issuer: Mutex::new(issuer),
            backend: Mutex::new(backend),
            flow: Mutex::new((0, None)),
            error: Mutex::new(None),
            writing: tokio::sync::Mutex::new(()),
            last_refresh: Mutex::new(None),
            last_failure: Mutex::new(None),
            publish: Box::new(publish),
            on_login: Mutex::new(None),
        }
    }

    pub fn set_on_login(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self.on_login.lock().unwrap() = Some(Arc::new(hook));
    }

    pub fn point_at(&self, issuer: &str, backend: &str) {
        *self.issuer.lock().unwrap() = issuer.trim_end_matches('/').into();
        *self.backend.lock().unwrap() = backend.trim_end_matches('/').into();
    }

    pub fn like(&self, publish: impl Fn(PlanSignIn) + Send + Sync + 'static) -> Self {
        let auth = PlanAuth::new(self.service, publish);
        auth.point_at(&self.issuer(), &self.backend());
        auth
    }

    fn failed_just_now(&self, t: &Tokens) -> Option<anyhow::Error> {
        let failure = self.last_failure.lock().unwrap();
        failure
            .as_ref()
            .filter(|f| f.refresh_token == t.refresh_token && f.at.elapsed() < FAILS_FOR)
            .map(|f| anyhow!(f.why.clone()))
    }

    fn fails(&self, t: &Tokens, error: anyhow::Error) -> anyhow::Error {
        *self.last_failure.lock().unwrap() = Some(Failure {
            at: tokio::time::Instant::now(),
            refresh_token: t.refresh_token.clone(),
            why: format!("{error:#}"),
        });
        error
    }

    fn issuer(&self) -> String {
        self.issuer.lock().unwrap().clone()
    }

    pub fn backend(&self) -> String {
        self.backend.lock().unwrap().clone()
    }

    fn generation(&self) -> u64 {
        self.flow.lock().unwrap().0
    }

    fn bump_generation(&self) -> u64 {
        let mut flow = self.flow.lock().unwrap();
        flow.0 += 1;
        flow.1 = None;
        flow.0
    }

    fn set_error(&self, error: Option<String>) {
        *self.error.lock().unwrap() = error;
    }
}

impl Plan {
    pub fn new(auth: Arc<PlanAuth>, key: String, secrets: Secrets, http: reqwest::Client) -> Self {
        Plan {
            auth,
            key,
            secrets,
            http,
        }
    }

    pub fn backend(&self) -> String {
        self.auth.backend()
    }

    fn service(&self) -> Service {
        self.auth.service
    }

    fn signed_out(&self) -> anyhow::Error {
        let (agent, name) = (self.service().agent().name(), self.service().name());
        anyhow!("{agent} isn't signed in; continue with {name} in Settings › Accounts")
    }

    fn expired(&self) -> anyhow::Error {
        let (agent, name) = (self.service().agent().name(), self.service().name());
        anyhow!("{agent}'s {name} sign-in ended; sign in again in Settings › Accounts")
    }

    pub async fn stored(&self) -> Option<Record> {
        self.secrets
            .get(&self.key)
            .await
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
    }

    async fn save(&self, r: &Record) -> Result<()> {
        self.secrets
            .set(&self.key, &serde_json::to_string(r)?)
            .await
    }

    pub async fn account_part(&self) -> Option<String> {
        let record = self.stored().await?;
        let tokens = record.tokens?;
        if tokens.ended {
            return None;
        }
        record
            .account_id
            .filter(|s| !s.is_empty())
            .or_else(|| record.subject.filter(|s| !s.is_empty()))
            .or_else(|| record.email.filter(|e| !e.is_empty()))
    }

    pub async fn usable(&self) -> bool {
        self.stored()
            .await
            .is_some_and(|r| self.has_account(&r) && r.tokens.is_some_and(|t| !t.ended))
    }

    fn has_account(&self, r: &Record) -> bool {
        !self.service().names_an_account() || r.account_id.as_ref().is_some_and(|a| !a.is_empty())
    }

    pub async fn status(&self) -> PlanSignIn {
        let now = now_ms();
        let error = self.auth.error.lock().unwrap().clone();
        let waiting = self
            .auth
            .flow
            .lock()
            .unwrap()
            .1
            .as_ref()
            .filter(|a| a.expires_at > now)
            .map(|a| (a.url.clone(), a.user_code.clone(), a.expires_at));
        if let Some((url, code, expires_at)) = waiting {
            return PlanSignIn::Waiting {
                url,
                code,
                expires_at,
                error,
            };
        }
        let record = self.stored().await;
        let email = record
            .as_ref()
            .and_then(|r| r.email.clone())
            .unwrap_or_default();
        match record.as_ref().and_then(|r| r.tokens.as_ref()) {
            Some(t) if t.ended => PlanSignIn::Ended { email, error },
            Some(_) if record.as_ref().is_some_and(|r| self.has_account(r)) => {
                PlanSignIn::SignedIn {
                    email,
                    plan: record.and_then(|r| r.plan_type),
                }
            }
            Some(_) => {
                let name = self.service().name();
                PlanSignIn::Ended {
                    email,
                    error: error.or_else(|| {
                        Some(format!(
                            "{name} sign-in is missing its account; continue with {name} again"
                        ))
                    }),
                }
            }
            None => PlanSignIn::SignedOut { error },
        }
    }

    async fn publish(&self) {
        let status = self.status().await;
        let ended = matches!(status, PlanSignIn::Ended { .. });
        (self.auth.publish)(status);
        if ended {
            self.login_changed();
        }
    }

    fn login_changed(&self) {
        let hook = self.auth.on_login.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    pub async fn start(&self) -> Result<PlanSignIn> {
        let generation = self.auth.bump_generation();
        let issuer = self.auth.issuer();
        let (status, answer) = self.ask(self.service().start(&issuer)).await?;
        let started = self.service().started(&issuer, &answer);
        let Some(started) = started.filter(|_| status.is_success()) else {
            let why = format!(
                "{} didn't start the sign-in: {}",
                self.service().name(),
                reason(&answer, status)
            );
            if self.auth.generation() == generation {
                self.auth.set_error(Some(why.clone()));
                self.publish().await;
            }
            bail!(why);
        };
        let expires_at = expiry_of(&answer, now_ms());
        let attempt = Attempt {
            user_code: started.user_code.clone(),
            url: started.url.clone(),
            expires_at,
        };
        let stale = {
            let mut flow = self.auth.flow.lock().unwrap();
            if flow.0 != generation {
                true
            } else {
                flow.1 = Some(attempt);
                false
            }
        };
        if stale {
            return Ok(self.status().await);
        }
        self.auth.set_error(None);
        self.publish().await;
        let me = self.clone();
        tokio::spawn(async move {
            me.poll(generation, started, expires_at).await;
        });
        Ok(self.status().await)
    }

    pub async fn cancel(&self) {
        self.auth.bump_generation();
        drop(self.auth.writing.lock().await);
        self.auth.set_error(None);
        self.publish().await;
    }

    fn poll_failed(&self, generation: u64, error: String) {
        let mut flow = self.auth.flow.lock().unwrap();
        if flow.0 != generation {
            return;
        }
        flow.1 = None;
        drop(flow);
        self.auth.set_error(Some(error));
    }

    async fn poll(&self, generation: u64, mut started: Started, expires_at: i64) {
        let issuer = self.auth.issuer();
        let mut pending_exchange: Option<(String, String)> = None;
        loop {
            tokio::time::sleep(started.interval).await;
            if self.auth.generation() != generation {
                return;
            }
            if now_ms() >= expires_at {
                return self.fail_poll(generation, EXPIRED_CODE.into()).await;
            }
            match self
                .poll_once(&issuer, &started, &mut pending_exchange)
                .await
            {
                PollStep::Failed(error) => return self.fail_poll(generation, error).await,
                PollStep::Tokens(answer) => return self.granted(generation, &answer).await,
                PollStep::Slower => started.interval += SLOWER_BY,
                PollStep::Pending | PollStep::Retry | PollStep::Exchange { .. } => {}
            }
        }
    }

    async fn fail_poll(&self, generation: u64, error: String) {
        self.poll_failed(generation, error);
        self.publish().await;
    }

    async fn granted(&self, generation: u64, answer: &Value) {
        match grant(answer, now_ms()) {
            Some(tokens) => self.finish_poll(generation, record_of(tokens)).await,
            None => {
                let why = format!("{}'s answer had no tokens.", self.service().name());
                self.fail_poll(generation, why).await;
            }
        }
    }

    async fn finish_poll(&self, generation: u64, record: Record) {
        if self.auth.generation() != generation {
            return;
        }
        let writing = self.auth.writing.lock().await;
        if self.auth.generation() != generation {
            return;
        }
        let before = self.stored().await.unwrap_or_default();
        if let Err(e) = self.save(&record).await {
            drop(writing);
            return self
                .fail_poll(generation, format!("Couldn't save the sign-in: {e:#}"))
                .await;
        }
        let cancelled = {
            let mut flow = self.auth.flow.lock().unwrap();
            let cancelled = flow.0 != generation;
            if !cancelled {
                flow.1 = None;
            }
            cancelled
        };
        if cancelled {
            if let Err(e) = self.save(&before).await {
                tracing::warn!("couldn't undo a cancelled sign-in: {e:#}");
            }
            return;
        }
        drop(writing);
        self.auth.set_error(None);
        self.publish().await;
        self.login_changed();
    }

    async fn poll_once(
        &self,
        issuer: &str,
        started: &Started,
        pending_exchange: &mut Option<(String, String)>,
    ) -> PollStep {
        if pending_exchange.is_none() {
            let asked = self
                .service()
                .poll(issuer, &started.device, &started.user_code);
            let step = match self.ask(asked).await {
                Ok((status, answer)) => self.service().polled(status, &answer),
                Err(e) => {
                    tracing::debug!("couldn't reach the sign-in's page: {e:#}");
                    PollStep::Pending
                }
            };
            let PollStep::Exchange { code, verifier } = step else {
                return step;
            };
            *pending_exchange = Some((code, verifier));
        }
        let Some((code, verifier)) = pending_exchange.clone() else {
            return PollStep::Pending;
        };
        let step = self
            .exchange(chatgpt::exchange(issuer, &code, &verifier))
            .await;
        if !matches!(step, PollStep::Retry) {
            *pending_exchange = None;
        }
        step
    }

    async fn exchange(&self, ask: Ask) -> PollStep {
        let (status, answer) = match self.ask(ask).await {
            Ok(pair) => pair,
            Err(e) => {
                tracing::debug!("couldn't reach the sign-in's page to finish it: {e:#}");
                return PollStep::Retry;
            }
        };
        if status.is_server_error() {
            return PollStep::Retry;
        }
        if !status.is_success() {
            return PollStep::Failed(format!(
                "{} didn't finish the sign-in: {}",
                self.service().name(),
                reason(&answer, status)
            ));
        }
        PollStep::Tokens(answer)
    }

    pub async fn credentials(&self, force_refresh: bool) -> Result<PlanCredentials> {
        self.credentials_stale(force_refresh, None).await
    }

    pub async fn credentials_stale(
        &self,
        force_refresh: bool,
        stale_token: Option<&str>,
    ) -> Result<PlanCredentials> {
        let one = self.auth.writing.lock().await;
        let mut record = self.stored().await.ok_or_else(|| self.signed_out())?;
        let t = record.tokens.clone().ok_or_else(|| self.signed_out())?;
        if t.ended {
            return Err(self.expired());
        }
        if let Some(stale) = stale_token.filter(|s| !s.is_empty())
            && stale != t.access_token
        {
            drop(one);
            return Ok(credentials_of(&record, &t));
        }
        let stale_forces = stale_token.is_some_and(|s| s == t.access_token);
        let now = now_ms();
        if !force_refresh && !stale_forces && t.expires_at - now > FRESH_FOR_MS {
            drop(one);
            return Ok(credentials_of(&record, &t));
        }
        if (force_refresh || stale_forces)
            && self
                .auth
                .last_refresh
                .lock()
                .unwrap()
                .is_some_and(|at| at.elapsed() < Duration::from_secs(10))
        {
            drop(one);
            return Ok(credentials_of(&record, &t));
        }
        if let Some(error) = self.auth.failed_just_now(&t) {
            drop(one);
            return stale_or_err(&record, &t, now, error);
        }
        let refreshed = self.refresh(&mut record, &t, now).await;
        drop(one);
        refreshed
    }

    async fn refresh(&self, record: &mut Record, t: &Tokens, now: i64) -> Result<PlanCredentials> {
        let issuer = self.auth.issuer();
        let answer = self
            .ask(self.service().refresh(&issuer, &t.refresh_token))
            .await;
        match answer {
            Ok((status, answer)) if status.is_success() => {
                self.refreshed(record, t, now, &answer).await
            }
            Ok(pair) => self.refresh_refused(record, t, now, pair).await,
            Err(e) => {
                let error = e.context(format!(
                    "couldn't reach {} to refresh its sign-in",
                    self.service().name()
                ));
                stale_or_err(record, t, now, self.auth.fails(t, error))
            }
        }
    }

    async fn refreshed(
        &self,
        record: &mut Record,
        t: &Tokens,
        now: i64,
        answer: &Value,
    ) -> Result<PlanCredentials> {
        match renewed(answer, t, now) {
            Some(next) => {
                apply_claims(record, &claims_for(&next));
                record.tokens = Some(next.clone());
                self.save(record).await?;
                *self.auth.last_refresh.lock().unwrap() = Some(tokio::time::Instant::now());
                Ok(credentials_of(record, &next))
            }
            None => stale_or_err(
                record,
                t,
                now,
                anyhow!("{}'s refresh had no access token", self.service().name()),
            ),
        }
    }

    async fn refresh_refused(
        &self,
        record: &mut Record,
        t: &Tokens,
        now: i64,
        (status, answer): (StatusCode, Value),
    ) -> Result<PlanCredentials> {
        let code = error_code(&answer).unwrap_or_default();
        if UNUSABLE.contains(&code.as_str()) {
            tracing::warn!(
                "{} ended its sign-in on refresh: {status} {code}",
                self.service().name()
            );
            record.tokens = Some(Tokens {
                ended: true,
                ..t.clone()
            });
            self.save(record).await?;
            self.publish().await;
            return Err(self.expired());
        }
        let error = anyhow!(
            "{} didn't refresh its sign-in: {}",
            self.service().name(),
            reason(&answer, status)
        );
        stale_or_err(record, t, now, self.auth.fails(t, error))
    }

    pub async fn keep_fresh(&self) {
        let Some(record) = self.stored().await else {
            return;
        };
        let Some(t) = record.tokens else { return };
        let now = now_ms();
        if t.ended {
            return;
        }
        let keep_alive = now - t.saved_at > KEEP_ALIVE_MS;
        let due = t.expires_at - now < FRESH_FOR_MS || keep_alive;
        if !due {
            return;
        }
        if let Err(e) = self
            .credentials(keep_alive && t.expires_at - now >= FRESH_FOR_MS)
            .await
        {
            tracing::debug!(
                "couldn't refresh the {} sign-in: {e:#}",
                self.service().name()
            );
        }
    }

    pub async fn sign_out(&self) -> Result<PlanSignIn> {
        self.auth.bump_generation();
        {
            let _one = self.auth.writing.lock().await;
            let mut record = self.stored().await.unwrap_or_default();
            record.tokens = None;
            record.account_id = None;
            record.plan_type = None;
            *self.auth.last_refresh.lock().unwrap() = None;
            self.save(&record).await?;
        }
        self.auth.set_error(None);
        self.publish().await;
        Ok(self.status().await)
    }

    async fn ask(&self, ask: Ask) -> Result<(StatusCode, Value)> {
        let asked = self
            .http
            .post(&ask.url)
            .timeout(TIMEOUT)
            .header("accept", "application/json");
        let asked = match ask.body {
            Body::Json(body) => asked.json(&body),
            Body::Form(fields) => asked
                .header("content-type", "application/x-www-form-urlencoded")
                .body(
                    url::form_urlencoded::Serializer::new(String::new())
                        .extend_pairs(fields)
                        .finish(),
                ),
        };
        let resp = asked.send().await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let value = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or_else(|_| {
                serde_json::json!({ "error_description": text.chars().take(200).collect::<String>() })
            })
        };
        Ok((status, value))
    }
}

pub(crate) enum PollStep {
    Pending,
    Slower,
    Retry,
    Failed(String),
    Exchange { code: String, verifier: String },
    Tokens(Value),
}

fn claims_for(t: &Tokens) -> Option<Claims> {
    match (claims_of(&t.id_token), claims_of(&t.access_token)) {
        (Some(id), Some(access)) => Some(Claims {
            subject: id.subject.or(access.subject),
            email: id.email.or(access.email),
            account_id: id.account_id.or(access.account_id),
            plan_type: id.plan_type.or(access.plan_type),
        }),
        (id, access) => id.or(access),
    }
}

fn record_of(granted: Tokens) -> Record {
    let claims = claims_for(&granted);
    Record {
        email: claims.as_ref().and_then(|c| c.email.clone()),
        subject: claims.as_ref().and_then(|c| c.subject.clone()),
        account_id: claims.as_ref().and_then(|c| c.account_id.clone()),
        plan_type: claims.as_ref().and_then(|c| c.plan_type.clone()),
        tokens: Some(granted),
    }
}

fn stale_or_err(
    record: &Record,
    t: &Tokens,
    now: i64,
    error: anyhow::Error,
) -> Result<PlanCredentials> {
    if t.expires_at > now {
        tracing::debug!("{error:#}");
        Ok(credentials_of(record, t))
    } else {
        Err(error)
    }
}

fn credentials_of(record: &Record, t: &Tokens) -> PlanCredentials {
    PlanCredentials {
        access_token: t.access_token.clone(),
        account_id: record.account_id.clone(),
        plan_type: record.plan_type.clone(),
        expires_at: t.expires_at,
    }
}

fn apply_claims(record: &mut Record, claims: &Option<Claims>) {
    let Some(c) = claims else { return };
    if c.email.is_some() {
        record.email = c.email.clone();
    }
    if c.subject.is_some() {
        record.subject = c.subject.clone();
    }
    if c.account_id.is_some() {
        record.account_id = c.account_id.clone();
    }
    if c.plan_type.is_some() {
        record.plan_type = c.plan_type.clone();
    }
}

pub fn grant(v: &Value, now: i64) -> Option<Tokens> {
    let text = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(String::from);
    Some(Tokens {
        access_token: text("access_token")?,
        refresh_token: text("refresh_token")?,
        id_token: text("id_token").unwrap_or_default(),
        expires_at: now + int_of(&v["expires_in"]).unwrap_or(3600) * 1000,
        saved_at: now,
        ended: false,
    })
}

fn renewed(v: &Value, old: &Tokens, now: i64) -> Option<Tokens> {
    let access = v["access_token"].as_str().filter(|s| !s.is_empty())?;
    Some(Tokens {
        access_token: access.into(),
        refresh_token: v["refresh_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(&old.refresh_token)
            .into(),
        id_token: v["id_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(&old.id_token)
            .into(),
        expires_at: now + int_of(&v["expires_in"]).unwrap_or(3600) * 1000,
        saved_at: now,
        ended: false,
    })
}

pub fn claims_of(token: &str) -> Option<Claims> {
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('=').as_bytes())
        .ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    let text = |v: &Value, k: &str| {
        v[k].as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let auth = claims["https://api.openai.com/auth"].clone();
    Some(Claims {
        subject: text(&claims, "sub"),
        email: text(&claims, "email"),
        account_id: text(&auth, "chatgpt_account_id")
            .or_else(|| text(&claims, "chatgpt_account_id")),
        plan_type: text(&auth, "chatgpt_plan_type").or_else(|| text(&claims, "chatgpt_plan_type")),
    })
}

fn int_of(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().map(|n| n as i64))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        .or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64))
}

pub fn interval_of(v: &Value) -> Duration {
    match int_of(v) {
        Some(0) | None => {
            if v.is_null() {
                Duration::from_secs(5)
            } else {
                Duration::from_millis(50)
            }
        }
        Some(secs) if secs < 0 => Duration::from_secs(5),
        Some(secs) => Duration::from_secs(secs as u64),
    }
}

pub fn expiry_of(v: &Value, now: i64) -> i64 {
    if let Some(n) = int_of(&v["expires_at"]).filter(|n| *n > 0) {
        return if n > 1_000_000_000_000 { n } else { n * 1000 };
    }
    if let Some(s) = v["expires_at"].as_str()
        && let Some(ms) = crate::timestamps::parse_rfc3339_ms(s)
    {
        return ms;
    }
    if let Some(secs) = int_of(&v["expires_in"]).filter(|n| *n > 0) {
        return now + secs * 1000;
    }
    now + 15 * 60 * 1000
}

fn error_code(v: &Value) -> Option<String> {
    let text = |x: &Value| {
        x.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
    };
    text(&v["error"])
        .or_else(|| text(&v["error"]["code"]))
        .or_else(|| text(&v["error"]["message"]))
        .or_else(|| text(&v["code"]))
}

fn reason(v: &Value, status: StatusCode) -> String {
    [
        &v["error_description"],
        &v["error"]["message"],
        &v["message"],
    ]
    .into_iter()
    .find_map(|x| x.as_str().filter(|s| !s.trim().is_empty()))
    .map(|s| s.chars().take(200).collect())
    .or_else(|| error_code(v))
    .unwrap_or_else(|| status.as_str().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn token_with(payload: Value) -> String {
        let body = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap());
        format!("head.{body}.sig")
    }

    #[test]
    fn interval_accepts_string_and_integer_and_expiry_accepts_seconds_and_timestamps() {
        assert_eq!(interval_of(&json!("5")), Duration::from_secs(5));
        assert_eq!(interval_of(&json!(5)), Duration::from_secs(5));
        assert_eq!(interval_of(&json!(0)), Duration::from_millis(50));
        assert_eq!(interval_of(&Value::Null), Duration::from_secs(5));
        assert_eq!(
            expiry_of(&json!({ "expires_at": 1_800_000_000 }), 0),
            1_800_000_000_000
        );
        assert_eq!(
            expiry_of(&json!({ "expires_at": "2030-01-01T00:00:00Z" }), 0),
            1_893_456_000_000
        );
        assert_eq!(expiry_of(&json!({ "expires_in": 900 }), 1_000), 901_000);
    }

    #[test]
    fn claims_merge_field_by_field_from_id_then_access_token() {
        let t = Tokens {
            access_token: token_with(json!({
                "sub": "access-sub",
                "email": "access@example.com",
                "https://api.openai.com/auth": {
                    "chatgpt_account_id": "acct-access",
                    "chatgpt_plan_type": "pro",
                },
            })),
            refresh_token: "r".into(),
            id_token: token_with(json!({ "sub": "id-sub" })),
            expires_at: 0,
            saved_at: 0,
            ended: false,
        };
        let claims = claims_for(&t).unwrap();
        assert_eq!(claims.subject.as_deref(), Some("id-sub"));
        assert_eq!(claims.email.as_deref(), Some("access@example.com"));
        assert_eq!(claims.account_id.as_deref(), Some("acct-access"));
        assert_eq!(claims.plan_type.as_deref(), Some("pro"));
        let record = record_of(t);
        assert_eq!(record.account_id.as_deref(), Some("acct-access"));
        assert_eq!(record.subject.as_deref(), Some("id-sub"));
    }
}
