use std::net::SocketAddr;
use std::time::Duration;

use corra_hub::blobs::sha256_hex;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, hash_token, new_token};
use corra_proto::app::AppCall;
use corra_proto::runner::{HubMsg, LocalSession, RunnerMsg, RunnerRequest, RunningThread};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Rig {
    _dir: tempfile::TempDir,
    url: String,
    hub: HubRef,
    token: String,
    machine: MachineId,
    thread: ThreadId,
    project: ProjectId,
    build: String,
}

async fn serve(data: &std::path::Path) -> (HubRef, String) {
    let built = corra_hub::build(corra_hub::Options {
        data: data.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let app = corra_hub::finish(built.router);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (hub, url)
}

async fn rig(env: &mut crate::EnvGuard) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let runner = dir.path().join("corra-runner");
    std::fs::write(&runner, b"the hub's runner").unwrap();
    env.set("CORRA_RUNNER_BIN", &runner);
    let (hub, url) = serve(dir.path()).await;
    let token = new_token("cm");
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    let p = hub
        .create_project(NewProject {
            name: "p".into(),
            machine: Some(machine),
            provider: Some(EXISTING_PROVIDER.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let thread = new_id();
    hub.db()
        .insert_thread(&Thread {
            id: thread,
            project: p.id,
            title: "t".into(),
            agent: AgentKind::Claude,
            machine: Some(machine),
            session_id: Some("s1".into()),
            cwd: "~/projects/p".into(),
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
            rules: None,
        })
        .await
        .unwrap();
    Rig {
        _dir: dir,
        url,
        hub,
        token,
        machine,
        thread,
        project: p.id,
        build: sha256_hex(b"the hub's runner"),
    }
}

async fn peer_running(rig: &Rig) -> ThreadId {
    let mut t = rig.hub.db().thread(rig.thread).await.unwrap().unwrap();
    t.id = new_id();
    t.title = "the long one".into();
    t.session_id = None;
    t.status = ThreadStatus::Running;
    t.updated_at = now_ms();
    rig.hub.db().insert_thread(&t).await.unwrap();
    t.id
}

async fn send(ws: &mut Ws, m: &RunnerMsg) {
    ws.send(Message::Text(serde_json::to_string(m).unwrap().into()))
        .await
        .unwrap();
}

async fn next(ws: &mut Ws) -> HubMsg {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(8), ws.next())
            .await
            .expect("the hub went quiet")
            .expect("the hub hung up")
            .unwrap();
        if let Message::Text(t) = m {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

async fn connect(rig: &Rig, api: Option<u32>, fresh: bool, running: &[ThreadId]) -> Ws {
    let running = running.iter().map(|t| RunningThread {
        thread: *t,
        last_seq: 0,
        status: ThreadStatus::Running,
        agents: None,
        commands: None,
    });
    connect_as(rig, api, "another build", fresh, running.collect(), vec![]).await
}

async fn connect_as(
    rig: &Rig,
    api: Option<u32>,
    build: &str,
    fresh: bool,
    threads: Vec<RunningThread>,
    terms: Vec<String>,
) -> Ws {
    let mut req = format!("{}/runner", rig.url.replace("http://", "ws://"))
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "authorization",
        format!("Bearer {}", rig.token).parse().unwrap(),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    send(
        &mut ws,
        &RunnerMsg::Hello {
            protocol: PROTOCOL_VERSION,
            info: MachineInfo {
                runner_build: Some(build.into()),
                runner_api: api,
                ..Default::default()
            },
            threads,
            waiting: vec![],
            unsaved: vec![],
            fresh,
            copy: false,
            terms,
        },
    )
    .await;
    loop {
        if let HubMsg::Welcome { runner, .. } = next(&mut ws).await {
            assert_eq!(runner.as_deref(), Some(rig.build.as_str()));
            return ws;
        }
    }
}

fn send_message(rig: &Rig) -> tokio::task::JoinHandle<anyhow::Result<serde_json::Value>> {
    let hub = rig.hub.clone();
    let thread = rig.thread;
    tokio::spawn(async move {
        corra_hub::calls::exec_call(
            &hub,
            AppCall::Send {
                thread,
                input: vec![InputPart::Text {
                    text: "carry on".into(),
                }],
                settings: None,
                queue: false,
                client_id: None,
            },
        )
        .await
    })
}

async fn answer(ws: &mut Ws, id: u64, ok: serde_json::Value) {
    send(
        ws,
        &RunnerMsg::Reply {
            id,
            ok: Some(ok),
            err: None,
        },
    )
    .await;
}

async fn refuse(ws: &mut Ws, id: u64) {
    send(
        ws,
        &RunnerMsg::Reply {
            id,
            ok: None,
            err: Some("A thread is active on this machine".into()),
        },
    )
    .await;
}

async fn prompted(ws: &mut Ws, rig: &Rig) -> Vec<LocalSession> {
    let mut asked = vec![];
    loop {
        let m = next(ws).await;
        if let HubMsg::SaveSessions { sessions } = &m {
            asked = sessions.clone();
            continue;
        }
        if let HubMsg::Request {
            id,
            body: RunnerRequest::Prepare { .. },
        } = &m
        {
            answer(ws, *id, json!({ "ok": true, "log": "" })).await;
            continue;
        }
        if let HubMsg::Request {
            id,
            body: RunnerRequest::AgentSessions { .. },
        } = &m
        {
            answer(ws, *id, json!({ "sessions": [] })).await;
            continue;
        }
        let HubMsg::Prompt { spec, .. } = m else {
            panic!("the runner got {m:?}");
        };
        assert_eq!(spec.thread, rig.thread);
        return asked;
    }
}

async fn until<F: std::future::Future<Output = bool>>(what: &str, mut check: impl FnMut() -> F) {
    let seen = tokio::time::timeout(Duration::from_secs(8), async {
        while !check().await {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(seen.is_ok(), "waited too long for {what}");
}

fn asks_to_update(m: &HubMsg) -> bool {
    matches!(
        m,
        HubMsg::Request {
            body: RunnerRequest::UpdateRunner,
            ..
        }
    )
}

async fn failed(rig: &Rig) -> bool {
    let t = rig.hub.db().thread(rig.thread).await.unwrap().unwrap();
    t.status == ThreadStatus::Error
        && rig
            .hub
            .db()
            .events_after(rig.thread, 0, 100)
            .await
            .unwrap()
            .iter()
            .any(|e| {
                matches!(&e.event, Event::Notice { text, .. } if text.contains("the update's signature didn't verify"))
            })
}

async fn kept(rig: &Rig) -> bool {
    let m = rig.hub.db().machine(rig.machine).await.unwrap().unwrap();
    rig.hub.holds_files(&m).await
}

#[tokio::test]
async fn a_runner_on_an_older_api_gets_no_work_and_its_machine_is_kept_until_it_saves() {
    let mut env = crate::EnvGuard::lock().await;
    let rig = rig(&mut env).await;
    let peer = peer_running(&rig).await;
    let mut old = connect(&rig, None, false, &[peer]).await;
    let first = next(&mut old).await;
    assert!(asks_to_update(&first), "{first:?}");
    assert!(kept(&rig).await);

    let sending = send_message(&rig);
    let then = next(&mut old).await;
    let HubMsg::Request {
        id,
        body: RunnerRequest::UpdateRunner,
    } = then
    else {
        panic!("the runner on the older api got {then:?}");
    };
    refuse(&mut old, id).await;
    until("the reason to show", || async {
        rig.hub.project_stage(rig.project).is_some()
    })
    .await;
    rig.hub
        .db()
        .modify_thread(peer, |t| {
            t.status = ThreadStatus::Idle;
            true
        })
        .await
        .unwrap();
    drop(old);

    let mut new = connect(&rig, Some(RUNNER_API), true, &[]).await;
    let asked = prompted(&mut new, &rig).await;
    assert_eq!(
        asked,
        vec![LocalSession {
            thread: rig.thread,
            agent: AgentKind::Claude,
            cwd: "~/projects/p".into(),
            session_id: "s1".into(),
        }]
    );
    sending.await.unwrap().unwrap();
    assert_eq!(rig.hub.project_stage(rig.project), None);

    for (ok, held) in [(false, true), (true, false)] {
        send(
            &mut new,
            &RunnerMsg::Saved {
                thread: rig.thread,
                ok,
                error: None,
            },
        )
        .await;
        until("the save to count", || async { kept(&rig).await == held }).await;
    }

    let before = notices(&rig).await;
    for error in [Some("OpenCode took too long"), None, Some("disk full")] {
        send(
            &mut new,
            &RunnerMsg::Saved {
                thread: rig.thread,
                ok: error.is_none(),
                error: error.map(String::from),
            },
        )
        .await;
        until("the save to count", || async {
            kept(&rig).await == error.is_some()
        })
        .await;
    }
    assert_eq!(notices(&rig).await, before);
}

async fn another_session(rig: &Rig, session: &str) -> ThreadId {
    let mut t = rig.hub.db().thread(rig.thread).await.unwrap().unwrap();
    t.id = new_id();
    t.session_id = Some(session.into());
    rig.hub.db().insert_thread(&t).await.unwrap();
    t.id
}

async fn ran(rig: &Rig, thread: ThreadId, ts: i64) {
    for event in [
        Event::TurnStarted {
            turn: "t1".into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        },
        Event::TurnCompleted {
            turn: "t1".into(),
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        },
    ] {
        rig.hub.append(thread, None, ts, event).await.unwrap();
    }
}

#[tokio::test]
async fn a_starting_runner_saves_only_sessions_that_ran_since_their_last_save() {
    let mut env = crate::EnvGuard::lock().await;
    let rig = rig(&mut env).await;
    let saved = another_session(&rig, "saved").await;
    let ran_since = another_session(&rig, "ran-since").await;
    let brought_in = another_session(&rig, "brought-in").await;
    let long_ago = now_ms() - 60_000;
    ran(&rig, rig.thread, long_ago).await;
    ran(&rig, saved, long_ago).await;
    for thread in [saved, ran_since, brought_in] {
        super::session_files::save_file(&rig.hub, thread, "s.jsonl", b"{}").await;
    }
    ran(&rig, ran_since, now_ms() + 60_000).await;

    let mut ws = connect(&rig, Some(RUNNER_API), true, &[]).await;
    let sending = send_message(&rig);
    let mut asked: Vec<ThreadId> = prompted(&mut ws, &rig)
        .await
        .into_iter()
        .map(|s| s.thread)
        .collect();
    sending.await.unwrap().unwrap();
    asked.sort();
    let mut expected = vec![rig.thread, ran_since, brought_in];
    expected.sort();
    assert_eq!(asked, expected);
}

async fn notices(rig: &Rig) -> usize {
    let events = rig.hub.db().events_after(rig.thread, 0, 100).await.unwrap();
    let notices = events.iter();
    notices
        .filter(|e| matches!(e.event, Event::Notice { .. }))
        .count()
}

#[tokio::test]
async fn a_runner_on_another_build_with_the_same_api_gets_work_at_once() {
    let mut env = crate::EnvGuard::lock().await;
    let rig = rig(&mut env).await;
    let peer = peer_running(&rig).await;
    let mut runner = connect(&rig, Some(RUNNER_API), false, &[peer]).await;
    let sending = send_message(&rig);
    prompted(&mut runner, &rig).await;
    sending.await.unwrap().unwrap();
    assert!(!kept(&rig).await);
}

#[tokio::test]
async fn a_runner_that_cant_update_fails_the_message_with_its_reason() {
    let mut env = crate::EnvGuard::lock().await;
    let rig = rig(&mut env).await;
    let mut old = connect(&rig, None, false, &[]).await;
    send_message(&rig).await.unwrap().unwrap();
    loop {
        let m = tokio::select! {
            m = next(&mut old) => m,
            () = until("the message to fail", || failed(&rig)) => break,
        };
        let HubMsg::Request {
            id,
            body: RunnerRequest::UpdateRunner,
        } = m
        else {
            panic!("the runner on the older api got {m:?}");
        };
        answer(
            &mut old,
            id,
            json!({ "status": "up_to_date", "failed": "the update's signature didn't verify" }),
        )
        .await;
    }
    assert_eq!(rig.hub.project_stage(rig.project), None);
}

async fn status(rig: &Rig) -> ThreadStatus {
    rig.hub
        .db()
        .thread(rig.thread)
        .await
        .unwrap()
        .unwrap()
        .status
}

async fn replaced(rig: &Rig, old: Ws) -> Ws {
    drop(old);
    until("the old runner to be gone", || async {
        !rig.hub.runner_connected(rig.machine)
    })
    .await;
    connect(rig, Some(RUNNER_API), true, &[]).await
}

async fn told_it_waits(ws: &mut Ws, rig: &Rig) {
    loop {
        let m = tokio::select! {
            m = next(ws) => m,
            () = until("the reason to show", || async {
                rig.hub.project_stage(rig.project).is_some()
            }) => return,
        };
        if let HubMsg::Request {
            id,
            body: RunnerRequest::UpdateRunner,
        } = m
        {
            refuse(ws, id).await;
        }
    }
}

#[tokio::test]
async fn stopping_a_thread_that_waits_for_an_update_frees_it_for_the_next_message() {
    let mut env = crate::EnvGuard::lock().await;
    let rig = rig(&mut env).await;
    let peer = peer_running(&rig).await;
    let mut old = connect(&rig, Some(WORK_API - 1), false, &[peer]).await;
    send_message(&rig).await.unwrap().unwrap();
    told_it_waits(&mut old, &rig).await;

    let unsent = rig.hub.interrupt(rig.thread).await.unwrap();
    assert_eq!(unsent.len(), 1);
    until("the thread to be free", || async {
        status(&rig).await == ThreadStatus::Idle && !rig.hub.delivering(rig.thread).await
    })
    .await;

    rig.hub.mark_prepared(rig.machine, rig.project);
    send_message(&rig).await.unwrap().unwrap();
    while !asks_to_update(&next(&mut old).await) {}
    assert_eq!(status(&rig).await, ThreadStatus::Starting);
    assert!(rig.hub.queued(rig.thread).await.is_empty());
    let mut new = replaced(&rig, old).await;
    prompted(&mut new, &rig).await;
}

#[tokio::test]
async fn a_thread_of_an_agent_the_runner_doesnt_know_waits_for_its_update() {
    let mut env = crate::EnvGuard::lock().await;
    let mut rig = rig(&mut env).await;
    let mut t = rig.hub.db().thread(rig.thread).await.unwrap().unwrap();
    (t.id, t.agent) = (new_id(), AgentKind::Grok);
    rig.hub.db().insert_thread(&t).await.unwrap();
    rig.thread = t.id;
    let peer = peer_running(&rig).await;
    let mut old = connect(&rig, Some(AgentKind::Grok.since() - 1), false, &[peer]).await;
    rig.hub.mark_prepared(rig.machine, rig.project);
    send_message(&rig).await.unwrap().unwrap();
    told_it_waits(&mut old, &rig).await;
    assert_eq!(status(&rig).await, ThreadStatus::Starting);
    let mut new = replaced(&rig, old).await;
    prompted(&mut new, &rig).await;
}

#[tokio::test]
async fn a_waiting_thread_stays_starting_when_the_old_runner_reports_its_session_idle() {
    let mut env = crate::EnvGuard::lock().await;
    let rig = rig(&mut env).await;
    let peer = peer_running(&rig).await;
    let mut old = connect(&rig, Some(WORK_API - 1), false, &[peer]).await;
    send_message(&rig).await.unwrap().unwrap();
    told_it_waits(&mut old, &rig).await;

    for (thread, status) in [
        (rig.thread, ThreadStatus::Idle),
        (peer, ThreadStatus::Waiting),
    ] {
        send(&mut old, &RunnerMsg::ThreadStatus { thread, status }).await;
    }
    until("both reports to arrive", || async {
        rig.hub.db().thread(peer).await.unwrap().unwrap().status == ThreadStatus::Waiting
    })
    .await;
    assert_eq!(status(&rig).await, ThreadStatus::Starting);
}

async fn shown(rig: &Rig) -> Machine {
    let corra_proto::app::HubToApp::Snapshot { machines, .. } = rig.hub.snapshot().await.unwrap()
    else {
        panic!("not a snapshot");
    };
    machines.into_iter().find(|m| m.id == rig.machine).unwrap()
}

async fn press(rig: &Rig, call: AppCall) -> anyhow::Result<serde_json::Value> {
    corra_hub::calls::exec_call(&rig.hub, call).await
}

async fn refusing_until<F: std::future::Future<Output = bool>>(
    ws: &mut Ws,
    api: u32,
    what: &str,
    check: impl FnMut() -> F,
) {
    let done = until(what, check);
    tokio::pin!(done);
    loop {
        let m = tokio::select! {
            m = next(ws) => m,
            () = &mut done => return,
        };
        assert!(m.since() <= api, "a runner on api {api} got {m:?}");
        if let HubMsg::Request { id, body } = m
            && matches!(body, RunnerRequest::UpdateRunner)
        {
            refuse(ws, id).await;
        }
    }
}

#[tokio::test]
async fn a_runner_whose_update_failed_is_asked_again_later() {
    let mut env = crate::EnvGuard::lock().await;
    let rig = rig(&mut env).await;
    let mut old = connect(&rig, Some(RUNNER_API - 1), false, &[]).await;
    let ask = async |ws: &mut Ws| loop {
        if let HubMsg::Request { id, body } = next(ws).await
            && matches!(body, RunnerRequest::UpdateRunner)
        {
            return id;
        }
    };
    let failed = json!({ "status": "up_to_date", "failed": "operation timed out" });
    let shows_it = || async {
        matches!(
            shown(&rig).await.updating,
            Some(UpdateStep::Failed { ref error }) if error == "operation timed out"
        )
    };
    let id = ask(&mut old).await;
    answer(&mut old, id, failed.clone()).await;
    until("the failure to show", shows_it).await;

    let minutes = |n: u64| tokio::time::Instant::now() + Duration::from_secs(n * 60);
    rig.hub.retry_updates(minutes(5));
    let heard = crate::heard_once_quiet(&mut old).await;
    assert!(
        !heard.iter().any(|m| m.contains("update_runner")),
        "{heard:?}"
    );
    rig.hub.retry_updates(minutes(11));
    let id = ask(&mut old).await;
    answer(&mut old, id, json!({ "status": "updating" })).await;
    until("the new try to show", || async {
        shown(&rig).await.updating == Some(UpdateStep::Updating)
    })
    .await;
}

fn waits(on: UpdateWait) -> Option<UpdateStep> {
    Some(UpdateStep::Waiting { on })
}

#[tokio::test]
async fn an_agent_waits_for_its_older_runner_to_update_even_over_a_hub_restart() {
    let mut env = crate::EnvGuard::lock().await;
    let mut rig = rig(&mut env).await;
    let peer = peer_running(&rig).await;
    let older = RUNNER_API - 1;
    let mut old = connect(&rig, Some(older), false, &[peer]).await;
    let pressed = AppCall::UpdateAgent {
        machine: rig.machine,
        agent: AgentKind::Codex,
    };
    let asked = press(&rig, pressed);
    let (pressed, ()) = tokio::join!(
        asked,
        refusing_until(&mut old, older, "the reason to show", || async {
            let m = shown(&rig).await;
            m.updating == waits(UpdateWait::Threads) && m.agents_wanted == [AgentKind::Codex]
        })
    );
    pressed.unwrap();
    drop(old);

    rig.hub.begin_shutdown();
    (rig.hub, rig.url) = serve(rig._dir.path()).await;
    let build = rig.build.clone();
    let mut new = connect_as(&rig, Some(RUNNER_API), &build, false, vec![], vec![]).await;
    let id = loop {
        if let HubMsg::Request {
            id,
            body: RunnerRequest::UpdateAgent { agent },
        } = next(&mut new).await
        {
            assert_eq!(agent, AgentKind::Codex);
            break id;
        }
    };
    answer(&mut new, id, json!({})).await;
    until("the update to be done with", || async {
        let m = shown(&rig).await;
        m.updating.is_none() && m.agents_wanted.is_empty()
    })
    .await;
}

#[tokio::test]
async fn background_work_is_stopped_for_an_update_only_when_asked() {
    let mut env = crate::EnvGuard::lock().await;
    let rig = rig(&mut env).await;
    let works = RunningThread {
        thread: rig.thread,
        last_seq: 0,
        status: ThreadStatus::Idle,
        agents: Some(0),
        commands: Some(1),
    };
    let api = Some(RUNNER_API - 1);
    let mut old = connect_as(&rig, api, "another build", false, vec![works], vec![]).await;
    until("the reason to show", || async {
        shown(&rig).await.updating == waits(UpdateWait::Threads)
    })
    .await;
    let heard = crate::heard_once_quiet(&mut old).await;
    assert!(
        !heard.iter().any(|m| m.contains("update_runner")),
        "{heard:?}"
    );

    let machine = rig.machine;
    let pressed = press(&rig, AppCall::UpdateRunner { machine });
    let (pressed, ()) = tokio::join!(pressed, async {
        loop {
            if let HubMsg::Request { id, body } = next(&mut old).await
                && matches!(body, RunnerRequest::UpdateRunner)
            {
                break answer(&mut old, id, json!({ "status": "updating" })).await;
            }
        }
    });
    pressed.unwrap();
    assert_eq!(shown(&rig).await.updating, Some(UpdateStep::Updating));
}

#[tokio::test]
async fn background_work_of_an_agent_that_crashed_holds_no_update_back() {
    let mut env = crate::EnvGuard::lock().await;
    let rig = rig(&mut env).await;
    let thread = rig.thread;
    let works = RunningThread {
        thread,
        last_seq: 0,
        status: ThreadStatus::Idle,
        agents: Some(1),
        commands: Some(1),
    };
    let api = Some(RUNNER_API - 1);
    let mut old = connect_as(&rig, api, "another build", false, vec![works], vec![]).await;
    until("the update to wait for the background work", || async {
        shown(&rig).await.updating == waits(UpdateWait::Threads)
    })
    .await;

    let error = Some("killed".to_string());
    send(&mut old, &RunnerMsg::ThreadEnded { thread, error }).await;
    until("the crashed agent's work to stop counting", || async {
        rig.hub.background(thread) == Default::default()
    })
    .await;
}

async fn closes(ws: &mut Ws, term: &str) {
    loop {
        if let HubMsg::TermClose { term: closed } = next(ws).await {
            assert_eq!(closed, term);
            return;
        }
    }
}

#[tokio::test]
async fn a_terminal_lives_as_long_as_its_thread_is_open() {
    let mut env = crate::EnvGuard::lock().await;
    let rig = rig(&mut env).await;
    let settled = another_session(&rig, "settled").await;
    rig.hub
        .db()
        .modify_thread(settled, |t| {
            t.settled_at = Some(1);
            true
        })
        .await
        .unwrap();
    let mut app = rig.hub.subscribe();
    rig.hub.watch(rig.thread, true);
    let deleted = another_session(&rig, "deleted").await;
    rig.hub.remove_thread(deleted).await.unwrap();
    let started_offline = new_id();
    let open = [rig.thread, started_offline, settled, deleted];
    let open = open.map(terminal_of).to_vec();
    let api = Some(RUNNER_API);
    let mut ws = connect_as(&rig, api, &rig.build, false, vec![], open).await;
    closes(&mut ws, &terminal_of(settled)).await;
    closes(&mut ws, &terminal_of(deleted)).await;

    let size = |thread| AppCall::TermOpen {
        thread,
        cols: 80,
        rows: 24,
    };
    let (opened, ()) = tokio::join!(press(&rig, size(rig.thread)), async {
        loop {
            if let HubMsg::Request { id, body } = next(&mut ws).await
                && let RunnerRequest::TermOpen { term, .. } = body
            {
                assert_eq!(term, terminal_of(rig.thread));
                break answer(&mut ws, id, json!({ "term": term })).await;
            }
        }
    });
    assert_eq!(opened.unwrap()["term"], terminal_of(rig.thread));

    let settle = AppCall::UpdateThread {
        thread: rig.thread,
        title: None,
        pinned: None,
        settled: Some(true),
        hidden: None,
        settings: None,
    };
    press(&rig, settle).await.unwrap();
    closes(&mut ws, &terminal_of(rig.thread)).await;
    drop(ws);

    until("the runner to be gone", || async {
        !rig.hub.runner_connected(rig.machine)
    })
    .await;
    let _ws = connect_as(&rig, api, &rig.build, false, vec![], vec![]).await;
    until("the app to hear the terminal ended", || {
        let ended = std::iter::from_fn(|| app.try_recv().ok()).any(|m| {
            matches!(&*m, corra_hub::hub::Outbound::Thread(t, corra_proto::app::HubToApp::TermExit { .. }) if *t == rig.thread)
        });
        async move { ended }
    })
    .await;
}
