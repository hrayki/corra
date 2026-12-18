use std::collections::HashMap;

use anyhow::{Result, anyhow, bail};
use aws_lc_rs::digest::{SHA256, digest};

use crate::PublicKeys;

pub const SUMS: &str = "SHA256SUMS";
pub const SUMS_SIG: &str = "SHA256SUMS.sig";

pub fn valid_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 64
        && v.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

#[derive(Debug, PartialEq, Eq)]
struct Semver<'a> {
    core: [&'a str; 3],
    pre: Vec<&'a str>,
}

fn numeric_id(s: &str) -> Option<&str> {
    (!s.is_empty()
        && s.bytes().all(|b| b.is_ascii_digit())
        && (s.len() == 1 || !s.starts_with('0')))
    .then_some(s)
}

fn identifiers(s: &str) -> Option<Vec<&str>> {
    let ids: Vec<&str> = s.split('.').collect();
    let valid = ids.iter().all(|id| {
        !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && (!id.bytes().all(|b| b.is_ascii_digit()) || numeric_id(id).is_some())
    });
    valid.then_some(ids)
}

fn semver(version: &str) -> Option<Semver<'_>> {
    let rest = version.strip_prefix('v')?;
    let (rest, build) = match rest.split_once('+') {
        Some((rest, build)) => (rest, Some(build)),
        None => (rest, None),
    };
    if build.is_some_and(|b| identifiers(b).is_none()) {
        return None;
    }
    let (core, pre) = match rest.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (rest, None),
    };
    let pre = match pre {
        Some(pre) => identifiers(pre)?,
        None => Vec::new(),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let core = [
        numeric_id(parts[0])?,
        numeric_id(parts[1])?,
        numeric_id(parts[2])?,
    ];
    Some(Semver { core, pre })
}

fn built_at(version: &str) -> Option<(u32, u32, u32, u32)> {
    let mut parts = version.splitn(3, '-');
    let (date, time, hash) = (parts.next()?, parts.next()?, parts.next()?);
    let number = |s: &str, width: usize| {
        (s.len() == width && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    };
    let mut ymd = date.split('.');
    let built = (
        number(ymd.next()?, 4)?,
        number(ymd.next()?, 2)?,
        number(ymd.next()?, 2)?,
        number(time, 6)?,
    );
    let named =
        ymd.next().is_none() && hash.len() >= 7 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    named.then_some(built)
}

fn numeric_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn pre_cmp(a: &[&str], b: &[&str]) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    for (a, b) in a.iter().zip(b) {
        let an = a.bytes().all(|c| c.is_ascii_digit());
        let bn = b.bytes().all(|c| c.is_ascii_digit());
        let order = match (an, bn) {
            (true, true) => numeric_cmp(a, b),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => a.cmp(b),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    a.len().cmp(&b.len())
}

impl Semver<'_> {
    fn cmp(&self, other: &Semver<'_>) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        for (a, b) in self.core.iter().zip(&other.core) {
            let order = numeric_cmp(a, b);
            if order != Ordering::Equal {
                return order;
            }
        }
        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => pre_cmp(&self.pre, &other.pre),
        }
    }
}

enum Version<'a> {
    Date((u32, u32, u32, u32)),
    Semver(Semver<'a>),
}

fn parse_version(version: &str) -> Option<Version<'_>> {
    if let Some(s) = semver(version) {
        return Some(Version::Semver(s));
    }
    built_at(version).map(Version::Date)
}

pub fn is_semver(version: &str) -> bool {
    semver(version).is_some()
}

pub fn newer(latest: &str, current: &str) -> bool {
    if current == "dev" {
        return parse_version(latest).is_some();
    }
    let Some(latest) = parse_version(latest) else {
        return false;
    };
    let Some(current) = parse_version(current) else {
        return false;
    };
    match (latest, current) {
        (Version::Semver(latest), Version::Semver(current)) => {
            latest.cmp(&current) == std::cmp::Ordering::Greater
        }
        (Version::Semver(_), Version::Date(_)) => true,
        (Version::Date(_), Version::Semver(_)) => false,
        (Version::Date(latest), Version::Date(current)) => latest > current,
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn copy_hashed(
    from: &mut dyn std::io::Read,
    to: &mut dyn std::io::Write,
) -> std::io::Result<String> {
    let mut hash = aws_lc_rs::digest::Context::new(&SHA256);
    let mut buf = vec![0u8; 64 << 10];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hash.update(&buf[..n]);
        to.write_all(&buf[..n])?;
    }
    Ok(hash
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn parse_sums(bytes: &[u8]) -> Result<HashMap<&str, String>> {
    let text = std::str::from_utf8(bytes).map_err(|_| anyhow!("{SUMS} isn't text"))?;
    let mut out = HashMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let bad = || anyhow!("{SUMS} has a line that isn't a checksum: {line:?}");
        let (hash, name) = line.split_once(char::is_whitespace).ok_or_else(bad)?;
        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(bad());
        }
        out.insert(
            name.trim().trim_start_matches('*'),
            hash.to_ascii_lowercase(),
        );
    }
    Ok(out)
}

#[derive(Clone, Debug)]
pub struct Policy {
    keys: PublicKeys,
    enforce: bool,
}

impl Policy {
    pub fn new(keys: PublicKeys, enforce: bool) -> Policy {
        Policy { keys, enforce }
    }

    pub fn from_env() -> Result<Policy> {
        let keys = match std::env::var("CORRA_RELEASE_PUBKEY") {
            Ok(raw) if !raw.trim().is_empty() => PublicKeys::from_json(raw.trim())?,
            _ => PublicKeys::from_json(crate::BUILT_IN_PUBKEY)?,
        };
        let required = std::env::var("CORRA_REQUIRE_SIGNED")
            .is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"));
        Ok(Policy::new(keys, required))
    }

    pub fn latched(&self, signed_before: bool) -> Policy {
        Policy::new(self.keys.clone(), self.enforce || signed_before)
    }

    pub fn verify(&self, sums: &[u8], sig: Option<&[u8]>, files: &[(&str, &[u8])]) -> Result<bool> {
        let hashed: Vec<(&str, String)> = files
            .iter()
            .map(|(name, bytes)| (*name, sha256_hex(bytes)))
            .collect();
        self.verify_hashed(sums, sig, &hashed)
    }

    pub fn verify_hashed(
        &self,
        sums: &[u8],
        sig: Option<&[u8]>,
        files: &[(&str, String)],
    ) -> Result<bool> {
        let signed = match sig {
            Some(sig) => {
                crate::verify(&self.keys, sums, sig)?;
                true
            }
            None if self.enforce => bail!("the release isn't signed: it has no {SUMS_SIG}"),
            None => false,
        };
        let table = parse_sums(sums)?;
        for (name, hash) in files {
            let want = table
                .get(name)
                .ok_or_else(|| anyhow!("{SUMS} doesn't list {name}"))?;
            if want != hash {
                bail!("{name} doesn't match its checksum in {SUMS}");
            }
        }
        Ok(signed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_plain_names() {
        assert!(valid_version("2026.11.26-1432-6793d3e"));
        assert!(valid_version("v0.13.0"));
        assert!(valid_version("v0.13.0-rc.1"));
        assert!(valid_version("v0.13.0+build.5"));
        for bad in ["", "../x", ".hidden", "a/b", "a b", &"x".repeat(65)] {
            assert!(!valid_version(bad), "{bad}");
        }
    }

    #[test]
    fn files_are_checked_against_strictly_read_sums() {
        let keys = crate::generate().unwrap();
        let policy = Policy::new(keys.public, false);
        let body: &[u8] = b"#!/bin/sh\n";
        let sums = format!(
            "{}  corra-runner\n{} *corra-hub\n\n",
            sha256_hex(body),
            "A".repeat(64)
        );
        let sums = sums.as_bytes();
        assert!(
            !policy
                .verify(sums, None, &[("corra-runner", body)])
                .unwrap()
        );
        assert!(
            policy
                .verify(sums, None, &[("corra-runner", b"other")])
                .is_err()
        );
        assert!(policy.verify(sums, None, &[("corra-hub", body)]).is_err());
        assert!(policy.verify(sums, None, &[("corra-modal", body)]).is_err());
        for bad in [&b"nothex  corra-hub\n"[..], b"abc", b"\xff\xfe"] {
            assert!(policy.verify(bad, None, &[]).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_streamed_hash_matches_the_whole_one() {
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let mut copy = Vec::new();
        let hash = copy_hashed(&mut body.as_slice(), &mut copy).unwrap();
        assert_eq!(hash, sha256_hex(&body));
        assert_eq!(copy, body);
    }

    #[test]
    fn a_signature_is_needed_only_once_one_was_seen_or_asked_for() {
        let keys = crate::generate().unwrap();
        let sums = b"";
        let sig = crate::sign(sums, &keys.mldsa87_pkcs8_b64, &keys.p384_pkcs8_b64).unwrap();
        let adopt = Policy::new(keys.public, false);
        assert!(!adopt.verify(sums, None, &[]).unwrap());
        assert!(adopt.verify(sums, Some(&sig), &[]).unwrap());
        assert!(adopt.verify(b"\n", Some(&sig), &[]).is_err());
        let enforce = adopt.latched(true);
        let err = enforce.verify(sums, None, &[]).unwrap_err();
        assert!(err.to_string().contains("isn't signed"), "{err:#}");
        assert!(enforce.verify(sums, Some(&sig), &[]).unwrap());
        assert!(adopt.latched(false).verify(sums, None, &[]).is_ok());
    }
}
