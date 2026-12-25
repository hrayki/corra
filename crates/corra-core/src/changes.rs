use std::fmt;
use std::str::FromStr;

use rusqlite::{Connection, Transaction, params};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ChangeKind {
    Thread,
    Project,
    Machine,
}

impl ChangeKind {
    pub const ALL: [ChangeKind; 3] = [ChangeKind::Thread, ChangeKind::Project, ChangeKind::Machine];

    pub fn as_str(&self) -> &'static str {
        match self {
            ChangeKind::Thread => "thread",
            ChangeKind::Project => "project",
            ChangeKind::Machine => "machine",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        ChangeKind::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

impl fmt::Display for ChangeKind {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ChangeKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        ChangeKind::parse(s).ok_or_else(|| format!("unknown change kind {s}"))
    }
}

pub fn note(tx: &Transaction, kind: ChangeKind, id: impl ToString) -> rusqlite::Result<i64> {
    let id = id.to_string();
    let n: i64 = tx.query_row("SELECT COALESCE(MAX(n), 0) + 1 FROM changes", [], |r| {
        r.get(0)
    })?;
    tx.execute(
        "INSERT INTO changes(kind, id, n) VALUES (?1, ?2, ?3)
         ON CONFLICT(kind, id) DO UPDATE SET n = excluded.n",
        params![kind.as_str(), id, n],
    )?;
    Ok(n)
}

pub fn after(
    c: &Connection,
    after: i64,
    limit: i64,
) -> rusqlite::Result<Vec<(ChangeKind, String, i64)>> {
    c.prepare("SELECT kind, id, n FROM changes WHERE n > ?1 ORDER BY n LIMIT ?2")?
        .query_map(params![after, limit], |r| {
            let kind: String = r.get(0)?;
            let kind = ChangeKind::parse(&kind).unwrap_or(ChangeKind::Thread);
            Ok((kind, r.get(1)?, r.get(2)?))
        })?
        .collect()
}
