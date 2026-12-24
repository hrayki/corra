use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject};
use corra_hub::import::Wanted;
use corra_hub::providers::{Description, Provider};
use corra_proto::app::AppCall;
use corra_proto::reply::AgentSessions;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

struct Cloud;

#[async_trait]
impl Provider for Cloud {
    fn name(&self) -> &'static str {
        "importcloud"
    }

    fn describe(&self) -> Description {
        Description {
            label: "ImportCloud",
            about: "test provider",
            keys_url: None,
            credentials: &[],
            kinds: vec![],
            listed: true,
        }
    }

    fn creates_machines(&self) -> bool {
        true
    }
}

const DAY: i64 = 86_400_000;

struct Rig {
    _dir: tempfile::TempDir,
    hub: HubRef,
    project: Project,
    machine: MachineId,
    asked: Arc<Mutex<Vec<RunnerRequest>>>,
}

fn answer(body: &RunnerRequest) -> Value {
    if let RunnerRequest::ImportSession { session, .. } = body {
        let at = if session == "old" {
            now_ms() - 30 * DAY
        } else {
            now_ms() - 60_000
        };
        return json!({
            "cwd": "/home/corra/projects/app",
            "title": format!("Session {session}"),
            "updated_at": at,
            "history": [
                [at, { "kind": "turn_started", "turn": "u1", "input": [{ "type": "text", "text": "hello" }], "settings": {} }],
                [at, { "kind": "turn_completed", "turn": "u1", "outcome": "completed" }],
            ],
        });
    }
    assert!(
        matches!(body, RunnerRequest::AgentSessions { .. }),
        "unexpected request {body:?}"
    );
    json!({
        "sessions": [
            { "agent": "opencode", "id": "known", "cwd": "/home/corra/projects/app", "title": "Already a thread", "updated_at": now_ms() },
            { "agent": "opencode", "id": "fresh", "cwd": "/home/corra/projects/app", "title": "Tidy the docs", "updated_at": now_ms() },
            { "agent": "codex", "id": "known", "cwd": "/home/corra/projects/app", "title": "Same id, other agent", "updated_at": now_ms() },
        ],
        "missed": [{ "agent": "antigravity", "error": "Antigravity needs a Google sign-in on this machine" }],
    })
}

async fn rig() -> Rig {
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
    hub.providers().add(Arc::new(Cloud));
    let mut project = hub
        .create_project(NewProject {
            name: "app".into(),
            provider: Some("importcloud".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "app-box".into(),
            provider: "importcloud".into(),
            project: Some(project.id),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: Some("ref".into()),
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    project.default_machine = Some(machine);
    let row = project.clone();
    hub.db()
        .change_project(project.id, move |p| {
            *p = row;
            Ok(Some(()))
        })
        .await
        .unwrap();
    let asked: Arc<Mutex<Vec<RunnerRequest>>> = Arc::default();
    attach(&hub, machine, asked.clone()).await;
    Rig {
        _dir: dir,
        hub,
        project,
        machine,
        asked,
    }
}

async fn attach(hub: &HubRef, machine: MachineId, asked: Arc<Mutex<Vec<RunnerRequest>>>) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, Default::default()).await;
    let h = hub.clone();
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let HubMsg::Request { id, body } = msg {
                h.resolve_pending(machine, id, Ok(answer(&body)));
                asked.lock().unwrap().push(body);
            }
        }
    });
}

async fn thread_on(hub: &HubRef, project: ProjectId, machine: MachineId, session: &str) {
    let t = Thread {
        id: new_id(),
        project,
        title: "t".into(),
        agent: AgentKind::Opencode,
        machine: Some(machine),
        session_id: Some(session.into()),
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: now_ms(),
        updated_at: now_ms(),
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
}

#[tokio::test]
async fn an_agents_short_runs_are_told_the_shared_telemetry_setting() {
    let r = rig().await;
    for telemetry in [false, true] {
        r.hub
            .change_setting(corra_proto::app::SettingChange::AgentTelemetry(telemetry))
            .await
            .unwrap();
        r.asked.lock().unwrap().clear();
        corra_hub::import::sessions(&r.hub, r.machine)
            .await
            .unwrap();
        corra_hub::import::session(&r.hub, wanted(&r, &format!("with-{telemetry}")))
            .await
            .unwrap();
        let asked = r.asked.lock().unwrap();
        let [
            RunnerRequest::AgentSessions { agents },
            RunnerRequest::ImportSession { launch, .. },
        ] = asked.as_slice()
        else {
            panic!("{asked:?}");
        };
        assert!(agents.iter().all(|a| a.launch.telemetry == telemetry));
        assert_eq!(launch.telemetry, telemetry);
    }
}

fn wanted(r: &Rig, session: &str) -> Wanted {
    Wanted {
        machine: r.machine,
        agent: AgentKind::Opencode,
        session: session.into(),
        project: None,
    }
}

#[tokio::test]
async fn every_agents_sessions_are_listed_except_those_already_threads() {
    let r = rig().await;
    thread_on(&r.hub, r.project.id, r.machine, "known").await;
    let listed: AgentSessions = serde_json::from_value(
        corra_hub::calls::exec_call(&r.hub, AppCall::AgentSessions { machine: r.machine })
            .await
            .unwrap(),
    )
    .unwrap();
    let ids: Vec<(AgentKind, &str)> = listed
        .sessions
        .iter()
        .map(|s| (s.agent, s.id.as_str()))
        .collect();
    assert_eq!(
        ids,
        [(AgentKind::Opencode, "fresh"), (AgentKind::Codex, "known")]
    );
    assert_eq!(listed.missed.len(), 1);
    let asked = r.asked.lock().unwrap();
    let Some(RunnerRequest::AgentSessions { agents }) = asked.first() else {
        panic!("{asked:?}");
    };
    assert_eq!(
        agents.iter().map(|a| a.agent).collect::<Vec<_>>(),
        AgentKind::ALL
    );
}

#[tokio::test]
async fn a_session_comes_in_with_its_history_and_an_old_one_arrives_settled() {
    let r = rig().await;
    let recent = corra_hub::import::session(&r.hub, wanted(&r, "recent"))
        .await
        .unwrap();
    let old = corra_hub::import::session(&r.hub, wanted(&r, "old"))
        .await
        .unwrap();
    for (id, session, settled) in [(recent.thread, "recent", false), (old.thread, "old", true)] {
        let t = r.hub.db().thread(id).await.unwrap().unwrap();
        assert_eq!(
            (
                t.project,
                t.agent,
                t.session_id.as_deref(),
                t.machine,
                t.cwd.as_str(),
                t.title.as_str(),
                t.settled_at.is_some(),
            ),
            (
                r.project.id,
                AgentKind::Opencode,
                Some(session),
                Some(r.machine),
                "/home/corra/projects/app",
                format!("Session {session}").as_str(),
                settled,
            )
        );
        let events = r.hub.db().events_after(id, 0, 100).await.unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(t.last_seq, 3);
        assert!(
            matches!(&events[2].event, Event::Notice { text, .. } if text.starts_with("Brought in from OpenCode"))
        );
    }
}

#[tokio::test]
async fn imported_settings_keep_each_agents_own_defaults_instead_of_a_claudes_project_defaults() {
    let r = rig().await;
    let mut p = r.project.clone();
    p.settings = AgentSettings {
        model: Some("opus".into()),
        effort: Some("high".into()),
        permission_mode: Some("bypassPermissions".into()),
        account: None,
    };
    let row = p.clone();
    r.hub
        .db()
        .change_project(p.id, move |p| {
            *p = row;
            Ok(Some(()))
        })
        .await
        .unwrap();
    let other = corra_hub::import::session(&r.hub, wanted(&r, "recent"))
        .await
        .unwrap();
    let t = r.hub.db().thread(other.thread).await.unwrap().unwrap();
    assert_eq!(
        t.settings,
        AgentSettings {
            permission_mode: Some("build".into()),
            ..Default::default()
        }
    );
    let claude = corra_hub::import::session(
        &r.hub,
        Wanted {
            agent: AgentKind::Claude,
            ..wanted(&r, "recent")
        },
    )
    .await
    .unwrap();
    let t = r.hub.db().thread(claude.thread).await.unwrap().unwrap();
    assert_eq!(t.settings.model.as_deref(), Some("opus"));
    assert_eq!(t.settings.effort.as_deref(), Some("high"));
    assert_eq!(t.settings.permission_mode.as_deref(), Some("default"));
}

#[tokio::test]
async fn a_session_isnt_brought_in_beside_manager_threads() {
    let r = rig().await;
    let ops = r
        .hub
        .create_project(NewProject {
            name: "ops".into(),
            provider: Some("importcloud".into()),
            trusted: true,
            ..Default::default()
        })
        .await
        .unwrap();
    thread_on(&r.hub, ops.id, r.machine, "ops-work").await;
    let err = corra_hub::import::session(&r.hub, wanted(&r, "recent"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("manager threads"), "{err}");
    assert_eq!(r.hub.db().threads().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_session_brought_in_twice_at_once_becomes_one_thread() {
    let r = rig().await;
    let (a, b) = tokio::join!(
        corra_hub::import::session(&r.hub, wanted(&r, "recent")),
        corra_hub::import::session(&r.hub, wanted(&r, "recent")),
    );
    let refused = a.as_ref().err().or(b.as_ref().err()).map(|e| e.to_string());
    assert!(a.is_ok() != b.is_ok(), "{refused:?}");
    assert!(
        refused.is_some_and(|e| e.contains("already carries on this OpenCode session")),
        "{a:?} {b:?}"
    );
    assert_eq!(r.hub.db().threads().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_session_from_a_paired_computer_lands_in_its_project_in_its_own_folder() {
    let r = rig().await;
    let laptop = r
        .hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: "laptop-hash".into(),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    let home = r.hub.computer_project(laptop.id).await.unwrap();
    attach(&r.hub, laptop.id, Arc::default()).await;
    let before = r.hub.db().projects().await.unwrap().len();
    let brought = corra_hub::import::session(
        &r.hub,
        Wanted {
            machine: laptop.id,
            ..wanted(&r, "recent")
        },
    )
    .await
    .unwrap();
    let t = r.hub.db().thread(brought.thread).await.unwrap().unwrap();
    assert_eq!(
        (t.project, t.machine, t.cwd.as_str()),
        (home.id, Some(laptop.id), "/home/corra/projects/app")
    );
    assert_eq!(r.hub.db().projects().await.unwrap().len(), before);
}

#[tokio::test]
async fn a_fork_isnt_made_beside_manager_threads() {
    let r = rig().await;
    let parent = corra_hub::import::session(
        &r.hub,
        Wanted {
            agent: AgentKind::Claude,
            ..wanted(&r, "recent")
        },
    )
    .await
    .unwrap()
    .thread;
    r.hub
        .append(
            parent,
            None,
            now_ms(),
            Event::TurnCompleted {
                turn: "t1".into(),
                outcome: corra_proto::TurnOutcome::Completed,
                usage: None,
                error: None,
                anchor: None,
                resets_at: None,
                summary: None,
                session_lost: false,
            },
        )
        .await
        .unwrap();
    let ops = r
        .hub
        .create_project(NewProject {
            name: "ops".into(),
            provider: Some("importcloud".into()),
            trusted: true,
            ..Default::default()
        })
        .await
        .unwrap();
    thread_on(&r.hub, ops.id, r.machine, "ops-work").await;
    let err = r.hub.fork_thread(parent, None).await.unwrap_err();
    assert!(err.to_string().contains("manager threads"), "{err}");
    assert_eq!(r.hub.db().threads().await.unwrap().len(), 2);
}
