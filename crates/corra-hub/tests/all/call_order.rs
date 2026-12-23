use std::net::SocketAddr;
use std::time::Duration;

use corra_hub::hub::{NewProject, Outbound};
use corra_proto::app::HubToApp;
use corra_proto::runner::HubMsg;
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn messages_sent_one_after_another_queue_in_that_order() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let app = corra_hub::finish(built.router);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let project = hub
        .create_project(NewProject {
            name: "p".into(),
            provider: Some(EXISTING_PROVIDER.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let thread = Thread {
        id: new_id(),
        project: project.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: None,
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Running,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 0,
        updated_at: 0,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&thread).await.unwrap();

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/app"))
        .await
        .unwrap();
    let sent: Vec<String> = (0..40).map(|n| format!("message {n}")).collect();
    for (id, text) in sent.iter().enumerate() {
        let call = json!({
            "op": "send",
            "id": id + 1,
            "thread": thread.id,
            "input": [{ "type": "text", "text": text }],
            "queue": true,
            "client_id": new_id(),
        });
        ws.feed(Message::Text(call.to_string().into()))
            .await
            .unwrap();
    }
    ws.flush().await.unwrap();
    let mut answered = 0;
    while answered < sent.len() {
        let m = tokio::time::timeout(Duration::from_secs(20), ws.next())
            .await
            .expect("the hub went quiet")
            .expect("the hub hung up")
            .unwrap();
        if let Message::Text(t) = m {
            let v: Value = serde_json::from_str(&t).unwrap();
            if v["t"] == "reply" {
                assert!(v["err"].is_null(), "{v}");
                answered += 1;
            }
        }
    }
    let queued: Vec<String> = hub
        .queued(thread.id)
        .await
        .into_iter()
        .filter_map(|q| {
            if let [InputPart::Text { text }] = &q.input[..] {
                Some(text.clone())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(queued, sent);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_someone_types_in_a_terminal_arrives_in_the_order_they_typed_it() {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let app = corra_hub::finish(built.router);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let (project, machine, mut runner) = super::titles::setup(&hub).await;
    let new = corra_hub::hub::NewThread {
        machine: Some(machine),
        ..corra_hub::hub::NewThread::new(project, AgentKind::Codex)
    };
    let thread = hub.create_thread(new, vec![]).await.unwrap().id;

    let url = format!("ws://{addr}/app");
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let typed: Vec<String> = (0..300).map(|i| i.to_string()).collect();
    for (id, data) in typed.iter().enumerate() {
        let key = json!({
            "id": id, "op": "term_input", "thread": thread, "term": terminal_of(thread), "data": data,
        });
        ws.send(Message::Text(key.to_string().into()))
            .await
            .unwrap();
    }
    let mut arrived = vec![];
    while arrived.len() < typed.len() {
        if let HubMsg::TermInput { data, .. } = runner.recv().await.unwrap() {
            arrived.push(data);
        }
    }
    assert_eq!(arrived, typed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_app_gets_the_snapshot_before_any_change_made_since() {
    let o = super::uploads::offline_computer().await;
    let news = tokio::spawn({
        let hub = o.hub.clone();
        let thread = o.thread;
        async move {
            loop {
                hub.publish(Outbound::All(HubToApp::Sent { thread, at: 1 }));
                hub.db().thread(thread).await.unwrap();
            }
        }
    });
    for _ in 0..5 {
        let url = format!("{}/app", o.base.replace("http://", "ws://"));
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        let first = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let first: Value = serde_json::from_str(&first).unwrap();
        assert_eq!(first["t"], "snapshot", "{first}");
    }
    news.abort();
}

fn shown(t: Thread) -> (ThreadStatus, i64, i64) {
    (t.status, t.last_reply_seq, t.seen_seq)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_last_change_apps_hear_of_is_the_last_one_saved() {
    let o = super::uploads::offline_computer().await;
    let (hub, thread) = (o.hub, o.thread);
    let mut apps = hub.subscribe();
    let crowd: Vec<_> = (0..32)
        .map(|_| {
            tokio::spawn(async {
                loop {
                    std::hint::black_box((0..20_000).sum::<u64>());
                    tokio::task::yield_now().await;
                }
            })
        })
        .collect();
    for round in 0..50 {
        let turn = format!("turn {round}");
        let started = Event::TurnStarted {
            turn: turn.clone(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        };
        let completed = Event::TurnCompleted {
            turn,
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        };
        let last = hub.db().thread(thread).await.unwrap().unwrap().last_seq;
        let (reader, runner) = (hub.clone(), hub.clone());
        let racing = [
            tokio::spawn(async move {
                reader.mark_seen(thread, last).await?;
                reader.mark_unread(thread).await
            }),
            tokio::spawn(async move {
                runner.append(thread, None, 1, started).await?;
                runner.append(thread, None, 2, completed).await
            }),
        ];
        for done in racing {
            done.await.unwrap().unwrap();
        }
        let mut heard = None;
        crate::until(&hub, "apps hearing of the last change", || {
            while let Ok(out) = apps.try_recv() {
                if let Outbound::All(HubToApp::Thread { thread }) = &*out {
                    heard = Some(shown(thread.clone()));
                }
            }
            let (hub, heard) = (hub.clone(), heard.clone());
            async move { heard == hub.db().thread(thread).await.unwrap().map(shown) }
        })
        .await;
    }
    crowd.iter().for_each(|one| one.abort());
}
