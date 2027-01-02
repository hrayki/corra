mod challenge;
mod credentials;
mod discovery;
mod flow;
mod grant;
mod machine;

use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

pub(crate) use challenge::Challenge;
pub(crate) use credentials::{Credentials, Keys};
pub use flow::{PendingSignIn, SignIn, SignInOffer, Way};
pub use machine::{Machine, MachineKey, SigningKey};

#[derive(Clone, Default)]
pub enum Auth {
    #[default]
    None,
    Headers(Vec<(String, String)>),
    SignIn(Arc<dyn LoginStore>),
    Machine(Machine),
}

impl Auth {
    pub fn token(token: &str) -> Auth {
        let bearer = format!("Bearer {}", token.trim());
        Auth::Headers(vec![("authorization".to_string(), bearer)])
    }
}

impl fmt::Debug for Auth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Auth::None => "None",
            Auth::Headers(_) => "Headers",
            Auth::SignIn(_) => "SignIn",
            Auth::Machine(_) => "Machine",
        })
    }
}

#[async_trait]
pub trait LoginStore: Send + Sync + 'static {
    async fn load(&self) -> Result<Option<Login>, String>;
    async fn save(&self, login: &Login) -> Result<(), String>;
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Login {
    pub(crate) issuer: String,
    pub(crate) resource: String,
    pub(crate) scopes: Vec<String>,
    pub(crate) client: Registered,
    pub(crate) redirect: String,
    pub(crate) token_url: String,
    pub(crate) revoke_url: Option<String>,
    pub(crate) tokens: Option<Tokens>,
}

impl Login {
    pub fn signed_in(&self) -> bool {
        self.tokens.is_some()
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    pub fn scopes(&self) -> &[String] {
        let granted = self.tokens.as_ref().and_then(|t| t.scopes.as_ref());
        granted.unwrap_or(&self.scopes)
    }
}

impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Login")
            .field("issuer", &self.issuer)
            .field("scopes", &self.scopes())
            .field("signed_in", &self.signed_in())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Tokens {
    pub(crate) access: String,
    pub(crate) refresh: Option<String>,
    pub(crate) scopes: Option<Vec<String>>,
    pub(crate) renew_at: Option<u64>,
    pub(crate) ends_at: Option<u64>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Registered {
    pub(crate) id: String,
    pub(crate) secret: Option<String>,
    pub(crate) proof: Proof,
    pub(crate) source: Source,
    pub(crate) ends_at: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Proof {
    None,
    Basic,
    Post,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Source {
    Pasted,
    Document,
    Registration,
}

#[derive(Debug, Clone)]
pub struct Identity {
    pub name: String,
    pub redirect: String,
    pub home: Option<String>,
    pub document: Option<String>,
    pub client: Option<PastedClient>,
}

#[derive(Clone)]
pub struct PastedClient {
    pub id: String,
    pub secret: Option<String>,
}

impl fmt::Debug for PastedClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PastedClient")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Identity {
    pub fn document_json(&self) -> Value {
        let mut document = self.describe();
        if let Some(address) = &self.document {
            document["client_id"] = json!(address);
        }
        document["token_endpoint_auth_method"] = json!("none");
        document
    }

    pub(crate) fn describe(&self) -> Value {
        let at_home = Url::parse(&self.redirect).is_ok_and(|url| {
            url.scheme() != "https"
                || matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        });
        let mut document = json!({
            "client_name": self.name,
            "redirect_uris": [self.redirect],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "application_type": if at_home { "native" } else { "web" },
        });
        if let Some(home) = &self.home {
            document["client_uri"] = json!(home);
        }
        document
    }
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(crate) fn random() -> crate::error::Result<String> {
    use base64::Engine;
    let mut bytes = [0u8; 32];
    aws_lc_rs::rand::fill(&mut bytes)
        .map_err(|_| crate::error::Error::SignIn("no randomness".to_string()))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}
