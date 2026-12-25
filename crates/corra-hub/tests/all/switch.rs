use std::collections::HashSet;
use std::time::Duration;

use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject};
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

struct Room {
    hub: HubRef,
    machine: MachineId,
    thread: ThreadId,
    heard: mpsc::UnboundedReceiver<HubMsg>,
    delivery: String,
    _dir: tempfile::TempDir,
}

async fn room() -> Room {
    let dir = tempfile::tempdir().unwrap();
    let hub = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub;
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            project: Some(p.id),
            size: String::new(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let (tx, heard) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, HashSet::new()).await;
    let t: Thread = serde_json::from_value(json!({
        "id": new_id(), "project": p.id, "title": "t", "agent": "claude", "machine": machine, "cwd": "~",
        "settings": { "model": "opus", "permission_mode": "bypassPermissions" },
        "status": "idle", "last_seq": 0, "last_reply_seq": 0, "seen_seq": 0, "created_at": 0, "updated_at": 0,
    }))
    .unwrap();
    hub.db().insert_thread(&t).await.unwrap();
    Room {
        hub,
        machine,
        thread: t.id,
        heard,
        delivery: String::new(),
        _dir: dir,
    }
}

impl Room {
    async fn add(&self, e: Value) {
        let e: Event = serde_json::from_value(e).unwrap();
        self.hub.append(self.thread, None, 1, e).await.unwrap();
    }

    async fn session(&self, id: &str) {
        self.add(json!({ "kind": "session", "session_id": id, "cwd": "~", "tools": [], "slash_commands": [], "models": [], "efforts": [], "modes": [] })).await;
    }

    async fn turn(&self, turn: &str, ask: &str, answer: &str) {
        self.add(json!({ "kind": "turn_started", "turn": turn, "settings": {}, "input": [{ "type": "text", "text": ask }] })).await;
        self.add(json!({ "kind": "item_completed", "turn": turn, "item": { "id": format!("{turn}:input"), "type": "user_message", "content": [{ "type": "text", "text": ask }] } })).await;
        self.add(json!({ "kind": "item_completed", "turn": turn, "item": { "id": format!("{turn}:tool"), "type": "tool_call", "name": "Bash", "input": { "command": format!("run-{turn}") }, "status": "completed" } })).await;
        self.add(json!({ "kind": "item_completed", "turn": turn, "item": { "id": format!("{turn}:say"), "type": "agent_message", "text": answer } })).await;
        self.add(json!({ "kind": "turn_completed", "turn": turn, "outcome": "completed", "anchor": format!("{turn}-end") })).await;
    }

    async fn answer(&self, ask: &str, answer: &str) {
        self.turn(&self.delivery, ask, answer).await;
    }

    async fn switch(&self, agent: AgentKind) {
        self.hub
            .switch_agent(self.thread, agent, AgentSettings::default())
            .await
            .unwrap();
    }

    async fn notices(&self) -> Vec<String> {
        let events = self
            .hub
            .db()
            .events_after(self.thread, 0, 1000)
            .await
            .unwrap();
        events
            .into_iter()
            .filter_map(|e| {
                if let Event::Notice { text, .. } = e.event {
                    Some(text)
                } else {
                    None
                }
            })
            .collect()
    }

    async fn next_spec(&mut self, say: &str) -> StartSpec {
        self.hub
            .send(
                self.thread,
                vec![InputPart::Text { text: say.into() }],
                None,
                false,
            )
            .await
            .unwrap();
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(5), self.heard.recv())
                .await
                .expect("no prompt came")
                .unwrap();
            if let HubMsg::Prompt { spec, delivery, .. } = msg {
                self.delivery = delivery;
                return *spec;
            }
            if let HubMsg::Request { id, body } = msg {
                let answer = if matches!(body, RunnerRequest::Title { .. }) {
                    json!({ "title": "" })
                } else {
                    json!({ "ok": true, "log": "" })
                };
                self.hub.resolve_pending(self.machine, id, Ok(answer));
            }
        }
    }

    async fn now(&self) -> Thread {
        self.hub.db().thread(self.thread).await.unwrap().unwrap()
    }
}

#[tokio::test]
async fn a_new_agent_hears_what_happened_and_the_old_one_only_what_it_missed() {
    let mut r = room().await;
    r.session("claude-1").await;
    r.turn("t1", "build a parser", "The parser works.").await;

    r.switch(AgentKind::Codex).await;
    let t = r.now().await;
    assert_eq!((t.agent, t.session_id), (AgentKind::Codex, None));
    assert_eq!(t.settings.model, None);
    let spec = r.next_spec("now test it").await;
    assert_eq!(spec.agent, AgentKind::Codex);
    assert_eq!(spec.resume_session, None);
    let told = spec.handoff.expect("Codex was told nothing");
    for part in ["build a parser", "run-t1", "The parser works."] {
        assert!(told.contains(part), "{part} is missing:\n{told}");
    }
    assert!(!told.contains("meanwhile"), "{told}");

    r.session("codex-1").await;
    r.answer("now test it", "All tests pass.").await;
    assert_eq!(r.next_spec("and again").await.handoff, None);
    r.answer("and again", "Still pass.").await;

    r.switch(AgentKind::Claude).await;
    let spec = r.next_spec("write the docs").await;
    assert_eq!(spec.resume_session.as_deref(), Some("claude-1"));
    let told = spec.handoff.expect("Claude wasn't told what it missed");
    assert!(told.contains("All tests pass.") && told.contains("Still pass."));
    assert!(!told.contains("The parser works."), "{told}");
}

#[tokio::test]
async fn a_switch_taken_back_before_a_message_repeats_nothing() {
    let mut r = room().await;
    r.session("claude-1").await;
    r.turn("t1", "build a parser", "The parser works.").await;
    r.switch(AgentKind::Codex).await;
    r.switch(AgentKind::Claude).await;
    let spec = r.next_spec("go on").await;
    assert_eq!(spec.resume_session.as_deref(), Some("claude-1"));
    assert_eq!(spec.handoff, None);
    assert_eq!(spec.settings.model.as_deref(), Some("opus"));
    assert_eq!(
        spec.settings.permission_mode.as_deref(),
        Some("bypassPermissions")
    );
}

#[tokio::test]
async fn a_switch_shows_with_the_first_message_it_applies_to() {
    let mut r = room().await;
    r.session("claude-1").await;
    r.turn("t1", "one", "1").await;
    r.switch(AgentKind::Codex).await;
    r.switch(AgentKind::Opencode).await;
    r.switch(AgentKind::Claude).await;
    assert_eq!(r.notices().await, [""; 0]);
    r.hub.rewind_point(r.thread, "t1").await.unwrap();
    r.next_spec("two").await;
    r.answer("two", "2").await;
    assert_eq!(r.notices().await, [""; 0]);

    r.switch(AgentKind::Opencode).await;
    r.switch(AgentKind::Codex).await;
    assert_eq!(r.notices().await, [""; 0]);
    r.next_spec("three").await;
    assert_eq!(r.notices().await, ["Switched from Claude Code to Codex."]);
    r.answer("three", "3").await;
    let edits = AgentSettings {
        permission_mode: Some("acceptEdits".into()),
        ..Default::default()
    };
    r.hub.update_settings(r.thread, edits).await.unwrap();
    assert_eq!(r.notices().await.len(), 1);
    r.next_spec("four").await;
    let notices = r.notices().await;
    assert_eq!(notices.len(), 2);
    assert!(notices[1].contains("Runs in Read-only"), "{notices:?}");
}

#[tokio::test]
async fn an_agent_is_not_shown_with_the_context_of_the_one_before() {
    let r = room().await;
    r.session("claude-1").await;
    r.turn("t1", "one", "1").await;
    let full = json!({ "used_tokens": 180_000, "window_tokens": 200_000 });
    r.hub
        .set_live_status(r.thread, json!({ "context": full }))
        .await;
    let context = async || r.hub.live_status(r.thread).await.unwrap()["context"].clone();
    r.switch(AgentKind::Codex).await;
    assert_eq!(context().await, Value::Null);
    r.switch(AgentKind::Claude).await;
    assert_eq!(context().await, full);
}

#[tokio::test]
async fn a_failed_first_turn_keeps_the_handover_for_the_next_one() {
    let mut r = room().await;
    r.session("claude-1").await;
    r.turn("t1", "build a parser", "The parser works.").await;
    r.switch(AgentKind::Codex).await;
    r.add(json!({ "kind": "turn_started", "turn": "t2", "settings": {}, "input": [{ "type": "text", "text": "test it" }] })).await;
    r.add(json!({ "kind": "turn_completed", "turn": "t2", "outcome": "failed", "error": "not signed in" })).await;
    let told = r.next_spec("test it").await.handoff.unwrap();
    assert!(told.contains("The parser works."), "{told}");
}

#[tokio::test]
async fn a_long_thread_hands_over_its_start_and_its_newest_turns() {
    let mut r = room().await;
    r.session("claude-1").await;
    r.turn("first", "the original goal", "On it.").await;
    for n in 0..30 {
        r.turn(
            &format!("m{n}"),
            &format!("step {n}!"),
            &"word ".repeat(1000),
        )
        .await;
    }
    r.switch(AgentKind::Codex).await;
    let told = r.next_spec("go on").await.handoff.unwrap();
    assert!(told.chars().count() < 52_000, "{}", told.chars().count());
    assert!(told.contains("the original goal") && told.contains("step 29!"));
    assert!(!told.contains("step 3!"));
    assert!(told.contains("earlier turns are left out"), "{told}");
}

#[tokio::test]
async fn turns_from_before_a_switch_cannot_be_rewound_or_forked() {
    let mut r = room().await;
    r.session("claude-1").await;
    r.turn("t1", "one", "1").await;
    r.switch(AgentKind::Codex).await;
    r.next_spec("meanwhile").await;
    r.answer("meanwhile", "done").await;
    r.switch(AgentKind::Claude).await;
    r.turn("t2", "two", "2").await;
    let why = r.hub.rewind_point(r.thread, "t1").await.unwrap_err();
    assert!(why.to_string().contains("another agent"), "{why}");
    let (_, anchor, turns) = r.hub.rewind_point(r.thread, "t2").await.unwrap();
    assert_eq!((anchor, turns), (None, vec!["t2".to_string()]));
    let why = r
        .hub
        .fork_thread(r.thread, Some("t1".into()))
        .await
        .unwrap_err();
    assert!(why.to_string().contains("since the switch"), "{why}");
}

#[tokio::test]
async fn an_account_brings_its_own_login_and_keeps_the_session() {
    let mut r = room().await;
    r.hub
        .set_credential("claude.token", "main-token")
        .await
        .unwrap();
    let work = r
        .hub
        .add_account(
            AgentKind::Claude,
            "Work",
            "claude.token",
            Some("work-token"),
        )
        .await
        .unwrap();
    r.session("claude-1").await;
    r.turn("t1", "one", "1").await;
    let pick = |account: &str| AgentSettings {
        account: Some(account.into()),
        ..Default::default()
    };
    let token = |spec: &StartSpec| {
        spec.agent_env
            .iter()
            .find(|(k, _)| k == "CLAUDE_CODE_OAUTH_TOKEN")
            .map(|(_, v)| v.clone())
    };
    r.hub
        .update_settings(r.thread, pick(&work.id))
        .await
        .unwrap();
    let on_work = r.next_spec("two").await;
    assert_eq!(token(&on_work).as_deref(), Some("work-token"));
    assert_eq!(on_work.resume_session.as_deref(), Some("claude-1"));
    assert_eq!(on_work.handoff, None);
    r.answer("two", "2").await;

    r.hub.remove_account(&work.id).await.unwrap();
    let env = r
        .hub
        .thread_account(&r.now().await, AgentKind::Claude)
        .await;
    assert_ne!(Some(env), on_work.account);
    r.hub
        .update_settings(r.thread, pick(MAIN_ACCOUNT))
        .await
        .unwrap();
    let back = r.next_spec("three").await;
    assert_ne!(back.account, on_work.account);
}

#[tokio::test]
async fn an_agent_without_a_mode_as_careful_starts_in_its_usual_one() {
    let r = room().await;
    let manual = AgentSettings {
        permission_mode: Some("default".into()),
        ..Default::default()
    };
    r.hub.update_settings(r.thread, manual).await.unwrap();
    r.switch(AgentKind::Opencode).await;
    let mode = r.now().await.settings.permission_mode;
    assert_eq!(mode.as_deref(), Some("build"));
}

#[tokio::test]
async fn a_machine_gets_only_the_sign_ins_its_threads_use() {
    let r = room().await;
    let why = r
        .hub
        .agent_token(r.machine, AgentKind::Codex, false, Some("someone-elses"))
        .await
        .unwrap_err();
    assert!(
        why.to_string().contains("no thread on this machine"),
        "{why}"
    );
}
