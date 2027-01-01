use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use corra_hub::blobs::{GRACE_MS, Store, sha256_hex};
use corra_hub::hub::HubRef;
use corra_hub::storage::Storage;
use corra_proto::files::{CHUNK, SessionFile};
use corra_proto::*;

use super::schema::{fixture_of, migrate_with};
use super::session_files::{noise, put_old_rows, said_with, shown};

struct Object {
    bytes: Bytes,
    checksum: Option<String>,
    modified_ms: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Gate {
    held: usize,
}

pub struct FakeBucket {
    objects: Mutex<BTreeMap<String, Object>>,
    refusal: Option<&'static str>,
    page: usize,
    down: AtomicBool,
    holding: Mutex<HashSet<String>>,
    pass: tokio::sync::Semaphore,
    gate: tokio::sync::watch::Sender<Gate>,
    conflicting: Mutex<HashSet<String>>,
    timing_out: Mutex<HashSet<String>>,
    held_heads: Mutex<std::collections::HashMap<String, Arc<tokio::sync::Semaphore>>>,
    late_heads: Mutex<std::collections::HashMap<String, Arc<tokio::sync::Semaphore>>>,
    heads_waiting: tokio::sync::watch::Sender<usize>,
}

impl FakeBucket {
    pub fn new(checks: bool) -> Arc<Self> {
        Self::refusing_with(checks.then_some("BadDigest"))
    }

    fn refusing_with(refusal: Option<&'static str>) -> Arc<Self> {
        Arc::new(FakeBucket {
            objects: Mutex::default(),
            refusal,
            page: 3,
            down: AtomicBool::new(false),
            holding: Mutex::default(),
            pass: tokio::sync::Semaphore::new(0),
            gate: tokio::sync::watch::Sender::default(),
            conflicting: Mutex::default(),
            timing_out: Mutex::default(),
            held_heads: Mutex::default(),
            late_heads: Mutex::default(),
            heads_waiting: tokio::sync::watch::Sender::default(),
        })
    }

    async fn wait_at_gate(&self) {
        self.gate.send_modify(|g| g.held += 1);
        self.pass.acquire().await.unwrap().forget();
        self.gate.send_modify(|g| g.held -= 1);
    }

    fn hold(&self, bytes: &[u8]) {
        let mut holding = self.holding.lock().unwrap();
        holding.extend(bytes.chunks(CHUNK as usize).map(sha256_hex));
    }

    fn holds(&self, key: &str) -> bool {
        let sha = key.rsplit('/').next().unwrap_or_default();
        self.holding.lock().unwrap().contains(sha)
    }

    fn open(&self) {
        self.holding.lock().unwrap().clear();
        self.pass.add_permits(1 << 20);
    }

    fn blob(&self, sha: &str) -> Option<Bytes> {
        self.objects
            .lock()
            .unwrap()
            .get(&format!("hub/blobs/{}/{sha}", &sha[..2]))
            .map(|o| o.bytes.clone())
    }

    fn blobs(&self) -> usize {
        self.objects
            .lock()
            .unwrap()
            .keys()
            .filter(|k| k.starts_with("hub/blobs/"))
            .count()
    }

    fn put_raw(&self, sha: &str, bytes: &[u8], modified_ms: i64) {
        self.objects.lock().unwrap().insert(
            format!("hub/blobs/{}/{sha}", &sha[..2]),
            Object {
                bytes: Bytes::copy_from_slice(bytes),
                checksum: None,
                modified_ms,
            },
        );
    }
}

fn iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

fn query(uri: &Uri, key: &str) -> Option<String> {
    uri.query()?.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| v.replace("%2F", "/").replace("%2f", "/"))
    })
}

fn bucket_error(code: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>{code}</Code></Error>"),
    )
        .into_response()
}

fn put(
    b: &FakeBucket,
    objects: &mut BTreeMap<String, Object>,
    key: String,
    headers: &HeaderMap,
    body: Bytes,
) -> Response {
    let header = |k: &str| headers.get(k).and_then(|v| v.to_str().ok());
    if b.timing_out.lock().unwrap().remove(&key) {
        return bucket_error("RequestTimeout");
    }
    let checksum = header("x-amz-checksum-sha256").map(str::to_string);
    if header("if-none-match") == Some("*") && b.conflicting.lock().unwrap().remove(&key) {
        objects.insert(
            key,
            Object {
                bytes: body,
                checksum,
                modified_ms: now_ms(),
            },
        );
        return StatusCode::CONFLICT.into_response();
    }
    if let Some(sum) = &checksum {
        let real = base64::engine::general_purpose::STANDARD
            .encode(<sha2::Sha256 as sha2::Digest>::digest(&body));
        if let Some(code) = b.refusal
            && *sum != real
        {
            return bucket_error(code);
        }
    }
    if header("if-none-match") == Some("*") && objects.contains_key(&key) {
        return StatusCode::PRECONDITION_FAILED.into_response();
    }
    objects.insert(
        key,
        Object {
            bytes: body,
            checksum,
            modified_ms: now_ms(),
        },
    );
    StatusCode::OK.into_response()
}

async fn handle(
    State(b): State<Arc<FakeBucket>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if method == Method::PUT && b.holds(uri.path()) {
        b.wait_at_gate().await;
    }
    if method == Method::HEAD {
        let key = uri.path().trim_start_matches('/').trim_start_matches("b/");
        let held = b.held_heads.lock().unwrap().remove(key);
        if let Some(gate) = held {
            b.heads_waiting.send_modify(|n| *n += 1);
            gate.acquire().await.unwrap().forget();
        }
    }
    if b.down.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let path = uri.path().trim_start_matches('/');
    let Some(key) = path
        .strip_prefix("b/")
        .filter(|k| !k.is_empty())
        .map(str::to_string)
    else {
        return list(&b, &uri);
    };
    if method == Method::PUT && !headers.contains_key("content-length") {
        return StatusCode::LENGTH_REQUIRED.into_response();
    }
    let late = if method == Method::HEAD {
        b.late_heads.lock().unwrap().remove(&key)
    } else {
        None
    };
    let answer = respond(&b, &method, key, &headers, body);
    if let Some(gate) = late {
        b.heads_waiting.send_modify(|n| *n += 1);
        gate.acquire().await.unwrap().forget();
    }
    answer
}

fn respond(
    b: &FakeBucket,
    method: &Method,
    key: String,
    headers: &HeaderMap,
    body: Bytes,
) -> Response {
    let header = |k: &str| headers.get(k).and_then(|v| v.to_str().ok());
    let mut objects = b.objects.lock().unwrap();
    match *method {
        Method::PUT => put(b, &mut objects, key, headers, body),
        Method::GET => match objects.get(&key) {
            Some(o) => {
                let at = std::time::UNIX_EPOCH + Duration::from_millis(o.modified_ms as u64);
                (
                    [
                        ("etag", format!("\"{}\"", sha256_hex(&o.bytes))),
                        ("last-modified", httpdate::fmt_http_date(at)),
                    ],
                    o.bytes.clone(),
                )
                    .into_response()
            }
            None => StatusCode::NOT_FOUND.into_response(),
        },
        Method::HEAD => match objects.get(&key) {
            Some(o) => {
                let mut r = (
                    StatusCode::OK,
                    [("content-length", o.bytes.len().to_string())],
                )
                    .into_response();
                if header("x-amz-checksum-mode") == Some("ENABLED")
                    && let Some(sum) = &o.checksum
                {
                    r.headers_mut()
                        .insert("x-amz-checksum-sha256", sum.parse().unwrap());
                }
                r
            }
            None => StatusCode::NOT_FOUND.into_response(),
        },
        Method::DELETE => {
            objects.remove(&key);
            StatusCode::NO_CONTENT.into_response()
        }
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}

fn list(b: &FakeBucket, uri: &Uri) -> Response {
    let prefix = query(uri, "prefix").unwrap_or_default();
    let after = query(uri, "continuation-token").unwrap_or_default();
    let objects = b.objects.lock().unwrap();
    let keys: Vec<(&String, &Object)> = objects
        .iter()
        .filter(|(k, _)| k.starts_with(&prefix) && **k > after)
        .take(b.page + 1)
        .collect();
    let more = keys.len() > b.page;
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>b</Name>"#,
    );
    for (k, o) in keys.iter().take(b.page) {
        xml += &format!(
            "<Contents><Key>{k}</Key><LastModified>{}</LastModified><Size>{}</Size></Contents>",
            iso(o.modified_ms),
            o.bytes.len()
        );
    }
    xml += &format!("<IsTruncated>{more}</IsTruncated>");
    if more {
        xml += &format!(
            "<NextContinuationToken>{}</NextContinuationToken>",
            keys[b.page - 1].0
        );
    }
    xml += "</ListBucketResult>";
    xml.into_response()
}

pub async fn serve(fake: Arc<FakeBucket>) -> Arc<Storage> {
    let app = axum::Router::new()
        .fallback(handle)
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(fake);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Storage::new(corra_proto::launcher::Storage {
        endpoint,
        bucket: "b".into(),
        access_key: "key".into(),
        secret_key: "secret".into(),
        region: "auto".into(),
        prefix: "hub".into(),
    })
    .unwrap()
}

struct Old {
    dir: tempfile::TempDir,
    hub: HubRef,
    thread: ThreadId,
    id: String,
    files: Vec<(&'static str, Vec<u8>)>,
}

async fn old_thread(fake: &Arc<FakeBucket>, db_parts: usize, images: usize) -> Old {
    let dir = fixture_of("corra-v28.db");
    let db = dir.path().join("corra.db");
    let id: String = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT id FROM threads WHERE title = 'lead the fixture work'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let parts: Vec<Vec<u8>> = (0..db_parts)
        .map(|i| noise(4 << 20, i as u32 + 100))
        .collect();
    let log = noise(300_000, 7);
    let encoded = base64::engine::general_purpose::STANDARD.encode(noise(100_000, 8));
    let events: Vec<serde_json::Value> = (0..images)
        .map(|i| said_with(&format!("t9:{i}"), &encoded))
        .collect();
    put_old_rows(
        &db,
        &id,
        &[
            ("conversations/c.db", parts.clone()),
            ("brain/c/notes.jsonl", vec![log.clone()]),
        ],
        &events,
    );
    let store = Store::new(dir.path(), Some(serve(fake.clone()).await));
    let hub = migrate_with(dir.path(), store).await;
    Old {
        thread: id.parse().unwrap(),
        id,
        hub,
        dir,
        files: vec![
            ("brain/c/notes.jsonl", log),
            ("conversations/c.db", parts.concat()),
            ("s.jsonl", b"{}\n".to_vec()),
        ],
    }
}

fn same_files(fake: &FakeBucket, listed: &[SessionFile], old: &Old) {
    let got: Vec<(String, Vec<u8>)> = listed
        .iter()
        .map(|f| {
            let bytes = f
                .chunks
                .iter()
                .flat_map(|c| fake.blob(c).unwrap().to_vec())
                .collect();
            (f.path.clone(), bytes)
        })
        .collect();
    let paths = |files: &[(String, Vec<u8>)]| -> Vec<(String, usize)> {
        files.iter().map(|(p, b)| (p.clone(), b.len())).collect()
    };
    let want: Vec<(String, Vec<u8>)> = old
        .files
        .iter()
        .map(|(p, b)| (p.to_string(), b.clone()))
        .collect();
    assert_eq!(paths(&got), paths(&want));
    for ((path, got), (_, want)) in got.iter().zip(&want) {
        assert!(got == want, "{path} came back different");
    }
}

fn count(old: &Old, sql: &str) -> i64 {
    rusqlite::Connection::open(old.dir.path().join("corra.db"))
        .unwrap()
        .query_row(sql, [&old.id], |r| r.get(0))
        .unwrap()
}

async fn within<T>(what: &str, f: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), f)
        .await
        .unwrap_or_else(|_| panic!("waited too long for {what}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resume_during_the_move_gets_every_file_once_the_bucket_answers() {
    let fake = FakeBucket::new(true);
    let old = old_thread(&fake, 6, 12).await;
    let before = shown(&old.hub, &old.dir.path().join("corra.db"), old.thread).await;
    fake.hold(&old.files[1].1);
    let mut gate = fake.gate.subscribe();
    let mover = {
        let hub = old.hub.clone();
        tokio::spawn(async move { hub.move_old_data().await.unwrap() })
    };
    within(
        "the move to wait on the bucket",
        gate.wait_for(|g| g.held >= 1),
    )
    .await
    .unwrap();

    let mut resume = std::pin::pin!(old.hub.session_files(old.thread, None));
    let first = std::future::poll_fn(|cx| std::task::Poll::Ready(resume.as_mut().poll(cx))).await;
    assert!(first.is_pending());
    fake.open();
    let listed = within("the resume", resume).await.unwrap();
    same_files(&fake, &listed, &old);
    assert_eq!(
        count(&old, "SELECT COUNT(*) FROM thread_files WHERE thread = ?1"),
        0
    );

    assert!(within("the rest of the move", mover).await.unwrap());
    assert_eq!(
        count(&old, "SELECT COUNT(*) FROM event_blobs WHERE thread = ?1"),
        12
    );
    assert_eq!(
        shown(&old.hub, &old.dir.path().join("corra.db"), old.thread).await,
        before
    );
}

#[tokio::test]
async fn the_hub_keeps_no_blobs_in_a_bucket_that_skips_checksums() {
    for refusal in [None, Some("InvalidRequest")] {
        let fake = FakeBucket::refusing_with(refusal);
        let old = old_thread(&fake, 1, 1).await;
        assert!(old.hub.session_files(old.thread, None).await.is_err());
        assert!(!old.hub.move_old_data().await.unwrap());
        assert!(old.hub.put_blob(noise(10, 1)).await.is_err());
        assert_eq!(fake.blobs(), 0);
        assert_eq!(
            count(&old, "SELECT COUNT(*) FROM thread_files WHERE thread = ?1"),
            3
        );
    }
}

#[tokio::test]
async fn a_chunk_is_adopted_only_when_the_bucket_holds_its_sha256() {
    let fake = FakeBucket::new(true);
    let old = old_thread(&fake, 0, 0).await;
    let now = now_ms();
    let unchecked = noise(100, 1);
    let sha = sha256_hex(&unchecked);
    fake.put_raw(&sha, &unchecked, now);
    assert!(
        !old.hub
            .adopt_blob(&sha, unchecked.len() as u64)
            .await
            .unwrap()
    );
    assert_eq!(
        old.hub.blob_sizes(vec![sha.clone()]).await.unwrap(),
        vec![None]
    );

    let checked = noise(100, 2);
    let sha = sha256_hex(&checked);
    fake.put_raw(&sha, &checked, now);
    fake.objects
        .lock()
        .unwrap()
        .get_mut(&format!("hub/blobs/{}/{sha}", &sha[..2]))
        .unwrap()
        .checksum = Some(
        base64::engine::general_purpose::STANDARD
            .encode(<sha2::Sha256 as sha2::Digest>::digest(&checked)),
    );
    assert!(
        old.hub
            .adopt_blob(&sha, checked.len() as u64)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_save_checks_its_chunks_in_the_bucket_several_at_a_time() {
    let fake = FakeBucket::new(true);
    let old = old_thread(&fake, 0, 0).await;
    let answer = Arc::new(tokio::sync::Semaphore::new(0));
    let files: Vec<corra_proto::files::SessionFile> = (0..2)
        .map(|i| {
            let bytes = noise(1000, 200 + i);
            let sha = sha256_hex(&bytes);
            fake.put_raw(&sha, &bytes, now_ms());
            let key = format!("hub/blobs/{}/{sha}", &sha[..2]);
            fake.objects.lock().unwrap().get_mut(&key).unwrap().checksum = Some(
                base64::engine::general_purpose::STANDARD
                    .encode(<sha2::Sha256 as sha2::Digest>::digest(&bytes)),
            );
            fake.held_heads.lock().unwrap().insert(key, answer.clone());
            corra_proto::files::SessionFile {
                path: format!("steps/{i}.txt"),
                size: 1000,
                chunks: vec![sha],
            }
        })
        .collect();
    let saving = tokio::spawn({
        let (hub, thread) = (old.hub.clone(), old.thread);
        async move { hub.save_session_files(thread, None, files).await }
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        fake.heads_waiting.subscribe().wait_for(|n| *n == 2),
    )
    .await
    .expect("the second chunk waited for the first one's answer")
    .unwrap();
    answer.add_permits(2);
    saving.await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn a_move_cut_off_by_the_bucket_keeps_the_old_rows_and_finishes_later() {
    let fake = FakeBucket::new(true);
    let old = old_thread(&fake, 2, 3).await;
    let rows = "SELECT COUNT(*) FROM thread_files WHERE thread = ?1";
    let before = count(&old, rows);
    assert!(old.hub.put_blob(noise(10, 1)).await.is_ok());
    fake.down.store(true, Ordering::SeqCst);
    assert!(!old.hub.move_old_data().await.unwrap());
    assert_eq!(count(&old, rows), before);
    fake.down.store(false, Ordering::SeqCst);
    assert!(old.hub.move_old_data().await.unwrap());
    let listed = old.hub.session_files(old.thread, None).await.unwrap();
    same_files(&fake, &listed, &old);
    assert_eq!(
        count(&old, "SELECT COUNT(*) FROM event_blobs WHERE thread = ?1"),
        3
    );
}

#[tokio::test]
async fn chunks_sent_by_link_and_never_saved_go_after_the_grace_period() {
    let fake = FakeBucket::new(true);
    let old = old_thread(&fake, 0, 0).await;
    let now = now_ms();
    let used = noise(CHUNK as usize, 1);
    super::session_files::save_file(&old.hub, old.thread, "s.jsonl", &used).await;
    let mut kept = vec![sha256_hex(&used)];
    let mut dropped = vec![];
    for i in 0..7 {
        let bytes = noise(100, 10 + i);
        let sha = sha256_hex(&bytes);
        let at = if i % 2 == 0 {
            now - GRACE_MS - 1000
        } else {
            now
        };
        fake.put_raw(&sha, &bytes, at);
        if i % 2 == 0 {
            dropped.push(sha);
        } else {
            kept.push(sha);
        }
    }
    let swept = old.hub.sweep_blobs(now).await.unwrap();
    assert_eq!(swept, dropped.len());
    for sha in &dropped {
        assert!(fake.blob(sha).is_none(), "{sha} outlived its grace");
    }
    for sha in &kept {
        assert!(fake.blob(sha).is_some(), "{sha} went too soon");
    }
    assert_eq!(old.hub.blob_sizes(dropped).await.unwrap(), vec![None; 4]);
}

#[tokio::test]
async fn a_runner_gets_a_link_to_the_pack_its_chunks_are_in_and_can_renew_it() {
    let fake = FakeBucket::new(true);
    let old = old_thread(&fake, 0, 0).await;
    let text = noise(3 * CHUNK as usize, 1);
    let thread = old.thread;
    super::session_files::save_file(&old.hub, thread, "conv.db", &text).await;
    let chunks: Vec<String> = text.chunks(CHUNK as usize).map(sha256_hex).collect();
    let links = old.hub.chunk_links(thread, chunks.clone()).await.unwrap();
    assert!(
        links
            .links
            .keys()
            .eq(chunks.iter().collect::<BTreeSet<_>>())
    );
    assert!(links.packed.is_empty());

    let later = now_ms() + 2 * 24 * 3600 * 1000;
    old.hub.pack_session_files(later).await.unwrap();
    let links = old.hub.chunk_links(thread, chunks.clone()).await.unwrap();
    let places: Vec<_> = chunks.iter().map(|sha| &links.packed[sha]).collect();
    let pack = &places[0].pack;
    assert!(places.iter().all(|p| p.pack == *pack));
    assert_eq!(places.iter().map(|p| p.at).collect::<Vec<_>>(), [0, 1, 2]);
    assert_eq!(links.links.keys().collect::<Vec<_>>(), [pack]);
    let packed = reqwest::get(&links.links[pack]).await.unwrap();
    let packed = packed.bytes().await.unwrap();
    assert!(corra_host::packs::unpack(&packed, 3 * CHUNK).unwrap() == text);
    let again = old.hub.chunk_links(thread, vec![pack.clone()]).await;
    assert!(again.unwrap().links.contains_key(pack));
}

#[tokio::test]
async fn files_left_in_the_blob_folder_go_after_the_grace_period() {
    let dir = fixture_of("corra-v28.db");
    let hub = super::schema::migrate(dir.path()).await;
    let now = now_ms();
    let kept = hub.put_blob(noise(100, 1)).await.unwrap();
    let mut left = vec![];
    for (i, age) in [GRACE_MS + 1000, 1000].into_iter().enumerate() {
        let bytes = noise(100, 2 + i as u32);
        let sha = sha256_hex(&bytes);
        let path = dir.path().join("blobs").join(&sha[..2]).join(&sha);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let at = std::time::UNIX_EPOCH + Duration::from_millis((now - age) as u64);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(at)
            .unwrap();
        left.push(path);
    }
    assert_eq!(hub.sweep_blobs(now).await.unwrap(), 1);
    assert!(!left[0].exists());
    assert!(left[1].exists());
    assert_eq!(hub.blob(&kept).await.unwrap(), noise(100, 1));
}

#[tokio::test(start_paused = true)]
async fn a_reader_slower_than_two_minutes_still_gets_the_whole_blob_from_the_bucket() {
    use futures_util::StreamExt;
    let storage = serve(FakeBucket::new(true)).await;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path(), Some(storage));
    let data = noise(8 << 20, 7);
    let sha = sha256_hex(&data);
    store
        .write(&sha, corra_hub::blobs::Content::Bytes(data.clone().into()))
        .await
        .unwrap();
    let mut reading = store.open(&sha).await.unwrap();
    let mut got = vec![];
    let mut chunks = 0;
    while let Some(chunk) = reading.next().await {
        got.extend_from_slice(&chunk.unwrap());
        chunks += 1;
        if chunks <= 6 {
            tokio::time::advance(Duration::from_secs(30)).await;
        }
    }
    assert!(chunks > 6);
    assert_eq!(got.len(), data.len());
    assert!(got == data);
}

fn blob_rows(old: &Old, sha: &str) -> i64 {
    rusqlite::Connection::open(old.dir.path().join("corra.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM blobs WHERE sha256 = ?1", [sha], |r| {
            r.get(0)
        })
        .unwrap()
}

#[tokio::test]
async fn a_blob_another_writer_is_putting_at_the_same_time_is_checked_and_kept() {
    let fake = FakeBucket::new(true);
    let old = old_thread(&fake, 1, 0).await;
    fake.open();
    let bytes = noise(1000, 77);
    let sha = sha256_hex(&bytes);
    fake.conflicting
        .lock()
        .unwrap()
        .insert(format!("hub/blobs/{}/{sha}", &sha[..2]));
    assert_eq!(old.hub.put_blob(bytes).await.unwrap(), sha);
    assert_eq!(blob_rows(&old, &sha), 1);
}

#[tokio::test]
async fn a_blob_whose_bytes_the_bucket_stopped_waiting_for_is_sent_again() {
    let fake = FakeBucket::new(true);
    let old = old_thread(&fake, 1, 0).await;
    fake.open();
    let bytes = noise(1000, 81);
    let sha = sha256_hex(&bytes);
    fake.timing_out
        .lock()
        .unwrap()
        .insert(format!("hub/blobs/{}/{sha}", &sha[..2]));
    assert_eq!(old.hub.put_blob(bytes.clone()).await.unwrap(), sha);
    assert_eq!(fake.blob(&sha).as_deref(), Some(&bytes[..]));
}

#[tokio::test]
async fn a_blob_adopted_while_it_is_being_stored_ends_up_in_the_bucket() {
    let fake = FakeBucket::new(true);
    let old = old_thread(&fake, 1, 0).await;
    fake.open();
    let bytes = noise(1000, 79);
    let sha = sha256_hex(&bytes);
    let head = Arc::new(tokio::sync::Semaphore::new(0));
    fake.held_heads
        .lock()
        .unwrap()
        .insert(format!("hub/blobs/{}/{sha}", &sha[..2]), head.clone());
    let adopting = tokio::spawn({
        let (hub, sha) = (old.hub.clone(), sha.clone());
        async move { hub.adopt_blob(&sha, 1000).await }
    });
    fake.heads_waiting
        .subscribe()
        .wait_for(|n| *n == 1)
        .await
        .unwrap();
    let storing = tokio::spawn({
        let (hub, bytes) = (old.hub.clone(), bytes.clone());
        async move { hub.put_blob(bytes).await }
    });
    head.add_permits(1);
    assert!(!adopting.await.unwrap().unwrap());
    assert_eq!(storing.await.unwrap().unwrap(), sha);
    assert_eq!(fake.blob(&sha).as_deref(), Some(&bytes[..]));
    assert_eq!(blob_rows(&old, &sha), 1);
}

#[tokio::test]
async fn a_blob_the_bucket_holds_wrongly_is_not_recorded() {
    let fake = FakeBucket::new(true);
    let old = old_thread(&fake, 1, 0).await;
    fake.open();
    let bytes = noise(1000, 78);
    let sha = sha256_hex(&bytes);
    fake.put_raw(&sha, b"something else", now_ms());
    assert!(old.hub.put_blob(bytes).await.is_err());
    assert_eq!(blob_rows(&old, &sha), 0);
}

async fn old_and_unrecorded(
    fake: &FakeBucket,
    old: &Old,
    seed: u32,
) -> (Vec<u8>, String, Arc<tokio::sync::Semaphore>) {
    let bytes = noise(1000, seed);
    let sha = old.hub.put_blob(bytes.clone()).await.unwrap();
    rusqlite::Connection::open(old.dir.path().join("corra.db"))
        .unwrap()
        .execute("DELETE FROM blobs WHERE sha256 = ?1", [&sha])
        .unwrap();
    let key = format!("hub/blobs/{}/{sha}", &sha[..2]);
    fake.objects
        .lock()
        .unwrap()
        .get_mut(&key)
        .unwrap()
        .modified_ms = now_ms() - GRACE_MS - 60_000;
    let answer = Arc::new(tokio::sync::Semaphore::new(0));
    fake.late_heads.lock().unwrap().insert(key, answer.clone());
    (bytes, sha, answer)
}

#[tokio::test]
async fn a_chunk_adopted_or_stored_again_while_the_sweeper_lists_it_stays_in_the_bucket() {
    for (seed, adopts) in [(83, true), (84, false)] {
        let fake = FakeBucket::new(true);
        let old = old_thread(&fake, 1, 0).await;
        fake.open();
        let (bytes, sha, answer) = old_and_unrecorded(&fake, &old, seed).await;
        let keeping = tokio::spawn({
            let (hub, sha, bytes) = (old.hub.clone(), sha.clone(), bytes.clone());
            async move {
                if adopts {
                    hub.adopt_blob(&sha, 1000).await.unwrap()
                } else {
                    hub.put_blob(bytes).await.unwrap() == sha
                }
            }
        });
        fake.heads_waiting
            .subscribe()
            .wait_for(|n| *n == 1)
            .await
            .unwrap();
        assert_eq!(old.hub.sweep_blobs(now_ms()).await.unwrap(), 0);
        answer.add_permits(1);
        assert!(keeping.await.unwrap());
        assert_eq!(blob_rows(&old, &sha), 1);
        assert_eq!(fake.blob(&sha).as_deref(), Some(&bytes[..]));
    }
}

#[tokio::test]
async fn a_lease_ages_by_the_buckets_clock_not_by_each_hubs_own() {
    use corra_hub::storage::{Cond, Lease, LeaseStore, Put};
    let bucket = FakeBucket::new(true);
    let st = serve(bucket.clone()).await;
    let slow_clock = Lease {
        holder: "one".into(),
        at: now_ms() - 600_000,
        released: false,
        access_ends: 0,
    };
    assert_eq!(st.put(&slow_clock, Cond::Absent).await.unwrap(), Put::Done);
    let age = st.get().await.unwrap().unwrap().age_ms;
    assert!((0..60_000).contains(&age), "{age}");

    let key = "hub/lease.json";
    bucket
        .objects
        .lock()
        .unwrap()
        .get_mut(key)
        .unwrap()
        .modified_ms -= 600_000;
    let age = st.get().await.unwrap().unwrap().age_ms;
    assert!(age >= 600_000, "{age}");
}
