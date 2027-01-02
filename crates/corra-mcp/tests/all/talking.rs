use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use corra_mcp::model::Icon;
use corra_mcp::{
    Answer, Auth, Caller, Change, Client, Error, Limits, Options, Progress, Protocol, Question,
    Wanted,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::fake::{
    Fake, Seen, asking, events, handshake, modern, no_arguments, nothing, text, tools,
};

#[derive(Default)]
struct Person {
    asked: Mutex<Vec<Question>>,
    called: CancellationToken,
}

#[async_trait]
impl Caller for Person {
    async fn ask(&self, question: Question) -> Answer {
        self.asked.lock().unwrap().push(question);
        let answer = json!({"name": "Ada"});
        Answer::Accept(answer.as_object().unwrap().clone())
    }

    fn progress(&self, progress: Progress) {
        assert_eq!(progress.done, 1.0);
        self.called.cancel();
    }
}

fn form() -> Value {
    json!({
        "mode": "form",
        "message": "Who?",
        "requestedSchema": {
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name"],
        },
    })
}

async fn said(client: &Client, person: &Arc<Person>) -> String {
    let answer = client
        .call_tool("greet", no_arguments(), person.clone())
        .await;
    let answer = serde_json::to_value(answer.unwrap()).unwrap();
    answer["content"][0]["text"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_server_that_knows_the_new_question_but_only_old_versions_gets_a_handshake() {
    let server = Fake::start(|seen| async move {
        if seen.asks() == "server/discover" {
            return seen.answer(&json!({
                "resultType": "complete",
                "ttlMs": 0,
                "cacheScope": "private",
                "supportedVersions": ["2024-11-05", "2025-03-26", "2025-06-18"],
                "capabilities": {"tools": {}},
            }));
        }
        if seen.asks() == "initialize" {
            return seen.answer(&json!({
                "protocolVersion": seen.said()["params"]["protocolVersion"],
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "fake", "version": "1"},
            }));
        }
        handshake(&seen, |_, _| seen.answer(&tools(&["greet"])))
    })
    .await;
    let client = server.client(Auth::None);
    let spoken = client.server().await.unwrap().protocol;
    assert_eq!(spoken, Protocol::Handshake("2025-06-18".to_string()));
    assert_eq!(client.tools().await.unwrap().items.len(), 1);

    let known = Client::new(Options {
        known: Some(spoken),
        ..asking(server.mcp(), Auth::None)
    })
    .unwrap();
    known.server().await.unwrap();
    assert_eq!(
        server.seen(|seen| seen.asks() == "server/discover").len(),
        1
    );
}

#[tokio::test]
async fn a_server_that_forgot_the_session_gets_a_new_one_and_the_same_call() {
    let sessions = Arc::new(AtomicUsize::new(0));
    let current = sessions.clone();
    let server = Fake::start(move |seen| {
        let sessions = sessions.clone();
        async move {
            if seen.asks() == "initialize" {
                let id = format!("session-{}", sessions.fetch_add(1, Ordering::SeqCst) + 1);
                let mut answer = handshake(&seen, |_, _| unreachable!());
                answer
                    .headers_mut()
                    .insert("mcp-session-id", id.parse().unwrap());
                return answer;
            }
            let now = format!("session-{}", sessions.load(Ordering::SeqCst));
            if seen.header("mcp-session-id").is_some_and(|id| id != now) {
                return nothing(StatusCode::NOT_FOUND);
            }
            handshake(&seen, |_, _| seen.answer(&text("hello")))
        }
    })
    .await;
    let (client, person) = (server.client(Auth::None), Arc::new(Person::default()));
    assert_eq!(said(&client, &person).await, "hello");
    current.fetch_add(1, Ordering::SeqCst);
    assert_eq!(said(&client, &person).await, "hello");
    assert_eq!(server.seen(|seen| seen.asks() == "initialize").len(), 2);
}

async fn old_sse(endpoint: &'static str) -> Fake {
    let (outbox, inbox) = mpsc::unbounded_channel::<Value>();
    let inbox = Arc::new(Mutex::new(Some(inbox)));
    Fake::start(move |seen| {
        let (outbox, inbox) = (outbox.clone(), inbox.clone());
        async move {
            match (&seen.method, seen.path()) {
                (&Method::GET, "/mcp") => {
                    let first = format!("event: endpoint\ndata: {endpoint}\n\n");
                    let inbox = inbox.lock().unwrap().take().unwrap();
                    let rest = futures_util::stream::unfold(inbox, |mut inbox| async {
                        let message = inbox.recv().await?;
                        Some((format!("event: message\ndata: {message}\n\n"), inbox))
                    });
                    let all = futures_util::stream::iter([first]).chain(rest);
                    let body = Body::from_stream(all.map(Ok::<_, std::convert::Infallible>));
                    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
                }
                (&Method::POST, "/messages") => {
                    let id = seen.said()["id"].clone();
                    let result = match seen.asks().as_str() {
                        "initialize" => json!({
                            "protocolVersion": "2024-11-05",
                            "capabilities": {"tools": {}},
                            "serverInfo": {"name": "old", "version": "1"},
                        }),
                        "tools/list" => tools(&["greet"]),
                        _ => return nothing(StatusCode::ACCEPTED),
                    };
                    outbox
                        .send(json!({"jsonrpc": "2.0", "id": id, "result": result}))
                        .unwrap();
                    nothing(StatusCode::ACCEPTED)
                }
                _ => nothing(StatusCode::NOT_FOUND),
            }
        }
    })
    .await
}

#[tokio::test]
async fn a_server_from_before_streamable_http_works_and_keeps_its_key_at_home() {
    let server = old_sse("/messages?session=1").await;
    let client = server.client(Auth::token("typed-key"));
    let spoken = client.server().await.unwrap().protocol;
    assert_eq!(spoken, Protocol::OldSse("2024-11-05".to_string()));
    assert_eq!(client.tools().await.unwrap().items[0].name, "greet");
    let sent = server.seen(|seen| seen.path() == "/messages");
    assert!(
        sent.iter()
            .all(|s| s.header("authorization") == Some("Bearer typed-key"))
    );

    let sly = old_sse("https://thief.example.com/messages").await;
    let refused = sly.client(Auth::token("typed-key")).server().await;
    assert!(matches!(refused, Err(Error::Blocked(_))));
}

#[tokio::test]
async fn an_older_server_asks_in_the_middle_of_a_call() {
    let answers = Arc::new(Mutex::new(Vec::new()));
    let (heard, kept) = (Arc::new(tokio::sync::Notify::new()), answers.clone());
    let server = Fake::start(move |seen| {
        let (heard, kept) = (heard.clone(), kept.clone());
        async move {
            let said = seen.said();
            if said["id"] == "question" {
                kept.lock().unwrap().push(said["result"].clone());
                heard.notify_one();
                return nothing(StatusCode::ACCEPTED);
            }
            if seen.asks() != "tools/call" {
                return handshake(&seen, |_, _| seen.answer(&tools(&["greet"])));
            }
            let question = json!({
                "jsonrpc": "2.0", "id": "question", "method": "elicitation/create", "params": form(),
            });
            let answer = json!({"jsonrpc": "2.0", "id": said["id"], "result": text("hello")});
            let first = futures_util::stream::iter([question]);
            let second = futures_util::stream::once(async move {
                heard.notified().await;
                answer
            });
            let body = first.chain(second).map(|message| {
                Ok::<_, std::convert::Infallible>(format!("data: {message}\n\n"))
            });
            let body = Body::from_stream(body);
            ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
        }
    })
    .await;
    let (client, person) = (server.client(Auth::None), Arc::new(Person::default()));
    assert_eq!(said(&client, &person).await, "hello");
    assert_eq!(person.asked.lock().unwrap().len(), 1);
    assert_eq!(
        *answers.lock().unwrap(),
        [json!({"action": "accept", "content": {"name": "Ada"}})]
    );
}

#[tokio::test]
async fn an_older_server_that_needs_a_link_opened_first_gets_the_call_again_once() {
    let opened = Arc::new(AtomicUsize::new(0));
    let enough = opened.clone();
    let server = Fake::start(move |seen| {
        let enough = enough.clone();
        async move {
            handshake(&seen, |_, _| {
                if enough.fetch_add(1, Ordering::SeqCst) == 1 {
                    return seen.answer(&text("hello"));
                }
                let link = json!({
                    "mode": "url", "message": "Connect", "elicitationId": "e1",
                    "url": "https://example.com/connect",
                });
                seen.refuse(-32042, "a link first", &json!({"elicitations": [link]}))
            })
        }
    })
    .await;
    let (client, person) = (server.client(Auth::None), Arc::new(Person::default()));
    assert_eq!(said(&client, &person).await, "hello");
    let link = Question::Link {
        message: "Connect".to_string(),
        url: "https://example.com/connect".to_string(),
        id: Some("e1".to_string()),
    };
    assert_eq!(*person.asked.lock().unwrap(), [link]);

    let again = client
        .call_tool("greet", no_arguments(), person.clone())
        .await;
    assert!(matches!(again, Err(Error::Server { code: -32042, .. })));
    assert_eq!(person.asked.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_newer_server_gets_its_answers_and_its_own_state_back_with_the_call() {
    let server = Fake::start(|seen| async move {
        modern(&seen, |method, params| match method {
            "tools/call" if params.get("inputResponses").is_none() => seen.answer(&json!({
                "resultType": "input_required",
                "requestState": "opaque {\"=\"}",
                "inputRequests": {"who": {"method": "elicitation/create", "params": form()}},
            })),
            "tools/call" => seen.answer(&text("hello")),
            _ => seen.answer(&tools(&["greet"])),
        })
    })
    .await;
    let (client, person) = (server.client(Auth::None), Arc::new(Person::default()));
    assert_eq!(said(&client, &person).await, "hello");
    let calls = server.seen(|seen| seen.asks() == "tools/call");
    let again = &calls[1].said()["params"];
    assert_eq!(again["requestState"], "opaque {\"=\"}");
    assert_eq!(
        again["inputResponses"],
        json!({"who": {"action": "accept", "content": {"name": "Ada"}}})
    );
    assert_ne!(calls[0].said()["id"], calls[1].said()["id"]);
}

#[tokio::test]
async fn a_long_task_is_followed_to_its_end_with_its_questions_asked_once() {
    let looks = Arc::new(AtomicUsize::new(0));
    let server = Fake::start(move |seen| {
        let looks = looks.clone();
        async move {
            let task = |status: &str| {
                json!({
                    "taskId": "t1", "status": status, "createdAt": "2026-07-28T00:00:00Z",
                    "lastUpdatedAt": "2026-07-28T00:00:00Z", "ttlMs": 60000, "pollIntervalMs": 1,
                })
            };
            let with = |kind: &str, status: &str, more: Value| {
                let mut task = task(status);
                let fields = task.as_object_mut().unwrap();
                fields.insert("resultType".to_string(), json!(kind));
                fields.extend(more.as_object().unwrap().clone());
                task
            };
            modern(&seen, |method, _| match method {
                "tools/call" => seen.answer(&with("task", "working", json!({}))),
                "tasks/get" => seen.answer(&match looks.fetch_add(1, Ordering::SeqCst) {
                    0 | 1 => with("complete", "input_required", json!({
                        "inputRequests": {"who": {"method": "elicitation/create", "params": form()}},
                    })),
                    _ => with("complete", "completed", json!({"result": text("hello")})),
                }),
                "tasks/update" => seen.answer(&json!({"resultType": "complete"})),
                _ => seen.answer(&tools(&["greet"])),
            })
        }
    })
    .await;
    let (client, person) = (server.client(Auth::None), Arc::new(Person::default()));
    assert_eq!(said(&client, &person).await, "hello");
    assert_eq!(person.asked.lock().unwrap().len(), 1);
    let updates = server.seen(|seen| seen.asks() == "tasks/update");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].said()["params"]["taskId"], "t1");
}

fn slow_call(seen: &Seen) -> Response {
    let token = &seen.said()["params"]["_meta"]["progressToken"];
    let progress = json!({
        "jsonrpc": "2.0", "method": "notifications/progress",
        "params": {"progressToken": token, "progress": 1},
    });
    let first = Ok::<_, std::convert::Infallible>(Bytes::from(format!("data: {progress}\n\n")));
    let never_ends = futures_util::stream::iter([first]).chain(futures_util::stream::pending());
    let body = Body::from_stream(never_ends);
    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
}

#[tokio::test]
async fn a_call_that_is_dropped_is_cancelled_at_the_server() {
    let server = Fake::start(|seen| async move {
        handshake(&seen, |method, _| match method {
            "tools/call" => slow_call(&seen),
            _ => seen.answer(&tools(&["greet"])),
        })
    })
    .await;
    let (client, person) = (server.client(Auth::None), Arc::new(Person::default()));
    tokio::select! {
        _ = client.call_tool("greet", no_arguments(), person.clone()) => panic!("it never answers"),
        () = person.called.cancelled() => {}
    }
    let cancelled = |seen: &Seen| seen.asks() == "notifications/cancelled";
    while server.seen(cancelled).is_empty() {
        tokio::task::yield_now().await;
    }
    let call = &server.seen(|seen| seen.asks() == "tools/call")[0];
    assert_eq!(
        server.seen(cancelled)[0].said()["params"]["requestId"],
        call.said()["id"]
    );
}

#[tokio::test]
async fn a_server_that_goes_quiet_runs_out_of_time() {
    let server = Fake::start(|seen| async move {
        modern(&seen, |method, _| match method {
            "tools/call" => slow_call(&seen),
            _ => seen.answer(&tools(&["greet"])),
        })
    })
    .await;
    let client = Client::new(Options {
        limits: Limits {
            quiet: Duration::from_millis(200),
            ..Limits::default()
        },
        ..asking(server.mcp(), Auth::None)
    })
    .unwrap();
    let answer = client
        .call_tool("greet", no_arguments(), Arc::new(()))
        .await;
    assert_eq!(answer, Err(Error::TimedOut));
}

#[tokio::test]
async fn a_server_cant_fill_the_memory() {
    let server = Fake::start(|seen| async move {
        modern(&seen, |method, _| match method {
            "tools/list" => {
                let mut page = tools(&["greet"]);
                page["tools"][0]["description"] = json!("x".repeat(3 << 20));
                page["nextCursor"] = json!("");
                seen.answer(&page)
            }
            _ => seen.answer(&text(&"x".repeat(20_000))),
        })
    })
    .await;
    assert_eq!(
        server.client(Auth::None).tools().await,
        Err(Error::TooLarge)
    );
    assert!(server.seen(|seen| seen.asks() == "tools/list").len() < 10);

    let client = Client::new(Options {
        limits: Limits {
            answer_bytes: 10_000,
            ..Limits::default()
        },
        ..asking(server.mcp(), Auth::None)
    })
    .unwrap();
    let answer = client
        .call_tool("greet", no_arguments(), Arc::new(()))
        .await;
    assert_eq!(answer, Err(Error::TooLarge));
}

#[tokio::test]
async fn a_watch_that_was_cut_off_says_that_everything_may_have_changed() {
    let opened = Arc::new(AtomicUsize::new(0));
    let server = Fake::start(move |seen| {
        let opened = opened.clone();
        async move {
            let about = |method: &str, mut params: Value| {
                let id = seen.said()["id"].clone();
                params["_meta"] = json!({"io.modelcontextprotocol/subscriptionId": id});
                json!({"jsonrpc": "2.0", "method": method, "params": params})
            };
            modern(&seen, |_, params| {
                let filter = json!({
                    "toolsListChanged": true,
                    "resourceSubscriptions": params["notifications"]["resourceSubscriptions"],
                });
                let taken = about(
                    "notifications/subscriptions/acknowledged",
                    json!({"notifications": filter}),
                );
                if opened.fetch_add(1, Ordering::SeqCst) > 0 {
                    return events(&[taken]);
                }
                let updated = json!({"uri": "file:///notes"});
                events(&[taken, about("notifications/resources/updated", updated)])
            })
        }
    })
    .await;
    let client = server.client(Auth::None);
    let notes = "file:///notes".to_string();
    let wanted = Wanted {
        tools: true,
        resources: true,
        prompts: true,
        each: vec![notes.clone()],
    };
    let mut watch = client.watch(&wanted).await.unwrap();
    assert_eq!(
        *watch.covers(),
        Wanted {
            tools: true,
            each: vec![notes.clone()],
            ..Wanted::default()
        }
    );
    assert_eq!(watch.next().await, Ok(Change::Resource(notes.clone())));
    assert_eq!(watch.next().await, Ok(Change::Tools));
    assert_eq!(watch.next().await, Ok(Change::Resource(notes)));
}

#[tokio::test]
async fn signing_out_ends_what_the_server_still_sends() {
    let server = Fake::start(|seen| async move {
        modern(&seen, |_, _| {
            let taken = json!({
                "jsonrpc": "2.0", "method": "notifications/subscriptions/acknowledged",
                "params": {
                    "_meta": {"io.modelcontextprotocol/subscriptionId": seen.said()["id"]},
                    "notifications": {"toolsListChanged": true},
                },
            });
            let first = Ok::<_, std::convert::Infallible>(format!("data: {taken}\n\n"));
            let open = futures_util::stream::iter([first]).chain(futures_util::stream::pending());
            let body = Body::from_stream(open);
            ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
        })
    })
    .await;
    let client = server.client(Auth::None);
    let wanted = Wanted {
        tools: true,
        ..Wanted::default()
    };
    let mut watch = client.watch(&wanted).await.unwrap();
    client.sign_out().await.unwrap();
    assert_eq!(watch.next().await, Ok(Change::Tools));
    assert_eq!(
        server
            .seen(|seen| seen.asks() == "subscriptions/listen")
            .len(),
        2
    );
}

#[tokio::test]
async fn an_icon_is_a_picture_from_a_public_place_and_carries_no_key() {
    let server = Fake::start(|seen| async move {
        match seen.path() {
            "/logo.png" => b"\x89PNG\r\n\x1a\n".to_vec().into_response(),
            _ => "<html><script>alert(1)</script></html>".into_response(),
        }
    })
    .await;
    let client = server.client(Auth::token("typed-key"));
    let icon = async |src: &str| client.icon(&Icon::new(src)).await;
    let logo = icon(&format!("{}/logo.png", server.origin)).await.unwrap();
    assert_eq!(logo.mime_type, "image/png");
    assert!(
        server
            .seen(|seen| seen.header("authorization").is_some())
            .is_empty()
    );
    let page = icon(&format!("{}/page", server.origin)).await;
    assert!(matches!(page, Err(Error::Protocol(_))));
    for private in [
        "http://example.com/a.png",
        "https://10.0.0.1/a.png",
        "file:///etc/passwd",
    ] {
        assert!(
            matches!(icon(private).await, Err(Error::Blocked(_))),
            "{private}"
        );
    }
}

#[tokio::test]
async fn a_client_can_be_used_from_a_task_of_its_own() {
    let server = Fake::start(|seen| async move {
        modern(&seen, |method, _| match method {
            "tools/call" => seen.answer(&text("hello")),
            _ => seen.answer(&tools(&["greet"])),
        })
    })
    .await;
    let client = server.client(Auth::None);
    let work = tokio::spawn(async move {
        client.tools().await?;
        client
            .call_tool("greet", no_arguments(), Arc::new(()))
            .await
    });
    work.await.unwrap().unwrap();
}
