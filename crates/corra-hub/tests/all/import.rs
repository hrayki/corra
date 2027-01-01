use std::sync::{Arc, Mutex};

use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject};
use corra_proto::app::AppCall;
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};

const DAY: i64 = 86_400_000;

#[derive(Default)]
struct Laptop {
    sessions: Vec<Value>,
    missed: Vec<Value>,
    asked: Vec<RunnerRequest>,
    drops_at: Option<String>,
    thinks_until: Option<Arc<Notify>>,
}

struct Rig {
    dir: tempfile::TempDir,
    hub: HubRef,
    laptop: Machine,
    own: Project,
    on_it: Arc<Mutex<Laptop>>,
    online: tokio::task::JoinHandle<()>,
}

fn session(agent: &str, id: &str, cwd: &str, repo: Option<&str>, days: i64) -> Value {
    json!({ "agent": agent, "id": id, "cwd": cwd, "title": format!("Session {id}"),
            "updated_at": now_ms() - days * DAY - 60_000, "repo": repo })
}

async fn open(dir: &std::path::Path) -> HubRef {
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    built.state.hub.clone()
}

async fn rig(sessions: Vec<Value>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let hub = open(dir.path()).await;
    let laptop = hub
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
    let own = hub.computer_project(laptop.id).await.unwrap();
    let on_it = Arc::new(Mutex::new(Laptop {
        sessions,
        ..Default::default()
    }));
    let online = connect(&hub, laptop.id, &on_it).await;
    Rig {
        dir,
        hub,
        laptop,
        own,
        on_it,
        online,
    }
}

fn answer(l: &mut Laptop, body: &RunnerRequest) -> Option<Value> {
    if let RunnerRequest::BringSession { session, .. } = body {
        if l.drops_at.take_if(|at| *at == session.id).is_some() {
            return None;
        }
        let at = session.updated_at;
        let silent = session.id.starts_with("silent");
        let files = if silent {
            json!([])
        } else {
            json!([{ "path": format!("{}.jsonl", session.id), "size": 0 }])
        };
        return Some(json!({
            "cwd": session.cwd, "title": session.title, "updated_at": at, "files": files,
            "history": [
                [at, { "kind": "turn_started", "turn": "u1", "input": [{ "type": "text", "text": "hello" }], "settings": {} }],
                [at, { "kind": "turn_completed", "turn": "u1", "outcome": "completed" }],
            ],
        }));
    }
    assert!(
        matches!(body, RunnerRequest::AgentSessions { .. }),
        "unexpected request {body:?}"
    );
    Some(json!({ "sessions": l.sessions, "missed": l.missed }))
}

async fn connect(
    hub: &HubRef,
    machine: MachineId,
    on_it: &Arc<Mutex<Laptop>>,
) -> tokio::task::JoinHandle<()> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, Default::default()).await;
    let (hub, on_it) = (hub.clone(), on_it.clone());
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let HubMsg::Request { id, body } = msg {
                let said = {
                    let mut l = on_it.lock().unwrap();
                    let said = answer(&mut l, &body);
                    l.asked.push(body);
                    said
                };
                let thinks = on_it.lock().unwrap().thinks_until.take();
                if let Some(done) = thinks {
                    done.notified().await;
                }
                match said {
                    Some(v) => hub.resolve_pending(machine, id, Ok(v)),
                    None => {
                        hub.detach_runner(machine);
                        return;
                    }
                }
            }
        }
    })
}

async fn call(r: &Rig, op: fn(MachineId) -> AppCall) {
    corra_hub::calls::exec_call(&r.hub, op(r.laptop.id))
        .await
        .unwrap();
}

async fn look(r: &Rig) -> Outside {
    call(r, |machine| AppCall::LookForThreads { machine }).await;
    outside(r)
}

fn outside(r: &Rig) -> Outside {
    let mut m = r.laptop.clone();
    r.hub.decorate_machine(&mut m);
    m.outside.expect("nobody looked yet")
}

async fn until(r: &Rig, done: impl Fn(&Rig) -> bool) {
    let mut told = r.hub.subscribe();
    while !done(r) {
        tokio::time::timeout(std::time::Duration::from_secs(20), told.recv())
            .await
            .expect("it never happened")
            .ok();
    }
}

async fn bring(r: &Rig) {
    call(r, |machine| AppCall::BringThreads { machine }).await;
    until(r, |r| outside(r).bringing.is_none()).await;
}

async fn project(hub: &HubRef, name: &str, repo: &str) -> Project {
    hub.create_project(NewProject {
        name: name.into(),
        repos: vec![repo.into()],
        provider: Some("modal".into()),
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn thread_of(r: &Rig, session: &str) -> Option<Thread> {
    let all = r.hub.db().threads().await.unwrap();
    all.into_iter()
        .find(|t| t.session_id.as_deref() == Some(session))
}

#[tokio::test]
async fn threads_go_to_the_project_of_their_repo_and_the_rest_to_the_computers_own() {
    let r = rig(vec![
        session("claude", "shop", "/home/me/code/shop", Some("Acme/Shop"), 0),
        session("codex", "twice", "/home/me/code/lib", Some("acme/lib"), 0),
        session("opencode", "notes", "/home/me/notes", None, 30),
        session("claude", "silent", "/home/me/notes", None, 0),
    ])
    .await;
    let shop = project(&r.hub, "shop", "acme/shop").await;
    project(&r.hub, "lib", "acme/lib").await;
    project(&r.hub, "lib-docs", "acme/lib").await;
    r.hub
        .db()
        .change_project(r.own.id, |p| {
            p.settings.model = Some("opus".into());
            Ok(Some(()))
        })
        .await
        .unwrap();
    let seen = look(&r).await;
    assert_eq!((seen.count, seen.asks), (4, true));
    bring(&r).await;

    let t = thread_of(&r, "shop").await.unwrap();
    assert_eq!(
        (t.project, t.machine, t.cwd.as_str(), t.settled_at),
        (shop.id, None, "~/projects/shop", None)
    );
    let files = r.hub.session_files(t.id, None).await.unwrap();
    assert_eq!(files[0].path, "shop.jsonl");
    let events = r.hub.db().events_after(t.id, 0, 100).await.unwrap();
    assert_eq!((events.len(), t.last_seq), (2, 2));

    for (id, folder, old) in [
        ("twice", "/home/me/code/lib", false),
        ("notes", "/home/me/notes", true),
    ] {
        let t = thread_of(&r, id).await.unwrap();
        assert_eq!(
            (t.project, t.machine, t.cwd.as_str(), t.settled_at.is_some()),
            (r.own.id, Some(r.laptop.id), folder, old),
            "{id}"
        );
        assert_eq!(t.settings.model, None, "Claude's model went to {id}");
    }
    assert!(thread_of(&r, "silent").await.is_none());
    let after = look(&r).await;
    assert_eq!((after.count, after.asks), (0, false));
}

#[tokio::test]
async fn an_import_cut_off_halfway_carries_on_after_a_restart_without_doubles() {
    let mut r = rig((0..6)
        .map(|n| session("claude", &format!("s{n}"), "/home/me/notes", None, 0))
        .collect())
    .await;
    look(&r).await;
    r.on_it.lock().unwrap().drops_at = Some("s3".into());
    call(&r, |machine| AppCall::BringThreads { machine }).await;
    (&mut r.online).await.unwrap();
    assert_eq!(r.hub.db().threads().await.unwrap().len(), 3);

    let data = r.dir.path().to_path_buf();
    r.hub = open(&data).await;
    assert_eq!(outside(&r).bringing.map(|b| b.total), Some(6));
    r.online = connect(&r.hub, r.laptop.id, &r.on_it).await;
    corra_hub::import::computer_connected(&r.hub, r.laptop.id);
    until(&r, |r| outside(r).bringing.is_none()).await;
    let mut got: Vec<String> = r
        .hub
        .db()
        .threads()
        .await
        .unwrap()
        .into_iter()
        .filter_map(|t| t.session_id)
        .collect();
    got.sort();
    assert_eq!(got, ["s0", "s1", "s2", "s3", "s4", "s5"]);
    assert_eq!(outside(&r), Outside::default());
}

#[tokio::test]
async fn threads_asked_for_while_a_look_is_running_still_come_in() {
    let r = rig(vec![session("claude", "s1", "/home/me", None, 1)]).await;
    look(&r).await;
    let done = Arc::new(Notify::new());
    r.on_it.lock().unwrap().thinks_until = Some(done.clone());
    let (hub, laptop) = (r.hub.clone(), r.laptop.id);
    let looking = tokio::spawn(async move { corra_hub::import::look(&hub, laptop).await });
    until(&r, |r| outside(r).looking).await;
    corra_hub::import::bring(&r.hub, laptop).await.unwrap();
    done.notify_one();
    looking.await.unwrap().unwrap();
    until(&r, |r| outside(r).bringing.is_none()).await;
    assert!(thread_of(&r, "s1").await.is_some());
}

#[tokio::test]
async fn not_now_is_remembered_until_an_agent_that_was_signed_out_shows_its_threads() {
    let r = rig(vec![session("claude", "one", "/home/me", None, 0)]).await;
    r.on_it.lock().unwrap().missed =
        vec![json!({ "agent": "antigravity", "error": "signed out", "sign_in": true })];
    assert!(look(&r).await.asks);
    call(&r, |machine| AppCall::LeaveThreads { machine }).await;
    assert!(!look(&r).await.asks);
    {
        let mut l = r.on_it.lock().unwrap();
        l.missed.clear();
        l.sessions
            .push(session("claude", "two", "/home/me", None, 0));
    }
    let still = look(&r).await;
    assert_eq!((still.count, still.asks), (2, false));
    r.on_it.lock().unwrap().missed =
        vec![json!({ "agent": "antigravity", "error": "signed out", "sign_in": true })];
    look(&r).await;
    {
        let mut l = r.on_it.lock().unwrap();
        l.missed.clear();
        l.sessions
            .push(session("antigravity", "three", "/home/me", None, 0));
    }
    assert!(look(&r).await.asks);
}

#[tokio::test]
async fn a_thread_deleted_in_corra_isnt_offered_again() {
    let r = rig(vec![session("claude", "gone", "/home/me", None, 0)]).await;
    look(&r).await;
    bring(&r).await;
    let t = thread_of(&r, "gone").await.unwrap();
    let trash = json!({ "op": "update_thread", "thread": t.id, "hidden": true });
    corra_hub::calls::exec_call(&r.hub, serde_json::from_value(trash).unwrap())
        .await
        .unwrap();
    r.hub.delete_thread(t.id).await.unwrap();
    assert_eq!(look(&r).await.count, 0);
}

#[tokio::test]
async fn an_agents_short_runs_are_told_the_shared_telemetry_setting() {
    let r = rig(vec![session("codex", "one", "/home/me", None, 0)]).await;
    r.hub
        .change_setting(corra_proto::app::SettingChange::AgentTelemetry(true))
        .await
        .unwrap();
    look(&r).await;
    bring(&r).await;
    let mut told = 0;
    for asked in &r.on_it.lock().unwrap().asked {
        if let RunnerRequest::BringSession { launch, .. } = asked {
            assert!(launch.telemetry);
            told += 1;
        } else if let RunnerRequest::AgentSessions { agents } = asked {
            assert!(agents.iter().all(|a| a.launch.telemetry));
            told += 1;
        }
    }
    assert!(told >= 3);
}

#[tokio::test]
async fn a_thread_moves_with_the_others_from_its_repo_and_runs_where_its_new_project_does() {
    let r = rig(vec![
        session("claude", "one", "/home/me/lib", Some("acme/lib"), 0),
        session("claude", "two", "/home/me/lib", Some("Acme/lib"), 30),
        session("claude", "other", "/home/me/notes", None, 0),
    ])
    .await;
    look(&r).await;
    bring(&r).await;
    let one = thread_of(&r, "one").await.unwrap();
    let other = thread_of(&r, "other").await.unwrap();
    assert_eq!(
        r.hub.threads_alike(one.id).await.unwrap().unwrap().others,
        1
    );
    assert_eq!(r.hub.threads_alike(other.id).await.unwrap(), None);

    let mut child = one.clone();
    child.id = new_id();
    child.session_id = None;
    child.nested = true;
    child.started_by = Some(one.id);
    r.hub.db().insert_thread(&child).await.unwrap();
    let lib = project(&r.hub, "lib", "acme/lib").await;
    assert!(r.hub.move_thread(child.id, lib.id, false).await.is_err());

    let done = r.hub.move_thread(one.id, lib.id, true).await.unwrap();
    assert_eq!((done.moved, done.stayed), (2, 0));
    for id in [one.id, child.id, thread_of(&r, "two").await.unwrap().id] {
        let t = r.hub.db().thread(id).await.unwrap().unwrap();
        assert_eq!(
            (t.project, t.machine, t.cwd.as_str()),
            (lib.id, None, "~/projects/lib")
        );
    }
    let stays = r.hub.db().thread(other.id).await.unwrap().unwrap();
    assert_eq!(stays.project, r.own.id);
    let session = r.hub.session_files(one.id, None).await.unwrap();
    assert_eq!(session[0].path, "one.jsonl");
}

#[tokio::test]
async fn a_moving_thread_leaves_once_its_open_agent_has_saved_for_the_last_time() {
    let r = rig(vec![session("claude", "one", "/home/me", None, 0)]).await;
    look(&r).await;
    bring(&r).await;
    let t = thread_of(&r, "one").await.unwrap();
    let to = project(&r.hub, "lib", "acme/lib").await;
    r.online.abort();
    let (tx, mut rx) = mpsc::unbounded_channel();
    r.hub
        .attach_runner(r.laptop.id, tx.clone(), [t.id].into())
        .await;
    let now = async || r.hub.db().thread(t.id).await.unwrap().unwrap();
    let closing = async {
        let id = loop {
            if let Some(HubMsg::Request {
                id,
                body: RunnerRequest::Stop { .. },
            }) = rx.recv().await
            {
                break id;
            }
        };
        assert_eq!(now().await.machine, Some(r.laptop.id));
        r.hub.resolve_pending(r.laptop.id, id, Ok(json!({})));
    };
    let (moved, ()) = tokio::join!(r.hub.move_thread(t.id, to.id, false), closing);
    assert_eq!(moved.unwrap().moved, 1);
    assert_eq!(now().await.project, to.id);

    let before = now().await.last_seq;
    let late = RunnerMsg::Saved {
        thread: t.id,
        ok: false,
        error: Some("hub answered 401 Unauthorized for the list of its files".into()),
    };
    r.hub.from_runner(r.laptop.id, &tx, late).await.unwrap();
    assert_eq!(now().await.last_seq, before);
}

#[tokio::test]
async fn a_thread_that_works_or_isnt_saved_yet_stays_where_it_is() {
    let r = rig(vec![session("claude", "one", "/home/me", None, 0)]).await;
    look(&r).await;
    bring(&r).await;
    let t = thread_of(&r, "one").await.unwrap();
    let to = project(&r.hub, "lib", "acme/lib").await;
    let status = async |s: ThreadStatus| {
        let change = move |t: &mut Thread| {
            t.status = s;
            true
        };
        r.hub.db().modify_thread(t.id, change).await.unwrap();
    };
    status(ThreadStatus::Running).await;
    assert!(r.hub.move_thread(t.id, to.id, false).await.is_err());
    status(ThreadStatus::Idle).await;
    let turn = "u2".to_string();
    let started = Event::TurnStarted {
        turn: turn.clone(),
        input: vec![],
        settings: AgentSettings::default(),
        cause: None,
    };
    let ended = Event::TurnCompleted {
        turn,
        outcome: TurnOutcome::Completed,
        usage: None,
        error: None,
        anchor: None,
        resets_at: None,
        summary: None,
        session_lost: false,
    };
    for e in [started, ended] {
        r.hub.append(t.id, None, now_ms() + 1_000, e).await.unwrap();
    }
    let why = r.hub.move_thread(t.id, to.id, false).await.unwrap_err();
    assert!(why.to_string().contains("saved"), "{why}");
    let still = r.hub.db().thread(t.id).await.unwrap().unwrap();
    assert_eq!(
        (still.project, still.machine),
        (r.own.id, Some(r.laptop.id))
    );
}
