use corra_hub::hub::{HubRef, NewProject};
use corra_proto::*;
use serde_json::json;

async fn hub(dir: &std::path::Path) -> HubRef {
    corra_hub::build(corra_hub::Options {
        data: dir.into(),
        public_url: "http://x".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub
}

async fn thread(hub: &HubRef, agent: AgentKind) -> Thread {
    let p = hub
        .create_project(NewProject {
            name: format!("p-{}", agent.as_str()),
            ..Default::default()
        })
        .await
        .unwrap();
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: agent.name().into(),
        agent,
        machine: None,
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 0,
        updated_at: 0,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        started_in: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    t
}

#[tokio::test]
async fn antigravity_thread_can_spawn_a_claude_thread_without_inheriting_its_model() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let mut agy = thread(&hub, AgentKind::Antigravity).await;
    agy.settings = AgentSettings {
        model: Some("gemini-4-neon".into()),
        effort: Some("high".into()),
        permission_mode: Some("bypassPermissions".into()),
        account: None,
    };
    let row = agy.clone();
    hub.db()
        .modify_thread(agy.id, move |t| {
            *t = row;
            true
        })
        .await
        .unwrap();
    thread(&hub, AgentKind::Claude).await;

    let res = corra_hub::tools::call(
        &hub,
        new_id(),
        agy.id,
        "turn",
        "threads.start",
        json!({ "project": "p-claude", "agent": "claude", "model": "opus", "prompt": "do the work" }),
    )
    .await
    .unwrap();
    let spawned_id: ThreadId = res["threads"][0]["thread"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let spawned = hub.db().thread(spawned_id).await.unwrap().unwrap();
    assert_eq!(spawned.agent, AgentKind::Claude);
    assert_eq!(spawned.started_by, Some(agy.id));
    assert_eq!(spawned.settings.model.as_deref(), Some("opus"));
    assert_eq!(spawned.settings.effort.as_deref(), Some("high"));
    assert_eq!(
        spawned.settings.permission_mode.as_deref(),
        Some("bypassPermissions")
    );
    assert_eq!(hub.follower(spawned_id).await, Some(agy.id));

    let res2 = corra_hub::tools::call(
        &hub,
        new_id(),
        agy.id,
        "turn",
        "threads.start",
        json!({ "project": "p-claude", "agent": "claude", "prompt": "default model" }),
    )
    .await
    .unwrap();
    let spawned2_id: ThreadId = res2["threads"][0]["thread"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let spawned2 = hub.db().thread(spawned2_id).await.unwrap().unwrap();
    assert_eq!(spawned2.settings.model, None);
}

#[tokio::test]
async fn a_projects_default_model_starts_claude_threads_but_not_antigravity_ones() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let mut p = hub
        .create_project(NewProject {
            name: "defaults".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    p.settings = AgentSettings {
        model: Some("opus".into()),
        effort: Some("high".into()),
        permission_mode: None,
        account: None,
    };
    let row = p.clone();
    hub.db()
        .change_project(p.id, move |p| {
            *p = row;
            Ok(Some(()))
        })
        .await
        .unwrap();
    let say = || vec![InputPart::Text { text: "hi".into() }];
    let claude = hub
        .create_thread(
            corra_hub::hub::NewThread::new(p.id, AgentKind::Claude),
            say(),
        )
        .await
        .unwrap();
    assert_eq!(claude.settings.model.as_deref(), Some("opus"));
    assert_eq!(claude.settings.effort.as_deref(), Some("high"));
    let agy = hub
        .create_thread(
            corra_hub::hub::NewThread::new(p.id, AgentKind::Antigravity),
            say(),
        )
        .await
        .unwrap();
    assert_eq!(agy.settings.model, None);
    assert_eq!(agy.settings.effort, None);
}

#[tokio::test]
async fn a_new_thread_in_any_project_starts_with_the_last_pick_for_that_agent() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path()).await;
    let p = hub
        .create_project(NewProject {
            name: "picks".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let q = hub
        .create_project(NewProject {
            name: "elsewhere".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let say = || vec![InputPart::Text { text: "hi".into() }];
    hub.set_pick(
        AgentKind::Claude,
        &AgentSettings {
            model: Some("sonnet".into()),
            effort: Some("high".into()),
            permission_mode: None,
            account: None,
        },
    )
    .await
    .unwrap();
    hub.set_pick(
        AgentKind::Claude,
        &AgentSettings {
            model: None,
            effort: Some("max".into()),
            permission_mode: Some("bypassPermissions".into()),
            account: None,
        },
    )
    .await
    .unwrap();
    let next = hub
        .create_thread(
            corra_hub::hub::NewThread::new(q.id, AgentKind::Claude),
            say(),
        )
        .await
        .unwrap();
    assert_eq!(next.settings.model.as_deref(), Some("sonnet"));
    assert_eq!(next.settings.effort.as_deref(), Some("max"));
    assert_eq!(
        next.settings.permission_mode.as_deref(),
        Some("default"),
        "a thread started without a permission mode took the pick's instead of Claude Code's default"
    );

    let agy = hub
        .create_thread(
            corra_hub::hub::NewThread::new(p.id, AgentKind::Antigravity),
            say(),
        )
        .await
        .unwrap();
    assert_eq!(
        agy.settings.model, None,
        "a Claude Code pick reached an Antigravity thread"
    );
}
