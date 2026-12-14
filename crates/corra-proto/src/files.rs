use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const CHUNK: u64 = 64 * 1024;

pub fn safe_upload_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\'))
        .take(180)
        .collect();
    let trimmed = clean.trim().trim_start_matches('.');
    if trimmed.is_empty() {
        "file".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn hub_copy_path(thread: crate::ThreadId, name: &str, sha256: &str) -> String {
    let prefix = sha256.get(..8).unwrap_or(sha256);
    format!(
        "~/.corra/uploads/{thread}/{prefix}-{}",
        safe_upload_name(name)
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFile {
    pub path: String,
    pub size: u64,
    #[serde(default)]
    pub chunks: Vec<String>,
}

impl SessionFile {
    pub fn chunk_sizes(&self) -> Option<Vec<u64>> {
        let n = self.size.div_ceil(CHUNK);
        if n != self.chunks.len() as u64 {
            return None;
        }
        Some((0..n).map(|i| CHUNK.min(self.size - i * CHUNK)).collect())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Needed {
    pub chunks: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upload {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Missing {
    pub missing: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub uploads: BTreeMap<String, Upload>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Links {
    #[serde(default)]
    pub links: BTreeMap<String, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manifest_says_how_long_each_chunk_is_or_that_it_lies() {
        let file = |size, n| SessionFile {
            path: "s.jsonl".into(),
            size,
            chunks: vec![String::new(); n],
        };
        assert_eq!(file(0, 0).chunk_sizes(), Some(vec![]));
        assert_eq!(file(CHUNK, 1).chunk_sizes(), Some(vec![CHUNK]));
        assert_eq!(file(CHUNK + 1, 2).chunk_sizes(), Some(vec![CHUNK, 1]));
        assert_eq!(file(CHUNK + 1, 1).chunk_sizes(), None);
        assert_eq!(file(5, 0).chunk_sizes(), None);
    }
}
