use std::path::{Path, PathBuf};

use anyhow::Result;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use sha2::{Digest, Sha256};

use crate::agents::updates::hex;

const SESSIONS: [&str; 2] = ["session_v2", "session"];

pub(super) struct Seen {
    pub parent: Option<String>,
    pub state: String,
}

pub(super) fn folder() -> Option<PathBuf> {
    if std::env::var_os("OPENCODE_DB").is_some() {
        return None;
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::paths::home().join(".local/share"));
    Some(data.join("opencode"))
}

pub(super) fn look(folder: &Path, session: &str) -> Result<Option<Seen>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "db"))
        .collect();
    files.sort();
    let mut state = Sha256::new();
    let mut found = None;
    for file in files {
        let db = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        if let Some(parent) = add(&db, session, &mut state)? {
            found.get_or_insert(parent);
        }
    }

    Ok(found.map(|parent| Seen {
        parent,
        state: hex(&state.finalize()),
    }))
}

fn add(db: &Connection, session: &str, state: &mut Sha256) -> Result<Option<Option<String>>> {
    let tables: Vec<String> = db
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut found = None;
    for table in SESSIONS.iter().filter(|t| tables.iter().any(|n| n == *t)) {
        let row = db
            .query_row(
                &format!("SELECT * FROM {table} WHERE id = ?1"),
                [session],
                |row| {
                    for i in 0..row.as_ref().column_count() {
                        note(state, row.get_ref(i)?);
                    }
                    row.get("parent_id")
                },
            )
            .optional()?;
        if let Some(parent) = row {
            found.get_or_insert(parent);
        }
    }
    if found.is_none() {
        return Ok(None);
    }
    for table in tables {
        let columns: Vec<(String, String)> = db
            .prepare("SELECT name, type FROM pragma_table_info(?1)")?
            .query_map([&table], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if !columns.iter().any(|(name, _)| name == "session_id") {
            continue;
        }
        let sums: String = columns
            .iter()
            .filter_map(|(name, kind)| match kind.to_ascii_lowercase().as_str() {
                "text" | "blob" => Some(format!(", total(octet_length(\"{name}\"))")),
                "integer" => Some(format!(", total(\"{name}\")")),
                _ => None,
            })
            .collect();
        db.query_row(
            &format!("SELECT count(*){sums} FROM \"{table}\" WHERE session_id = ?1"),
            [session],
            |row| {
                state.update(&table);
                for i in 0..row.as_ref().column_count() {
                    note(state, row.get_ref(i)?);
                }
                Ok(())
            },
        )?;
    }
    Ok(found)
}

fn note(state: &mut Sha256, value: ValueRef<'_>) {
    match value {
        ValueRef::Null => state.update([0]),
        ValueRef::Integer(n) => state.update(n.to_le_bytes()),
        ValueRef::Real(n) => state.update(n.to_le_bytes()),
        ValueRef::Text(b) | ValueRef::Blob(b) => {
            state.update((b.len() as u64).to_le_bytes());
            state.update(b);
        }
    }
}
