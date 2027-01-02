use std::sync::Arc;

use async_trait::async_trait;
use corra_mcp::{Answer, Caller, Error, Progress, Question, model};
use corra_proto::mcp::McpError;
use corra_proto::{McpState, now_ms};
use serde_json::{Map, Value, json};

use super::Talk;
use super::live::{self, Live};
use super::saved::{self, Saved};

const WHERE: &str = "in Corra under Settings › Accounts › MCP servers";

pub(super) fn why_not(s: &Saved, unlisted: bool) -> Option<String> {
    match &s.state {
        McpState::SignIn { .. } => Some(format!(
            "it needs a new sign-in, which only the user can give, {WHERE}"
        )),
        McpState::Token { .. } => Some(format!(
            "it doesn't take its token any more; the user can set a new one {WHERE}"
        )),
        McpState::Client { .. } => Some(format!(
            "it needs a client ID first, which the user can set {WHERE}"
        )),
        McpState::Away { why, .. } => unlisted.then(|| why.clone()),
        McpState::Fine => unlisted.then(|| "it hasn't answered yet".to_string()),
    }
}

fn refused(s: &Saved) -> McpError {
    let why = why_not(s, true).unwrap_or_default();
    McpError::new(
        McpError::REFUSED,
        format!("{why}. Don't call it again until the user says it's done"),
    )
}

struct Heard(Arc<Talk>);

#[async_trait]
impl Caller for Heard {
    async fn ask(&self, question: Question) -> Answer {
        let asked = match &question {
            Question::Form { message, schema } => {
                json!({ "message": message, "requestedSchema": schema })
            }
            Question::Link { message, url, .. } => json!({ "message": message, "url": url }),
        };
        let said = self.0.elicit(&asked).await;
        match said["action"].as_str() {
            Some("accept") => {
                Answer::Accept(said["content"].as_object().cloned().unwrap_or_default())
            }
            Some("decline") => Answer::Decline,
            _ => Answer::Cancel,
        }
    }

    fn progress(&self, now: Progress) {
        self.0.progress(corra_proto::mcp::Progress {
            progress: now.done,
            total: now.total,
            message: now.message,
        });
    }

    fn task(&self, task: &model::Task) {
        self.0.keep(&task.task_id);
    }
}

impl Talk {
    fn keep(self: &Arc<Self>, task: &str) {
        let Some(route) = &self.route else { return };
        {
            let mut kept = self.task.lock().unwrap();
            if kept.is_some() {
                return;
            }
            *kept = Some(task.to_string());
        }
        let row = saved::Task {
            machine: route.machine,
            call: route.id,
            thread: self.thread.id,
            turn: self.turn.clone(),
            server: self.saved.id,
            task: task.to_string(),
        };
        let talk = self.clone();
        tokio::spawn(async move {
            let kept = talk
                .hub
                .db()
                .write(move |c| saved::keep_task(c, &row))
                .await;
            if let Err(e) = kept {
                tracing::warn!("couldn't keep an MCP server's task: {e:#}");
                return;
            }
            talk.says_it_waits();
        });
    }
}

pub(super) async fn ask(talk: &Arc<Talk>, method: &str, params: Value) -> Result<Value, McpError> {
    let s = &talk.saved;
    if s.needs_the_user() {
        return Err(refused(s));
    }
    let text = |name: &str| params[name].as_str().unwrap_or_default().to_string();
    let arguments =
        || -> Map<String, Value> { params["arguments"].as_object().cloned().unwrap_or_default() };
    let caller = Arc::new(Heard(talk.clone()));
    let live = connection(talk).await?;
    let _in_use = live.in_use();
    let answer = match method {
        "tools/call" => {
            let (id, name) = (s.id, text("name"));
            let off = talk.hub.db().read(move |c| saved::tools_off(c, id)).await;
            if off.map_err(broken)?.contains(&name) {
                return Err(McpError::new(
                    McpError::REFUSED,
                    format!("the user switched {name} off"),
                ));
            }
            let answer = live.client.call_tool(&name, arguments(), caller).await;
            answer.map(|a| json!(a))
        }
        "prompts/get" => {
            let answer = live.client.prompt(&text("name"), arguments(), caller).await;
            answer.map(|a| json!(a))
        }
        "resources/read" => {
            let answer = live.client.read(&text("uri"), caller).await;
            answer.map(|a| json!(a))
        }
        other => {
            return Err(McpError::new(
                McpError::UNKNOWN,
                format!("Corra doesn't pass on {other}"),
            ));
        }
    };
    said(talk, &live, answer).await
}

pub(super) async fn resume(talk: &Arc<Talk>, task: &str) -> Result<Value, McpError> {
    let live = connection(talk).await?;
    let _in_use = live.in_use();
    let caller = Arc::new(Heard(talk.clone()));
    let answer = live.client.resume_task(task, caller).await;
    said(talk, &live, answer.map(|a| json!(a))).await
}

async fn connection(talk: &Talk) -> Result<Arc<Live>, McpError> {
    talk.hub.live(&talk.saved).await.map_err(broken)
}

fn broken(e: anyhow::Error) -> McpError {
    McpError::new(McpError::FAILED, format!("{e:#}"))
}

async fn said(talk: &Talk, live: &Live, answer: Result<Value, Error>) -> Result<Value, McpError> {
    let (hub, s) = (&talk.hub, &talk.saved);
    let error = match answer {
        Ok(mut answer) => {
            hub.mcp_answered(s, live).await;
            if let Some(fields) = answer.as_object_mut() {
                fields.remove("resultType");
            }
            return Ok(answer);
        }
        Err(error) => error,
    };
    if let Some(state) = live::trouble(s, &error, now_ms()) {
        hub.set_mcp_state(s, state.clone()).await;
        let now = Saved { state, ..s.clone() };
        if now.needs_the_user() {
            return Err(refused(&now));
        }
    }
    if let Error::Server {
        code,
        message,
        data,
    } = error
    {
        hub.mcp_answered(s, live).await;
        return Err(McpError {
            code: code.into(),
            message,
            data,
        });
    }
    Err(McpError::new(McpError::FAILED, error.to_string()))
}
