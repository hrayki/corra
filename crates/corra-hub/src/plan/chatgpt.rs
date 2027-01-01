use reqwest::StatusCode;
use serde_json::Value;

use super::service::{Ask, Body, text};
use super::{EXPIRED_CODE, PollStep, reason};

pub const ISSUER: &str = "https://auth.openai.com";
pub const BACKEND: &str = "https://chatgpt.com/backend-api";
pub const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

pub(crate) fn polled(status: StatusCode, answer: &Value) -> PollStep {
    if status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND {
        return PollStep::Pending;
    }
    if !status.is_success() {
        return pending_or_failed(answer, status);
    }
    match (
        text(answer, "authorization_code"),
        text(answer, "code_verifier"),
    ) {
        (Some(code), Some(verifier)) => PollStep::Exchange { code, verifier },
        _ => PollStep::Failed("ChatGPT sent an answer Corra couldn't read.".into()),
    }
}

pub fn exchange(issuer: &str, code: &str, verifier: &str) -> Ask {
    Ask {
        url: format!("{issuer}/oauth/token"),
        body: Body::Form(vec![
            ("grant_type", "authorization_code".into()),
            ("code", code.into()),
            ("redirect_uri", format!("{issuer}/deviceauth/callback")),
            ("client_id", CLIENT_ID.into()),
            ("code_verifier", verifier.into()),
        ]),
    }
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
