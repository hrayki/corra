use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};

const PROMPT: &str = "grok-system-prompt";
const PROMPT_FIELD: u8 = 0x12;
const CONTEXT_FIELD: u64 = 5;
const RULES: [&str; 2] = ["<human_rules>\n", "\n</human_rules>"];

fn home() -> PathBuf {
    match std::env::var_os("GROK_HOME").filter(|h| !h.is_empty()) {
        Some(home) => PathBuf::from(home),
        None => crate::paths::home().join(".grok"),
    }
}

pub fn sessions() -> PathBuf {
    home().join("agent-host/sessions")
}

pub fn files(session: &str) -> Vec<PathBuf> {
    if !corra_proto::valid_session_id(session) {
        return vec![];
    }
    let mut out = vec![];
    let mut stack = vec![sessions().join(session)];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_none_or(|e| e != "lock") {
                out.push(p);
            }
        }
    }
    out
}

pub fn forget(session: &str) {
    if !corra_proto::valid_session_id(session) {
        return;
    }
    let dir = sessions().join(session);
    if let Err(e) = std::fs::remove_dir_all(&dir)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("couldn't remove {}: {e}", dir.display());
    }
}

pub fn fit(session: &str, folders: &[PathBuf], rules: Option<&str>) -> Result<()> {
    if !corra_proto::valid_session_id(session) {
        return Ok(());
    }
    fit_in(&sessions().join(session), folders, rules)
}

fn fit_in(dir: &Path, folders: &[PathBuf], rules: Option<&str>) -> Result<()> {
    let about = dir.join("meta.json");
    if let Ok(text) = std::fs::read(&about) {
        let mut meta: Value = serde_json::from_slice(&text).context("reading its meta.json")?;
        let now = json!(folders);
        if meta["workspacePaths"] != now {
            meta["workspacePaths"] = now;
            replace(&about, &serde_json::to_vec(&meta)?)?;
        }
    }
    let prompt = dir.join(PROMPT);
    if let Some(rules) = rules
        && let Ok(kept) = std::fs::read(&prompt)
        && let Some(text) = prompt_text(&kept)
    {
        let now = with_rules(text, rules);
        if now != text {
            replace(&prompt, &prompt_bytes(&now))?;
        }
    }
    Ok(())
}

fn replace(file: &Path, bytes: &[u8]) -> Result<()> {
    let part = file.with_extension("corra-part");
    std::fs::write(&part, bytes)?;
    std::fs::rename(&part, file)?;
    Ok(())
}

fn varint(mut rest: &[u8]) -> Option<(u64, &[u8])> {
    let mut n = 0;
    for shift in (0..64).step_by(7) {
        let (&b, more) = rest.split_first()?;
        rest = more;
        n |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Some((n, rest));
        }
    }
    None
}

enum Held<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

fn field(mut rest: &[u8], wanted: u64) -> Option<Held<'_>> {
    loop {
        let (tag, more) = varint(rest)?;
        let (held, more) = match tag & 7 {
            0 => {
                let (n, more) = varint(more)?;
                (Held::Number(n), more)
            }
            2 => {
                let (len, more) = varint(more)?;
                let (bytes, more) = more.split_at_checked(len.try_into().ok()?)?;
                (Held::Bytes(bytes), more)
            }
            1 => (Held::Bytes(more.get(..8)?), &more[8..]),
            5 => (Held::Bytes(more.get(..4)?), &more[4..]),
            _ => return None,
        };
        if tag >> 3 == wanted {
            return Some(held);
        }
        rest = more;
    }
}

pub fn context_of(session: &str) -> Option<u64> {
    if !corra_proto::valid_session_id(session) {
        return None;
    }
    context_in(&sessions().join(session))
}

fn context_in(dir: &Path) -> Option<u64> {
    let about: Value = serde_json::from_slice(&std::fs::read(dir.join("meta.json")).ok()?).ok()?;
    let state = about["latestRootBlobIdHex"].as_str()?;
    let db =
        Connection::open_with_flags(dir.join("session.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()?;
    let state: Vec<u8> = db
        .query_row(
            "SELECT value FROM cursorDiskKV WHERE key = ?1",
            [format!("agentKv:blob:{state}")],
            |r| r.get(0),
        )
        .ok()?;
    let Some(Held::Bytes(context)) = field(&state, CONTEXT_FIELD) else {
        return None;
    };
    let Some(Held::Number(used)) = field(context, 1) else {
        return None;
    };
    Some(used)
}

fn prompt_text(kept: &[u8]) -> Option<&str> {
    let (&field, rest) = kept.split_first()?;
    let (len, rest) = varint(rest)?;
    (field == PROMPT_FIELD && rest.len() as u64 == len)
        .then(|| std::str::from_utf8(rest).ok())
        .flatten()
}

fn prompt_bytes(text: &str) -> Vec<u8> {
    let mut out = vec![PROMPT_FIELD];
    let mut len = text.len();
    while len > 0x7f {
        out.push((len & 0x7f) as u8 | 0x80);
        len >>= 7;
    }
    out.push(len as u8);
    out.extend_from_slice(text.as_bytes());
    out
}

fn with_rules(text: &str, rules: &str) -> String {
    let [open, close] = RULES;
    let (before, after) = match text.split_once(open) {
        Some((before, rest)) => (
            before.to_string(),
            rest.rsplit_once(close).map_or("", |(_, after)| after),
        ),
        None => (format!("{}\n\n", text.trim_end()), ""),
    };
    format!("{before}{open}{rules}{close}{after}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_moved_to_another_folder_opens_there_with_the_rules_of_now() {
        let dir = tempfile::tempdir().unwrap();
        let (about, prompt) = (dir.path().join("meta.json"), dir.path().join(PROMPT));
        std::fs::write(
            &about,
            r#"{"schemaVersion":1,"title":"Fix it","workspacePaths":["/old/work"]}"#,
        )
        .unwrap();
        let long = "Guide. ".repeat(40);
        let mut kept = vec![0x12, 0xbf, 0x02];
        kept.extend_from_slice(
            format!("{long}\n\n<human_rules>\nOld rule\n</human_rules>").as_bytes(),
        );
        std::fs::write(&prompt, &kept).unwrap();

        let folders = ["/new/work", "/new/files"].map(PathBuf::from);
        fit_in(dir.path(), &folders, Some("New rule, longer")).unwrap();
        let meta: Value = serde_json::from_slice(&std::fs::read(&about).unwrap()).unwrap();
        assert_eq!(meta["workspacePaths"], json!(["/new/work", "/new/files"]));
        assert_eq!(meta["title"], "Fix it");
        let now = std::fs::read(&prompt).unwrap();
        assert_eq!(&now[..3], [0x12, 0xc7, 0x02]);
        assert_eq!(
            std::str::from_utf8(&now[3..]).unwrap(),
            format!("{long}\n\n<human_rules>\nNew rule, longer\n</human_rules>")
        );
    }

    #[test]
    fn how_full_a_subagent_was_is_in_the_newest_state_of_its_session() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("meta.json"),
            r#"{"schemaVersion":1,"latestRootBlobIdHex":"a4bd"}"#,
        )
        .unwrap();
        assert_eq!(context_in(dir.path()), None);
        let db = Connection::open(dir.path().join("session.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE cursorDiskKV (key TEXT UNIQUE, value BLOB)")
            .unwrap();
        let state: &[u8] = &[
            0x0a, 0x03, b'o', b'n', b'e', 0x2a, 0x07, 0x08, 0x98, 0x07, 0x10, 0xc0, 0x9a, 0x0c,
            0x50, 0x01,
        ];
        db.execute(
            "INSERT INTO cursorDiskKV VALUES ('agentKv:blob:a4bd', ?1)",
            [state],
        )
        .unwrap();
        assert_eq!(context_in(dir.path()), Some(920));
    }
}
