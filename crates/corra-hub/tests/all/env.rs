use corra_hub::calls::exec_call;
use corra_hub::hub::{HubRef, NewProject, Outbound};
use corra_proto::app::{AppCall, HubToApp};
use corra_proto::*;

async fn test_hub(dir: &std::path::Path) -> HubRef {
    corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub
}

async fn project(hub: &HubRef, name: &str, env: &[&str]) -> Project {
    hub.create_project(NewProject {
        name: name.into(),
        provider: Some("existing".into()),
        env: env.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn env_of(hub: &HubRef, p: &Project) -> Vec<(String, String)> {
    let p = hub.db().project(p.id).await.unwrap().unwrap();
    hub.project_env(&p).await.unwrap()
}

#[tokio::test]
async fn two_projects_get_the_same_variable_from_different_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let a = hub
        .save_env(None, "Railway — corra", "RAILWAY_TOKEN", Some("one"))
        .await
        .unwrap();
    let b = hub
        .save_env(None, "Railway — atlas", "RAILWAY_TOKEN", Some("two"))
        .await
        .unwrap();
    let corra = project(&hub, "corra", &[a.key.as_str()]).await;
    let atlas = project(&hub, "atlas", &[b.key.as_str()]).await;
    let shared = project(&hub, "docs", &[a.key.as_str()]).await;
    assert_eq!(
        env_of(&hub, &corra).await,
        vec![("RAILWAY_TOKEN".into(), "one".into())]
    );
    assert_eq!(
        env_of(&hub, &atlas).await,
        vec![("RAILWAY_TOKEN".into(), "two".into())]
    );
    assert_eq!(
        env_of(&hub, &shared).await,
        vec![("RAILWAY_TOKEN".into(), "one".into())]
    );

    let both = hub
        .resolve_env(&[a.key.clone(), b.key.clone()], false)
        .await;
    assert!(both.is_err());
    let either = hub.resolve_env(&["RAILWAY_TOKEN".into()], true).await;
    assert!(either.is_err());
    assert_eq!(
        hub.resolve_env(&["Railway — atlas".into()], true)
            .await
            .unwrap(),
        vec![b.key.clone()]
    );
}

#[tokio::test]
async fn deleting_a_secret_takes_it_off_every_project() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let s = hub
        .save_env(None, "Stripe test", "STRIPE_KEY", Some("sk_test"))
        .await
        .unwrap();
    let p = project(&hub, "shop", &[s.key.as_str()]).await;
    exec_call(&hub, AppCall::DeleteEnv { key: s.key.clone() })
        .await
        .unwrap();
    assert!(
        hub.db()
            .project(p.id)
            .await
            .unwrap()
            .unwrap()
            .env
            .is_empty()
    );
    assert!(hub.env_secrets().await.unwrap().is_empty());
    assert!(env_of(&hub, &p).await.is_empty());
}

async fn thread_in(hub: &HubRef, p: &Project) -> (MachineId, ThreadId) {
    let m = hub
        .db()
        .insert_machine(corra_hub::db::NewMachine {
            name: format!("{}-m", p.name),
            provider: "modal".into(),
            kind: Some("vm".into()),
            status: MachineStatus::Connected,
            project: Some(p.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: format!("{}-hash", p.name),
            provider_ref: None,
        })
        .await
        .unwrap();
    let now = now_ms();
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(m.id),
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: now,
        updated_at: now,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    (m.id, t.id)
}

#[tokio::test]
async fn a_manager_saves_attaches_and_removes_env_vars_without_reading_a_value() {
    let dir = tempfile::tempdir().unwrap();
    let hub = test_hub(dir.path()).await;
    let ops = hub
        .create_project(NewProject {
            name: "ops".into(),
            provider: Some("modal".into()),
            trusted: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let web = project(&hub, "web", &[]).await;
    let (m, t) = thread_in(&hub, &ops).await;
    let tool = |action: &'static str, input: serde_json::Value| {
        let hub = hub.clone();
        async move { corra_hub::tools::call(&hub, m, t, "turn", action, input).await }
    };

    for (label, value) in [("Railway — corra", "one"), ("Railway — atlas", "two")] {
        let written = tool(
            "env.set",
            serde_json::json!({ "label": label, "var": "RAILWAY_TOKEN", "value": value }),
        );
        assert!(
            written.await.is_err(),
            "a value written in a thread was saved"
        );
        hub.save_env(None, label, "RAILWAY_TOKEN", Some(value))
            .await
            .unwrap();
    }
    tool(
        "env.attach",
        serde_json::json!({ "env": "Railway — corra", "project": "web" }),
    )
    .await
    .unwrap();
    assert_eq!(
        env_of(&hub, &web).await,
        [("RAILWAY_TOKEN".to_string(), "one".to_string())]
    );
    tool(
        "env.attach",
        serde_json::json!({ "env": "Railway — atlas", "project": "web" }),
    )
    .await
    .unwrap();
    tool(
        "env.set",
        serde_json::json!({ "env": "Railway — atlas", "label": "Railway — atlas", "var": "RAILWAY_TOKEN" }),
    )
    .await
    .unwrap();
    assert_eq!(
        env_of(&hub, &web).await,
        [("RAILWAY_TOKEN".to_string(), "two".to_string())]
    );

    let listed = tool("env.list", serde_json::json!({})).await.unwrap();
    assert_eq!(
        listed,
        serde_json::json!([
            { "label": "Railway — atlas", "var": "RAILWAY_TOKEN", "projects": ["web"] },
            { "label": "Railway — corra", "var": "RAILWAY_TOKEN", "projects": [] },
        ])
    );

    tool(
        "env.attach",
        serde_json::json!({ "env": "Railway — atlas", "project": "web", "attached": false }),
    )
    .await
    .unwrap();
    assert!(env_of(&hub, &web).await.is_empty());
    tool(
        "env.remove",
        serde_json::json!({ "env": "Railway — corra" }),
    )
    .await
    .unwrap();
    assert_eq!(hub.env_secrets().await.unwrap().len(), 1);

    let mut news = hub.subscribe();
    let labels = async |news: &mut tokio::sync::broadcast::Receiver<_>| loop {
        let out: std::sync::Arc<Outbound> = news.recv().await.unwrap();
        if let Outbound::All(HubToApp::EnvVars { env }) = &*out {
            return env.iter().map(|e| e.label.clone()).collect::<Vec<_>>();
        }
    };
    tool(
        "env.set",
        serde_json::json!({ "env": "Railway — atlas", "label": "Railway", "var": "RAILWAY_TOKEN" }),
    )
    .await
    .unwrap();
    assert_eq!(labels(&mut news).await, ["Railway"]);
    tool("env.remove", serde_json::json!({ "env": "Railway" }))
        .await
        .unwrap();
    assert!(labels(&mut news).await.is_empty());

    let (wm, wt) = thread_in(&hub, &web).await;
    assert!(
        corra_hub::tools::call(&hub, wm, wt, "turn", "env.list", serde_json::json!({}))
            .await
            .is_err()
    );
}
