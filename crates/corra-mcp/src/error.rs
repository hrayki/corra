use std::time::Duration;

use rmcp::model::ErrorData;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("the server needs a sign-in, or no longer takes the one it had")]
    SignInNeeded,
    #[error("the sign-in lacks a permission the server asks for: {}", .0.join(" "))]
    MoreScopes(Vec<String>),
    #[error("{issuer} only knows apps registered by hand, so it needs a client ID")]
    ClientNeeded { issuer: String },
    #[error("the server offers no way to sign in")]
    NoSignIn,
    #[error("signing in failed: {0}")]
    SignIn(String),
    #[error("the server refused this request")]
    Forbidden,
    #[error("the server can't be reached: {0}")]
    Unreachable(String),
    #[error("the server answered HTTP {status}")]
    Busy {
        status: u16,
        retry_after: Option<Duration>,
    },
    #[error("the server took too long")]
    TimedOut,
    #[error("the server sent more than Corra takes")]
    TooLarge,
    #[error("an address the server named isn't allowed: {0}")]
    Blocked(String),
    #[error("{message}")]
    Server {
        code: i32,
        message: String,
        data: Option<Value>,
    },
    #[error("the server cancelled the task")]
    Cancelled,
    #[error("the server's answer makes no sense: {0}")]
    Protocol(String),
    #[error("the sign-in couldn't be stored: {0}")]
    Store(String),
    #[error("these settings don't work: {0}")]
    Settings(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

pub(crate) const METHOD_NOT_FOUND: i32 = -32601;
pub(crate) const HEADER_MISMATCH: i32 = -32020;
pub(crate) const LINK_NEEDED: i32 = -32042;

const LONGEST_MESSAGE: usize = 2_000;

impl Error {
    pub(crate) fn from_server(error: ErrorData) -> Error {
        Error::Server {
            code: error.code.0,
            message: shorten(&error.message, LONGEST_MESSAGE),
            data: error.data,
        }
    }

    pub(crate) fn code(&self) -> Option<i32> {
        match self {
            Error::Server { code, .. } => Some(*code),
            Error::SignInNeeded
            | Error::MoreScopes(_)
            | Error::ClientNeeded { .. }
            | Error::NoSignIn
            | Error::SignIn(_)
            | Error::Forbidden
            | Error::Unreachable(_)
            | Error::Busy { .. }
            | Error::TimedOut
            | Error::TooLarge
            | Error::Blocked(_)
            | Error::Cancelled
            | Error::Protocol(_)
            | Error::Store(_)
            | Error::Settings(_) => None,
        }
    }
}

pub(crate) fn shorten(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.to_string();
    }
    let end = (0..=most).rev().find(|i| text.is_char_boundary(*i));
    format!("{}…", &text[..end.unwrap_or(0)])
}
