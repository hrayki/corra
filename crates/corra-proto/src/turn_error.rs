use crate::{AgentKind, Event, HarnessInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    SignIn,
    TooLong,
    NoCredit,
    UsageLimit,
    RateLimited,
    Overloaded,
    ServerError,
    Network,
}

const SHAPES: &[(Cause, &[&str])] = &[
    (
        Cause::TooLong,
        &[
            "prompt is too long",
            "input is too long for requested model",
            "context limit reached",
            "context_length_exceeded",
            "exceeds the context window of this model",
            "ran out of room in the model's context window",
            "exceeds the maximum number of tokens allowed",
            "request_too_large",
            "the input or output tokens must be reduced",
        ],
    ),
    (
        Cause::NoCredit,
        &[
            "insufficient_quota",
            "credit balance is too low",
            "insufficient balance",
        ],
    ),
    (
        Cause::UsageLimit,
        &[
            "usage limit reached",
            "you've hit your session limit",
            "you've hit your weekly limit",
            "you've hit your opus limit",
            "you've hit your sonnet limit",
            "you've hit your limit",
            "you've hit your usage limit",
            "limit reached · resets",
            "exhausted your capacity on this model",
            "you exceeded your current quota",
            "subscription_sharing_usage_limit_exceeded",
        ],
    ),
    (
        Cause::SignIn,
        &[
            "\"authentication_error\"",
            "authentication_failed",
            "please run /login",
            "invalid api key ·",
            "oauth token revoked",
            "oauth access token has expired",
            "oauth token has expired",
            "invalid authentication credentials",
            "oauth session expired",
            "login reached its time limit",
            "incorrect api key provided",
            "\"invalid_api_key\"",
            "api key not valid",
            "provided authentication token is expired",
        ],
    ),
    (
        Cause::Overloaded,
        &[
            "overloaded_error",
            "529 overloaded",
            "the model is overloaded",
            "is experiencing high load",
            "no capacity available for model",
            "model_capacity_exhausted",
            "selected model is at capacity",
            "experiencing high demand",
        ],
    ),
    (
        Cause::RateLimited,
        &[
            "rate_limit_error",
            "\"rate_limit_exceeded\"",
            "server is temporarily limiting requests",
            "request rejected (429)",
            "resource_exhausted",
            "before completion: too many requests",
            "rate limit reached for",
        ],
    ),
    (
        Cause::ServerError,
        &[
            "\"api_error\"",
            "\"server_error\"",
            "api error: 500 internal server error",
            "server error mid-response",
            "api error: no response from api",
            "an error occurred while processing your request",
        ],
    ),
    (
        Cause::Network,
        &[
            "api error: connection error",
            "api error (connection error",
            "api error: request timed out",
            "api error (request timed out",
            "connection lost before a response",
            "error sending request for url",
            "stream disconnected before completion",
            "unable to connect. is the computer able to access the url",
            "fetch failed",
            "econnreset",
            "econnrefused",
            "etimedout",
            "enotfound",
            "eai_again",
        ],
    ),
];

const CODE_AFTER: &[&str] = &[
    "api error: ",
    "api error (",
    "unexpected status ",
    "last status: ",
    "(code ",
    "\"code\":",
    "\"code\": ",
];

fn status(lower: &str) -> Option<u16> {
    CODE_AFTER.iter().find_map(|shape| {
        lower.match_indices(shape).find_map(|(at, _)| {
            let rest = &lower[at + shape.len()..];
            let digits = rest.get(..3)?;
            let alone = rest.as_bytes().get(3).is_none_or(|b| !b.is_ascii_digit());
            (alone && digits.bytes().all(|b| b.is_ascii_digit()))
                .then(|| digits.parse().ok())
                .flatten()
                .filter(|c| (400..600).contains(c))
        })
    })
}

fn cause(lower: &str, code: Option<u16>) -> Option<Cause> {
    SHAPES
        .iter()
        .find(|(_, shapes)| shapes.iter().any(|w| lower.contains(w)))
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

fn lowered(raw: &str) -> String {
    raw.to_lowercase().replace('\u{2019}', "'")
}

pub fn hits_a_limit(raw: &str) -> bool {
    let lower = lowered(raw);
    cause(&lower, status(&lower)) == Some(Cause::UsageLimit)
}

pub fn needs_sign_in(raw: &str) -> bool {
    let lower = lowered(raw);
    cause(&lower, status(&lower)) == Some(Cause::SignIn)
}

pub fn summary(harness: &HarnessInfo, raw: &str) -> Option<String> {
    let lower = lowered(raw);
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
                "{name}'s sign-in has expired or isn't valid. {}",
                harness.sign_in_again
            )
        }
        Cause::TooLong => {
            "The conversation is too long for the model. Compact it or start a new thread.".into()
        }
        Cause::NoCredit => format!(
            "The key for {p} has no credit left. Add some there, or use another key in Settings › Accounts."
        ),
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

    fn all_say(agent: AgentKind, raws: &[&str], said: &str) {
        for raw in raws {
            assert_eq!(says(agent, raw), said, "for {raw}");
        }
    }

    const SIGN_IN_CLAUDE: &str =
        "Claude Code's sign-in has expired or isn't valid. Sign in again in Settings › Accounts.";
    const TOO_LONG: &str =
        "The conversation is too long for the model. Compact it or start a new thread.";

    #[test]
    fn claude_code_errors_read_as_one_plain_sentence() {
        all_say(
            Claude,
            &[
                r#"API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"},"request_id":"req_011CV"}"#,
                r#"API Error: 529 {"type": "error","error":{"type":"overloaded_error","message":"Overloaded""}}"#,
            ],
            "Anthropic is overloaded right now (529). Try again in a minute.",
        );
        all_say(
            Claude,
            &[
                "API Error: Repeated 529 Overloaded errors",
                "Opus is experiencing high load",
            ],
            "Anthropic is overloaded right now. Try again in a minute.",
        );
        all_say(
            Claude,
            &[
                r#"API Error: 429 {"type":"error","error":{"type":"rate_limit_error","message":"This request would exceed your account's rate limit. Please try again later."}}"#,
            ],
            "Anthropic is getting too many requests from this account (429). Try again in a minute.",
        );
        all_say(
            Claude,
            &[
                "API Error: Server is temporarily limiting requests (not your usage limit) · Rate limited",
            ],
            "Anthropic is getting too many requests from this account. Try again in a minute.",
        );
        all_say(
            Claude,
            &[
                r#"API Error: 401 {"type":"error","error":{"type":"authentication_error","message":"OAuth token has expired. Please obtain a new token or refresh your existing token."}}"#,
                "Not logged in · Please run /login",
                "Invalid API key · Fix external API key",
                "OAuth token revoked · Please run /login",
                "Please run /login · API Error: 401 OAuth access token has expired",
                "Failed to authenticate. API Error: 401 OAuth access token has expired",
                "Failed to authenticate: OAuth session expired and could not be refreshed",
                "API Error: 401 Invalid authentication credentials",
            ],
            SIGN_IN_CLAUDE,
        );
        all_say(
            Claude,
            &[
                "You've hit your session limit · resets 3:45pm",
                "You've hit your weekly limit · resets Mon 12:00am",
                "You've hit your limit · resets 4pm (Asia/Kuala_Lumpur)",
                "5-hour limit reached · resets 6am (Asia/Seoul) · /upgrade to Max 20x or turn on /extra-usage",
                "Claude usage limit reached. Your limit will reset at 3pm (America/Santiago).",
                "Claude AI usage limit reached|1765900800",
                r#"{"type":"invalid_request_error","code":"subscription_sharing_usage_limit_exceeded"}"#,
            ],
            "You've hit Claude Code's usage limit. Try again once it resets.",
        );
        all_say(
            Claude,
            &[
                r#"API Error: 400 {"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 209375 tokens > 200000 maximum"}}"#,
                "Prompt is too long",
                "Context limit reached · /compact or /clear to continue",
            ],
            TOO_LONG,
        );
        all_say(
            Claude,
            &[
                r#"API Error: 500 {"type":"error","error":{"type":"api_error","message":"Internal server error"}}"#,
                "API Error: 500 Internal server error",
            ],
            "Anthropic had a server error (500). Try again in a minute.",
        );
        all_say(
            Claude,
            &[
                "API Error: Connection error.",
                "API Error: Request timed out.",
            ],
            "Couldn't reach Anthropic. Check the machine's network and try again.",
        );
    }

    #[test]
    fn codex_errors_name_openai() {
        all_say(
            Codex,
            &[
                "You\u{2019}ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again at 3:12 PM.",
                "You\u{2019}ve hit your usage limit. Try again later.",
                r#"{"message":"The ChatGPT user has reached their Subscription Sharing usage limit. Ask the user to try again after their usage limit resets or use an API key instead.","type":"invalid_request_error","param":null,"code":"subscription_sharing_usage_limit_exceeded"}"#,
            ],
            "You've hit Codex's usage limit. Try again once it resets.",
        );
        all_say(
            Codex,
            &[
                "exceeded retry limit, last status: 429 Too Many Requests, request id: d0e5aabb-6065-4d13-87e0-5486415b9bde",
            ],
            "OpenAI is getting too many requests from this account (429). Try again in a minute.",
        );
        all_say(
            Codex,
            &[
                "stream disconnected before completion: Too Many Requests",
                "stream disconnected before completion: Rate limit reached for gpt-5.2-codex in organization org-abc123 on tokens per min (TPM): Limit 500000, Used 455052, Requested 65637.\nPlease try again in 2.482s. Visit https://platform.openai.com/account/rate-limits to learn more.",
                "stream disconnected before completion: Rate limit reached for organization org-abc123 on requests per min (RPM): Limit 3000, Used 3000, Requested 1. Please try again in 20ms. Visit https://platform.openai.com/account/rate-limits to learn more.",
            ],
            "OpenAI is getting too many requests from this account. Try again in a minute.",
        );
        all_say(
            Codex,
            &[
                "exceeded retry limit, last status: 401 Unauthorized",
                "unexpected status 401 Unauthorized: Provided authentication token is expired. Please try signing in again.",
            ],
            "Codex's sign-in has expired or isn't valid. Sign in again in Settings › Accounts.",
        );
        all_say(
            Codex,
            &[
                "Codex ran out of room in the model's context window. Start a new thread or clear earlier history before retrying.",
                "stream disconnected before completion: Your input exceeds the context window of this model. Please adjust your input and try again.",
                "stream disconnected before completion: Request too large for gpt-5 in organization org-abc123 on tokens per min (TPM): Limit 30000, Requested 30237. The input or output tokens must be reduced in order to run successfully. Visit https://platform.openai.com/account/rate-limits to learn more.",
            ],
            TOO_LONG,
        );
        all_say(
            Codex,
            &[
                "Selected model is at capacity. Please try a different model.",
                "We\u{2019}re currently experiencing high demand, which may cause temporary errors.",
            ],
            "OpenAI is overloaded right now. Try again in a minute.",
        );
        all_say(
            Codex,
            &[
                "unexpected status 502 Bad Gateway: upstream connect error, url: https://chatgpt.com/backend-api/codex/responses",
            ],
            "OpenAI had a server error (502). Try again in a minute.",
        );
        all_say(
            Codex,
            &[
                "stream disconnected before completion: An error occurred while processing your request. You can retry your request, or contact us through our help center at help.openai.com if the error persists. Please include the request ID 0123456789abcdef-IAD in your message.",
            ],
            "OpenAI had a server error. Try again in a minute.",
        );
        all_say(
            Codex,
            &[
                "stream disconnected before completion: error sending request for url (https://chatgpt.com/backend-api/codex/responses)",
                "stream disconnected before completion: stream closed before response.completed",
            ],
            "Couldn't reach OpenAI. Check the machine's network and try again.",
        );
    }

    #[test]
    fn antigravity_and_opencode_errors_name_their_provider() {
        all_say(
            Antigravity,
            &[
                "RESOURCE_EXHAUSTED (code 429): You have exhausted your capacity on this model. Your quota will reset after 2s.",
            ],
            "You've hit Antigravity's usage limit. Try again once it resets.",
        );
        all_say(
            Antigravity,
            &[
                "model unreachable: RESOURCE_EXHAUSTED (code 429): Resource has been exhausted (e.g. check quota).: RESOURCE_EXHAUSTED (code 429): Resource has been exhausted (e.g. check quota).: model api cannot be reached",
            ],
            "Google is getting too many requests from this account (429). Try again in a minute.",
        );
        all_say(
            Antigravity,
            &[
                "agent executor error: model unreachable: UNAVAILABLE (code 503): No capacity available for model gemini-3.1-pro-high on the server: UNAVAILABLE (code 503): No capacity available for model gemini-3.1-pro-high on the server",
                r#"[API Error: got status: UNAVAILABLE. {"error":{"code":503,"message":"The model is overloaded. Please try again later.","status":"UNAVAILABLE"}}]"#,
            ],
            "Google is overloaded right now (503). Try again in a minute.",
        );
        all_say(
            Antigravity,
            &[
                r#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT"}}"#,
            ],
            "Antigravity's sign-in has expired or isn't valid. Sign in to it again on this machine, or check its Gemini API key in Settings › Accounts.",
        );
        all_say(
            Opencode,
            &["[AI_APICallError]: The model is overloaded. Please try again later."],
            "The model's provider is overloaded right now. Try again in a minute.",
        );
        all_say(
            Opencode,
            &[
                r#"[API Error: {"error":{"message":"{\n \"error\": {\n \"code\": 429,\n \"message\": \"You exceeded your current quota, please check your plan and billing details.\",\n \"status\": \"RESOURCE_EXHAUSTED\"\n }\n}\n","code":429,"status":"Too Many Requests"}}]"#,
            ],
            "You've hit OpenCode's usage limit. Try again once it resets.",
        );
        all_say(
            Opencode,
            &[
                r#"[API Error: {"error":{"message":"You exceeded your current quota, please check your plan and billing details.","type":"insufficient_quota"}}]"#,
            ],
            "The key for the model's provider has no credit left. Add some there, or use another key in Settings › Accounts.",
        );
        all_say(
            Opencode,
            &["Unable to connect. Is the computer able to access the url?"],
            "Couldn't reach the model's provider. Check the machine's network and try again.",
        );
    }

    #[test]
    fn errors_that_only_look_like_provider_errors_stay_raw() {
        for raw in [
            "EDQUOT: disk quota exceeded, write '/home/me/.claude/projects/-home-me-app/1.jsonl'",
            "Could not refresh your login: the disk that holds the Claude Code config directory (~/.claude by default), or your disk quota on it, is full",
            "npm error code E401\nnpm error 401 Unauthorized - GET https://registry.npmjs.org/@acme%2fui - authentication token not provided",
            "fatal: unable to access 'https://github.com/acme/app.git/': The requested URL returned error: 403",
            "The dev server answered 500 Internal Server Error for /api/users",
            "GitHub API rate limit exceeded for 203.0.113.7. (But here's the good news: Authenticated requests get a higher rate limit.)",
            "The context window of the preview pane is too small to show the diff.",
            "Unauthorized: the database rejected the user app_reader",
            "API Error: Request was aborted.",
            "The machine stopped before the turn ended.",
            "Exit code 503 from the deploy script",
        ] {
            assert_eq!(summary(&Claude.harness(), raw), None, "{raw}");
        }
    }

    #[test]
    fn only_a_used_up_limit_counts_as_a_limit_hit() {
        for raw in [
            "You've hit your limit · resets 1pm (UTC)",
            "Claude AI usage limit reached|1765900800",
            r#"{"type":"invalid_request_error","code":"subscription_sharing_usage_limit_exceeded"}"#,
            r#"[API Error: {"error":{"message":"{\n \"error\": {\n \"code\": 429,\n \"message\": \"You exceeded your current quota, please check your plan and billing details.\",\n \"status\": \"RESOURCE_EXHAUSTED\"\n }\n}\n","code":429,"status":"Too Many Requests"}}]"#,
        ] {
            assert!(hits_a_limit(raw), "{raw}");
        }
        for raw in [
            "stream disconnected before completion: Rate limit reached for gpt-5.2-codex in organization org-abc123 on tokens per min (TPM): Limit 500000, Used 455052, Requested 65637.\nPlease try again in 2.482s.",
            r#"API Error: 429 {"type":"error","error":{"type":"rate_limit_error","message":"This request would exceed your account's rate limit. Please try again later."}}"#,
            "EDQUOT: disk quota exceeded, write '/home/me/.claude/projects/-home-me-app/1.jsonl'",
            "No space left on device: /home/me/build-429/out.o",
            "GitHub API rate limit exceeded for 203.0.113.7.",
            r#"API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
            "OAuth token has expired. Please obtain a new token or refresh your existing token.",
            "Exit code 1",
            "stream disconnected before completion: Request too large for gpt-5 in organization org-abc123 on tokens per min (TPM): Limit 30000, Requested 30237. The input or output tokens must be reduced in order to run successfully.",
        ] {
            assert!(!hits_a_limit(raw), "{raw}");
        }
    }
}
