use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use sha2::{Digest, Sha256};

const FIRST: &str = "copy.db";
const ADDRESS: &str = "hub";
const SIGN_IN: &str = "hub_sign_in";

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Hub {
    address: String,
    sign_in: String,
}

fn digest(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Hub {
    pub(crate) fn of(address: &str, token: &str) -> Option<Hub> {
        let address = address.trim().trim_end_matches('/');
        (!address.is_empty()).then(|| Hub {
            address: address.into(),
            sign_in: digest(token),
        })
    }

    fn owner(path: &Path) -> Result<Option<Hub>> {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let has_meta: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta')",
            [],
            |r| r.get(0),
        )?;
        if !has_meta {
            return Ok(None);
        }
        let read = |key: &str| -> rusqlite::Result<Option<String>> {
            conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
                .optional()
        };
        Ok(read(ADDRESS)?
            .zip(read(SIGN_IN)?)
            .map(|(address, sign_in)| Hub { address, sign_in }))
    }

    fn is(&self, other: &Hub) -> bool {
        self.address == other.address || self.sign_in == other.sign_in
    }

    pub(crate) fn note(&self, conn: &Connection) -> Result<()> {
        crate::local::state::set_meta(conn, ADDRESS, &self.address)?;
        crate::local::state::set_meta(conn, SIGN_IN, &self.sign_in)?;
        Ok(())
    }

    pub(crate) fn copy_in(&self, dir: &Path) -> Result<PathBuf> {
        let first = dir.join(FIRST);
        if !first.exists() {
            return Ok(first);
        }
        let mut unclaimed = None;
        for path in copies(dir)? {
            match Hub::owner(&path)? {
                Some(owner) if owner.is(self) => return Ok(path),
                Some(_) => {}
                None => unclaimed = Some(path),
            }
        }
        Ok(unclaimed
            .unwrap_or_else(|| dir.join(format!("copy-{}.db", &digest(&self.address)[..16]))))
    }
}

pub(crate) fn last_used_in(dir: &Path) -> Result<PathBuf> {
    let written = |path: &Path| {
        [path.to_path_buf(), path.with_extension("db-wal")]
            .iter()
            .filter_map(|p| p.metadata().ok()?.modified().ok())
            .max()
    };
    Ok(copies(dir)?
        .into_iter()
        .max_by_key(|path| written(path))
        .unwrap_or_else(|| dir.join(FIRST)))
}

fn copies(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Ok(vec![]);
    }
    let mut found = vec![];
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == FIRST || (name.starts_with("copy-") && name.ends_with(".db")) {
            found.push(path);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::copy::Copy;

    #[test]
    fn each_hub_gets_its_own_copy_back_and_a_first_hub_takes_over_what_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let a = Hub::of("https://a.example/", "token-a").unwrap();
        let b = Hub::of("https://b.example", "token-b").unwrap();
        let open = |hub: &Hub| {
            let path = hub.copy_in(dir.path()).unwrap();
            let (copy, local) = Copy::open_shared(&path).unwrap();
            local.note_hub(hub).unwrap();
            (copy, local.recent_folders(9).unwrap(), local)
        };
        let unpaired = last_used_in(dir.path()).unwrap();
        let (_copy, local) = Copy::open_shared(&unpaired).unwrap();
        local.record_folder("/made/before/pairing").unwrap();
        drop((_copy, local));
        let (_copy, folders, local) = open(&a);
        assert_eq!(folders, ["/made/before/pairing"]);
        drop((_copy, local));

        let (_copy, folders, local) = open(&b);
        assert!(folders.is_empty(), "b sees what belongs to a: {folders:?}");
        local.record_folder("/on/b").unwrap();
        drop((_copy, local));

        let (_copy, folders, local) = open(&a);
        assert_eq!(folders, ["/made/before/pairing"]);
        drop((_copy, local));

        let moved = Hub::of("https://moved.example", "token-b").unwrap();
        let (_copy, folders, local) = open(&moved);
        assert_eq!(folders, ["/on/b"], "a hub at a new address lost its copy");
        drop((_copy, local));
        let signed_in_again = Hub::of("https://moved.example", "token-b2").unwrap();
        assert_eq!(open(&signed_in_again).1, ["/on/b"]);
    }
}
