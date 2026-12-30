use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use corra_hub::hub::HubRef;
use corra_proto::*;
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

type Asked = axum::extract::Query<std::collections::HashMap<String, usize>>;

fn paged(all: Vec<Value>, asked: &Asked) -> Value {
    let per_page = asked.get("per_page").copied().unwrap_or(30);
    let page = asked.get("page").copied().unwrap_or(1);
    let from = (page - 1) * per_page;
    all.into_iter().skip(from).take(per_page).collect()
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
        "comments": if n == 9 { 130 } else { 1 },
    });
    if n == 7 {
        i["pull_request"] = json!({ "url": "https://api.github.com/repos/o/r/pulls/7" });
    }
    Json(i)
}

#[derive(Default)]
enum Runs {
    #[default]
    Going,
    Done,
    RateLimited,
}

type Ci = Arc<Mutex<(Vec<(&'static str, Option<&'static str>)>, Runs)>>;
type Counted = Arc<Mutex<Vec<String>>>;

async fn count_what_github_counts(
    State(counted): State<Counted>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();
    let known = request.headers().get(header::IF_NONE_MATCH).cloned();
    let answer = next.run(request).await;
    let (mut parts, body) = answer.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let mut hasher = DefaultHasher::new();
    body.hash(&mut hasher);
    let etag = format!("W/\"{:x}\"", hasher.finish());
    if known.is_some_and(|k| k == etag.as_str()) {
        return StatusCode::NOT_MODIFIED.into_response();
    }
    counted.lock().unwrap().push(path);
    parts.headers.insert(header::ETAG, etag.parse().unwrap());
    Response::from_parts(parts, Body::from(body))
}

async fn check_runs(State(ci): State<Ci>, asked: Asked) -> Json<Value> {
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
    Json(json!({ "check_runs": paged(runs, &asked) }))
}

async fn statuses(Path(sha): Path<String>) -> Json<Value> {
    let failed =
        json!([{ "context": "deploy", "state": "error", "target_url": "https://ci.test/1" }]);
    let none = json!([]);
    Json(json!({ "statuses": if sha == "older-ci" { failed } else { none } }))
}

async fn issues(asked: axum::extract::RawQuery) -> Json<Value> {
    let asked = asked.0.unwrap_or_default();
    let number = |key: &str| {
        let value = asked.split('&').find_map(|kv| kv.strip_prefix(key));
        value.and_then(|v| v.parse().ok()).unwrap()
    };
    let asked = [("per_page", number("per_page=")), ("page", number("page="))];
    let all = (0..170)
        .map(|n| {
            let mut i = json!({ "number": 200 - n, "title": "t", "state": "open" });
            if n < 120 {
                i["pull_request"] = json!({});
            }
            i
        })
        .collect();
    let asked = asked.map(|(k, v): (&str, usize)| (k.to_string(), v)).into();
    Json(paged(all, &axum::extract::Query(asked)))
}

async fn workflow_runs(State(ci): State<Ci>) -> (StatusCode, Json<Value>) {
    let status = match ci.lock().unwrap().1 {
        Runs::Done => "completed",
        Runs::Going => "in_progress",
        Runs::RateLimited => {
            let why = json!({ "message": "API rate limit exceeded for user ID 1." });
            return (StatusCode::FORBIDDEN, Json(why));
        }
    };
    let runs = json!({ "workflow_runs": [{ "status": status }] });
    (StatusCode::OK, Json(runs))
}

async fn commit() -> Json<Value> {
    Json(json!({ "sha": "b".repeat(40) }))
}

async fn reviews() -> Json<Value> {
    Json(json!([
        { "user": { "login": "reviewer" }, "state": "CHANGES_REQUESTED", "body": "See the inline notes." }
    ]))
}

async fn issue_comments(Path(n): Path<u64>, asked: Asked) -> Json<Value> {
    if n == 9 {
        let all = (1..=130).map(|n| json!({ "user": { "login": "watcher" }, "body": n }));
        return Json(paged(all.collect(), &asked));
    }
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
    let (dir, hub, t, ..) = setup_with_ci().await;
    (dir, hub, t)
}

async fn setup_with_ci() -> (tempfile::TempDir, HubRef, Thread, Ci, Counted) {
    let ci = Ci::default();
    let counted = Counted::default();
    let app = Router::new()
        .route("/repos/o/r/pulls/7", get(pull))
        .route("/repos/o/r/pulls/7/reviews", get(reviews))
        .route("/repos/o/r/pulls/7/comments", get(review_comments))
        .route("/repos/o/r/issues", get(issues))
        .route("/repos/o/r/issues/{n}", get(issue))
        .route("/repos/o/r/issues/{n}/comments", get(issue_comments))
        .route("/repos/o/r/commits/{sha}/check-runs", get(check_runs))
        .route("/repos/o/r/commits/{sha}/status", get(statuses))
        .route("/repos/o/r/commits/{sha}", get(commit))
        .route("/repos/o/r/actions/runs", get(workflow_runs))
        .with_state(ci.clone())
        .layer(from_fn_with_state(
            counted.clone(),
            count_what_github_counts,
        ));
    let (dir, hub, t) = with_github(app).await;
    (dir, hub, t, ci, counted)
}

async fn with_github(app: Router) -> (tempfile::TempDir, HubRef, Thread) {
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
        started_in: None,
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

#[tokio::test]
async fn issues_behind_a_page_of_pull_requests_are_listed_and_more_is_said() {
    let (_dir, hub, t) = setup().await;
    let ask = json!({ "what": "issues" });
    let found = call(&hub, &t, "github.list", ask).await.unwrap();
    let issues = found["issues"].as_array().unwrap();
    assert_eq!((issues.len(), &found["more"]), (30, &json!(true)));
    assert_eq!(issues[0]["number"], 80);
    let ask = json!({ "what": "issues", "limit": 100 });
    let found = call(&hub, &t, "github.list", ask).await.unwrap();
    assert_eq!(found["issues"].as_array().unwrap().len(), 50);
    assert!(found.get("more").is_none());
}

#[tokio::test]
async fn a_long_issue_shows_its_newest_comments_and_counts_the_rest() {
    let (_dir, hub, t) = setup().await;
    let issue = call(&hub, &t, "github.view", json!({ "number": 9 }))
        .await
        .unwrap();
    let shown = issue["comments"].as_array().unwrap();
    assert_eq!(shown.len(), 50);
    assert_eq!(
        (&shown[0]["body"], &shown[49]["body"]),
        (&json!(81), &json!(130))
    );
    assert_eq!(issue["comments_left_out"], 80);
}

#[tokio::test]
async fn a_failure_past_the_first_hundred_checks_or_in_a_commit_status_counts() {
    let (_dir, hub, t, ci, _) = setup_with_ci().await;
    let mut runs = vec![("test", Some("success")); 100];
    runs.push(("lint", Some("failure")));
    ci.lock().unwrap().0 = runs;
    let checks = call(&hub, &t, "github.checks", json!({ "ref": "next" }))
        .await
        .unwrap();
    assert_eq!(
        (&checks["total"], &checks["failing"]),
        (&json!(101), &json!(1))
    );
    ci.lock().unwrap().0 = vec![("test", Some("success"))];
    let checks = call(&hub, &t, "github.checks", json!({ "ref": "older-ci" }))
        .await
        .unwrap();
    assert_eq!(
        (&checks["total"], &checks["failing"]),
        (&json!(2), &json!(1))
    );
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
    let (_dir, hub, t, ci, counted) = setup_with_ci().await;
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

    *ci.lock().unwrap() = (vec![("lint", Some("success"))], Runs::Going);
    assert!(ask().await.unwrap().get("wakes_you").is_some());
    ask().await.unwrap();
    assert_eq!(waits().await, 1, "asking twice waits twice");
    assert_eq!(woken(&hub, &t, minute(1)).await, None);
    let asked = counted.lock().unwrap().len();
    for n in 2..5 {
        assert_eq!(woken(&hub, &t, minute(n)).await, None);
    }
    let again = counted.lock().unwrap().split_off(asked);
    assert!(again.is_empty(), "unchanged answers counted: {again:?}");

    ci.lock().unwrap().1 = Runs::RateLimited;
    assert_eq!(woken(&hub, &t, minute(5)).await, None);

    *ci.lock().unwrap() = (
        vec![("lint", Some("success")), ("web", Some("failure"))],
        Runs::Done,
    );
    let said = woken(&hub, &t, minute(7)).await.unwrap();
    assert!(said.contains("web") && said.contains("42"), "{said}");
    assert!(!said.contains("lint"), "{said}");
    assert_eq!(waits().await, 0);

    let done = ask().await.unwrap();
    assert!(done.get("wakes_you").is_none());
    assert_eq!((done["failing"].as_u64(), waits().await), (Some(1), 0));
}

#[tokio::test]
async fn a_wait_for_ci_that_never_starts_or_ends_still_wakes_the_thread() {
    let (_dir, hub, t, ci, _) = setup_with_ci().await;
    let ask = || {
        call(
            &hub,
            &t,
            "github.checks",
            json!({ "ref": "next", "wake": true }),
        )
    };
    let minute = |n: i64| now_ms() + n * 60_000;
    ci.lock().unwrap().1 = Runs::Done;
    ask().await.unwrap();
    assert_eq!(woken(&hub, &t, minute(1)).await, None);
    let said = woken(&hub, &t, minute(4)).await.unwrap();
    assert!(said.contains("o/r"), "{said}");

    *ci.lock().unwrap() = (vec![("slow", None)], Runs::Going);
    ask().await.unwrap();
    let said = woken(&hub, &t, minute(181)).await.unwrap();
    assert!(said.contains("o/r"), "{said}");
}

#[derive(Clone)]
struct Slow {
    waits: Arc<std::sync::atomic::AtomicBool>,
    asked: Arc<tokio::sync::Semaphore>,
    answers: Arc<tokio::sync::Semaphore>,
}

impl Slow {
    fn new() -> Slow {
        Slow {
            waits: Arc::default(),
            asked: Arc::new(tokio::sync::Semaphore::new(0)),
            answers: Arc::new(tokio::sync::Semaphore::new(0)),
        }
    }

    fn github(&self) -> Router {
        let commit = |Path(sha): Path<String>| async move { Json(json!({ "sha": sha })) };
        let statuses = || async { Json(json!({ "statuses": [] })) };
        let runs = || async { Json(json!({ "workflow_runs": [{ "status": "completed" }] })) };
        let slow = self.clone();
        let checks = move || async move {
            let waits = slow.waits.load(std::sync::atomic::Ordering::SeqCst);
            if waits {
                slow.asked.add_permits(1);
                slow.answers.acquire().await.unwrap().forget();
            }
            let status = if waits { "completed" } else { "in_progress" };
            let run = json!({ "name": "lint", "status": status, "conclusion": "success" });
            Json(json!({ "check_runs": [run] }))
        };
        Router::new()
            .route("/repos/o/r/commits/{sha}/check-runs", get(checks))
            .route("/repos/o/r/commits/{sha}/status", get(statuses))
            .route("/repos/o/r/commits/{sha}", get(commit))
            .route("/repos/o/r/actions/runs", get(runs))
    }

    fn starts(&self) {
        self.waits.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    async fn asked(&self, times: u32) {
        let asked = self.asked.acquire_many(times);
        let asked = tokio::time::timeout(std::time::Duration::from_secs(5), asked).await;
        asked.expect("GitHub wasn't asked").unwrap().forget();
    }
}

#[tokio::test]
async fn ci_on_two_commits_is_looked_at_together_and_one_commit_once_for_all_who_wait() {
    let slow = Slow::new();
    let (_dir, hub, t) = with_github(slow.github()).await;
    let other = Thread {
        id: new_id(),
        ..t.clone()
    };
    hub.db().insert_thread(&other).await.unwrap();
    for (t, sha) in [(&t, "aaaa"), (&t, "bbbb"), (&other, "bbbb")] {
        let wait = json!({ "ref": sha, "wake": true });
        call(&hub, t, "github.checks", wait).await.unwrap();
    }
    slow.starts();
    let watching = {
        let hub = hub.clone();
        tokio::spawn(async move { corra_hub::ci::watch(&hub, now_ms() + 60_000).await })
    };
    slow.asked(2).await;
    slow.answers.add_permits(2);
    watching.await.unwrap().unwrap();
    for (t, waits) in [(&t, 2), (&other, 1)] {
        let told = corra_hub::reminders::list(&hub, t.id).await.unwrap();
        assert_eq!(told.iter().filter(|r| r.said.is_some()).count(), waits);
    }
}

#[tokio::test]
async fn a_github_that_never_answers_holds_up_no_reminder() {
    let slow = Slow::new();
    let (dir, hub, t) = with_github(slow.github()).await;
    let wait = json!({ "ref": "aaaa", "wake": true });
    call(&hub, &t, "github.checks", wait).await.unwrap();
    let now = now_ms();
    let r = corra_hub::reminders::schedule(&hub, t.id, now + 20_000, "Look again", now)
        .await
        .unwrap();
    slow.starts();
    crate::db_file(dir.path())
        .execute_batch(&format!(
            "UPDATE reminders SET at = 1 WHERE id = '{}'; UPDATE ci_waits SET next_at = 1;",
            r.id
        ))
        .unwrap();
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(11)).await;
    tokio::time::resume();
    slow.asked(1).await;
    crate::until(&hub, "the reminder", || async {
        let left = corra_hub::reminders::list(&hub, t.id).await.unwrap();
        left.iter().all(|left| left.id != r.id)
    })
    .await;
}

#[tokio::test]
async fn the_end_of_each_failed_jobs_log_comes_in_the_jobs_order_however_long_it_is() {
    let jobs = || async {
        let job = |id: u64, conclusion| json!({ "id": id, "name": id.to_string(), "conclusion": conclusion });
        Json(json!({ "jobs": [job(1, "failure"), job(2, "success"), job(3, "failure")] }))
    };
    let log = |Path(id): Path<u64>| async move {
        (0..60_000 * id)
            .map(|n| format!("2026-12-01T00:00:00.0000000Z job {id} said line {n} of its log\n"))
            .collect::<String>()
    };
    let app = Router::new()
        .route("/repos/o/r/actions/runs/5/jobs", get(jobs))
        .route("/repos/o/r/actions/jobs/{id}/logs", get(log));
    let (_dir, hub, t) = with_github(app).await;
    let logs = call(&hub, &t, "github.run.logs", json!({ "run_id": 5 }))
        .await
        .unwrap();
    let logs = logs.as_array().unwrap();
    assert_eq!(logs.len(), 2);
    for (log, job, first, last) in [
        (&logs[0], "1", 59_700, 59_999),
        (&logs[1], "3", 179_700, 179_999),
    ] {
        assert_eq!(log["job"], job);
        let tail: Vec<&str> = log["log_tail"].as_str().unwrap().lines().collect();
        assert_eq!(tail.len(), 300);
        assert_eq!(tail[0], format!("job {job} said line {first} of its log"));
        assert_eq!(tail[299], format!("job {job} said line {last} of its log"));
    }
}
