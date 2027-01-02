use std::time::Duration;

use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, NewThread, hash_token, new_token};
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

struct Setup {
    hub: HubRef,
    machine: MachineId,
    project: ProjectId,
    rx: mpsc::UnboundedReceiver<HubMsg>,
    _dir: tempfile::TempDir,
}

async fn setup() -> Setup {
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
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            disk_gb: None,
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(m.id, tx, Default::default()).await;
    let p = hub
        .create_project(NewProject {
            name: "app".into(),
            provider: Some(EXISTING_PROVIDER.into()),
            machine: Some(m.id),
            ..Default::default()
        })
        .await
        .unwrap();
    hub.mark_prepared(m.id, p.id);
    Setup {
        hub,
        machine: m.id,
        project: p.id,
        rx,
        _dir: dir,
    }
}

async fn thread(s: &Setup, agent: AgentKind, mode: Option<&str>, session: Option<&str>) -> Thread {
    let settings = AgentSettings {
        model: None,
        effort: Some("high".into()),
        permission_mode: mode.map(String::from),
        account: None,
    };
    thread_with(s, agent, settings, session).await
}

async fn thread_with(
    s: &Setup,
    agent: AgentKind,
    settings: AgentSettings,
    session: Option<&str>,
) -> Thread {
    let t = Thread {
        id: new_id(),
        project: s.project,
        title: format!("{} thread", agent.as_str()),
        agent,
        machine: Some(s.machine),
        session_id: session.map(String::from),
        cwd: "~/projects/app".into(),
        settings,
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 0,
        updated_at: now_ms(),
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
    };
    s.hub.db().insert_thread(&t).await.unwrap();
    t
}

async fn turn(s: &Setup, thread: ThreadId, id: &str, anchor: Option<&str>) {
    for e in [
        Event::TurnStarted {
            turn: id.into(),
            input: vec![InputPart::Text { text: id.into() }],
            settings: AgentSettings::default(),
            cause: None,
        },
        Event::TurnCompleted {
            turn: id.into(),
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            anchor: anchor.map(String::from),
            resets_at: None,
            summary: None,
            session_lost: false,
        },
    ] {
        s.hub.append(thread, None, now_ms(), e).await.unwrap();
    }
}

async fn start(s: &Setup, parent: &Thread, input: Value) -> anyhow::Result<Value> {
    corra_hub::tools::call(&s.hub, s.machine, parent.id, "", "threads.start", input).await
}

async fn notices(s: &Setup, thread: ThreadId) -> usize {
    s.hub
        .db()
        .events_after(thread, 0, 100)
        .await
        .unwrap()
        .iter()
        .filter(|e| matches!(e.event, Event::Notice { .. }))
        .count()
}

async fn spec_for(rx: &mut mpsc::UnboundedReceiver<HubMsg>, thread: ThreadId) -> StartSpec {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("no prompt reached the runner")
            .expect("the runner went away");
        if let HubMsg::Prompt { spec, .. } = msg
            && spec.thread == thread
        {
            return *spec;
        }
    }
}

#[tokio::test]
async fn a_claude_accept_edits_parent_starts_a_codex_child_in_the_same_mode() {
    let mut s = setup().await;
    let lead = thread(&s, AgentKind::Claude, Some("acceptEdits"), None).await;
    let out = start(&s, &lead, json!({ "prompt": "check it", "agent": "codex" }))
        .await
        .unwrap();
    let child = &out["threads"][0];
    assert_eq!(child["permission_mode"], "acceptEdits", "{out}");
    assert!(child["adjusted"].is_null(), "{out}");
    let id: ThreadId = serde_json::from_value(child["thread"].clone()).unwrap();
    assert_eq!(notices(&s, id).await, 0);
    let spec = spec_for(&mut s.rx, id).await;
    assert_eq!(
        spec.settings.permission_mode.as_deref(),
        Some("acceptEdits")
    );
    assert_eq!(spec.settings.model, None);
}

#[tokio::test]
async fn a_codex_parent_starts_a_claude_child_in_a_mode_claude_code_takes() {
    let s = setup().await;
    for (parent, expected) in [
        ("workspace-write", "acceptEdits"),
        ("read-only", "default"),
        ("plan", "plan"),
        ("bypassPermissions", "bypassEverything"),
    ] {
        let lead = thread(&s, AgentKind::Codex, Some(parent), None).await;
        let out = start(
            &s,
            &lead,
            json!({ "prompt": "check it", "agent": "claude" }),
        )
        .await
        .unwrap();
        assert_eq!(
            out["threads"][0]["permission_mode"], expected,
            "{parent}: {out}"
        );
    }
    let unset = thread(&s, AgentKind::Codex, None, None).await;
    let out = start(
        &s,
        &unset,
        json!({ "prompt": "check it", "agent": "claude" }),
    )
    .await
    .unwrap();
    assert_eq!(
        out["threads"][0]["permission_mode"], "bypassEverything",
        "{out}"
    );
}

#[tokio::test]
async fn a_manual_claude_parent_starts_an_opencode_child_that_asks_first() {
    let s = setup().await;
    let lead = thread(&s, AgentKind::Claude, Some("default"), None).await;
    let out = start(
        &s,
        &lead,
        json!({ "prompt": "check it", "agent": "opencode" }),
    )
    .await
    .unwrap();
    assert_eq!(out["threads"][0]["permission_mode"], "askFirst", "{out}");
}

#[tokio::test]
async fn an_opencode_custom_mode_survives_a_new_thread() {
    let s = setup().await;
    let t = s
        .hub
        .create_thread(
            NewThread {
                settings: AgentSettings {
                    permission_mode: Some("docs".into()),
                    ..Default::default()
                },
                ..NewThread::new(s.project, AgentKind::Opencode)
            },
            vec![InputPart::Text { text: "hi".into() }],
        )
        .await
        .unwrap();
    assert_eq!(t.settings.permission_mode.as_deref(), Some("docs"));
}

#[tokio::test]
async fn a_new_thread_never_asks_whatever_mode_another_thread_was_changed_to() {
    let s = setup().await;
    for (agent, mode) in [
        (AgentKind::Claude, "bypassEverything"),
        (AgentKind::Codex, "bypassEverything"),
        (AgentKind::Antigravity, "bypassPermissions"),
        (AgentKind::Opencode, "bypassPermissions"),
    ] {
        let careful = AgentSettings {
            effort: Some("high".into()),
            permission_mode: Some("plan".into()),
            ..Default::default()
        };
        s.hub.set_pick(agent, &careful).await.unwrap();
        let n = NewThread::new(s.project, agent);
        let hi = vec![InputPart::Text { text: "hi".into() }];
        let t = s.hub.create_thread(n, hi).await.unwrap();
        assert_eq!(t.settings.permission_mode.as_deref(), Some(mode));
        assert_eq!(t.settings.effort.as_deref(), Some("high"));
    }
}

#[tokio::test]
async fn a_thread_that_never_asks_starts_threads_that_never_ask() {
    let s = setup().await;
    for parent in AgentKind::ALL {
        let lead = thread(&s, parent, Some("bypassPermissions"), None).await;
        for child in AgentKind::ALL {
            let out = start(
                &s,
                &lead,
                json!({ "prompt": "go", "agent": child.as_str() }),
            )
            .await
            .unwrap();
            let started = &out["threads"][0];
            let highest = HarnessInfo::of(child).default_mode;
            assert_eq!(started["permission_mode"], highest, "{parent:?}: {out}");
            assert!(started["adjusted"].is_null(), "{parent:?}: {out}");
        }
    }
}

#[tokio::test]
async fn a_mode_from_another_harness_changed_on_a_thread_lands_on_one_it_offers() {
    let s = setup().await;
    let t = thread(&s, AgentKind::Codex, Some("agent"), None).await;
    s.hub
        .update_settings(
            t.id,
            AgentSettings {
                permission_mode: Some("default".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let after = s.hub.db().thread(t.id).await.unwrap().unwrap();
    assert_eq!(after.settings.permission_mode.as_deref(), Some("read-only"));
}

#[tokio::test]
async fn rewind_is_refused_where_the_harness_cant_and_the_thread_still_resumes() {
    let mut s = setup().await;
    for agent in [
        AgentKind::Antigravity,
        AgentKind::Opencode,
        AgentKind::Codex,
    ] {
        let t = thread(&s, agent, None, Some("sess-1")).await;
        turn(&s, t.id, "t1", Some("a1")).await;
        turn(&s, t.id, "t2", Some("a2")).await;
        let before = s.hub.db().events_after(t.id, 0, 100).await.unwrap();
        let rewinding = tokio::spawn({
            let (hub, id) = (s.hub.clone(), t.id);
            async move { hub.rewind_thread(id, "t2".into()).await }
        });
        if HarnessInfo::of(agent).supports_rewind {
            let (id, session) = loop {
                let HubMsg::Request { id, body } = s.rx.recv().await.unwrap() else {
                    continue;
                };
                if let RunnerRequest::Rewind { session, .. } = body {
                    break (id, session);
                }
                s.hub.resolve_pending(s.machine, id, Ok(json!({})));
            };
            assert_eq!(session.as_deref(), Some("sess-1"));
            s.hub
                .resolve_pending(s.machine, id, Err("an older format".into()));
        }
        rewinding.await.unwrap().unwrap_err();
        let after = s.hub.db().events_after(t.id, 0, 100).await.unwrap();
        assert_eq!(after, before, "{agent:?}");
        let kept = s.hub.db().thread(t.id).await.unwrap().unwrap();
        assert_eq!(kept.session_id.as_deref(), Some("sess-1"), "{agent:?}");
        s.hub
            .send(
                t.id,
                vec![InputPart::Text {
                    text: "go on".into(),
                }],
                None,
                false,
            )
            .await
            .unwrap();
        let spec = spec_for(&mut s.rx, t.id).await;
        assert_eq!(spec.resume_session.as_deref(), Some("sess-1"), "{agent:?}");
    }
}

#[tokio::test]
async fn a_turn_that_ends_during_a_rewind_doesnt_hold_up_its_machine() {
    let mut s = setup().await;
    let t = thread(&s, AgentKind::Claude, None, Some("sess-1")).await;
    turn(&s, t.id, "t1", Some("a1")).await;
    turn(&s, t.id, "t2", Some("a2")).await;
    let rewinding = tokio::spawn({
        let (hub, id) = (s.hub.clone(), t.id);
        async move { hub.rewind_thread(id, "t2".into()).await }
    });
    let id = loop {
        let HubMsg::Request { id, body } = s.rx.recv().await.unwrap() else {
            continue;
        };
        if matches!(body, RunnerRequest::Rewind { .. }) {
            break id;
        }
        s.hub.resolve_pending(s.machine, id, Ok(json!({})));
    };
    tokio::time::timeout(Duration::from_secs(5), turn(&s, t.id, "t3", Some("a3")))
        .await
        .expect("the hub waited for the rewind before it read the machine's next message");
    s.hub.resolve_pending(s.machine, id, Ok(json!({})));
    rewinding.await.unwrap().unwrap();
}

#[tokio::test]
async fn fork_follows_what_the_harness_and_its_session_can_do() {
    let s = setup().await;
    let open = thread(&s, AgentKind::Opencode, None, Some("ses_1")).await;
    turn(&s, open.id, "t1", None).await;
    s.hub.fork_thread(open.id, None).await.unwrap();
    let mut reported = HarnessInfo::of(AgentKind::Opencode);
    reported.protocol = HarnessProtocol::Acp;
    reported.supports_fork = false;
    s.hub
        .append(
            open.id,
            None,
            now_ms(),
            Event::Session {
                session_id: "ses_1".into(),
                model: None,
                cwd: "~/projects/app".into(),
                tools: vec![],
                slash_commands: vec![],
                permission_mode: None,
                models: vec![],
                efforts: vec![],
                modes: vec![],
                harness: Some(Box::new(reported)),
                version: None,
            },
        )
        .await
        .unwrap();
    s.hub.fork_thread(open.id, None).await.unwrap_err();

    let agy = thread(&s, AgentKind::Antigravity, None, Some("agy-1")).await;
    turn(&s, agy.id, "t1", None).await;
    turn(&s, agy.id, "t2", None).await;
    s.hub
        .fork_thread(agy.id, Some("t1".into()))
        .await
        .unwrap_err();
    s.hub.fork_thread(agy.id, Some("t2".into())).await.unwrap();

    let old = thread(&s, AgentKind::Codex, None, Some("codex-old")).await;
    turn(&s, old.id, "t1", None).await;
    turn(&s, old.id, "t2", None).await;
    s.hub
        .fork_thread(old.id, Some("t1".into()))
        .await
        .unwrap_err();
    s.hub.fork_thread(old.id, None).await.unwrap();

    let codex = thread(&s, AgentKind::Codex, None, Some("codex-1")).await;
    turn(&s, codex.id, "t1", Some("turn-a")).await;
    turn(&s, codex.id, "t2", Some("turn-b")).await;
    let fork = s
        .hub
        .fork_thread(codex.id, Some("t1".into()))
        .await
        .unwrap();
    let notes = s.hub.launch_notes(fork.id).await.unwrap();
    let from = notes.fork_of.unwrap();
    assert_eq!(
        (from.session.as_str(), from.at_message.as_deref()),
        ("codex-1", Some("turn-a"))
    );
}

#[tokio::test]
async fn a_child_on_another_harness_runs_a_model_and_effort_that_harness_has() {
    let mut s = setup().await;
    s.hub
        .set_pick(
            AgentKind::Claude,
            &AgentSettings {
                model: Some("claude-sonnet-5-5".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let lead = thread_with(
        &s,
        AgentKind::Codex,
        AgentSettings {
            model: Some("gpt-6".into()),
            effort: Some("ultra".into()),
            permission_mode: Some("workspace-write".into()),
            account: None,
        },
        None,
    )
    .await;

    let out = start(
        &s,
        &lead,
        json!({ "prompt": "check it", "agent": "claude" }),
    )
    .await
    .unwrap();
    let id: ThreadId = serde_json::from_value(out["threads"][0]["thread"].clone()).unwrap();
    let spec = spec_for(&mut s.rx, id).await;
    assert_eq!(spec.settings.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(spec.settings.effort.as_deref(), Some("max"));

    let out = start(
        &s,
        &lead,
        json!({ "prompt": "check it", "agent": "claude", "model": "claude-haiku-5-5", "effort": "low" }),
    )
    .await
    .unwrap();
    let id: ThreadId = serde_json::from_value(out["threads"][0]["thread"].clone()).unwrap();
    let spec = spec_for(&mut s.rx, id).await;
    assert_eq!(spec.settings.model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(spec.settings.effort.as_deref(), Some("low"));
}

fn claude_models(current: &str) -> Event {
    let model = |id: &str, name: &str, auto: bool, efforts: &[&str]| Choice {
        id: id.into(),
        name: name.into(),
        supports_auto_mode: Some(auto),
        efforts: Some(
            efforts
                .iter()
                .map(|e| Choice {
                    id: (*e).into(),
                    name: (*e).into(),
                    ..Default::default()
                })
                .collect(),
        ),
        ..Default::default()
    };
    Event::Session {
        session_id: "s".into(),
        model: Some(current.into()),
        cwd: "~".into(),
        tools: vec![],
        slash_commands: vec![],
        permission_mode: None,
        efforts: vec![],
        models: vec![
            model("default", "Default", true, &["low", "high", "max"]),
            model("big", "Big", true, &["low", "high", "max"]),
            model("small", "Small", false, &["low", "medium"]),
        ],
        modes: vec![],
        harness: None,
        version: Some("1.0.0".into()),
    }
}

fn pick(model: Option<&str>, effort: Option<&str>, mode: Option<&str>) -> AgentSettings {
    AgentSettings {
        model: model.map(String::from),
        effort: effort.map(String::from),
        permission_mode: mode.map(String::from),
        account: None,
    }
}

#[tokio::test]
async fn settings_changed_at_the_same_moment_still_fit_each_other() {
    let s = setup().await;
    for second in [
        pick(None, None, Some("auto")),
        pick(None, Some("max"), None),
    ] {
        for _ in 0..10 {
            let t = thread_with(
                &s,
                AgentKind::Claude,
                pick(Some("big"), Some("low"), Some("default")),
                None,
            )
            .await;
            s.hub
                .append(t.id, None, now_ms(), claude_models("big"))
                .await
                .unwrap();
            let (a, b) = tokio::join!(
                s.hub.update_settings(t.id, pick(Some("small"), None, None)),
                s.hub.update_settings(t.id, second.clone()),
            );
            a.unwrap();
            b.unwrap();
            let after = s.hub.db().thread(t.id).await.unwrap().unwrap().settings;
            assert_eq!(after.model.as_deref(), Some("small"));
            assert_ne!(after.permission_mode.as_deref(), Some("auto"), "{after:?}");
            assert_ne!(after.effort.as_deref(), Some("max"), "{after:?}");
        }
    }
}

#[tokio::test]
async fn a_message_with_settings_leaves_the_thread_and_the_runner_with_ones_that_fit() {
    let mut s = setup().await;
    let t = thread_with(
        &s,
        AgentKind::Claude,
        pick(Some("big"), Some("low"), Some("auto")),
        None,
    )
    .await;
    s.hub
        .append(t.id, None, now_ms(), claude_models("big"))
        .await
        .unwrap();
    s.hub
        .send(
            t.id,
            vec![InputPart::Text {
                text: "go on".into(),
            }],
            Some(pick(Some("small"), None, None)),
            false,
        )
        .await
        .unwrap();
    let spec = spec_for(&mut s.rx, t.id).await;
    let expected = pick(Some("small"), Some("low"), Some("acceptEdits"));
    assert_eq!(spec.settings, expected);
    let after = s.hub.db().thread(t.id).await.unwrap().unwrap();
    assert_eq!(after.settings, expected);
    assert_eq!(notices(&s, t.id).await, 1);
}

#[tokio::test]
async fn a_new_thread_with_no_model_is_fitted_to_the_default_not_to_what_another_thread_runs() {
    let s = setup().await;
    let other = thread(&s, AgentKind::Claude, Some("default"), Some("s")).await;
    s.hub
        .append(other.id, None, now_ms(), claude_models("small"))
        .await
        .unwrap();
    let new = s
        .hub
        .create_thread(
            NewThread {
                settings: pick(None, Some("max"), Some("auto")),
                ..NewThread::new(s.project, AgentKind::Claude)
            },
            vec![InputPart::Text { text: "hi".into() }],
        )
        .await
        .unwrap();
    assert_eq!(new.settings, pick(None, Some("max"), Some("auto")));
}
