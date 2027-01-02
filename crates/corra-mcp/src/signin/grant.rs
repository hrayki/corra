use base64::Engine;
use serde_json::{Value, json};
use url::form_urlencoded::{Serializer, byte_serialize};

use super::discovery::SignInServer;
use super::{Identity, Proof, Registered, Source, Tokens, now};
use crate::error::{Error, Result, shorten};
use crate::net::{Answer, Net};

const LARGEST_ANSWER: usize = 1 << 20;
const LONGEST_REASON: usize = 300;
const LONGEST_HEAD_START: u64 = 60;

pub(crate) enum Refusal {
    Grant,
    Client,
    Other(Error),
}

impl From<Error> for Refusal {
    fn from(error: Error) -> Refusal {
        Refusal::Other(error)
    }
}

impl Refusal {
    pub(crate) fn into_error(self) -> Error {
        match self {
            Refusal::Grant => Error::SignIn("the sign-in server refused it".to_string()),
            Refusal::Client => {
                Error::SignIn("the sign-in server doesn't know this app".to_string())
            }
            Refusal::Other(error) => error,
        }
    }
}

pub(crate) async fn tokens(
    net: &Net,
    token_url: &str,
    client: &Registered,
    mut form: Vec<(&str, String)>,
) -> Result<Tokens, Refusal> {
    let url = net.handed_url(token_url)?;
    let request = prove(net.client_for(&url).post(url), &mut form, client);
    send(net, request, form).await
}

fn prove(
    request: reqwest::RequestBuilder,
    form: &mut Vec<(&str, String)>,
    client: &Registered,
) -> reqwest::RequestBuilder {
    let encoded = |text: &str| byte_serialize(text.as_bytes()).collect::<String>();
    match (client.proof, &client.secret) {
        (Proof::Basic, Some(secret)) => {
            return request.basic_auth(encoded(&client.id), Some(encoded(secret)));
        }
        (Proof::Post, Some(secret)) => form.push(("client_secret", secret.clone())),
        (Proof::None, _) | (_, None) => {}
    }
    form.push(("client_id", client.id.clone()));
    request
}

fn filled(request: reqwest::RequestBuilder, form: Vec<(&str, String)>) -> reqwest::RequestBuilder {
    let body = Serializer::new(String::new()).extend_pairs(form).finish();
    request
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
}

pub(crate) async fn send(
    net: &Net,
    request: reqwest::RequestBuilder,
    form: Vec<(&str, String)>,
) -> Result<Tokens, Refusal> {
    let answer = net.send(filled(request, form), LARGEST_ANSWER).await?;
    let said: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
    if !answer.ok() || said["error"].is_string() {
        return Err(refusal(&answer, &said));
    }
    granted(&said, now()).ok_or_else(|| {
        Refusal::Other(Error::SignIn(
            "the sign-in server sent no usable token".to_string(),
        ))
    })
}

fn refusal(answer: &Answer, said: &Value) -> Refusal {
    let busy = answer.status >= 500 || answer.status == 429;
    match said["error"].as_str() {
        Some("invalid_grant") => Refusal::Grant,
        Some("invalid_client" | "unauthorized_client") => Refusal::Client,
        Some("temporarily_unavailable" | "server_error" | "slow_down") => busy_error(answer),
        _ if busy => busy_error(answer),
        _ => Refusal::Other(Error::SignIn(reason(said, answer.status))),
    }
}

fn busy_error(answer: &Answer) -> Refusal {
    Refusal::Other(Error::Busy {
        status: answer.status,
        retry_after: None,
    })
}

pub(crate) fn reason(said: &Value, status: u16) -> String {
    let words: Vec<&str> = ["error", "error_description"]
        .iter()
        .filter_map(|name| said[*name].as_str())
        .collect();
    if words.is_empty() {
        return format!("the sign-in server answered HTTP {status}");
    }
    shorten(&words.join(": "), LONGEST_REASON)
}

fn granted(said: &Value, now: u64) -> Option<Tokens> {
    let text = |name: &str| said[name].as_str().filter(|t| !t.is_empty());
    let access = text("access_token")?.to_string();
    if text("token_type").is_some_and(|kind| !kind.eq_ignore_ascii_case("bearer")) {
        return None;
    }
    let lifetime = said["expires_in"]
        .as_u64()
        .or_else(|| said["expires_in"].as_f64().map(|s| s.max(0.0) as u64))
        .or_else(|| text("expires_in")?.parse().ok());
    Some(Tokens {
        access,
        refresh: text("refresh_token").map(String::from),
        scopes: text("scope").map(|s| s.split_whitespace().map(String::from).collect()),
        ends_at: lifetime.map(|s| now.saturating_add(s)),
        renew_at: lifetime.map(|s| now.saturating_add(s - LONGEST_HEAD_START.min(s / 4))),
    })
}

pub(crate) async fn register(
    net: &Net,
    server: &SignInServer,
    register: &str,
    identity: &Identity,
    scopes: &[String],
) -> Result<Registered> {
    let url = net.handed_url(register)?;
    let public = server.takes_public_clients();
    let method = match (public, server.proof(None)) {
        (true, _) => "none",
        (false, Proof::Post) => "client_secret_post",
        (false, Proof::Basic | Proof::None) => "client_secret_basic",
    };
    let mut app = identity.describe();
    app["token_endpoint_auth_method"] = json!(method);
    if !scopes.is_empty() {
        app["scope"] = json!(scopes.join(" "));
    }
    let request = net
        .client_for(&url)
        .post(url)
        .header("accept", "application/json")
        .json(&app);
    let answer = net.send(request, LARGEST_ANSWER).await?;
    let said: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
    let id = said["client_id"].as_str().filter(|id| !id.is_empty());
    let (true, Some(id)) = (answer.ok(), id) else {
        return Err(match answer.status {
            404 | 405 => Error::ClientNeeded {
                issuer: server.issuer.clone(),
            },
            status => Error::SignIn(format!(
                "it won't register Corra: {}",
                reason(&said, status)
            )),
        });
    };
    let secret = said["client_secret"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(String::from);
    let named = said["token_endpoint_auth_method"].as_str();
    Ok(Registered {
        id: id.to_string(),
        proof: match secret {
            Some(_) if named != Some("none") => server.proof(named.or(Some(method))),
            _ => Proof::None,
        },
        secret,
        source: Source::Registration,
        ends_at: said["client_secret_expires_at"]
            .as_u64()
            .filter(|at| *at > 0),
    })
}

pub(crate) fn assertion_form(assertion: String) -> [(&'static str, String); 2] {
    let kind = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";
    [
        ("client_assertion_type", kind.to_string()),
        ("client_assertion", assertion),
    ]
}

pub(crate) async fn revoke(net: &Net, place: &str, client: &Registered, token: &str) -> Result<()> {
    let url = net.handed_url(place)?;
    let mut form = vec![("token", token.to_string())];
    let request = prove(net.client_for(&url).post(url), &mut form, client);
    net.send(filled(request, form), LARGEST_ANSWER)
        .await
        .map(|_| ())
}

pub(crate) fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_answers_are_read_the_ways_servers_send_them() {
        let read = |said: Value| granted(&said, 1_000).map(|t| (t.renew_at, t.ends_at, t.scopes));
        assert_eq!(
            read(json!({"access_token": "a", "token_type": "bearer", "expires_in": 3600})),
            Some((Some(4_540), Some(4_600), None))
        );
        assert_eq!(
            read(json!({"access_token": "a", "expires_in": "40", "scope": "read write"})),
            Some((
                Some(1_030),
                Some(1_040),
                Some(vec!["read".into(), "write".into()])
            ))
        );
        assert_eq!(read(json!({"access_token": "a"})), Some((None, None, None)));
        assert_eq!(read(json!({"access_token": ""})), None);
        assert_eq!(
            read(json!({"access_token": "a", "token_type": "DPoP"})),
            None
        );
    }
}
