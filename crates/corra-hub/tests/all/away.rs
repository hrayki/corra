use corra_hub::hub::{Outbound, ThreadChange, hash_token, new_token};
use corra_proto::app::HubToApp;
use corra_proto::runner::{HubMsg, RunnerMsg, RunningThread};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::uploads::{Offline, offline_computer};

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn text(s: &str) -> Vec<InputPart> {
    vec![InputPart::Text { text: s.into() }]
}

fn said(input: &[InputPart]) -> String {
    input
        .iter()
        .filter_map(|p| {
            if let InputPart::Text { text } = p {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect()
}

async fn computer(status: ThreadStatus) -> Offline {
    let o = offline_computer().await;
    o.hub
        .db()
        .modify_thread(o.thread, move |t| {
            t.status = status;
            true
        })
        .await
        .unwrap();
    o
}

async fn say(ws: &mut Ws, m: &RunnerMsg) {
    ws.send(Message::Text(serde_json::to_string(m).unwrap().into()))
        .await
        .unwrap();
}

async fn back(o: &Offline) -> Ws {
    back_running(o, &[]).await
}

async fn back_running(o: &Offline, threads: &[ThreadId]) -> Ws {
    let mut req = format!("{}/runner", o.base.replace("http://", "ws://"))
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "authorization",
        format!("Bearer {}", o.token).parse().unwrap(),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let hello = RunnerMsg::Hello {
        protocol: PROTOCOL_VERSION,
        info: MachineInfo {
            runner_api: Some(RUNNER_API),
            ..Default::default()
        },
        threads: threads
            .iter()
            .map(|t| RunningThread {
                thread: *t,
                last_seq: 0,
                status: ThreadStatus::Running,
                agents: None,
                commands: None,
            })
            .collect(),
        waiting: vec![],
        unsaved: vec![],
        fresh: false,
        copy: false,
        terms: vec![],
    };
    say(&mut ws, &hello).await;
    ws
}

async fn prompt(ws: &mut Ws) -> (String, String) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let msg = match ws.next().await {
                Some(Ok(Message::Text(t))) => serde_json::from_str::<HubMsg>(&t).unwrap(),
                Some(Ok(_)) => continue,
                other => panic!("the hub hung up: {other:?}"),
            };
            if let HubMsg::Prompt {
                input, delivery, ..
            } = msg
            {
                return (said(&input), delivery);
            }
            if let HubMsg::Request { id, .. } = msg {
                let done = RunnerMsg::Reply {
                    id,
                    ok: Some(serde_json::json!({ "ok": true, "log": "" })),
                    err: None,
                };
                say(ws, &done).await;
            }
        }
    })
    .await
    .expect("a prompt reached the computer")
}

async fn queued(o: &Offline) -> Vec<(String, Option<MachineId>)> {
    o.hub
        .queued(o.thread)
        .await
        .into_iter()
        .map(|q| (said(&q.input), q.waits_for))
        .collect()
}

async fn status(o: &Offline) -> ThreadStatus {
    o.hub.db().thread(o.thread).await.unwrap().unwrap().status
}

async fn connected(o: &Offline, now: bool) {
    let (hub, machine) = (o.hub.clone(), o.machine);
    crate::until(&o.hub, "the computer coming or going", move || {
        let hub = hub.clone();
        async move { hub.runner_connected(machine) == now }
    })
    .await;
}

async fn ends_turn(o: &Offline, turn: &str) {
    for event in [
        Event::TurnStarted {
            turn: turn.into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
        Event::TurnCompleted {
            turn: turn.into(),
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        },
    ] {
        o.hub.append(o.thread, None, now_ms(), event).await.unwrap();
    }
}

#[tokio::test]
async fn a_message_to_an_idle_thread_on_an_offline_computer_waits_and_goes_when_it_is_back() {
    let o = computer(ThreadStatus::Idle).await;
    o.hub
        .send(o.thread, text("hello from the train"), None, false)
        .await
        .unwrap();
    assert_eq!(
        queued(&o).await,
        [("hello from the train".to_string(), Some(o.machine))]
    );
    assert_eq!(status(&o).await, ThreadStatus::Idle);

    let mut ws = back(&o).await;
    assert_eq!(prompt(&mut ws).await.0, "hello from the train");
    assert!(queued(&o).await.is_empty());
}

async fn send(o: &Offline, words: &str, queue: bool) {
    let sent = o.hub.send(o.thread, text(words), None, queue).await;
    sent.unwrap();
}

async fn turn_began(ws: &mut Ws, o: &Offline, turn: &str) {
    let began = RunnerMsg::Event {
        thread: o.thread,
        seq: 1,
        ts: now_ms(),
        event: Event::TurnStarted {
            turn: turn.into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
    };
    say(ws, &began).await;
}

#[tokio::test]
async fn messages_sent_while_a_computer_is_away_go_into_one_turn_in_order() {
    let o = computer(ThreadStatus::Idle).await;
    send(&o, "first", false).await;
    send(&o, "queued", true).await;
    send(&o, "second", false).await;
    send(&o, "dropped", false).await;
    send(&o, "third", false).await;
    let dropped = o.hub.queued(o.thread).await[3].id.clone();
    o.hub.unqueue(o.thread, &dropped).await.unwrap().unwrap();

    let mut ws = back(&o).await;
    let (first, turn) = prompt(&mut ws).await;
    assert_eq!(first, "first");
    send(&o, "later", false).await;
    turn_began(&mut ws, &o, &turn).await;
    for next in ["second", "third", "later"] {
        assert_eq!(prompt(&mut ws).await.0, next);
    }
    assert_eq!(queued(&o).await, [("queued".to_string(), None)]);
    let heard = crate::heard_once_quiet(&mut ws).await;
    let slipped = |t: &String| matches!(serde_json::from_str(t), Ok(HubMsg::Prompt { .. }));
    assert!(!heard.iter().any(slipped), "{heard:?}");
}

#[tokio::test]
async fn messages_keep_their_order_when_the_computer_drops_halfway_after_a_failed_turn() {
    let o = computer(ThreadStatus::Error).await;
    for event in [
        Event::TurnStarted {
            turn: "bad".into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
        Event::TurnCompleted {
            turn: "bad".into(),
            outcome: TurnOutcome::Failed,
            usage: None,
            error: Some("overloaded".into()),
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        },
    ] {
        let failed = o.hub.append(o.thread, None, now_ms(), event);
        failed.await.unwrap();
    }
    for words in ["a", "b", "c"] {
        send(&o, words, false).await;
    }
    let mut ws = back(&o).await;
    let (a, turn) = prompt(&mut ws).await;
    assert_eq!(a, "a");
    turn_began(&mut ws, &o, &turn).await;
    let took = RunnerMsg::Took { delivery: turn };
    say(&mut ws, &took).await;
    assert_eq!(prompt(&mut ws).await.0, "b");
    drop(ws);
    connected(&o, false).await;
    send(&o, "d", false).await;

    let mut ws = back_running(&o, &[o.thread]).await;
    let running = RunnerMsg::ThreadStatus {
        thread: o.thread,
        status: ThreadStatus::Running,
    };
    say(&mut ws, &running).await;
    for next in ["b", "c", "d"] {
        assert_eq!(prompt(&mut ws).await.0, next);
    }
}

#[tokio::test]
async fn a_message_sent_while_away_waits_behind_the_one_the_computer_had_not_taken() {
    let o = computer(ThreadStatus::Idle).await;
    let mut ws = back(&o).await;
    connected(&o, true).await;
    o.hub.send(o.thread, text("A"), None, true).await.unwrap();
    let (first, delivery) = prompt(&mut ws).await;
    assert_eq!(first, "A");
    drop(ws);
    connected(&o, false).await;
    o.hub.send(o.thread, text("B"), None, true).await.unwrap();
    assert_eq!(queued(&o).await, [("B".to_string(), Some(o.machine))]);

    let mut ws = back(&o).await;
    let (again, redelivered) = prompt(&mut ws).await;
    assert_eq!((again.as_str(), &redelivered), ("A", &delivery));
    let a = redelivered;
    say(
        &mut ws,
        &RunnerMsg::Took {
            delivery: a.clone(),
        },
    )
    .await;
    say(
        &mut ws,
        &RunnerMsg::ThreadStatus {
            thread: o.thread,
            status: ThreadStatus::Running,
        },
    )
    .await;
    let (hub, thread) = (o.hub.clone(), o.thread);
    crate::until(&o.hub, "the runner's word reaching the hub", move || {
        let (hub, a) = (hub.clone(), a.clone());
        async move {
            let running = matches!(
                hub.db().thread(thread).await,
                Ok(Some(t)) if t.status == ThreadStatus::Running
            );
            running && hub.deliveries().await.iter().all(|(id, _)| *id != a)
        }
    })
    .await;
    assert_eq!(queued(&o).await, [("B".to_string(), None)]);

    ends_turn(&o, "a").await;
    assert_eq!(prompt(&mut ws).await.0, "B");
    assert!(queued(&o).await.is_empty());
}

#[tokio::test]
async fn a_message_sent_while_away_mid_turn_goes_once_the_left_turn_is_closed() {
    let o = computer(ThreadStatus::Running).await;
    o.hub.send(o.thread, text("B"), None, true).await.unwrap();
    assert_eq!(queued(&o).await, [("B".to_string(), Some(o.machine))]);

    let mut ws = back(&o).await;
    assert_eq!(prompt(&mut ws).await.0, "B");
    assert!(queued(&o).await.is_empty());
}

#[tokio::test]
async fn a_message_whose_turn_comes_as_the_computer_drops_goes_when_it_is_back() {
    let o = computer(ThreadStatus::Running).await;
    let ws = back_running(&o, &[o.thread]).await;
    connected(&o, true).await;
    o.hub.send(o.thread, text("B"), None, true).await.unwrap();
    assert_eq!(queued(&o).await, [("B".to_string(), None)]);
    drop(ws);
    connected(&o, false).await;
    ends_turn(&o, "a").await;
    assert_eq!(queued(&o).await, [("B".to_string(), Some(o.machine))]);

    let mut ws = back(&o).await;
    assert_eq!(prompt(&mut ws).await.0, "B");
    assert!(queued(&o).await.is_empty());
}

#[tokio::test]
async fn a_message_waiting_for_a_computer_being_removed_stays_queued_for_its_give_back() {
    let o = computer(ThreadStatus::Idle).await;
    o.hub
        .send(o.thread, text("the train plan"), None, true)
        .await
        .unwrap();
    o.hub
        .db()
        .retire_machine(o.machine, &hash_token(&new_token("removed")))
        .await
        .unwrap();
    o.hub.settle_strays(i64::MAX / 2).await.unwrap();
    assert_eq!(
        queued(&o).await,
        [("the train plan".to_string(), Some(o.machine))]
    );
}

#[tokio::test]
async fn messages_waiting_for_a_removed_computer_are_given_back_in_the_thread() {
    let o = computer(ThreadStatus::Idle).await;
    o.hub
        .send(o.thread, text("the train plan"), None, true)
        .await
        .unwrap();
    corra_hub::lifecycle::remove_paired(&o.hub, o.machine)
        .await
        .unwrap();
    assert!(queued(&o).await.is_empty());
    let notices: Vec<String> = o
        .hub
        .db()
        .events_after(o.thread, 0, 100)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| {
            if let Event::Notice { text, .. } = e.event {
                Some(text)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("the train plan"), "{notices:?}");

    o.hub
        .send(o.thread, text("still there?"), None, true)
        .await
        .unwrap_err();
    o.hub.settle_strays(now_ms() + 5 * 60 * 1000).await.unwrap();
    assert!(queued(&o).await.is_empty());
    assert_eq!(status(&o).await, ThreadStatus::Idle);
}

async fn settled_at(o: &Offline) -> Option<i64> {
    o.hub
        .db()
        .thread(o.thread)
        .await
        .unwrap()
        .unwrap()
        .settled_at
}

async fn settle(o: &Offline) {
    o.hub
        .change_thread(
            o.thread,
            ThreadChange {
                settled: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
}

async fn welcomed(
    o: &Offline,
    events: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<Outbound>>,
) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Ok(outbound) = events.recv().await
                && let Outbound::All(HubToApp::Machine { machine }) = outbound.as_ref()
                && machine.id == o.machine
                && machine.status == MachineStatus::Connected
            {
                return;
            }
        }
    })
    .await
    .expect("the computer was welcomed back");
}

#[tokio::test]
async fn settling_a_thread_drops_messages_waiting_for_its_offline_computer() {
    let o = computer(ThreadStatus::Idle).await;
    let mut ws = back(&o).await;
    connected(&o, true).await;
    o.hub.send(o.thread, text("A"), None, true).await.unwrap();
    let (first, _) = prompt(&mut ws).await;
    assert_eq!(first, "A");
    drop(ws);
    connected(&o, false).await;
    o.hub.send(o.thread, text("B"), None, true).await.unwrap();
    assert_eq!(o.hub.deliveries().await.len(), 1);
    assert_eq!(queued(&o).await, [("B".to_string(), Some(o.machine))]);

    let mut events = o.hub.subscribe();
    settle(&o).await;
    assert!(settled_at(&o).await.is_some());
    assert!(
        o.hub.deliveries().await.is_empty(),
        "settling left an undelivered message waiting"
    );
    assert!(
        queued(&o).await.is_empty(),
        "settling left a queued message waiting for the offline computer"
    );

    let mut ws = back(&o).await;
    welcomed(&o, &mut events).await;
    assert!(
        settled_at(&o).await.is_some(),
        "reconnecting reopened a settled thread"
    );

    o.hub.send(o.thread, text("C"), None, true).await.unwrap();
    assert_eq!(prompt(&mut ws).await.0, "C");
    assert!(settled_at(&o).await.is_none());
}

#[tokio::test]
async fn an_app_that_comes_back_learns_which_messages_are_still_on_their_way() {
    let o = computer(ThreadStatus::Idle).await;
    let mut runner = back(&o).await;
    crate::until(&o.hub, "the computer connecting", async || {
        o.hub.runner_connected(o.machine)
    })
    .await;
    o.hub
        .send(o.thread, text("plan the trip"), None, false)
        .await
        .unwrap();
    let (_, id) = prompt(&mut runner).await;
    let url = format!("{}/app", o.base.replace("http://", "ws://"));
    let (mut app, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let mut sending = async || {
        let call =
            serde_json::json!({ "op": "subscribe", "id": 1, "thread": o.thread, "after_seq": 0 });
        app.send(Message::Text(call.to_string().into()))
            .await
            .unwrap();
        loop {
            let m = app.next().await.unwrap().unwrap();
            let v: serde_json::Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
            if v["t"] == "reply" {
                return v["ok"]["sending"].clone();
            }
        }
    };
    assert_eq!(sending().await, serde_json::json!([id]));

    let mut apps = o.hub.subscribe();
    let settled = ThreadChange {
        settled: Some(true),
        ..Default::default()
    };
    o.hub.change_thread(o.thread, settled).await.unwrap();
    let told = std::iter::from_fn(|| apps.try_recv().ok()).any(|out| {
        matches!(&*out, Outbound::Thread(_, HubToApp::TakenBack { messages, .. }) if *messages == [id.clone()])
    });
    assert!(told, "settling dropped the message without a word");
    assert_eq!(sending().await, serde_json::json!([]));
}

#[tokio::test]
async fn a_computer_that_comes_back_stops_only_the_agents_of_threads_deleted_meanwhile() {
    let o = computer(ThreadStatus::Idle).await;
    let made_offline = new_id();
    let row = o.hub.db().thread(o.thread).await.unwrap().unwrap();
    let deleted = Thread {
        id: new_id(),
        ..row
    };
    o.hub.db().insert_thread(&deleted).await.unwrap();
    o.hub.remove_thread(deleted.id).await.unwrap();

    let mut ws = back_running(&o, &[o.thread, deleted.id, made_offline]).await;
    let stopped: Vec<ThreadId> = crate::heard_once_quiet(&mut ws)
        .await
        .iter()
        .filter_map(|m| {
            let HubMsg::Stop { thread } = serde_json::from_str(m).unwrap() else {
                return None;
            };
            Some(thread)
        })
        .collect();
    assert_eq!(stopped, [deleted.id]);
}

#[tokio::test]
async fn a_message_whose_computer_drops_as_it_goes_out_is_sent_when_it_is_back() {
    let o = computer(ThreadStatus::Idle).await;
    let mut ws = back(&o).await;
    connected(&o, true).await;
    o.hub.send(o.thread, text("A"), None, true).await.unwrap();
    loop {
        let m = ws.next().await.unwrap().unwrap();
        let Ok(HubMsg::Request { .. }) = serde_json::from_str(m.to_text().unwrap_or_default())
        else {
            continue;
        };
        break;
    }
    drop(ws);
    connected(&o, false).await;
    crate::all_quiet().await;
    assert_eq!(status(&o).await, ThreadStatus::Idle);

    let mut ws = back(&o).await;
    assert_eq!(prompt(&mut ws).await.0, "A");
}

#[tokio::test]
async fn a_message_sent_while_away_goes_after_the_ones_already_queued() {
    let o = computer(ThreadStatus::Idle).await;
    let ws = back_running(&o, &[o.thread]).await;
    connected(&o, true).await;
    let started = Event::TurnStarted {
        turn: "a".into(),
        input: vec![],
        settings: AgentSettings::default(),
        cause: None,
    };
    let run = o.hub.append(o.thread, None, now_ms(), started);
    run.await.unwrap();
    o.hub.send(o.thread, text("A"), None, true).await.unwrap();
    assert_eq!(queued(&o).await, [("A".to_string(), None)]);
    drop(ws);
    connected(&o, false).await;
    o.hub.send(o.thread, text("B"), None, true).await.unwrap();

    let mut ws = back(&o).await;
    let (first, delivery) = prompt(&mut ws).await;
    assert_eq!(first, "A");
    ends_turn(&o, &delivery).await;
    assert_eq!(prompt(&mut ws).await.0, "B");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn messages_sent_just_as_the_computer_connects_all_reach_it() {
    let o = computer(ThreadStatus::Idle).await;
    let like = o.hub.db().thread(o.thread).await.unwrap().unwrap();
    let mut threads = vec![];
    for _ in 0..60 {
        let t = Thread {
            id: new_id(),
            ..like.clone()
        };
        o.hub.db().insert_thread(&t).await.unwrap();
        threads.push(t.id);
    }
    let (began, sending) = tokio::sync::oneshot::channel();
    let sender = tokio::spawn({
        let (hub, threads) = (o.hub.clone(), threads.clone());
        async move {
            let mut began = Some(began);
            for (i, t) in threads.into_iter().enumerate() {
                if i == 10 {
                    began.take().unwrap().send(()).unwrap();
                }
                hub.send(t, text(&t.to_string()), None, false)
                    .await
                    .unwrap();
            }
        }
    });
    sending.await.unwrap();
    let mut ws = back(&o).await;
    let mut missing: std::collections::HashSet<_> =
        threads.iter().map(ToString::to_string).collect();
    while !missing.is_empty() {
        let (said, _) = prompt(&mut ws).await;
        missing.remove(&said);
    }
    sender.await.unwrap();
}

#[tokio::test]
async fn a_machine_still_on_a_turn_the_hub_closed_is_told_to_stop_it() {
    let o = computer(ThreadStatus::Running).await;
    let started = Event::TurnStarted {
        turn: "t1".into(),
        input: text("write it"),
        settings: AgentSettings::default(),
        cause: None,
    };
    o.hub
        .append(o.thread, Some(1), now_ms(), started)
        .await
        .unwrap();
    assert!(o.hub.close_open_turn(o.thread).await.unwrap());
    let mut ws = back_running(&o, &[o.thread]).await;
    let told = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(Ok(m)) = ws.next().await {
            let Message::Text(t) = m else { continue };
            if let HubMsg::Interrupt { thread, turn } = serde_json::from_str(&t).unwrap() {
                return Some((thread, turn));
            }
        }
        None
    });
    assert_eq!(told.await, Ok(Some((o.thread, Some("t1".into())))));
}
