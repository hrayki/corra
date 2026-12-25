use anyhow::Result;
use corra_proto::*;
use serde_json::{Value, json};

use super::tools::{tool_input, tool_name};
use super::turn::{close_text, current, prompt};
use super::{Acp, State};
use crate::agents::SessionCtx;

pub(super) struct Ask {
    pub(super) rpc: Value,
    pub(super) options: Vec<Value>,
    pub(super) question: bool,
    pub(super) form: Option<Vec<FormField>>,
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
    let pick = |kinds: &[&str]| option_of(&ask.options, kinds);
    let chosen = match &response {
        RequestResponse::Allow { always } if *always => pick(&["allow_always", "allow_once"]),
        RequestResponse::Allow { .. } => pick(&["allow_once", "allow_always"]),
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
        while let Some((item, input)) = st.held.pop_front() {
            let rpc = prompt(acp, st, &input).await?;
            st.steers.insert(rpc, item);
        }
    }
    Ok(())
}

pub(super) fn form_fields(params: &Value) -> Option<Vec<(FormField, Question)>> {
    let props = params["requestedSchema"]["properties"].as_object()?;
    let mut keys: Vec<(u64, &String)> = props
        .keys()
        .filter_map(|k| Some((k.strip_prefix('q')?.parse().ok()?, k)))
        .collect();
    keys.sort();
    let out: Vec<(FormField, Question)> = keys
        .into_iter()
        .map(|(_, key)| {
            let f = &props[key];
            let multi = f["type"] == "array";
            let choices = if multi {
                &f["items"]["anyOf"]
            } else {
                &f["oneOf"]
            };
            let options: Vec<(String, String)> = choices
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    let value = c["const"].as_str()?.to_string();
                    let title = c["title"]
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| value.clone());
                    Some((value, title))
                })
                .collect();
            let other = format!("{key}_other");
            let question = Question {
                question: f["title"]
                    .as_str()
                    .or_else(|| f["description"].as_str())
                    .unwrap_or("The agent has a question")
                    .to_string(),
                header: None,
                options: options
                    .iter()
                    .map(|(_, title)| QuestionOption {
                        label: title.clone(),
                        description: None,
                    })
                    .collect(),
                multi_select: multi,
                options_only: !props.contains_key(&other),
            };
            (
                FormField {
                    key: key.clone(),
                    multi,
                    options,
                    other: props.contains_key(&other).then_some(other),
                },
                question,
            )
        })
        .collect();
    (!out.is_empty()).then_some(out)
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
        && let Some(id) = option_of(&options, &["allow_always", "allow_once"])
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
        approval_request(st, p, tool_call, &options)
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
    let has_call_title = call["title"].as_str().is_some_and(|t| !t.is_empty());
    let tool = if call_kind.is_some() || has_call_title {
        tool_name(kind, call)
    } else if let Some(prev) = tracked
        && !prev.name.is_empty()
    {
        prev.name.clone()
    } else {
        tool_name(kind, call)
    };
    let mut input = tracked
        .map(|t| t.input.clone())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({}));
    if let Value::Object(more) = tool_input(kind, call)
        && let Value::Object(base) = &mut input
    {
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
    }
}
