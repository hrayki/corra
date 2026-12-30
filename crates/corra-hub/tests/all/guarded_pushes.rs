use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, hash_token, new_token};
use corra_proto::*;
use serde_json::{Value, json};

struct Fake {
    default: String,
    pushed: usize,
}

type Shared = Arc<Mutex<Fake>>;

async fn repo(State(f): State<Shared>) -> Json<Value> {
    Json(json!({ "default_branch": f.lock().unwrap().default }))
}

async fn receive(State(f): State<Shared>, _: Bytes) -> &'static str {
    f.lock().unwrap().pushed += 1;
    "taken"
}

struct Rig {
    dir: tempfile::TempDir,
    url: String,
    hub: HubRef,
    github: Shared,
    token: String,
    machine: MachineId,
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = app.into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

async fn rig() -> Rig {
    let github: Shared = Arc::new(Mutex::new(Fake {
        default: "main".into(),
        pushed: 0,
    }));
    let at = serve(
        Router::new()
            .route("/repos/o/r", get(repo))
            .route("/o/r.git/git-receive-pack", post(receive))
            .with_state(github.clone()),
    )
    .await;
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
    hub.set_github_api(at.clone());
    *hub.github_auth.web.lock().unwrap() = at;
    crate::sign_in_to_github(&hub, "fake").await;
    let token = new_token("cm");
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "box".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap()
        .id;
    Rig {
        url: serve(corra_hub::finish(built.router)).await,
        dir,
        hub,
        github,
        token,
        machine,
    }
}

struct Card {
    thread: ThreadId,
    id: String,
    shown: Value,
}

impl Card {
    fn shows(&self, refs: &[&str]) -> bool {
        let shown = self.shown.as_array().unwrap();
        shown.len() == refs.len()
            && shown
                .iter()
                .zip(refs)
                .all(|(line, name)| line.as_str().unwrap().contains(name))
    }
}

impl Rig {
    async fn thread(&self, project: NewProject) -> ThreadId {
        let p = self
            .hub
            .create_project(NewProject {
                repos: vec!["o/r".into()],
                machine: Some(self.machine),
                provider: Some(EXISTING_PROVIDER.into()),
                ..project
            })
            .await
            .unwrap();
        let t = Thread {
            id: new_id(),
            project: p.id,
            title: "t".into(),
            agent: AgentKind::Claude,
            machine: Some(self.machine),
            session_id: None,
            cwd: "~".into(),
            settings: AgentSettings::default(),
            status: ThreadStatus::Idle,
            last_seq: 0,
            last_reply_seq: 0,
            seen_seq: 0,
            created_at: 0,
            updated_at: 0,
            pinned_at: None,
            settled_at: None,
            hidden_at: None,
            started_by: None,
            started_in: None,
            nested: false,
            worktree: None,
        };
        self.hub.db().insert_thread(&t).await.unwrap();
        let started = Event::TurnStarted {
            turn: "turn".into(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: None,
        };
        self.hub
            .append(t.id, None, now_ms(), started)
            .await
            .unwrap();
        t.id
    }

    fn push(&self, thread: ThreadId, refs: &[(char, &str)]) -> tokio::task::JoinHandle<String> {
        let mut body = String::new();
        for (old, name) in refs {
            let old = old.to_string().repeat(40);
            let line = format!("{old} {} {name}\0 report-status", "b".repeat(40));
            body += &format!("{:04x}{line}", line.len() + 4);
        }
        body += "0000";
        let req = reqwest::Client::new()
            .post(format!("{}/git/o/r.git/git-receive-pack", self.url))
            .bearer_auth(&self.token)
            .header("x-corra-thread", thread.to_string())
            .body(body);
        tokio::spawn(async move { req.send().await.unwrap().text().await.unwrap() })
    }

    async fn open(&self, threads: &[ThreadId]) -> Option<Card> {
        for thread in threads {
            let open = self.hub.db().open_requests(*thread).await.unwrap();
            for e in open {
                if let Event::Request {
                    id,
                    request: AgentRequest::HubAction { input, .. },
                    ..
                } = e.event
                {
                    return Some(Card {
                        thread: *thread,
                        id,
                        shown: input["push"].clone(),
                    });
                }
            }
        }
        None
    }

    async fn asked(
        &self,
        threads: &[ThreadId],
        push: &mut tokio::task::JoinHandle<String>,
    ) -> Card {
        let asking = crate::until(&self.hub, "the push asking", move || async move {
            self.open(threads).await.is_some()
        });
        tokio::select! {
            () = asking => self.open(threads).await.unwrap(),
            said = push => panic!("the push ended without asking: {said:?}"),
        }
    }

    async fn answer(&self, card: Card, response: RequestResponse) {
        self.hub
            .respond(card.thread, card.id, response)
            .await
            .unwrap();
    }

    fn pushed(&self) -> usize {
        self.github.lock().unwrap().pushed
    }
}

fn named(name: &str) -> NewProject {
    NewProject {
        name: name.into(),
        ..Default::default()
    }
}

const YES: RequestResponse = RequestResponse::Allow { always: false };
const NO: RequestResponse = RequestResponse::Deny { message: None };

#[tokio::test]
async fn a_branch_made_the_default_a_moment_ago_is_guarded() {
    let rig = rig().await;
    let t = rig.thread(named("p")).await;
    crate::seed_default_branch(rig.dir.path(), "o/r", "main");
    rig.github.lock().unwrap().default = "trunk".into();
    let mut push = rig.push(t, &[('a', "refs/heads/trunk")]);
    let card = rig.asked(&[t], &mut push).await;
    assert!(card.shows(&["trunk"]), "{}", card.shown);
    rig.answer(card, NO).await;
    let said = push.await.unwrap();
    assert!(said.contains("ng refs/heads/trunk"), "{said}");
    assert_eq!(rig.pushed(), 0);
}

#[tokio::test]
async fn a_branch_made_the_default_while_a_push_waits_needs_its_own_yes() {
    let rig = rig().await;
    let t = rig.thread(named("p")).await;
    let mut push = rig.push(t, &[('0', "refs/tags/v1"), ('a', "refs/heads/trunk")]);
    let card = rig.asked(&[t], &mut push).await;
    assert!(card.shows(&["v1"]), "{}", card.shown);
    rig.github.lock().unwrap().default = "trunk".into();
    rig.answer(card, YES).await;
    let card = rig.asked(&[t], &mut push).await;
    assert!(card.shows(&["v1", "trunk"]), "{}", card.shown);
    assert_eq!(rig.pushed(), 0);
    rig.answer(card, YES).await;
    assert_eq!(push.await.unwrap(), "taken");
    assert_eq!(rig.pushed(), 1);
}

#[tokio::test]
async fn a_push_that_cant_touch_the_default_branch_or_may_goes_without_asking() {
    let rig = rig().await;
    let asks = rig.thread(named("asks")).await;
    let free = rig
        .thread(NewProject {
            allow_main: true,
            ..named("free")
        })
        .await;
    crate::seed_default_branch(rig.dir.path(), "o/r", "main");
    let new_branch = rig.push(asks, &[('0', "refs/heads/feature")]);
    assert_eq!(new_branch.await.unwrap(), "taken");
    let allowed = rig.push(free, &[('a', "refs/heads/main")]);
    assert_eq!(allowed.await.unwrap(), "taken");
    let moved = rig.push(asks, &[('a', "refs/heads/feature")]);
    assert_eq!(moved.await.unwrap(), "taken");
}

#[tokio::test]
async fn a_projects_push_asks_whatever_its_machines_other_projects_allow() {
    for other in [
        NewProject {
            allow_main: true,
            ..named("a-free")
        },
        NewProject {
            trusted: true,
            ..named("a-manager")
        },
    ] {
        let rig = rig().await;
        let free = rig.thread(other).await;
        let asks = rig.thread(named("b-asks")).await;
        let mut push = rig.push(asks, &[('a', "refs/heads/main")]);
        let card = rig.asked(&[asks], &mut push).await;
        rig.answer(card, NO).await;
        push.await.unwrap();
        let mut unnamed = rig.push(new_id(), &[('a', "refs/heads/main")]);
        let card = rig.asked(&[free, asks], &mut unnamed).await;
        rig.answer(card, NO).await;
        unnamed.await.unwrap();
        assert_eq!(rig.pushed(), 0);
        let push = rig.push(free, &[('a', "refs/heads/main")]);
        assert_eq!(push.await.unwrap(), "taken");
    }
}

#[tokio::test]
async fn a_ref_name_that_reads_like_two_refs_is_refused_without_asking() {
    let rig = rig().await;
    let t = rig.thread(named("p")).await;
    let two = format!("refs/tags/v1 {} |refs/heads/main", "b".repeat(40));
    rig.push(t, &[('0', &two)]).await.unwrap();
    assert_eq!(rig.pushed(), 0);
    assert!(rig.open(&[t]).await.is_none());
}

#[tokio::test]
async fn a_clone_goes_on_for_as_long_as_it_moves_and_ends_once_it_stops() {
    use futures_util::StreamExt;
    use std::time::Duration;

    let r = rig().await;
    r.thread(NewProject::default()).await;
    let (sends, pack) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
    let pack = Arc::new(Mutex::new(Some(pack)));
    let github = serve(Router::new().route(
        "/o/r.git/git-upload-pack",
        post(move || {
            let pack = pack.lock().unwrap().take().unwrap();
            let bytes = futures_util::stream::unfold(pack, |mut pack| async move {
                Some((pack.recv().await?, pack))
            });
            async { axum::body::Body::from_stream(bytes) }
        }),
    ))
    .await;
    *r.hub.github_auth.web.lock().unwrap() = github;
    let later = async |secs: u64| {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(secs)).await;
        tokio::time::resume();
    };
    let clone = reqwest::Client::new()
        .post(format!("{}/git/o/r.git/git-upload-pack", r.url))
        .bearer_auth(&r.token)
        .send()
        .await
        .unwrap();
    let mut bytes = clone.bytes_stream();
    for _ in 0..8 {
        sends.send(Ok(Bytes::from_static(b"pack"))).unwrap();
        assert_eq!(bytes.next().await.unwrap().unwrap(), "pack");
        later(100).await;
    }
    later(121).await;
    assert!(bytes.next().await.unwrap().is_err());
}
