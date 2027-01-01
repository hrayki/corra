use std::time::Duration;

use corra_proto::AgentKind;
use reqwest::StatusCode;
use serde_json::{Value, json};

use super::{PollStep, interval_of};

pub enum Body {
    Json(Value),
    Form(Vec<(&'static str, String)>),
}

pub struct Ask {
    pub url: String,
    pub body: Body,
}

pub struct Started {
    pub device: String,
    pub user_code: String,
    pub url: String,
    pub interval: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Service {
    Chatgpt,
    Grok,
}

pub fn text(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().filter(|s| !s.is_empty()).map(String::from)
}

impl Service {
    pub const ALL: [Service; 2] = [Service::Chatgpt, Service::Grok];

    pub fn of(agent: AgentKind) -> Option<Service> {
        Service::ALL.into_iter().find(|s| s.agent() == agent)
    }

    pub fn agent(self) -> AgentKind {
        match self {
            Service::Chatgpt => AgentKind::Codex,
            Service::Grok => AgentKind::Grok,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Service::Chatgpt => "ChatGPT",
            Service::Grok => "Grok",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Service::Chatgpt => crate::keys::CHATGPT_SIGN_IN,
            Service::Grok => crate::keys::GROK_SIGN_IN,
        }
    }

    pub fn addresses(self) -> [(&'static str, &'static str); 2] {
        match self {
            Service::Chatgpt => [
                ("CORRA_CHATGPT_ISSUER", super::chatgpt::ISSUER),
                ("CORRA_CHATGPT_BACKEND", super::chatgpt::BACKEND),
            ],
            Service::Grok => [
                ("CORRA_GROK_ISSUER", super::grok::ISSUER),
                ("CORRA_GROK_BACKEND", super::grok::BACKEND),
            ],
        }
    }

    pub fn names_an_account(self) -> bool {
        self == Service::Chatgpt
    }

    pub fn start(self, issuer: &str) -> Ask {
        match self {
            Service::Chatgpt => Ask {
                url: format!("{issuer}/api/accounts/deviceauth/usercode"),
                body: Body::Json(json!({ "client_id": super::chatgpt::CLIENT_ID })),
            },
            Service::Grok => super::grok::start(issuer),
        }
    }

    pub fn started(self, issuer: &str, answer: &Value) -> Option<Started> {
        match self {
            Service::Chatgpt => Some(Started {
                device: text(answer, "device_auth_id")?,
                user_code: text(answer, "user_code")?,
                url: format!("{issuer}/codex/device"),
                interval: interval_of(&answer["interval"]),
            }),
            Service::Grok => super::grok::started(issuer, answer),
        }
    }

    pub fn poll(self, issuer: &str, device: &str, user_code: &str) -> Ask {
        match self {
            Service::Chatgpt => Ask {
                url: format!("{issuer}/api/accounts/deviceauth/token"),
                body: Body::Json(json!({
                    "device_auth_id": device,
                    "user_code": user_code,
                })),
            },
            Service::Grok => super::grok::poll(issuer, device),
        }
    }

    pub(crate) fn polled(self, status: StatusCode, answer: &Value) -> PollStep {
        match self {
            Service::Chatgpt => super::chatgpt::polled(status, answer),
            Service::Grok => super::grok::polled(status, answer),
        }
    }

    pub fn refresh(self, issuer: &str, refresh_token: &str) -> Ask {
        let mut form = vec![
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", refresh_token.to_string()),
        ];
        let url = match self {
            Service::Chatgpt => {
                form.push(("client_id", super::chatgpt::CLIENT_ID.into()));
                form.push(("scope", "openid profile email".into()));
                format!("{issuer}/oauth/token")
            }
            Service::Grok => {
                form.push(("client_id", super::grok::CLIENT_ID.into()));
                format!("{issuer}/oauth2/token")
            }
        };
        Ask {
            url,
            body: Body::Form(form),
        }
    }
}
