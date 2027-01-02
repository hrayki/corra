use anyhow::Result;
use corra_proto::forms::{self, Form};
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
    pub(super) form: Option<Form>,
    pub(super) tool_call: String,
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
    if let Some(form) = &ask.form {
        acp.reply(&ask.rpc, form.reply(&response)).await?;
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
        RequestResponse::Answers { .. } | RequestResponse::Cancelled => None,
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

pub(super) fn asked_in(params: &Value) -> Option<(Form, Vec<Question>)> {
    let schema = &params["requestedSchema"];
    if params["serverName"].is_string() {
        return forms::of_tool(&params["message"], &params["url"], schema, &Value::Null);
    }
    forms::of_schema(schema, &Value::Null)
}

pub(super) fn on_form(ctx: &SessionCtx, st: &mut State, rpc: Value, params: &Value) {
    let Some((form, questions)) = asked_in(params) else {
        return;
    };
    close_text(ctx, st);
    let turn = current(ctx, st);
    st.wake_until = None;
    let id = format!("acp-{}", uuid::Uuid::now_v7());
    st.asks.ask(
        &ctx.out,
        id,
        turn,
        AgentRequest::Question {
            questions,
            form: None,
        },
        Ask {
            rpc,
            options: vec![],
            question: true,
            form: Some(form),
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
    let plan = call["rawInput"]["plan"].as_str();
    let request = if question {
        question_request(call, &options)
    } else if let Some(plan) = plan.filter(|_| call["kind"] == "switch_mode") {
        AgentRequest::PlanApproval { plan: plan.into() }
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
        form: None,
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
