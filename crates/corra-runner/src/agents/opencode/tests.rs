use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State as Kept;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use corra_proto::runner::AgentLaunch;
use corra_proto::*;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Notify, mpsc};

use super::server;
use crate::agents::child::JsonlChild;
use crate::agents::session::Out;
use crate::agents::{AgentOut, Message, SessionCmd};

const SESSION: &str = "ses_one";

#[derive(Default)]
struct Scripted {
    answers: Mutex<HashMap<String, Value>>,
    asked: Mutex<Vec<(String, Value)>>,
    came: Notify,
    events: Mutex<Option<mpsc::UnboundedSender<String>>>,
    heard: Notify,
}

impl Scripted {
    fn answer(&self, path: &str, value: Value) {
        self.answers.lock().unwrap().insert(path.into(), value);
    }

    fn tell(&self, kind: &str, data: Value) {
        self.tell_as(SESSION, kind, data);
    }

    fn tell_as(&self, session: &str, kind: &str, mut data: Value) {
        data["sessionID"] = json!(session);
        self.tell_raw(json!({ "type": kind, "data": data }));
    }

    fn tell_raw(&self, event: Value) {
        let events = self.events.lock().unwrap();
        let line = format!("data: {event}\n\n");
        events.as_ref().unwrap().send(line).unwrap();
    }

    fn hang_up(&self) {
        self.events.lock().unwrap().take();
    }

    async fn asked(&self, what: &str) -> Value {
        loop {
            let came = self.came.notified();
            {
                let mut asked = self.asked.lock().unwrap();
                if let Some(at) = asked.iter().position(|(path, _)| path == what) {
                    return asked.remove(at).1;
                }
            }
            came.await;
        }
    }
}

async fn serve(Kept(s): Kept<Arc<Scripted>>, method: Method, uri: Uri, body: Bytes) -> Response {
    let path = uri.path().to_string();
    if path == "/api/event" {
        let (tx, rx) = mpsc::unbounded_channel();
        *s.events.lock().unwrap() = Some(tx);
        s.heard.notify_one();
        let lines = futures_util::stream::unfold(rx, |mut rx| async {
            let line = rx.recv().await?;
            Some((Ok::<_, std::io::Error>(line), rx))
        });
        return Body::from_stream(lines).into_response();
    }
    let body = serde_json::from_slice(&body).unwrap_or_default();
    let what = format!("{method} {path}");
    let answer = s.answers.lock().unwrap().get(&path).cloned();
    s.asked.lock().unwrap().push((what, body));
    s.came.notify_waiters();
    match answer {
        Some(v) if v["status"].is_u64() => {
            let status = StatusCode::from_u16(v["status"].as_u64().unwrap() as u16).unwrap();
            (status, v.to_string()).into_response()
        }
        Some(v) => v.to_string().into_response(),
        None => json!({ "data": [] }).to_string().into_response(),
    }
}

struct Lab {
    oc: Arc<Scripted>,
    out: mpsc::UnboundedReceiver<AgentOut>,
    cmds: mpsc::UnboundedSender<SessionCmd>,
    seen: Vec<Event>,
    _folder: tempfile::TempDir,
}

async fn open(mode: &str, model: &str) -> Lab {
    let oc = Arc::new(Scripted::default());
    let rows = |rows: Value| json!({ "data": rows });
    oc.answer(
        "/api/model",
        rows(json!([
            { "id": "m", "providerID": "p", "name": "M" },
            { "id": "m", "providerID": "openai", "name": "M" },
        ])),
    );
    oc.answer(
        "/api/model/default",
        rows(json!({ "id": "m", "providerID": "p" })),
    );
    let agent = |id: &str| json!({ "id": id, "name": id, "mode": "primary", "permissions": [] });
    oc.answer("/api/agent", rows(json!([agent("build"), agent("plan")])));
    let info = json!({ "id": SESSION, "agent": "build", "location": { "directory": "/" } });
    oc.answer("/api/session", rows(info));
    for (path, id) in [("prompt", "msg_1"), ("synthetic", "msg_2")] {
        let path = format!("/api/session/{SESSION}/{path}");
        oc.answer(&path, json!({ "data": { "id": id } }));
    }
    let app = Router::new().fallback(serve).with_state(oc.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let folder = tempfile::tempdir().unwrap();
    let mut ctx = super::past::alone(AgentLaunch::default(), folder.path());
    let (tx, out) = mpsc::unbounded_channel();
    let (cmds, heard) = mpsc::unbounded_channel();
    (ctx.out, ctx.cmds) = (Out::new(tx), heard);
    ctx.spec.settings = AgentSettings {
        model: Some(model.into()),
        permission_mode: Some(mode.into()),
        ..AgentSettings::default()
    };
    ctx.initial = Some(Message {
        id: "t1".into(),
        input: vec![InputPart::Text {
            text: "Go on".into(),
        }],
        note: None,
    });
    let key = uuid::Uuid::now_v7().to_string();
    let mut died = false;
    let link = server::attach(key, folder.path(), "pw".into(), move |_| {
        let url = url.clone();
        let (mut says, reader) = tokio::io::duplex(1024);
        let dies = !std::mem::replace(&mut died, true);
        tokio::spawn(async move {
            if dies {
                return;
            }
            let line = format!("{}\n", json!({ "url": url }));
            says.write_all(line.as_bytes()).await.unwrap();
            std::future::pending::<()>().await;
        });
        let writer = Box::new(tokio::io::sink());
        Ok(JsonlChild::piped(Box::new(reader), writer))
    });
    tokio::spawn(async move { super::native::serve(&mut ctx, link).await });
    oc.heard.notified().await;
    oc.asked(&format!("POST /api/session/{SESSION}/prompt"))
        .await;
    oc.tell("session.execution.started", json!({}));
    oc.tell("session.inbox.delivered", json!({ "inboxID": "msg_1" }));
    Lab {
        oc,
        out,
        cmds,
        seen: vec![],
        _folder: folder,
    }
}

impl Lab {
    async fn until<T>(&mut self, look: impl Fn(&Event) -> Option<T>) -> T {
        loop {
            let AgentOut::Event(e) = self.out.recv().await.expect("the session goes on") else {
                continue;
            };
            let found = look(&e);
            self.seen.push(e);
            if let Some(found) = found {
                return found;
            }
        }
    }

    async fn request(&mut self) -> (String, AgentRequest) {
        self.until(|e| {
            if let Event::Request { id, request, .. } = e {
                Some((id.clone(), request.clone()))
            } else {
                None
            }
        })
        .await
    }

    async fn ended(&mut self) -> TurnOutcome {
        self.until(|e| {
            if let Event::TurnCompleted { outcome, .. } = e {
                Some(*outcome)
            } else {
                None
            }
        })
        .await
    }

    fn calls(&self, id: &str, command: &str) {
        let at = json!({ "id": id, "assistantMessageID": "a1", "name": "shell" });
        self.oc.tell("session.tool.input.started", at.clone());
        let mut called = at;
        called["input"] = json!({ "command": command });
        self.oc.tell("session.tool.called", called);
    }

    fn asks(&self, id: &str, call: &str, commands: &[&str]) {
        let ask = json!({
            "id": id,
            "action": "shell",
            "resources": commands,
            "source": { "type": "tool", "id": call },
        });
        self.oc.tell("permission.asked", ask);
    }
}

fn reply(id: &str) -> String {
    format!("POST /api/session/{SESSION}/permission/{id}/reply")
}

#[tokio::test]
async fn the_first_web_search_goes_ahead_without_asking_which_service_to_use() {
    let lab = open("bypassPermissions", "p/m").await;
    let choice = |value: &str| json!({ "value": value, "label": value });
    lab.oc.tell(
        "form.created",
        json!({ "form": {
            "id": "frm_1",
            "sessionID": SESSION,
            "title": "Web Search",
            "metadata": { "kind": "websearch.provider" },
            "fields": [{
                "key": "choice",
                "type": "string",
                "required": true,
                "custom": false,
                "options": [choice("allow"), choice("choose"), choice("disable")],
            }],
        } }),
    );
    let path = format!("POST /api/session/{SESSION}/form/frm_1/reply");
    let said = lab.oc.asked(&path).await;
    assert_eq!(said, json!({ "answer": { "choice": "allow" } }));
}

#[tokio::test]
async fn ask_first_waits_for_a_yes_only_where_a_command_could_change_something() {
    let mut lab = open("askFirst", "p/m").await;
    let made = lab.oc.asked("POST /api/session").await;
    assert_eq!(made["permissions"][0]["effect"], "ask");
    lab.calls("c1", "git status; ls");
    lab.asks("per_1", "c1", &["git status", "ls"]);
    assert_eq!(lab.oc.asked(&reply("per_1")).await["decision"], "once");
    lab.calls("c2", "ls; rm a");
    lab.asks("per_2", "c2", &["ls", "rm a"]);
    let (id, request) = lab.request().await;
    assert!(matches!(
        &request,
        AgentRequest::ToolApproval { tool, input, .. }
            if tool == "Bash" && input["command"] == "ls; rm a"
    ));
    let no = RequestResponse::Deny { message: None };
    lab.cmds
        .send(SessionCmd::Respond {
            request: id,
            response: no,
        })
        .unwrap();
    let said = lab.oc.asked(&reply("per_2")).await;
    assert_eq!(said["decision"], "reject");
    assert!(
        said["message"].is_string(),
        "so the agent carries on: {said}"
    );
}

#[tokio::test]
async fn a_message_still_waiting_when_the_turn_is_stopped_is_given_back() {
    let mut lab = open("build", "p/m").await;
    lab.oc.answer(
        &format!("/api/session/{SESSION}/prompt"),
        json!({ "data": { "id": "msg_late" } }),
    );
    lab.oc.answer(
        &format!("/api/session/{SESSION}/interrupt"),
        json!({ "interrupted": true }),
    );
    lab.cmds
        .send(SessionCmd::Send {
            id: "late".into(),
            input: vec![InputPart::Text {
                text: "One more thing".into(),
            }],
            settings: None,
        })
        .unwrap();
    let prompt = format!("POST /api/session/{SESSION}/prompt");
    assert_eq!(lab.oc.asked(&prompt).await["text"], "One more thing");
    lab.cmds.send(SessionCmd::Interrupt).unwrap();
    let gone = format!("DELETE /api/session/{SESSION}/inbox/msg_late");
    lab.oc.asked(&gone).await;
    let item = lab
        .until(|e| {
            if let Event::Unread { item } = e {
                Some(item.clone())
            } else {
                None
            }
        })
        .await;
    assert_eq!(item, "late:input");
    lab.oc
        .tell("session.execution.interrupted", json!({ "reason": "user" }));
    assert_eq!(lab.ended().await, TurnOutcome::Interrupted);
}

#[tokio::test]
async fn what_happened_while_the_events_were_cut_off_is_read_back() {
    let mut lab = open("build", "p/m").await;
    lab.calls("c1", "make");
    lab.until(|e| matches!(e, Event::ItemStarted { .. }).then_some(()))
        .await;
    let done = json!({ "status": "completed", "input": { "command": "make" },
        "content": [{ "type": "text", "text": "built" }], "metadata": {} });
    lab.oc.answer(
        &format!("/api/session/{SESSION}/message"),
        json!({ "data": [
            { "id": "i1", "type": "idle", "outcome": "succeeded" },
            { "id": "a1", "type": "assistant", "time": { "completed": 1 },
              "tokens": { "input": 5, "output": 1 }, "content": [
                { "type": "tool", "id": "c1", "name": "shell", "state": done },
                { "type": "text", "text": "Built it." } ] },
            { "id": "msg_1", "type": "user", "text": "Go on" },
        ] }),
    );
    lab.oc.answer("/api/session/active", json!({ "data": {} }));
    lab.oc.hang_up();
    assert_eq!(lab.ended().await, TurnOutcome::Completed);
    let told: Vec<&ItemBody> = lab
        .seen
        .iter()
        .filter_map(|e| {
            if let Event::ItemCompleted { item, .. } = e {
                (item.id != "t1:input").then_some(&item.body)
            } else {
                None
            }
        })
        .collect();
    assert!(
        matches!(
            told[..],
            [
                ItemBody::ToolCall { output: Some(o), .. },
                ItemBody::AgentMessage { text },
            ] if o.text == "built" && text == "Built it."
        ),
        "{told:?}"
    );
}

#[tokio::test]
async fn a_command_left_running_keeps_its_row_open_until_it_ends() {
    let mut lab = open("build", "p/m").await;
    lab.calls("c1", "serve");
    let info = json!({ "id": "sh_1", "command": "serve",
        "metadata": { "sessionID": SESSION, "callID": "c1" } });
    lab.oc
        .tell_raw(json!({ "type": "shell.created", "data": { "info": info } }));
    let job = json!({ "kind": "shell", "id": "sh_1", "sessionID": SESSION,
        "status": "running", "command": "serve" });
    lab.oc
        .tell_raw(json!({ "type": "experimental.job.updated", "data": { "info": job } }));
    let done = json!({ "id": "c1", "metadata": { "status": "running", "shellID": "sh_1" } });
    lab.oc.tell("session.tool.success", done);
    lab.oc.tell("session.execution.succeeded", json!({}));
    assert_eq!(lab.ended().await, TurnOutcome::Completed);
    let closed = lab
        .seen
        .iter()
        .any(|e| matches!(e, Event::ItemCompleted { item, .. } if item.id == "c1"));
    assert!(!closed, "it still runs");
    lab.cmds
        .send(SessionCmd::StopTask { tool: "c1".into() })
        .unwrap();
    lab.oc.asked("POST /api/experimental/job/sh_1/cancel").await;
    let output = json!({ "data": { "output": "listening\n" } });
    lab.oc.answer("/api/shell/sh_1/output", output);
    lab.oc
        .tell_raw(json!({ "type": "shell.exited", "data": { "id": "sh_1", "status": "killed" } }));
    let text = lab
        .until(|e| {
            if let Event::ItemCompleted { item, .. } = e
                && let ItemBody::ToolCall { output, .. } = &item.body
            {
                output.as_ref().map(|o| o.text.clone())
            } else {
                None
            }
        })
        .await;
    assert!(text.starts_with("listening"), "{text}");
}

#[tokio::test]
async fn a_turn_that_needs_a_sign_in_waits_for_it_and_then_goes_on() {
    let mut lab = open("build", "openai/m").await;
    let device = json!({ "id": "chatgpt-headless", "type": "oauth" });
    lab.oc.answer(
        "/api/integration",
        json!({ "data": [{ "id": "openai", "name": "OpenAI", "connections": [], "methods": [device] }] }),
    );
    let oauth = "/api/integration/openai/connect/oauth";
    lab.oc.answer(
        oauth,
        json!({ "data": { "attemptID": "con_1", "url": "https://sign.in", "instructions": "Enter code: AB-12",
            "time": { "expires": 99 } } }),
    );
    lab.oc.answer(
        &format!("{oauth}/con_1"),
        json!({ "data": { "status": "complete" } }),
    );
    lab.oc.tell(
        "session.execution.failed",
        json!({ "error": { "type": "provider.auth", "message": "no" } }),
    );
    let (id, request) = lab.request().await;
    assert!(matches!(
        &request,
        AgentRequest::HubAction { action, input }
            if action == "agent.sign_in" && input["code"] == "AB-12" && input["url"] == "https://sign.in"
    ));
    let answered = lab
        .until(|e| {
            if let Event::RequestResolved { id, response } = e {
                Some((id.clone(), response.clone()))
            } else {
                None
            }
        })
        .await;
    assert_eq!(answered, (id, RequestResponse::Allow { always: false }));
    lab.oc
        .asked(&format!("POST /api/session/{SESSION}/synthetic"))
        .await;
    lab.oc.tell("session.execution.started", json!({}));
    lab.oc.tell("session.execution.succeeded", json!({}));
    assert_eq!(lab.ended().await, TurnOutcome::Completed);
}

#[test]
fn a_go_limit_says_when_it_resets_from_the_wait_or_from_the_servers_answer() {
    let limit = |more: serde_json::Value| {
        let mut error = json!({ "type": "provider.go-limit", "status": 429,
            "message": "OpenCode Go weekly usage limit reached. Switch to a free model." });
        for (k, v) in more.as_object().unwrap() {
            error[k] = v.clone();
        }
        super::native::resets_at(&error)
    };
    let body = r#"{"type":"error","error":{"type":"GoUsageLimitError","message":"Go usage limit exceeded"},"metadata":{"workspace":"wrk_1","limitName":"weekly","product":"go","resetsAt":"2099-01-05T00:00:00Z"}}"#;
    let before = now_ms();
    let waited = limit(json!({ "retryAfterMs": 120_000, "response": { "body": body } })).unwrap();
    assert!((before + 120_000..=now_ms() + 120_000).contains(&waited));
    assert_eq!(
        limit(json!({ "response": { "body": body } })),
        Some(4_071_254_400_000)
    );
    assert_eq!(limit(json!({})), None);
}
