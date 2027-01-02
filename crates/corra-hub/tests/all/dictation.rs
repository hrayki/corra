use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine;
use corra_hub::dictation::{Dictation, Kind};
use corra_hub::hub::{HubRef, NewProject};
use corra_proto::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

const RATE: f32 = 16_000.0;
const SIZE: usize = 3_000_000;
const WORDS: [&str; 9] = [
    "zero", "one", "two", "three", "four", "five", "six", "Kora", "eight",
];

const SPEECH: &str = r#"#!/usr/bin/env python3
import json, math, os, struct, sys, time
WORDS = "zero one two three four five six Kora eight".split()
if len(open(sys.argv[1], "rb").read()) != 3000000:
    sys.exit("not the model")
print('{"ready":true}', flush=True)
read = sys.stdin.buffer.read
while head := read(20):
    id, n = struct.unpack("<II", head[:8])
    with open(sys.argv[1] + ".told", "wb") as told:
        told.write(read(struct.unpack("<I", head[16:20])[0]))
    if id == 2 and os.path.exists(freeze := sys.argv[1] + ".freeze"):
        os.remove(freeze)
        time.sleep(600)
    pcm = struct.unpack(f"<{n}h", read(2 * n))
    said, loudest = [], 0
    for at in range(0, n, 320):
        frame = pcm[at:at + 320]
        loud = math.sqrt(2 * sum(s * s for s in frame) / len(frame)) / 32768
        if loud > 0.03:
            loudest = max(loudest, loud)
        elif loudest:
            said.append(WORDS[round(loudest * 10) - 1])
            loudest = 0
    if loudest:
        said.append(WORDS[round(loudest * 10) - 1])
    stuck = os.path.exists(sys.argv[1] + ".stuck") and (len(said) > 2 or "four" in said)
    if stuck:
        said = said[:1] + ["no,"] * 200
    print(json.dumps({"id": id, "ms": 60, "cut": stuck, "text": " ".join(["um,"] + said)}), flush=True)
"#;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn model() -> Vec<u8> {
    (0..SIZE).map(|i| (i * 7 % 251) as u8).collect()
}

async fn listen(app: Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let app = app.into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    at
}

async fn models_cut_off_once(asked: Arc<AtomicUsize>) -> SocketAddr {
    let answer = move |headers: HeaderMap| async move {
        let from: usize = headers["range"].to_str().unwrap()[6..]
            .trim_end_matches('-')
            .parse()
            .unwrap();
        let whole = model();
        if asked.fetch_add(1, Ordering::Relaxed) == 0 {
            let half: Vec<Result<Vec<u8>, std::io::Error>> = vec![
                Ok(whole[..SIZE / 2].to_vec()),
                Err(std::io::Error::other("cut off")),
            ];
            return Response::new(Body::from_stream(futures_util::stream::iter(half)));
        }
        (StatusCode::PARTIAL_CONTENT, whole[from..].to_vec()).into_response()
    };
    listen(Router::new().route("/nano.gguf", get(answer))).await
}

fn kind(file: &'static str, sha256: &'static str) -> Kind {
    Kind {
        path: "",
        file,
        size: SIZE as u64,
        sha256,
        memory: 0,
    }
}

async fn serve(source: SocketAddr, sha256: &'static str) -> (tempfile::TempDir, HubRef, String) {
    let dir = tempfile::tempdir().unwrap();
    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().join("data"),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let program = dir.path().join("speech");
    std::fs::write(&program, SPEECH).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let hub = built.state.hub.clone();
    hub.use_dictation(Dictation::at(
        dir.path().join("models"),
        corra_host::Host {
            cores: 2,
            memory: 4 << 30,
        },
        program,
        format!("http://{source}"),
        ["nano.gguf", "large.gguf", "qwen.gguf"].map(|file| kind(file, sha256)),
    ));
    let at = listen(corra_hub::finish(built.router)).await;
    (dir, hub, format!("ws://{at}/app"))
}

struct App {
    ws: Ws,
    id: u64,
}

impl App {
    async fn open(url: &str) -> App {
        let (ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        App { ws, id: 0 }
    }

    async fn call(&mut self, mut call: Value) {
        self.id += 1;
        call["id"] = json!(self.id);
        let text = call.to_string();
        self.ws.send(Message::Text(text.into())).await.unwrap();
    }

    async fn speak(&mut self, from: usize, pcm: &[i16], last: bool) {
        self.speak_in("d", from, pcm, last).await;
    }

    async fn speak_in(&mut self, dictation: &str, from: usize, pcm: &[i16], last: bool) {
        let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        let pcm = base64::engine::general_purpose::STANDARD.encode(bytes);
        self.call(
            json!({ "op": "dictate", "dictation": dictation, "from": from, "pcm": pcm, "last": last }),
        )
        .await;
    }

    async fn next(&mut self, kind: &str) -> Value {
        let heard = async {
            loop {
                let Message::Text(text) = self.ws.next().await.unwrap().unwrap() else {
                    continue;
                };
                let v: Value = serde_json::from_str(&text).unwrap();
                if v["t"] != "reply" {
                    eprintln!("{}", &text[..text.len().min(300)]);
                }
                assert!(v["err"].is_null(), "{v}");
                if v["t"] == kind {
                    return v;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(20), heard)
            .await
            .unwrap_or_else(|_| panic!("no {kind} came"))
    }
}

fn burst(word: usize, seconds: f32) -> Vec<i16> {
    let level = (word + 1) as f32 / 10.0 * 32767.0;
    (0..(seconds * RATE) as usize)
        .map(|i| ((i as f32 * 0.3).sin() * level) as i16)
        .collect()
}

fn quiet(seconds: f32) -> Vec<i16> {
    vec![3; (seconds * RATE) as usize]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dictation_downloads_its_model_and_loses_no_word_when_the_connection_drops() {
    let asked = Arc::new(AtomicUsize::new(0));
    let source = models_cut_off_once(asked.clone()).await;
    let (_dir, _hub, url) = serve(
        source,
        "3f373df6c0a5a6c30b2e54e392d4914341a43be89d43bacde82bd48506cba305",
    )
    .await;
    let mut app = App::open(&url).await;
    app.call(json!({ "op": "prepare_dictation" })).await;
    let mut most = 0;
    let ready = loop {
        let speech = app.next("speech").await["speech"].clone();
        assert!(speech["error"].is_null(), "{speech}");
        most = most.max(speech["getting"]["got"].as_u64().unwrap_or(0));
        if !speech["ready"].is_null() {
            break speech;
        }
    };
    assert_eq!(ready["ready"], "nano");
    assert!(most >= SIZE as u64 / 2, "{most}");
    assert_eq!(asked.load(Ordering::Relaxed), 2);

    let mut said = vec![];
    for (word, gap) in [0.3, 0.8, 0.3, 1.2, 0.8, 4.0, 0.3, 0.8, 0.2]
        .into_iter()
        .enumerate()
    {
        said.extend(burst(word, 0.9));
        said.extend(quiet(gap));
    }
    let pieces: Vec<&[i16]> = said.chunks(4800).collect();
    let mut kept = 0;
    let half = pieces.len() / 2;
    for (i, piece) in pieces[..half].iter().enumerate() {
        app.speak(i * 4800, piece, false).await;
    }
    loop {
        let d = app.next("dictated").await;
        kept = kept.max(d["settled_to"].as_u64().unwrap() as usize);
        if d["rest"].as_str().is_some_and(|r| r.contains("three")) {
            break;
        }
    }
    drop(app);

    let mut app = App::open(&url).await;
    for (i, piece) in said[kept..].chunks(7001).enumerate() {
        let from = kept + i * 7001;
        app.speak(from, piece, from + piece.len() == said.len())
            .await;
    }
    let done = loop {
        let d = app.next("dictated").await;
        assert!(d["error"].is_null(), "{d}");
        if d["done"] == true {
            break d;
        }
    };
    assert_eq!(done["settled"], WORDS.join(" "));
    assert_eq!(done["settled_to"].as_u64().unwrap() as usize, said.len());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_click_swallows_nothing_and_the_app_hears_when_talk_gives_no_words() {
    let source = models_cut_off_once(Arc::default()).await;
    let (dir, _hub, url) = serve(source, "").await;
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("nano.gguf"), model()).unwrap();

    let faint: Vec<i16> = burst(0, 2.0).iter().map(|s| s / 5).collect();
    let mumbled = [[faint, quiet(0.2)].concat().repeat(12), quiet(1.0)].concat();
    let clicked = [burst(1, 0.05), quiet(16.0), burst(3, 0.9), quiet(1.0)].concat();
    let mut app = App::open(&url).await;
    app.speak(0, &clicked, false).await;
    loop {
        let d = app.next("dictated").await;
        assert!(d["wordless"].is_null(), "{d}");
        if d["rest"] == "three" {
            break;
        }
    }
    app.speak(clicked.len(), &mumbled, false).await;
    while app.next("dictated").await["wordless"].is_null() {}
    app.speak(clicked.len() + mumbled.len(), &burst(4, 0.9), true)
        .await;
    let done = loop {
        let d = app.next("dictated").await;
        if d["done"] == true {
            break d;
        }
    };
    assert_eq!(done["settled"], "three four");
    assert!(done["wordless"].is_null(), "{done}");
}

async fn said_and_answered(hub: &HubRef, said: &str, answers: &[&str]) {
    let p = hub
        .create_project(NewProject {
            name: "atelier".into(),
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
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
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
        rules: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    let asks = json!({ "kind": "turn_started", "turn": "1", "settings": {}, "input": [{ "type": "text", "text": said }] });
    let answers = answers.iter().enumerate().map(|(i, text)| {
        json!({ "kind": "item_completed", "turn": "1", "item": { "id": i.to_string(), "type": "agent_message", "text": text } })
    });
    for event in std::iter::once(asks).chain(answers) {
        let event = serde_json::from_value(event).unwrap();
        hub.append(t.id, None, now_ms(), event).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_name_from_your_messages_is_heard_right_until_you_change_it_back() {
    let source = models_cut_off_once(Arc::default()).await;
    let (dir, hub, url) = serve(source, "").await;
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("nano.gguf"), model()).unwrap();
    let answers = [
        "The Corra app is open.",
        "Now Corra works.",
        "I made Corra faster.",
    ];
    said_and_answered(&hub, "make corra faster and fix the straigjt bug", &answers).await;

    let mut app = App::open(&url).await;
    let mut hear = async |dictation: &str| {
        hub.learn_words().await.unwrap();
        app.speak_in(dictation, 0, &burst(7, 0.9), true).await;
        loop {
            let d = app.next("dictated").await;
            if d["done"] == true && d["dictation"] == dictation {
                break d["settled"].clone();
            }
        }
    };
    assert_eq!(hear("a").await, "Corra");
    let told = std::fs::read_to_string(models.join("nano.gguf.told")).unwrap();
    assert_eq!(told, "Corra\nAtelier");

    let input = |text: &str| [InputPart::Dictated, InputPart::Text { text: text.into() }];
    corra_hub::dictation::sent(&hub, "dev", &input("Corra")).await;
    assert_eq!(hear("b").await, "Corra");
    corra_hub::dictation::sent(&hub, "dev", &input("Kora, please")).await;
    assert_eq!(hear("c").await, "Kora");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_speech_program_that_freezes_is_replaced_and_its_words_still_come() {
    let source = models_cut_off_once(Arc::default()).await;
    let (dir, _hub, url) = serve(source, "").await;
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("nano.gguf"), model()).unwrap();
    let freeze = models.join("nano.gguf.freeze");
    std::fs::write(&freeze, "").unwrap();

    let mut app = App::open(&url).await;
    app.speak(0, &burst(3, 0.9), true).await;
    let done = loop {
        let d = app.next("dictated").await;
        if d["done"] == true {
            break d;
        }
    };
    assert!(done["error"].is_null(), "{done}");
    assert_eq!(done["settled"], "three");
    assert!(!freeze.exists(), "the program never froze");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_model_stuck_repeating_itself_loses_no_word_and_ends_nothing() {
    let source = models_cut_off_once(Arc::default()).await;
    let (dir, _hub, url) = serve(source, "").await;
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("nano.gguf"), model()).unwrap();
    std::fs::write(models.join("nano.gguf.stuck"), "").unwrap();

    let mut app = App::open(&url).await;
    let mut from = 0;
    for (word, shown) in [(1, "one"), (2, "one two"), (3, "one two three")] {
        let said = [burst(word, 0.9), quiet(0.8)].concat();
        app.speak(from, &said, false).await;
        from += said.len();
        loop {
            let d = app.next("dictated").await;
            assert!(d["error"].is_null(), "{d}");
            let text = |part: &str| d[part].as_str().unwrap_or_default().to_string();
            if text("settled") + &text("rest") == shown {
                break;
            }
        }
    }
    app.speak(from, &burst(4, 0.9), true).await;
    let done = loop {
        let d = app.next("dictated").await;
        if d["done"] == true {
            break d;
        }
    };
    assert!(done["error"].is_null(), "{done}");
    assert_eq!(done["settled"], "one two three four no");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_model_that_isnt_the_right_file_is_never_used() {
    let source = models_cut_off_once(Arc::default()).await;
    let (dir, _hub, url) = serve(
        source,
        "0000000000000000000000000000000000000000000000000000000000000000",
    )
    .await;
    let mut app = App::open(&url).await;
    app.call(json!({ "op": "prepare_dictation" })).await;
    let speech = loop {
        let speech = app.next("speech").await["speech"].clone();
        if speech["getting"].is_null() {
            break speech;
        }
    };
    assert!(speech["error"].is_string());
    assert!(speech["ready"].is_null());
    let left = std::fs::read_dir(dir.path().join("models"))
        .unwrap()
        .count();
    assert_eq!(left, 0);
}
