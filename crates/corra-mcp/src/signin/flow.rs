use std::fmt;

use aws_lc_rs::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use url::Url;

use super::credentials::{Credentials, add};
use super::discovery::{self, Found, SignInServer};
use super::grant::{self, Refusal, encode};
use super::{Auth, Identity, Login, Proof, Registered, Source, now, random};
use crate::error::{Error, Result};
use crate::net::bare;

const PENDING_LIFETIME: u64 = 600;

#[derive(Debug, Clone, PartialEq)]
pub struct SignInOffer {
    pub named: bool,
    pub issuer: String,
    pub scopes: Vec<String>,
    pub way: Way,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Ready,
    PastedClient,
}

#[derive(Debug, Clone)]
pub struct SignIn {
    pub url: String,
    pub pending: PendingSignIn,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PendingSignIn {
    server: String,
    state: String,
    verifier: String,
    made_at: u64,
    issuer_must_answer: bool,
    login: Login,
}

impl PendingSignIn {
    pub fn state(&self) -> &str {
        &self.state
    }

    pub fn expired(&self) -> bool {
        now() > self.made_at.saturating_add(PENDING_LIFETIME)
    }
}

impl fmt::Debug for PendingSignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingSignIn")
            .field("issuer", &self.login.issuer)
            .field("expired", &self.expired())
            .finish_non_exhaustive()
    }
}

impl Credentials {
    pub(crate) async fn offer(&self, identity: &Identity) -> Result<SignInOffer> {
        let (found, scopes, login) = self.look(identity).await?;
        let ready = identity.client.is_some()
            || (found.server.takes_documents && identity.document.is_some())
            || reusable(login.as_ref(), &found.server, identity).is_some()
            || found.server.register.is_some();
        Ok(SignInOffer {
            named: found.named,
            issuer: found.server.issuer,
            scopes,
            way: if ready { Way::Ready } else { Way::PastedClient },
        })
    }

    pub(crate) async fn start(&self, identity: &Identity) -> Result<SignIn> {
        let (found, scopes, before) = self.look(identity).await?;
        let authorize = found.server.authorize.clone().ok_or(Error::NoSignIn)?;
        let client = self
            .introduce(&found.server, identity, &scopes, before.as_ref())
            .await?;
        let login = Login {
            issuer: found.server.issuer.clone(),
            resource: found.resource,
            scopes,
            client,
            redirect: identity.redirect.clone(),
            token_url: found.server.token.clone(),
            revoke_url: found.server.revoke.clone(),
            tokens: None,
        };
        if before.is_none_or(|login| !login.signed_in()) {
            self.keep(&mut *self.held().await?, login.clone()).await;
        }
        let (state, verifier) = (random()?, random()?);
        let mut url = self.net.handed_url(&authorize)?;
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("response_type", "code")
                .append_pair("client_id", &login.client.id)
                .append_pair("redirect_uri", &login.redirect)
                .append_pair("state", &state)
                .append_pair(
                    "code_challenge",
                    &encode(digest(&SHA256, verifier.as_bytes()).as_ref()),
                )
                .append_pair("code_challenge_method", "S256")
                .append_pair("resource", &login.resource);
            if !login.scopes.is_empty() {
                query.append_pair("scope", &login.scopes.join(" "));
            }
            let google = is_google(&login.issuer);
            if google {
                query.append_pair("access_type", "offline");
            }
            if google || login.scopes.iter().any(|s| s == "offline_access") {
                query.append_pair("prompt", "consent");
            }
        }
        Ok(SignIn {
            url: url.to_string(),
            pending: PendingSignIn {
                server: self.server.to_string(),
                state,
                verifier,
                made_at: now(),
                issuer_must_answer: found.server.names_itself
                    || !related(&found.server.issuer, &authorize),
                login,
            },
        })
    }

    pub(crate) async fn finish(&self, pending: PendingSignIn, callback: &str) -> Result<()> {
        let code = checked_code(&pending, callback)?;
        if pending.server != self.server.as_str() {
            return Err(failed("it was for another server"));
        }
        let mut login = pending.login;
        let form = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code),
            ("redirect_uri", login.redirect.clone()),
            ("code_verifier", pending.verifier),
            ("resource", login.resource.clone()),
        ];
        let granted = grant::tokens(&self.net, &login.token_url, &login.client, form).await;
        let mut held = self.held().await?;
        match granted {
            Ok(mut tokens) => {
                tokens.scopes = tokens.scopes.or_else(|| Some(login.scopes.clone()));
                login.tokens = Some(tokens);
                self.keep(&mut held, login).await;
                Ok(())
            }
            Err(Refusal::Client) => {
                if let Some(mut login) = held.login.clone().filter(|login| !login.signed_in()) {
                    login.client.ends_at = Some(0);
                    self.keep(&mut held, login).await;
                }
                Err(Refusal::Client.into_error())
            }
            Err(refusal) => Err(refusal.into_error()),
        }
    }

    async fn look(&self, identity: &Identity) -> Result<(Found, Vec<String>, Option<Login>)> {
        if !matches!(self.auth, Auth::SignIn(_)) {
            return Err(Error::Settings(
                "this server is set up without a sign-in".to_string(),
            ));
        }
        check(identity)?;
        let challenge = self.challenge_or_ask().await?;
        let found = discovery::find(&self.net, &self.server, &challenge).await?;
        let login = self.held().await?.login.clone();
        let mut scopes = login
            .iter()
            .filter(|login| login.issuer == found.server.issuer)
            .flat_map(|login| login.scopes.clone())
            .collect();
        add(
            &mut scopes,
            if challenge.scopes.is_empty() {
                &found.scopes
            } else {
                &challenge.scopes
            },
        );
        if found.server.gives_offline_access && !scopes.is_empty() {
            add(&mut scopes, &["offline_access".to_string()]);
        }
        Ok((found, scopes, login))
    }

    async fn introduce(
        &self,
        server: &SignInServer,
        identity: &Identity,
        scopes: &[String],
        before: Option<&Login>,
    ) -> Result<Registered> {
        if let Some(pasted) = &identity.client {
            let elsewhere = before.is_some_and(|login| {
                login.client.source == Source::Pasted
                    && login.client.id == pasted.id
                    && login.issuer != server.issuer
            });
            if elsewhere {
                return Err(failed(&format!(
                    "the server now signs in at {}, where this client ID isn't from",
                    bare(&server.issuer)
                )));
            }
            return Ok(Registered {
                id: pasted.id.clone(),
                proof: match pasted.secret {
                    Some(_) => server.proof(None),
                    None => Proof::None,
                },
                secret: pasted.secret.clone(),
                source: Source::Pasted,
                ends_at: None,
            });
        }
        if let Some(document) = &identity.document
            && server.takes_documents
        {
            return Ok(Registered {
                id: document.clone(),
                secret: None,
                proof: Proof::None,
                source: Source::Document,
                ends_at: None,
            });
        }
        if let Some(client) = reusable(before, server, identity) {
            return Ok(client);
        }
        let Some(register) = &server.register else {
            return Err(Error::ClientNeeded {
                issuer: server.issuer.clone(),
            });
        };
        grant::register(&self.net, server, register, identity, scopes).await
    }
}

fn reusable(
    before: Option<&Login>,
    server: &SignInServer,
    identity: &Identity,
) -> Option<Registered> {
    before
        .filter(|login| login.issuer == server.issuer && login.redirect == identity.redirect)
        .map(|login| &login.client)
        .filter(|client| client.source == Source::Registration)
        .filter(|client| client.ends_at.is_none_or(|at| now() < at))
        .cloned()
}

fn check(identity: &Identity) -> Result<()> {
    let redirect = Url::parse(&identity.redirect).ok();
    let safe = redirect.is_some_and(|url| {
        url.scheme() == "https"
            || (url.scheme() == "http"
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
    });
    if !safe {
        return Err(Error::Settings(
            "the address to come back to must be https or on this computer".to_string(),
        ));
    }
    let document = identity.document.as_deref().map(Url::parse);
    let usable = document.is_none_or(|url| {
        url.is_ok_and(|url| {
            url.scheme() == "https"
                && url.path() != "/"
                && url.fragment().is_none()
                && url.username().is_empty()
        })
    });
    if !usable {
        return Err(Error::Settings(
            "the address of Corra's client document must be https and have a path".to_string(),
        ));
    }
    Ok(())
}

fn related(issuer: &str, authorize: &str) -> bool {
    let host = |address: &str| {
        Url::parse(address)
            .ok()
            .and_then(|url| url.host_str().map(String::from))
    };
    let (Some(a), Some(b)) = (host(issuer), host(authorize)) else {
        return false;
    };
    a == b || a.ends_with(&format!(".{b}")) || b.ends_with(&format!(".{a}"))
}

fn is_google(issuer: &str) -> bool {
    Url::parse(issuer).is_ok_and(|url| url.host_str() == Some("accounts.google.com"))
}

fn failed(why: &str) -> Error {
    Error::SignIn(why.to_string())
}

fn why_not(code: &str, description: Option<&str>) -> String {
    let words = match code {
        "access_denied" => "it wasn't allowed on the sign-in page",
        "login_required" | "interaction_required" | "consent_required" => {
            "nobody finished the sign-in page"
        }
        "invalid_scope" => "the sign-in server doesn't give the permissions this server needs",
        "unauthorized_client" => "the sign-in server doesn't let Corra in",
        "temporarily_unavailable" => "the sign-in server is too busy right now",
        "server_error" => "the sign-in server broke",
        _ => {
            let said = serde_json::json!({ "error": code, "error_description": description });
            return grant::reason(&said, 400);
        }
    };
    let said = description.map(|said| said.trim().trim_end_matches('.'));
    let Some(said) = said.filter(|said| !said.is_empty()) else {
        return words.to_string();
    };
    let said = serde_json::json!({ "error_description": said });
    format!("{words}: {}", grant::reason(&said, 400))
}

fn checked_code(pending: &PendingSignIn, callback: &str) -> Result<String> {
    let query = callback
        .split_once('?')
        .map_or(callback, |(_, query)| query);
    let query = query.split('#').next().unwrap_or_default();
    let said = url::form_urlencoded::parse(query.as_bytes());
    let mut state = None;
    let mut issuer = None;
    let mut code = None;
    let mut error = None;
    let mut description = None;
    for (name, value) in said {
        let place = match name.as_ref() {
            "state" => &mut state,
            "iss" => &mut issuer,
            "code" => &mut code,
            "error" => &mut error,
            "error_description" => &mut description,
            _ => continue,
        };
        if place.replace(value.into_owned()).is_some() {
            return Err(failed("the answer repeats itself"));
        }
    }
    let same_state = state.is_some_and(|state| {
        aws_lc_rs::constant_time::verify_slices_are_equal(
            state.as_bytes(),
            pending.state.as_bytes(),
        )
        .is_ok()
    });
    if !same_state {
        return Err(failed("the answer belongs to another sign-in"));
    }
    if pending.expired() {
        return Err(failed("it took longer than ten minutes"));
    }
    match issuer {
        Some(issuer) if issuer != pending.login.issuer => {
            return Err(failed("the answer came from another sign-in server"));
        }
        None if pending.issuer_must_answer => {
            return Err(failed("the answer doesn't say which server sent it"));
        }
        Some(_) | None => {}
    }
    if let Some(error) = error {
        return Err(Error::SignIn(why_not(&error, description.as_deref())));
    }
    code.ok_or_else(|| failed("the answer has no code"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(issuer_must_answer: bool) -> PendingSignIn {
        PendingSignIn {
            server: "https://mcp.example.com/mcp".into(),
            state: "the-state".into(),
            verifier: "v".into(),
            made_at: now(),
            issuer_must_answer,
            login: Login {
                issuer: "https://auth.example.com".into(),
                resource: "https://mcp.example.com/mcp".into(),
                scopes: vec![],
                client: Registered {
                    id: "c".into(),
                    secret: None,
                    proof: Proof::None,
                    source: Source::Registration,
                    ends_at: None,
                },
                redirect: "https://hub.example.com/back".into(),
                token_url: "https://auth.example.com/token".into(),
                revoke_url: None,
                tokens: None,
            },
        }
    }

    #[test]
    fn a_code_is_only_taken_from_the_sign_in_it_belongs_to() {
        let good = "https://hub.example.com/back?code=abc&state=the-state&iss=https%3A%2F%2Fauth.example.com";
        assert_eq!(checked_code(&pending(true), good).unwrap(), "abc");
        assert_eq!(
            checked_code(&pending(false), "code=abc&state=the-state").unwrap(),
            "abc"
        );
        for (must, answer) in [
            (false, "code=abc"),
            (false, "code=abc&state=other"),
            (false, "code=abc&state=the-state&state=the-state"),
            (false, "code=abc&state=the-state&iss=https://evil.example"),
            (
                false,
                "code=abc&state=the-state&iss=https://auth.example.com/",
            ),
            (true, "code=abc&state=the-state"),
            (false, "state=the-state"),
            (false, "error=access_denied&state=the-state"),
        ] {
            assert!(
                checked_code(&pending(must), answer).is_err(),
                "{must} {answer}"
            );
        }
        let old = PendingSignIn {
            made_at: now() - PENDING_LIFETIME - 1,
            ..pending(false)
        };
        assert!(checked_code(&old, "code=abc&state=the-state").is_err());
    }

    #[test]
    fn what_an_unproven_server_says_went_wrong_is_never_repeated() {
        let answer = "error=x&error_description=call+555&state=the-state&iss=https://evil.example";
        let error = checked_code(&pending(false), answer).unwrap_err();
        assert!(!error.to_string().contains("555"));
    }

    #[test]
    fn a_page_on_an_unrelated_host_has_to_name_its_server() {
        assert!(related("https://mcp.slack.com", "https://slack.com/oauth"));
        assert!(related("https://a.com", "https://login.a.com/x"));
        assert!(!related(
            "https://evil.example",
            "https://honest.example/authorize"
        ));
        assert!(!related("https://evila.com", "https://a.com/authorize"));
    }
}
