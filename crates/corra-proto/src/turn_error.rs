use crate::{AgentKind, Event, HarnessInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    SignIn,
    TooLong,
    UsageLimit,
    RateLimited,
    Overloaded,
    ServerError,
    Network,
}

const WORDS: &[(Cause, &[&str])] = &[
    (
        Cause::SignIn,
        &[
            "authentication_error",
            "authentication_failed",
            "invalid api key",
            "invalid_api_key",
            "incorrect api key",
            "api key not valid",
            "invalid x-api-key",
            "token has expired",
            "token expired",
            "token_expired",
            "token has been expired",
            "token has been revoked",
            "oauth token revoked",
            "invalid bearer token",
            "could not be refreshed",
            "invalid_grant",
            "unauthenticated",
            "unauthorized",
            "please run /login",
            "not logged in",
        ],
    ),
    (
        Cause::TooLong,
        &[
            "prompt is too long",
            "context_length_exceeded",
            "context window",
            "context length",
            "maximum context",
            "exceed context limit",
            "input is too long",
            "exceeds the maximum number of tokens",
        ],
    ),
    (
        Cause::UsageLimit,
        &[
            "usage limit",
            "usage_limit",
            "hit your limit",
            "hour limit",
            "weekly limit",
            "quota",
            "resource_exhausted",
            "exhausted your capacity",
        ],
    ),
    (
        Cause::RateLimited,
        &["rate_limit", "rate limit", "too many requests", "slow_down"],
    ),
    (Cause::Overloaded, &["overloaded"]),
    (
        Cause::ServerError,
        &[
            "internal server error",
            "internal_error",
            "api_error",
            "server_error",
            "server error",
            "bad gateway",
            "service unavailable",
            "gateway timeout",
        ],
    ),
    (
        Cause::Network,
        &[
            "connection error",
            "econnreset",
            "econnrefused",
            "etimedout",
            "enotfound",
            "eai_again",
            "getaddrinfo",
            "fetch failed",
            "socket hang up",
            "network error",
            "network is unreachable",
            "dns error",
            "error sending request",
            "connection refused",
            "connection reset",
            "stream disconnected",
            "request timed out",
        ],
    ),
];

const STATUS_AFTER: &[&str] = &["api error", "status", "code", "error", "http"];

fn status(lower: &str) -> Option<u16> {
    let bytes = lower.as_bytes();
    (0..bytes.len().saturating_sub(2)).find_map(|i| {
        let digits = &bytes[i..i + 3];
        let standalone = digits.iter().all(u8::is_ascii_digit)
            && matches!(digits[0], b'4' | b'5')
            && (i == 0 || !bytes[i - 1].is_ascii_digit())
            && bytes.get(i + 3).is_none_or(|b| !b.is_ascii_digit());
        if !standalone {
            return None;
        }
        let before = lower[..i].trim_end_matches([' ', ':', '(', '=', '[']);
        STATUS_AFTER
            .iter()
            .any(|w| before.ends_with(w))
            .then(|| lower[i..i + 3].parse().ok())
            .flatten()
    })
}

fn cause(lower: &str, code: Option<u16>) -> Option<Cause> {
    WORDS
        .iter()
        .find(|(_, words)| words.iter().any(|w| lower.contains(w)))
        .map(|(c, _)| *c)
        .or_else(|| match code? {
            401 => Some(Cause::SignIn),
            413 => Some(Cause::TooLong),
            429 => Some(Cause::RateLimited),
            529 => Some(Cause::Overloaded),
            500 | 502 | 503 | 504 => Some(Cause::ServerError),
            _ => None,
        })
}

fn capitalized(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

impl Event {
    pub fn explain(&mut self, agent: AgentKind) {
        if let Event::TurnCompleted {
            error: Some(raw),
            summary: said,
            ..
        } = self
        {
            *said = summary(&agent.harness(), raw);
        }
    }
}

pub fn summary(harness: &HarnessInfo, raw: &str) -> Option<String> {
    let lower = raw.to_lowercase();
    let code = status(&lower);
    let p = match harness.model_provider.as_str() {
        "" => "the model's provider",
        named => named,
    };
    let c = code.map(|c| format!(" ({c})")).unwrap_or_default();
    let name = &harness.name;
    Some(match cause(&lower, code)? {
        Cause::SignIn => {
            format!(
                "{name}'s sign-in has expired or isn't valid. Sign in again in Settings → Agents."
            )
        }
        Cause::TooLong => {
            "The conversation is too long for the model. Compact it or start a new thread.".into()
        }
        Cause::UsageLimit => format!("You've hit {name}'s usage limit. Try again once it resets."),
        Cause::RateLimited => format!(
            "{} is getting too many requests from this account{c}. Try again in a minute.",
            capitalized(p)
        ),
        Cause::Overloaded => format!(
            "{} is overloaded right now{c}. Try again in a minute.",
            capitalized(p)
        ),
        Cause::ServerError => format!(
            "{} had a server error{c}. Try again in a minute.",
            capitalized(p)
        ),
        Cause::Network => format!("Couldn't reach {p}. Check the machine's network and try again."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use AgentKind::*;

    fn says(agent: AgentKind, raw: &str) -> String {
        summary(&agent.harness(), raw).unwrap_or_else(|| format!("(raw) {raw}"))
    }

    #[test]
    fn claude_code_api_errors_read_as_one_plain_sentence() {
        assert_eq!(
            says(
                Claude,
                r#"API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"},"request_id":"req_011CV"}"#
            ),
            "Anthropic is overloaded right now (529). Try again in a minute."
        );
        assert_eq!(
            says(
                Claude,
                r#"API Error: 429 {"type":"error","error":{"type":"rate_limit_error","message":"This request would exceed your account's rate limit. Please try again later."}}"#
            ),
            "Anthropic is getting too many requests from this account (429). Try again in a minute."
        );
        assert_eq!(
            says(
                Claude,
                r#"API Error: 401 {"type":"error","error":{"type":"authentication_error","message":"OAuth token has expired. Please obtain a new token or refresh your existing token."}}"#
            ),
            "Claude Code's sign-in has expired or isn't valid. Sign in again in Settings → Agents."
        );
        assert_eq!(
            says(Claude, "Invalid API key · Please run /login"),
            "Claude Code's sign-in has expired or isn't valid. Sign in again in Settings → Agents."
        );
        assert_eq!(
            says(
                Claude,
                r#"API Error: 400 {"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 215000 tokens > 200000 maximum"}}"#
            ),
            "The conversation is too long for the model. Compact it or start a new thread."
        );
        assert_eq!(
            says(
                Claude,
                r#"API Error: 500 {"type":"error","error":{"type":"api_error","message":"Internal server error"}}"#
            ),
            "Anthropic had a server error (500). Try again in a minute."
        );
        assert_eq!(
            says(Claude, "API Error: Connection error."),
            "Couldn't reach Anthropic. Check the machine's network and try again."
        );
        assert_eq!(
            says(Claude, "Claude AI usage limit reached|1765900800"),
            "You've hit Claude Code's usage limit. Try again once it resets."
        );
    }

    #[test]
    fn codex_antigravity_and_opencode_errors_name_their_provider() {
        assert_eq!(
            says(
                Codex,
                "You've hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro) or try again in 2 days 3 hours."
            ),
            "You've hit Codex's usage limit. Try again once it resets."
        );
        assert_eq!(
            says(
                Codex,
                "stream disconnected before completion: error sending request for url (https://chatgpt.com/backend-api/codex/responses)"
            ),
            "Couldn't reach OpenAI. Check the machine's network and try again."
        );
        assert_eq!(
            says(
                Codex,
                "unexpected status 401 Unauthorized: Provided authentication token is expired. Please try signing in again."
            ),
            "Codex's sign-in has expired or isn't valid. Sign in again in Settings → Agents."
        );
        assert_eq!(
            says(Codex, "unexpected status 502 Bad Gateway: upstream"),
            "OpenAI had a server error (502). Try again in a minute."
        );
        assert_eq!(
            says(
                Codex,
                "Your input exceeds the context window of this model. Please adjust your input and try again."
            ),
            "The conversation is too long for the model. Compact it or start a new thread."
        );
        assert_eq!(
            says(
                Antigravity,
                "RESOURCE_EXHAUSTED (code 429): Individual quota reached. Resets in 40s."
            ),
            "You've hit Antigravity's usage limit. Try again once it resets."
        );
        assert_eq!(
            says(
                Antigravity,
                r#"[API Error: got status: 503 Service Unavailable. {"error":{"code":503,"message":"The model is overloaded. Please try again later.","status":"UNAVAILABLE"}}]"#
            ),
            "Google is overloaded right now (503). Try again in a minute."
        );
        assert_eq!(
            says(Opencode, "AI_APICallError: Overloaded"),
            "The model's provider is overloaded right now. Try again in a minute."
        );
        assert_eq!(
            says(Opencode, "fetch failed"),
            "Couldn't reach the model's provider. Check the machine's network and try again."
        );
    }

    #[test]
    fn unknown_errors_and_stray_numbers_stay_raw() {
        assert_eq!(
            summary(&Claude.harness(), "API Error: Request was aborted."),
            None
        );
        assert_eq!(
            summary(
                &Claude.harness(),
                "The machine stopped before the turn ended."
            ),
            None
        );
        assert_eq!(
            summary(&Codex.harness(), "exit status 1 at line 500 of build.log"),
            None
        );
        assert_eq!(
            summary(
                &Claude.harness(),
                "Your credit balance is too low to access the Anthropic API."
            ),
            None
        );
        assert_eq!(
            says(Claude, "API Error: 503 upstream connect error"),
            "Anthropic had a server error (503). Try again in a minute."
        );
    }
}
