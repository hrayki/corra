use std::sync::{Arc, Mutex};

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use corra_hub::hub::HubRef;
use corra_proto::*;
use serde_json::{Value, json};

type Reruns = Arc<Mutex<Vec<(String, u64)>>>;

const BUSY_RUN: u64 = 99;

fn rerun(reruns: &Reruns, what: &str, run: u64) -> Response {
    if run == BUSY_RUN {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "message": "This workflow is already running" })),
        )
            .into_response();
    }
    reruns.lock().unwrap().push((what.to_string(), run));
    StatusCode::CREATED.into_response()
}

async fn rerun_failed(State(r): State<Reruns>, Path(run): Path<u64>) -> Response {
    rerun(&r, "failed", run)
}

async fn rerun_all(State(r): State<Reruns>, Path(run): Path<u64>) -> Response {
    rerun(&r, "all", run)
}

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

async fn check_runs() -> Json<Value> {
    Json(json!({ "check_runs": [] }))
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

async fn setup() -> (tempfile::TempDir, HubRef, Reruns, Thread) {
    let reruns: Reruns = Arc::default();
    let app = Router::new()
        .route(
            "/repos/o/r/actions/runs/{run}/rerun-failed-jobs",
            post(rerun_failed),
        )
        .route("/repos/o/r/actions/runs/{run}/rerun", post(rerun_all))
        .route("/repos/o/r/pulls/7", get(pull))
        .route("/repos/o/r/pulls/7/reviews", get(reviews))
        .route("/repos/o/r/pulls/7/comments", get(review_comments))
        .route("/repos/o/r/issues/{n}", get(issue))
        .route("/repos/o/r/issues/{n}/comments", get(issue_comments))
        .route("/repos/o/r/commits/{sha}/check-runs", get(check_runs))
        .with_state(reruns.clone());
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
    (dir, hub, reruns, t)
}

async fn call(hub: &HubRef, t: &Thread, action: &str, input: Value) -> anyhow::Result<Value> {
    corra_hub::tools::call(hub, new_id(), t.id, "turn", action, input).await
}

#[tokio::test]
async fn a_rerun_asks_for_failed_jobs_unless_told_to_rerun_everything() {
    let (_dir, hub, reruns, t) = setup().await;

    let failed = call(&hub, &t, "github.run.rerun", json!({ "run_id": 41 }))
        .await
        .unwrap();
    assert_eq!(
        failed,
        json!({ "ok": true, "run_id": 41, "failed_only": true })
    );

    let all = call(
        &hub,
        &t,
        "github.run.rerun",
        json!({ "run_id": 42, "failed_only": false }),
    )
    .await
    .unwrap();
    assert_eq!(
        all,
        json!({ "ok": true, "run_id": 42, "failed_only": false })
    );

    assert_eq!(
        *reruns.lock().unwrap(),
        vec![("failed".to_string(), 41), ("all".to_string(), 42)]
    );
}

#[tokio::test]
async fn a_rerun_github_refuses_reports_why() {
    let (_dir, hub, reruns, t) = setup().await;
    let err = call(&hub, &t, "github.run.rerun", json!({ "run_id": BUSY_RUN }))
        .await
        .unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("403"), "{msg}");
    assert!(msg.contains("This workflow is already running"), "{msg}");
    assert!(reruns.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_pull_request_shows_inline_review_comments_beside_reviews_and_comments() {
    let (_dir, hub, _reruns, t) = setup().await;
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
    let (_dir, hub, _reruns, t) = setup().await;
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
