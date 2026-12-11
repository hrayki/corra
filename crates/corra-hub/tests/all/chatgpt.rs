use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::KeyPair as _;
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use corra_hub::chatgpt::{self, Record};
use corra_hub::db::{Db, NewMachine};
use corra_hub::hub::{Hub, HubRef};
use corra_hub::providers::Providers;
use corra_hub::secrets::Secrets;
use corra_proto::runner::{HubMsg, RunnerMsg};
use corra_proto::*;
use serde_json::{Value, json};
use sha2::Digest;

const API: &str = "https://api.stand-in.test/v1";

struct StandIn {
    base: String,
    key: KeyPair,
    other_key: KeyPair,
    sign_with_other: bool,
    email: String,
    subject: String,
    granted: String,
    challenge: HashMap<String, (String, String)>,
    access: String,
    refresh: String,
    rotated: u32,
    refreshes: Vec<HashMap<String, String>>,
    exchanges: Vec<HashMap<String, String>>,
    revoked: Vec<HashMap<String, String>>,
    refusal: Option<Value>,
    hold: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
}

type Shared = Arc<Mutex<StandIn>>;

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn id_token(s: &StandIn, client: &str, nonce: &str) -> String {
    let head =
        b64(&serde_json::to_vec(&json!({ "alg": "RS256", "kid": "k1", "typ": "JWT" })).unwrap());
    let body = b64(&serde_json::to_vec(&json!({
        "iss": s.base,
        "aud": client,
        "sub": s.subject,
        "email": s.email,
        "nonce": nonce,
        "exp": now_ms() / 1000 + 3600,
        "iat": now_ms() / 1000,
    }))
    .unwrap());
    let input = format!("{head}.{body}");
    let key = if s.sign_with_other {
        &s.other_key
    } else {
        &s.key
    };
    let mut sig = vec![0; key.public_modulus_len()];
    key.sign(
        &aws_lc_rs::signature::RSA_PKCS1_SHA256,
        &aws_lc_rs::rand::SystemRandom::new(),
        input.as_bytes(),
        &mut sig,
    )
    .unwrap();
    format!("{input}.{}", b64(&sig))
}

fn der_item(der: &[u8]) -> (u8, &[u8], &[u8]) {
    let tag = der[0];
    let (len, head) = match der[1] {
        l if l < 0x80 => (l as usize, 2),
        l => {
            let n = (l & 0x7f) as usize;
            (
                der[2..2 + n]
                    .iter()
                    .fold(0usize, |a, b| a << 8 | *b as usize),
                2 + n,
            )
        }
    };
    (tag, &der[head..head + len], &der[head + len..])
}

fn rsa_numbers(pkcs1: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let (_, seq, _) = der_item(pkcs1);
    let (_, n, rest) = der_item(seq);
    let (_, e, _) = der_item(rest);
    let trim = |x: &[u8]| {
        x.iter()
            .skip_while(|b| **b == 0)
            .copied()
            .collect::<Vec<u8>>()
    };
    (trim(n), trim(e))
}

async fn discovery(State(s): State<Shared>) -> Json<Value> {
    let base = s.lock().unwrap().base.clone();
    Json(json!({
        "issuer": base,
        "jwks_uri": format!("{base}/jwks"),
        "revocation_endpoint": format!("{base}/revoke"),
    }))
}

async fn jwks(State(s): State<Shared>) -> Json<Value> {
    let s = s.lock().unwrap();
    let (n, e) = rsa_numbers(s.key.public_key().as_ref());
    Json(
        json!({ "keys": [{ "kty": "RSA", "kid": "k1", "alg": "RS256", "use": "sig", "n": b64(&n), "e": b64(&e) }] }),
    )
}

async fn token(State(s): State<Shared>, Form(f): Form<HashMap<String, String>>) -> Json<Value> {
    let get = |k: &str| f.get(k).cloned().unwrap_or_default();
    if get("grant_type") == "refresh_token" {
        let hold = s.lock().unwrap().hold.take();
        if let Some((arrived, gate)) = hold {
            arrived.notify_one();
            gate.notified().await;
        }
        let mut s = s.lock().unwrap();
        s.refreshes.push(f.clone());
        if let Some(r) = s.refusal.clone() {
            return Json(r);
        }
        if get("refresh_token") != s.refresh
            || get("client_id") != "oaiapp_1"
            || get("resource") != API
            || f.contains_key("scope")
        {
            return Json(json!({ "error": "invalid_grant" }));
        }
        s.rotated += 1;
        s.access = format!("at-{}", s.rotated + 1);
        s.refresh = format!("rt-{}", s.rotated + 1);
        return Json(
            json!({ "access_token": s.access, "refresh_token": s.refresh, "token_type": "Bearer", "expires_in": 3600, "scope": s.granted }),
        );
    }
    let mut s = s.lock().unwrap();
    s.exchanges.push(f.clone());
    let Some((challenge, nonce)) = s.challenge.get(&get("code")).cloned() else {
        return Json(json!({ "error": "invalid_grant" }));
    };
    let verifier = URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(get("code_verifier").as_bytes()));
    if verifier != challenge
        || get("grant_type") != "authorization_code"
        || get("client_id") != "oaiapp_1"
        || get("redirect_uri") != chatgpt::CALLBACK
        || get("resource") != API
    {
        return Json(json!({ "error": "invalid_grant" }));
    }
    s.access = "at-1".into();
    s.refresh = "rt-1".into();
    let id = id_token(&s, "oaiapp_1", &nonce);
    Json(json!({
        "access_token": "at-1",
        "refresh_token": "rt-1",
        "id_token": id,
        "token_type": "Bearer",
        "expires_in": 3600,
        "scope": s.granted,
    }))
}

async fn revoke(State(s): State<Shared>, Form(f): Form<HashMap<String, String>>) {
    s.lock().unwrap().revoked.push(f);
}

async fn rig() -> (tempfile::TempDir, HubRef, Shared) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let fake: Shared = Arc::new(Mutex::new(StandIn {
        base: base.clone(),
        key: KeyPair::generate(KeySize::Rsa2048).unwrap(),
        other_key: KeyPair::generate(KeySize::Rsa2048).unwrap(),
        sign_with_other: false,
        email: "me@example.com".into(),
        subject: "user-1".into(),
        granted: "chatgpt.tokens.use.direct email offline_access openid profile resource.invoke"
            .into(),
        challenge: HashMap::new(),
        access: String::new(),
        refresh: String::new(),
        rotated: 0,
        refreshes: vec![],
        exchanges: vec![],
        revoked: vec![],
        refusal: None,
        hold: None,
    }));
    let app = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/jwks", get(jwks))
        .route("/api/accounts/oauth/token", post(token))
        .route("/revoke", post(revoke))
        .with_state(fake.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(
        &dir.path().join("corra.db"),
        corra_hub::db::Checkpoints::Sqlite,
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
    hub.point_chatgpt_at(&base, API);
    (dir, hub, fake)
}

fn query(url: &str) -> HashMap<String, String> {
    url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

async fn opened(hub: &HubRef, fake: &Shared, code: &str) -> HashMap<String, String> {
    let ChatgptSignIn::Waiting { url, .. } = hub.chatgpt().start().await.unwrap() else {
        panic!("the sign-in waits for the browser")
    };
    let q = query(&url);
    assert!(url.starts_with(&format!(
        "{}/api/accounts/authorize?",
        fake.lock().unwrap().base
    )));
    fake.lock().unwrap().challenge.insert(
        code.into(),
        (q["code_challenge"].clone(), q["nonce"].clone()),
    );
    q
}

fn landed(q: &HashMap<String, String>, code: &str, client: Option<&str>) -> String {
    let mut back = url::form_urlencoded::Serializer::new(String::new());
    back.append_pair("code", code)
        .append_pair(
            "scope",
            "chatgpt.tokens.use.direct email offline_access openid profile resource.invoke",
        )
        .append_pair("state", &q["state"]);
    if let Some(c) = client {
        back.append_pair("client_id", c);
    }
    format!("{}?{}", chatgpt::CALLBACK, back.finish())
}

async fn signed_in(hub: &HubRef, fake: &Shared) -> HashMap<String, String> {
    let q = opened(hub, fake, "code-1").await;
    let done = hub
        .chatgpt()
        .finish(&landed(&q, "code-1", Some("oaiapp_1")))
        .await
        .unwrap();
    assert_eq!(
        done,
        ChatgptSignIn::SignedIn {
            email: "me@example.com".into(),
            plan: true
        }
    );
    q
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
            token_hash: corra_proto::new_id().to_string(),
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

#[tokio::test]
async fn corra_registers_once_with_its_host_and_hands_machines_the_plan_but_never_the_refresh_token()
 {
    let (_dir, hub, fake) = rig().await;
    assert_eq!(
        hub.chatgpt().status().await,
        ChatgptSignIn::SignedOut { error: None }
    );
    let q = signed_in(&hub, &fake).await;
    assert_eq!(q["client_id"], "dynamic_agent_client");
    assert_eq!(q["agent_name_hint"], "Corra");
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["redirect_uri"], "http://127.0.0.1:1455/auth/callback");
    assert_eq!(q["resource"], API);
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(
        q["scope"],
        "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
    );
    assert!(q["ext_agent_host_id"].starts_with("urn:uuid:") && q["ext_agent_host_id"].len() == 45);
    assert!(!q.contains_key("login_hint") && !q.contains_key("id_token_hint"));

    let r = record(&hub).await;
    assert_eq!(r.host_id, q["ext_agent_host_id"]);
    assert_eq!(r.client_id.as_deref(), Some("oaiapp_1"));
    assert_eq!(r.subject.as_deref(), Some("user-1"));
    let exchange = fake.lock().unwrap().exchanges.last().cloned().unwrap();
    assert!(!exchange.contains_key("client_secret"));

    let cloud = machine(&hub, "modal").await;
    let laptop = machine(&hub, corra_proto::EXISTING_PROVIDER).await;
    assert_eq!(
        hub.agent_env_for_machine(AgentKind::Codex, cloud)
            .await
            .unwrap(),
        [("CORRA_CHATGPT_API".to_string(), API.to_string())]
    );
    assert!(
        hub.agent_env_for_machine(AgentKind::Codex, laptop)
            .await
            .unwrap()
            .is_empty()
    );
    let given = hub
        .agent_env_for_machine(AgentKind::Codex, cloud)
        .await
        .unwrap();
    assert!(!given.iter().any(|(_, v)| v.contains("rt-")));

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    for (id, m, agent) in [
        (1, cloud, AgentKind::Codex),
        (2, laptop, AgentKind::Codex),
        (3, cloud, AgentKind::Claude),
    ] {
        corra_hub::calls::from_runner(&hub, m, &tx, RunnerMsg::AgentToken { id, agent })
            .await
            .unwrap();
    }
    let mut answers = HashMap::new();
    for _ in 0..3 {
        let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let HubMsg::AgentToken { id, token, error } = msg else {
            panic!("only token answers come back")
        };
        answers.insert(id, (token, error));
    }
    assert_eq!(answers[&1], (Some("at-1".into()), None));
    assert!(
        answers[&2].0.is_none()
            && answers[&2]
                .1
                .as_deref()
                .unwrap()
                .contains("its own agent logins")
    );
    assert!(
        answers[&3].0.is_none()
            && answers[&3]
                .1
                .as_deref()
                .unwrap()
                .contains("no sign-in on the hub")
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
    assert_eq!(
        hub.agent_token(laptop, AgentKind::Codex).await.unwrap(),
        "at-1"
    );
}

#[tokio::test]
async fn a_token_close_to_expiry_is_refreshed_once_for_every_caller_and_both_tokens_rotate() {
    let (_dir, hub, fake) = rig().await;
    signed_in(&hub, &fake).await;
    let cloud = machine(&hub, "modal").await;
    age(&hub, 5 * 60 * 1000).await;
    let arrived = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    fake.lock().unwrap().hold = Some((arrived.clone(), gate.clone()));
    let calls: Vec<_> = (0..4)
        .map(|_| {
            let hub = hub.clone();
            tokio::spawn(async move { hub.agent_token(cloud, AgentKind::Codex).await })
        })
        .collect();
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("a refresh reaches OpenAI");
    gate.notify_one();
    for c in calls {
        assert_eq!(c.await.unwrap().unwrap(), "at-2");
    }
    let refreshes = fake.lock().unwrap().refreshes.clone();
    assert_eq!(refreshes.len(), 1, "one refresh for every waiting caller");
    assert_eq!(refreshes[0]["refresh_token"], "rt-1");
    let t = record(&hub).await.tokens.unwrap();
    assert_eq!(
        (t.access_token.as_str(), t.refresh_token.as_str()),
        ("at-2", "rt-2")
    );
    assert!(t.expires_at > now_ms() + 50 * 60 * 1000);
}

#[tokio::test]
async fn an_unusable_refresh_token_ends_the_sign_in_and_codex_falls_back_to_the_api_key() {
    let (_dir, hub, fake) = rig().await;
    signed_in(&hub, &fake).await;
    hub.secrets()
        .set("openai.api_key", "sk-openai")
        .await
        .unwrap();
    let cloud = machine(&hub, "modal").await;
    age(&hub, 60 * 1000).await;
    fake.lock().unwrap().refusal = Some(json!({ "error": "refresh_token_reused" }));
    let e = hub.agent_token(cloud, AgentKind::Codex).await.unwrap_err();
    assert_eq!(format!("{e:#}"), chatgpt::EXPIRED);
    assert!(
        matches!(hub.chatgpt().status().await, ChatgptSignIn::Ended { email, .. } if email == "me@example.com")
    );
    assert_eq!(
        hub.agent_env_for_machine(AgentKind::Codex, cloud)
            .await
            .unwrap(),
        [("OPENAI_API_KEY".to_string(), "sk-openai".to_string())]
    );

    fake.lock().unwrap().refusal = None;
    let q = opened(&hub, &fake, "code-2").await;
    assert_eq!(
        q["client_id"], "oaiapp_1",
        "a later sign-in reuses the registration"
    );
    assert_eq!(q["login_hint"], "me@example.com");
    assert!(!q.contains_key("agent_name_hint"));
    assert_eq!(q["ext_agent_host_id"], record(&hub).await.host_id);
    let done = hub
        .chatgpt()
        .finish(&landed(&q, "code-2", None))
        .await
        .unwrap();
    assert!(matches!(done, ChatgptSignIn::SignedIn { plan: true, .. }));
    assert_eq!(
        hub.agent_token(cloud, AgentKind::Codex).await.unwrap(),
        "at-1"
    );
}

#[tokio::test]
async fn a_forged_or_misdirected_answer_signs_nothing_in() {
    let (_dir, hub, fake) = rig().await;
    let q = opened(&hub, &fake, "code-1").await;
    let mut other = q.clone();
    other.insert("state".into(), "someone-elses".into());
    let e = hub
        .chatgpt()
        .finish(&landed(&other, "code-1", Some("oaiapp_1")))
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("another sign-in"), "{e:#}");

    let e = hub
        .chatgpt()
        .finish(&landed(&q, "code-1", None))
        .await
        .unwrap_err();
    assert!(
        format!("{e:#}").contains("didn't finish registering"),
        "{e:#}"
    );

    let q = opened(&hub, &fake, "code-1").await;
    fake.lock().unwrap().sign_with_other = true;
    let e = hub
        .chatgpt()
        .finish(&landed(&q, "code-1", Some("oaiapp_1")))
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("identity token"), "{e:#}");
    assert!(record(&hub).await.tokens.is_none());

    fake.lock().unwrap().sign_with_other = false;
    let q = opened(&hub, &fake, "code-1").await;
    fake.lock().unwrap().challenge.insert(
        "code-1".into(),
        (q["code_challenge"].clone(), "not-the-nonce".into()),
    );
    let e = hub
        .chatgpt()
        .finish(&landed(&q, "code-1", Some("oaiapp_1")))
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("identity token"), "{e:#}");
    assert!(record(&hub).await.tokens.is_none());
    assert!(matches!(
        hub.chatgpt().status().await,
        ChatgptSignIn::SignedOut { error: Some(_) }
    ));

    let q = opened(&hub, &fake, "code-1").await;
    let mut denied = url::form_urlencoded::Serializer::new(String::new());
    denied
        .append_pair("error", "access_denied")
        .append_pair("state", &q["state"]);
    let e = hub
        .chatgpt()
        .finish(&format!("{}?{}", chatgpt::CALLBACK, denied.finish()))
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("cancelled"), "{e:#}");
}

#[tokio::test]
async fn without_plan_permission_codex_gets_nothing_and_the_next_sign_in_asks_again() {
    let (_dir, hub, fake) = rig().await;
    fake.lock().unwrap().granted = "email offline_access openid profile".into();
    let q = opened(&hub, &fake, "code-1").await;
    let done = hub
        .chatgpt()
        .finish(&landed(&q, "code-1", Some("oaiapp_1")))
        .await
        .unwrap();
    assert_eq!(
        done,
        ChatgptSignIn::SignedIn {
            email: "me@example.com".into(),
            plan: false
        }
    );
    let cloud = machine(&hub, "modal").await;
    assert!(
        hub.agent_env_for_machine(AgentKind::Codex, cloud)
            .await
            .unwrap()
            .is_empty()
    );
    let e = hub.agent_token(cloud, AgentKind::Codex).await.unwrap_err();
    assert_eq!(format!("{e:#}"), chatgpt::NO_PLAN);
    let again = opened(&hub, &fake, "code-2").await;
    assert_eq!(again["prompt"], "consent");
}

#[tokio::test]
async fn signing_out_ends_the_session_at_openai_and_keeps_the_registration() {
    let (_dir, hub, fake) = rig().await;
    let q = signed_in(&hub, &fake).await;
    assert_eq!(
        hub.chatgpt().sign_out().await.unwrap(),
        ChatgptSignIn::SignedOut { error: None }
    );
    let revoked = fake.lock().unwrap().revoked.clone();
    assert_eq!(revoked.len(), 1);
    assert_eq!(revoked[0]["token"], "rt-1");
    assert_eq!(revoked[0]["token_type_hint"], "refresh_token");
    assert_eq!(revoked[0]["client_id"], "oaiapp_1");
    let r = record(&hub).await;
    assert!(r.tokens.is_none());
    assert_eq!(r.host_id, q["ext_agent_host_id"]);
    assert_eq!(r.client_id.as_deref(), Some("oaiapp_1"));
    let cloud = machine(&hub, "modal").await;
    let e = hub.agent_token(cloud, AgentKind::Codex).await.unwrap_err();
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
}
