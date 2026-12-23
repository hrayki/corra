use std::sync::{Arc, Mutex};

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, put};
use corra_hub::hub::HubRef;
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::oneshot;

#[derive(Default)]
struct Fake {
    head: String,
    base: String,
    merged_with: Option<Value>,
    changes: Vec<String>,
    checked: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
}

type Shared = Arc<Mutex<Fake>>;

fn as_github_says(f: &Fake) -> Json<Value> {
    Json(json!({
        "number": 7,
        "state": "open",
        "merged_at": null,
        "title": "Add the thing",
        "head": { "ref": "feature", "sha": f.head },
        "base": { "ref": f.base }
    }))
}

async fn pull(State(f): State<Shared>) -> Json<Value> {
    let (said, checked) = {
        let mut f = f.lock().unwrap();
        (as_github_says(&f), f.checked.take())
    };
    if let Some((asked, answer)) = checked {
        asked.send(()).unwrap();
        answer.await.unwrap();
    }
    said
}

async fn change(State(f): State<Shared>, Json(body): Json<Value>) -> Json<Value> {
    let mut f = f.lock().unwrap();
    let base = body["base"].as_str().unwrap();
    f.base = base.into();
    f.changes.push(format!("moved to {base}"));
    as_github_says(&f)
}

async fn merge(State(f): State<Shared>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let mut f = f.lock().unwrap();
    if body["sha"].as_str().is_some_and(|s| s != f.head) {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "message": "Head branch was modified. Review and try the merge again." })),
        );
    }
    f.merged_with = Some(body);
    let base = f.base.clone();
    f.changes.push(format!("merged into {base}"));
    (
        StatusCode::OK,
        Json(
            json!({ "merged": true, "sha": "m".repeat(40), "message": "Pull Request successfully merged" }),
        ),
    )
}

async fn setup() -> (tempfile::TempDir, HubRef, Shared, Thread) {
    let fake: Shared = Arc::new(Mutex::new(Fake {
        head: "a".repeat(40),
        base: "main".into(),
        ..Default::default()
    }));
    let app = Router::new()
        .route("/repos/o/r/pulls/7", get(pull).patch(change))
        .route("/repos/o/r/pulls/7/merge", put(merge))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    hub.set_github_api(format!("http://{addr}"));
    crate::sign_in_to_github(&hub, "fake").await;
    let p = hub
        .create_project(corra_hub::hub::NewProject {
            name: "p".into(),
            repos: vec!["o/r".into()],
            provider: Some("existing".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: None,
        session_id: None,
        cwd: "~/projects/p".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Running,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: 0,
        updated_at: now_ms(),
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    (dir, hub, fake, t)
}

async fn shown_request(hub: &HubRef, thread: ThreadId) -> (String, Value) {
    async fn asked(hub: &HubRef, thread: ThreadId) -> Option<(String, Value)> {
        hub.db()
            .events_after(thread, 0, 1000)
            .await
            .unwrap()
            .into_iter()
            .find_map(|e| {
                if let Event::Request {
                    id,
                    request: AgentRequest::HubAction { input, .. },
                    ..
                } = e.event
                {
                    Some((id, input))
                } else {
                    None
                }
            })
    }
    crate::until(hub, "the merge asking", move || async move {
        asked(hub, thread).await.is_some()
    })
    .await;
    asked(hub, thread).await.unwrap()
}

async fn merge_after_yes(move_branch: bool) -> (Result<Value, String>, Value, Shared) {
    let (_dir, hub, fake, t) = setup().await;
    let call = {
        let hub = hub.clone();
        tokio::spawn(async move {
            corra_hub::tools::call(
                &hub,
                new_id(),
                t.id,
                "turn",
                "github.pr.merge",
                json!({ "number": 7, "sha": "b".repeat(40) }),
            )
            .await
            .map_err(|e| format!("{e:#}"))
        })
    };
    let (request, shown) = shown_request(&hub, t.id).await;
    if move_branch {
        fake.lock().unwrap().head = "c".repeat(40);
    }
    hub.respond(t.id, request, RequestResponse::Allow { always: false })
        .await
        .unwrap();
    (call.await.unwrap(), shown, fake)
}

#[tokio::test]
async fn a_merge_shows_the_commit_and_merges_only_that_commit() {
    let (result, shown, fake) = merge_after_yes(false).await;
    assert_eq!(shown["sha"], "a".repeat(40));
    assert_eq!(shown["title"], "Add the thing");
    assert_eq!(shown["head"], "feature");
    assert_eq!(shown["base"], "main");
    assert_eq!(result.unwrap()["merged"], true);
    let sent = fake.lock().unwrap().merged_with.clone().unwrap();
    assert_eq!(sent["sha"], "a".repeat(40));
}

#[tokio::test]
async fn a_branch_that_moved_after_the_yes_is_not_merged() {
    let (result, _, fake) = merge_after_yes(true).await;
    let err = result.unwrap_err();
    assert!(err.contains("new commits since the user allowed"), "{err}");
    assert!(fake.lock().unwrap().merged_with.is_none());
}

async fn use_tool(
    hub: &HubRef,
    thread: ThreadId,
    tool: &str,
    input: Value,
) -> Result<Value, String> {
    corra_hub::tools::call(hub, new_id(), thread, "turn", tool, input)
        .await
        .map_err(|e| format!("{e:#}"))
}

fn ask_to_merge(hub: &HubRef, thread: ThreadId) -> tokio::task::JoinHandle<Result<Value, String>> {
    let hub = hub.clone();
    tokio::spawn(async move {
        let input = json!({ "number": 7, "base": "made-up" });
        use_tool(&hub, thread, "github.pr.merge", input).await
    })
}

#[tokio::test]
async fn a_pull_request_moved_to_another_base_after_it_was_shown_is_not_merged() {
    for (seen, now) in [("side", "main"), ("main", "side")] {
        let (_dir, hub, fake, t) = setup().await;
        fake.lock().unwrap().base = seen.into();
        let merging = ask_to_merge(&hub, t.id);
        let (request, shown) = shown_request(&hub, t.id).await;
        assert_eq!(shown["base"], seen);
        let input = json!({ "number": 7, "base": now });
        use_tool(&hub, t.id, "github.pr.update", input)
            .await
            .unwrap();
        hub.respond(t.id, request, RequestResponse::Allow { always: false })
            .await
            .unwrap();
        let err = merging.await.unwrap().unwrap_err();
        assert!(err.contains(&format!("goes into {now} now")), "{err}");
        assert!(fake.lock().unwrap().merged_with.is_none());
    }
}

#[tokio::test]
async fn a_base_cant_move_between_the_last_check_and_the_merge() {
    let (_dir, hub, fake, t) = setup().await;
    fake.lock().unwrap().base = "side".into();
    let mut merging = ask_to_merge(&hub, t.id);
    let (request, _) = shown_request(&hub, t.id).await;
    let (asked, checking) = oneshot::channel();
    let (answer, answered) = oneshot::channel();
    fake.lock().unwrap().checked = Some((asked, answered));
    hub.respond(t.id, request, RequestResponse::Allow { always: false })
        .await
        .unwrap();
    tokio::select! {
        asked = checking => asked.unwrap(),
        done = &mut merging => panic!("merged without another look at the base: {done:?}"),
    }
    let moving = {
        let hub = hub.clone();
        tokio::spawn(async move {
            let input = json!({ "number": 7, "base": "main" });
            use_tool(&hub, t.id, "github.pr.update", input).await
        })
    };
    crate::all_quiet().await;
    answer.send(()).unwrap();
    merging.await.unwrap().unwrap();
    moving.await.unwrap().unwrap();
    assert_eq!(
        fake.lock().unwrap().changes,
        ["merged into side", "moved to main"]
    );
}

#[tokio::test]
async fn a_merge_waits_for_a_yes_whatever_branch_it_goes_into() {
    for base in ["main", "side"] {
        let (_dir, hub, fake, t) = setup().await;
        fake.lock().unwrap().base = base.into();
        let merging = ask_to_merge(&hub, t.id);
        let (request, _) = shown_request(&hub, t.id).await;
        let no = RequestResponse::Deny { message: None };
        hub.respond(t.id, request, no).await.unwrap();
        merging.await.unwrap().unwrap_err();
        assert_eq!(fake.lock().unwrap().changes, [""; 0]);
    }
}
