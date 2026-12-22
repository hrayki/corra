use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Form, Json};
use corra_hub::db::{Db, NewMachine};
use corra_hub::github_auth::{self, Tokens};
use corra_hub::hub::{Hub, HubRef, NewProject, Outbound};
use corra_hub::providers::Providers;
use corra_hub::secrets::Secrets;
use corra_proto::app::{AppCall, HubToApp};
use corra_proto::runner::{GhSignIn, HubMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};

#[derive(Default)]
struct Fake {
    polls: Vec<HashMap<String, String>>,
    pending_answers: Vec<Value>,
    refreshes: Vec<HashMap<String, String>>,
    access: String,
    refresh: String,
    rotated: u32,
    created: Vec<(String, Value)>,
    entered: Arc<tokio::sync::Notify>,
    gate: Option<Arc<tokio::sync::Semaphore>>,
    refusal: Option<(StatusCode, String)>,
}

type Shared = Arc<Mutex<Fake>>;

async fn device_code(Form(f): Form<HashMap<String, String>>) -> Json<Value> {
    assert_eq!(f.get("client_id").map(String::as_str), Some("test-client"));
    assert_eq!(
        f.get("scope").map(String::as_str),
        Some("repo workflow read:org gist delete_repo write:packages admin:org")
    );
    Json(json!({
        "device_code": "dev-1",
        "user_code": "WDJB-MJHT",
        "verification_uri": "https://github.com/login/device",
        "expires_in": 900,
        "interval": 0
    }))
}

async fn access_token(
    State(s): State<Shared>,
    Form(f): Form<HashMap<String, String>>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let grant = f.get("grant_type").cloned().unwrap_or_default();
    if grant == "refresh_token" {
        let gate = {
            let s = s.lock().unwrap();
            s.entered.notify_one();
            s.gate.clone()
        };
        if let Some(g) = gate {
            g.acquire().await.unwrap().forget();
        }
        let mut s = s.lock().unwrap();
        s.refreshes.push(f.clone());
        if let Some((status, body)) = s.refusal.clone() {
            return (status, body).into_response();
        }
        if f.get("refresh_token") != Some(&s.refresh) {
            return Json(json!({ "error": "bad_refresh_token" })).into_response();
        }
        s.rotated += 1;
        s.access = format!("ghu_{}", s.rotated + 1);
        s.refresh = format!("ghr_{}", s.rotated + 1);
        return Json(json!({
            "access_token": s.access,
            "expires_in": 28800,
            "refresh_token": s.refresh,
            "refresh_token_expires_in": 15897600,
            "token_type": "bearer",
            "scope": ""
        }))
        .into_response();
    }
    let mut s = s.lock().unwrap();
    s.polls.push(f);
    if !s.pending_answers.is_empty() {
        return Json(s.pending_answers.remove(0)).into_response();
    }
    s.access = "ghu_1".into();
    s.refresh = "ghr_1".into();
    Json(json!({
        "access_token": "ghu_1",
        "expires_in": 28800,
        "refresh_token": "ghr_1",
        "refresh_token_expires_in": 15897600,
        "token_type": "bearer",
        "scope": ""
    }))
    .into_response()
}

fn authorized(s: &Shared, headers: &HeaderMap) -> bool {
    let want = format!("Bearer {}", s.lock().unwrap().access);
    headers.get("authorization").and_then(|v| v.to_str().ok()) == Some(want.as_str())
}

async fn user(State(s): State<Shared>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if !authorized(&s, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "message": "Bad credentials" })),
        );
    }
    (StatusCode::OK, Json(json!({ "login": "octocat" })))
}

async fn create(
    s: Shared,
    headers: HeaderMap,
    owner: &str,
    body: Value,
) -> (StatusCode, Json<Value>) {
    if !authorized(&s, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "message": "Bad credentials" })),
        );
    }
    let name = body["name"].as_str().unwrap_or_default().to_string();
    s.lock()
        .unwrap()
        .created
        .push((owner.to_string(), body.clone()));
    (
        StatusCode::CREATED,
        Json(json!({
            "full_name": format!("{owner}/{name}"),
            "html_url": format!("https://github.com/{owner}/{name}"),
            "private": body["private"],
            "default_branch": "main"
        })),
    )
}

async fn user_repos(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    create(s, headers, "octocat", body).await
}

async fn org_repos(
    State(s): State<Shared>,
    Path(org): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    create(s, headers, &org, body).await
}

async fn rig() -> (tempfile::TempDir, HubRef, Shared) {
    let fake: Shared = Arc::default();
    let app = Router::new()
        .route("/login/device/code", post(device_code))
        .route("/login/oauth/access_token", post(access_token))
        .route("/user", axum::routing::get(user))
        .route("/user/repos", post(user_repos))
        .route("/orgs/{org}/repos", post(org_repos))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(
        &dir.path().join("corra.db"),
        corra_hub::db::Checkpoints::Sqlite,
        || {},
    )
    .unwrap();
    let secrets = Secrets::open(db.clone(), dir.path()).await.unwrap();
    let hub = Hub::new(
        db,
        Providers::new("http://127.0.0.1".into()),
        secrets,
        dir.path().to_path_buf(),
        corra_hub::blobs::Store::new(dir.path(), None),
    );
    hub.set_github_api(format!("http://{addr}"));
    *hub.github_auth.web.lock().unwrap() = format!("http://{addr}");
    *hub.github_auth.client_id.lock().unwrap() = "test-client".into();
    (dir, hub, fake)
}

async fn store(hub: &HubRef, fake: &Shared, expires_in_ms: i64, refresh_expires_in_ms: i64) {
    let now = now_ms();
    {
        let mut f = fake.lock().unwrap();
        f.access = "ghu_1".into();
        f.refresh = "ghr_1".into();
    }
    hub.secrets()
        .set(
            corra_hub::keys::GITHUB_SIGN_IN,
            &serde_json::to_string(&Tokens {
                access_token: "ghu_1".into(),
                expires_at: Some(now + expires_in_ms),
                refresh_token: Some("ghr_1".into()),
                refresh_expires_at: Some(now + refresh_expires_in_ms),
                login: "octocat".into(),
                needs_sign_in: false,
            })
            .unwrap(),
        )
        .await
        .unwrap();
}

async fn stored(hub: &HubRef) -> Tokens {
    github_auth::stored(hub).await.expect("tokens are stored")
}

#[tokio::test]
async fn device_flow_waits_slows_down_then_stores_every_token_field() {
    let (_dir, hub, fake) = rig().await;
    fake.lock().unwrap().pending_answers = vec![
        json!({ "error": "authorization_pending" }),
        json!({ "error": "slow_down", "interval": 1 }),
    ];
    let mut apps = hub.subscribe();
    let before = now_ms();

    let started = corra_hub::calls::exec_call(&hub, AppCall::GithubSignIn)
        .await
        .unwrap();
    assert_eq!(
        started,
        json!({
            "state": "waiting",
            "user_code": "WDJB-MJHT",
            "verification_uri": "https://github.com/login/device",
            "expires_at": started["expires_at"]
        })
    );
    loop {
        let out = tokio::time::timeout(Duration::from_secs(10), apps.recv())
            .await
            .expect("the sign-in finishes")
            .unwrap();
        if let Outbound::All(HubToApp::GithubAuth { auth }) = &*out
            && !matches!(auth, GithubSignIn::Waiting { .. })
        {
            assert_eq!(
                auth,
                &GithubSignIn::SignedIn {
                    login: "octocat".into()
                }
            );
            break;
        }
    }

    let t = stored(&hub).await;
    assert_eq!(t.access_token, "ghu_1");
    assert_eq!(t.refresh_token.as_deref(), Some("ghr_1"));
    let expires = t.expires_at.unwrap() - before;
    assert!(
        (28_800_000..28_800_000 + 60_000).contains(&expires),
        "{expires}"
    );
    let refresh_expires = t.refresh_expires_at.unwrap() - before;
    assert!(
        (15_897_600_000..15_897_600_000 + 60_000).contains(&refresh_expires),
        "{refresh_expires}"
    );
    let polls = fake.lock().unwrap().polls.clone();
    assert_eq!(polls.len(), 3);
    for p in &polls {
        assert_eq!(
            p.get("grant_type").map(String::as_str),
            Some("urn:ietf:params:oauth:grant-type:device_code")
        );
        assert_eq!(p.get("device_code").map(String::as_str), Some("dev-1"));
        assert!(!p.contains_key("client_secret"));
    }
    assert_eq!(
        github_auth::current(&hub).await.map(|t| t.access_token),
        Some("ghu_1".into())
    );
    let listed = corra_hub::calls::exec_call(&hub, AppCall::ListSecrets)
        .await
        .unwrap();
    assert!(
        !listed
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n == corra_hub::keys::GITHUB_SIGN_IN)
    );
}

#[tokio::test]
async fn a_denied_sign_in_shows_why_and_stores_nothing() {
    let (_dir, hub, fake) = rig().await;
    fake.lock().unwrap().pending_answers = vec![json!({ "error": "access_denied" })];
    let mut apps = hub.subscribe();
    corra_hub::calls::exec_call(&hub, AppCall::GithubSignIn)
        .await
        .unwrap();
    loop {
        let out = tokio::time::timeout(Duration::from_secs(10), apps.recv())
            .await
            .unwrap()
            .unwrap();
        if let Outbound::All(HubToApp::GithubAuth { auth }) = &*out
            && let GithubSignIn::SignedOut { error } = auth
        {
            assert_eq!(error.as_deref(), Some("Sign-in was cancelled on GitHub."));
            break;
        }
    }
    assert!(github_auth::stored(&hub).await.is_none());
}

#[tokio::test]
async fn concurrent_callers_spend_the_refresh_token_once_and_rotate_both_tokens() {
    let (_dir, hub, fake) = rig().await;
    store(&hub, &fake, 60_000, 86_400_000).await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let entered = {
        let mut f = fake.lock().unwrap();
        f.gate = Some(gate.clone());
        f.entered.clone()
    };

    let calls: Vec<_> = (0..6)
        .map(|_| {
            let hub = hub.clone();
            tokio::spawn(async move { github_auth::token(&hub).await.unwrap() })
        })
        .collect();
    entered.notified().await;
    gate.add_permits(6);
    for c in calls {
        assert_eq!(c.await.unwrap(), "ghu_2");
    }

    {
        let f = fake.lock().unwrap();
        assert_eq!(f.refreshes.len(), 1);
        let r = &f.refreshes[0];
        assert_eq!(r.get("client_id").map(String::as_str), Some("test-client"));
        assert_eq!(r.get("refresh_token").map(String::as_str), Some("ghr_1"));
        assert!(!r.contains_key("client_secret"));
    }
    let t = stored(&hub).await;
    assert_eq!(t.access_token, "ghu_2");
    assert_eq!(t.refresh_token.as_deref(), Some("ghr_2"));
    assert!(t.expires_at.unwrap() > now_ms() + 28_000_000);
    assert!(!t.needs_sign_in);
}

#[tokio::test]
async fn a_token_far_from_expiry_is_used_without_refreshing() {
    let (_dir, hub, fake) = rig().await;
    store(&hub, &fake, 3_600_000, 86_400_000).await;
    assert_eq!(github_auth::token(&hub).await.unwrap(), "ghu_1");
    assert!(fake.lock().unwrap().refreshes.is_empty());
}

#[tokio::test]
async fn an_expired_refresh_token_asks_to_sign_in_again() {
    let (_dir, hub, fake) = rig().await;
    store(&hub, &fake, 60_000, -1).await;
    let err = github_auth::token(&hub).await.unwrap_err().to_string();
    assert!(err.contains("sign in again"), "{err}");
    assert!(fake.lock().unwrap().refreshes.is_empty());
    assert_eq!(
        github_auth::status(&hub).await,
        GithubSignIn::Expired {
            login: "octocat".into()
        }
    );
    assert_eq!(github_auth::current(&hub).await, None);
}

#[tokio::test]
async fn a_rejected_refresh_token_asks_to_sign_in_again() {
    let (_dir, hub, fake) = rig().await;
    store(&hub, &fake, 60_000, 86_400_000).await;
    fake.lock().unwrap().refresh = "ghr_other".into();

    let err = github_auth::token(&hub).await.unwrap_err().to_string();
    assert!(err.contains("sign in again"), "{err}");
    assert_eq!(fake.lock().unwrap().refreshes.len(), 1);
    assert_eq!(
        github_auth::status(&hub).await,
        GithubSignIn::Expired {
            login: "octocat".into()
        }
    );
    assert_eq!(github_auth::current(&hub).await, None);
}

#[tokio::test]
async fn a_revoked_sign_in_that_never_expires_asks_to_sign_in_again() {
    let (_dir, hub, fake) = rig().await;
    hub.secrets()
        .set(
            corra_hub::keys::GITHUB_SIGN_IN,
            &serde_json::to_string(&Tokens {
                access_token: "ghu_revoked".into(),
                expires_at: None,
                refresh_token: None,
                refresh_expires_at: None,
                login: "octocat".into(),
                needs_sign_in: false,
            })
            .unwrap(),
        )
        .await
        .unwrap();
    fake.lock().unwrap().access = "ghu_current".into();
    let p = hub
        .create_project(NewProject {
            name: "web".into(),
            repos: vec!["octocat/web".into()],
            provider: Some("modal".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let t = thread_on(&hub, p.id).await;

    let refused = tokio::time::timeout(
        Duration::from_secs(10),
        corra_hub::tools::call(
            &hub,
            t.machine.unwrap(),
            t.id,
            "turn",
            "github.repo.create",
            json!({ "name": "api" }),
        ),
    )
    .await
    .expect("no approval is asked")
    .unwrap_err()
    .to_string();

    assert!(refused.contains("sign in again"), "{refused}");
    assert!(fake.lock().unwrap().created.is_empty());
    assert!(fake.lock().unwrap().refreshes.is_empty());
    assert_eq!(
        github_auth::status(&hub).await,
        GithubSignIn::Expired {
            login: "octocat".into()
        }
    );
    assert_eq!(github_auth::current(&hub).await, None);
}

fn auth_published(apps: &mut tokio::sync::broadcast::Receiver<Arc<Outbound>>) -> Vec<GithubSignIn> {
    let mut seen = vec![];
    while let Ok(m) = apps.try_recv() {
        if let Outbound::All(HubToApp::GithubAuth { auth }) = &*m {
            seen.push(auth.clone());
        }
    }
    seen
}

#[tokio::test]
async fn disconnecting_while_a_refresh_is_in_flight_stays_signed_out() {
    let (_dir, hub, fake) = rig().await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let entered = {
        let mut f = fake.lock().unwrap();
        f.gate = Some(gate.clone());
        f.entered.clone()
    };
    store(&hub, &fake, 60_000, 86_400_000).await;
    let refreshing = tokio::spawn({
        let hub = hub.clone();
        async move { github_auth::token(&hub).await }
    });
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("the refresh never reached GitHub");

    github_auth::sign_out(&hub).await.unwrap();
    gate.add_permits(1);
    let answer = refreshing.await.unwrap();

    assert!(answer.is_err(), "{answer:?}");
    assert_eq!(fake.lock().unwrap().refreshes.len(), 1);
    assert!(
        github_auth::stored(&hub).await.is_none(),
        "the refresh signed the hub back in"
    );
    assert_eq!(
        github_auth::status(&hub).await,
        GithubSignIn::SignedOut { error: None }
    );
    assert_eq!(github_auth::current(&hub).await, None);
}

#[tokio::test]
async fn a_refresh_github_refuses_for_good_asks_to_sign_in_again() {
    for error in [
        "incorrect_client_credentials",
        "invalid_grant",
        "unauthorized_client",
        "unsupported_grant_type",
    ] {
        let (_dir, hub, fake) = rig().await;
        store(&hub, &fake, 60_000, 86_400_000).await;
        fake.lock().unwrap().refusal = Some((
            StatusCode::OK,
            json!({ "error": error, "error_description": "no" }).to_string(),
        ));
        let mut apps = hub.subscribe();

        let err = github_auth::token(&hub).await.unwrap_err().to_string();
        assert!(err.contains("sign in again"), "{error}: {err}");
        let expired = GithubSignIn::Expired {
            login: "octocat".into(),
        };
        assert_eq!(github_auth::status(&hub).await, expired, "{error}");
        assert_eq!(auth_published(&mut apps), [expired], "{error}");
        assert_eq!(github_auth::current(&hub).await, None, "{error}");
    }
}

#[tokio::test]
async fn a_refresh_that_fails_for_now_keeps_the_sign_in_until_the_token_expires() {
    let (_dir, hub, fake) = rig().await;
    store(&hub, &fake, 60_000, 86_400_000).await;
    for (status, body) in [
        (
            StatusCode::BAD_GATEWAY,
            "<html>bad gateway</html>".to_string(),
        ),
        (
            StatusCode::OK,
            json!({ "error": "temporarily_unavailable" }).to_string(),
        ),
    ] {
        fake.lock().unwrap().refusal = Some((status, body));
        assert_eq!(github_auth::token(&hub).await.unwrap(), "ghu_1");
        assert_eq!(
            github_auth::status(&hub).await,
            GithubSignIn::SignedIn {
                login: "octocat".into()
            }
        );
    }

    let mut t = stored(&hub).await;
    t.expires_at = Some(now_ms() - 1_000);
    hub.secrets()
        .set(
            corra_hub::keys::GITHUB_SIGN_IN,
            &serde_json::to_string(&t).unwrap(),
        )
        .await
        .unwrap();
    let mut apps = hub.subscribe();
    github_auth::keep_fresh(&hub).await;
    let expired = GithubSignIn::Expired {
        login: "octocat".into(),
    };
    assert_eq!(github_auth::status(&hub).await, expired);
    assert_eq!(auth_published(&mut apps), [expired]);
    assert_eq!(github_auth::current(&hub).await, None);
    assert!(!stored(&hub).await.needs_sign_in);

    fake.lock().unwrap().refusal = None;
    github_auth::keep_fresh(&hub).await;
    let signed_in = GithubSignIn::SignedIn {
        login: "octocat".into(),
    };
    assert_eq!(github_auth::status(&hub).await, signed_in);
    assert_eq!(auth_published(&mut apps), [signed_in]);
    assert_eq!(
        github_auth::current(&hub).await.map(|t| t.access_token),
        Some("ghu_2".into())
    );
}

async fn thread_on(hub: &HubRef, project: ProjectId) -> Thread {
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: "m".into(),
            provider: "modal".into(),
            kind: Some("vm".into()),
            status: MachineStatus::Connected,
            project: Some(project),
            size: "4x8".into(),
            disk_gb: None,
            token_hash: "h".into(),
            provider_ref: None,
        })
        .await
        .unwrap();
    let now = now_ms();
    let t = Thread {
        id: new_id(),
        project,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(m.id),
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Running,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: now,
        updated_at: now,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    t
}

#[tokio::test]
async fn a_normal_project_creates_a_repo_without_asking_and_gets_it_attached() {
    let (_dir, hub, fake) = rig().await;
    store(&hub, &fake, 3_600_000, 86_400_000).await;
    fake.lock().unwrap().access = "ghu_revoked".into();
    fake.lock().unwrap().refresh = "ghr_1".into();
    let p = hub
        .create_project(NewProject {
            name: "web".into(),
            repos: vec!["octocat/web".into()],
            provider: Some("modal".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let t = thread_on(&hub, p.id).await;
    let machine = t.machine.unwrap();
    assert!(
        corra_hub::tools::defs_for(&hub, &p)
            .await
            .iter()
            .any(|d| d.action == "github.repo.create")
    );

    let made = tokio::time::timeout(
        Duration::from_secs(10),
        corra_hub::tools::call(
            &hub,
            machine,
            t.id,
            "turn",
            "github.repo.create",
            json!({ "name": "api", "description": "The API" }),
        ),
    )
    .await
    .expect("no approval is asked")
    .unwrap();

    assert_eq!(made["repo"], "octocat/api");
    assert_eq!(made["private"], true);
    assert_eq!(fake.lock().unwrap().refreshes.len(), 1);
    assert_eq!(
        fake.lock().unwrap().created,
        vec![(
            "octocat".to_string(),
            json!({ "name": "api", "private": true, "description": "The API" })
        )]
    );
    let repos = hub.db().project(p.id).await.unwrap().unwrap().repos;
    assert_eq!(
        repos,
        vec![
            Repo {
                name: "web".into(),
                github: Some("octocat/web".into())
            },
            Repo {
                name: "api".into(),
                github: Some("octocat/api".into())
            },
        ]
    );
}

#[tokio::test]
async fn a_repo_in_an_org_can_be_public_and_a_taken_name_is_refused_before_github() {
    let (_dir, hub, fake) = rig().await;
    store(&hub, &fake, 3_600_000, 86_400_000).await;
    let p = hub
        .create_project(NewProject {
            name: "web".into(),
            repos: vec!["octocat/web".into()],
            provider: Some("modal".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let t = thread_on(&hub, p.id).await;
    let machine = t.machine.unwrap();

    let taken = corra_hub::tools::call(
        &hub,
        machine,
        t.id,
        "turn",
        "github.repo.create",
        json!({ "name": "web" }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(taken.contains("already has a repo called web"), "{taken}");

    let made = corra_hub::tools::call(
        &hub,
        machine,
        t.id,
        "turn",
        "github.repo.create",
        json!({ "name": "site", "org": "acme", "private": false }),
    )
    .await
    .unwrap();
    assert_eq!(made["repo"], "acme/site");
    assert_eq!(
        fake.lock().unwrap().created,
        vec![(
            "acme".to_string(),
            json!({ "name": "site", "private": false })
        )]
    );
}

async fn machine(
    hub: &HubRef,
    name: &str,
    provider: &str,
    project: Option<ProjectId>,
) -> MachineId {
    hub.db()
        .insert_machine(NewMachine {
            name: name.into(),
            provider: provider.into(),
            kind: None,
            status: MachineStatus::Connected,
            project,
            size: "4x8".into(),
            disk_gb: None,
            token_hash: format!("{name}-hash"),
            provider_ref: None,
        })
        .await
        .unwrap()
        .id
}

async fn idle_thread(hub: &HubRef, project: ProjectId, name: &str) -> Thread {
    let m = machine(hub, name, "modal", Some(project)).await;
    let t = thread_on_machine(project, m);
    hub.db().insert_thread(&t).await.unwrap();
    t
}

async fn ops_and_web(hub: &HubRef) -> (Project, Project) {
    let new = |name: &str, trusted: bool| NewProject {
        name: name.into(),
        provider: Some("modal".into()),
        trusted,
        ..Default::default()
    };
    (
        hub.create_project(new("ops", true)).await.unwrap(),
        hub.create_project(new("web", false)).await.unwrap(),
    )
}

async fn settle(hub: &HubRef, t: &Thread, settled: bool) {
    hub.change_thread(
        t.id,
        corra_hub::hub::ThreadChange {
            settled: Some(settled),
            ..Default::default()
        },
    )
    .await
    .unwrap();
}

fn thread_on_machine(project: ProjectId, machine: MachineId) -> Thread {
    let now = now_ms();
    Thread {
        id: new_id(),
        project,
        title: "t".into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: None,
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: now,
        updated_at: now,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    }
}

async fn runner(hub: &HubRef, t: &Thread) -> tokio::sync::mpsc::UnboundedReceiver<HubMsg> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    hub.attach_runner(t.machine.unwrap(), tx, std::collections::HashSet::new())
        .await;
    rx
}

async fn until_prompt(
    hub: &HubRef,
    t: &Thread,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<HubMsg>,
) -> (Vec<String>, StartSpec) {
    let mut github = vec![];
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("the prompt arrives")
            .unwrap();
        if let HubMsg::Github { sign_in } = msg {
            github.push(held(sign_in));
        } else if let HubMsg::Prompt { spec, .. } = msg {
            return (github, *spec);
        } else if let HubMsg::Request { id, body } = msg {
            let answer = if matches!(body, RunnerRequest::Title { .. }) {
                json!({ "title": "" })
            } else {
                json!({ "ok": true, "log": "" })
            };
            hub.resolve_pending(t.machine.unwrap(), id, Ok(answer));
        }
    }
}

fn held(sign_in: GhSignIn) -> String {
    match sign_in {
        GhSignIn::Given(a) => format!("{} {}", a.login, a.token),
        GhSignIn::Withheld { why } if why.contains("also runs threads") => "shared".into(),
        GhSignIn::Withheld { why } if why.contains("no open manager thread") => "none".into(),
        GhSignIn::Withheld { why } if why.contains("isn't signed in") => "signed out".into(),
        GhSignIn::Withheld { why } => why,
    }
}

fn github_sent(rx: &mut tokio::sync::mpsc::UnboundedReceiver<HubMsg>) -> Vec<String> {
    let mut seen = vec![];
    while let Ok(m) = rx.try_recv() {
        if let HubMsg::Github { sign_in } = m {
            seen.push(held(sign_in));
        }
    }
    seen
}

#[tokio::test]
async fn a_machine_holds_the_github_sign_in_only_while_its_open_threads_are_all_managers() {
    let (_dir, hub, fake) = rig().await;
    store(&hub, &fake, 60_000, 86_400_000).await;
    let (ops, web) = ops_and_web(&hub).await;
    let laptop = machine(&hub, "laptop", EXISTING_PROVIDER, None).await;
    let manager = thread_on_machine(ops.id, laptop);
    let neighbour = thread_on_machine(web.id, laptop);
    for t in [&manager, &neighbour] {
        hub.db().insert_thread(t).await.unwrap();
    }
    let elsewhere = idle_thread(&hub, web.id, "web-m").await;
    let mut shared = runner(&hub, &manager).await;
    let mut other = runner(&hub, &elsewhere).await;

    hub.send(
        manager.id,
        vec![InputPart::Text { text: "hi".into() }],
        None,
        false,
    )
    .await
    .unwrap();
    let (github, spec) = until_prompt(&hub, &manager, &mut shared).await;
    assert!(spec.github_sign_in);
    assert!(github.is_empty(), "a normal thread is open on the machine");
    assert!(!hub.holds_github(manager.machine.unwrap()).await.unwrap());

    settle(&hub, &neighbour, true).await;
    assert_eq!(github_sent(&mut shared), ["octocat ghu_1"]);
    assert_eq!(github_auth::token(&hub).await.unwrap(), "ghu_2");
    assert_eq!(github_sent(&mut shared), ["octocat ghu_2"]);

    settle(&hub, &neighbour, false).await;
    assert_eq!(github_sent(&mut shared), ["shared"]);
    settle(&hub, &neighbour, true).await;
    assert_eq!(github_sent(&mut shared), ["octocat ghu_2"]);
    settle(&hub, &manager, true).await;
    assert_eq!(github_sent(&mut shared), ["none"]);
    settle(&hub, &manager, false).await;
    assert_eq!(github_sent(&mut shared), ["octocat ghu_2"]);
    corra_hub::calls::exec_call(&hub, AppCall::GithubSignOut)
        .await
        .unwrap();
    assert_eq!(github_sent(&mut shared), ["signed out"]);

    hub.change_project(
        ops.id,
        corra_hub::hub::ProjectChange {
            trusted: Some(false),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(github_sent(&mut shared), ["none"]);
    assert!(
        github_sent(&mut other).iter().all(|h| h == "none"),
        "a machine with no manager thread never gets the sign-in"
    );
}

#[tokio::test]
async fn a_settled_thread_mid_turn_keeps_the_github_sign_in_away() {
    let (_dir, hub, fake) = rig().await;
    store(&hub, &fake, 60_000, 86_400_000).await;
    let (ops, web) = ops_and_web(&hub).await;
    let laptop = machine(&hub, "laptop", EXISTING_PROVIDER, None).await;
    let manager = thread_on_machine(ops.id, laptop);
    let mut busy = thread_on_machine(web.id, laptop);
    busy.status = ThreadStatus::Running;
    for t in [&manager, &busy] {
        hub.db().insert_thread(t).await.unwrap();
    }
    let mut rx = runner(&hub, &manager).await;

    settle(&hub, &busy, true).await;
    assert!(github_sent(&mut rx).is_empty());
    assert!(
        !hub.holds_github(laptop).await.unwrap(),
        "its turn still runs"
    );

    hub.append(
        busy.id,
        None,
        now_ms(),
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
    )
    .await
    .unwrap();
    let given = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(HubMsg::Github { sign_in }) = rx.recv().await {
                return held(sign_in);
            }
        }
    })
    .await
    .expect("the sign-in arrives once the turn ends");
    assert_eq!(given, "octocat ghu_1");
}
