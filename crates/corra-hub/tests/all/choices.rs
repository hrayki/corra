use std::time::Duration;

use corra_hub::hub::HubRef;
use corra_proto::app::HubToApp;
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest};
use corra_proto::*;
use serde_json::json;
use tokio::sync::mpsc;

use super::titles::{open, setup};

fn claude(version: &str, update: Option<AgentUpdate>) -> AgentAvailability {
    AgentAvailability {
        kind: AgentKind::Claude,
        version: Some(version.into()),
        update,
        latest: None,
        harness: None,
    }
}

fn listed(version: &str, opus: &str) -> serde_json::Value {
    let model =
        |id: &str, resolved: &str| json!({ "id": id, "name": id, "resolved_model": resolved });
    json!({
        "agent": "claude",
        "version": version,
        "models": [model("opus", opus), model("haiku", "claude-haiku-5-5")],
        "modes": [],
    })
}

async fn reports(hub: &HubRef, machine: MachineId, agent: AgentAvailability) {
    let (tx, _) = mpsc::unbounded_channel();
    let msg = RunnerMsg::Agents {
        agents: vec![agent],
    };
    hub.from_runner(machine, &tx, msg).await.unwrap();
}

async fn models_asked(rx: &mut mpsc::UnboundedReceiver<HubMsg>) -> u64 {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let Some(HubMsg::Request {
                id,
                body: RunnerRequest::AgentModels { .. },
            }) = rx.recv().await
            {
                return id;
            }
        }
    })
    .await
    .expect("the hub never asked for the models")
}

async fn models_asked_after_the_wake(rx: &mut mpsc::UnboundedReceiver<HubMsg>) -> u64 {
    tokio::time::pause();
    let id = loop {
        tokio::time::advance(Duration::from_millis(1)).await;
        if let Ok(HubMsg::Request {
            id,
            body: RunnerRequest::AgentModels { .. },
        }) = rx.try_recv()
        {
            break id;
        }
    };
    tokio::time::resume();
    id
}

async fn versions_shown(hub: &HubRef, want: &[&str]) -> Vec<AgentChoices> {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let HubToApp::Snapshot { choices, .. } = hub.snapshot().await.unwrap() else {
                panic!("not a snapshot");
            };
            if choices.iter().map(|c| &c.version).eq(want) {
                return choices;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the app never got the models")
}

async fn needs(
    hub: &HubRef,
    (project, machine): (ProjectId, MachineId),
    rx: &mut mpsc::UnboundedReceiver<HubMsg>,
    model: &str,
) -> Option<String> {
    let t = hub
        .create_thread(
            corra_hub::hub::NewThread {
                machine: Some(machine),
                settings: AgentSettings {
                    model: Some(model.into()),
                    ..Default::default()
                },
                ..corra_hub::hub::NewThread::new(project, AgentKind::Claude)
            },
            vec![InputPart::Text { text: "Hi".into() }],
        )
        .await
        .unwrap();
    loop {
        let msg = rx.recv().await.unwrap();
        if let HubMsg::Request { id, .. } = msg {
            hub.resolve_pending(machine, id, Ok(json!({})));
        } else if let HubMsg::Prompt { spec, .. } = msg
            && spec.thread == t.id
        {
            return spec.agent_version;
        }
    }
}

#[tokio::test]
async fn a_new_model_reaches_every_app_and_names_the_agent_version_it_needs() {
    let dir = tempfile::tempdir().unwrap();
    let hub = open(dir.path()).await;
    let (project, machine, mut rx) = setup(&hub).await;
    let info: MachineInfo = serde_json::from_value(json!({
        "hostname": "h", "os": "Linux", "cpus": 2, "memory_mb": 4096,
        "runner_version": "0.1.0", "home": "/root", "agents": []
    }))
    .unwrap();
    hub.db().set_machine_info(machine, &info).await.unwrap();

    reports(&hub, machine, claude("2.1.8", None)).await;
    let id = models_asked(&mut rx).await;
    hub.resolve_pending(machine, id, Ok(listed("2.1.8", "claude-opus-5-5")));
    versions_shown(&hub, &["2.1.8"]).await;
    let at = (project, machine);
    assert_eq!(needs(&hub, at, &mut rx, "opus").await, None);

    reports(&hub, machine, claude("2.1.9", None)).await;
    let id = models_asked(&mut rx).await;
    hub.resolve_pending(machine, id, Ok(listed("2.1.9", "claude-opus-5-6")));
    let shown = versions_shown(&hub, &["2.1.9"]).await;
    assert_eq!(
        shown[0].models[0].resolved_model.as_deref(),
        Some("claude-opus-5-6")
    );
    assert_eq!(
        needs(&hub, at, &mut rx, "opus").await.as_deref(),
        Some("2.1.9")
    );
    assert_eq!(needs(&hub, at, &mut rx, "haiku").await, None);

    let latest = "2.1.9".to_string();
    let theirs = claude("2.1.8", Some(AgentUpdate::Outdated { latest }));
    reports(&hub, machine, theirs).await;
    versions_shown(&hub, &["2.1.9", "2.1.8"]).await;
}

#[tokio::test]
async fn the_models_an_older_hub_last_saw_are_there_before_any_machine_wakes() {
    let dir = super::schema::fixture_of("corra-v64.db");
    let old = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
    let last = serde_json::to_string(&super::schema_fixture::fixture_session(None)).unwrap();
    old.execute(
        "INSERT INTO events (thread, seq, ts, kind, data)
         SELECT id, 1000000, 1764000003000, 'session', ?1 FROM threads WHERE agent = 'claude' ORDER BY updated_at DESC LIMIT 1",
        [last],
    )
    .unwrap();
    drop(old);
    let hub = super::schema::migrate(dir.path()).await;
    let shown = versions_shown(&hub, &[""]).await;
    assert_eq!(shown[0].models[0].name, "Opus");
}

fn session(version: &str, opus: &str) -> Event {
    let mut e = super::schema_fixture::fixture_session(Some(version));
    if let Event::Session { models, .. } = &mut e {
        models[0].name = opus.into();
    }
    e
}

async fn opus_shown(hub: &HubRef, agent: AgentKind) -> Option<String> {
    let HubToApp::Snapshot { choices, .. } = hub.snapshot().await.unwrap() else {
        panic!("not a snapshot");
    };
    let listed = choices.into_iter().find(|c| c.agent == agent)?;
    listed
        .models
        .into_iter()
        .find(|m| m.id == "opus")
        .map(|m| m.name)
}

#[tokio::test]
async fn a_thread_that_reports_a_renamed_model_renames_it_for_every_agent() {
    let dir = tempfile::tempdir().unwrap();
    let hub = open(dir.path()).await;
    let (project, machine, _rx) = setup(&hub).await;
    for agent in AgentKind::ALL {
        let t = hub
            .create_thread(
                corra_hub::hub::NewThread {
                    machine: Some(machine),
                    ..corra_hub::hub::NewThread::new(project, agent)
                },
                vec![],
            )
            .await
            .unwrap();
        for (at, says, shows) in [
            (1_000, "Opus 5.5", "Opus 5.5"),
            (3_000, "Opus 5.6", "Opus 5.6"),
            (2_000, "Opus 5.5", "Opus 5.6"),
        ] {
            hub.append(t.id, None, at, session("9.9.9", says))
                .await
                .unwrap();
            assert_eq!(opus_shown(&hub, agent).await.as_deref(), Some(shows));
        }
    }
}

#[tokio::test]
async fn a_list_an_older_hub_kept_is_asked_for_again_and_shown_until_then() {
    let dir = super::schema::fixture_of("corra-v65.db");
    let hub = super::schema::migrate(dir.path()).await;
    let kept = versions_shown(&hub, &["2.1.9"]).await;
    let (_, machine, mut rx) = setup(&hub).await;
    let info: MachineInfo = serde_json::from_value(json!({
        "hostname": "h", "os": "Linux", "cpus": 2, "memory_mb": 4096,
        "runner_version": "0.1.0", "home": "/root", "agents": []
    }))
    .unwrap();
    hub.db().set_machine_info(machine, &info).await.unwrap();
    assert_eq!(
        kept[0].models[0].resolved_model.as_deref(),
        Some("claude-opus-5-6")
    );

    reports(&hub, machine, claude("2.1.9", None)).await;
    let id = models_asked_after_the_wake(&mut rx).await;
    hub.resolve_pending(machine, id, Ok(listed("2.1.9", "claude-opus-6")));
    tokio::time::timeout(Duration::from_secs(60), async {
        while versions_shown(&hub, &["2.1.9"]).await[0].models[0]
            .resolved_model
            .as_deref()
            != Some("claude-opus-6")
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the corrected list never reached the app");
}
