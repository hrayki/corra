use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use corra_hub::chatgpt::{self, CLIENT_ID, Record};
use corra_hub::db::{Db, NewMachine};
use corra_hub::hub::{Hub, HubRef};
use corra_hub::providers::Providers;
use corra_hub::secrets::Secrets;
use corra_hub::usage;
use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use serde_json::{Value, json};

#[derive(Clone)]
struct UsageCall {
    authorization: String,
    account: String,
}

struct StandIn {
    base: String,
    email: String,
    subject: String,
    account_id: String,
    plan_type: String,
    approved: bool,
    expires_secs: i64,
    polls: Vec<Value>,
    exchanges: Vec<HashMap<String, String>>,
    refreshes: Vec<HashMap<String, String>>,
    access_jwt: String,
    refresh: String,
    rotated: u32,
    refusal: Option<(u16, String)>,
    hold: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    exchange_hold: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    exchange_fail_once: bool,
    usage_body: Value,
    usage_calls: Vec<UsageCall>,
    usage_reject_first: bool,
}

type Shared = Arc<Mutex<StandIn>>;

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn jwt(s: &StandIn) -> String {
    let head = b64(&serde_json::to_vec(&json!({ "alg": "none", "typ": "JWT" })).unwrap());
    let body = b64(&serde_json::to_vec(&json!({
        "sub": s.subject,
        "email": s.email,
        "exp": now_ms() / 1000 + 3600,
        "https://api.openai.com/auth": {
            "chatgpt_account_id": s.account_id,
            "chatgpt_plan_type": s.plan_type,
        },
    }))
    .unwrap());
    format!("{head}.{body}.sig{}", s.rotated)
}

fn token_response(s: &StandIn) -> Response {
    Json(json!({
        "access_token": s.access_jwt,
        "refresh_token": s.refresh,
        "id_token": s.access_jwt,
        "token_type": "Bearer",
        "expires_in": 3600,
    }))
    .into_response()
}

async fn usercode(State(s): State<Shared>) -> Json<Value> {
    let s = s.lock().unwrap();
    Json(json!({
        "device_auth_id": "dev-1",
        "user_code": "CTCE-JGGE4",
        "interval": 0,
        "expires_at": now_ms() / 1000 + s.expires_secs,
    }))
}

async fn device_token(State(s): State<Shared>, Json(body): Json<Value>) -> Response {
    let approved = {
        let mut s = s.lock().unwrap();
        s.polls.push(body);
        s.approved
    };
    if approved {
        Json(json!({ "authorization_code": "code-1", "code_verifier": "verifier-1" }))
            .into_response()
    } else {
        (StatusCode::FORBIDDEN, Json(json!({}))).into_response()
    }
}

async fn token(State(s): State<Shared>, Form(f): Form<HashMap<String, String>>) -> Response {
    let get = |k: &str| f.get(k).cloned().unwrap_or_default();
    if get("grant_type") == "authorization_code" {
        let hold = s.lock().unwrap().exchange_hold.take();
        if let Some((arrived, gate)) = hold {
            arrived.notify_one();
            gate.notified().await;
        }
        let mut held = s.lock().unwrap();
        if held.exchange_fail_once {
            held.exchange_fail_once = false;
            held.exchanges.push(f.clone());
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "server_error" })),
            )
                .into_response();
        }
    }
    if get("grant_type") == "refresh_token" {
        let hold = s.lock().unwrap().hold.take();
        if let Some((arrived, gate)) = hold {
            arrived.notify_one();
            gate.notified().await;
        }
        let mut s = s.lock().unwrap();
        s.refreshes.push(f.clone());
        if let Some((status, body)) = s.refusal.clone() {
            return (StatusCode::from_u16(status).unwrap(), body).into_response();
        }
        if get("refresh_token") != s.refresh
            || get("client_id") != CLIENT_ID
            || get("scope") != "openid profile email"
        {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_grant" })),
            )
                .into_response();
        }
        s.rotated += 1;
        s.access_jwt = jwt(&s);
        s.refresh = format!("rt-{}", s.rotated + 1);
        return token_response(&s);
    }
    let mut s = s.lock().unwrap();
    s.exchanges.push(f.clone());
    let redirect = format!("{}/deviceauth/callback", s.base.trim_end_matches('/'));
    if get("grant_type") != "authorization_code"
        || get("code") != "code-1"
        || get("code_verifier") != "verifier-1"
        || get("client_id") != CLIENT_ID
        || get("redirect_uri") != redirect
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_grant" })),
        )
            .into_response();
    }
    s.rotated = 1;
    s.access_jwt = jwt(&s);
    s.refresh = "rt-1".into();
    token_response(&s)
}

async fn usage(State(s): State<Shared>, headers: HeaderMap) -> Response {
    let mut s = s.lock().unwrap();
    s.usage_calls.push(UsageCall {
        authorization: headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .into(),
        account: headers
            .get("chatgpt-account-id")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .into(),
    });
    if s.usage_reject_first && s.usage_calls.len() == 1 {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response();
    }
    let body = s.usage_body.clone();
    Json(body).into_response()
}

fn default_usage(reset: i64) -> Value {
    json!({
        "plan_type": "plus",
        "rate_limit": {
            "allowed": true,
            "limit_reached": false,
            "primary_window": { "used_percent": 12.5, "limit_window_seconds": 18000, "reset_at": reset },
            "secondary_window": { "used_percent": 40, "limit_window_seconds": 604800, "reset_at": reset + 604800 }
        }
    })
}

async fn rig() -> (tempfile::TempDir, HubRef, Shared) {
    tokio::time::pause();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let reset = now_ms() / 1000 + 3600;
    let fake: Shared = Arc::new(Mutex::new(StandIn {
        base: base.clone(),
        email: "me@example.com".into(),
        subject: "user-1".into(),
        account_id: "acct-1".into(),
        plan_type: "plus".into(),
        approved: false,
        expires_secs: 900,
        polls: vec![],
        exchanges: vec![],
        refreshes: vec![],
        access_jwt: String::new(),
        refresh: String::new(),
        rotated: 0,
        refusal: None,
        hold: None,
        exchange_hold: None,
        exchange_fail_once: false,
        usage_body: default_usage(reset),
        usage_calls: vec![],
        usage_reject_first: false,
    }));
    let app = Router::new()
        .route("/api/accounts/deviceauth/usercode", post(usercode))
        .route("/api/accounts/deviceauth/token", post(device_token))
        .route("/oauth/token", post(token))
        .route("/wham/usage", get(usage))
        .with_state(fake.clone());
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
    corra_hub::lifecycle::on_chatgpt_login(Arc::downgrade(&hub));
    hub.point_chatgpt_at(&base, &base);
    (dir, hub, fake)
}

async fn wait_for(mut check: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !check() {
        if std::time::Instant::now() > deadline {
            return false;
        }
        tokio::time::advance(Duration::from_millis(1)).await;
    }
    true
}

async fn signed_in(hub: &HubRef, fake: &Shared) {
    fake.lock().unwrap().approved = true;
    let started = hub.chatgpt().start().await.unwrap();
    assert!(
        matches!(started, ChatgptSignIn::Waiting { .. }),
        "{started:?}"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut done = hub.chatgpt().status().await;
    while !matches!(done, ChatgptSignIn::SignedIn { .. }) && std::time::Instant::now() < deadline {
        tokio::time::advance(Duration::from_millis(1)).await;
        done = hub.chatgpt().status().await;
    }
    assert_eq!(
        done,
        ChatgptSignIn::SignedIn {
            email: "me@example.com".into(),
            plan: Some("plus".into()),
        }
    );
}

async fn wait_codex_usage(hub: &HubRef) -> AgentUsage {
    for _ in 0..2000 {
        if let Some(u) = usage::load(hub, AgentKind::Codex, now_ms()).await
            && u.windows.iter().any(|w| w.key == "codex.primary")
        {
            return u;
        }
        tokio::time::advance(Duration::from_millis(50)).await;
    }
    panic!("Codex usage never loaded");
}

async fn record(hub: &HubRef) -> Record {
    hub.chatgpt().stored().await.expect("the sign-in is stored")
}

async fn machine(hub: &HubRef, provider: &str) -> MachineId {
    hub.db()
        .insert_machine(NewMachine {
            name: format!("{provider}-box"),
            provider: provider.into(),
            project: None,
            size: String::new(),
            disk_gb: None,
            token_hash: new_id().to_string(),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap()
        .id
}

async fn age(hub: &HubRef, expires_in_ms: i64) {
    let mut r = record(hub).await;
    r.tokens.as_mut().unwrap().expires_at = now_ms() + expires_in_ms;
    hub.secrets()
        .set(
            corra_hub::keys::CHATGPT_SIGN_IN,
            &serde_json::to_string(&r).unwrap(),
        )
        .await
        .unwrap();
}

fn held(fake: &Shared) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
    let arrived = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    fake.lock().unwrap().hold = Some((arrived.clone(), gate.clone()));
    (arrived, gate)
}

fn held_exchange(fake: &Shared) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
    let arrived = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    fake.lock().unwrap().exchange_hold = Some((arrived.clone(), gate.clone()));
    (arrived, gate)
}

#[tokio::test]
async fn device_code_sign_in_polls_shows_the_code_and_hands_machines_the_token() {
    let (_dir, hub, fake) = rig().await;
    assert_eq!(
        hub.chatgpt().status().await,
        ChatgptSignIn::SignedOut { error: None }
    );
    let base = fake.lock().unwrap().base.clone();
    let waiting = hub.chatgpt().start().await.unwrap();
    assert_eq!(
        waiting,
        ChatgptSignIn::Waiting {
            url: format!("{base}/codex/device"),
            code: "CTCE-JGGE4".into(),
            expires_at: waiting_expires(&waiting),
            error: None,
        }
    );
    assert!(waiting_expires(&waiting) > now_ms());
    let polled = wait_for(|| !fake.lock().unwrap().polls.is_empty()).await;
    assert!(polled, "the hub polls the device token endpoint");
    assert_eq!(
        fake.lock().unwrap().polls[0]["device_auth_id"],
        json!("dev-1")
    );
    assert_eq!(
        fake.lock().unwrap().polls[0]["user_code"],
        json!("CTCE-JGGE4")
    );

    hub.chatgpt().cancel().await;
    assert_eq!(
        hub.chatgpt().status().await,
        ChatgptSignIn::SignedOut { error: None }
    );
    let stopped = fake.lock().unwrap().polls.len();
    tokio::time::advance(Duration::from_millis(250)).await;
    assert_eq!(
        fake.lock().unwrap().polls.len(),
        stopped,
        "cancel stops polling"
    );

    signed_in(&hub, &fake).await;
    let r = record(&hub).await;
    assert_eq!(r.email.as_deref(), Some("me@example.com"));
    assert_eq!(r.subject.as_deref(), Some("user-1"));
    assert_eq!(r.account_id.as_deref(), Some("acct-1"));
    assert_eq!(r.plan_type.as_deref(), Some("plus"));
    assert!(hub.chatgpt().usable().await);
    assert_eq!(
        hub.chatgpt().account_part().await.as_deref(),
        Some("acct-1")
    );

    let exchange = fake.lock().unwrap().exchanges.last().cloned().unwrap();
    assert_eq!(exchange["grant_type"], "authorization_code");
    assert_eq!(exchange["code"], "code-1");
    assert_eq!(exchange["code_verifier"], "verifier-1");
    assert_eq!(exchange["client_id"], CLIENT_ID);
    assert_eq!(
        exchange["redirect_uri"],
        format!("{base}/deviceauth/callback")
    );
    assert!(!exchange.contains_key("client_secret"));

    let cloud = machine(&hub, "modal").await;
    let laptop = machine(&hub, EXISTING_PROVIDER).await;
    assert_eq!(
        hub.agent_env_for_machine(AgentKind::Codex, cloud)
            .await
            .unwrap(),
        [("CORRA_CHATGPT_AUTH".to_string(), "1".to_string())]
    );
    assert!(
        hub.agent_env_for_machine(AgentKind::Codex, laptop)
            .await
            .unwrap()
            .is_empty()
    );

    token_answers(&hub, &fake, cloud, laptop).await;
}

async fn token_answers(hub: &HubRef, fake: &Shared, cloud: MachineId, laptop: MachineId) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    for (id, m, agent) in [
        (1, cloud, AgentKind::Codex),
        (2, laptop, AgentKind::Codex),
        (3, cloud, AgentKind::Claude),
    ] {
        corra_hub::calls::from_runner(
            hub,
            m,
            &tx,
            RunnerMsg::AgentToken {
                id,
                agent,
                force_refresh: false,
                account: None,
            },
        )
        .await
        .unwrap();
    }
    let mut answers: HashMap<u64, HubMsg> = HashMap::new();
    for _ in 0..3 {
        let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let HubMsg::AgentToken { id, .. } = msg else {
            panic!("only token answers come back")
        };
        answers.insert(id, msg);
    }
    let HubMsg::AgentToken {
        token,
        account_id,
        plan_type,
        error,
        ..
    } = &answers[&1]
    else {
        unreachable!()
    };
    assert!(error.is_none());
    assert_eq!(account_id.as_deref(), Some("acct-1"));
    assert_eq!(plan_type.as_deref(), Some("plus"));
    assert_eq!(
        token.as_deref(),
        Some(fake.lock().unwrap().access_jwt.as_str())
    );
    assert!(
        !token.as_ref().unwrap().contains("rt-")
            && !record(hub)
                .await
                .tokens
                .unwrap()
                .access_token
                .contains("rt-")
    );
    assert!(
        matches!(&answers[&2], HubMsg::AgentToken { error: Some(e), .. } if e.contains("its own agent logins"))
    );
    assert!(
        matches!(&answers[&3], HubMsg::AgentToken { error: Some(e), .. } if e.contains("no sign-in on the hub"))
    );

    hub.set_machine_prefs(
        laptop,
        corra_hub::hub::MachinePrefs {
            use_hub_logins: true,
            apply_setup: false,
        },
    )
    .await
    .unwrap();
    let creds = hub
        .agent_token(laptop, AgentKind::Codex, false, None)
        .await
        .unwrap();
    assert_eq!(creds.token, fake.lock().unwrap().access_jwt);
    assert_eq!(creds.account_id.as_deref(), Some("acct-1"));
    assert_eq!(creds.plan_type.as_deref(), Some("plus"));
}

fn waiting_expires(status: &ChatgptSignIn) -> i64 {
    match status {
        ChatgptSignIn::Waiting { expires_at, .. } => *expires_at,
        ChatgptSignIn::SignedOut { .. }
        | ChatgptSignIn::SignedIn { .. }
        | ChatgptSignIn::Ended { .. } => {
            panic!("not waiting: {status:?}")
        }
    }
}

#[tokio::test]
async fn a_new_start_cancels_the_old_poll_and_an_expired_code_stops() {
    let (_dir, hub, fake) = rig().await;
    fake.lock().unwrap().expires_secs = -10;
    let _started = hub.chatgpt().start().await.unwrap();
    let mut expired = String::new();
    for _ in 0..2000 {
        if let ChatgptSignIn::SignedOut { error: Some(e) } = hub.chatgpt().status().await
            && e.contains("expired")
        {
            expired = e;
            break;
        }
        tokio::time::advance(Duration::from_millis(25)).await;
    }
    assert!(expired.contains("expired"));

    fake.lock().unwrap().expires_secs = 900;
    let first = hub.chatgpt().start().await.unwrap();
    assert!(matches!(first, ChatgptSignIn::Waiting { .. }));
    let second = hub.chatgpt().start().await.unwrap();
    assert!(matches!(second, ChatgptSignIn::Waiting { .. }));
    hub.chatgpt().cancel().await;
    assert_eq!(
        hub.chatgpt().status().await,
        ChatgptSignIn::SignedOut { error: None }
    );
}

#[tokio::test]
async fn one_refresh_at_a_time_and_force_refresh_refreshes_again() {
    let (_dir, hub, fake) = rig().await;
    signed_in(&hub, &fake).await;
    let chatgpt = hub.chatgpt();
    age(&hub, 60 * 1000).await;
    let (arrived, gate) = held(&fake);
    let calls: Vec<_> = (0..4)
        .map(|_| {
            let c = hub.chatgpt();
            tokio::spawn(async move { c.credentials(false).await })
        })
        .collect();
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("a refresh reaches OpenAI");
    let blocked =
        tokio::time::timeout(Duration::from_millis(200), hub.chatgpt().credentials(false)).await;
    assert!(
        blocked.is_err(),
        "concurrent refreshes queue on the writing lock"
    );
    gate.notify_one();
    let mut got = vec![];
    for c in calls {
        got.push(c.await.unwrap().unwrap().access_token);
    }
    assert!(got.iter().all(|t| t == &got[0]), "{got:?}");
    assert_eq!(fake.lock().unwrap().refreshes.len(), 1);
    assert_eq!(
        fake.lock().unwrap().refreshes[0]["scope"],
        "openid profile email"
    );
    assert_eq!(fake.lock().unwrap().refreshes[0]["client_id"], CLIENT_ID);

    tokio::time::advance(Duration::from_secs(11)).await;
    let forced = chatgpt.credentials(true).await.unwrap();
    assert_ne!(forced.access_token, got[0]);
    assert_eq!(forced.account_id.as_deref(), Some("acct-1"));
    assert_eq!(forced.plan_type.as_deref(), Some("plus"));
    assert_eq!(fake.lock().unwrap().refreshes.len(), 2);
    assert!(
        record(&hub)
            .await
            .tokens
            .unwrap()
            .refresh_token
            .contains("rt-")
    );
}

#[tokio::test]
async fn a_dead_refresh_token_ends_the_sign_in_and_codex_falls_back_to_later_logins() {
    let (_dir, hub, fake) = rig().await;
    let cloud = machine(&hub, "modal").await;
    for body in [
        json!({ "error": "invalid_grant" }).to_string(),
        json!({ "error": { "code": "refresh_token_expired", "message": "expired" } }).to_string(),
        json!({ "code": "token_expired" }).to_string(),
    ] {
        signed_in(&hub, &fake).await;
        hub.set_credential("codex.access_token", "codex-token-1")
            .await
            .unwrap();
        age(&hub, -1000).await;
        let refreshes_before = fake.lock().unwrap().refreshes.len();
        fake.lock().unwrap().refusal = Some((400, body.clone()));
        let e = hub.chatgpt().credentials(false).await.unwrap_err();
        assert_eq!(format!("{e:#}"), chatgpt::EXPIRED, "{body}");
        assert!(matches!(
            hub.chatgpt().status().await,
            ChatgptSignIn::Ended { .. }
        ));
        let e = hub.chatgpt().credentials(false).await.unwrap_err();
        assert_eq!(format!("{e:#}"), chatgpt::EXPIRED);
        assert_eq!(
            fake.lock().unwrap().refreshes.len(),
            refreshes_before + 1,
            "{body}"
        );
        assert_eq!(
            hub.agent_env_for_machine(AgentKind::Codex, cloud)
                .await
                .unwrap(),
            [(
                "CODEX_ACCESS_TOKEN".to_string(),
                "codex-token-1".to_string()
            )]
        );
        hub.secrets()
            .set("openai.api_key", "sk-openai")
            .await
            .unwrap();
        hub.secrets().delete("codex.access_token").await.unwrap();
        assert_eq!(
            hub.agent_env_for_machine(AgentKind::Codex, cloud)
                .await
                .unwrap(),
            [("OPENAI_API_KEY".to_string(), "sk-openai".to_string())]
        );
        hub.secrets().delete("openai.api_key").await.unwrap();
        fake.lock().unwrap().refusal = None;
        hub.chatgpt().sign_out().await.unwrap();
    }
}

#[tokio::test]
async fn a_transient_refresh_failure_keeps_the_sign_in() {
    let (_dir, hub, fake) = rig().await;
    signed_in(&hub, &fake).await;
    for (status, body) in [
        (503, "upstream connect error".to_string()),
        (
            500,
            json!({ "error": { "code": "server_error" } }).to_string(),
        ),
    ] {
        fake.lock().unwrap().refusal = Some((status, body.clone()));
        age(&hub, 60 * 1000).await;
        let still = hub.chatgpt().credentials(false).await.unwrap();
        assert!(!still.access_token.is_empty(), "{status} {body}");
        age(&hub, -1000).await;
        let e = hub.chatgpt().credentials(false).await.unwrap_err();
        assert_ne!(format!("{e:#}"), chatgpt::EXPIRED, "{status} {body}");
        assert!(matches!(
            hub.chatgpt().status().await,
            ChatgptSignIn::SignedIn { .. }
        ));
        fake.lock().unwrap().refusal = None;
        assert!(hub.chatgpt().credentials(false).await.is_ok());
    }
}

#[tokio::test]
async fn codex_access_token_saves_deletes_and_env_priority_is_chatgpt_then_token_then_key() {
    let (_dir, hub, fake) = rig().await;
    let cloud = machine(&hub, "modal").await;
    hub.set_credential("codex.access_token", "codex-token-1")
        .await
        .unwrap();
    hub.set_credential("openai.api_key", "sk-openai")
        .await
        .unwrap();
    assert_eq!(
        hub.agent_env_for_machine(AgentKind::Codex, cloud)
            .await
            .unwrap(),
        [(
            "CODEX_ACCESS_TOKEN".to_string(),
            "codex-token-1".to_string()
        )]
    );
    signed_in(&hub, &fake).await;
    assert_eq!(
        hub.agent_env_for_machine(AgentKind::Codex, cloud)
            .await
            .unwrap(),
        [("CORRA_CHATGPT_AUTH".to_string(), "1".to_string())]
    );
    hub.delete_credential("codex.access_token").await.unwrap();
    assert!(
        hub.credential_names()
            .await
            .unwrap()
            .contains(&"openai.api_key".to_string())
    );
    assert!(
        !hub.credential_names()
            .await
            .unwrap()
            .contains(&"codex.access_token".to_string())
    );
}

#[tokio::test]
async fn wham_usage_is_polled_after_sign_in_with_account_header() {
    let (_dir, hub, fake) = rig().await;
    signed_in(&hub, &fake).await;
    let loaded = wait_codex_usage(&hub).await;
    let primary = loaded
        .windows
        .iter()
        .find(|w| w.key == "codex.primary")
        .unwrap();
    assert_eq!(primary.used_pct, Some(12.5));
    assert_eq!(primary.label, "5-hour");
    let secondary = loaded
        .windows
        .iter()
        .find(|w| w.key == "codex.secondary")
        .unwrap();
    assert_eq!(secondary.label, "Weekly");
    let calls = fake.lock().unwrap().usage_calls.clone();
    assert!(!calls.is_empty());
    assert_eq!(calls[0].account, "acct-1");
    assert!(calls[0].authorization.starts_with("Bearer "));
}

#[tokio::test]
async fn a_401_from_wham_usage_retries_once_with_a_forced_refresh() {
    let (_dir, hub, fake) = rig().await;
    fake.lock().unwrap().usage_reject_first = true;
    signed_in(&hub, &fake).await;
    let loaded = wait_codex_usage(&hub).await;
    assert_eq!(loaded.windows.len(), 2);
    let calls = fake.lock().unwrap().usage_calls.clone();
    assert!(
        calls.len() >= 2,
        "usage retried after the 401: {}",
        calls.len()
    );
    assert!(
        !fake.lock().unwrap().refreshes.is_empty(),
        "the retry force-refreshes first"
    );
}

#[tokio::test]
async fn signing_out_clears_the_sign_in_and_it_is_not_a_settings_key() {
    let (_dir, hub, fake) = rig().await;
    signed_in(&hub, &fake).await;
    assert_eq!(
        hub.chatgpt().sign_out().await.unwrap(),
        ChatgptSignIn::SignedOut { error: None }
    );
    let r = record(&hub).await;
    assert!(r.tokens.is_none());
    assert!(r.account_id.is_none());
    let cloud = machine(&hub, "modal").await;
    let e = hub
        .agent_token(cloud, AgentKind::Codex, false, None)
        .await
        .unwrap_err();
    assert_eq!(format!("{e:#}"), chatgpt::SIGNED_OUT);
    let listed = corra_hub::calls::exec_call(&hub, corra_proto::app::AppCall::ListSecrets)
        .await
        .unwrap();
    assert!(
        !listed
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n == corra_hub::keys::CHATGPT_SIGN_IN)
    );
    let set = corra_hub::calls::exec_call(
        &hub,
        corra_proto::app::AppCall::SetSecret {
            name: corra_hub::keys::CHATGPT_SIGN_IN.into(),
            value: "{}".into(),
        },
    )
    .await;
    assert!(set.is_err(), "the sign-in isn't a key Settings can set");
    let _ = fake;
}

#[tokio::test]
async fn cancelling_sign_in_during_the_token_exchange_never_saves_it() {
    let (_dir, hub, fake) = rig().await;
    fake.lock().unwrap().approved = true;
    let (arrived, gate) = held_exchange(&fake);
    hub.chatgpt().start().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("the exchange reaches OpenAI");
    hub.chatgpt().cancel().await;
    gate.notify_one();
    for _ in 0..200 {
        if hub.chatgpt().stored().await.is_some() {
            break;
        }
        tokio::time::advance(Duration::from_millis(5)).await;
    }
    assert!(
        hub.chatgpt()
            .stored()
            .await
            .is_none_or(|r| r.tokens.is_none()),
        "a cancelled sign-in was saved anyway"
    );
    assert!(!hub.chatgpt().usable().await);
    assert_eq!(
        hub.chatgpt().status().await,
        ChatgptSignIn::SignedOut { error: None }
    );
}

#[tokio::test]
async fn cancelling_sign_in_while_it_is_being_saved_leaves_you_signed_out() {
    let (dir, hub, fake) = rig().await;
    fake.lock().unwrap().approved = true;
    let (arrived, gate) = held_exchange(&fake);
    hub.chatgpt().start().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("the exchange reaches OpenAI");
    tokio::time::resume();
    let other = rusqlite::Connection::open(dir.path().join("corra.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    gate.notify_one();
    let saving = async {
        while tokio::time::timeout(Duration::from_millis(50), hub.chatgpt().credentials(false))
            .await
            .is_ok()
        {}
    };
    tokio::time::timeout(Duration::from_secs(5), saving)
        .await
        .expect("the sign-in is being saved");
    let cancel = tokio::spawn({
        let hub = hub.clone();
        async move { hub.chatgpt().cancel().await }
    });
    tokio::task::yield_now().await;
    other.execute_batch("ROLLBACK").unwrap();
    cancel.await.unwrap();
    assert!(
        hub.chatgpt().credentials(false).await.is_err(),
        "the cancelled sign-in was saved"
    );
    assert_eq!(
        hub.chatgpt().status().await,
        ChatgptSignIn::SignedOut { error: None }
    );
}

#[tokio::test]
async fn a_failed_exchange_retries_the_same_code_without_polling_again() {
    let (_dir, hub, fake) = rig().await;
    fake.lock().unwrap().approved = true;
    fake.lock().unwrap().exchange_fail_once = true;
    signed_in(&hub, &fake).await;
    let held = fake.lock().unwrap();
    assert_eq!(held.polls.len(), 1, "the device token was polled again");
    assert_eq!(held.exchanges.len(), 2, "the exchange itself was retried");
    assert_eq!(held.exchanges[0]["code"], "code-1");
    assert_eq!(held.exchanges[1]["code"], "code-1");
    assert_eq!(held.exchanges[1]["code_verifier"], "verifier-1");
}

#[tokio::test]
async fn a_stale_token_and_a_recent_refresh_skip_the_refresh_openai_would_duplicate() {
    let (_dir, hub, fake) = rig().await;
    signed_in(&hub, &fake).await;
    let chatgpt = hub.chatgpt();
    let current = chatgpt.credentials(false).await.unwrap();
    let refreshes_before = fake.lock().unwrap().refreshes.len();

    let skipped = chatgpt
        .credentials_stale(true, Some("an-older-token"))
        .await
        .unwrap();
    assert_eq!(skipped.access_token, current.access_token);
    assert_eq!(fake.lock().unwrap().refreshes.len(), refreshes_before);

    let refreshed = chatgpt
        .credentials_stale(true, Some(&current.access_token))
        .await
        .unwrap();
    assert_ne!(refreshed.access_token, current.access_token);
    assert_eq!(fake.lock().unwrap().refreshes.len(), refreshes_before + 1);

    let recent = chatgpt
        .credentials_stale(true, Some(&refreshed.access_token))
        .await
        .unwrap();
    assert_eq!(recent.access_token, refreshed.access_token);
    assert_eq!(fake.lock().unwrap().refreshes.len(), refreshes_before + 1);

    tokio::time::advance(Duration::from_secs(11)).await;
    let again = chatgpt.credentials(true).await.unwrap();
    assert_ne!(again.access_token, refreshed.access_token);
    assert_eq!(fake.lock().unwrap().refreshes.len(), refreshes_before + 2);
}

#[tokio::test]
async fn the_usage_account_follows_only_the_active_login() {
    let (_dir, hub, fake) = rig().await;
    signed_in(&hub, &fake).await;
    let account = || async { hub.hub_account(AgentKind::Codex).await.unwrap() };
    let signed_in_fp = account().await;
    hub.secrets().set("openai.api_key", "sk-one").await.unwrap();
    assert_eq!(account().await, signed_in_fp);
    hub.secrets().set("openai.api_key", "sk-two").await.unwrap();
    assert_eq!(
        account().await,
        signed_in_fp,
        "rotating an unused fallback key changed the account"
    );

    hub.chatgpt().sign_out().await.unwrap();
    let key_fp = account().await;
    assert_ne!(key_fp, signed_in_fp);
    hub.secrets()
        .set("openai.api_key", "sk-three")
        .await
        .unwrap();
    assert_ne!(account().await, key_fp);

    hub.secrets()
        .set("codex.access_token", "token-one")
        .await
        .unwrap();
    let token_fp = account().await;
    hub.secrets()
        .set("openai.api_key", "sk-four")
        .await
        .unwrap();
    assert_eq!(account().await, token_fp);
    hub.secrets()
        .set("codex.access_token", "token-two")
        .await
        .unwrap();
    assert_ne!(account().await, token_fp);
    let _ = fake;
}
