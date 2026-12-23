use super::*;

fn key() -> Vec<(String, String)> {
    vec![("OPENAI_API_KEY".into(), "sk-test".into())]
}

fn turns(events: &[AgentOut]) -> Vec<(corra_proto::Usage, Option<i64>)> {
    events
        .iter()
        .filter_map(|o| {
            let AgentOut::Event(Event::TurnCompleted {
                usage, resets_at, ..
            }) = o
            else {
                return None;
            };
            Some((usage.clone().unwrap(), *resets_at))
        })
        .collect()
}

fn contexts(events: &[AgentOut]) -> Vec<u64> {
    events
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
        .collect()
}

fn spent(model: &str, usage: &corra_proto::Usage) -> [u64; 4] {
    let m = usage.models.iter().find(|m| m.model == model).unwrap();
    [
        m.input_tokens,
        m.cache_read_tokens,
        m.output_tokens,
        m.reasoning_tokens.unwrap_or(0),
    ]
}

#[tokio::test]
async fn a_turn_counts_every_request_and_its_subagents_and_context_is_only_the_last_request() {
    let mut rig = start(
        "spend",
        key(),
        |s| s.resume_session = Some("thread-1".into()),
        say("go"),
    );
    rig.until(|e| turns(e).len() == 1).await;
    rig.cmds
        .send(SessionCmd::Send {
            id: corra_proto::message_id(None),
            input: say("/compact"),
            settings: None,
            note: None,
        })
        .unwrap();
    rig.until(|e| turns(e).len() == 2).await;
    let (events, _, _) = rig.finish().await;
    let done = turns(&events);

    assert_eq!(
        spent("gpt-test", &done[0].0),
        [15_000, 19_000, 2_200, 700],
        "two parent requests of 11,000 and 12,500 tokens and two subagent ones of 5,300 and 7,400"
    );
    assert_eq!(done[0].0.models.len(), 1);
    assert_eq!(spent("gpt-test", &done[1].0), [7_000, 6_000, 1_000, 0]);
    assert_eq!(contexts(&events).last(), Some(&6_963));
    assert_eq!(contexts(&events).iter().max(), Some(&30_500));
    assert!(!contexts(&events).contains(&7_400), "a subagent's own size");

    let compaction = events.iter().find_map(|o| {
        if let AgentOut::Event(Event::ItemCompleted { item, .. }) = o
            && let ItemBody::Compaction {
                pre_tokens,
                post_tokens,
                ..
            } = &item.body
        {
            return Some((*pre_tokens, *post_tokens));
        }
        None
    });
    assert_eq!(compaction, Some((Some(12_500), Some(6_963))));
}

#[tokio::test]
async fn a_usage_limit_carries_when_the_full_window_resets() {
    let mut rig = start("limited", key(), |_| {}, say("go"));
    rig.until(turn_completed).await;
    let (events, _, _) = rig.finish().await;
    let done = turns(&events);
    assert_eq!(done[0].1, Some(1_800_000_000_000));
}

#[tokio::test]
async fn a_rolling_limit_update_never_replaces_a_whole_reading() {
    let mut rig = start("limited", key(), |_| {}, say("go"));
    rig.until(turn_completed).await;
    let (events, _, _) = rig.finish().await;
    let readings: Vec<(bool, Vec<(String, bool)>)> = events
        .iter()
        .filter_map(|o| {
            let AgentOut::Usage(u) = o else {
                return None;
            };
            let windows = u.windows.iter().map(|w| (w.key.clone(), w.blocked));
            Some((u.complete, windows.collect()))
        })
        .collect();
    assert_eq!(
        readings,
        [
            (
                true,
                vec![
                    ("codex.primary".to_string(), false),
                    ("codex.secondary".to_string(), false)
                ]
            ),
            (false, vec![("codex.primary".to_string(), true)]),
        ]
    );
}
