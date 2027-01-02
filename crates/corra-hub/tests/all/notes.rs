use std::time::Duration;

use corra_hub::calls::exec_call;
use corra_hub::hub::HubRef;
use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::rig::*;

const NEWS: &str = "[corra] CI is red.";

async fn say(r: &Rig) {
    r.hub.say_if_open(r.worker.id, NEWS.into()).await.unwrap();
}

async fn stop(hub: &HubRef, thread: ThreadId) -> Value {
    let call = json!({ "op": "interrupt", "thread": thread });
    exec_call(hub, serde_json::from_value(call).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn stop_keeps_the_hubs_own_notes_and_the_next_turn_hears_them() {
    let mut r = rig().await;
    turn_ends(&r.hub, r.worker.id, "t1").await;
    r.hub
        .set_thread_status(r.worker.id, ThreadStatus::Starting)
        .await
        .unwrap();
    say(&r).await;
    corra_hub::reminders::schedule(
        &r.hub,
        r.worker.id,
        now_ms() + 20_000,
        "look again",
        now_ms(),
    )
    .await
    .unwrap();
    corra_hub::reminders::fire_due(&r.hub, now_ms() + 30_000)
        .await
        .unwrap();
    user_says(&r.hub, r.worker.id, "my own words").await;
    let unsent = stop(&r.hub, r.worker.id).await;
    let texts: Vec<&str> = unsent["unsent"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| q["input"][0]["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["my own words"]);
    r.hub
        .runner_status(r.worker.id, ThreadStatus::Idle)
        .await
        .unwrap();
    r.hub
        .set_thread_status(r.worker.id, ThreadStatus::Idle)
        .await
        .unwrap();
    assert_eq!(quiet(&mut r).await, [""; 0]);

    turn_starts(&r.hub, r.worker.id, "t2").await;
    let (one, two) = (told(&mut r).await, told(&mut r).await);
    let both = format!("{one}{two}");
    assert!(both.contains(NEWS) && both.contains("look again"), "{both}");
}

#[tokio::test]
async fn a_note_the_agent_gave_back_unread_is_told_once_in_the_next_turn() {
    for (back_in_its_turn, back_after_it, outcome) in [
        (true, false, TurnOutcome::Completed),
        (false, true, TurnOutcome::Interrupted),
        (false, false, TurnOutcome::Interrupted),
    ] {
        let mut r = rig().await;
        say(&r).await;
        let (text, id) = loop {
            let msg = r.runner.recv().await.unwrap();
            answer(&r.hub, r.cloud, &msg);
            if let HubMsg::Prompt {
                input, delivery, ..
            } = msg
            {
                break (input, delivery);
            }
        };
        crate::all_quiet().await;
        let item = format!("{id}:input");
        let read = Event::ItemCompleted {
            turn: "t1".into(),
            item: Item {
                id: item.clone(),
                parent: None,
                body: ItemBody::UserMessage { content: text },
            },
        };
        let ended = Event::TurnCompleted {
            turn: "t1".into(),
            outcome,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        };
        let unread = Event::Unread { item };
        let events = [
            Some(read),
            back_in_its_turn.then(|| unread.clone()),
            Some(ended),
            back_after_it.then_some(unread),
        ];
        for event in events.into_iter().flatten() {
            r.hub
                .append(r.worker.id, None, now_ms(), event)
                .await
                .unwrap();
        }
        assert_eq!(quiet(&mut r).await, [""; 0]);
        turn_starts(&r.hub, r.worker.id, "t2").await;
        if back_in_its_turn || back_after_it {
            assert!(told(&mut r).await.contains(NEWS));
        }
        assert_eq!(quiet(&mut r).await, [""; 0]);
    }
}

#[tokio::test]
async fn a_note_on_its_way_to_a_connected_machine_is_not_sent_again_after_a_restart() {
    let mut r = rig().await;
    turn_ends(&r.hub, r.worker.id, "t1").await;
    say(&r).await;
    loop {
        let msg = r.runner.recv().await.unwrap();
        answer(&r.hub, r.cloud, &msg);
        if let HubMsg::Prompt { input, .. } = msg {
            assert_eq!(text_of(&input), NEWS);
            break;
        }
    }
    r.hub.redeliver_left().await;
    assert_eq!(quiet(&mut r).await, [""; 0], "the note went out twice");
}

#[tokio::test]
async fn a_flood_of_statuses_reaches_the_app_as_a_few_with_the_newest_last() {
    let r = rig().await;
    let mut news = r.hub.subscribe();
    let (tx, _acks) = mpsc::unbounded_channel();
    for n in 1..=300 {
        let msg = RunnerMsg::Status {
            thread: r.worker.id,
            status: json!({ "kind": "status", "background": n }),
        };
        r.hub.from_runner(r.cloud, &tx, msg).await.unwrap();
    }
    let mut seen = vec![];
    while seen.last() != Some(&300) {
        let out = tokio::time::timeout(Duration::from_secs(5), news.recv())
            .await
            .expect("the newest status never came")
            .unwrap();
        if let corra_hub::hub::Outbound::Thread(_, m) = &*out {
            let m = serde_json::to_value(m).unwrap();
            if m["t"] == "status" {
                seen.push(m["status"]["background"].as_i64().unwrap());
            }
        }
    }
    assert!(seen.len() < 60, "{} statuses went out", seen.len());
    assert!(seen.is_sorted(), "{seen:?}");
}

#[tokio::test]
async fn a_machine_cannot_change_what_only_the_hub_knows_of_a_thread() {
    let r = rig().await;
    let (tx, _acks) = mpsc::unbounded_channel();
    let status = json!({
        "kind": "status",
        "background": 7,
        "reminders": [{ "id": "r", "at": 1, "message": "call me", "created_at": 1 }],
        "continue_at": 5,
        "continue_off": true
    });
    let msg = RunnerMsg::Status {
        thread: r.worker.id,
        status,
    };
    r.hub.from_runner(r.cloud, &tx, msg).await.unwrap();
    let kept = r.hub.live_status(r.worker.id).await.unwrap();
    assert_eq!(kept["background"], 7);
    assert_eq!(kept["reminders"], json!([]));
    assert_eq!(kept["continue_at"], 0);
    assert_eq!(kept["continue_off"], false);
}

async fn notices(hub: &HubRef, thread: ThreadId) -> String {
    let events = hub.db().events_after(thread, 0, 1000).await.unwrap();
    let said: Vec<String> = events
        .into_iter()
        .filter_map(|e| {
            if let Event::Notice { text, .. } = e.event {
                Some(text)
            } else {
                None
            }
        })
        .collect();
    said.join("\n")
}

#[tokio::test]
async fn a_removed_computer_hands_back_the_users_words_and_keeps_the_hubs() {
    let r = rig().await;
    let laptop = machine(&r.hub, "laptop", EXISTING_PROVIDER, None).await;
    let home = r.hub.computer_project(laptop.id).await.unwrap();
    let local = thread(&r.hub, home.id, laptop.id, "local work").await;
    r.hub.say_if_open(local.id, NEWS.into()).await.unwrap();
    user_says(&r.hub, local.id, "my own words").await;
    corra_hub::lifecycle::remove_paired(&r.hub, laptop.id)
        .await
        .unwrap();
    let said = notices(&r.hub, local.id).await;
    assert!(said.contains("my own words"), "{said}");
    assert!(!said.contains(NEWS), "{said}");
}
