use std::time::Duration;

use corra_hub::db::NewMachine;
use corra_hub::hub::HubRef;
use corra_proto::runner::{AgentLaunch, HubMsg, RunnerMsg, RunnerRequest};
use corra_proto::*;
use serde_json::json;
use tokio::sync::mpsc;

pub async fn open(dir: &std::path::Path) -> HubRef {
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

pub async fn setup(hub: &HubRef) -> (ProjectId, MachineId, mpsc::UnboundedReceiver<HubMsg>) {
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
            disk_gb: None,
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

struct Asked {
    id: u64,
    agent: AgentKind,
    prompt: String,
    launch: AgentLaunch,
}

async fn prompted(
    hub: &HubRef,
    machine: MachineId,
    rx: &mut mpsc::UnboundedReceiver<HubMsg>,
    thread: ThreadId,
) {
    while let Some(msg) = rx.recv().await {
        if let HubMsg::Prompt { spec, .. } = &msg
            && spec.thread == thread
        {
            return;
        }
        if let HubMsg::Request { id, body } = msg {
            assert!(!matches!(body, RunnerRequest::Title { .. }), "asked early");
            hub.resolve_pending(machine, id, Ok(json!({})));
        }
    }
    panic!("the runner's channel closed");
}

async fn title_asked(
    hub: &HubRef,
    machine: MachineId,
    rx: &mut mpsc::UnboundedReceiver<HubMsg>,
) -> Asked {
    tokio::time::timeout(Duration::from_secs(300), async {
        loop {
            match rx.recv().await {
                Some(HubMsg::Request {
                    id,
                    body:
                        RunnerRequest::Title {
                            agent,
                            prompt,
                            launch,
                        },
                }) => {
                    return Asked {
                        id,
                        agent,
                        prompt,
                        launch,
                    };
                }
                Some(HubMsg::Request { id, .. }) => hub.resolve_pending(machine, id, Ok(json!({}))),
                _ => {}
            }
        }
    })
    .await
    .expect("the hub never asked for a title")
}

fn titled(title: &str, model: &str) -> serde_json::Value {
    json!({
        "title": title,
        "models": [{ "model": model, "input_tokens": 900, "output_tokens": 12, "cache_read_tokens": 0, "cache_write_tokens": 0, "cost_usd": 0.001 }],
    })
}

fn title_usage(hub: &HubRef, thread: ThreadId) -> Vec<(String, String, i64, i64)> {
    let c = rusqlite::Connection::open(hub.data().join("corra.db")).unwrap();
    c.prepare("SELECT model, agent, input_tokens, turns FROM usage_turns WHERE thread = ?1")
        .unwrap()
        .query_map([thread.to_string()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

async fn thread_when(hub: &HubRef, thread: ThreadId, done: impl Fn(&Thread) -> bool) -> Thread {
    let done = &done;
    crate::until(hub, "the thread changing", move || async move {
        done(&hub.db().thread(thread).await.unwrap().unwrap())
    })
    .await;
    hub.db().thread(thread).await.unwrap().unwrap()
}

async fn title_of(hub: &HubRef, thread: ThreadId, want: &str) -> String {
    thread_when(hub, thread, |t| t.title == want).await.title
}

fn text(s: &str) -> Vec<InputPart> {
    vec![InputPart::Text { text: s.into() }]
}

#[tokio::test]
async fn a_claude_thread_is_titled_by_haiku_and_the_title_counts_in_usage() {
    let dir = tempfile::tempdir().unwrap();
    let hub = open(dir.path()).await;
    hub.secrets()
        .set("claude.token", "oauth-token")
        .await
        .unwrap();
    let (project, machine, mut rx) = setup(&hub).await;
    let first = "Split the session store into a reader and a writer, and keep one cache for both.";
    let t = hub
        .create_thread(
            corra_hub::hub::NewThread {
                machine: Some(machine),
                ..corra_hub::hub::NewThread::new(project, AgentKind::Claude)
            },
            text(first),
        )
        .await
        .unwrap();
    let asked = title_asked(&hub, machine, &mut rx).await;
    assert_eq!(asked.agent, AgentKind::Claude);
    assert!(asked.prompt.contains(first), "{}", asked.prompt);
    assert!(
        asked
            .launch
            .env
            .iter()
            .any(|(k, v)| k == "CLAUDE_CODE_OAUTH_TOKEN" && v == "oauth-token"),
        "asked without Claude's sign-in"
    );
    hub.resolve_pending(
        machine,
        asked.id,
        Ok(titled("Split the session store", "claude-haiku-5-5")),
    );
    assert_eq!(
        title_of(&hub, t.id, "Split the session store").await,
        "Split the session store"
    );
    assert_eq!(
        title_usage(&hub, t.id),
        [("claude-haiku-5-5".to_string(), "claude".to_string(), 900, 0)]
    );
}

#[tokio::test]
async fn a_thread_made_before_its_attachments_waits_for_its_first_message_and_is_named_by_it() {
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
            vec![],
        )
        .await
        .unwrap();
    let made = thread_when(&hub, t.id, |t| t.status == ThreadStatus::Idle).await;
    assert_eq!((made.status, made.last_seq), (ThreadStatus::Idle, 0));
    assert!(hub.queued(t.id).await.is_empty());

    let first = "Describe the three photos I attached.";
    let mut input = vec![InputPart::File {
        name: "glacier.jpg".into(),
        path: "~/shots/glacier.jpg".into(),
        size: 18_616_096,
        media_type: Some("image/jpeg".into()),
        hub_copy: None,
    }];
    input.extend(text(first));
    hub.send(t.id, input, None, false).await.unwrap();
    assert_eq!(title_of(&hub, t.id, first).await, first);
    let asked = title_asked(&hub, machine, &mut rx).await;
    assert!(asked.prompt.contains(first), "{}", asked.prompt);
}

async fn no_title_asked(
    hub: &HubRef,
    machine: MachineId,
    rx: &mut mpsc::UnboundedReceiver<HubMsg>,
) {
    let extra = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            match rx.recv().await {
                Some(HubMsg::Request {
                    body: RunnerRequest::Title { .. },
                    ..
                }) => return true,
                Some(HubMsg::Request { id, .. }) => hub.resolve_pending(machine, id, Ok(json!({}))),
                Some(_) => {}
                None => return false,
            }
        }
    })
    .await;
    assert!(extra.is_err(), "the hub asked another agent for a title");
}

#[tokio::test(start_paused = true)]
async fn an_agent_that_names_its_own_threads_is_waited_for_and_only_its_own_agent_titles_it() {
    let dir = tempfile::tempdir().unwrap();
    let hub = open(dir.path()).await;
    hub.secrets()
        .set("claude.token", "oauth-token")
        .await
        .unwrap();
    let (project, machine, mut rx) = setup(&hub).await;
    let mut named = vec![];
    for own in [true, false] {
        let t = hub
            .create_thread(
                corra_hub::hub::NewThread {
                    machine: Some(machine),
                    ..corra_hub::hub::NewThread::new(project, AgentKind::Antigravity)
                },
                text("Make the sidebar remember which projects are folded"),
            )
            .await
            .unwrap();
        prompted(&hub, machine, &mut rx, t.id).await;
        let (tx, _) = mpsc::unbounded_channel();
        corra_hub::calls::from_runner(
            &hub,
            machine,
            &tx,
            RunnerMsg::Event {
                thread: t.id,
                seq: 1,
                ts: now_ms(),
                event: Event::TurnStarted {
                    turn: "u1".into(),
                    input: text("Make the sidebar remember which projects are folded"),
                    settings: AgentSettings::default(),
                    cause: None,
                },
            },
        )
        .await
        .unwrap();
        if own {
            tokio::time::sleep(Duration::from_secs(60)).await;
            corra_hub::calls::from_runner(
                &hub,
                machine,
                &tx,
                RunnerMsg::Titled {
                    thread: t.id,
                    title: "Remember folded projects".into(),
                },
            )
            .await
            .unwrap();
        }
        named.push(t.id);
    }
    let first = title_asked(&hub, machine, &mut rx).await;
    assert_eq!(first.agent, AgentKind::Antigravity);
    hub.resolve_pending(
        machine,
        first.id,
        Err("Antigravity isn't on this machine".into()),
    );
    no_title_asked(&hub, machine, &mut rx).await;
    assert_eq!(
        title_of(&hub, named[0], "Remember folded projects").await,
        "Remember folded projects"
    );
    assert_eq!(
        title_of(
            &hub,
            named[1],
            "Make the sidebar remember which projects are folded"
        )
        .await,
        "Make the sidebar remember which projects are folded"
    );
    assert!(title_usage(&hub, named[0]).is_empty());
    assert!(title_usage(&hub, named[1]).is_empty());
}

#[tokio::test(start_paused = true)]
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
    let id = title_asked(&hub, machine, &mut rx).await.id;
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
    hub.resolve_pending(
        machine,
        id,
        Ok(titled("Fix flaky login test", "claude-haiku-5-5")),
    );
    for _ in 0..10_000 {
        if !title_usage(&hub, t.id).is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        !title_usage(&hub, t.id).is_empty(),
        "the title was never counted"
    );
    for _ in 0..50 {
        tokio::task::yield_now().await;
        assert_eq!(
            hub.db().thread(t.id).await.unwrap().unwrap().title,
            "Login flake"
        );
    }
}
