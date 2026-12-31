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
use corra_hub::hub::HubRef;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

const RATE: f32 = 16_000.0;
const SIZE: usize = 3_000_000;
const WORDS: [&str; 9] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight",
];

const SPEECH: &str = r#"#!/usr/bin/env python3
import json, math, os, struct, sys, time
WORDS = "zero one two three four five six seven eight".split()
if len(open(sys.argv[1], "rb").read()) != 3000000:
    sys.exit("not the model")
print('{"ready":true}', flush=True)
read = sys.stdin.buffer.read
while head := read(16):
    id, n = struct.unpack("<II", head[:8])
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
    print(json.dumps({"id": id, "ms": 60, "text": " ".join(["um,"] + said)}), flush=True)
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
        [kind("nano.gguf", sha256), kind("large.gguf", sha256)],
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
        let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        let pcm = base64::engine::general_purpose::STANDARD.encode(bytes);
        self.call(
            json!({ "op": "dictate", "dictation": "d", "from": from, "pcm": pcm, "last": last }),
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
