use std::time::Duration;

use corra_core::notes::NOTE;
use corra_proto::*;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::native::{NAME, State, quietly};
use super::server::{Refused, part};
use crate::agents::SessionCtx;

const LOOK_EVERY: Duration = Duration::from_secs(2);

pub(super) struct SignIn {
    pub(super) request: String,
    path: String,
    to: String,
    why: String,
    pub(super) look: Instant,
}

struct Way {
    integration: String,
    name: String,
    method: String,
    answer: Value,
}

fn filled(form: &Value) -> Option<Value> {
    let mut answer = json!({});
    for f in form.as_array().into_iter().flatten() {
        let needed = f["required"] == true && f["default"].is_null() && f["hidden"] != true;
        if needed {
            let key = f["key"].as_str()?;
            answer[key] = json!(f["options"][0]["value"].as_str()?);
        }
    }
    Some(answer)
}

fn way(integrations: &Value, provider: &str) -> Option<Way> {
    let all = integrations["data"].as_array()?;
    let family = provider.split('-').next().unwrap_or(provider);
    let found = [provider, family]
        .iter()
        .find_map(|id| all.iter().find(|i| i["id"] == *id))?;
    let connected = found["connections"].as_array().into_iter().flatten();
    if connected.into_iter().any(|c| c["type"] == "env") {
        return None;
    }
    let methods = found["methods"].as_array().into_iter().flatten();
    methods.into_iter().find_map(|m| {
        let id = m["id"].as_str().filter(|_| m["type"] == "oauth")?;
        let anywhere = id == "device" || id.ends_with("-headless");
        Some(Way {
            integration: found["id"].as_str()?.to_string(),
            name: found["name"].as_str()?.to_string(),
            method: anywhere.then(|| id.to_string())?,
            answer: filled(&m["form"])?,
        })
    })
}

fn code_in(instructions: &str) -> Option<String> {
    let (_, code) = instructions.rsplit_once("code:")?;
    let code = code.trim();
    (!code.is_empty() && !code.contains(char::is_whitespace)).then(|| code.to_string())
}

pub(super) async fn offer(ctx: &SessionCtx, st: &mut State, error: &Value, why: &str) -> bool {
    let kind = error["type"].as_str().unwrap_or_default();
    let model = st
        .model
        .clone()
        .filter(|_| !ctx.managed)
        .unwrap_or_default();
    let Some((provider, _)) = model.split_once('/') else {
        return false;
    };
    if !matches!(kind, "provider.auth" | "provider.no-route") {
        return false;
    }
    match start(ctx, st, provider, why).await {
        Ok(started) => started,
        Err(e) => {
            tracing::warn!("couldn't start a sign-in to {provider}: {e}");
            false
        }
    }
}

async fn start(
    ctx: &SessionCtx,
    st: &mut State,
    provider: &str,
    why: &str,
) -> Result<bool, Refused> {
    let server = st.link.server.clone();
    let folder = st.link.folder();
    let at = [("location[directory]", folder.as_str())];
    let integrations = server.get("/api/integration", &at).await?;
    let (Some(way), Some(turn)) = (way(&integrations, provider), st.turns.open().cloned()) else {
        return Ok(false);
    };
    let path = format!("/api/integration/{}/connect/oauth", part(&way.integration));
    let body = json!({ "methodID": way.method, "answer": way.answer });
    let begun = server.post_with(&path, &at, body).await?;
    let attempt = &begun["data"];
    let id = attempt["attemptID"].as_str().unwrap_or_default();
    let path = format!("{path}/{}", part(id));
    let code = code_in(attempt["instructions"].as_str().unwrap_or_default());
    let (Some(url), Some(code)) = (attempt["url"].as_str(), code) else {
        quietly(server.delete(&path, &at).await);
        return Ok(false);
    };
    let request = format!("signin-{}", uuid::Uuid::now_v7());
    ctx.out.event(Event::Request {
        id: request.clone(),
        turn,
        request: AgentRequest::HubAction {
            action: "agent.sign_in".into(),
            input: json!({
                "agent": way.name,
                "url": url,
                "code": code,
                "expires_at": attempt["time"]["expires"].as_f64().map(|at| at as i64),
            }),
        },
    });
    ctx.out.status(ThreadStatus::Waiting);
    st.signing = Some(SignIn {
        request,
        path,
        to: way.name,
        why: why.to_string(),
        look: Instant::now() + LOOK_EVERY,
    });
    Ok(true)
}

pub(super) async fn look(ctx: &SessionCtx, st: &mut State) {
    let Some(s) = &mut st.signing else { return };
    s.look = Instant::now() + LOOK_EVERY;
    let folder = st.link.folder();
    let at = [("location[directory]", folder.as_str())];
    let said = st.link.server.get(&s.path, &at).await;
    let said = match said {
        Ok(said) => said["data"].clone(),
        Err(e) => json!({ "status": "failed", "message": e.to_string() }),
    };
    match said["status"].as_str() {
        Some("complete") => signed_in(ctx, st).await,
        Some("failed") => {
            let why = said["message"].as_str().unwrap_or("no reason given");
            let to = s.to.clone();
            let text = format!("Signing in to {to} didn't work: {why}");
            ctx.out.notice(NoticeLevel::Warning, text);
            give_up(ctx, st, TurnOutcome::Failed).await;
        }
        Some("expired") => {
            let text = format!("The sign-in to {} expired.", s.to);
            ctx.out.notice(NoticeLevel::Warning, text);
            give_up(ctx, st, TurnOutcome::Failed).await;
        }
        _ => {}
    }
}

fn resolve(ctx: &SessionCtx, request: String, response: RequestResponse) {
    let id = request;
    ctx.out.event(Event::RequestResolved { id, response });
}

async fn signed_in(ctx: &SessionCtx, st: &mut State) {
    let Some(s) = st.signing.take() else { return };
    resolve(ctx, s.request, RequestResponse::Allow { always: false });
    let text = format!("{NAME} signed in to {} on this computer.", s.to);
    ctx.out.notice(NoticeLevel::Info, text);
    ctx.out.status(ThreadStatus::Running);
    super::native::relist_soon(st);
    let told = format!("{NOTE}The user has signed in now. Answer their last message.");
    let path = st.path("/synthetic");
    let said = st.link.server.post(&path, json!({ "text": told })).await;
    if let Err(e) = said {
        let failed = TurnOutcome::Failed;
        super::events::finish(ctx, st, failed, Some(e.to_string())).await;
    }
}

pub(super) async fn drop_it(ctx: &SessionCtx, st: &mut State) -> Option<String> {
    let s = st.signing.take()?;
    let folder = st.link.folder();
    let at = [("location[directory]", folder.as_str())];
    quietly(st.link.server.delete(&s.path, &at).await);
    resolve(ctx, s.request, RequestResponse::Cancelled);
    Some(s.why)
}

pub(super) async fn give_up(ctx: &SessionCtx, st: &mut State, outcome: TurnOutcome) {
    if let Some(why) = drop_it(ctx, st).await {
        let why = (outcome == TurnOutcome::Failed).then_some(why);
        super::events::finish(ctx, st, outcome, why).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_is_offered_only_where_it_works_from_any_device() {
        let method = |id: &str| json!({ "id": id, "type": "oauth", "label": "x" });
        let all = json!({ "data": [
            { "id": "openai", "name": "OpenAI", "connections": [],
              "methods": [method("chatgpt-browser"), method("chatgpt-headless"), { "type": "key" }] },
            { "id": "opencode", "name": "OpenCode", "connections": [], "methods": [
                { "id": "device", "type": "oauth", "form": [
                    { "key": "server", "hidden": true, "default": "https://x" },
                    { "key": "kind", "required": true, "options": [{ "value": "a" }] } ] } ] },
            { "id": "poe", "name": "Poe", "connections": [], "methods": [method("browser")] },
            { "id": "xai", "name": "xAI", "connections": [{ "type": "env", "name": "XAI_API_KEY" }],
              "methods": [method("device")] },
        ] });
        assert_eq!(way(&all, "openai").unwrap().method, "chatgpt-headless");
        let go = way(&all, "opencode-go").unwrap();
        assert_eq!(go.answer, json!({ "kind": "a" }));
        assert!(way(&all, "poe").is_none());
        assert!(way(&all, "xai").is_none());
        assert!(way(&all, "mistral").is_none());
    }

    #[test]
    fn the_code_is_read_out_of_each_providers_words() {
        for (said, code) in [
            ("Enter code: V6P0-PTA5A", Some("V6P0-PTA5A")),
            (
                "Open https://a.b/c on any device and enter code: A966-MJHR",
                Some("A966-MJHR"),
            ),
            ("Finish signing in with your browser", None),
            ("Paste the code: from the page", None),
        ] {
            assert_eq!(code_in(said).as_deref(), code, "{said}");
        }
    }
}
