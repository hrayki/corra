use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::routing::get;
use corra_hub::auth::AppState;
use corra_hub::blobs::sha256_hex;
use corra_hub::themes::{self, Shelf};
use serde_json::{Value, json};

const VERSION: &str = "a1b2c3d4e5f6";

fn theme(id: &str, files: &[(&str, &[u8])]) -> Value {
    let files: serde_json::Map<String, Value> = files
        .iter()
        .map(|(name, bytes)| {
            let file = json!({ "sha256": sha256_hex(bytes), "size": bytes.len() });
            (name.to_string(), file)
        })
        .collect();
    json!({
        "id": id, "version": VERSION, "api": 1, "name": "Harbor", "modes": ["dark"],
        "swatches": { "dark": { "bg": "#000000" } }, "files": files,
    })
}

fn publish(bucket: &Path, themes: &[Value]) {
    let list = json!({ "themes": themes }).to_string();
    std::fs::write(bucket.join("list.json"), list).unwrap();
}

fn put(bucket: &Path, id: &str, name: &str, bytes: &[u8]) {
    let dir = bucket.join(id).join(VERSION);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name), bytes).unwrap();
}

async fn hub(data: &Path, bucket: &Path) -> String {
    let built = corra_hub::build(corra_hub::Options {
        data: data.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let state = AppState {
        themes: Arc::new(Shelf::at(format!("file://{}", bucket.display()), data)),
        ..built.state
    };
    let routes = Router::new()
        .route("/themes", get(themes::list))
        .route("/themes/{id}/{version}/{file}", get(themes::file))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = corra_hub::finish(routes);
    tokio::spawn(async move { axum::serve(listener, app).await });
    base
}

async fn ids(base: &str) -> Vec<String> {
    let list: Vec<Value> = reqwest::get(format!("{base}/themes"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    list.iter()
        .map(|t| t["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn a_picked_theme_is_kept_and_still_served_when_the_bucket_is_gone() {
    let data = tempfile::tempdir().unwrap();
    let bucket = tempfile::tempdir().unwrap();
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
    let files: [(&str, &[u8]); 3] = [
        ("theme.css", b":root{--bg:#000}"),
        ("snow.svg", svg),
        ("scene.js", b"scene(() => {})"),
    ];
    for (name, bytes) in files {
        put(bucket.path(), "harbor", name, bytes);
    }
    publish(bucket.path(), &[theme("harbor", &files)]);

    let base = hub(data.path(), bucket.path()).await;
    assert_eq!(ids(&base).await, ["harbor"]);
    for (name, bytes) in files {
        let url = format!("{base}/themes/harbor/{VERSION}/{name}");
        let got = reqwest::get(url).await.unwrap();
        assert_eq!(got.status(), 200, "{name}");
        let policy = got.headers()["content-security-policy"].to_str().unwrap();
        assert!(policy.contains("sandbox"), "{name} opens outside a sandbox");
        let kind = got.headers()["content-type"].to_str().unwrap().to_owned();
        assert!(!kind.contains("javascript"), "{name} can run in the app");
        assert_eq!(&got.bytes().await.unwrap()[..], bytes);
    }

    std::fs::remove_dir_all(bucket.path()).unwrap();
    let again = hub(data.path(), bucket.path()).await;
    assert_eq!(ids(&again).await, ["harbor"]);
    let css = reqwest::get(format!("{again}/themes/harbor/{VERSION}/theme.css"))
        .await
        .unwrap();
    assert_eq!(css.text().await.unwrap(), ":root{--bg:#000}");
}

#[tokio::test]
async fn a_changed_file_or_a_broken_theme_never_reaches_the_app() {
    let data = tempfile::tempdir().unwrap();
    let bucket = tempfile::tempdir().unwrap();
    put(
        bucket.path(),
        "swapped",
        "theme.css",
        b"not what was published",
    );
    put(bucket.path(), "swapped", "extra.css", b"unlisted");
    let css: (&str, &[u8]) = ("theme.css", b":root{}");
    let mut newer = theme("newer", &[css]);
    newer["api"] = json!(2);
    publish(
        bucket.path(),
        &[
            newer,
            theme("../../etc", &[css]),
            theme("page", &[css, ("index.html", b"<script></script>")]),
            json!({ "id": "half" }),
            theme("swapped", &[css]),
        ],
    );

    let base = hub(data.path(), bucket.path()).await;
    assert_eq!(ids(&base).await, ["swapped"]);
    let status = async |name: &str| {
        let url = format!("{base}/themes/swapped/{VERSION}/{name}");
        reqwest::get(url).await.unwrap().status().as_u16()
    };
    assert_eq!(status("theme.css").await, 502);
    assert_eq!(status("extra.css").await, 404);
    assert_eq!(status("..%2F..%2F..%2Fcorra.db").await, 404);
    let kept = data.path().join("themes/swapped").join(VERSION);
    assert!(!kept.join("theme.css").exists());
}
