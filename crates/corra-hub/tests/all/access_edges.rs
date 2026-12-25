use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::routing::post;
use corra_hub::calls::exec_call;
use corra_hub::hub::HubRef;
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::access::*;

pub(super) async fn answers(hub: &HubRef, thread: ThreadId, request: &str) -> Vec<Value> {
    hub.db()
        .events_after(thread, 0, 1000)
        .await
        .unwrap()
        .into_iter()
        .map(|e| serde_json::to_value(e.event).unwrap())
        .filter(|v| v["kind"] == "request_resolved" && v["id"] == request)
        .map(|v| v["response"].clone())
        .collect()
}

pub(super) async fn user_says(hub: &HubRef, thread: ThreadId, text: &str) {
    let call = json!({
        "op": "send", "thread": thread, "input": [{ "type": "text", "text": text }]
    });
    exec_call(hub, serde_json::from_value(call).unwrap())
        .await
        .unwrap();
}

async fn stop(hub: &HubRef, thread: ThreadId) -> Value {
    let call = json!({ "op": "interrupt", "thread": thread });
    exec_call(hub, serde_json::from_value(call).unwrap())
        .await
        .unwrap()
}

pub(super) fn yes() -> RequestResponse {
    RequestResponse::Allow { always: false }
}

pub(super) fn no() -> RequestResponse {
    RequestResponse::Deny { message: None }
}

pub(super) async fn quiet(r: &mut Rig) -> Vec<String> {
    crate::all_quiet().await;
    let mut prompts = vec![];
    while let Ok(msg) = r.runner.try_recv() {
        if let HubMsg::Prompt { input, .. } = msg {
            prompts.push(text_of(&input));
        } else if let HubMsg::Request { id, .. } = msg {
            r.hub.resolve_pending(
                r.cloud,
                id,
                Ok(json!({ "ok": true, "log": "", "title": "" })),
            );
            crate::all_quiet().await;
        }
    }
    prompts
}

#[tokio::test]
async fn a_machine_cannot_draw_on_the_card_or_on_what_else_the_hub_keeps() {
    let r = rig().await;
    let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"], "hours": 24 })).await;
    let harmless = json!({
        "project": "demo", "why": "x", "hours": 1, "always": false,
        "things": [{ "kind": "repo", "repo": "demo/docs", "push": false }]
    });
    let mut news = r.hub.subscribe();
    let (tx, _acks) = mpsc::unbounded_channel();
    let status = json!({
        "kind": "status",
        "background": 7,
        "access": [{ "request": request, "ask": harmless }],
        "reminders": [{ "id": "r", "at": 1, "message": "call me", "created_at": 1 }],
        "continue_at": 5,
        "continue_off": true
    });
    let msg = RunnerMsg::Status {
        thread: r.asker.id,
        status,
    };
    r.hub.from_runner(r.cloud, &tx, msg).await.unwrap();
    let kept = r.hub.live_status(r.asker.id).await.unwrap();
    assert_eq!(kept["background"], 7);
    assert_eq!(
        kept["access"][0]["ask"]["things"][0]["label"],
        "Cloud token"
    );
    assert_eq!(kept["reminders"], json!([]));
    assert_eq!(kept["continue_at"], 0);
    assert_eq!(kept["continue_off"], false);
    while let Ok(out) = news.try_recv() {
        if let corra_hub::hub::Outbound::Thread(_, m) = &*out {
            let sent = serde_json::to_string(m).unwrap();
            assert!(
                !sent.contains("demo/docs") && !sent.contains("call me"),
                "{sent}"
            );
        }
    }

    let real = shown(&r.hub, r.asker.id, &request).await;
    let mut shorter = real.clone();
    shorter["hours"] = json!(1);
    for wrong in [harmless, shorter, Value::Null] {
        let allow = json!({ "type": "allow", "always": false });
        let refused = respond_to(&r.hub, r.asker.id, &request, allow, wrong.clone()).await;
        assert!(
            refused.is_err(),
            "allowed what the card didn't show: {wrong}"
        );
    }
    assert!(r.hub.live_access(r.asker.id).await.unwrap().is_empty());
    assert!(answers(&r.hub, r.asker.id, &request).await.is_empty());
    let allow = json!({ "type": "allow", "always": false });
    respond_to(&r.hub, r.asker.id, &request, allow, real)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_repo_is_not_offered_for_good_where_the_default_branch_never_asks() {
    let r = rig_with(true).await;
    let request = ask(&r, json!({ "repos": ["acme/api"] })).await;
    assert_eq!(shown(&r.hub, r.asker.id, &request).await["always"], false);
    let forever = RequestResponse::Allow { always: true };
    assert!(
        respond(&r.hub, r.asker.id, &request, forever)
            .await
            .is_err()
    );
    let p = r.hub.db().project(r.project.id).await.unwrap().unwrap();
    assert_eq!(p.repos.len(), 1);
}

pub(super) async fn raw(r: &mut Rig) -> HubMsg {
    tokio::time::timeout(std::time::Duration::from_secs(5), r.runner.recv())
        .await
        .expect("the runner heard nothing more")
        .unwrap()
}

#[tokio::test]
async fn access_that_ends_while_files_are_placed_leaves_no_file() {
    let mut r = rig().await;
    let first = lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    told(&mut r).await;
    let second = lend(&r, json!({ "env": ["CLOUD_ACCOUNT"] })).await;
    told(&mut r).await;
    user_says(&r.hub, r.asker.id, "carry on").await;
    let mut files: Vec<(String, bool)> = vec![];
    let mut ended = false;
    loop {
        let msg = raw(&mut r).await;
        if let Some(file) = deleted(&msg) {
            files.retain(|(f, _)| f != file);
        }
        if let HubMsg::Request { id, body } = msg {
            if let RunnerRequest::GiveAccess { file, .. } = body {
                files.retain(|(f, _)| *f != file);
                files.push((file, true));
                if !ended {
                    ended = true;
                    end_now(&r, &first).await.unwrap();
                    end_now(&r, &second).await.unwrap();
                }
            }
            let answer = json!({ "ok": true, "log": "", "title": "" });
            r.hub.resolve_pending(r.cloud, id, Ok(answer));
        } else if let HubMsg::Prompt { input, .. } = msg
            && text_of(&input) == "carry on"
        {
            break;
        }
    }
    assert!(ended);
    assert_eq!(files, [], "left on the machine");
}

pub(super) type Pushed = Arc<Mutex<usize>>;

pub(super) async fn fake_git(hub: &HubRef) -> Pushed {
    let pushed = Pushed::default();
    let count = pushed.clone();
    let app = Router::new().route(
        "/{owner}/{repo}/git-receive-pack",
        post(move |_: Bytes| async move {
            *count.lock().unwrap() += 1;
            "0000"
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    *hub.github_auth.web.lock().unwrap() = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    pushed
}

pub(super) fn recorded(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/pushes/{name}.bin",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

pub(super) struct SlowPush(tokio::net::TcpStream);

pub(super) async fn slow_push(r: &Rig, body: &[u8]) -> SlowPush {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let at = r.url.strip_prefix("http://").unwrap();
    let mut tcp = tokio::net::TcpStream::connect(at).await.unwrap();
    let head = format!(
        "POST /git/acme/api.git/git-receive-pack HTTP/1.1\r\nhost: {at}\r\nauthorization: Bearer {}\r\nx-corra-thread: {}\r\ncontent-length: {}\r\nexpect: 100-continue\r\nconnection: close\r\n\r\n",
        r.hub.git_token(r.cloud).await.unwrap(),
        r.asker.id,
        body.len()
    );
    tcp.write_all(head.as_bytes()).await.unwrap();
    let mut hub_reads = [0; 25];
    tcp.read_exact(&mut hub_reads).await.unwrap();
    assert_eq!(&hub_reads[..12], b"HTTP/1.1 100");
    SlowPush(tcp)
}

impl SlowPush {
    pub(super) async fn finish(mut self, body: &[u8]) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        self.0.write_all(body).await.unwrap();
        let mut said = vec![];
        self.0.read_to_end(&mut said).await.unwrap();
        String::from_utf8_lossy(&said).to_string()
    }
}

#[tokio::test]
async fn a_push_that_began_before_the_end_goes_nowhere_after_it() {
    let r = rig().await;
    let pushed = fake_git(&r.hub).await;
    crate::seed_default_branch(r.dir.path(), "acme/api", "main");
    let request = lend(&r, json!({ "repos": ["acme/api"] })).await;
    let (branch, main) = (recorded("branch"), recorded("main"));

    slow_push(&r, &branch).await.finish(&branch).await;
    assert_eq!(*pushed.lock().unwrap(), 1);
    let asking = slow_push(&r, &main).await;
    let answer = tokio::spawn({
        let main = main.clone();
        async move { asking.finish(&main).await }
    });
    let asked = card(&r.hub, r.asker.id, "git.push").await;
    respond(&r.hub, r.asker.id, &asked, yes()).await.unwrap();
    answer.await.unwrap();
    assert_eq!(*pushed.lock().unwrap(), 2);

    let late = [
        (slow_push(&r, &branch).await, &branch),
        (slow_push(&r, &main).await, &main),
    ];
    end_now(&r, &request).await.unwrap();
    for (push, body) in late {
        let said = push.finish(body).await;
        assert!(said.contains("access to acme/api has ended"), "{said}");
    }
    assert_eq!(*pushed.lock().unwrap(), 2);
}

#[tokio::test]
async fn a_lent_repos_default_branch_asks_beside_a_project_that_never_does() {
    let r = rig().await;
    let pushed = fake_git(&r.hub).await;
    let beside = corra_hub::hub::NewProject {
        name: "api".into(),
        repos: vec!["acme/api".into()],
        machine: Some(r.cloud),
        allow_main: true,
        ..Default::default()
    };
    r.hub.create_project(beside).await.unwrap();
    crate::seed_default_branch(r.dir.path(), "acme/api", "main");
    lend(&r, json!({ "repos": ["acme/api"] })).await;
    let main = recorded("main");
    let push = slow_push(&r, &main).await;
    let answer = tokio::spawn(async move { push.finish(&main).await });
    let asked = card(&r.hub, r.asker.id, "git.push").await;
    assert_eq!(*pushed.lock().unwrap(), 0);
    respond(&r.hub, r.asker.id, &asked, no()).await.unwrap();
    assert!(answer.await.unwrap().contains("ng refs/heads/main"));
    assert_eq!(*pushed.lock().unwrap(), 0);
}

#[tokio::test]
async fn a_settled_or_trashed_thread_asks_nothing_and_no_answer_reopens_it() {
    for how in ["settled_at", "hidden_at"] {
        let mut r = rig().await;
        let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
        crate::db_file(r.dir.path())
            .execute(
                &format!("UPDATE threads SET {how} = 1 WHERE id = ?1"),
                [r.asker.id.to_string()],
            )
            .unwrap();
        let again = call(
            &r.hub,
            &r.asker,
            "access.request",
            json!({ "env": ["CLOUD_ACCOUNT"], "why": "x" }),
        )
        .await;
        assert!(again.is_err(), "{how}: {again:?}");
        for answer in [no(), yes()] {
            let refused = respond(&r.hub, r.asker.id, &request, answer).await;
            assert!(refused.is_err(), "{how} took an answer");
        }
        assert_eq!(quiet(&mut r).await, [""; 0]);
        r.hub.end_due_access(now_ms()).await.unwrap();
        assert!(!request_waits(&r.hub, r.asker.id, &request).await, "{how}");
        assert_eq!(quiet(&mut r).await, [""; 0]);
        let t = r.hub.db().thread(r.asker.id).await.unwrap().unwrap();
        assert!(t.settled_at.is_some() || t.hidden_at.is_some());
    }
}

async fn copy_when(r: &Rig, seen: impl Fn(&Value) -> bool) -> tempfile::TempDir {
    let mut news = r.hub.subscribe();
    let to = tempfile::tempdir().unwrap();
    let copy = to.path().join("corra.db").to_string_lossy().to_string();
    loop {
        let out = news.recv().await.unwrap();
        let m = match &*out {
            corra_hub::hub::Outbound::All(m) | corra_hub::hub::Outbound::Thread(_, m) => {
                serde_json::to_value(m).unwrap()
            }
            corra_hub::hub::Outbound::Notice(_)
            | corra_hub::hub::Outbound::PhonePanels(_)
            | corra_hub::hub::Outbound::Session(..)
            | corra_hub::hub::Outbound::SignedOut(_) => continue,
        };
        if seen(&m) {
            crate::db_file(r.dir.path())
                .execute("VACUUM INTO ?1", [copy])
                .unwrap();
            std::fs::copy(
                r.dir.path().join("master.key"),
                to.path().join("master.key"),
            )
            .unwrap();
            return to;
        }
    }
}

async fn after_a_crash(
    r: &Rig,
    answer: RequestResponse,
    request: &str,
    seen: impl Fn(&Value) -> bool,
) -> (HubRef, tempfile::TempDir, mpsc::UnboundedReceiver<HubMsg>) {
    let (copy, answered) = tokio::join!(
        copy_when(r, seen),
        respond(&r.hub, r.asker.id, request, answer)
    );
    answered.unwrap();
    let (hub, _) = serve(copy.path()).await;
    let runner = attach(&hub, r.cloud).await;
    hub.end_due_access(now_ms()).await.unwrap();
    hub.redeliver_left().await;
    (hub, copy, runner)
}

async fn hears(
    hub: &HubRef,
    machine: MachineId,
    runner: &mut mpsc::UnboundedReceiver<HubMsg>,
    words: &str,
) {
    loop {
        if let HubMsg::Prompt { input, .. } = next(hub, machine, runner).await
            && text_of(&input).contains(words)
        {
            return;
        }
    }
}

#[tokio::test]
async fn a_crash_right_after_the_answer_loses_neither_it_nor_the_word_to_the_agent() {
    let resolved = |m: &Value| m["events"][0]["kind"] == "request_resolved";
    for (answer, words) in [(yes(), "The user allowed"), (no(), "said no")] {
        let r = rig().await;
        turn_ends(&r.hub, r.asker.id, "t1").await;
        let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
        let (hub, _dir, mut runner) = after_a_crash(&r, answer, &request, resolved).await;
        hears(&hub, r.cloud, &mut runner, words).await;
    }
}

#[tokio::test]
async fn a_crash_during_always_leaves_the_project_and_the_card_agreeing() {
    let r = rig().await;
    let request = ask(&r, json!({ "repos": ["acme/api"], "env": ["CLOUD_TOKEN"] })).await;
    let forever = RequestResponse::Allow { always: true };
    let changed = |m: &Value| m["t"] == "project" && m["project"]["repos"][1].is_object();
    let (hub, _dir, _runner) = after_a_crash(&r, forever, &request, changed).await;
    let p = hub.db().project(r.project.id).await.unwrap().unwrap();
    assert_eq!((p.repos.len(), p.env.len()), (2, 1));
    assert_eq!(
        answers(&hub, r.asker.id, &request).await,
        [json!({ "type": "allow", "always": true })]
    );
}

#[tokio::test]
async fn stop_keeps_the_hubs_own_notes_and_the_next_turn_hears_them() {
    let mut r = rig().await;
    turn_ends(&r.hub, r.asker.id, "t1").await;
    let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    r.hub
        .set_thread_status(r.asker.id, ThreadStatus::Starting)
        .await
        .unwrap();
    respond(&r.hub, r.asker.id, &request, yes()).await.unwrap();
    corra_hub::reminders::schedule(
        &r.hub,
        r.asker.id,
        now_ms() + 20_000,
        "look again",
        now_ms(),
    )
    .await
    .unwrap();
    corra_hub::reminders::fire_due(&r.hub, now_ms() + 30_000)
        .await
        .unwrap();
    user_says(&r.hub, r.asker.id, "my own words").await;
    let unsent = stop(&r.hub, r.asker.id).await;
    let texts: Vec<&str> = unsent["unsent"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| q["input"][0]["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["my own words"]);
    r.hub
        .runner_status(r.asker.id, ThreadStatus::Idle)
        .await
        .unwrap();
    r.hub
        .set_thread_status(r.asker.id, ThreadStatus::Idle)
        .await
        .unwrap();
    assert_eq!(quiet(&mut r).await, [""; 0]);

    turn_starts(&r.hub, r.asker.id, "t2").await;
    let (one, two) = (told(&mut r).await, told(&mut r).await);
    let both = format!("{one}{two}");
    assert!(
        both.contains("The user allowed Cloud token") && both.contains("look again"),
        "{both}"
    );
}

#[tokio::test]
async fn a_note_the_agent_gave_back_unread_is_told_in_the_next_turn() {
    let mut r = rig().await;
    let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    respond(&r.hub, r.asker.id, &request, yes()).await.unwrap();
    let (text, id) = loop {
        if let HubMsg::Prompt {
            input, delivery, ..
        } = heard(&mut r).await
        {
            break (input, delivery);
        }
    };
    crate::all_quiet().await;
    let item = format!("{id}:input");
    let read = Event::ItemCompleted {
        turn: "t1".into(),
        item: Item {
            id: item.clone(),
            parent: None,
            body: ItemBody::UserMessage { content: text },
        },
    };
    for event in [read, Event::Unread { item }] {
        r.hub
            .append(r.asker.id, None, now_ms(), event)
            .await
            .unwrap();
    }
    turn_ends(&r.hub, r.asker.id, "t1").await;
    assert_eq!(quiet(&mut r).await, [""; 0]);
    turn_starts(&r.hub, r.asker.id, "t2").await;
    assert!(told(&mut r).await.contains("The user allowed Cloud token"));
}

#[tokio::test]
async fn a_note_given_back_after_its_turn_was_cut_short_is_told_once_in_the_next_turn() {
    for unread in [true, false] {
        let mut r = rig().await;
        turn_starts(&r.hub, r.asker.id, "t1").await;
        let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
        respond(&r.hub, r.asker.id, &request, yes()).await.unwrap();
        let (text, id) = loop {
            if let HubMsg::Prompt {
                input, delivery, ..
            } = heard(&mut r).await
            {
                break (input, delivery);
            }
        };
        let item = format!("{id}:input");
        let read = Event::ItemCompleted {
            turn: "t1".into(),
            item: Item {
                id: item.clone(),
                parent: None,
                body: ItemBody::UserMessage { content: text },
            },
        };
        let cut = Event::TurnCompleted {
            turn: "t1".into(),
            outcome: TurnOutcome::Interrupted,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        };
        let given_back = unread.then_some(Event::Unread { item });
        for event in [Some(read), Some(cut), given_back].into_iter().flatten() {
            r.hub
                .append(r.asker.id, None, now_ms(), event)
                .await
                .unwrap();
        }
        assert_eq!(quiet(&mut r).await, [""; 0]);
        turn_starts(&r.hub, r.asker.id, "t2").await;
        if unread {
            assert!(told(&mut r).await.contains("The user allowed Cloud token"));
        }
        assert_eq!(quiet(&mut r).await, [""; 0]);
    }
}

#[tokio::test]
async fn access_ends_when_its_env_var_becomes_another_one() {
    let r = rig().await;
    let saved = r.hub.env_secrets().await.unwrap();
    let key = &saved.iter().find(|e| e.var == "CLOUD_TOKEN").unwrap().key;
    let request = lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    r.hub
        .save_env(Some(key), "Cloud token", "CLOUD_TOKEN", None)
        .await
        .unwrap();
    assert_eq!(r.hub.live_access(r.asker.id).await.unwrap().len(), 1);
    r.hub
        .save_env(Some(key), "Billing token", "CLOUD_TOKEN", Some("other"))
        .await
        .unwrap();
    assert!(r.hub.live_access(r.asker.id).await.unwrap().is_empty());
    assert_eq!(
        answers(&r.hub, r.asker.id, &request).await[1],
        json!({ "type": "cancelled", "why": "changed" })
    );
}

#[tokio::test]
async fn a_thread_started_on_a_lent_computer_asks_before_it_acts() {
    let r = rig().await;
    let laptop = machine(&r.hub, "laptop", EXISTING_PROVIDER, None).await;
    let home = r.hub.computer_project(laptop.id).await.unwrap();
    let _laptop = attach(&r.hub, laptop.id).await;
    let bypass = AgentSettings {
        permission_mode: Some("bypassPermissions".into()),
        ..Default::default()
    };
    r.hub.update_settings(r.asker.id, bypass).await.unwrap();
    let asker = r.hub.db().thread(r.asker.id).await.unwrap().unwrap();
    lend(&r, json!({ "computers": ["laptop"] })).await;
    let start = async |agent: &str| {
        let what = json!({
            "project": home.name, "agent": agent, "prompt": "look", "wake": "never"
        });
        call(&r.hub, &asker, "threads.start", what).await
    };
    for (agent, mode) in [
        ("claude", "default"),
        ("codex", "read-only"),
        ("antigravity", "default"),
    ] {
        let started = start(agent).await.unwrap();
        assert_eq!(started["threads"][0]["permission_mode"], mode, "{agent}");
    }
    let refused = reads(start("opencode").await);
    assert!(refused.contains("asks first"), "{refused}");
}

#[tokio::test]
async fn a_fork_hears_that_the_access_stayed_behind() {
    let mut r = rig().await;
    let request = lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    told(&mut r).await;
    turn_ends(&r.hub, r.asker.id, "t1").await;
    let fork = r.hub.fork_thread(r.asker.id, None).await.unwrap();
    assert_eq!(
        answers(&r.hub, fork.id, &request).await.last().unwrap(),
        &json!({ "type": "cancelled", "why": "fork" })
    );
    turn_starts(&r.hub, fork.id, "f1").await;
    let text = told(&mut r).await;
    assert!(
        text.contains("fork") && text.contains("Cloud token"),
        "{text}"
    );
}

#[tokio::test]
async fn a_no_holds_until_the_user_writes_in_the_thread() {
    let mut r = rig().await;
    let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    respond(&r.hub, r.asker.id, &request, no()).await.unwrap();
    told(&mut r).await;
    let again = async |r: &Rig| {
        let what = json!({ "env": ["CLOUD_ACCOUNT", "CLOUD_TOKEN"], "why": "please" });
        call(&r.hub, &r.asker, "access.request", what).await
    };
    let refused = reads(again(&r).await);
    assert!(refused.contains("said no to Cloud token"), "{refused}");
    corra_hub::reminders::schedule(&r.hub, r.asker.id, now_ms() + 20_000, "retry", now_ms())
        .await
        .unwrap();
    corra_hub::reminders::fire_due(&r.hub, now_ms() + 30_000)
        .await
        .unwrap();
    assert!(again(&r).await.is_err(), "the hub's own note lifted the no");
    ask(&r, json!({ "env": ["CLOUD_ACCOUNT"] })).await;
    user_says(&r.hub, r.asker.id, "you may ask for the token now").await;
    assert_eq!(again(&r).await.unwrap()["status"], "waiting");
}

pub(super) async fn asks_answering(
    r: &mut Rig,
    what: Value,
    placed: Result<Value, String>,
) -> Value {
    let mut what = what;
    what["why"] = json!("deploy");
    let (hub, asker) = (r.hub.clone(), r.asker.clone());
    let mut asking =
        tokio::spawn(async move { call(&hub, &asker, "access.request", what).await.unwrap() });
    loop {
        tokio::select! {
            answer = &mut asking => return answer.unwrap(),
            msg = r.runner.recv() => if let Some(HubMsg::Request { id, body }) = msg {
                let give = matches!(body, RunnerRequest::GiveAccess { .. });
                let answer = if give { placed.clone() } else { Ok(json!({})) };
                r.hub.resolve_pending(r.cloud, id, answer);
            },
        }
    }
}

pub(super) async fn prompt_answering(r: &mut Rig, placed: Result<Value, String>) -> String {
    loop {
        let msg = raw(r).await;
        if let HubMsg::Request { id, body } = msg {
            let answer = if matches!(body, RunnerRequest::GiveAccess { .. }) {
                placed.clone()
            } else {
                Ok(json!({ "ok": true, "log": "", "title": "" }))
            };
            r.hub.resolve_pending(r.cloud, id, answer);
        } else if let HubMsg::Prompt {
            input, delivery, ..
        } = msg
        {
            r.hub.took(&delivery).await;
            return text_of(&input);
        }
    }
}

#[tokio::test]
async fn an_agent_never_hears_of_a_file_that_is_not_there() {
    let mut r = rig().await;
    lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    let text = prompt_answering(&mut r, Err("no space left".into())).await;
    assert!(
        text.contains("isn't on this machine yet") && !text.contains("&& command"),
        "{text}"
    );
    user_says(&r.hub, r.asker.id, "try again").await;
    assert_eq!(prompt_answering(&mut r, Ok(json!({}))).await, "try again");
    let text = prompt_answering(&mut r, Ok(json!({}))).await;
    assert!(text.contains("&& command"), "{text}");
}

#[tokio::test]
async fn a_file_that_could_not_be_placed_comes_when_the_machine_does() {
    let mut r = rig().await;
    lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    let text = prompt_answering(&mut r, Err("no space left".into())).await;
    assert!(text.contains("isn't on this machine yet"), "{text}");
    turn_ends(&r.hub, r.asker.id, "t1").await;
    r.hub.detach_runner(r.cloud);
    let (tx, rx) = mpsc::unbounded_channel();
    r.runner = rx;
    let hub = r.hub.clone();
    let machine = r.cloud;
    tokio::spawn(async move { hub.runner_hello(machine, 5, &tx, hello()).await.unwrap() });
    let text = prompt_answering(&mut r, Ok(json!({}))).await;
    assert!(text.contains("&& command )"), "{text}");
}

#[tokio::test]
async fn an_answer_whose_machine_drops_as_it_goes_out_is_told_once() {
    let mut r = rig().await;
    turn_ends(&r.hub, r.asker.id, "t1").await;
    lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    loop {
        let msg = raw(&mut r).await;
        let HubMsg::Request { id, body } = msg else {
            continue;
        };
        if matches!(body, RunnerRequest::GiveAccess { .. }) {
            break;
        }
        r.hub.resolve_pending(r.cloud, id, Ok(json!({})));
    }
    r.hub.detach_runner(r.cloud);
    let db = crate::db_file(r.dir.path());
    let missed = || -> bool {
        db.query_row("SELECT missed FROM access_grants", [], |row| row.get(0))
            .unwrap()
    };
    while !missed() {
        tokio::task::yield_now().await;
    }
    let (tx, rx) = mpsc::unbounded_channel();
    r.runner = rx;
    let (hub, machine) = (r.hub.clone(), r.cloud);
    tokio::spawn(async move { hub.runner_hello(machine, 5, &tx, hello()).await.unwrap() });
    let text = prompt_answering(&mut r, Ok(json!({}))).await;
    assert!(text.contains("&& command )"), "{text}");
    turn_starts(&r.hub, r.asker.id, "t2").await;
    turn_ends(&r.hub, r.asker.id, "t2").await;
    assert_eq!(quiet(&mut r).await, [""; 0]);
}

#[tokio::test]
async fn an_answer_on_its_way_to_a_connected_machine_is_not_sent_again_after_a_restart() {
    let mut r = rig().await;
    turn_ends(&r.hub, r.asker.id, "t1").await;
    lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    loop {
        let msg = raw(&mut r).await;
        if let HubMsg::Request { id, .. } = msg {
            r.hub.resolve_pending(r.cloud, id, Ok(json!({})));
        } else if let HubMsg::Prompt { input, .. } = msg {
            assert!(text_of(&input).contains("&& command )"));
            break;
        }
    }
    r.hub.redeliver_left().await;
    crate::all_quiet().await;
    let mut again = 0;
    while let Ok(msg) = r.runner.try_recv() {
        again += i32::from(matches!(
            msg,
            HubMsg::Prompt { .. }
                | HubMsg::Request {
                    body: RunnerRequest::GiveAccess { .. },
                    ..
                }
        ));
    }
    assert_eq!(again, 0, "the answer went out twice");
}

#[tokio::test]
async fn compacting_wakes_nobody_and_stale_news_is_dropped() {
    let mut r = rig().await;
    let request = lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    told(&mut r).await;
    turn_ends(&r.hub, r.asker.id, "t1").await;
    end_now(&r, &request).await.unwrap();
    let compact = Event::TurnStarted {
        turn: "c1".into(),
        input: vec![InputPart::Text {
            text: "/compact".into(),
        }],
        settings: AgentSettings::default(),
        cause: None,
    };
    r.hub
        .append(r.asker.id, None, now_ms(), compact)
        .await
        .unwrap();
    assert_eq!(quiet(&mut r).await, [""; 0]);
    turn_ends(&r.hub, r.asker.id, "c1").await;
    assert_eq!(quiet(&mut r).await, [""; 0]);
    turn_starts(&r.hub, r.asker.id, "t2").await;
    assert!(told(&mut r).await.contains("has ended"));
    turn_ends(&r.hub, r.asker.id, "t2").await;

    let request = ask(&r, json!({ "env": ["CLOUD_ACCOUNT"] })).await;
    r.hub
        .set_thread_status(r.asker.id, ThreadStatus::Starting)
        .await
        .unwrap();
    respond(&r.hub, r.asker.id, &request, yes()).await.unwrap();
    end_now(&r, &request).await.unwrap();
    r.hub
        .set_thread_status(r.asker.id, ThreadStatus::Idle)
        .await
        .unwrap();
    r.hub.settle_strays(now_ms() + 120_000).await.unwrap();
    let prompts = quiet(&mut r).await;
    assert!(
        !prompts.iter().any(|p| p.contains("The user allowed")),
        "{prompts:?}"
    );
}

#[tokio::test]
async fn a_waiting_card_leaves_the_thread_as_it_is() {
    let r = rig().await;
    let request = ask(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    assert_eq!(status(&r.hub, r.asker.id).await, ThreadStatus::Running);
    turn_ends(&r.hub, r.asker.id, "t1").await;
    r.hub
        .runner_status(r.asker.id, ThreadStatus::Idle)
        .await
        .unwrap();
    assert_eq!(status(&r.hub, r.asker.id).await, ThreadStatus::Idle);
    crate::db_file(r.dir.path())
        .execute("UPDATE threads SET updated_at = 1", [])
        .unwrap();
    let changed = corra_proto::app::SettingChange::AutoSettleDays(Some(3));
    r.hub.change_setting(changed).await.unwrap();
    assert_eq!(r.hub.auto_settle(now_ms()).await.unwrap(), 1);
    assert!(!request_waits(&r.hub, r.asker.id, &request).await);
}

#[tokio::test]
async fn asking_for_longer_than_is_left_opens_a_new_card_that_takes_over() {
    let mut r = rig().await;
    let short = lend(&r, json!({ "env": ["CLOUD_TOKEN"], "hours": 1 })).await;
    let still = asks_answering(&mut r, json!({ "env": ["CLOUD_TOKEN"] }), Ok(json!({}))).await;
    assert_eq!(still["status"], "allowed");
    let long = ask(&r, json!({ "env": ["CLOUD_TOKEN"], "hours": 5 })).await;
    assert_ne!(long, short);
    respond(&r.hub, r.asker.id, &long, yes()).await.unwrap();
    let live = r.hub.live_access(r.asker.id).await.unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].request, long);
}

#[tokio::test]
async fn removing_a_computer_ends_what_was_allowed_on_it() {
    let r = rig().await;
    let laptop = machine(&r.hub, "laptop", EXISTING_PROVIDER, None).await;
    let request = lend(&r, json!({ "computers": ["laptop"] })).await;
    corra_hub::lifecycle::remove_paired(&r.hub, laptop.id)
        .await
        .unwrap();
    assert!(r.hub.live_access(r.asker.id).await.unwrap().is_empty());
    assert_eq!(
        answers(&r.hub, r.asker.id, &request).await[1],
        json!({ "type": "cancelled", "why": "removed" })
    );
}

#[tokio::test]
async fn a_near_miss_gets_a_few_names_and_no_private_repo() {
    let r = rig().await;
    for n in 0..6 {
        r.hub
            .save_env(
                None,
                &format!("Cloud {n}"),
                &format!("CLOUD_{n}"),
                Some("v"),
            )
            .await
            .unwrap();
    }
    machine(&r.hub, "laptop", EXISTING_PROVIDER, None).await;
    let refused = async |what: Value| {
        let mut what = what;
        what["why"] = json!("deploy");
        reads(call(&r.hub, &r.asker, "access.request", what).await)
    };
    let near = refused(json!({ "env": ["CLOUD_TOKN"] })).await;
    assert!(near.contains("Cloud token (CLOUD_TOKEN)"), "{near}");
    assert!(near.matches("(CLOUD_").count() <= 3, "{near}");
    let far = refused(json!({ "env": ["STRIPE_KEY"] })).await;
    assert!(!far.contains("CLOUD"), "{far}");
    let private = refused(json!({ "repos": ["acme/apj"] })).await;
    assert!(!private.contains("acme/api"), "{private}");
    let public = refused(json!({ "repos": ["acme/doc"] })).await;
    assert!(public.contains("acme/docs"), "{public}");
    let computer = refused(json!({ "computers": ["labtop"] })).await;
    assert!(computer.contains("laptop"), "{computer}");
}

#[tokio::test]
async fn a_repo_the_hub_cannot_push_to_is_lent_to_read() {
    let r = rig().await;
    let pushed = fake_git(&r.hub).await;
    crate::seed_default_branch(r.dir.path(), "acme/docs", "main");
    let request = ask(&r, json!({ "repos": ["acme/docs"] })).await;
    let shown = shown(&r.hub, r.asker.id, &request).await;
    assert_eq!(shown["things"][0]["push"], false);
    respond(&r.hub, r.asker.id, &request, yes()).await.unwrap();
    let token = r.hub.git_token(r.cloud).await.unwrap();
    let said = reqwest::Client::new()
        .post(format!("{}/git/acme/docs.git/git-receive-pack", r.url))
        .bearer_auth(token)
        .header("x-corra-thread", r.asker.id.to_string())
        .body(recorded("branch"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(said.contains("only to read"), "{said}");
    assert_eq!(*pushed.lock().unwrap(), 0);
}

#[tokio::test]
async fn the_agent_hears_for_how_long_in_words() {
    let mut r = rig().await;
    lend(&r, json!({ "env": ["CLOUD_TOKEN"], "hours": 3 })).await;
    let text = told(&mut r).await;
    assert!(
        text.starts_with("[corra] The user allowed Cloud token for 3 hours."),
        "{text}"
    );
}

#[tokio::test]
async fn a_database_from_before_an_end_brings_no_access_back() {
    let r = rig().await;
    let request = lend(&r, json!({ "env": ["CLOUD_TOKEN"] })).await;
    let old = tempfile::tempdir().unwrap();
    let copy = old.path().join("corra.db").to_string_lossy().to_string();
    crate::db_file(r.dir.path())
        .execute("VACUUM INTO ?1", [copy])
        .unwrap();
    std::fs::copy(
        r.dir.path().join("master.key"),
        old.path().join("master.key"),
    )
    .unwrap();
    end_now(&r, &request).await.unwrap();
    let ends = r.hub.access_ends().await.unwrap();

    let (hub, _) = serve(old.path()).await;
    assert_eq!(hub.live_access(r.asker.id).await.unwrap().len(), 1);
    assert!(hub.end_all_if_behind(ends).await.unwrap());
    assert!(hub.live_access(r.asker.id).await.unwrap().is_empty());
    assert_eq!(
        answers(&hub, r.asker.id, &request).await[1],
        json!({ "type": "cancelled", "why": "restored" })
    );
    assert!(!hub.end_all_if_behind(ends).await.unwrap());
}
