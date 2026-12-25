use axum::Json;
use axum::Router;
use axum::extract::Path;
use axum::routing::get;
use corra_hub::hub::HubRef;
use corra_proto::*;
use serde_json::{Value, json};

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

async fn setup() -> (tempfile::TempDir, HubRef, Thread) {
    let app = Router::new()
        .route("/repos/o/r/pulls/7", get(pull))
        .route("/repos/o/r/pulls/7/reviews", get(reviews))
        .route("/repos/o/r/pulls/7/comments", get(review_comments))
        .route("/repos/o/r/issues/{n}", get(issue))
        .route("/repos/o/r/issues/{n}/comments", get(issue_comments))
        .route("/repos/o/r/commits/{sha}/check-runs", get(check_runs));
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
    (dir, hub, t)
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
