use corra_proto::NoticeLevel;

use super::*;

fn argv(log: &[Value]) -> String {
    log.iter()
        .find_map(|l| l.get("argv"))
        .map(Value::to_string)
        .unwrap()
}

#[tokio::test]
async fn a_login_from_the_hub_never_reaches_the_computers_own_login_file() {
    let run = async |auth: Vec<(String, String)>| {
        let mut rig = start("basic", auth, |_| {}, say("hi"));
        rig.until(turn_completed).await;
        let (_, log, _) = rig.finish().await;
        argv(&log)
    };
    let in_memory = "cli_auth_credentials_store=\\\"ephemeral\\\"";
    for (var, value) in [("OPENAI_API_KEY", "sk-hub"), ("CORRA_CHATGPT_AUTH", "1")] {
        let args = run(vec![(var.into(), value.into())]).await;
        assert!(args.contains(in_memory), "{var}: {args}");
    }
    let args = run(vec![]).await;
    assert!(!args.contains("ephemeral"), "{args}");
}

#[tokio::test]
async fn a_provider_that_needs_no_openai_login_runs_without_one() {
    let mut rig = start("local_provider", vec![], |_| {}, say("hi"));
    rig.until(turn_completed).await;
    let (events, log, _) = rig.finish().await;
    assert_eq!(logged(&log, "turn/start").len(), 1, "{events:?}");
}

#[tokio::test]
async fn a_sign_in_that_fails_after_the_start_is_said() {
    let mut rig = start(
        "login_fails_late",
        vec![("CORRA_CHATGPT_AUTH".into(), "1".into())],
        |_| {},
        say("hi"),
    );
    rig.until(turn_completed).await;
    let (events, _, _) = rig.finish().await;
    assert!(
        events.iter().any(|o| matches!(
            o,
            AgentOut::Event(Event::Notice { level: NoticeLevel::Error, text })
                if text.contains("unauthorized (401)")
        )),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_new_conversation_is_announced_once_codex_has_a_turn_to_keep() {
    let mut rig = start(
        "late_start",
        vec![("OPENAI_API_KEY".into(), "sk-test".into())],
        |_| {},
        say("hi"),
    );
    let announced = |events: &[AgentOut]| {
        events.iter().any(|o| {
            matches!(o, AgentOut::Event(Event::Session { session_id, .. }) if session_id == "thread-1")
        })
    };
    rig.until(|e| {
        e.iter()
            .any(|o| matches!(o, AgentOut::Event(Event::TurnStarted { .. })))
    })
    .await;
    assert!(
        !announced(&rig.events),
        "a conversation Codex hasn't written yet can never be reopened"
    );
    rig.until(announced).await;
    rig.finish().await;
}

#[test]
fn only_a_key_an_older_corra_wrote_is_removed() {
    let given = |v: &str| {
        vec![
            ("CORRA_CHATGPT_AUTH".to_string(), String::new()),
            ("CODEX_ACCESS_TOKEN".to_string(), String::new()),
            ("OPENAI_API_KEY".to_string(), v.to_string()),
        ]
    };
    let left = |file: Value, env: &[(String, String)]| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        std::fs::write(&path, file.to_string()).unwrap();
        super::super::auth::drop_written_key(dir.path(), env);
        path.exists()
    };
    let key = json!({ "auth_mode": "apikey", "OPENAI_API_KEY": "sk-old" });
    let chatgpt = json!({ "OPENAI_API_KEY": null, "tokens": { "access_token": "t" } });
    assert!(!left(key.clone(), &given("sk-old")));
    assert!(
        left(key.clone(), &given("sk-new")),
        "a login Corra didn't write was removed"
    );
    assert!(
        left(key, &given("")),
        "no key from the hub, so it's the machine's own"
    );
    assert!(left(chatgpt, &given("sk-new")));
}
