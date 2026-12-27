use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::routing::get;
use corra_hub::hub::HubRef;
use corra_proto::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

async fn pull() -> Json<Value> {
    Json(json!({
        "number": 7,
        "state": "open",
        "merged_at": null,
        "title": "Add the thing",
        "body": "What it does",
        "user": { "login": "author" },
        "head": { "ref": "feature", "sha": "a".repeat(40) },
        "base": { "ref": "main" }
    }))
}

async fn issue(Path(n): Path<u64>) -> Json<Value> {
    let mut i = json!({
        "number": n,
        "state": "open",
        "title": if n == 7 { "Add the thing" } else { "It breaks" },
        "body": "What happens",
        "user": { "login": "author" },
    });
    if n == 7 {
        i["pull_request"] = json!({ "url": "https://api.github.com/repos/o/r/pulls/7" });
    }
    Json(i)
}

type Ci = Arc<Mutex<(Vec<(&'static str, Option<&'static str>)>, bool)>>;

async fn check_runs(State(ci): State<Ci>) -> Json<Value> {
    let runs: Vec<Value> = ci
        .lock()
        .unwrap()
        .0
        .iter()
        .map(|(name, conclusion)| {
            json!({
                "name": name,
                "status": if conclusion.is_some() { "completed" } else { "in_progress" },
                "conclusion": conclusion,
                "details_url": "https://github.com/o/r/actions/runs/42/job/1",
            })
        })
        .collect();
    Json(json!({ "check_runs": runs }))
}

async fn workflow_runs(State(ci): State<Ci>) -> Json<Value> {
    let status = if ci.lock().unwrap().1 {
        "completed"
    } else {
        "in_progress"
    };
    Json(json!({ "workflow_runs": [{ "status": status }] }))
}

async fn commit() -> Json<Value> {
    Json(json!({ "sha": "b".repeat(40) }))
}

async fn reviews() -> Json<Value> {
    Json(json!([
        { "user": { "login": "reviewer" }, "state": "CHANGES_REQUESTED", "body": "See the inline notes." }
    ]))
}

async fn issue_comments() -> Json<Value> {
    Json(json!([
        { "user": { "login": "watcher" }, "body": "Looks close.", "created_at": "2026-12-01T10:00:00Z" }
    ]))
}

async fn review_comments() -> Json<Value> {
    Json(json!([
        {
            "id": 11,
            "user": { "login": "reviewer" },
            "path": "src/lib.rs",
            "line": 12,
            "original_line": 10,
            "body": "Off by one here.",
            "diff_hunk": "@@ -8,4 +8,6 @@"
        },
        {
            "id": 12,
            "user": { "login": "author" },
            "path": "src/lib.rs",
            "line": null,
            "original_line": 10,
            "body": "Fixed.",
            "in_reply_to_id": 11
        }
    ]))
}

async fn setup() -> (tempfile::TempDir, HubRef, Thread) {
    let (dir, hub, t, _) = setup_with_ci().await;
    (dir, hub, t)
}

async fn setup_with_ci() -> (tempfile::TempDir, HubRef, Thread, Ci) {
    let ci = Ci::default();
    let app = Router::new()
        .route("/repos/o/r/pulls/7", get(pull))
        .route("/repos/o/r/pulls/7/reviews", get(reviews))
        .route("/repos/o/r/pulls/7/comments", get(review_comments))
        .route("/repos/o/r/issues/{n}", get(issue))
        .route("/repos/o/r/issues/{n}/comments", get(issue_comments))
        .route("/repos/o/r/commits/{sha}/check-runs", get(check_runs))
        .route("/repos/o/r/commits/{sha}", get(commit))
        .route("/repos/o/r/actions/runs", get(workflow_runs))
        .with_state(ci.clone());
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
        status: ThreadStatus::Starting,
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
    (dir, hub, t, ci)
}

async fn call(hub: &HubRef, t: &Thread, action: &str, input: Value) -> anyhow::Result<Value> {
    corra_hub::tools::call(hub, new_id(), t.id, "turn", action, input).await
}

#[tokio::test]
async fn a_pull_request_shows_inline_review_comments_beside_reviews_and_comments() {
    let (_dir, hub, t) = setup().await;
    let pr = call(&hub, &t, "github.view", json!({ "number": 7 }))
        .await
        .unwrap();
    assert_eq!(pr["title"], "Add the thing");
    assert_eq!(pr["reviews"][0]["by"], "reviewer");
    assert_eq!(pr["reviews"][0]["state"], "CHANGES_REQUESTED");
    assert_eq!(pr["comments"][0]["by"], "watcher");
    assert_eq!(
        pr["review_comments"],
        json!([
            { "id": 11, "by": "reviewer", "path": "src/lib.rs", "line": 12, "body": "Off by one here." },
            { "id": 12, "by": "author", "path": "src/lib.rs", "line": 10, "body": "Fixed.", "in_reply_to_id": 11 }
        ])
    );
}

#[tokio::test]
async fn viewing_a_number_shows_an_issue_as_an_issue_and_a_pull_request_with_its_reviews() {
    let (_dir, hub, t) = setup().await;
    let issue = call(&hub, &t, "github.view", json!({ "number": 8 }))
        .await
        .unwrap();
    assert_eq!(issue["title"], "It breaks");
    assert_eq!(issue["comments"][0]["by"], "watcher");
    assert!(issue.get("reviews").is_none());
    let pr = call(&hub, &t, "github.view", json!({ "number": "#7" }))
        .await
        .unwrap();
    assert_eq!(pr["head_sha"], "a".repeat(40));
}

async fn woken(hub: &HubRef, t: &Thread, now: i64) -> Option<String> {
    corra_hub::ci::watch(hub, now).await.unwrap();
    corra_hub::reminders::fire_due(hub, now).await.unwrap();
    let queued = hub.queued(t.id).await;
    let InputPart::Text { text } = &queued.last()?.input[0] else {
        panic!("{queued:?}");
    };
    Some(text.clone())
}

#[tokio::test]
async fn a_thread_that_waits_for_ci_is_woken_once_the_last_job_ends() {
    let (_dir, hub, t, ci) = setup_with_ci().await;
    let ask = || {
        call(
            &hub,
            &t,
            "github.checks",
            json!({ "ref": "next", "wake": true }),
        )
    };
    let waits = async || corra_hub::reminders::list(&hub, t.id).await.unwrap().len();
    let minute = |n: i64| now_ms() + n * 60_000;

    *ci.lock().unwrap() = (vec![("lint", Some("success"))], false);
    assert!(ask().await.unwrap().get("wakes_you").is_some());
    ask().await.unwrap();
    assert_eq!(waits().await, 1, "asking twice waits twice");
    assert_eq!(woken(&hub, &t, minute(1)).await, None);

    *ci.lock().unwrap() = (
        vec![("lint", Some("success")), ("web", Some("failure"))],
        true,
    );
    let said = woken(&hub, &t, minute(2)).await.unwrap();
    assert!(said.contains("web") && said.contains("42"), "{said}");
    assert!(!said.contains("lint"), "{said}");
    assert_eq!(waits().await, 0);

    let done = ask().await.unwrap();
    assert!(done.get("wakes_you").is_none());
    assert_eq!((done["failing"].as_u64(), waits().await), (Some(1), 0));
}

#[tokio::test]
async fn a_wait_for_ci_that_never_starts_or_ends_still_wakes_the_thread() {
    let (_dir, hub, t, ci) = setup_with_ci().await;
    let ask = || {
        call(
            &hub,
            &t,
            "github.checks",
            json!({ "ref": "next", "wake": true }),
        )
    };
    let minute = |n: i64| now_ms() + n * 60_000;
    ci.lock().unwrap().1 = true;
    ask().await.unwrap();
    assert_eq!(woken(&hub, &t, minute(1)).await, None);
    let said = woken(&hub, &t, minute(4)).await.unwrap();
    assert!(said.contains("o/r"), "{said}");

    *ci.lock().unwrap() = (vec![("slow", None)], false);
    ask().await.unwrap();
    let said = woken(&hub, &t, minute(181)).await.unwrap();
    assert!(said.contains("o/r"), "{said}");
}
