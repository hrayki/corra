use super::*;

fn key() -> Vec<(String, String)> {
    vec![("OPENAI_API_KEY".into(), "sk-test".into())]
}

fn ended(events: &[AgentOut]) -> usize {
    events
        .iter()
        .filter(|o| matches!(o, AgentOut::Event(Event::TurnCompleted { .. })))
        .count()
}

fn failures(events: &[AgentOut]) -> usize {
    events
        .iter()
        .filter(|o| {
            matches!(
                o,
                AgentOut::Event(Event::TurnCompleted {
                    outcome: TurnOutcome::Failed,
                    error: Some(_),
                    ..
                })
            )
        })
        .count()
}

#[tokio::test]
async fn no_mode_runs_auto_review_every_turn_names_the_reviewer_and_a_resumed_one_the_rules() {
    for resume in [None, Some("thread-1".to_string())] {
        let mut rig = start(
            "numbered",
            key(),
            |s| {
                s.settings.permission_mode = None;
                s.resume_session = resume.clone();
                s.rules = "Rules as they are now".into();
            },
            say("hello"),
        );
        rig.until(|e| ended(e) == 1).await;
        rig.cmds
            .send(SessionCmd::Send {
                id: corra_proto::message_id(None),
                input: say("now with workspace access"),
                settings: Some(AgentSettings {
                    permission_mode: Some("workspace-write".into()),
                    ..Default::default()
                }),
                note: None,
            })
            .unwrap();
        rig.until(|e| ended(e) == 2).await;
        let (events, log, _) = rig.finish().await;
        let opened = if resume.is_some() {
            logged(&log, "thread/resume")
        } else {
            logged(&log, "thread/start")
        };
        assert_eq!(opened[0]["params"]["approvalsReviewer"], "auto_review");
        assert_eq!(opened[0]["params"]["sandbox"], "workspace-write");
        let turns = logged(&log, "turn/start");
        assert_eq!(turns.len(), 2, "{log:?}");
        assert_eq!(turns[0]["params"]["approvalsReviewer"], "auto_review");
        let told = &turns[0]["params"]["additionalContext"]["corra"];
        let rules = told["value"].as_str().unwrap_or_default();
        assert_eq!(rules.contains("Rules as they are now"), resume.is_some());
        assert_eq!(turns[1]["params"]["approvalsReviewer"], "user");
        assert_eq!(turns[1]["params"]["approvalPolicy"], "on-request");
        assert_eq!(
            turns[1]["params"]["sandboxPolicy"]["type"],
            "workspaceWrite"
        );
        assert_eq!(failures(&events), 0, "{events:?}");
    }
}

#[tokio::test]
async fn a_turn_names_its_codex_turn_so_it_can_be_forked_from() {
    let mut rig = start("basic", key(), |_| {}, say("hello"));
    rig.until(|e| ended(e) == 1).await;
    let (events, _, _) = rig.finish().await;
    let anchor = events.iter().find_map(|o| {
        if let AgentOut::Event(Event::TurnCompleted { anchor, .. }) = o {
            anchor.clone()
        } else {
            None
        }
    });
    assert_eq!(anchor.as_deref(), Some("turn-1"));
}

#[tokio::test]
async fn a_mode_codex_doesnt_offer_fails_the_turn_instead_of_running_with_workspace_access() {
    let mut rig = start(
        "basic",
        key(),
        |s| s.settings.permission_mode = Some("acceptEdits".into()),
        say("hello"),
    );
    rig.until(|e| e.iter().any(|o| matches!(o, AgentOut::Exited { .. })))
        .await;
    let (events, log, _) = rig.finish().await;
    assert!(logged(&log, "thread/start").is_empty(), "{log:?}");
    assert!(logged(&log, "turn/start").is_empty(), "{log:?}");
    assert_eq!(failures(&events), 1);

    let mut rig = start("basic", key(), |_| {}, say("hello"));
    rig.until(|e| ended(e) == 1).await;
    rig.cmds
        .send(SessionCmd::Send {
            id: corra_proto::message_id(None),
            input: say("in claude's mode"),
            settings: Some(AgentSettings {
                permission_mode: Some("default".into()),
                ..Default::default()
            }),
            note: None,
        })
        .unwrap();
    rig.until(|e| ended(e) == 2).await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(logged(&log, "turn/start").len(), 1, "{log:?}");
    assert_eq!(failures(&events), 1);
}

#[tokio::test]
async fn an_effort_the_model_lacks_becomes_the_nearest_lower_one() {
    let mut rig = start(
        "basic",
        key(),
        |s| s.settings.effort = Some("xhigh".into()),
        say("hello"),
    );
    rig.until(|e| ended(e) == 1).await;
    let (_, log, _) = rig.finish().await;
    assert_eq!(logged(&log, "turn/start")[0]["params"]["effort"], "high");
}

fn asked_plan(events: &[AgentOut]) -> Option<(String, String)> {
    events.iter().find_map(|o| {
        if let AgentOut::Event(Event::Request { id, request, .. }) = o
            && let corra_proto::AgentRequest::PlanApproval { plan } = request
        {
            return Some((id.clone(), plan.clone()));
        }
        None
    })
}

fn changed(events: &[AgentOut]) -> Option<&AgentSettings> {
    events.iter().find_map(|o| {
        if let AgentOut::Event(Event::SettingsChanged { settings }) = o {
            return Some(settings);
        }
        None
    })
}

fn modes_sent(log: &[Value]) -> Vec<(String, String)> {
    let said = |v: &Value| v.as_str().unwrap_or_default().to_string();
    logged(log, "turn/start")
        .iter()
        .map(|t| {
            let p = &t["params"];
            (
                said(&p["collaborationMode"]["mode"]),
                said(&p["sandboxPolicy"]["type"]),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_plan_waits_for_a_yes_and_only_then_may_codex_write() {
    let plan = |s: &mut StartSpec| s.settings.permission_mode = Some("plan".into());
    let planned = ("plan".to_string(), "readOnly".to_string());
    for (response, then) in [
        (RequestResponse::Deny { message: None }, None),
        (
            RequestResponse::Allow { always: false },
            Some(("default".to_string(), "workspaceWrite".to_string())),
        ),
    ] {
        let mut rig = start("plan", key(), plan, say("plan it"));
        rig.until(|e| asked_plan(e).is_some()).await;
        assert_eq!(ended(&rig.events), 0, "the turn ended before the answer");
        let (request, text) = asked_plan(&rig.events).unwrap();
        assert_eq!(text, "1. Test it");
        rig.cmds
            .send(SessionCmd::Respond { request, response })
            .unwrap();
        rig.until(|e| ended(e) == 1).await;
        let (events, log, _) = rig.finish().await;
        let sent: Vec<_> = [planned.clone()].into_iter().chain(then.clone()).collect();
        assert_eq!(modes_sent(&log), sent);
        let shown = changed(&events).and_then(|s| s.permission_mode.clone());
        assert_eq!(shown.is_some(), then.is_some());
        assert_eq!(failures(&events), 0);
    }
}

#[tokio::test]
async fn a_message_sent_instead_of_an_answer_keeps_codex_planning() {
    let mut rig = start(
        "plan",
        key(),
        |s| s.settings.permission_mode = Some("plan".into()),
        say("plan it"),
    );
    rig.until(|e| asked_plan(e).is_some()).await;
    rig.cmds
        .send(SessionCmd::Send {
            id: corra_proto::message_id(None),
            input: say("shorter"),
            settings: None,
            note: None,
        })
        .unwrap();
    rig.until(|e| ended(e) == 1 && asked_plan(&e[e.len() - 2..]).is_some())
        .await;
    let (_, log, _) = rig.finish().await;
    let modes: Vec<String> = modes_sent(&log).into_iter().map(|(mode, _)| mode).collect();
    assert_eq!(modes, ["plan", "plan"]);
}

#[tokio::test]
async fn a_rewound_thread_drops_every_codex_turn_after_the_one_it_goes_back_to() {
    for (last, dropped) in [("turn-a", Some("turn-b")), ("turn-c", None)] {
        let mut rig = start(
            "basic",
            key(),
            |s| {
                s.resume_session = Some("thread-1".into());
                s.resume_at = Some(last.into());
            },
            say("go on"),
        );
        rig.until(|e| ended(e) == 1).await;
        let (_, log, _) = rig.finish().await;
        let reverts = logged(&log, "thread/revert");
        let from = reverts.first().map(|r| r["params"]["beforeTurnId"].clone());
        assert_eq!(from, dropped.map(Value::from));
    }
}

#[tokio::test]
async fn a_rerouted_model_shows_and_stays_only_when_codex_offers_it() {
    for (asked, now) in [("gpt-first", Some("gpt-test")), ("gpt-test", None)] {
        let mut rig = start(
            "reroute",
            key(),
            |s| s.settings.model = Some(asked.into()),
            say("go"),
        );
        rig.until(|e| ended(e) == 1).await;
        let (events, _, _) = rig.finish().await;
        let told = events
            .iter()
            .filter(|o| matches!(o, AgentOut::Event(Event::Notice { .. })));
        assert_eq!(told.count(), 1, "{events:?}");
        let shown = changed(&events).and_then(|s| s.model.as_deref());
        assert_eq!(shown, now);
    }
}
