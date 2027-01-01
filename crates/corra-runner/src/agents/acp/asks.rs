use anyhow::Result;
use corra_proto::*;
use serde_json::{Value, json};

use super::steer::say;
use super::tools::{object_or_empty, tool_view};
use super::turn::{close_text, current};
use super::{Acp, State};
use crate::agents::SessionCtx;

pub(super) struct Ask {
    pub(super) rpc: Value,
    pub(super) options: Vec<Value>,
    pub(super) question: bool,
    pub(super) form: Option<Vec<FormField>>,
    pub(super) tool_call: String,
}

pub(super) struct FormField {
    pub(super) key: String,
    pub(super) multi: bool,
    pub(super) options: Vec<(String, String)>,
    pub(super) other: Option<String>,
}

pub(super) async fn answer(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    request: &str,
    response: RequestResponse,
) -> Result<()> {
    let Some(ask) = st.asks.take(request) else {
        return Ok(());
    };
    if let Some(fields) = &ask.form {
        let reply = match &response {
            RequestResponse::Answers { answers } => {
                json!({ "action": "accept", "content": form_content(fields, answers) })
            }
            RequestResponse::Allow { .. }
            | RequestResponse::Deny { .. }
            | RequestResponse::Cancelled { .. } => json!({ "action": "cancel" }),
        };
        acp.reply(&ask.rpc, reply).await?;
        return resolved(ctx, acp, st, request, response).await;
    }
    let mut response = response;
    if let RequestResponse::Allow { always } = &mut response {
        *always = false;
    }
    let pick = |kinds: &[&str]| option_of(&ask.options, kinds);
    let chosen = match &response {
        RequestResponse::Allow { .. } => pick(&["allow_once"]),
        RequestResponse::Deny { .. } => pick(&["reject_once", "reject_always"]),
        RequestResponse::Answers { answers } if ask.question => {
            answers.first().and_then(|a| a.first()).and_then(|label| {
                ask.options
                    .iter()
                    .find(|o| o["name"].as_str() == Some(label.as_str()))
                    .and_then(|o| o["optionId"].as_str())
                    .map(String::from)
            })
        }
        RequestResponse::Answers { .. } | RequestResponse::Cancelled { .. } => None,
    };
    let outcome = match chosen {
        Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    };
    if matches!(response, RequestResponse::Deny { .. }) {
        st.denied.insert(ask.tool_call);
    }
    acp.reply(&ask.rpc, outcome).await?;
    resolved(ctx, acp, st, request, response).await
}

pub(super) async fn resolved(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    request: &str,
    response: RequestResponse,
) -> Result<()> {
    st.asks
        .resolved(&ctx.out, request, response, st.turns.is_open());
    if st.asks.is_empty() {
        for (item, input) in std::mem::take(&mut st.held) {
            say(acp, st, item, input).await?;
        }
    }
    Ok(())
}

const TYPED: [&str; 2] = ["_other", "_custom"];

pub(super) fn form_fields(params: &Value) -> Option<Vec<(FormField, Question)>> {
    let props = params["requestedSchema"]["properties"].as_object()?;
    let types_for = |key: &str| {
        TYPED
            .iter()
            .any(|t| key.strip_suffix(t).is_some_and(|k| props.contains_key(k)))
    };
    let mut keys: Vec<&String> = props.keys().filter(|k| !types_for(k)).collect();
    keys.sort_by_key(|k| {
        let number: Option<u64> = k.strip_prefix('q').and_then(|n| n.parse().ok());
        (number.unwrap_or(u64::MAX), *k)
    });
    let out: Option<Vec<(FormField, Question)>> = keys
        .into_iter()
        .map(|key| {
            let typed = TYPED
                .iter()
                .map(|t| format!("{key}{t}"))
                .find(|k| props.contains_key(k));
            form_field(key, &props[key], typed)
        })
        .collect();
    out.filter(|fields| !fields.is_empty())
}

fn form_field(key: &str, f: &Value, other: Option<String>) -> Option<(FormField, Question)> {
    let (multi, choices) = match f["type"].as_str()? {
        "array" => (true, &f["items"]["anyOf"]),
        "string" => (false, &f["oneOf"]),
        _ => return None,
    };
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
    let mut options = vec![];
    let mut shown = vec![];
    for c in choices.as_array().into_iter().flatten() {
        let Some(value) = c["const"].as_str() else {
            continue;
        };
        let label = text(&c["title"]).unwrap_or_else(|| value.to_string());
        shown.push(QuestionOption {
            label: label.clone(),
            description: text(&c["description"]),
        });
        options.push((value.to_string(), label));
    }
    let (title, asked) = (text(&f["title"]), text(&f["description"]));
    let header = title.clone().filter(|_| asked.is_some());
    let question = Question {
        question: asked
            .or(title)
            .unwrap_or_else(|| "The agent has a question".into()),
        header,
        multi_select: multi,
        options_only: other.is_none() && !options.is_empty(),
        options: shown,
    };
    let field = FormField {
        key: key.to_string(),
        multi,
        options,
        other,
    };
    Some((field, question))
}

pub(super) fn form_content(fields: &[FormField], answers: &[Vec<String>]) -> Value {
    let mut content = serde_json::Map::new();
    for (f, picked) in fields.iter().zip(answers) {
        let mut values = vec![];
        let mut typed = vec![];
        for a in picked.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
            match f.options.iter().find(|(_, title)| title == a) {
                Some((value, _)) => values.push(value.clone()),
                None => typed.push(a.to_string()),
            }
        }
        if f.multi {
            if !values.is_empty() {
                content.insert(f.key.clone(), json!(values));
            }
        } else if let Some(v) = values.first() {
            content.insert(f.key.clone(), json!(v));
        }
        if !typed.is_empty() {
            let key = f.other.clone().unwrap_or_else(|| f.key.clone());
            if f.other.is_some() || (values.is_empty() && f.options.is_empty()) {
                content.insert(key, json!(typed.join("\n")));
            }
        }
    }
    Value::Object(content)
}

pub(super) fn on_form(ctx: &SessionCtx, st: &mut State, rpc: Value, params: &Value) {
    let Some(parsed) = form_fields(params) else {
        return;
    };
    let (fields, questions): (Vec<FormField>, Vec<Question>) = parsed.into_iter().unzip();
    close_text(ctx, st);
    let turn = current(ctx, st);
    st.wake_until = None;
    let id = format!("acp-{}", uuid::Uuid::now_v7());
    st.asks.ask(
        &ctx.out,
        id,
        turn,
        AgentRequest::Question { questions },
        Ask {
            rpc,
            options: vec![],
            question: true,
            form: Some(fields),
            tool_call: String::new(),
        },
    );
}

pub(super) async fn on_permission(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    rpc: Value,
    p: &Value,
) -> Result<()> {
    let call = &p["toolCall"];
    let tool_call = call["toolCallId"].as_str().unwrap_or_default().to_string();
    let options: Vec<Value> = p["options"].as_array().cloned().unwrap_or_default();
    let question = st.agent.asks_question(&tool_call);
    if st.bypass
        && !question
        && let Some(id) = option_of(&options, &["allow_once", "allow_always"])
    {
        acp.reply(
            &rpc,
            json!({ "outcome": { "outcome": "selected", "optionId": id } }),
        )
        .await?;
        return Ok(());
    }
    close_text(ctx, st);
    let turn = current(ctx, st);
    st.wake_until = None;
    let id = format!("acp-{}", uuid::Uuid::now_v7());
    let request = if question {
        question_request(call, &options)
    } else {
        approval_request(st, p, tool_call.clone(), &options)
    };
    st.asks.ask(
        &ctx.out,
        id,
        turn,
        request,
        Ask {
            rpc,
            options,
            question,
            form: None,
            tool_call,
        },
    );
    Ok(())
}

fn option_of(options: &[Value], kinds: &[&str]) -> Option<String> {
    kinds.iter().find_map(|k| {
        options
            .iter()
            .find(|o| o["kind"] == *k)
            .and_then(|o| o["optionId"].as_str())
            .map(String::from)
    })
}

fn question_request(call: &Value, options: &[Value]) -> AgentRequest {
    AgentRequest::Question {
        questions: vec![Question {
            question: call["title"]
                .as_str()
                .unwrap_or("The agent has a question")
                .to_string(),
            header: None,
            options: options
                .iter()
                .filter_map(|o| {
                    Some(QuestionOption {
                        label: o["name"].as_str()?.to_string(),
                        description: None,
                    })
                })
                .collect(),
            multi_select: false,
            options_only: true,
        }],
    }
}

fn approval_request(st: &State, p: &Value, tool_call: String, options: &[Value]) -> AgentRequest {
    let call = &p["toolCall"];
    let tracked = st.tools.get(&tool_call);
    let call_kind = call["kind"].as_str().filter(|s| !s.is_empty());
    let kind = call_kind
        .or_else(|| tracked.map(|t| t.kind.as_str()).filter(|s| !s.is_empty()))
        .unwrap_or("");
    let says_what = call_kind.is_some() || call["title"].as_str().is_some_and(|t| !t.is_empty());
    let (seen, more, _) = tool_view(st, kind, call);
    let tool = match tracked {
        Some(prev) if !prev.name.is_empty() && !says_what => prev.name.clone(),
        _ => seen,
    };
    let mut input = tracked
        .map(|t| object_or_empty(&t.input))
        .unwrap_or_else(|| json!({}));
    if let (Value::Object(more), Value::Object(base)) = (more, &mut input) {
        for (k, v) in more {
            if !v.is_null() {
                base.insert(k, v);
            }
        }
    }
    if input["description"].is_null()
        && let Some(d) = call["description"]
            .as_str()
            .or_else(|| p["description"].as_str())
            .filter(|s| !s.is_empty())
    {
        input["description"] = json!(d);
    }
    AgentRequest::ToolApproval {
        tool,
        input,
        reason: st.agent.approval_warning(options),
        tool_call: Some(tool_call),
        for_session: false,
    }
}
