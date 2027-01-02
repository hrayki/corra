use std::net::SocketAddr;
use std::path::Path;

use base64::Engine;
use corra_hub::blobs::sha256_hex;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject, hash_token, new_token};
use corra_hub::shrink::Shrink;
use corra_proto::files::{CHUNK, Missing, SessionFile};
use corra_proto::*;
use futures_util::StreamExt;
use serde_json::json;

use super::schema::{fixture_of, migrate};

pub fn noise(n: usize, seed: u32) -> Vec<u8> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect()
}

pub async fn save_file(hub: &HubRef, thread: ThreadId, path: &str, bytes: &[u8]) {
    let mut chunks = vec![];
    for piece in bytes.chunks(CHUNK as usize) {
        let sha = sha256_hex(piece);
        hub.put_chunk(&sha, piece.to_vec().into()).await.unwrap();
        chunks.push(sha);
    }
    let file = SessionFile {
        path: path.into(),
        size: bytes.len() as u64,
        chunks,
    };
    hub.save_session_files(thread, None, vec![file])
        .await
        .unwrap()
        .unwrap();
}

pub async fn read_file(hub: &HubRef, thread: ThreadId, path: &str) -> Option<Vec<u8>> {
    let f = hub
        .session_files(thread, None)
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.path == path)?;
    let mut out = vec![];
    for sha in &f.chunks {
        let mut chunk = hub.session_chunk(thread, sha).await.unwrap().unwrap();
        while let Some(bytes) = chunk.next().await {
            out.extend(bytes.unwrap());
        }
    }
    assert_eq!(out.len() as u64, f.size, "{path}");
    Some(out)
}

pub fn said_with(id: &str, data: &str) -> serde_json::Value {
    json!({
        "kind": "item_completed",
        "turn": "t9",
        "item": {
            "id": id,
            "type": "user_message",
            "content": [
                { "type": "text", "text": "look" },
                { "type": "image", "media_type": "image/png", "data": data },
            ],
        },
    })
}

pub fn put_old_rows(
    db: &Path,
    thread: &str,
    files: &[(&str, Vec<Vec<u8>>)],
    events: &[serde_json::Value],
) {
    let c = corra_core::packed::open(db).unwrap();
    for (path, parts) in files {
        for (i, part) in parts.iter().enumerate() {
            c.execute(
                "INSERT INTO thread_files (thread, path, part, data) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![thread, path, i as i64, part],
            )
            .unwrap();
        }
    }
    let mut seq: i64 = c
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread = ?1",
            [thread],
            |r| r.get(0),
        )
        .unwrap();
    for data in events {
        seq += 1;
        c.execute(
            "INSERT INTO events (thread, seq, ts, kind, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                thread,
                seq,
                1_764_000_009_000i64 + seq,
                data["kind"].as_str().unwrap(),
                data.to_string()
            ],
        )
        .unwrap();
    }
    c.execute(
        "UPDATE threads SET last_seq = ?2 WHERE id = ?1",
        rusqlite::params![thread, seq],
    )
    .unwrap();
}

pub async fn shown(hub: &HubRef, db: &Path, thread: ThreadId) -> Vec<serde_json::Value> {
    let rows: Vec<String> = corra_core::packed::open(db)
        .unwrap()
        .prepare("SELECT data FROM events WHERE thread = ?1 ORDER BY seq")
        .unwrap()
        .query_map([thread.to_string()], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let mut out = vec![];
    for row in rows {
        let mut event: serde_json::Value = serde_json::from_str(&row).unwrap();
        for list in ["/input", "/item/content", "/item/output/images"] {
            let Some(serde_json::Value::Array(parts)) = event.pointer_mut(list) else {
                continue;
            };
            for part in parts {
                if part["type"] == "image" {
                    let data: String = part["data"].as_str().unwrap().split_whitespace().collect();
                    part["data"] = data.into();
                } else if part["type"] == "stored_image" {
                    let bytes = hub.blob(part["sha256"].as_str().unwrap()).await.unwrap();
                    *part = json!({
                        "type": "image",
                        "media_type": part["media_type"],
                        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                    });
                }
            }
        }
        out.push(event);
    }
    out
}

fn count(db: &Path, sql: &str, thread: &str) -> i64 {
    corra_core::packed::open(db)
        .unwrap()
        .query_row(sql, [thread], |r| r.get(0))
        .unwrap()
}

struct OldThread {
    dir: tempfile::TempDir,
    id: String,
    thread: ThreadId,
    files: Vec<(&'static str, Vec<u8>)>,
    picture: Vec<u8>,
}

fn old_thread() -> OldThread {
    let dir = fixture_of("corra-v28.db");
    let db = dir.path().join("corra.db");
    let id: String = corra_core::packed::open(&db)
        .unwrap()
        .query_row(
            "SELECT id FROM threads WHERE title = 'lead the fixture work'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let parts: Vec<Vec<u8>> = [1000, 70_000, 5, 130_000, CHUNK as usize]
        .iter()
        .enumerate()
        .map(|(i, n)| noise(*n, i as u32 + 10))
        .collect();
    let whole_db = noise(200_000, 3);
    let picture = noise(20_000, 4);
    let encoded = base64::engine::general_purpose::STANDARD.encode(&picture);
    let loose = format!("{}\n{}", &encoded[..40], &encoded[40..]);
    put_old_rows(
        &db,
        &id,
        &[
            ("logs/big.jsonl", parts.clone()),
            ("conv.db", vec![whole_db.clone()]),
        ],
        &[
            said_with("t9:a", &encoded),
            said_with("t9:b", &encoded),
            said_with("t9:c", &loose),
        ],
    );
    OldThread {
        thread: id.parse().unwrap(),
        id,
        dir,
        files: vec![
            ("conv.db", whole_db),
            ("logs/big.jsonl", parts.concat()),
            ("s.jsonl", b"{}\n".to_vec()),
        ],
        picture,
    }
}

async fn files_read_back(hub: &HubRef, old: &OldThread) {
    let listed: Vec<(String, u64, usize)> = hub
        .session_files(old.thread, None)
        .await
        .unwrap()
        .into_iter()
        .map(|f| (f.path, f.size, f.chunks.len()))
        .collect();
    let wanted: Vec<(String, u64, usize)> = old
        .files
        .iter()
        .map(|(path, bytes)| {
            let n = bytes.len() as u64;
            (path.to_string(), n, n.div_ceil(CHUNK) as usize)
        })
        .collect();
    assert_eq!(listed, wanted);
    for (path, bytes) in &old.files {
        assert_eq!(
            read_file(hub, old.thread, path).await.as_ref(),
            Some(bytes),
            "{path}"
        );
    }
}

fn second_part(e: &Event) -> Option<&InputPart> {
    let Event::ItemCompleted { item, .. } = e else {
        return None;
    };
    let ItemBody::UserMessage { content } = &item.body else {
        return None;
    };
    content.get(1)
}

#[tokio::test]
async fn an_old_thread_moves_its_files_when_touched_and_its_images_after() {
    let old = old_thread();
    let db = old.dir.path().join("corra.db");
    let hub = migrate(old.dir.path()).await;
    let before = shown(&hub, &db, old.thread).await;
    let waiting = "SELECT COUNT(*) FROM moving WHERE thread = ?1";
    assert_eq!(count(&db, waiting, &old.id), 1);

    files_read_back(&hub, &old).await;
    for (sql, n) in [
        ("SELECT COUNT(*) FROM thread_files WHERE thread = ?1", 0),
        (waiting, 1),
        ("SELECT COUNT(*) FROM event_blobs WHERE thread = ?1", 0),
    ] {
        assert_eq!(count(&db, sql, &old.id), n, "{sql}");
    }

    assert!(hub.move_old_data().await.unwrap());
    assert_eq!(
        shown(&hub, &db, old.thread).await,
        before,
        "events changed in the move"
    );
    let events = hub
        .db()
        .events_after(old.thread, 0, i64::MAX)
        .await
        .unwrap();
    let parts: Vec<Option<&InputPart>> = events[events.len() - 3..]
        .iter()
        .map(|e| second_part(&e.event))
        .collect();
    let stored = InputPart::StoredImage(corra_proto::images::ImageRef {
        media_type: "image/png".into(),
        sha256: sha256_hex(&old.picture),
        size: old.picture.len() as u64,
        name: None,
        width: None,
        height: None,
        path: None,
        thumb: None,
    });
    assert_eq!(parts, [Some(&stored), Some(&stored), Some(&stored)]);
    let sha = sha256_hex(&old.picture);
    let object = old.dir.path().join("blobs").join(&sha[..2]).join(&sha);
    assert_eq!(std::fs::read(object).unwrap(), old.picture);
    for (sql, n) in [
        ("SELECT COUNT(*) FROM thread_files WHERE thread = ?1", 0),
        (waiting, 0),
        ("SELECT COUNT(*) FROM event_blobs WHERE thread = ?1", 3),
        ("SELECT COUNT(*) FROM moving WHERE thread <> ?1", 0),
    ] {
        assert_eq!(count(&db, sql, &old.id), n, "{sql}");
    }

    drop(hub);
    let hub = migrate(old.dir.path()).await;
    assert_eq!(shown(&hub, &db, old.thread).await, before);
    files_read_back(&hub, &old).await;
}

#[tokio::test]
async fn an_old_thread_opened_before_the_move_reaches_it_shows_its_images() {
    let old = old_thread();
    let hub = migrate(old.dir.path()).await;
    let history = hub.history_before(old.thread, i64::MAX, 100).await.unwrap();
    let stored = history
        .events
        .iter()
        .filter_map(|e| second_part(&e.event))
        .filter(|p| matches!(p, InputPart::StoredImage(_)))
        .count();
    assert_eq!(
        stored, 3,
        "an image still inline would show as an unreadable event"
    );
}

#[tokio::test]
async fn an_old_threads_images_count_toward_what_its_agent_holds_once_moved() {
    let dir = fixture_of("corra-v28.db");
    let db = dir.path().join("corra.db");
    let id: String = corra_core::packed::open(&db)
        .unwrap()
        .query_row(
            "SELECT id FROM threads WHERE title = 'lead the fixture work'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let thread: ThreadId = id.parse().unwrap();
    let encoded = base64::engine::general_purpose::STANDARD.encode(noise(30_000, 7));
    let compacted = json!({
        "kind": "item_completed",
        "turn": "t9",
        "item": { "id": "t9:compact", "type": "compaction" },
    });
    put_old_rows(
        &db,
        &id,
        &[],
        &[
            said_with("t9:a", &encoded),
            compacted,
            said_with("t9:b", &encoded),
            said_with("t9:c", &encoded),
        ],
    );
    let hub = migrate(dir.path()).await;
    assert_eq!(hub.db().held_images(thread).await.unwrap().all.count, 0);

    assert!(hub.move_old_data().await.unwrap());
    let held = hub.db().held_images(thread).await.unwrap();
    assert_eq!(
        held.all.count, 3,
        "the message before the compaction counts as still held, then the two after it"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nine_old_threads_resumed_at_once_all_get_their_files() {
    let dir = fixture_of("corra-v28.db");
    let db = dir.path().join("corra.db");
    let ids: Vec<String> = (1..=9)
        .map(|i| format!("01a20000-0000-7000-8000-{i:012}"))
        .collect();
    {
        let c = corra_core::packed::open(&db).unwrap();
        for id in &ids {
            c.execute_batch(&format!(
                "CREATE TEMP TABLE copied AS SELECT * FROM threads LIMIT 1;
                 UPDATE copied SET id = '{id}';
                 INSERT INTO threads SELECT * FROM copied;
                 DROP TABLE copied;"
            ))
            .unwrap();
        }
    }
    for (i, id) in ids.iter().enumerate() {
        put_old_rows(
            &db,
            id,
            &[("conversations/c.db", vec![noise(8 << 20, i as u32)])],
            &[],
        );
    }
    let hub = migrate(dir.path()).await;
    let resumes = ids
        .iter()
        .map(|id| hub.session_files(id.parse().unwrap(), None));
    let listed = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        futures_util::future::join_all(resumes),
    )
    .await
    .expect("the resumes waited on each other");
    for files in listed {
        let files = files.unwrap();
        let db_file = files
            .iter()
            .find(|f| f.path == "conversations/c.db")
            .unwrap();
        assert_eq!(db_file.size, 8 << 20);
        assert_eq!(db_file.chunks.len(), (8 << 20) / CHUNK as usize);
    }
}

#[tokio::test]
async fn a_database_mostly_emptied_shrinks_and_keeps_its_rows() {
    let old = old_thread();
    let db = old.dir.path().join("corra.db");
    let hub = migrate(old.dir.path()).await;
    let big = corra_core::packed::open(&db).unwrap();
    big.execute_batch(
        "CREATE TABLE ballast (data BLOB);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100)
         INSERT INTO ballast SELECT randomblob(1 << 20) FROM n;
         PRAGMA wal_checkpoint(TRUNCATE);",
    )
    .unwrap();
    let full = std::fs::metadata(&db).unwrap().len();
    assert_eq!(hub.shrink_database().await.unwrap(), Shrink::NotNeeded);
    big.execute_batch("DROP TABLE ballast; PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    big.execute("UPDATE threads SET status = 'idle'", [])
        .unwrap();
    let running = |status: &str| {
        big.execute(
            "UPDATE threads SET status = ?2 WHERE id = ?1",
            [old.id.as_str(), status],
        )
        .unwrap();
    };

    running("running");
    let machine = hub
        .db()
        .thread(old.thread)
        .await
        .unwrap()
        .unwrap()
        .machine
        .unwrap();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    hub.attach_runner(machine, tx.clone(), Default::default())
        .await;
    assert_eq!(hub.shrink_database().await.unwrap(), Shrink::Moving);
    assert!(hub.move_old_data().await.unwrap());
    assert_eq!(hub.shrink_database().await.unwrap(), Shrink::TurnRunning);
    assert_eq!(std::fs::metadata(&db).unwrap().len(), full);
    hub.detach_runner(machine);
    assert_eq!(
        corra_hub::shrink::shrink(hub.db(), quiet(vec![], true), &Default::default())
            .await
            .unwrap(),
        Shrink::InUse
    );
    assert_eq!(std::fs::metadata(&db).unwrap().len(), full);
    let a_day_ago = corra_proto::now_ms() - 25 * 3600 * 1000;
    big.execute("UPDATE hub SET shrink_due_since = ?1", [a_day_ago])
        .unwrap();
    assert!(matches!(
        corra_hub::shrink::shrink(hub.db(), quiet(vec![], true), &Default::default())
            .await
            .unwrap(),
        Shrink::Rewritten(_)
    ));
    let small = std::fs::metadata(&db).unwrap().len();
    assert!(small < full / 10, "{full} -> {small}");
    files_read_back(&hub, &old).await;
    assert_eq!(hub.shrink_database().await.unwrap(), Shrink::NotNeeded);

    big.execute_batch(
        "CREATE TABLE ballast (data BLOB);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100)
         INSERT INTO ballast SELECT randomblob(1 << 20) FROM n;
         DROP TABLE ballast;
         PRAGMA wal_checkpoint(TRUNCATE);",
    )
    .unwrap();
    running("running");
    hub.attach_runner(machine, tx.clone(), Default::default())
        .await;
    let shrinking = tokio::spawn({
        let hub = hub.clone();
        async move {
            corra_hub::shrink::shrink(hub.db(), quiet(vec![machine], true), &Default::default())
                .await
                .unwrap()
        }
    });
    let mut written_meanwhile = 0;
    while !shrinking.is_finished() {
        hub.app_used();
        hub.note_sent(old.thread).await;
        written_meanwhile += usize::from(!shrinking.is_finished());
    }
    assert!(matches!(shrinking.await.unwrap(), Shrink::Reclaimed(_)));
    assert!(written_meanwhile > 0);
    let again = std::fs::metadata(&db).unwrap().len();
    assert!(again < full / 10, "{full} -> {again}");
    files_read_back(&hub, &old).await;
}

fn quiet(connected: Vec<corra_proto::MachineId>, app_in_use: bool) -> corra_hub::shrink::Quiet {
    corra_hub::shrink::Quiet {
        connected,
        app_in_use,
        moving: false,
    }
}

struct Rig {
    url: String,
    hub: HubRef,
    thread: ThreadId,
    owner: String,
    neighbour: String,
    stranger: String,
    strangers_thread: ThreadId,
}

async fn machine(hub: &HubRef, project: ProjectId) -> (MachineId, String) {
    let token = new_token("cm");
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: format!("m-{}", new_id().simple()),
            provider: EXISTING_PROVIDER.into(),
            project: Some(project),
            size: EXISTING_PROVIDER.into(),
            disk_gb: None,
            token_hash: hash_token(&token),
            provider_ref: None,
            status: MachineStatus::Offline,
            kind: None,
        })
        .await
        .unwrap();
    (m.id, token)
}

async fn thread_on(hub: &HubRef, project: ProjectId, machine: MachineId) -> ThreadId {
    let t = Thread {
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
    t.id
}

async fn rig(dir: &Path) -> Rig {
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: false,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    let app = corra_hub::finish(built.router);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let mut projects = vec![];
    for name in ["mine", "theirs"] {
        let p = hub
            .create_project(NewProject {
                name: name.into(),
                provider: Some(EXISTING_PROVIDER.into()),
                ..Default::default()
            })
            .await
            .unwrap();
        projects.push(p.id);
    }
    let (owner_id, owner) = machine(&hub, projects[0]).await;
    let (_, neighbour) = machine(&hub, projects[0]).await;
    let (stranger_id, stranger) = machine(&hub, projects[1]).await;
    Rig {
        url: format!("http://{addr}"),
        thread: thread_on(&hub, projects[0], owner_id).await,
        strangers_thread: thread_on(&hub, projects[1], stranger_id).await,
        hub,
        owner,
        neighbour,
        stranger,
    }
}

impl Rig {
    async fn put_chunk(&self, token: &str, thread: ThreadId, sha: &str, body: &[u8]) -> u16 {
        reqwest::Client::new()
            .put(format!("{}/runner/chunk/{thread}/{sha}", self.url))
            .bearer_auth(token)
            .body(body.to_vec())
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }

    async fn save(&self, token: &str, files: serde_json::Value) -> reqwest::Response {
        reqwest::Client::new()
            .put(format!("{}/runner/files/{}", self.url, self.thread))
            .bearer_auth(token)
            .json(&files)
            .send()
            .await
            .unwrap()
    }

    async fn get(&self, token: &str, path: &str) -> reqwest::Response {
        reqwest::Client::new()
            .get(format!("{}{path}", self.url))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn the_hub_keeps_only_chunks_that_match_their_hash_and_manifests_that_fit() {
    let dir = tempfile::tempdir().unwrap();
    let r = rig(dir.path()).await;
    let a = noise(CHUNK as usize, 1);
    let b = noise(500, 2);
    let (sa, sb) = (sha256_hex(&a), sha256_hex(&b));

    assert_eq!(r.put_chunk(&r.owner, r.thread, &sa, &b).await, 400);
    assert_eq!(
        r.put_chunk(
            &r.owner,
            r.thread,
            &sha256_hex(&[a.clone(), b.clone()].concat()),
            &[a.clone(), b.clone()].concat()
        )
        .await,
        400
    );
    assert_eq!(r.put_chunk(&r.owner, r.thread, &sa, &a).await, 204);

    let file = |size: usize, chunks: &[&str]| json!([{ "path": "s.jsonl", "size": size, "chunks": chunks }]);
    let missing = r.save(&r.owner, file(a.len() + b.len(), &[&sa, &sb])).await;
    assert_eq!(missing.status().as_u16(), 409);
    assert_eq!(
        missing.json::<Missing>().await.unwrap().missing,
        std::slice::from_ref(&sb)
    );
    assert_eq!(r.put_chunk(&r.owner, r.thread, &sb, &b).await, 204);
    for (size, chunks) in [
        (a.len() + b.len(), vec![sa.as_str()]),
        (a.len() + 9, vec![sa.as_str(), sb.as_str()]),
    ] {
        assert_eq!(
            r.save(&r.owner, file(size, &chunks))
                .await
                .status()
                .as_u16(),
            400
        );
    }
    let wrong_place =
        json!([{ "path": "../s.jsonl", "size": a.len() + b.len(), "chunks": [&sa, &sb] }]);
    assert_eq!(r.save(&r.owner, wrong_place).await.status().as_u16(), 400);
    assert_eq!(
        r.save(&r.owner, file(a.len() + b.len(), &[&sa, &sb]))
            .await
            .status()
            .as_u16(),
        200
    );
    assert_eq!(
        read_file(&r.hub, r.thread, "s.jsonl").await,
        Some([a, b].concat())
    );
}

#[tokio::test]
async fn a_save_writes_only_the_pieces_that_changed() {
    let dir = tempfile::tempdir().unwrap();
    let r = rig(dir.path()).await;
    let db = corra_core::packed::open(dir.path().join("corra.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE wrote (idx INTEGER);
         CREATE TRIGGER wrote_a_piece AFTER INSERT ON session_chunks BEGIN INSERT INTO wrote VALUES (NEW.idx); END;",
    )
    .unwrap();
    let wrote = || {
        let rows = "DELETE FROM wrote RETURNING idx";
        let mut q = db.prepare(rows).unwrap();
        let rows = q.query_map([], |r| r.get::<_, i64>(0)).unwrap();
        rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
    };
    let chunk = CHUNK as usize;
    let first = noise(3 * chunk + 100, 1);
    let longer = [first.clone(), noise(2 * chunk, 2)].concat();
    let other = [&first[..chunk], &noise(chunk, 3), &first[2 * chunk..]].concat();
    for (text, pieces) in [
        (&first, vec![0, 1, 2, 3]),
        (&longer, vec![3, 4, 5]),
        (&longer, vec![]),
        (&first, vec![3]),
        (&other, vec![1]),
        (&first, vec![1]),
    ] {
        let mut chunks = vec![];
        for piece in text.chunks(chunk) {
            let sha = sha256_hex(piece);
            r.put_chunk(&r.owner, r.thread, &sha, piece).await;
            chunks.push(sha);
        }
        let files = json!([{ "path": "s.jsonl", "size": text.len(), "chunks": chunks }]);
        assert_eq!(r.save(&r.owner, files).await.status().as_u16(), 200);
        assert_eq!(wrote(), pieces);
        let back = read_file(&r.hub, r.thread, "s.jsonl").await;
        assert!(back.as_ref() == Some(text));
        r.hub.sweep_blobs(now_ms()).await.unwrap();
    }
    let named = "SELECT count(*) FROM blobs JOIN session_chunks ON blob = sha256 WHERE orphaned_at IS NOT NULL";
    assert_eq!(db.query_row(named, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

const DAY: i64 = 24 * 3600 * 1000;

async fn sweep_after_packing(hub: &HubRef) -> usize {
    hub.sweep_blobs(now_ms()).await.unwrap();
    hub.sweep_blobs(now_ms() + 3 * DAY).await.unwrap()
}

#[tokio::test]
async fn a_thread_that_shares_a_packed_file_keeps_it_when_the_other_thread_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let r = rig(dir.path()).await;
    let text = noise(5 * CHUNK as usize + 10, 1);
    save_file(&r.hub, r.thread, "s.jsonl", &text).await;
    assert_eq!(
        r.hub.pack_session_files(now_ms() + 2 * DAY).await.unwrap(),
        1
    );
    assert_eq!(sweep_after_packing(&r.hub).await, 6);

    let first = r.hub.db().thread(r.thread).await.unwrap().unwrap();
    let fork = thread_on(&r.hub, first.project, first.machine.unwrap()).await;
    let longer = [text.as_slice(), &noise(CHUNK as usize, 2)].concat();
    let chunks: Vec<String> = longer.chunks(CHUNK as usize).map(sha256_hex).collect();
    let lacks = r.hub.missing_chunks(chunks.clone()).await.unwrap().missing;
    assert_eq!(lacks.len(), 2, "only what the fork added");
    for piece in longer.chunks(CHUNK as usize).skip(5) {
        let sha = sha256_hex(piece);
        r.hub.put_chunk(&sha, piece.to_vec().into()).await.unwrap();
    }
    let file = SessionFile {
        path: "fork.jsonl".into(),
        size: longer.len() as u64,
        chunks,
    };
    let saved = r.hub.save_session_files(fork, None, vec![file]).await;
    saved.unwrap().unwrap();
    r.hub.db().delete_thread(r.thread).await.unwrap();
    sweep_after_packing(&r.hub).await;
    assert!(read_file(&r.hub, fork, "fork.jsonl").await == Some(longer));
}

#[tokio::test]
async fn a_stretch_with_a_damaged_chunk_stays_as_it_is_while_others_are_packed() {
    let dir = tempfile::tempdir().unwrap();
    let r = rig(dir.path()).await;
    let (good, bad) = (noise(150_000, 1), noise(150_000, 2));
    save_file(&r.hub, r.thread, "good.db", &good).await;
    save_file(&r.hub, r.thread, "bad.db", &bad).await;
    let damaged = sha256_hex(&bad[CHUNK as usize..2 * CHUNK as usize]);
    let blob = dir.path().join("blobs").join(&damaged[..2]).join(&damaged);
    let whole = std::fs::read(&blob).unwrap();
    std::fs::write(&blob, &whole[1..]).unwrap();

    let later = now_ms() + 2 * DAY;
    assert_eq!(r.hub.pack_session_files(later).await.unwrap(), 1);
    assert_eq!(sweep_after_packing(&r.hub).await, 3);
    assert!(read_file(&r.hub, r.thread, "good.db").await == Some(good));
    std::fs::write(&blob, whole).unwrap();
    assert!(read_file(&r.hub, r.thread, "bad.db").await == Some(bad));
    assert_eq!(r.hub.pack_session_files(later).await.unwrap(), 1);
}

#[tokio::test]
async fn a_chunk_saved_while_its_stretch_is_packed_stays_the_new_one() {
    use corra_hub::session_files as files;
    let dir = tempfile::tempdir().unwrap();
    let r = rig(dir.path()).await;
    let chunk = CHUNK as usize;
    let before = noise(3 * chunk, 1);
    save_file(&r.hub, r.thread, "conv.db", &before).await;
    let db = corra_core::packed::open(dir.path().join("corra.db")).unwrap();
    let waiting = files::to_pack(&db, now_ms() + DAY).unwrap();
    let shas: Vec<String> = before.chunks(chunk).map(sha256_hex).collect();
    let packed = corra_host::packs::pack(&before).unwrap();
    let pack = r.hub.put_blob(packed).await.unwrap();

    let after = [&before[..chunk], &noise(chunk, 2), &before[2 * chunk..]].concat();
    save_file(&r.hub, r.thread, "conv.db", &after).await;
    files::pack_stretch(&db, &waiting[0], &shas, &pack).unwrap();
    assert!(read_file(&r.hub, r.thread, "conv.db").await == Some(after));
    let held = "SELECT count(*) FROM session_chunks WHERE blob = ?1";
    assert_eq!(
        db.query_row(held, [pack], |r| r.get::<_, i64>(0)).unwrap(),
        2
    );
}

#[tokio::test]
async fn a_sweep_deletes_everything_that_is_due() {
    let dir = tempfile::tempdir().unwrap();
    let r = rig(dir.path()).await;
    for i in 0..600u32 {
        r.hub.put_blob(i.to_le_bytes().to_vec()).await.unwrap();
    }
    assert_eq!(sweep_after_packing(&r.hub).await, 600);
}

#[tokio::test]
async fn a_machine_reads_only_its_projects_files_and_writes_only_its_own_threads() {
    let dir = tempfile::tempdir().unwrap();
    let r = rig(dir.path()).await;
    let mine = noise(700, 1);
    let theirs = noise(800, 2);
    let (sm, st) = (sha256_hex(&mine), sha256_hex(&theirs));
    save_file(&r.hub, r.thread, "s.jsonl", &mine).await;
    save_file(&r.hub, r.strangers_thread, "s.jsonl", &theirs).await;

    assert_eq!(r.put_chunk(&r.neighbour, r.thread, &sm, &mine).await, 401);
    assert_eq!(r.save(&r.neighbour, json!([])).await.status().as_u16(), 401);
    let listed = r
        .get(&r.neighbour, &format!("/runner/files/{}", r.thread))
        .await;
    assert_eq!(listed.status().as_u16(), 200);
    assert_eq!(
        listed.json::<Vec<SessionFile>>().await.unwrap()[0].chunks,
        std::slice::from_ref(&sm)
    );
    let chunk = r
        .get(&r.neighbour, &format!("/runner/chunk/{}/{sm}", r.thread))
        .await;
    assert_eq!(chunk.bytes().await.unwrap().to_vec(), mine);

    for path in [
        format!("/runner/files/{}", r.thread),
        format!("/runner/chunk/{}/{sm}", r.thread),
    ] {
        assert_eq!(
            r.get(&r.stranger, &path).await.status().as_u16(),
            401,
            "{path}"
        );
    }
    assert_eq!(
        r.get(&r.owner, &format!("/runner/chunk/{}/{st}", r.thread))
            .await
            .status()
            .as_u16(),
        404,
        "another thread's chunk came back through this one"
    );
}

fn lead_thread(db: &Path) -> String {
    corra_core::packed::open(db)
        .unwrap()
        .query_row(
            "SELECT id FROM threads WHERE title = 'lead the fixture work'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

fn stored(bytes: &[u8]) -> InputPart {
    InputPart::StoredImage(corra_proto::images::ImageRef {
        media_type: "image/png".into(),
        sha256: sha256_hex(bytes),
        size: bytes.len() as u64,
        name: None,
        width: None,
        height: None,
        path: None,
        thumb: None,
    })
}

pub fn said(id: &str, text: &str) -> serde_json::Value {
    json!({
        "kind": "item_completed",
        "turn": "t9",
        "item": { "id": id, "type": "user_message", "content": [{ "type": "text", "text": text }] },
    })
}

#[tokio::test]
async fn images_kept_inline_after_the_first_move_move_after_the_update_and_every_thread_is_counted()
{
    let dir = fixture_of("corra-v43.db");
    let db = dir.path().join("corra.db");
    let id = lead_thread(&db);
    let thread: ThreadId = id.parse().unwrap();
    let picture = noise(20_000, 5);
    let unreadable = b"not base64!".to_vec();
    put_old_rows(
        &db,
        &id,
        &[],
        &[
            said_with(
                "t9:a",
                &base64::engine::general_purpose::STANDARD.encode(&picture),
            ),
            said_with("t9:b", "not base64!"),
            said("t9:c", "and that's all"),
        ],
    );
    let hub = migrate(dir.path()).await;
    let threads = hub.db().threads().await.unwrap().len() as i64;
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM moving WHERE ?1 = ?1", ""),
        threads
    );

    assert!(hub.move_old_data().await.unwrap());
    let events = hub.db().events_after(thread, 0, i64::MAX).await.unwrap();
    let parts: Vec<Option<&InputPart>> = events[events.len() - 3..events.len() - 1]
        .iter()
        .map(|e| second_part(&e.event))
        .collect();
    assert_eq!(parts, [Some(&stored(&picture)), Some(&stored(&unreadable))]);
    assert_eq!(
        hub.blob(&sha256_hex(&unreadable)).await.unwrap(),
        unreadable,
        "data that isn't base64 is kept as it was"
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM held_images WHERE ?1 = ?1", ""),
        threads
    );
    let held = hub.db().held_images(thread).await.unwrap();
    assert_eq!(
        held.all.count, 3,
        "the fixture's own image and the two moved"
    );
    assert_eq!(
        held.newest.count, 0,
        "the newest message has no images, so none count as newest"
    );

    corra_core::packed::open(&db)
        .unwrap()
        .execute("DELETE FROM held_images WHERE thread = ?1", [&id])
        .unwrap();
    assert!(hub.move_old_data().await.unwrap());
    assert_eq!(hub.db().held_images(thread).await.unwrap(), held);
}

#[tokio::test]
async fn events_from_before_they_were_packed_are_packed_after_the_start_and_read_the_same() {
    let dir = fixture_of("corra-v89.db");
    let db = dir.path().join("corra.db");
    let lead = lead_thread(&db);
    let mut events: Vec<_> = (0..8)
        .map(|i| {
            said(
                &format!("t9:{i}"),
                &format!("line {i} of it\n").repeat(20_000),
            )
        })
        .collect();
    events.insert(4, said("t9:short", "hi"));
    put_old_rows(&db, &lead, &[], &events);
    let hub = migrate(dir.path()).await;
    let c = corra_core::packed::open(&db).unwrap();
    c.execute(
        "UPDATE events SET packed = substr(packed, 1, 2000) WHERE thread = ?1 AND json_extract(data, '$.item.id') = 't9:6'",
        [&lead],
    )
    .unwrap();
    let rows = || -> Vec<(String, i64, String)> {
        let mut q = c.prepare("SELECT thread, seq, data FROM events").unwrap();
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
        rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
    };
    let number = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    let (before, size) = (rows(), "SELECT SUM(octet_length(packed)) FROM events");
    assert!(number(size) > 1_900_000);
    assert!(number("SELECT COUNT(*) FROM events_to_pack") > 1);

    hub.pack_old_events().await.unwrap();
    assert!(rows() == before);
    assert!(number(size) < 100_000, "{} bytes", number(size));
    assert_eq!(number("SELECT COUNT(*) FROM events_to_pack"), 0);
}

#[tokio::test]
async fn a_fork_of_a_thread_not_yet_moved_gets_its_images_and_counts_only_its_own() {
    let dir = fixture_of("corra-v43.db");
    let db = dir.path().join("corra.db");
    let id = lead_thread(&db);
    let thread: ThreadId = id.parse().unwrap();
    let picture = noise(20_000, 6);
    let encoded = base64::engine::general_purpose::STANDARD.encode(&picture);
    let ended = |turn: &str| {
        serde_json::to_value(Event::TurnCompleted {
            turn: turn.into(),
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            resets_at: None,
            summary: None,
            anchor: Some(format!("m-{turn}")),
            session_lost: false,
        })
        .unwrap()
    };
    let mut first = said_with("t8:a", &encoded);
    first["turn"] = "t8".into();
    put_old_rows(
        &db,
        &id,
        &[],
        &[
            first,
            ended("t8"),
            said_with("t9:a", &encoded),
            said_with("t9:b", &encoded),
            ended("t9"),
        ],
    );
    let hub = migrate(dir.path()).await;
    let fork = hub.fork_thread(thread, Some("t8".into())).await.unwrap().id;
    let events = hub.db().events_after(fork, 0, i64::MAX).await.unwrap();
    let images: Vec<&InputPart> = events
        .iter()
        .filter_map(|e| second_part(&e.event))
        .collect();
    assert_eq!(images, [&stored(&picture)]);
    assert_eq!(
        hub.db().held_images(fork).await.unwrap().all.count,
        2,
        "the fixture's own image and the one before the fork"
    );
    assert_eq!(hub.db().held_images(thread).await.unwrap().all.count, 4);
}
