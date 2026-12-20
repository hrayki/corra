use std::sync::Mutex;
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
pub const API: &str = "https://api.openai.com/v1";
pub const CALLBACK: &str = "http://127.0.0.1:1455/auth/callback";
const REGISTER: &str = "dynamic_agent_client";
const NAME: &str = "Corra";
const PLAN: &str = "chatgpt.tokens.use.direct";
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const ATTEMPT_MS: i64 = 15 * 60 * 1000;
const FRESH_FOR_MS: i64 = 10 * 60 * 1000;
const KEEP_ALIVE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const STILL_GOOD_MS: i64 = 60 * 1000;
const TIMEOUT: Duration = Duration::from_secs(15);
const UNUSABLE: [&str; 6] = [
    "invalid_grant",
    "invalid_refresh_token",
    "token_expired",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
];
pub const SIGNED_OUT: &str =
    "Codex isn't signed in with ChatGPT; continue with ChatGPT in Settings → Agents";
pub const EXPIRED: &str =
    "Codex's ChatGPT sign-in ended; continue with ChatGPT again in Settings → Agents";
pub const NO_PLAN: &str = "ChatGPT didn't allow Corra to use your ChatGPT plan; continue with ChatGPT again in Settings → Agents and allow it, or add an OpenAI API key";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub host_id: String,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub tokens: Option<Tokens>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    pub id_token: String,
    pub expires_at: i64,
    pub scopes: Vec<String>,
    pub saved_at: i64,
    #[serde(default)]
    pub ended: bool,
}

impl Tokens {
    fn plan(&self) -> bool {
        self.scopes.iter().any(|s| s == PLAN)
    }
}

struct Attempt {
    state: String,
    nonce: String,
    verifier: String,
    client_id: Option<String>,
    url: String,
    expires_at: i64,
}

type Publish = Box<dyn Fn(ChatgptSignIn) + Send + Sync>;

pub struct ChatgptAuth {
    issuer: Mutex<String>,
    api: Mutex<String>,
    attempt: Mutex<Option<Attempt>>,
    error: Mutex<Option<String>>,
    switching: Mutex<bool>,
    warned: Mutex<Option<String>>,
    writing: tokio::sync::Mutex<()>,
    publish: Publish,
}

type Writing<'a> = tokio::sync::MutexGuard<'a, ()>;

pub struct Chatgpt<'a> {
    auth: &'a ChatgptAuth,
    secrets: &'a Secrets,
    http: &'a reqwest::Client,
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
            api: Mutex::new(from("CORRA_CHATGPT_API", API)),
            attempt: Mutex::new(None),
            error: Mutex::new(None),
            switching: Mutex::new(false),
            warned: Mutex::new(None),
            writing: tokio::sync::Mutex::new(()),
            publish: Box::new(publish),
        }
    }

    pub fn with<'a>(&'a self, secrets: &'a Secrets, http: &'a reqwest::Client) -> Chatgpt<'a> {
        Chatgpt {
            auth: self,
            secrets,
            http,
        }
    }

    pub fn point_at(&self, issuer: &str, api: &str) {
        *self.issuer.lock().unwrap() = issuer.trim_end_matches('/').into();
        *self.api.lock().unwrap() = api.trim_end_matches('/').into();
    }

    fn issuer(&self) -> String {
        self.issuer.lock().unwrap().clone()
    }

    pub fn api(&self) -> String {
        self.api.lock().unwrap().clone()
    }

    fn set_error(&self, error: Option<String>) {
        *self.error.lock().unwrap() = error;
    }
}

fn random(bytes: usize) -> String {
    use rand::RngExt;
    let mut b = vec![0u8; bytes];
    rand::rng().fill(&mut b[..]);
    URL_SAFE_NO_PAD.encode(b)
}

fn challenge(verifier: &str) -> String {
    use sha2::{Digest, Sha256};
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

impl Chatgpt<'_> {
    pub fn api(&self) -> String {
        self.auth.api()
    }

    pub async fn stored(&self) -> Option<Record> {
        self.secrets
            .get(crate::keys::CHATGPT_SIGN_IN)
            .await
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
    }

    async fn save(&self, r: &Record) -> Result<()> {
        self.secrets
            .set(crate::keys::CHATGPT_SIGN_IN, &serde_json::to_string(r)?)
            .await
    }

    pub async fn account_part(&self) -> Option<String> {
        let record = self.stored().await?;
        let tokens = record.tokens?;
        if tokens.ended || !tokens.plan() {
            return None;
        }
        record
            .subject
            .filter(|s| !s.is_empty())
            .or_else(|| record.email.filter(|e| !e.is_empty()))
            .or_else(|| Some("account".to_string()))
    }

    pub async fn usable(&self) -> bool {
        self.stored()
            .await
            .and_then(|r| r.tokens)
            .is_some_and(|t| !t.ended && t.plan())
    }

    pub async fn status(&self) -> ChatgptSignIn {
        let now = now_ms();
        let error = self.auth.error.lock().unwrap().clone();
        let waiting = self
            .auth
            .attempt
            .lock()
            .unwrap()
            .as_ref()
            .filter(|a| a.expires_at > now)
            .map(|a| (a.url.clone(), a.expires_at));
        if let Some((url, expires_at)) = waiting {
            return ChatgptSignIn::Waiting {
                url,
                expires_at,
                error,
            };
        }
        let record = self.stored().await;
        match record.as_ref().and_then(|r| r.tokens.as_ref()) {
            Some(t) => {
                let email = record
                    .as_ref()
                    .and_then(|r| r.email.clone())
                    .unwrap_or_default();
                if t.ended {
                    ChatgptSignIn::Ended { email, error }
                } else {
                    ChatgptSignIn::SignedIn {
                        email,
                        plan: t.plan(),
                    }
                }
            }
            None => ChatgptSignIn::SignedOut { error },
        }
    }

    async fn publish(&self) {
        (self.auth.publish)(self.status().await);
    }

    pub async fn start(&self) -> Result<ChatgptSignIn> {
        {
            let _one = self.auth.writing.lock().await;
            let mut record = self.stored().await.unwrap_or_default();
            if record.host_id.is_empty() {
                let mut bytes = [0u8; 16];
                rand::RngExt::fill(&mut rand::rng(), &mut bytes);
                let id = uuid::Builder::from_random_bytes(bytes).into_uuid();
                record.host_id = format!("urn:uuid:{id}");
                self.save(&record).await?;
            }
            let state = random(32);
            let nonce = random(32);
            let verifier = random(64);
            let registering = record.client_id.is_none() || *self.auth.switching.lock().unwrap();
            let client = match &record.client_id {
                Some(id) if !registering => id.clone(),
                _ => REGISTER.into(),
            };
            let mut params = vec![
                ("response_type", "code".to_string()),
                ("client_id", client),
                ("ext_agent_host_id", record.host_id.clone()),
                ("redirect_uri", CALLBACK.into()),
                ("scope", SCOPE.into()),
                ("resource", self.auth.api()),
                ("state", state.clone()),
                ("nonce", nonce.clone()),
                ("code_challenge_method", "S256".into()),
                ("code_challenge", challenge(&verifier)),
            ];
            if registering {
                params.push(("agent_name_hint", NAME.into()));
            } else {
                if let Some(t) = &record.tokens {
                    params.push(("id_token_hint", t.id_token.clone()));
                }
                if let Some(email) = record.email.clone().filter(|e| !e.is_empty()) {
                    params.push(("login_hint", email));
                }
            }
            if record.tokens.as_ref().is_some_and(|t| !t.plan()) {
                params.push(("prompt", "consent".into()));
            }
            let query = url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(params.iter().map(|(k, v)| (*k, v.as_str())))
                .finish();
            let url = format!("{}/api/accounts/authorize?{query}", self.auth.issuer());
            *self.auth.attempt.lock().unwrap() = Some(Attempt {
                state,
                nonce,
                verifier,
                client_id: record.client_id.filter(|_| !registering),
                url,
                expires_at: now_ms() + ATTEMPT_MS,
            });
            self.auth.set_error(None);
        }
        self.publish().await;
        Ok(self.status().await)
    }

    pub async fn cancel(&self) {
        *self.auth.attempt.lock().unwrap() = None;
        self.auth.set_error(None);
        self.publish().await;
    }

    pub async fn finish(&self, pasted: &str) -> Result<ChatgptSignIn> {
        let finished = self.finish_attempt(pasted).await;
        if let Err(e) = &finished {
            self.auth.set_error(Some(format!("{e:#}")));
        }
        self.publish().await;
        finished?;
        Ok(self.status().await)
    }

    async fn finish_attempt(&self, pasted: &str) -> Result<()> {
        let _one = self.auth.writing.lock().await;
        let query = callback_query(pasted)?;
        let get = |k: &str| {
            query
                .iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
                .filter(|v| !v.is_empty())
        };
        let attempt = {
            let mut a = self.auth.attempt.lock().unwrap();
            match a.as_ref() {
                Some(at) if at.expires_at <= now_ms() => {
                    *a = None;
                    bail!("this sign-in took too long; continue with ChatGPT again")
                }
                Some(at) if Some(&at.state) == get("state").as_ref() => a.take(),
                Some(_) => {
                    bail!("that address is from another sign-in; use the one this sign-in opened")
                }
                None => bail!("there's no sign-in waiting; continue with ChatGPT first"),
            }
        }
        .ok_or_else(|| anyhow!("there's no sign-in waiting"))?;
        if let Some(error) = get("error") {
            if error == "access_denied" {
                bail!("ChatGPT sign-in was cancelled");
            }
            bail!(
                "ChatGPT refused the sign-in: {}",
                get("error_description").unwrap_or(error)
            );
        }
        let code = get("code").ok_or_else(|| anyhow!("that address has no sign-in code"))?;
        let mut record = self.stored().await.unwrap_or_default();
        let registering = attempt.client_id.is_none();
        let working = record.tokens.as_ref().is_some_and(|t| !t.ended);
        let client_id = match (&attempt.client_id, get("client_id")) {
            (Some(saved), Some(given)) if *saved != given => {
                bail!("ChatGPT answered for another registration; continue with ChatGPT again")
            }
            (Some(saved), _) => saved.clone(),
            (None, Some(issued)) if issued != REGISTER => {
                if !working {
                    record.client_id = Some(issued.clone());
                    self.save(&record).await?;
                }
                issued
            }
            (None, _) => {
                bail!("ChatGPT didn't finish registering Corra; continue with ChatGPT again")
            }
        };
        let api = self.auth.api();
        let (status, answer) = self
            .post_form(
                "/api/accounts/oauth/token",
                &[
                    ("grant_type", "authorization_code"),
                    ("client_id", &client_id),
                    ("code", &code),
                    ("code_verifier", &attempt.verifier),
                    ("redirect_uri", CALLBACK),
                    ("resource", &api),
                ],
            )
            .await?;
        if let Some(code) = refused(status, &answer) {
            if code == "invalid_grant" {
                bail!("that sign-in code expired; continue with ChatGPT again");
            }
            bail!("ChatGPT didn't finish the sign-in: {}", reason(&answer));
        }
        let granted =
            grant(&answer, now_ms()).ok_or_else(|| anyhow!("ChatGPT's answer had no tokens"))?;
        let claims = self
            .verified(&granted.id_token, &client_id, &attempt.nonce)
            .await?;
        if !registering
            && record
                .subject
                .as_ref()
                .is_some_and(|s| *s != claims.subject)
        {
            *self.auth.switching.lock().unwrap() = true;
            bail!("that's another ChatGPT account; continue with ChatGPT again to connect it");
        }
        record.client_id = Some(client_id);
        record.email = if registering {
            claims.email
        } else {
            claims.email.or(record.email)
        };
        record.subject = Some(claims.subject);
        record.tokens = Some(granted);
        self.save(&record).await?;
        *self.auth.switching.lock().unwrap() = false;
        Ok(())
    }

    async fn post_form(&self, path: &str, fields: &[(&str, &str)]) -> Result<(StatusCode, Value)> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        let resp = self
            .http
            .post(format!("{}{path}", self.auth.issuer()))
            .timeout(TIMEOUT)
            .header("accept", "application/json")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await?;
        if text.trim().is_empty() && status.is_success() {
            return Ok((status, Value::Null));
        }
        match serde_json::from_str(&text) {
            Ok(v) => Ok((status, v)),
            Err(_) if status.is_server_error() => {
                bail!("ChatGPT's sign-in service answered {status}")
            }
            Err(_) => Ok((
                status,
                serde_json::json!({ "error_description": text.chars().take(200).collect::<String>() }),
            )),
        }
    }

    async fn get_json(&self, url: &str) -> Result<Value> {
        Ok(self
            .http
            .get(url)
            .timeout(TIMEOUT)
            .header("accept", "application/json")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }

    async fn discovery(&self) -> Result<Value> {
        self.get_json(&format!(
            "{}/.well-known/openid-configuration",
            self.auth.issuer()
        ))
        .await
    }

    async fn verified(&self, id_token: &str, client_id: &str, nonce: &str) -> Result<Claims> {
        let bad = || anyhow!("ChatGPT's identity token didn't check out");
        let mut parts = id_token.split('.');
        let (Some(head), Some(body), Some(sig), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(bad());
        };
        let decode = |s: &str| {
            URL_SAFE_NO_PAD
                .decode(s.trim_end_matches('='))
                .map_err(|_| bad())
        };
        let header: Value = serde_json::from_slice(&decode(head)?).map_err(|_| bad())?;
        if header["alg"].as_str() != Some("RS256") {
            return Err(bad());
        }
        let jwks_uri = self.discovery().await?["jwks_uri"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| anyhow!("ChatGPT's sign-in service names no keys"))?;
        let keys = self.get_json(&jwks_uri).await?;
        let kid = header["kid"].as_str();
        let key = keys["keys"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|k| k["kty"].as_str() == Some("RSA"))
            .find(|k| kid.is_none() || k["kid"].as_str() == kid)
            .ok_or_else(bad)?;
        let (Some(n), Some(e)) = (key["n"].as_str(), key["e"].as_str()) else {
            return Err(bad());
        };
        let public = aws_lc_rs::signature::RsaPublicKeyComponents {
            n: decode(n)?,
            e: decode(e)?,
        };
        public
            .verify(
                &aws_lc_rs::signature::RSA_PKCS1_2048_8192_SHA256,
                format!("{head}.{body}").as_bytes(),
                &decode(sig)?,
            )
            .map_err(|_| bad())?;
        let claims: Value = serde_json::from_slice(&decode(body)?).map_err(|_| bad())?;
        let audience_ok = claims["aud"].as_str() == Some(client_id)
            || claims["aud"]
                .as_array()
                .is_some_and(|list| list.iter().any(|a| a.as_str() == Some(client_id)));
        let fresh = claims["exp"]
            .as_i64()
            .is_some_and(|exp| exp * 1000 > now_ms());
        if claims["iss"].as_str().map(|i| i.trim_end_matches('/'))
            != Some(self.auth.issuer().as_str())
            || !audience_ok
            || !fresh
            || claims["nonce"].as_str() != Some(nonce)
        {
            return Err(bad());
        }
        let subject = claims["sub"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(bad)?
            .to_string();
        Ok(Claims {
            subject,
            email: claims["email"].as_str().map(String::from),
        })
    }

    pub async fn token(&self) -> Result<String> {
        let t = self.current().await?;
        let left = t.expires_at - now_ms();
        if left > FRESH_FOR_MS {
            return Ok(t.access_token);
        }
        let one = if left > STILL_GOOD_MS {
            match self.auth.writing.try_lock() {
                Ok(one) => one,
                Err(_) => return Ok(t.access_token),
            }
        } else {
            self.auth.writing.lock().await
        };
        self.refresh(one, false).await
    }

    async fn current(&self) -> Result<Tokens> {
        let Some(t) = self.stored().await.and_then(|r| r.tokens) else {
            bail!(SIGNED_OUT)
        };
        if t.ended {
            bail!(EXPIRED)
        }
        if !t.plan() {
            bail!(NO_PLAN)
        }
        Ok(t)
    }

    pub async fn keep_fresh(&self) {
        let due = self.stored().await.and_then(|r| r.tokens).is_some_and(|t| {
            !t.ended
                && t.plan()
                && (now_ms() - t.saved_at > KEEP_ALIVE_MS || t.expires_at - now_ms() < 0)
        });
        let Some(one) = due.then(|| self.auth.writing.try_lock().ok()).flatten() else {
            return;
        };
        if let Err(e) = self.refresh(one, true).await {
            self.warn_once(Some(format!("{e:#}")));
        }
    }

    fn warn_once(&self, failed: Option<String>) {
        let mut warned = self.auth.warned.lock().unwrap();
        if let Some(e) = failed.as_ref().filter(|e| warned.as_ref() != Some(*e)) {
            tracing::warn!("couldn't refresh the ChatGPT sign-in: {e}");
        }
        *warned = failed;
    }

    async fn refresh(&self, one: Writing<'_>, keep_alive: bool) -> Result<String> {
        let mut record = self.stored().await.ok_or_else(|| anyhow!(SIGNED_OUT))?;
        let t = self.current().await?;
        let now = now_ms();
        let stale =
            t.expires_at - now <= FRESH_FOR_MS || (keep_alive && now - t.saved_at > KEEP_ALIVE_MS);
        if !stale {
            return Ok(t.access_token);
        }
        let client_id = record
            .client_id
            .clone()
            .ok_or_else(|| anyhow!(SIGNED_OUT))?;
        let api = self.auth.api();
        let answer = self
            .post_form(
                "/api/accounts/oauth/token",
                &[
                    ("grant_type", "refresh_token"),
                    ("client_id", &client_id),
                    ("refresh_token", &t.refresh_token),
                    ("resource", &api),
                ],
            )
            .await;
        let next = match refreshed(answer, &t, now) {
            Refreshed::Got(next) => next,
            Refreshed::Dead(why) => {
                tracing::warn!("ChatGPT ended its sign-in on refresh: {why}");
                record.tokens = Some(Tokens { ended: true, ..t });
                self.save(&record).await?;
                drop(one);
                self.publish().await;
                bail!(EXPIRED);
            }
            Refreshed::Failed(e) if !keep_alive && t.expires_at > now + STILL_GOOD_MS => {
                self.warn_once(Some(format!("{e:#}")));
                return Ok(t.access_token);
            }
            Refreshed::Failed(e) => return Err(e),
        };
        let access = next.access_token.clone();
        record.tokens = Some(next);
        self.save(&record).await?;
        self.warn_once(None);
        Ok(access)
    }

    pub async fn sign_out(&self) -> Result<ChatgptSignIn> {
        let note = {
            let _one = self.auth.writing.lock().await;
            *self.auth.attempt.lock().unwrap() = None;
            let mut record = self.stored().await.unwrap_or_default();
            let note = match (&record.tokens, &record.client_id) {
            (Some(t), Some(client)) => self.revoke(&t.refresh_token, client)
                .await
                .err()
                .map(|e| {
                    tracing::warn!("ChatGPT didn't confirm the sign-out: {e:#}");
                    "Signed out here, but ChatGPT didn't confirm it ended the session; you can disconnect Corra in ChatGPT's settings.".to_string()
                }),
            _ => None,
        };
            record.tokens = None;
            self.save(&record).await?;
            note
        };
        self.auth.set_error(note);
        self.publish().await;
        Ok(self.status().await)
    }

    async fn revoke(&self, refresh_token: &str, client_id: &str) -> Result<()> {
        let endpoint = self.discovery().await?["revocation_endpoint"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| anyhow!("ChatGPT's sign-in service names no way to end a session"))?;
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("token", refresh_token),
                ("token_type_hint", "refresh_token"),
                ("client_id", client_id),
            ])
            .finish();
        let mut tries = 0;
        loop {
            tries += 1;
            let sent = self
                .http
                .post(&endpoint)
                .timeout(TIMEOUT)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(body.clone())
                .send()
                .await;
            match sent {
                Ok(r) if r.status().is_success() => return Ok(()),
                Ok(r) if r.status().is_client_error() || tries >= 3 => {
                    bail!("ChatGPT answered {}", r.status())
                }
                Err(e) if tries >= 3 => return Err(e.into()),
                Ok(_) => tokio::time::sleep(std::time::Duration::from_millis(500 * tries)).await,
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(500 * tries)).await,
            }
        }
    }
}

fn callback_query(pasted: &str) -> Result<Vec<(String, String)>> {
    let pasted = pasted.trim();
    let parsed = url::Url::parse(pasted)
        .or_else(|_| url::Url::parse(&format!("{CALLBACK}?{}", pasted.trim_start_matches('?'))))
        .map_err(|_| anyhow!("that isn't the address the browser ended on"))?;
    let pairs: Vec<(String, String)> = parsed.query_pairs().into_owned().collect();
    if !pairs.iter().any(|(k, _)| k == "state") {
        bail!(
            "that address has no sign-in answer in it; copy the whole address the browser ended on"
        )
    }
    Ok(pairs)
}

pub fn grant(v: &Value, now: i64) -> Option<Tokens> {
    let text = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(String::from);
    Some(Tokens {
        access_token: text("access_token")?,
        refresh_token: text("refresh_token")?,
        id_token: text("id_token")?,
        expires_at: now + v["expires_in"].as_i64().unwrap_or(3600) * 1000,
        scopes: text("scope")
            .unwrap_or_default()
            .split_whitespace()
            .map(String::from)
            .collect(),
        saved_at: now,
        ended: false,
    })
}

enum Refreshed {
    Got(Tokens),
    Dead(String),
    Failed(anyhow::Error),
}

fn refreshed(answer: Result<(StatusCode, Value)>, old: &Tokens, now: i64) -> Refreshed {
    let (status, v) = match answer {
        Ok(a) => a,
        Err(e) => {
            return Refreshed::Failed(e.context("couldn't reach ChatGPT to refresh its sign-in"));
        }
    };
    match refused(status, &v) {
        Some(code) if dead(status, &code) => Refreshed::Dead(format!("{status} {code}")),
        Some(_) => Refreshed::Failed(anyhow!(
            "ChatGPT didn't refresh its sign-in: {}",
            reason(&v)
        )),
        None => renewed(&v, old, now).map_or_else(
            || Refreshed::Failed(anyhow!("ChatGPT's refresh had no access token")),
            Refreshed::Got,
        ),
    }
}

fn renewed(v: &Value, old: &Tokens, now: i64) -> Option<Tokens> {
    let mut next = grant(v, now).or_else(|| {
        Some(Tokens {
            access_token: v["access_token"].as_str()?.into(),
            refresh_token: v["refresh_token"]
                .as_str()
                .unwrap_or(&old.refresh_token)
                .into(),
            id_token: old.id_token.clone(),
            expires_at: now + v["expires_in"].as_i64().unwrap_or(3600) * 1000,
            scopes: vec![],
            saved_at: now,
            ended: false,
        })
    })?;
    if next.scopes.is_empty() {
        next.scopes = old.scopes.clone();
    }
    Some(next)
}

fn dead(status: StatusCode, code: &str) -> bool {
    status == StatusCode::UNAUTHORIZED || UNUSABLE.contains(&code) || code == "invalid_client"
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
        .or_else(|| text(&v["code"]))
}

fn refused(status: StatusCode, v: &Value) -> Option<String> {
    let code = error_code(v);
    (code.is_some() || !status.is_success())
        .then(|| code.unwrap_or_else(|| status.as_str().to_string()))
}

fn reason(v: &Value) -> String {
    [
        &v["error_description"],
        &v["error"]["message"],
        &v["message"],
    ]
    .into_iter()
    .find_map(|x| x.as_str().filter(|s| !s.trim().is_empty()))
    .map(|s| s.chars().take(200).collect())
    .or_else(|| error_code(v))
    .unwrap_or_else(|| "no reason given".into())
}

pub struct Claims {
    pub subject: String,
    pub email: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_pasted_callback_reads_as_a_whole_address_or_just_its_query() {
        let whole = callback_query(
            " http://127.0.0.1:1455/auth/callback?code=c1&scope=openid+email&state=s1&client_id=oaiapp_1 ",
        )
        .unwrap();
        assert!(whole.contains(&("code".into(), "c1".into())));
        assert!(whole.contains(&("scope".into(), "openid email".into())));
        let query = callback_query("?state=s1&error=access_denied").unwrap();
        assert!(query.contains(&("error".into(), "access_denied".into())));
        assert!(callback_query("hello").is_err());
        assert!(callback_query("http://127.0.0.1:1455/auth/callback").is_err());
    }

    #[test]
    fn a_grant_keeps_its_scopes_and_needs_every_token() {
        let g = grant(
            &json!({ "access_token": "a", "refresh_token": "r", "id_token": "i", "expires_in": 3600, "scope": "openid chatgpt.tokens.use.direct" }),
            1_000,
        )
        .unwrap();
        assert_eq!(g.expires_at, 1_000 + 3_600_000);
        assert!(g.plan());
        let without = grant(
            &json!({ "access_token": "a", "refresh_token": "r", "id_token": "i" }),
            0,
        )
        .unwrap();
        assert!(!without.plan());
        assert!(grant(&json!({ "access_token": "a", "id_token": "i" }), 0).is_none());
    }
}
