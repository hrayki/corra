use std::time::Duration;

use corra_hub::db::NewMachine;
use corra_hub::hub::HubRef;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use serde_json::json;
use tokio::sync::mpsc;

async fn open(dir: &std::path::Path) -> HubRef {
    corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub
}

async fn setup(hub: &HubRef) -> (ProjectId, MachineId, mpsc::UnboundedReceiver<HubMsg>) {
    let p = hub
        .create_project(corra_hub::hub::NewProject {
            name: "p".into(),
            provider: Some("existing".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: "existing".into(),
            project: None,
            size: "existing".into(),
            token_hash: "x".into(),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    hub.set_machine_prefs(
        m.id,
        corra_hub::hub::MachinePrefs {
            use_hub_logins: true,
            apply_setup: false,
        },
    )
    .await
    .unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(m.id, tx, Default::default()).await;
    (p.id, m.id, rx)
}

async fn title_asked(
    hub: &HubRef,
    machine: MachineId,
    rx: &mut mpsc::UnboundedReceiver<HubMsg>,
) -> (u64, String, Vec<(String, String)>) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(HubMsg::Request {
                    id,
                    body: RunnerRequest::Title { prompt, env },
                }) => return (id, prompt, env),
                Some(HubMsg::Request { id, .. }) => hub.resolve_pending(machine, id, Ok(json!({}))),
                _ => {}
            }
        }
    })
    .await
    .expect("the hub never asked for a title")
}

async fn title_of(hub: &HubRef, thread: ThreadId, want: &str) -> String {
    for _ in 0..50 {
        let t = hub.db().thread(thread).await.unwrap().unwrap().title;
        if t == want {
            return t;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    hub.db().thread(thread).await.unwrap().unwrap().title
}

fn text(s: &str) -> Vec<InputPart> {
    vec![InputPart::Text { text: s.into() }]
}

#[tokio::test]
async fn claude_titles_a_new_thread_of_either_agent_from_its_first_message() {
    for agent in [AgentKind::Claude, AgentKind::Antigravity] {
        let dir = tempfile::tempdir().unwrap();
        let hub = open(dir.path()).await;
        hub.secrets()
            .set("claude.token", "oauth-token")
            .await
            .unwrap();
        let (project, machine, mut rx) = setup(&hub).await;
        let first =
            "Split the session store into a reader and a writer, and keep one cache for both.";
        let t = hub
            .create_thread(
                corra_hub::hub::NewThread {
                    machine: Some(machine),
                    ..corra_hub::hub::NewThread::new(project, agent)
                },
                text(first),
            )
            .await
            .unwrap();
        let (id, prompt, env) = title_asked(&hub, machine, &mut rx).await;
        assert!(prompt.contains(first), "{prompt}");
        assert!(
            env.iter()
                .any(|(k, v)| k == "CLAUDE_CODE_OAUTH_TOKEN" && v == "oauth-token"),
            "{agent:?} thread asked without Claude's sign-in"
        );
        hub.resolve_pending(
            machine,
            id,
            Ok(json!({ "title": "Split the session store" })),
        );
        assert_eq!(
            title_of(&hub, t.id, "Split the session store").await,
            "Split the session store"
        );
    }
}

#[tokio::test]
async fn a_thread_renamed_before_its_title_arrives_keeps_the_new_name() {
    let dir = tempfile::tempdir().unwrap();
    let hub = open(dir.path()).await;
    hub.secrets()
        .set("claude.token", "oauth-token")
        .await
        .unwrap();
    let (project, machine, mut rx) = setup(&hub).await;
    let t = hub
        .create_thread(
            corra_hub::hub::NewThread {
                machine: Some(machine),
                ..corra_hub::hub::NewThread::new(project, AgentKind::Claude)
            },
            text("Fix the flaky login test"),
        )
        .await
        .unwrap();
    let (id, _, _) = title_asked(&hub, machine, &mut rx).await;
    let mut renamed = hub.db().thread(t.id).await.unwrap().unwrap();
    renamed.title = "Login flake".into();
    let row = renamed.clone();
    hub.db()
        .modify_thread(renamed.id, move |t| {
            *t = row;
            true
        })
        .await
        .unwrap();
    hub.resolve_pending(machine, id, Ok(json!({ "title": "Fix flaky login test" })));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        hub.db().thread(t.id).await.unwrap().unwrap().title,
        "Login flake"
    );
}
