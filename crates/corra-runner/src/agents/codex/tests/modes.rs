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

fn failures(events: &[AgentOut]) -> Vec<String> {
    events
        .iter()
        .filter_map(|o| {
            if let AgentOut::Event(Event::TurnCompleted {
                outcome: TurnOutcome::Failed,
                error,
                ..
            }) = o
            {
                error.clone()
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test]
async fn no_mode_runs_auto_review_and_every_start_resume_and_turn_names_the_reviewer() {
    for resume in [None, Some("thread-1".to_string())] {
        let mut rig = start(
            "numbered",
            key(),
            |s| {
                s.settings.permission_mode = None;
                s.resume_session = resume.clone();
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
        assert_eq!(turns[1]["params"]["approvalsReviewer"], "user");
        assert_eq!(turns[1]["params"]["approvalPolicy"], "on-request");
        assert_eq!(
            turns[1]["params"]["sandboxPolicy"]["type"],
            "workspaceWrite"
        );
        assert!(failures(&events).is_empty(), "{events:?}");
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
    assert_eq!(
        failures(&events),
        [
            "Codex doesn't offer the permission mode acceptEdits, so this message didn't run. Pick one of its modes and send it again."
        ]
    );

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
    assert_eq!(failures(&events).len(), 1);
    assert!(failures(&events)[0].contains("permission mode default"));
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
