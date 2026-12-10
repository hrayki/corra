use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::app::HubToApp;
use corra_proto::{GithubSignIn, now_ms};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hub::{Hub, HubRef, Outbound};

pub const DEFAULT_CLIENT_ID: Option<&str> = Some("Ov23lijJlo3xM7rgmIzV");
pub const PAT: &str = "github.token";
pub const SECRET: &str = "github.oauth";
const SCOPE: &str = "repo workflow";
const REFRESH_AHEAD_MS: i64 = 5 * 60 * 1000;
const SIGN_IN_AGAIN: &str = "GitHub sign-in expired; sign in again in Settings → Keys";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub refresh_expires_at: Option<i64>,
    pub login: String,
    #[serde(default)]
    pub needs_sign_in: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Grant {
    pub access_token: String,
    pub expires_at: Option<i64>,
    pub refresh_token: Option<String>,
    pub refresh_expires_at: Option<i64>,
}

#[derive(Debug, PartialEq)]
pub enum Poll {
    Wait(u64),
    Done(Grant),
    Failed(String),
}

enum Flow {
    Idle {
        error: Option<String>,
    },
    Waiting {
        user_code: String,
        verification_uri: String,
        expires_at: i64,
    },
}

pub struct GithubAuth {
    pub web: Mutex<String>,
    pub client_id: Mutex<Option<String>>,
    refreshing: tokio::sync::Mutex<()>,
    flow: Mutex<(u64, Flow)>,
    signed_in: tokio::sync::Mutex<u64>,
    shown: Mutex<Option<GithubSignIn>>,
}

impl Default for GithubAuth {
    fn default() -> Self {
        let client_id = match std::env::var("CORRA_GITHUB_CLIENT_ID") {
            Ok(id) => Some(id.trim().to_string()).filter(|id| !id.is_empty()),
            Err(_) => DEFAULT_CLIENT_ID.map(String::from),
        };
        GithubAuth {
            web: Mutex::new("https://github.com".into()),
            client_id: Mutex::new(client_id),
            refreshing: tokio::sync::Mutex::new(()),
            flow: Mutex::new((0, Flow::Idle { error: None })),
            signed_in: tokio::sync::Mutex::new(0),
            shown: Mutex::new(None),
        }
    }
}

pub fn parse_grant(v: &Value, now: i64) -> Option<Grant> {
    let access_token = v["access_token"].as_str().filter(|s| !s.is_empty())?;
    let at = |key: &str| v[key].as_i64().map(|secs| now + secs * 1000);
    Some(Grant {
        access_token: access_token.to_string(),
        expires_at: at("expires_in"),
        refresh_token: v["refresh_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(String::from),
        refresh_expires_at: at("refresh_token_expires_in"),
    })
}

pub fn poll_step(v: &Value, interval: u64, now: i64) -> Poll {
    if let Some(g) = parse_grant(v, now) {
        return Poll::Done(g);
    }
    match v["error"].as_str() {
        Some("authorization_pending") => Poll::Wait(interval),
        Some("slow_down") => Poll::Wait(
            v["interval"]
                .as_u64()
                .filter(|&i| i > interval)
                .unwrap_or(interval + 5),
        ),
        Some("expired_token") => {
            Poll::Failed("The code expired before it was entered. Start again.".into())
        }
        Some("access_denied") => Poll::Failed("Sign-in was cancelled on GitHub.".into()),
        Some(other) => Poll::Failed(format!(
            "GitHub refused the sign-in: {}",
            v["error_description"].as_str().unwrap_or(other)
        )),
        None => Poll::Failed("GitHub sent an answer corra couldn't read.".into()),
    }
}

async fn post_form(hub: &Hub, path: &str, fields: &[(&str, &str)]) -> reqwest::Result<Value> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish();
    hub.http()
        .post(format!("{}{path}", web(hub)))
        .header("accept", "application/json")
        .header("user-agent", "corra")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await?
        .json()
        .await
}

fn client_id(hub: &Hub) -> Option<String> {
    hub.github_auth.client_id.lock().unwrap().clone()
}

fn web(hub: &Hub) -> String {
    hub.github_auth
        .web
        .lock()
        .unwrap()
        .trim_end_matches('/')
        .to_string()
}

pub async fn stored(hub: &Hub) -> Option<Tokens> {
    hub.secrets()
        .get(SECRET)
        .await
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
}

async fn save(hub: &Hub, t: &Tokens) -> Result<()> {
    hub.secrets().set(SECRET, &serde_json::to_string(t)?).await
}

async fn sign_in_count(hub: &Hub) -> u64 {
    *hub.github_auth.signed_in.lock().await
}

async fn save_same_sign_in(hub: &Hub, seen: u64, t: &Tokens) -> Result<()> {
    let now = hub.github_auth.signed_in.lock().await;
    if *now != seen {
        bail!("GitHub was signed out or signed in again while the token refreshed");
    }
    save(hub, t).await
}

fn usable(t: &Tokens, now: i64) -> bool {
    !t.needs_sign_in && !t.expires_at.is_some_and(|at| at <= now)
}

fn retryable(error: &str) -> bool {
    matches!(
        error,
        "temporarily_unavailable" | "server_error" | "slow_down"
    )
}

async fn pat(hub: &Hub) -> Option<String> {
    hub.secrets()
        .get(PAT)
        .await
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub async fn current(hub: &Hub) -> Option<String> {
    match stored(hub).await {
        Some(t) if usable(&t, now_ms()) => Some(t.access_token),
        _ => pat(hub).await,
    }
}

pub async fn token(hub: &Hub) -> Result<String> {
    let now = now_ms();
    if let Some(t) = stored(hub).await.filter(|t| !t.needs_sign_in) {
        if !t.expires_at.is_some_and(|at| at - now < REFRESH_AHEAD_MS) {
            return Ok(t.access_token);
        }
        match refresh(hub, &t.access_token).await {
            Ok(fresh) => return Ok(fresh),
            Err(e) => {
                tracing::warn!("couldn't refresh the GitHub token: {e:#}");
                if let Some(s) = stored(hub).await.filter(|s| usable(s, now)) {
                    return Ok(s.access_token);
                }
            }
        }
    }
    let signed_in = stored(hub).await.is_some();
    pat(hub).await.ok_or_else(|| {
        if signed_in {
            anyhow!(SIGN_IN_AGAIN)
        } else {
            anyhow!(
                "the hub has no GitHub credential yet; sign in with GitHub or add a token in Settings → Keys"
            )
        }
    })
}

pub async fn token_after_rejected(hub: &Hub, rejected: &str) -> Option<String> {
    let seen = sign_in_count(hub).await;
    let mut t = stored(hub).await?;
    if t.needs_sign_in {
        return None;
    }
    if t.refresh_token.is_none() {
        if t.access_token != rejected {
            return Some(t.access_token);
        }
        let _ = needs_sign_in(hub, seen, &mut t).await;
        return pat(hub).await;
    }
    match refresh(hub, rejected).await {
        Ok(fresh) => Some(fresh),
        Err(_) if stored(hub).await.is_some_and(|t| t.needs_sign_in) => pat(hub).await,
        Err(_) => None,
    }
}

pub async fn keep_fresh(hub: &Hub) {
    if stored(hub)
        .await
        .is_some_and(|t| !t.needs_sign_in && t.refresh_token.is_some())
    {
        let _ = token(hub).await;
        publish_if_changed(hub).await;
    }
}

async fn refresh(hub: &Hub, seen: &str) -> Result<String> {
    let _one = hub.github_auth.refreshing.lock().await;
    let sign_in = sign_in_count(hub).await;
    let mut t = stored(hub)
        .await
        .ok_or_else(|| anyhow!("GitHub is signed out"))?;
    if t.needs_sign_in {
        bail!(SIGN_IN_AGAIN);
    }
    if t.access_token != seen {
        return Ok(t.access_token);
    }
    let Some(refresh_token) = t.refresh_token.clone() else {
        return Ok(t.access_token);
    };
    let now = now_ms();
    if t.refresh_expires_at.is_some_and(|at| at <= now) {
        return needs_sign_in(hub, sign_in, &mut t).await;
    }
    let client = client_id(hub).ok_or_else(|| anyhow!("this hub has no GitHub client ID"))?;
    let v = post_form(
        hub,
        "/login/oauth/access_token",
        &[
            ("client_id", client.as_str()),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.as_str()),
        ],
    )
    .await?;
    match parse_grant(&v, now) {
        Some(g) => {
            let next = Tokens {
                access_token: g.access_token,
                expires_at: g.expires_at,
                refresh_token: g.refresh_token,
                refresh_expires_at: g.refresh_expires_at,
                login: t.login,
                needs_sign_in: false,
            };
            save_same_sign_in(hub, sign_in, &next).await?;
            publish_if_changed(hub).await;
            Ok(next.access_token)
        }
        None if v["error"].as_str().is_some_and(|e| !retryable(e)) => {
            needs_sign_in(hub, sign_in, &mut t).await
        }
        None => bail!(
            "GitHub didn't refresh the token: {}",
            v["error_description"]
                .as_str()
                .or(v["error"].as_str())
                .unwrap_or("no reason given")
        ),
    }
}

async fn needs_sign_in(hub: &Hub, sign_in: u64, t: &mut Tokens) -> Result<String> {
    t.needs_sign_in = true;
    save_same_sign_in(hub, sign_in, t).await?;
    publish(hub).await;
    bail!(SIGN_IN_AGAIN)
}

pub async fn status(hub: &Hub) -> GithubSignIn {
    let waiting = match &hub.github_auth.flow.lock().unwrap().1 {
        Flow::Waiting {
            user_code,
            verification_uri,
            expires_at,
        } => Some(GithubSignIn::Waiting {
            user_code: user_code.clone(),
            verification_uri: verification_uri.clone(),
            expires_at: *expires_at,
        }),
        Flow::Idle { .. } => None,
    };
    if let Some(waiting) = waiting {
        return waiting;
    }
    if let Some(t) = stored(hub).await {
        return if usable(&t, now_ms()) {
            GithubSignIn::SignedIn { login: t.login }
        } else {
            GithubSignIn::Expired { login: t.login }
        };
    }
    if client_id(hub).is_none() {
        return GithubSignIn::Off;
    }
    match &hub.github_auth.flow.lock().unwrap().1 {
        Flow::Idle { error } => GithubSignIn::SignedOut {
            error: error.clone(),
        },
        Flow::Waiting { .. } => GithubSignIn::SignedOut { error: None },
    }
}

async fn publish(hub: &Hub) {
    let auth = status(hub).await;
    *hub.github_auth.shown.lock().unwrap() = Some(auth.clone());
    hub.publish(Outbound::All(HubToApp::GithubAuth { auth }));
}

async fn publish_if_changed(hub: &Hub) {
    let now = status(hub).await;
    if hub.github_auth.shown.lock().unwrap().as_ref() != Some(&now) {
        publish(hub).await;
    }
}

fn set_flow(hub: &Hub, generation: u64, flow: Flow) -> bool {
    let mut f = hub.github_auth.flow.lock().unwrap();
    if f.0 != generation {
        return false;
    }
    f.1 = flow;
    true
}

pub async fn start(hub: &HubRef) -> Result<GithubSignIn> {
    let client = client_id(hub)
        .ok_or_else(|| anyhow!("this hub has no GitHub client ID, so add a token instead"))?;
    let v = post_form(
        hub,
        "/login/device/code",
        &[("client_id", client.as_str()), ("scope", SCOPE)],
    )
    .await?;
    let (Some(device_code), Some(user_code), Some(verification_uri)) = (
        v["device_code"].as_str(),
        v["user_code"].as_str(),
        v["verification_uri"].as_str(),
    ) else {
        bail!(
            "GitHub didn't start the sign-in: {}",
            v["error_description"]
                .as_str()
                .or(v["error"].as_str())
                .unwrap_or("no reason given")
        );
    };
    let interval = v["interval"].as_u64().unwrap_or(5);
    let expires_at = now_ms() + v["expires_in"].as_i64().unwrap_or(900) * 1000;
    let generation = {
        let mut f = hub.github_auth.flow.lock().unwrap();
        f.0 += 1;
        f.1 = Flow::Waiting {
            user_code: user_code.to_string(),
            verification_uri: verification_uri.to_string(),
            expires_at,
        };
        f.0
    };
    publish(hub).await;
    tokio::spawn(poll(
        hub.clone(),
        client,
        device_code.to_string(),
        interval,
        expires_at,
        generation,
    ));
    Ok(status(hub).await)
}

pub async fn cancel(hub: &Hub) {
    {
        let mut f = hub.github_auth.flow.lock().unwrap();
        f.0 += 1;
        f.1 = Flow::Idle { error: None };
    }
    publish(hub).await;
}

pub async fn sign_out(hub: &Hub) -> Result<()> {
    {
        let mut signed_in = hub.github_auth.signed_in.lock().await;
        *signed_in += 1;
        hub.secrets().delete(SECRET).await?;
    }
    cancel(hub).await;
    Ok(())
}

async fn poll(
    hub: HubRef,
    client: String,
    device_code: String,
    mut interval: u64,
    expires_at: i64,
    generation: u64,
) {
    let fail = async |error: String| {
        if set_flow(&hub, generation, Flow::Idle { error: Some(error) }) {
            publish(&hub).await;
        }
    };
    loop {
        tokio::time::sleep(Duration::from_secs(interval)).await;
        if hub.github_auth.flow.lock().unwrap().0 != generation {
            return;
        }
        if now_ms() >= expires_at {
            return fail("The code expired before it was entered. Start again.".into()).await;
        }
        let answer = post_form(
            &hub,
            "/login/oauth/access_token",
            &[
                ("client_id", client.as_str()),
                ("device_code", device_code.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ],
        )
        .await;
        let v = match answer {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("couldn't reach GitHub to finish signing in: {e:#}");
                continue;
            }
        };
        match poll_step(&v, interval, now_ms()) {
            Poll::Wait(next) => interval = next,
            Poll::Failed(error) => return fail(error).await,
            Poll::Done(g) => {
                let login = match login(&hub, &g.access_token).await {
                    Ok(l) => l,
                    Err(e) => {
                        return fail(format!("Signed in, but GitHub didn't say who: {e:#}")).await;
                    }
                };
                if hub.github_auth.flow.lock().unwrap().0 != generation {
                    return;
                }
                let tokens = Tokens {
                    access_token: g.access_token,
                    expires_at: g.expires_at,
                    refresh_token: g.refresh_token,
                    refresh_expires_at: g.refresh_expires_at,
                    login,
                    needs_sign_in: false,
                };
                let saved = {
                    let mut signed_in = hub.github_auth.signed_in.lock().await;
                    *signed_in += 1;
                    save(&hub, &tokens).await
                };
                if let Err(e) = saved {
                    return fail(format!("Couldn't save the sign-in: {e:#}")).await;
                }
                set_flow(&hub, generation, Flow::Idle { error: None });
                return publish(&hub).await;
            }
        }
    }
}

async fn login(hub: &Hub, token: &str) -> Result<String> {
    let v: Value = hub
        .http()
        .get(format!("{}/user", hub.github_api()))
        .bearer_auth(token)
        .header("user-agent", "corra")
        .header("accept", "application/vnd.github+json")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    v["login"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| anyhow!("no login in GitHub's answer"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn polling_waits_slows_down_and_stops_on_each_github_answer() {
        assert_eq!(
            poll_step(&json!({ "error": "authorization_pending" }), 5, 0),
            Poll::Wait(5)
        );
        assert_eq!(
            poll_step(&json!({ "error": "slow_down", "interval": 10 }), 5, 0),
            Poll::Wait(10)
        );
        assert_eq!(
            poll_step(&json!({ "error": "slow_down" }), 5, 0),
            Poll::Wait(10)
        );
        assert!(matches!(
            poll_step(&json!({ "error": "expired_token" }), 5, 0),
            Poll::Failed(m) if m.contains("expired")
        ));
        assert!(matches!(
            poll_step(&json!({ "error": "access_denied" }), 5, 0),
            Poll::Failed(m) if m.contains("cancelled")
        ));
        assert_eq!(
            poll_step(
                &json!({
                    "access_token": "ghu_a",
                    "expires_in": 28800,
                    "refresh_token": "ghr_a",
                    "refresh_token_expires_in": 15897600,
                    "token_type": "bearer",
                    "scope": ""
                }),
                5,
                1_000
            ),
            Poll::Done(Grant {
                access_token: "ghu_a".into(),
                expires_at: Some(1_000 + 28_800_000),
                refresh_token: Some("ghr_a".into()),
                refresh_expires_at: Some(1_000 + 15_897_600_000),
            })
        );
    }

    #[test]
    fn a_token_that_never_expires_has_no_expiry_or_refresh_token() {
        assert_eq!(
            parse_grant(
                &json!({ "access_token": "gho_a", "token_type": "bearer" }),
                5
            ),
            Some(Grant {
                access_token: "gho_a".into(),
                expires_at: None,
                refresh_token: None,
                refresh_expires_at: None,
            })
        );
    }
}
