use anyhow::Result;
use corra_proto::settings::BYPASS_EVERYTHING;
use corra_proto::*;
use serde_json::{Value, json};

use super::turns::current_turn;
use super::{PendingPermission, Proc, State};
use crate::agents::SessionCtx;
use crate::agents::mcp::{Answer, Notify};
use corra_proto::forms;

const SKIP_EVEN_MORE: &str = "CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS";

pub(super) async fn on_control_request(
    ctx: &SessionCtx,
    st: &mut State,
    proc: &mut Proc,
    msg: &Value,
) -> Result<()> {
    let id = msg["request_id"].as_str().unwrap_or_default().to_string();
    let req = &msg["request"];
    match req["subtype"].as_str().unwrap_or("") {
        "can_use_tool" => {
            let tool = req["tool_name"].as_str().unwrap_or_default().to_string();
            let input = req["input"].clone();
            let why = Why::of(req);
            if unasked(ctx, st, &tool, &why) {
                return answer(
                    proc,
                    &id,
                    json!({ "behavior": "allow", "updatedInput": input }),
                )
                .await;
            }
            let turn = current_turn(ctx, st);
            let request = match tool.as_str() {
                "AskUserQuestion" => AgentRequest::Question {
                    questions: parse_questions(&input),
                    form: None,
                },
                "ExitPlanMode" => AgentRequest::PlanApproval {
                    plan: input["plan"].as_str().unwrap_or_default().to_string(),
                },
                _ => AgentRequest::ToolApproval {
                    tool: canonical_tool_name(&tool),
                    input: input.clone(),
                    reason: req["decision_reason"]
                        .as_str()
                        .or(req["reason"].as_str())
                        .map(String::from),
                    tool_call: req["tool_use_id"].as_str().map(String::from),
                    for_session: !for_session(req).is_empty(),
                },
            };
            st.permissions.ask(
                &ctx.out,
                id.clone(),
                turn,
                request,
                PendingPermission {
                    request_id: id,
                    tool,
                    input,
                    for_session: for_session(req),
                    why,
                    form: None,
                },
            );
        }
        "elicitation" => on_elicitation(ctx, st, proc, id, req).await?,
        "mcp_message" if st.servers.iter().any(|s| req["server_name"] == s.name()) => {
            on_mcp(st, proc, id, req).await?;
        }
        other => {
            proc.write(&json!({
                "type": "control_response",
                "response": { "subtype": "error", "request_id": id, "error": format!("Corra doesn't handle {other}") }
            }))
            .await?;
        }
    }
    Ok(())
}

async fn on_elicitation(
    ctx: &SessionCtx,
    st: &mut State,
    proc: &mut Proc,
    id: String,
    req: &Value,
) -> Result<()> {
    let asked = forms::of_tool(
        &req["message"],
        &req["url"],
        &req["requested_schema"],
        &req["property_order"],
    );
    let Some((form, questions)) = asked else {
        return answer(proc, &id, json!({ "action": "decline" })).await;
    };
    let turn = current_turn(ctx, st);
    st.permissions.ask(
        &ctx.out,
        id.clone(),
        turn,
        AgentRequest::Question {
            questions,
            form: None,
        },
        PendingPermission {
            request_id: id,
            tool: "AskUserQuestion".into(),
            input: Value::Null,
            for_session: vec![],
            why: Why::default(),
            form: Some(form),
        },
    );
    Ok(())
}

pub(super) async fn answer_unasked(
    ctx: &SessionCtx,
    st: &mut State,
    proc: &mut Proc,
) -> Result<()> {
    let bypasses = st.settings.permission_mode.as_deref() == Some("bypassPermissions");
    let fine = |p: &PendingPermission| {
        let command = p.input["command"].as_str().unwrap_or_default();
        let deletes = command
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w == "rm");
        let asks_you = matches!(p.tool.as_str(), "AskUserQuestion" | "ExitPlanMode");
        unasked(ctx, st, &p.tool, &p.why) || bypasses && !deletes && !asks_you && !p.why.yours()
    };
    let asked = st.permissions.iter().filter(|(_, p)| fine(p));
    let ids: Vec<String> = asked.map(|(id, _)| id.clone()).collect();
    for id in ids {
        resolve_permission(ctx, st, proc, &id, RequestResponse::Allow { always: false }).await?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Why {
    kind: Option<String>,
    reason: String,
}

impl Why {
    fn of(req: &Value) -> Why {
        let reason = req["decision_reason"].as_str().unwrap_or_default();
        Why {
            kind: req["decision_reason_type"].as_str().map(String::from),
            reason: reason.to_lowercase(),
        }
    }

    fn yours(&self) -> bool {
        matches!(self.kind.as_deref(), Some("rule" | "hook"))
            || self.reason.contains("permission rule")
    }
}

fn for_session(req: &Value) -> Vec<Value> {
    let once = ["suppress_always_allow_rule", "auto_mode_unchecked"]
        .iter()
        .any(|mark| req[*mark] == true);
    let suggested = req["permission_suggestions"].as_array();
    suggested
        .into_iter()
        .flatten()
        .filter(|_| !once)
        .filter(|s| match s["type"].as_str() {
            Some("addRules") => s["behavior"] == "allow",
            Some("addDirectories") => true,
            _ => false,
        })
        .map(|s| {
            let mut s = s.clone();
            s["destination"] = json!("session");
            s
        })
        .collect()
}

fn unasked(ctx: &SessionCtx, st: &State, tool: &str, why: &Why) -> bool {
    let set = |v: &str| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on");
    let deletes_too = || {
        let given = ctx.spec.agent_env.iter().find(|(k, _)| k == SKIP_EVEN_MORE);
        match given {
            Some((_, v)) => set(v),
            None => std::env::var(SKIP_EVEN_MORE).is_ok_and(|v| set(&v)),
        }
    };
    match st.settings.permission_mode.as_deref() {
        Some(BYPASS_EVERYTHING) => {
            !matches!(tool, "AskUserQuestion" | "ExitPlanMode") && !why.yours()
        }
        Some("bypassPermissions") => {
            matches!(tool, "Bash" | "Monitor")
                && why.reason.contains("dangerous rm operation")
                && deletes_too()
        }
        _ => false,
    }
}

async fn answer(proc: &mut Proc, request: &str, body: Value) -> Result<()> {
    proc.write(&json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": request, "response": body }
    }))
    .await
}

pub(super) fn parse_questions(input: &Value) -> Vec<Question> {
    input["questions"]
        .as_array()
        .map(|qs| {
            qs.iter()
                .map(|q| Question {
                    question: q["question"].as_str().unwrap_or_default().to_string(),
                    header: q["header"].as_str().map(String::from),
                    options: q["options"]
                        .as_array()
                        .map(|os| {
                            os.iter()
                                .map(|o| QuestionOption {
                                    label: o["label"].as_str().unwrap_or_default().to_string(),
                                    description: o["description"].as_str().map(String::from),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    multi_select: q["multiSelect"].as_bool().unwrap_or(false),
                    options_only: false,
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) async fn resolve_permission(
    ctx: &SessionCtx,
    st: &mut State,
    proc: &mut Proc,
    id: &str,
    response: RequestResponse,
) -> Result<()> {
    let Some(p) = st.permissions.take(id) else {
        return Ok(());
    };
    if let Some(form) = &p.form {
        answer(proc, &p.request_id, form.reply(&response)).await?;
        st.permissions
            .resolved(&ctx.out, id, response, st.turns.is_open());
        return Ok(());
    }
    let mut response = response;
    if let RequestResponse::Allow { always } = &mut response {
        *always &= !p.for_session.is_empty();
    }
    let body = match &response {
        RequestResponse::Allow { .. } if p.tool == "ExitPlanMode" => json!({
            "behavior": "allow",
            "updatedInput": p.input,
            "updatedPermissions": [{ "type": "setMode", "mode": "acceptEdits", "destination": "session" }],
        }),
        RequestResponse::Allow { always } => {
            let mut r = json!({ "behavior": "allow", "updatedInput": p.input });
            if *always {
                r["updatedPermissions"] = Value::Array(p.for_session.clone());
            }
            r
        }
        RequestResponse::Answers { answers } => {
            let mut input = p.input.clone();
            let mut map = serde_json::Map::new();
            for (q, a) in parse_questions(&p.input).iter().zip(answers) {
                map.insert(q.question.clone(), Value::String(a.join(", ")));
            }
            input["answers"] = Value::Object(map);
            json!({ "behavior": "allow", "updatedInput": input })
        }
        RequestResponse::Deny { message } => json!({
            "behavior": "deny",
            "message": message.clone().unwrap_or_else(|| "The user declined this.".into()),
        }),
        RequestResponse::Cancelled => json!({
            "behavior": "deny",
            "message": "The request was cancelled.",
            "interrupt": true,
        }),
    };
    answer(proc, &p.request_id, body).await?;
    st.permissions
        .resolved(&ctx.out, id, response, st.turns.is_open());
    Ok(())
}

pub(super) async fn on_mcp(
    st: &mut State,
    proc: &mut Proc,
    request_id: String,
    req: &Value,
) -> Result<()> {
    let named = st.servers.iter().find(|s| req["server_name"] == s.name());
    let (Some(server), msg) = (named.cloned(), &req["message"]) else {
        return Ok(());
    };
    let wrap = move |answer: Value| {
        json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": request_id, "response": { "mcp_response": answer } }
        })
    };
    let turn = || st.turns.open_or_last().unwrap_or_default();
    match server.answer(msg, turn, Notify::default()) {
        Answer::Now(v) => proc.write(&wrap(v)).await?,
        Answer::Nothing => {
            st.calls.heard(&server, msg);
            proc.write(&wrap(json!({ "jsonrpc": "2.0", "id": 0, "result": {} })))
                .await?
        }
        Answer::Later(answer) => {
            let deferred = st.deferred.clone();
            st.calls.start(&server, msg, async move {
                let v = wrap(answer.await);
                if deferred.is_none_or(|d| d.send(v).is_err()) {
                    tracing::debug!("Claude Code went away before a tool answered");
                }
            });
        }
    }
    Ok(())
}
