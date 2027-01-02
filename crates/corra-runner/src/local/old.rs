use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use corra_proto::*;
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use serde::Serialize;
use serde_json::Value;

const SCHEMA: &str = "
CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE threads (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    agent TEXT NOT NULL,
    cwd TEXT NOT NULL,
    settings TEXT NOT NULL,
    session_id TEXT,
    status TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    last_seq INTEGER NOT NULL DEFAULT 0,
    synced_thread INTEGER NOT NULL DEFAULT 0,
    pinned_at INTEGER,
    settled_at INTEGER,
    hidden_at INTEGER
);
CREATE TABLE events (
    thread_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    event TEXT NOT NULL,
    synced INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (thread_id, seq)
);
CREATE INDEX idx_events_unsynced ON events(synced, thread_id, seq);
CREATE TABLE folders (
    path TEXT PRIMARY KEY,
    last_used INTEGER NOT NULL
);
";

type Migration = fn(&Transaction) -> Result<()>;
const MIGRATIONS: &[Migration] = &[upgrade_tool_calls, keep_inline_images];

pub(crate) struct OldThread {
    pub id: ThreadId,
    pub title: String,
    pub agent: AgentKind,
    pub cwd: String,
    pub settings: AgentSettings,
    pub session_id: Option<String>,
    pub status: ThreadStatus,
    pub created_at: i64,
    pub updated_at: i64,
    pub synced_thread: bool,
    pub pinned_at: Option<i64>,
    pub settled_at: Option<i64>,
    pub hidden_at: Option<i64>,
}

impl OldThread {
    pub fn to_thread(&self, project: ProjectId, machine: MachineId) -> Thread {
        Thread {
            id: self.id,
            project,
            title: if self.title.trim().is_empty() {
                "Local thread".into()
            } else {
                self.title.clone()
            },
            agent: self.agent,
            machine: Some(machine),
            session_id: self.session_id.clone(),
            cwd: self.cwd.clone(),
            settings: self.settings.clone(),
            status: self.status,
            last_seq: 0,
            last_reply_seq: 0,
            seen_seq: 0,
            created_at: self.created_at,
            updated_at: self.updated_at,
            pinned_at: self.pinned_at,
            settled_at: self.settled_at,
            hidden_at: self.hidden_at,
            started_by: None,
            started_in: None,
            nested: false,
            worktree: None,
            rules: None,
        }
    }
}

pub(crate) struct OldData {
    pub threads: Vec<OldThread>,
    pub events: Vec<(ThreadId, i64, i64, Event)>,
    pub meta: Vec<(String, String)>,
    pub folders: Vec<(String, i64)>,
}

pub(crate) fn read(path: &Path) -> Result<OldData> {
    let mut conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;",
    )?;
    migrate(&mut conn)?;
    let threads = read_threads(&conn)?;
    let events = read_events(&conn)?;
    let meta = conn
        .prepare("SELECT key, value FROM meta")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let folders = conn
        .prepare("SELECT path, last_used FROM folders")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(OldData {
        threads,
        events,
        meta,
        folders,
    })
}

fn read_threads(conn: &Connection) -> Result<Vec<OldThread>> {
    let rows = conn
        .prepare(
            "SELECT id, title, agent, cwd, settings, session_id, status, created_at, updated_at, synced_thread, pinned_at, settled_at, hidden_at
             FROM threads ORDER BY created_at ASC, id ASC",
        )?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, i64>(9)?,
                r.get::<_, Option<i64>>(10)?,
                r.get::<_, Option<i64>>(11)?,
                r.get::<_, Option<i64>>(12)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = vec![];
    for row in rows {
        let (
            id,
            title,
            agent,
            cwd,
            settings,
            session_id,
            status,
            created_at,
            updated_at,
            synced_thread,
            pinned_at,
            settled_at,
            hidden_at,
        ) = row;
        let Ok(id) = id.parse::<ThreadId>() else {
            continue;
        };
        out.push(OldThread {
            id,
            title,
            agent: AgentKind::parse(&agent).unwrap_or(AgentKind::Claude),
            cwd,
            settings: serde_json::from_str(&settings).unwrap_or_default(),
            session_id: session_id.filter(|s| valid_session_id(s)),
            status: ThreadStatus::parse(&status),
            created_at,
            updated_at,
            synced_thread: synced_thread != 0,
            pinned_at,
            settled_at,
            hidden_at,
        });
    }
    Ok(out)
}

fn read_events(conn: &Connection) -> Result<Vec<(ThreadId, i64, i64, Event)>> {
    let rows = conn
        .prepare(
            "SELECT thread_id, seq, ts, event FROM events WHERE synced = 0 ORDER BY thread_id ASC, seq ASC",
        )?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = vec![];
    for (thread, seq, ts, raw) in rows {
        let Ok(id) = thread.parse::<ThreadId>() else {
            continue;
        };
        let Ok(event) = serde_json::from_str::<Event>(&raw) else {
            continue;
        };
        if let Event::Session { session_id, .. } = &event
            && !valid_session_id(session_id)
        {
            continue;
        }
        out.push((id, seq, ts, event));
    }
    Ok(out)
}

pub(crate) fn finish_move(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    {
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("the old local store has no file name")?
        .to_string();
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let old = parent.join(format!("{name}.old"));
    for suffix in ["-wal", "-shm"] {
        let from = parent.join(format!("{name}{suffix}"));
        if from.exists() {
            let to = parent.join(format!("{name}.old{suffix}"));
            std::fs::rename(&from, &to).with_context(|| format!("moving {}", from.display()))?;
            corra_host::private::file(&to)?;
        }
    }
    std::fs::rename(path, &old)
        .with_context(|| format!("moving {} to {}", path.display(), old.display()))?;
    corra_host::private::file(&old)?;
    Ok(())
}

pub(crate) fn migrate(conn: &mut Connection) -> Result<()> {
    let found: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let newest = MIGRATIONS.len() as i64 + 1;
    if found > newest {
        tracing::warn!(
            "the local store is at version {found}, which a newer runner made; this one knows up to {newest}"
        );
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut at = found;
    if at == 0 {
        let empty: bool = tx.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name IN ('threads', 'events'))",
            [],
            |r| r.get(0),
        )?;
        if empty {
            tx.execute_batch(SCHEMA)?;
        }
        at = 1;
    }
    for (migration, to) in MIGRATIONS.iter().zip(2..) {
        if at < to {
            migration(&tx).with_context(|| format!("moving the local store to version {to}"))?;
            at = to;
        }
    }
    if at != found {
        tx.pragma_update(None, "user_version", at)?;
    }
    tx.commit()?;
    Ok(())
}

fn upgrade_tool_calls(tx: &Transaction) -> Result<()> {
    let rows: Vec<(String, i64, String)> = tx
        .prepare(
            "SELECT thread_id, seq, event FROM events
             WHERE (json_extract(event, '$.kind') IN ('item_started', 'item_completed') AND json_extract(event, '$.item.type') = 'tool_call')
                OR (json_extract(event, '$.kind') = 'request' AND json_extract(event, '$.request.type') = 'tool_approval')",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut update = tx.prepare(
        "UPDATE events SET event = json_set(event, ?3, ?4) WHERE thread_id = ?1 AND seq = ?2",
    )?;
    let mut add_subagent = tx.prepare(
        "UPDATE events SET event = json_set(event, '$.item.subagent', json(?3)) WHERE thread_id = ?1 AND seq = ?2",
    )?;
    for (thread, seq, event) in rows {
        let v: serde_json::Value = serde_json::from_str(&event)
            .with_context(|| format!("reading event {seq} of thread {thread}"))?;
        let (path, name) = match v["item"]["name"].as_str() {
            Some(name) => ("$.item.name", name),
            None => (
                "$.request.tool",
                v["request"]["tool"].as_str().unwrap_or_default(),
            ),
        };
        let to = tool_name_v2(name);
        if to != name {
            update.execute(params![thread, seq, path, to])?;
        }
        if v["item"]["type"] == "tool_call"
            && v["item"]["subagent"].is_null()
            && matches!(to.as_str(), "Agent" | "Task")
        {
            let sub = SubagentV2::of(&v["item"]["input"]);
            add_subagent.execute(params![thread, seq, serde_json::to_string(&sub)?])?;
        }
    }
    Ok(())
}

fn tool_name_v2(raw: &str) -> String {
    let name = raw.trim();
    let name = name
        .strip_prefix("Run ")
        .filter(|n| n.starts_with("mcp_"))
        .unwrap_or(name);
    if let Some(rest) = name.strip_prefix("mcp__")
        && let Some((server, tool)) = rest.split_once("__")
        && !server.is_empty()
        && !tool.is_empty()
    {
        return format!("{server}.{tool}");
    }
    if let Some(rest) = name.strip_prefix("mcp_")
        && let Some((server, tool)) = rest.split_once('_')
        && !server.is_empty()
        && !tool.is_empty()
    {
        return format!("{server}.{tool}");
    }
    name.to_string()
}

#[derive(Serialize)]
struct SubagentV2 {
    description: String,
    prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    background: bool,
}

impl SubagentV2 {
    fn of(input: &serde_json::Value) -> SubagentV2 {
        let s = |k: &str| {
            input[k]
                .as_str()
                .filter(|v| !v.is_empty())
                .map(String::from)
        };
        SubagentV2 {
            description: s("description").unwrap_or_else(|| "Agent".into()),
            prompt: s("prompt").unwrap_or_default(),
            kind: s("subagent_type"),
            model: s("model"),
            effort: s("effort"),
            background: input["run_in_background"] == true,
        }
    }
}

fn keep_inline_images(tx: &Transaction) -> Result<()> {
    let shelf = crate::paths::shelf_dir();
    let rows: Vec<(String, i64)> = tx
        .prepare("SELECT thread_id, seq FROM events WHERE event LIKE '%\"type\":\"image\"%'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (thread, seq) in rows {
        let event: String = tx.query_row(
            "SELECT event FROM events WHERE thread_id = ?1 AND seq = ?2",
            params![thread, seq],
            |r| r.get(0),
        )?;
        let Ok(mut v) = serde_json::from_str::<Value>(&event) else {
            continue;
        };
        let mut kept = 0;
        for slot in inline_images_v3(&mut v) {
            let Some(found) = InlineV3::read(slot) else {
                continue;
            };
            if !found.readable {
                tracing::warn!(
                    thread,
                    seq,
                    "an old inline image isn't base64, so its blob keeps the text exactly as it was"
                );
            }
            *slot = serde_json::to_value(StoredImageV3::keep(&found, &shelf)?)?;
            kept += 1;
        }
        if kept > 0 {
            tx.execute(
                "UPDATE events SET event = ?3 WHERE thread_id = ?1 AND seq = ?2",
                params![thread, seq, v.to_string()],
            )?;
        }
    }
    Ok(())
}

struct InlineV3 {
    media_type: String,
    bytes: Vec<u8>,
    readable: bool,
}

impl InlineV3 {
    fn read(part: &Value) -> Option<InlineV3> {
        use base64::Engine;
        use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
        const LENIENT: GeneralPurpose = GeneralPurpose::new(
            &base64::alphabet::STANDARD,
            GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
        );
        let media_type = part.get("media_type")?.as_str()?.to_string();
        let data = part.get("data")?.as_str()?;
        let clean: Vec<u8> = data.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        Some(match LENIENT.decode(&clean) {
            Ok(bytes) => InlineV3 {
                media_type,
                bytes,
                readable: true,
            },
            Err(_) => InlineV3 {
                media_type,
                bytes: data.as_bytes().to_vec(),
                readable: false,
            },
        })
    }
}

fn inline_images_v3(v: &mut Value) -> Vec<&mut Value> {
    const LISTS: [&str; 3] = ["input", "content", "images"];
    fn is_inline(v: &Value) -> bool {
        let Value::Object(fields) = v else {
            return false;
        };
        fields.len() == 3
            && fields.get("type").and_then(Value::as_str) == Some("image")
            && fields.get("media_type").is_some_and(Value::is_string)
            && fields.get("data").is_some_and(Value::is_string)
    }
    fn walk<'a>(v: &'a mut Value, found: &mut Vec<&'a mut Value>) {
        match v {
            Value::Object(fields) => {
                for (key, field) in fields.iter_mut() {
                    if LISTS.contains(&key.as_str()) {
                        list(field, found);
                    } else {
                        walk(field, found);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, found);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }
    fn list<'a>(v: &'a mut Value, found: &mut Vec<&'a mut Value>) {
        let Value::Array(items) = v else {
            return walk(v, found);
        };
        for item in items {
            if is_inline(item) {
                found.push(item);
            } else {
                walk(item, found);
            }
        }
    }
    let mut found = vec![];
    if v.is_array() {
        list(v, &mut found);
    } else {
        walk(v, &mut found);
    }
    found
}

#[derive(Serialize)]
struct StoredImageV3 {
    #[serde(rename = "type")]
    kind: &'static str,
    media_type: String,
    sha256: String,
    size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thumb: Option<ThumbV3>,
}

#[derive(Serialize)]
struct ThumbV3 {
    media_type: &'static str,
    sha256: String,
    size: u64,
}

impl StoredImageV3 {
    fn keep(found: &InlineV3, shelf: &Path) -> Result<StoredImageV3> {
        let sha256 = shelve_v3(shelf, &found.bytes)?;
        let decoded = image::load_from_memory(&found.bytes).ok();
        let thumb = match &decoded {
            Some(image) => ThumbV3::of(image, shelf)?,
            None => None,
        };
        Ok(StoredImageV3 {
            kind: "stored_image",
            media_type: found.media_type.clone(),
            sha256,
            size: found.bytes.len() as u64,
            width: decoded.as_ref().map(image::DynamicImage::width),
            height: decoded.as_ref().map(image::DynamicImage::height),
            thumb,
        })
    }
}

impl ThumbV3 {
    fn of(image: &image::DynamicImage, shelf: &Path) -> Result<Option<ThumbV3>> {
        use image::codecs::jpeg::JpegEncoder;
        use image::codecs::png::{CompressionType, FilterType, PngEncoder};
        use image::imageops::thumbnail;
        use image::{DynamicImage, ImageEncoder};
        const EDGE: u32 = 384;
        let (width, height) = (image.width(), image.height());
        if width.max(height) <= EDGE {
            return Ok(None);
        }
        let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
        let by_edge = f64::from(EDGE) / w.max(h);
        let by_pixels = (f64::from(EDGE).powi(2) / (w * h)).sqrt();
        let s = by_edge.min(by_pixels).min(1.0);
        let fit = |n: f64| ((n * s).floor() as u32).max(1);
        let (w, h) = (fit(w), fit(h));
        let small = if let DynamicImage::ImageRgba8(p) = image {
            DynamicImage::ImageRgba8(thumbnail(p, w, h))
        } else if let DynamicImage::ImageRgb8(p) = image {
            DynamicImage::ImageRgb8(thumbnail(p, w, h))
        } else {
            DynamicImage::ImageRgb8(thumbnail(&image.to_rgb8(), w, h))
        };
        let mut bytes = Vec::new();
        let media_type = if small.color().has_alpha() {
            PngEncoder::new_with_quality(
                &mut bytes,
                CompressionType::Default,
                FilterType::Adaptive,
            )
            .write_image(
                small.as_bytes(),
                small.width(),
                small.height(),
                small.color().into(),
            )?;
            "image/png"
        } else {
            let rgb = small.to_rgb8();
            JpegEncoder::new_with_quality(&mut bytes, 78).write_image(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )?;
            "image/jpeg"
        };
        Ok(Some(ThumbV3 {
            media_type,
            sha256: shelve_v3(shelf, &bytes)?,
            size: bytes.len() as u64,
        }))
    }
}

fn shelve_v3(shelf: &Path, bytes: &[u8]) -> Result<String> {
    use sha2::{Digest, Sha256};
    let sha: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let dir = shelf.join(&sha[..2]);
    let path = dir.join(&sha);
    if path.is_file() {
        return Ok(sha);
    }
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!(".{}.{sha}", std::process::id()));
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, &path)?;
    Ok(sha)
}
