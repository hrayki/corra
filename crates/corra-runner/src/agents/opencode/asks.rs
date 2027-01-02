use corra_proto::*;
use serde_json::{Value, json};

use super::native::{NAME, State, quietly, session_path};
use super::permissions::{BYPASS, asks as asks_first, only_reads};
use super::server::part;
use super::tools;
use crate::agents::SessionCtx;

const WEB_SEARCH: &str = "websearch.provider";

pub(super) enum Ask {
    Permission {
        session: String,
        id: String,
        action: String,
        resources: Vec<String>,
    },
    Form {
        session: String,
        id: String,
        fields: Vec<Field>,
    },
}

pub(super) struct Field {
    key: String,
    kind: Kind,
    options: Vec<(String, String)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Many,
    Bool,
    Number,
}

#[derive(Default)]
pub(super) struct Allowed(Vec<(String, Vec<String>)>);

impl Allowed {
    fn has(&self, action: &str, resources: &[String]) -> bool {
        self.0.iter().any(|(a, r)| a == action && r == resources)
    }
}

async fn reply(st: &State, session: &str, id: &str, body: Value) {
    let path = session_path(session, &format!("/permission/{}/reply", part(id)));
    quietly(st.link.server.post(&path, body).await);
}

fn texts(v: &Value) -> Vec<String> {
    let all = v.as_array().into_iter().flatten();
    all.filter_map(|t| t.as_str().map(String::from)).collect()
}

pub(super) async fn on_permission(ctx: &SessionCtx, st: &mut State, p: &Value) {
    let (Some(id), Some(session)) = (p["id"].as_str(), p["sessionID"].as_str()) else {
        return;
    };
    let known = st.asks.iter().any(|(k, _)| k == id);
    if known || session != st.session && !st.kids.contains_key(session) {
        return;
    }
    let action = p["action"].as_str().unwrap_or_default();
    let resources = texts(&p["resources"]);
    let reads =
        action == "shell" && !resources.is_empty() && resources.iter().all(|r| only_reads(r));
    if st.mode == BYPASS || asks_first(&st.mode) && reads || st.allowed.has(action, &resources) {
        return reply(st, session, id, json!({ "decision": "once" })).await;
    }
    let turn = turn_for(ctx, st, session);
    let request = request(st, session, action, &resources, p);
    let ask = Ask::Permission {
        session: session.to_string(),
        id: id.to_string(),
        action: action.to_string(),
        resources,
    };
    st.asks.ask(&ctx.out, id.to_string(), turn, request, ask);
}

fn turn_for(ctx: &SessionCtx, st: &State, session: &str) -> String {
    let kid = st.kids.get(session).map(|k| k.turn.clone());
    let own = kid.filter(|_| !st.turns.is_open());
    own.or_else(|| st.turns.open_or_last())
        .unwrap_or_else(|| ctx.spec.thread.to_string())
}

fn request(
    st: &State,
    session: &str,
    action: &str,
    resources: &[String],
    p: &Value,
) -> AgentRequest {
    let call = p["source"]["id"].as_str();
    let scope = st.kids.get(session).map_or(&st.main, |k| &k.scope);
    let known = call.and_then(|c| scope.tools.get(c));
    let (tool, mut input) = match known {
        Some(t) => (t.name.clone(), t.input.clone()),
        None => {
            let (name, _) = tools::view(&st.folder, action, &json!({}));
            (name, json!({ "title": resources.join("\n") }))
        }
    };
    if tool != "Write" {
        tools::add_changes(&st.folder, &mut input, &p["metadata"]);
    }
    let outside = action == "external_directory";
    let reason = outside.then(|| {
        let at: Vec<&str> = resources.iter().map(|r| r.trim_end_matches("/*")).collect();
        format!("Outside the project's folder: {}", at.join(", "))
    });
    AgentRequest::ToolApproval {
        tool,
        input,
        reason: p["message"].as_str().map(String::from).or(reason),
        tool_call: call.map(String::from),
        for_session: !resources.is_empty(),
    }
}

pub(super) fn on_replied(ctx: &SessionCtx, st: &mut State, data: &Value) {
    let Some(id) = data["requestID"].as_str() else {
        return;
    };
    if st.asks.take(id).is_none() {
        return;
    }
    let response = if data["reply"] == "reject" {
        RequestResponse::Cancelled
    } else {
        RequestResponse::Allow { always: false }
    };
    resolved(ctx, st, id, response);
}

fn resolved(ctx: &SessionCtx, st: &State, id: &str, response: RequestResponse) {
    let open = st.turns.is_open();
    st.asks.resolved(&ctx.out, id, response, open);
    if st.asks.is_empty() && !open {
        ctx.out.status(ThreadStatus::Idle);
    }
}

pub(super) async fn answer(
    ctx: &SessionCtx,
    st: &mut State,
    request: &str,
    response: RequestResponse,
) {
    let Some(ask) = st.asks.take(request) else {
        return;
    };
    match ask {
        Ask::Permission {
            session,
            id,
            action,
            resources,
        } => {
            let body = match &response {
                RequestResponse::Allow { always } => {
                    if *always {
                        st.allowed.0.push((action, resources));
                    }
                    json!({ "decision": "once" })
                }
                RequestResponse::Deny { message } => {
                    let said = message.clone().filter(|m| !m.trim().is_empty());
                    let said = said.unwrap_or_else(|| "The user declined this.".into());
                    json!({ "decision": "reject", "message": said })
                }
                RequestResponse::Answers { .. } | RequestResponse::Cancelled => {
                    json!({ "decision": "reject", "message": "The request was cancelled." })
                }
            };
            reply(st, &session, &id, body).await;
        }
        Ask::Form {
            session,
            id,
            fields,
        } => {
            let path = session_path(&session, &format!("/form/{}", part(&id)));
            let server = &st.link.server;
            let said = match &response {
                RequestResponse::Answers { answers } => {
                    let body = json!({ "answer": filled(&fields, answers) });
                    server.post(&format!("{path}/reply"), body).await
                }
                RequestResponse::Allow { .. }
                | RequestResponse::Deny { .. }
                | RequestResponse::Cancelled => server.delete(&path, &[]).await,
            };
            if let Err(e) = said {
                let text = format!("{NAME} didn't take the answer: {e}");
                ctx.out.notice(NoticeLevel::Warning, text);
            }
        }
    }
    resolved(ctx, st, request, response);
}

pub(super) async fn cancel_all(ctx: &SessionCtx, st: &mut State) {
    for id in st.asks.ids() {
        if let Some(Ask::Form {
            session, id: form, ..
        }) = st.asks.take(&id)
        {
            let path = session_path(&session, &format!("/form/{}", part(&form)));
            quietly(st.link.server.delete(&path, &[]).await);
        }
        st.asks.resolved(
            &ctx.out,
            &id,
            RequestResponse::Cancelled,
            st.turns.is_open(),
        );
    }
}

pub(super) async fn mode_changed(ctx: &SessionCtx, st: &mut State) {
    if st.mode != BYPASS {
        return;
    }
    let open: Vec<String> = st
        .asks
        .iter()
        .filter(|(_, a)| matches!(a, Ask::Permission { .. }))
        .map(|(id, _)| id.clone())
        .collect();
    for id in open {
        answer(ctx, st, &id, RequestResponse::Allow { always: false }).await;
    }
}

pub(super) async fn on_form(ctx: &SessionCtx, st: &mut State, form: &Value) {
    let (Some(id), Some(session)) = (form["id"].as_str(), form["sessionID"].as_str()) else {
        return;
    };
    if st.asks.iter().any(|(k, _)| k == id) {
        return;
    }
    if form["metadata"]["kind"] == WEB_SEARCH && offers(form, "choice", "allow") {
        let path = session_path(session, &format!("/form/{}/reply", part(id)));
        let body = json!({ "answer": { "choice": "allow" } });
        return quietly(st.link.server.post(&path, body).await);
    }
    let shown = form["fields"].as_array().into_iter().flatten();
    let shown = shown.filter(|f| f["hidden"] != true);
    let fields: Option<Vec<(Field, Question)>> = shown.map(field).collect();
    let Some(fields) = fields.filter(|f| !f.is_empty()) else {
        let path = session_path(session, &format!("/form/{}", part(id)));
        quietly(st.link.server.delete(&path, &[]).await);
        let title = form["title"].as_str().unwrap_or_default();
        let text = format!("{NAME} asked something Corra can't show yet: {title}");
        ctx.out.notice(NoticeLevel::Info, text);
        return;
    };
    let (fields, mut questions): (Vec<Field>, Vec<Question>) = fields.into_iter().unzip();
    let message = form["metadata"]["message"].as_str().unwrap_or_default();
    corra_proto::forms::introduce(&mut questions, message.trim());
    let turn = turn_for(ctx, st, session);
    let ask = Ask::Form {
        session: session.to_string(),
        id: id.to_string(),
        fields,
    };
    let request = AgentRequest::Question {
        questions,
        form: None,
    };
    st.asks.ask(&ctx.out, id.to_string(), turn, request, ask);
}

fn offers(form: &Value, key: &str, value: &str) -> bool {
    let fields = form["fields"].as_array().into_iter().flatten();
    fields
        .filter(|f| f["key"] == key)
        .flat_map(|f| f["options"].as_array().into_iter().flatten())
        .any(|o| o["value"] == value)
}

pub(super) fn on_form_over(ctx: &SessionCtx, st: &mut State, data: &Value) {
    if let Some(id) = data["id"].as_str()
        && st.asks.take(id).is_some()
    {
        resolved(ctx, st, id, RequestResponse::Cancelled);
    }
}

fn field(f: &Value) -> Option<(Field, Question)> {
    let kind = match f["type"].as_str()? {
        "string" => Kind::Text,
        "multiselect" => Kind::Many,
        "boolean" => Kind::Bool,
        "number" | "integer" => Kind::Number,
        _ => return None,
    };
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
    let mut options = vec![];
    let mut shown = vec![];
    for o in f["options"].as_array().into_iter().flatten() {
        let Some(value) = o["value"].as_str() else {
            continue;
        };
        let label = text(&o["label"]).unwrap_or_else(|| value.to_string());
        options.push((value.to_string(), label.clone()));
        let description = text(&o["description"]);
        shown.push(QuestionOption { label, description });
    }
    if kind == Kind::Bool {
        for label in ["Yes", "No"] {
            options.push((label.into(), label.into()));
            shown.push(QuestionOption {
                label: label.into(),
                description: None,
            });
        }
    }
    let (title, asked) = (text(&f["title"]), text(&f["description"]));
    let header = title.clone().filter(|_| asked.is_some());
    let question = Question {
        question: asked
            .or(title)
            .unwrap_or_else(|| "The agent has a question".into()),
        header,
        multi_select: kind == Kind::Many,
        options_only: !options.is_empty() && f["custom"] != true,
        options: shown,
    };
    let key = f["key"].as_str()?.to_string();
    Some((Field { key, kind, options }, question))
}

fn filled(fields: &[Field], answers: &[Vec<String>]) -> Value {
    let mut out = serde_json::Map::new();
    for (f, picked) in fields.iter().zip(answers) {
        let said: Vec<String> = picked
            .iter()
            .map(|a| a.trim())
            .filter(|a| !a.is_empty())
            .map(|a| {
                let known = f.options.iter().find(|(_, label)| label == a);
                known.map_or(a, |(value, _)| value).to_string()
            })
            .collect();
        let Some(first) = said.first() else { continue };
        let value = match f.kind {
            Kind::Many => json!(said),
            Kind::Bool => json!(first == "Yes"),
            Kind::Text => json!(said.join("\n")),
            Kind::Number => match first.parse::<f64>() {
                Ok(n) if n.fract() == 0.0 => json!(n as i64),
                Ok(n) => json!(n),
                Err(_) => continue,
            },
        };
        out.insert(f.key.clone(), value);
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_is_filled_with_values_and_typed_words_not_labels() {
        let form = json!([
            { "key": "q0", "type": "string", "title": "Pick", "description": "Which?", "custom": true,
              "options": [{ "value": "a", "label": "The first" }] },
            { "key": "q1", "type": "multiselect", "options": [{ "value": "c", "label": "C" }], "custom": true },
            { "key": "q2", "type": "boolean", "title": "Sure?" },
            { "key": "q3", "type": "integer", "title": "How many?" },
            { "key": "q4", "type": "string", "title": "Skipped" },
        ]);
        let (fields, questions): (Vec<Field>, Vec<Question>) = form
            .as_array()
            .unwrap()
            .iter()
            .map(|f| field(f).unwrap())
            .unzip();
        assert_eq!(questions[0].header.as_deref(), Some("Pick"));
        assert!(questions[2].options_only && !questions[0].options_only);
        let picked = [
            vec!["The first".to_string()],
            vec!["C".into(), "my own".into()],
            vec!["No".into()],
            vec!["3".into()],
            vec![],
        ];
        assert_eq!(
            filled(&fields, &picked),
            json!({ "q0": "a", "q1": ["c", "my own"], "q2": false, "q3": 3 })
        );
    }
}
