use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use corra_proto::{ChatgptSignIn, now_ms};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::secrets::Secrets;

pub const ISSUER: &str = "https://auth.openai.com";
pub const BACKEND: &str = "https://chatgpt.com/backend-api";
pub const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const FRESH_FOR_MS: i64 = 5 * 60 * 1000;
const KEEP_ALIVE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const TIMEOUT: Duration = Duration::from_secs(15);
const UNUSABLE: [&str; 6] = [
    "invalid_grant",
    "invalid_refresh_token",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
    "token_expired",
];
pub const SIGNED_OUT: &str =
    "Codex isn't signed in with ChatGPT; continue with ChatGPT in Settings › Accounts";
pub const EXPIRED: &str =
    "Codex's ChatGPT sign-in ended; continue with ChatGPT again in Settings › Accounts";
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
pub struct ChatgptCredentials {
    pub access_token: String,
    pub account_id: Option<String>,
    pub plan_type: Option<String>,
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

type Publish = Box<dyn Fn(ChatgptSignIn) + Send + Sync>;
type LoginHook = Arc<dyn Fn() + Send + Sync>;

pub struct ChatgptAuth {
    issuer: Mutex<String>,
    backend: Mutex<String>,
    flow: Mutex<(u64, Option<Attempt>)>,
    error: Mutex<Option<String>>,
    writing: tokio::sync::Mutex<()>,
    last_refresh: Mutex<Option<tokio::time::Instant>>,
    publish: Publish,
    on_login: Mutex<Option<LoginHook>>,
}

#[derive(Clone)]
pub struct Chatgpt {
    auth: Arc<ChatgptAuth>,
    key: String,
    secrets: Secrets,
    http: reqwest::Client,
}

impl ChatgptAuth {
    pub fn new(publish: impl Fn(ChatgptSignIn) + Send + Sync + 'static) -> Self {
        let from = |var: &str, default: &str| {
            std::env::var(var)
                .ok()
                .map(|v| v.trim().trim_end_matches('/').to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| default.into())
        };
        ChatgptAuth {
            issuer: Mutex::new(from("CORRA_CHATGPT_ISSUER", ISSUER)),
            backend: Mutex::new(from("CORRA_CHATGPT_BACKEND", BACKEND)),
            flow: Mutex::new((0, None)),
            error: Mutex::new(None),
            writing: tokio::sync::Mutex::new(()),
            last_refresh: Mutex::new(None),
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

    pub fn like(&self, publish: impl Fn(ChatgptSignIn) + Send + Sync + 'static) -> Self {
        let auth = ChatgptAuth::new(publish);
        auth.point_at(&self.issuer(), &self.backend());
        auth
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

impl Chatgpt {
    pub fn new(
        auth: Arc<ChatgptAuth>,
        key: String,
        secrets: Secrets,
        http: reqwest::Client,
    ) -> Self {
        Chatgpt {
            auth,
            key,
            secrets,
            http,
        }
    }

    pub fn backend(&self) -> String {
        self.auth.backend()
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
        self.stored().await.is_some_and(|r| {
            r.account_id.as_ref().is_some_and(|a| !a.is_empty())
                && r.tokens.is_some_and(|t| !t.ended)
        })
    }

    pub async fn status(&self) -> ChatgptSignIn {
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
            return ChatgptSignIn::Waiting {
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
            Some(t) if t.ended => ChatgptSignIn::Ended { email, error },
            Some(_) => match record.as_ref().and_then(|r| r.account_id.clone()) {
                Some(account) if !account.is_empty() => ChatgptSignIn::SignedIn {
                    email,
                    plan: record.as_ref().and_then(|r| r.plan_type.clone()),
                },
                _ => ChatgptSignIn::Ended {
                    email,
                    error: error.or_else(|| {
                        Some(
                            "ChatGPT sign-in is missing its account; continue with ChatGPT again"
                                .into(),
                        )
                    }),
                },
            },
            None => ChatgptSignIn::SignedOut { error },
        }
    }

    async fn publish(&self) {
        let status = self.status().await;
        let ended = matches!(status, ChatgptSignIn::Ended { .. });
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

    pub async fn start(&self) -> Result<ChatgptSignIn> {
        let generation = self.auth.bump_generation();
        let issuer = self.auth.issuer();
        let (status, answer) = self
            .post_json(
                &format!("{issuer}/api/accounts/deviceauth/usercode"),
                serde_json::json!({ "client_id": CLIENT_ID }),
            )
            .await?;
        let text = |k: &str| {
            answer[k]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        let (Some(device_auth_id), Some(user_code)) = (text("device_auth_id"), text("user_code"))
        else {
            let why = format!(
                "ChatGPT didn't start the sign-in: {}",
                reason(&answer, status)
            );
            if self.auth.generation() == generation {
                self.auth.set_error(Some(why.clone()));
                self.publish().await;
            }
            bail!(why);
        };
        let interval = interval_of(&answer["interval"]);
        let expires_at = expiry_of(&answer, now_ms());
        let attempt = Attempt {
            user_code: user_code.clone(),
            url: format!("{issuer}/codex/device"),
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
            me.poll(generation, device_auth_id, user_code, interval, expires_at)
                .await;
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

    async fn poll(
        &self,
        generation: u64,
        device_auth_id: String,
        user_code: String,
        interval: Duration,
        expires_at: i64,
    ) {
        let issuer = self.auth.issuer();
        let mut pending_exchange: Option<(String, String)> = None;
        loop {
            tokio::time::sleep(interval).await;
            if self.auth.generation() != generation {
                return;
            }
            if now_ms() >= expires_at {
                return self.fail_poll(generation, EXPIRED_CODE.into()).await;
            }
            match self
                .poll_once(&issuer, &device_auth_id, &user_code, &mut pending_exchange)
                .await
            {
                PollStep::Pending => continue,
                PollStep::Failed(error) => return self.fail_poll(generation, error).await,
                PollStep::Retry => continue,
                PollStep::Granted(record) => return self.finish_poll(generation, record).await,
            }
        }
    }

    async fn fail_poll(&self, generation: u64, error: String) {
        self.poll_failed(generation, error);
        self.publish().await;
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
                tracing::warn!("couldn't undo a cancelled ChatGPT sign-in: {e:#}");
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
        device_auth_id: &str,
        user_code: &str,
        pending_exchange: &mut Option<(String, String)>,
    ) -> PollStep {
        if let Some((code, verifier)) = pending_exchange.clone() {
            let step = self.exchange(issuer, &code, &verifier).await;
            if !matches!(step, PollStep::Retry) {
                *pending_exchange = None;
            }
            return step;
        }
        let answer = self
            .post_json(
                &format!("{issuer}/api/accounts/deviceauth/token"),
                serde_json::json!({
                    "device_auth_id": device_auth_id,
                    "user_code": user_code,
                }),
            )
            .await;
        let (status, answer) = match answer {
            Ok(pair) => pair,
            Err(e) => {
                tracing::debug!("couldn't reach ChatGPT while signing in: {e:#}");
                return PollStep::Pending;
            }
        };
        if status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND {
            return PollStep::Pending;
        }
        if !status.is_success() {
            return pending_or_failed(&answer, status);
        }
        let text = |k: &str| {
            answer[k]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        let (Some(code), Some(verifier)) = (text("authorization_code"), text("code_verifier"))
        else {
            return PollStep::Failed("ChatGPT sent an answer Corra couldn't read.".into());
        };
        let step = self.exchange(issuer, &code, &verifier).await;
        if matches!(step, PollStep::Retry) {
            *pending_exchange = Some((code, verifier));
        }
        step
    }

    async fn exchange(&self, issuer: &str, code: &str, verifier: &str) -> PollStep {
        let redirect_uri = format!("{issuer}/deviceauth/callback");
        let exchanged = self
            .post_form(
                &format!("{issuer}/oauth/token"),
                &[
                    ("grant_type", "authorization_code"),
                    ("code", code),
                    ("redirect_uri", &redirect_uri),
                    ("client_id", CLIENT_ID),
                    ("code_verifier", verifier),
                ],
            )
            .await;
        let (status, answer) = match exchanged {
            Ok(pair) => pair,
            Err(e) => {
                tracing::debug!("couldn't reach ChatGPT to finish signing in: {e:#}");
                return PollStep::Retry;
            }
        };
        if status.is_server_error() {
            return PollStep::Retry;
        }
        if !status.is_success() {
            return PollStep::Failed(format!(
                "ChatGPT didn't finish the sign-in: {}",
                reason(&answer, status)
            ));
        }
        match grant(&answer, now_ms()) {
            Some(granted) => PollStep::Granted(record_of(granted)),
            None => PollStep::Failed("ChatGPT's answer had no tokens.".into()),
        }
    }

    pub async fn credentials(&self, force_refresh: bool) -> Result<ChatgptCredentials> {
        self.credentials_stale(force_refresh, None).await
    }

    pub async fn credentials_stale(
        &self,
        force_refresh: bool,
        stale_token: Option<&str>,
    ) -> Result<ChatgptCredentials> {
        let one = self.auth.writing.lock().await;
        let mut record = self.stored().await.ok_or_else(|| anyhow!(SIGNED_OUT))?;
        let t = record.tokens.clone().ok_or_else(|| anyhow!(SIGNED_OUT))?;
        if t.ended {
            bail!(EXPIRED);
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
        let refreshed = self.refresh(&mut record, &t, now).await;
        drop(one);
        refreshed
    }

    async fn refresh(
        &self,
        record: &mut Record,
        t: &Tokens,
        now: i64,
    ) -> Result<ChatgptCredentials> {
        let issuer = self.auth.issuer();
        let answer = self
            .post_form(
                &format!("{issuer}/oauth/token"),
                &[
                    ("grant_type", "refresh_token"),
                    ("client_id", CLIENT_ID),
                    ("refresh_token", &t.refresh_token),
                    ("scope", "openid profile email"),
                ],
            )
            .await;
        match answer {
            Ok((status, answer)) if status.is_success() => {
                self.refreshed(record, t, now, &answer).await
            }
            Ok(pair) => self.refresh_refused(record, t, now, pair).await,
            Err(e) => stale_or_err(
                record,
                t,
                now,
                e.context("couldn't reach ChatGPT to refresh its sign-in"),
            ),
        }
    }

    async fn refreshed(
        &self,
        record: &mut Record,
        t: &Tokens,
        now: i64,
        answer: &Value,
    ) -> Result<ChatgptCredentials> {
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
                anyhow!("ChatGPT's refresh had no access token"),
            ),
        }
    }

    async fn refresh_refused(
        &self,
        record: &mut Record,
        t: &Tokens,
        now: i64,
        (status, answer): (StatusCode, Value),
    ) -> Result<ChatgptCredentials> {
        let code = error_code(&answer).unwrap_or_default();
        if UNUSABLE.contains(&code.as_str()) {
            tracing::warn!("ChatGPT ended its sign-in on refresh: {status} {code}");
            record.tokens = Some(Tokens {
                ended: true,
                ..t.clone()
            });
            self.save(record).await?;
            self.publish().await;
            bail!(EXPIRED);
        }
        stale_or_err(
            record,
            t,
            now,
            anyhow!(
                "ChatGPT didn't refresh its sign-in: {}",
                reason(&answer, status)
            ),
        )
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
            tracing::debug!("couldn't refresh the ChatGPT sign-in: {e:#}");
        }
    }

    pub async fn sign_out(&self) -> Result<ChatgptSignIn> {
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

    async fn post_json(&self, url: &str, body: Value) -> Result<(StatusCode, Value)> {
        let resp = self
            .http
            .post(url)
            .timeout(TIMEOUT)
            .header("accept", "application/json")
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await?;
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

    async fn post_form(&self, url: &str, fields: &[(&str, &str)]) -> Result<(StatusCode, Value)> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields.iter().map(|(k, v)| (*k, *v)))
            .finish();
        let resp = self
            .http
            .post(url)
            .timeout(TIMEOUT)
            .header("accept", "application/json")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await?;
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

enum PollStep {
    Pending,
    Retry,
    Failed(String),
    Granted(Record),
}

fn pending_or_failed(answer: &Value, status: StatusCode) -> PollStep {
    let why = reason(answer, status).to_ascii_lowercase();
    if why.contains("expired") {
        PollStep::Failed(EXPIRED_CODE.into())
    } else if why.contains("denied") || why.contains("cancel") {
        PollStep::Failed("Sign-in was cancelled on ChatGPT.".into())
    } else {
        PollStep::Pending
    }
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
) -> Result<ChatgptCredentials> {
    if t.expires_at > now {
        tracing::debug!("{error:#}");
        Ok(credentials_of(record, t))
    } else {
        Err(error)
    }
}

fn credentials_of(record: &Record, t: &Tokens) -> ChatgptCredentials {
    ChatgptCredentials {
        access_token: t.access_token.clone(),
        account_id: record.account_id.clone(),
        plan_type: record.plan_type.clone(),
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
    fn claims_read_email_subject_account_and_plan_from_the_auth_claim() {
        let jwt = token_with(json!({
            "sub": "user-1",
            "email": "me@example.com",
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "acct-1",
                "chatgpt_plan_type": "plus",
            },
        }));
        let claims = claims_of(&jwt).unwrap();
        assert_eq!(claims.subject.as_deref(), Some("user-1"));
        assert_eq!(claims.email.as_deref(), Some("me@example.com"));
        assert_eq!(claims.account_id.as_deref(), Some("acct-1"));
        assert_eq!(claims.plan_type.as_deref(), Some("plus"));
        assert!(claims_of("not-a-jwt").is_none());
        let plain = claims_of(&token_with(json!({ "sub": "user-2" }))).unwrap();
        assert_eq!(plain.subject.as_deref(), Some("user-2"));
        assert!(plain.account_id.is_none() && plain.plan_type.is_none());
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

    #[test]
    fn a_grant_needs_access_and_refresh_tokens() {
        let g = grant(
            &json!({ "access_token": "a", "refresh_token": "r", "expires_in": 3600 }),
            1_000,
        )
        .unwrap();
        assert_eq!(g.expires_at, 1_000 + 3_600_000);
        assert_eq!(g.id_token, "");
        assert!(grant(&json!({ "access_token": "a" }), 0).is_none());
        assert!(grant(&json!({ "refresh_token": "r" }), 0).is_none());
    }
}
