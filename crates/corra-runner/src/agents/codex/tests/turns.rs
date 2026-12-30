use super::*;

fn key() -> Vec<(String, String)> {
    vec![("OPENAI_API_KEY".into(), "sk-test".into())]
}

fn send(rig: &Rig, text: &str) {
    rig.cmds
        .send(SessionCmd::Send {
            id: corra_proto::message_id(None),
            input: say(text),
            settings: None,
            note: None,
        })
        .unwrap();
}

fn count(events: &[AgentOut], f: impl Fn(&Event) -> bool) -> usize {
    events
        .iter()
        .filter(|o| matches!(o, AgentOut::Event(e) if f(e)))
        .count()
}

fn starts(events: &[AgentOut]) -> usize {
    count(events, |e| matches!(e, Event::TurnStarted { .. }))
}

fn ends(events: &[AgentOut]) -> usize {
    count(events, |e| matches!(e, Event::TurnCompleted { .. }))
}

fn stopped(events: &[AgentOut]) -> usize {
    count(events, |e| {
        matches!(
            e,
            Event::TurnCompleted {
                outcome: TurnOutcome::Interrupted,
                ..
            }
        )
    })
}

fn said_by_user(events: &[AgentOut], text: &str) -> Vec<String> {
    events
        .iter()
        .filter_map(|o| {
            if let AgentOut::Event(Event::ItemCompleted { item, .. }) = o
                && let ItemBody::UserMessage { content } = &item.body
                && *content == say(text)
            {
                return Some(item.id.clone());
            }
            None
        })
        .collect()
}

fn unread(events: &[AgentOut]) -> Vec<String> {
    events
        .iter()
        .filter_map(|o| {
            let AgentOut::Event(Event::Unread { item }) = o else {
                return None;
            };
            Some(item.clone())
        })
        .collect()
}

fn nested(events: &[AgentOut], needle: &str) -> Vec<Option<String>> {
    let mut out = vec![];
    for o in events {
        if let AgentOut::Event(Event::ItemCompleted { item, .. })
        | AgentOut::Event(Event::ItemStarted { item, .. }) = o
            && serde_json::to_string(&item.body)
                .unwrap_or_default()
                .contains(needle)
        {
            out.push(item.parent.clone());
        }
        if let AgentOut::Delta {
            parent,
            delta: corra_proto::Delta::Text { text },
            ..
        } = o
            && text.contains(needle)
        {
            out.push(parent.clone());
        }
    }
    out
}

fn results(events: &[AgentOut]) -> Vec<(Option<String>, String, String)> {
    events
        .iter()
        .filter_map(|o| {
            if let AgentOut::Event(Event::ItemCompleted { item, .. }) = o
                && let ItemBody::TaskResult { status, text, .. } = &item.body
            {
                return Some((item.parent.clone(), status.clone(), text.clone()));
            }
            None
        })
        .collect()
}

fn agent_rows(events: &[AgentOut], id: &str) -> Vec<(ToolStatus, Option<String>, bool)> {
    events
        .iter()
        .filter_map(|o| {
            if let AgentOut::Event(
                Event::ItemCompleted { item, .. } | Event::ItemStarted { item, .. },
            ) = o
                && item.id == id
                && let ItemBody::ToolCall {
                    status,
                    output,
                    subagent,
                    ..
                } = &item.body
            {
                return Some((
                    *status,
                    output.as_ref().map(|o| o.text.clone()),
                    subagent.as_ref().is_some_and(|s| s.background),
                ));
            }
            None
        })
        .collect()
}

fn turn_pairs(log: &[Value], method: &str, key: &str) -> Vec<(String, String)> {
    logged(log, method)
        .iter()
        .map(|m| {
            (
                m["params"]["threadId"].as_str().unwrap_or("").to_string(),
                m["params"][key].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

fn idle_between_turns(events: &[AgentOut]) -> bool {
    let mut ended = false;
    for o in events {
        if matches!(o, AgentOut::Event(Event::TurnCompleted { .. })) {
            ended = true;
        } else if ended && matches!(o, AgentOut::Event(Event::TurnStarted { .. })) {
            return false;
        } else if ended && matches!(o, AgentOut::Status(ThreadStatus::Idle)) {
            return true;
        }
    }
    false
}

fn background_work(events: &[AgentOut]) -> Vec<usize> {
    events
        .iter()
        .filter_map(|o| {
            let AgentOut::Event(Event::Status { work: Some(w), .. }) = o else {
                return None;
            };
            Some(w.len())
        })
        .collect()
}

#[tokio::test]
async fn subagent_output_and_failure_stay_under_their_task_and_never_close_the_parent_turn() {
    let mut rig = start("children", key(), |_| {}, say("review it"));
    rig.until(|events| results(events).len() == 2 && background_work(events).last() == Some(&0))
        .await;
    let (events, _log, _) = rig.finish().await;
    assert_eq!(starts(&events), 1, "a subagent opened a turn: {events:#?}");
    let outcomes: Vec<_> = events
        .iter()
        .filter_map(|o| {
            let AgentOut::Event(Event::TurnCompleted { outcome, error, .. }) = o else {
                return None;
            };
            Some((*outcome, error.clone()))
        })
        .collect();
    assert_eq!(outcomes.first(), Some(&(TurnOutcome::Completed, None)));
    assert!(
        !events
            .iter()
            .any(|o| matches!(o, AgentOut::Status(ThreadStatus::Error))),
        "{events:#?}"
    );
    assert!(
        !events
            .iter()
            .any(|o| matches!(o, AgentOut::Title(t) if t == "Child name")),
        "a subagent renamed the thread"
    );
    let parents = nested(&events, "child says hi");
    assert!(!parents.is_empty(), "{events:#?}");
    assert!(
        parents.iter().all(|p| p.as_deref() == Some("col-1")),
        "{parents:?}"
    );
    assert_eq!(
        results(&events),
        vec![
            (
                Some("col-1".to_string()),
                "failed".to_string(),
                "Child boom".to_string()
            ),
            (
                Some("col-3".to_string()),
                "completed".to_string(),
                "background result".to_string()
            ),
        ],
        "each subagent's task should end with its result in plain words"
    );
    for row in ["col-1", "col-3"] {
        assert!(
            agent_rows(&events, row)
                .iter()
                .all(|(_, _, background)| *background),
            "{row} reads as done once spawned: {:?}",
            agent_rows(&events, row)
        );
    }
    assert_eq!(
        agent_rows(&events, "col-2").last(),
        Some(&(ToolStatus::Failed, Some("Child boom".to_string()), false)),
        "the wait row should say why in plain words"
    );
    assert_eq!(nested(&events, "parent done"), vec![None, None]);
    assert!(nested(&events, "stale parent").is_empty(), "{events:#?}");
    let background = nested(&events, "background result");
    assert!(
        background.iter().all(|p| p.as_deref() == Some("col-3")),
        "{background:?}"
    );
    let contexts: Vec<u64> = events
        .iter()
        .filter_map(|o| {
            let AgentOut::Event(Event::Status {
                context: Some(c), ..
            }) = o
            else {
                return None;
            };
            Some(c.used_tokens)
        })
        .collect();
    assert!(
        !contexts.contains(&9_000_000),
        "a subagent's usage became the thread's context: {contexts:?}"
    );
    let work = background_work(&events);
    assert!(work.iter().any(|n| *n > 0), "{work:?}");
}

#[tokio::test]
async fn a_subagent_approval_reaches_the_user_and_its_answer_unblocks_it() {
    let mut rig = start("child_ask", key(), |_| {}, say("review it"));
    rig.auto_answer = true;
    rig.until(turn_completed).await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(
        replies(&log, 9201)
            .first()
            .map(|r| r["result"]["decision"].clone()),
        Some(json!("accept")),
        "{log:?}"
    );
    assert_eq!(
        count(&events, |e| matches!(e, Event::Request { .. })),
        1,
        "{events:#?}"
    );
    assert_eq!(starts(&events), 1, "{events:#?}");
    assert_eq!(nested(&events, "child finished"), vec![None]);
}

#[tokio::test]
async fn a_subagent_approval_in_bypass_mode_is_accepted_without_asking() {
    let mut rig = start(
        "child_ask",
        key(),
        |s| s.settings.permission_mode = Some("bypassPermissions".into()),
        say("review it"),
    );
    rig.until(turn_completed).await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(
        replies(&log, 9201)
            .first()
            .map(|r| r["result"]["decision"].clone()),
        Some(json!("accept")),
        "{log:?}"
    );
    assert_eq!(count(&events, |e| matches!(e, Event::Request { .. })), 0);
    assert_eq!(starts(&events), 1, "{events:#?}");
}

#[tokio::test]
async fn send_now_and_stop_reach_the_parent_turn_and_its_running_subagent() {
    let mut rig = start("child_stop", key(), |_| {}, say("review it"));
    rig.until(|events| texts(events).join("").contains("child working"))
        .await;
    send(&rig, "also check the tests");
    rig.until(|events| !said_by_user(events, "also check the tests").is_empty())
        .await;
    rig.cmds.send(SessionCmd::Interrupt).unwrap();
    rig.until(|events| stopped(events) == 1 && texts(events).join("").contains("late child"))
        .await;
    rig.until(|events| {
        events.iter().any(
            |o| matches!(o, AgentOut::Event(Event::Status { work: Some(w), .. }) if w.is_empty()),
        ) && events
            .iter()
            .any(|o| matches!(o, AgentOut::Title(t) if t == "late request answered"))
    })
    .await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(
        turn_pairs(&log, "turn/steer", "expectedTurnId"),
        vec![("thread-1".to_string(), "turn-1".to_string())]
    );
    let interrupts = turn_pairs(&log, "turn/interrupt", "turnId");
    assert!(
        interrupts.contains(&("thread-1".into(), "turn-1".into())),
        "{interrupts:?}"
    );
    assert!(
        interrupts.contains(&("child-1".into(), "child-turn-1".into())),
        "{interrupts:?}"
    );
    assert!(unread(&events).is_empty(), "{events:#?}");
    assert_eq!(starts(&events), 1, "{events:#?}");
    assert_eq!(count(&events, |e| matches!(e, Event::Request { .. })), 0);
    let late = replies(&log, 9301);
    assert_eq!(late.len(), 1, "a late subagent request hung: {log:?}");
    assert_eq!(late[0]["result"]["decision"], "cancel");
    assert!(
        nested(&events, "late child")
            .iter()
            .all(|p| p.as_deref() == Some("col-1"))
    );
    assert_eq!(
        results(&events)
            .into_iter()
            .map(|(parent, status, _)| (parent, status))
            .collect::<Vec<_>>(),
        vec![(Some("col-1".to_string()), "stopped".to_string())],
        "a stopped subagent should read as stopped"
    );
}

#[tokio::test]
async fn stop_and_send_now_before_codex_names_the_turn_wait_for_its_id() {
    let mut rig = start("late_start", key(), |_| {}, say("first"));
    rig.until(|events| starts(events) == 1).await;
    send(&rig, "now");
    rig.cmds.send(SessionCmd::Interrupt).unwrap();
    rig.until(|events| stopped(events) == 1).await;
    let (events, log, _) = rig.finish().await;
    assert!(logged(&log, "turn/steer").is_empty(), "{log:?}");
    assert_eq!(
        turn_pairs(&log, "turn/interrupt", "turnId"),
        vec![("thread-1".to_string(), "turn-1".to_string())]
    );
    let shown = said_by_user(&events, "now");
    assert_eq!(shown.len(), 1, "{events:#?}");
    assert_eq!(unread(&events), shown);
}

#[tokio::test]
async fn send_now_before_the_turn_id_steers_once_it_arrives_and_later_turns_never_reuse_an_old_id()
{
    let mut rig = start("late_start", key(), |_| {}, say("first"));
    rig.until(|events| starts(events) == 1).await;
    send(&rig, "early");
    rig.until(|events| texts(events).join("").contains("working turn-1"))
        .await;
    rig.cmds.send(SessionCmd::Interrupt).unwrap();
    rig.until(|events| stopped(events) == 1).await;
    send(&rig, "second");
    rig.until(|events| starts(events) == 2).await;
    send(&rig, "now2");
    rig.cmds.send(SessionCmd::Interrupt).unwrap();
    rig.until(|events| stopped(events) == 2).await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(
        turn_pairs(&log, "turn/steer", "expectedTurnId"),
        vec![("thread-1".to_string(), "turn-1".to_string())]
    );
    assert_eq!(
        turn_pairs(&log, "turn/interrupt", "turnId"),
        vec![
            ("thread-1".to_string(), "turn-1".to_string()),
            ("thread-1".to_string(), "turn-2".to_string())
        ]
    );
    assert_eq!(said_by_user(&events, "early").len(), 1);
    assert_eq!(unread(&events), said_by_user(&events, "now2"));
}

#[tokio::test]
async fn a_message_sent_during_compaction_waits_and_becomes_the_next_turn() {
    let mut rig = start("compact_hold", key(), |_| {}, say("/compact"));
    rig.until(|events| starts(events) == 1).await;
    send(&rig, "after compact");
    rig.until(|events| ends(events) == 2).await;
    let (events, log, _) = rig.finish().await;
    assert!(logged(&log, "turn/steer").is_empty(), "{log:?}");
    let starts_logged = logged(&log, "turn/start");
    assert_eq!(starts_logged.len(), 1, "{log:?}");
    assert_eq!(
        starts_logged[0]["params"]["input"][0]["text"],
        "after compact"
    );
    assert!(unread(&events).is_empty(), "{events:#?}");
    let ids = said_by_user(&events, "after compact");
    assert_eq!(ids.len(), 1, "the held message showed twice: {events:#?}");
    let second = events.iter().rev().find_map(|o| {
        let AgentOut::Event(Event::TurnStarted { turn, .. }) = o else {
            return None;
        };
        Some(turn.clone())
    });
    let second = second.unwrap();
    assert!(
        ids.iter().all(|id| *id == format!("{second}:input")),
        "{ids:?} vs {second}"
    );
    assert!(!idle_between_turns(&events), "{events:#?}");
}

#[tokio::test]
async fn a_steer_that_lost_the_race_with_the_turn_end_becomes_the_next_turn() {
    let mut rig = start("steer_race", key(), |_| {}, say("first"));
    rig.until(|events| texts(events).join("").contains("working turn-1"))
        .await;
    send(&rig, "racing");
    rig.until(|events| ends(events) == 2).await;
    let (events, log, _) = rig.finish().await;
    let starts_logged = logged(&log, "turn/start");
    assert_eq!(starts_logged.len(), 2, "{log:?}");
    assert_eq!(starts_logged[1]["params"]["input"][0]["text"], "racing");
    assert!(unread(&events).is_empty(), "{events:#?}");
    assert!(!idle_between_turns(&events), "{events:#?}");
    assert_eq!(said_by_user(&events, "racing").len(), 1, "{events:#?}");
}

#[tokio::test]
async fn only_a_new_parent_turn_wakes_the_thread_and_stale_output_is_dropped() {
    let mut rig = start("wake", key(), |_| {}, say("first"));
    rig.until(|events| ends(events) == 2).await;
    let (events, _log, _) = rig.finish().await;
    let causes: Vec<_> = events
        .iter()
        .filter_map(|o| {
            let AgentOut::Event(Event::TurnStarted { cause, .. }) = o else {
                return None;
            };
            Some(cause.is_some())
        })
        .collect();
    assert_eq!(causes, [false, true]);
    assert!(nested(&events, "stale words").is_empty(), "{events:#?}");
    assert!(!nested(&events, "woke up").is_empty());
}

#[tokio::test]
async fn a_message_held_for_a_question_shows_once_when_it_is_steered() {
    let mut rig = start("question", key(), |_| {}, say("do it"));
    rig.until(|events| count(events, |e| matches!(e, Event::Request { .. })) == 1)
        .await;
    send(&rig, "while asked");
    rig.auto_answer = true;
    rig.answer_requests();
    rig.until(|events| turn_completed(events) && !said_by_user(events, "while asked").is_empty())
        .await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(logged(&log, "turn/steer").len(), 1, "{log:?}");
    assert_eq!(said_by_user(&events, "while asked").len(), 1, "{events:#?}");
}

#[tokio::test]
async fn a_steer_still_in_flight_when_stop_lands_comes_back_instead_of_starting_a_turn() {
    let mut rig = start("steer_stop", key(), |_| {}, say("first"));
    rig.until(|events| texts(events).join("").contains("working"))
        .await;
    send(&rig, "too late");
    rig.cmds.send(SessionCmd::Interrupt).unwrap();
    rig.until(|events| !unread(events).is_empty()).await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(logged(&log, "turn/start").len(), 1, "{log:?}");
    assert_eq!(starts(&events), 1, "{events:#?}");
    let shown = said_by_user(&events, "too late");
    assert_eq!(shown.len(), 1, "{events:#?}");
    assert_eq!(unread(&events), shown);
}

#[tokio::test]
async fn subagents_seen_early_are_anchored_and_a_late_approval_is_asked_on_the_last_turn() {
    let mut rig = start("child_late", key(), |_| {}, say("review it"));
    rig.auto_answer = true;
    rig.until(|events| turn_completed(events) && texts(events).join("").contains("heard back"))
        .await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(
        replies(&log, 9402).first().map(|r| r["result"].clone()),
        Some(json!({ "answers": {} })),
        "an empty question was left unanswered: {log:?}"
    );
    assert_eq!(
        replies(&log, 9401)
            .first()
            .map(|r| r["result"]["decision"].clone()),
        Some(json!("accept")),
        "a background subagent's approval never reached the user: {log:?}"
    );
    let first = events.iter().find_map(|o| {
        let AgentOut::Event(Event::TurnStarted { turn, .. }) = o else {
            return None;
        };
        Some(turn.clone())
    });
    let asked: Vec<_> = events
        .iter()
        .filter_map(|o| {
            let AgentOut::Event(Event::Request { turn, .. }) = o else {
                return None;
            };
            Some(Some(turn.clone()))
        })
        .collect();
    assert_eq!(asked, vec![first], "{events:#?}");
    assert_eq!(starts(&events), 1, "{events:#?}");
    assert!(
        nested(&events, "early child")
            .iter()
            .all(|p| p.as_deref() == Some("subagent:child-9"))
    );
    assert!(
        events.iter().any(|o| matches!(o, AgentOut::Event(Event::ItemCompleted { item, .. }) if item.id == "subagent:child-9")),
        "the stand-in for an early subagent was left running"
    );
}

#[tokio::test]
async fn a_subagent_first_seen_after_stop_is_stopped_too() {
    let mut rig = start("child_after_stop", key(), |_| {}, say("review it"));
    rig.until(|events| texts(events).join("").contains("working"))
        .await;
    rig.cmds.send(SessionCmd::Interrupt).unwrap();
    rig.until(|events| {
        events.iter().any(
            |o| matches!(o, AgentOut::Event(Event::Status { work: Some(w), .. }) if w.is_empty()),
        )
    })
    .await;
    let (_events, log, _) = rig.finish().await;
    assert!(
        turn_pairs(&log, "turn/interrupt", "turnId")
            .contains(&("child-7".to_string(), "child-turn-7".to_string())),
        "{log:?}"
    );
}

#[tokio::test]
async fn a_stop_that_crosses_the_turn_end_leaves_no_warning() {
    let mut rig = start("stop_crossed", key(), |_| {}, say("work"));
    rig.until(|events| texts(events).join("").contains("working"))
        .await;
    rig.cmds.send(SessionCmd::Interrupt).unwrap();
    rig.until(turn_completed).await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(logged(&log, "turn/interrupt").len(), 1, "{log:?}");
    assert_eq!(ends(&events), 1, "{events:#?}");
    assert!(
        !events
            .iter()
            .any(|o| matches!(o, AgentOut::Event(Event::Notice { .. }))),
        "a turn that ended on its own was reported as not interrupted: {events:#?}"
    );
}

#[tokio::test]
async fn subagents_of_a_turn_that_wakes_after_stop_are_left_to_run() {
    let mut rig = start("wake_stop", key(), |_| {}, say("review it"));
    rig.until(|events| texts(events).join("").contains("child working"))
        .await;
    rig.cmds.send(SessionCmd::Interrupt).unwrap();
    rig.until(|events| ends(events) == 2).await;
    let (events, log, _) = rig.finish().await;
    let interrupted = turn_pairs(&log, "turn/interrupt", "threadId");
    assert!(
        !interrupted.iter().any(|(thread, _)| thread == "child-5"),
        "a subagent of a turn that woke on its own was stopped: {interrupted:?}"
    );
    assert!(
        results(&events).contains(&(
            Some("col-5".to_string()),
            "completed".to_string(),
            "fresh child".to_string()
        )),
        "{events:#?}"
    );
}

#[tokio::test]
async fn an_outage_is_told_once_and_a_single_reconnect_not_at_all() {
    let mut rig = start("reconnecting", key(), |_| {}, say("go"));
    rig.until(turn_completed).await;
    let (events, _, _) = rig.finish().await;
    assert_eq!(count(&events, |e| matches!(e, Event::Notice { .. })), 1);
}

fn work(events: &[AgentOut]) -> Vec<String> {
    let last = events.iter().rev().find_map(|o| match o {
        AgentOut::Event(Event::Status {
            work: Some(work), ..
        }) => Some(work.iter().map(|w| w.id.clone()).collect()),
        _ => None,
    });
    last.unwrap_or_default()
}

fn rows_ended(events: &[AgentOut]) -> Vec<(String, String)> {
    events
        .iter()
        .filter_map(|o| match o {
            AgentOut::Event(Event::ItemCompleted { turn, item })
                if matches!(item.body, ItemBody::ToolCall { .. }) =>
            {
                Some((item.id.clone(), turn.clone()))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_command_left_running_shows_until_it_ends_and_can_be_stopped_alone() {
    let mut rig = start("left", key(), |_| {}, say("serve it"));
    rig.until(|e| ends(e) == 1 && work(e) == ["cmd-1"]).await;
    let turn = rig.events.iter().find_map(|o| match o {
        AgentOut::Event(Event::TurnStarted { turn, .. }) => Some(turn.clone()),
        _ => None,
    });
    let turn = turn.unwrap();
    assert_eq!(rows_ended(&rig.events), [("cmd-2".into(), turn.clone())]);

    rig.cmds
        .send(SessionCmd::StopTask {
            tool: "cmd-1".into(),
        })
        .unwrap();
    rig.until(|e| rows_ended(e).len() == 2).await;
    assert_eq!(rows_ended(&rig.events)[1], ("cmd-1".into(), turn));
    let (events, log, _) = rig.finish().await;
    assert!(work(&events).is_empty());
    assert_eq!(starts(&events), 1);
    let stopped = logged(&log, "thread/backgroundTerminals/terminate");
    assert_eq!(stopped.len(), 1);
    assert_eq!(stopped[0]["params"]["processId"], "71");
}
