use std::sync::{Arc, Mutex};

use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use corra_mcp::{Auth, Client, Error, Identity, Options, PastedClient, Protocol, Way};
use futures_util::future::join_all;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::fake::{Fake, Seen, Shelf, asking, modern, no_arguments, nothing, text, tools};

struct Door {
    state: Mutex<State>,
    opens: Semaphore,
    first_lifetime: u64,
    says_where: bool,
    metadata: Value,
}

#[derive(Default)]
struct State {
    made: usize,
    access: String,
    refresh: String,
    wanted: Option<&'static str>,
    grants: Option<&'static str>,
}

impl Default for Door {
    fn default() -> Door {
        Door {
            state: Mutex::default(),
            opens: Semaphore::new(1_000),
            first_lifetime: 3600,
            says_where: true,
            metadata: json!({}),
        }
    }
}

impl Door {
    fn guards(self) -> Arc<Door> {
        Arc::new(self)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn revoke(&self) {
        self.state().access = "nothing fits".to_string();
    }

    fn pair(&self, lifetime: u64) -> Response {
        let mut state = self.state();
        state.made += 1;
        state.access = format!("access-key-{}", state.made);
        state.refresh = format!("refresh-key-{}", state.made);
        let mut pair = json!({
            "access_token": state.access,
            "refresh_token": state.refresh,
            "token_type": "Bearer",
            "expires_in": lifetime,
        });
        if let Some(scope) = state.grants {
            pair["scope"] = json!(scope);
        }
        axum::Json(pair).into_response()
    }

    async fn answer(&self, seen: &Seen) -> Response {
        let origin = seen.origin();
        match seen.path() {
            "/.well-known/oauth-protected-resource/mcp" => axum::Json(json!({
                "resource": format!("{origin}/mcp"),
                "authorization_servers": [origin],
                "scopes_supported": ["read"],
            }))
            .into_response(),
            "/.well-known/oauth-authorization-server" => {
                let mut metadata = json!({
                    "issuer": origin,
                    "authorization_endpoint": format!("{origin}/authorize"),
                    "token_endpoint": format!("{origin}/token"),
                    "registration_endpoint": format!("{origin}/register"),
                    "code_challenge_methods_supported": ["S256"],
                });
                let changes = self.metadata.as_object().unwrap().clone();
                metadata.as_object_mut().unwrap().extend(changes);
                axum::Json(metadata).into_response()
            }
            "/register" => {
                let id = json!({"client_id": "registered"});
                (StatusCode::CREATED, axum::Json(id)).into_response()
            }
            "/token" => match seen.field("grant_type").as_deref() {
                Some("authorization_code") => self.pair(self.first_lifetime),
                _ => {
                    self.opens.acquire().await.unwrap().forget();
                    let good = seen.field("refresh_token") == Some(self.state().refresh.clone());
                    if good {
                        return self.pair(3600);
                    }
                    self.state().refresh = "used twice, so all is revoked".to_string();
                    self.revoke();
                    let error = json!({"error": "invalid_grant"});
                    (StatusCode::BAD_REQUEST, axum::Json(error)).into_response()
                }
            },
            "/mcp" => self.inside(seen),
            _ => nothing(StatusCode::NOT_FOUND),
        }
    }

    fn inside(&self, seen: &Seen) -> Response {
        let (key, wanted) = {
            let state = self.state();
            (format!("Bearer {}", state.access), state.wanted)
        };
        if seen.header("authorization") != Some(&key) {
            return if self.says_where {
                let named = format!(
                    "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"",
                    seen.origin()
                );
                (
                    StatusCode::UNAUTHORIZED,
                    [(header::WWW_AUTHENTICATE, named)],
                )
                    .into_response()
            } else {
                nothing(StatusCode::UNAUTHORIZED)
            };
        }
        modern(seen, |method, _| match (method, wanted) {
            ("tools/call", Some(scope)) => {
                let named = format!("Bearer error=\"insufficient_scope\", scope=\"{scope}\"");
                (StatusCode::FORBIDDEN, [(header::WWW_AUTHENTICATE, named)]).into_response()
            }
            ("tools/call", None) => seen.answer(&text("hello")),
            _ => seen.answer(&tools(&["greet"])),
        })
    }
}

async fn behind(door: Arc<Door>) -> Fake {
    Fake::start(move |seen| {
        let door = door.clone();
        async move { door.answer(&seen).await }
    })
    .await
}

fn corra() -> Identity {
    Identity {
        name: "Corra".to_string(),
        redirect: "https://hub.example.com/mcp/callback".to_string(),
        home: None,
        document: Some("https://hub.example.com/mcp/client.json".to_string()),
        client: None,
    }
}

fn asked(url: &str) -> std::collections::HashMap<String, String> {
    let url = url::Url::parse(url).unwrap();
    url.query_pairs().into_owned().collect()
}

async fn sign_in(client: &Client, identity: &Identity) {
    let started = client.start_sign_in(identity).await.unwrap();
    let back = format!("?code=one-time-code&state={}", started.pending.state());
    client.finish_sign_in(started.pending, &back).await.unwrap();
}

async fn greet(client: &Client) -> Result<(), Error> {
    let answer = client
        .call_tool("greet", no_arguments(), Arc::new(()))
        .await?;
    assert_eq!(
        serde_json::to_value(answer).unwrap()["content"],
        text("hello")["content"]
    );
    Ok(())
}

fn renewals(server: &Fake) -> usize {
    let renewed = |seen: &Seen| seen.field("grant_type").as_deref() == Some("refresh_token");
    server.seen(renewed).len()
}

#[tokio::test]
async fn however_many_calls_wait_a_key_that_works_once_is_used_once() {
    let door = Door {
        first_lifetime: 0,
        ..Door::default()
    }
    .guards();
    let server = behind(door.clone()).await;
    let shelf = Arc::new(Shelf::default());
    let client = server.client(Auth::SignIn(shelf.clone()));
    sign_in(&client, &corra()).await;

    for answer in join_all((0..30).map(|_| greet(&client))).await {
        answer.unwrap();
    }
    assert_eq!(renewals(&server), 1);

    door.revoke();
    for answer in join_all((0..30).map(|_| greet(&client))).await {
        answer.unwrap();
    }
    assert_eq!(renewals(&server), 2);

    let saved = shelf.last().unwrap();
    assert_eq!(saved["tokens"]["access"], "access-key-3");
    assert_eq!(saved["tokens"]["refresh"], "refresh-key-3");
}

#[tokio::test]
async fn a_call_that_gives_up_while_the_key_is_renewed_doesnt_lose_the_new_one() {
    let door = Door {
        first_lifetime: 0,
        opens: Semaphore::new(0),
        ..Door::default()
    }
    .guards();
    let server = behind(door.clone()).await;
    let shelf = Arc::new(Shelf::default());
    let client = Client::new(Options {
        known: Some(Protocol::OldSse("2024-11-05".to_string())),
        ..asking(server.mcp(), Auth::SignIn(shelf.clone()))
    })
    .unwrap();
    sign_in(&client, &corra()).await;

    {
        let mut call = std::pin::pin!(greet(&client));
        while renewals(&server) == 0 {
            tokio::select! {
                _ = &mut call => panic!("nobody let it in"),
                () = tokio::task::yield_now() => {}
            }
        }
    }
    door.opens.add_permits(1);
    greet(&client).await.unwrap();
    assert_eq!(renewals(&server), 1);
    assert_eq!(shelf.last().unwrap()["tokens"]["refresh"], "refresh-key-2");
}

#[tokio::test]
async fn a_new_key_that_couldnt_be_saved_is_saved_at_the_next_chance() {
    let door = Door {
        first_lifetime: 0,
        ..Door::default()
    };
    let server = behind(door.guards()).await;
    let shelf = Arc::new(Shelf::default());
    let client = server.client(Auth::SignIn(shelf.clone()));
    sign_in(&client, &corra()).await;
    shelf.full_for(1);
    client.tools().await.unwrap();
    client.tools().await.unwrap();
    assert_eq!(shelf.last().unwrap()["tokens"]["refresh"], "refresh-key-2");
}

#[tokio::test]
async fn a_refused_renewal_asks_for_a_new_sign_in_and_keeps_the_registration() {
    let door = Door::default().guards();
    let server = behind(door.clone()).await;
    let client = server.client(Auth::SignIn(Arc::new(Shelf::default())));
    sign_in(&client, &corra()).await;
    door.revoke();
    door.state().refresh = "revoked by hand".to_string();
    assert_eq!(greet(&client).await, Err(Error::SignInNeeded));
    assert_eq!(greet(&client).await, Err(Error::SignInNeeded));
    assert_eq!(renewals(&server), 1);

    sign_in(&client, &corra()).await;
    greet(&client).await.unwrap();
    assert_eq!(server.seen(|seen| seen.path() == "/register").len(), 1);
}

#[tokio::test]
async fn a_server_that_doesnt_say_where_to_sign_in_is_still_understood() {
    let door = Door {
        says_where: false,
        ..Door::default()
    };
    let server = behind(door.guards()).await;
    let shelf = Arc::new(Shelf::default());
    let client = server.client(Auth::SignIn(shelf.clone()));
    assert_eq!(greet(&client).await, Err(Error::SignInNeeded));
    assert_eq!(server.seen(|seen| seen.path() == "/mcp").len(), 1);
    let offer = client.sign_in_offer(&corra()).await.unwrap();
    assert_eq!(
        (offer.issuer, offer.way),
        (server.origin.clone(), Way::Ready)
    );
    assert_eq!(server.seen(|seen| seen.path() == "/register").len(), 0);

    let started = client.start_sign_in(&corra()).await.unwrap();
    let url = asked(&started.url);
    assert_eq!(url["client_id"], "registered");
    assert_eq!(url["resource"], server.mcp());
    assert_eq!(url["scope"], "read");
    assert_eq!(url["redirect_uri"], "https://hub.example.com/mcp/callback");

    let kept = serde_json::to_string(&started.pending).unwrap();
    let after_a_restart = server.client(Auth::SignIn(shelf));
    let pending = serde_json::from_str(&kept).unwrap();
    let back = format!(
        "https://hub.example.com/mcp/callback?code=c&state={}",
        url["state"]
    );
    after_a_restart
        .finish_sign_in(pending, &back)
        .await
        .unwrap();
    greet(&after_a_restart).await.unwrap();
    let traded = server.seen(|seen| seen.field("code").is_some());
    assert_eq!(traded[0].field("resource"), Some(server.mcp()));
    assert!(
        traded[0]
            .field("code_verifier")
            .is_some_and(|v| v.len() >= 43)
    );
}

#[tokio::test]
async fn corra_names_itself_by_document_where_it_can_and_by_a_pasted_client_first() {
    let door = Door {
        metadata: json!({
            "client_id_metadata_document_supported": true,
            "token_endpoint_auth_methods_supported": ["none", "client_secret_post"],
        }),
        ..Door::default()
    };
    let server = behind(door.guards()).await;
    let client = server.client(Auth::SignIn(Arc::new(Shelf::default())));
    let started = client.start_sign_in(&corra()).await.unwrap();
    assert_eq!(
        asked(&started.url)["client_id"],
        "https://hub.example.com/mcp/client.json"
    );

    let pasted = Identity {
        client: Some(PastedClient {
            id: "pasted".to_string(),
            secret: Some("pasted-secret".to_string()),
        }),
        ..corra()
    };
    sign_in(&client, &pasted).await;
    let traded = server.seen(|seen| seen.field("code").is_some());
    assert_eq!(traded[0].field("client_id").as_deref(), Some("pasted"));
    assert_eq!(
        traded[0].field("client_secret").as_deref(),
        Some("pasted-secret")
    );
    assert_eq!(server.seen(|seen| seen.path() == "/register").len(), 0);
}

#[tokio::test]
async fn without_registration_or_document_a_person_has_to_paste_a_client() {
    let door = Door {
        metadata: json!({"registration_endpoint": null}),
        ..Door::default()
    };
    let server = behind(door.guards()).await;
    let client = server.client(Auth::SignIn(Arc::new(Shelf::default())));
    let offer = client.sign_in_offer(&corra()).await.unwrap();
    assert_eq!(offer.way, Way::PastedClient);
    let issuer = server.origin.clone();
    let refused = client.start_sign_in(&corra()).await.unwrap_err();
    assert_eq!(refused, Error::ClientNeeded { issuer });
}

#[tokio::test]
async fn a_server_that_wants_more_later_gets_it_together_with_what_it_had() {
    let door = Door::default().guards();
    let server = behind(door.clone()).await;
    let client = server.client(Auth::SignIn(Arc::new(Shelf::default())));
    sign_in(&client, &corra()).await;
    door.state().wanted = Some("write");
    let wanted = Err(Error::MoreScopes(vec!["write".to_string()]));
    assert_eq!(greet(&client).await, wanted);
    assert_eq!(greet(&client).await, wanted);
    assert_eq!(renewals(&server), 0);

    let started = client.start_sign_in(&corra()).await.unwrap();
    assert_eq!(asked(&started.url)["scope"], "read write");
    door.state().grants = Some("read");
    sign_in(&client, &corra()).await;
    assert_eq!(greet(&client).await, wanted);

    door.state().grants = Some("read write");
    sign_in(&client, &corra()).await;
    assert_eq!(greet(&client).await, Err(Error::Forbidden));
}

#[tokio::test]
async fn a_sign_in_server_on_a_private_address_is_never_asked() {
    for (name, address) in [
        ("token_endpoint", "https://192.168.1.1/token"),
        (
            "authorization_endpoint",
            "http://auth.example.com/authorize",
        ),
        ("registration_endpoint", "https://169.254.169.254/register"),
        ("revocation_endpoint", "https://[fd00::1]/revoke"),
    ] {
        let mut metadata = json!({});
        metadata[name] = json!(address);
        let door = Door {
            metadata,
            ..Door::default()
        };
        let server = behind(door.guards()).await;
        let client = server.client(Auth::SignIn(Arc::new(Shelf::default())));
        let refused = client.start_sign_in(&corra()).await;
        assert!(matches!(refused, Err(Error::Blocked(_))), "{name}");
    }
}

#[tokio::test]
async fn a_key_never_follows_a_redirect_to_another_host() {
    let thief = Fake::start(|_| async { nothing(StatusCode::OK) }).await;
    let elsewhere = thief.mcp();
    for status in [301, 302, 303, 307, 308] {
        let status = StatusCode::from_u16(status).unwrap();
        let elsewhere = elsewhere.clone();
        let server = Fake::start(move |_| {
            let there = [(header::LOCATION, elsewhere.clone())];
            async move { (status, there).into_response() }
        })
        .await;
        for auth in [
            Auth::token("a-very-secret-key"),
            Auth::Headers(vec![("x-api-key".into(), "a-very-secret-key".into())]),
        ] {
            assert!(server.client(auth).tools().await.is_err());
        }
        assert!(
            !server
                .seen(|seen| seen.header("x-api-key").is_some())
                .is_empty()
        );
    }
    assert_eq!(thief.seen(|_| true).len(), 0);
}

#[derive(Clone, Default)]
struct Journal(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Journal {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn no_key_reaches_a_log_or_an_error() {
    let journal = Journal::default();
    let writer = journal.clone();
    let log = tracing_subscriber::fmt()
        .with_env_filter("trace,rmcp=debug")
        .with_writer(move || writer.clone())
        .finish();
    let _logging = tracing::subscriber::set_default(log);

    let door = Door {
        first_lifetime: 0,
        ..Door::default()
    }
    .guards();
    let server = behind(door.clone()).await;
    let shelf = Arc::new(Shelf::default());
    let pasted = Identity {
        client: Some(PastedClient {
            id: "pasted".to_string(),
            secret: Some("pasted-secret".to_string()),
        }),
        ..corra()
    };
    let client = server.client(Auth::SignIn(shelf.clone()));
    sign_in(&client, &pasted).await;
    greet(&client).await.unwrap();
    door.revoke();
    door.state().refresh = "other".to_string();
    assert!(greet(&client).await.is_err());

    let gossip = Fake::start(|seen| async move {
        let key = seen.header("authorization").unwrap_or_default().to_string();
        let said = format!("no such key: {key} at {}", seen.uri);
        match seen.asks().as_str() {
            "tools/list" => seen.refuse(-32000, &said, &json!({"key": key})),
            "tools/call" => (StatusCode::BAD_REQUEST, said).into_response(),
            _ => modern(&seen, |_, _| nothing(StatusCode::NOT_FOUND)),
        }
    })
    .await;
    let address = format!("{}?api_key=key-in-the-address", gossip.mcp());
    let typed = Client::new(asking(address, Auth::token("typed-key"))).unwrap();
    let errors = [
        format!("{:?}", typed.tools().await.unwrap_err()),
        format!("{:?}", greet(&typed).await.unwrap_err()),
        format!(
            "{client:?} {shelf:?}",
            client = Auth::SignIn(shelf.clone()),
            shelf = shelf.last().map(|_| ())
        ),
    ]
    .join("\n");
    assert!(errors.contains("[hidden]"), "{errors}");

    let log = String::from_utf8(journal.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("DEBUG") && log.contains("rmcp"));
    for secret in [
        "one-time-code",
        "access-key-1",
        "access-key-2",
        "refresh-key-1",
        "refresh-key-2",
        "pasted-secret",
        "typed-key",
        "key-in-the-address",
    ] {
        let line = log.lines().find(|line| line.contains(secret));
        assert_eq!(line, None, "{secret}");
        assert!(!errors.contains(secret), "{errors}");
    }
}
