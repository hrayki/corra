use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::HubFailure;

pub const SOCKET_ENV: &str = "CORRA_LAUNCHER";
pub const NEWER_DATABASE: i32 = 65;
pub const VERSION_HEADER: &str = "x-corra-version";
pub const SCHEMA_HEADER: &str = "x-corra-schema";
pub const STARTING_HEADER: &str = "x-corra-starting";
pub const PROGRESS_HEADER: &str = "x-corra-progress";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Ask {
    Status,
    Switch { version: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Answer {
    Status {
        running: Option<String>,
        state: State,
    },
    Refused {
        error: String,
    },
    Done {
        ok: bool,
    },
}

impl Answer {
    pub fn refused(why: impl Into<String>) -> Answer {
        Answer::Refused { error: why.into() }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub current: Option<String>,
    #[serde(default)]
    pub previous: Option<String>,
    #[serde(default)]
    pub trial: bool,
    #[serde(default)]
    pub failed: Option<HubFailure>,
    #[serde(default)]
    pub schemas: BTreeMap<String, i64>,
    #[serde(default)]
    pub signed_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Storage {
    pub endpoint: String,
    pub bucket: String,
    pub access_key: String,
    pub secret_key: String,
    pub region: String,
    pub prefix: String,
}

impl Storage {
    pub const NEEDED: [&str; 4] = [
        "CORRA_STORAGE_ENDPOINT",
        "CORRA_STORAGE_BUCKET",
        "CORRA_STORAGE_ACCESS_KEY",
        "CORRA_STORAGE_SECRET_KEY",
    ];

    pub fn from_env() -> Result<Option<Storage>, String> {
        Storage::from_vars(|k| std::env::var(k).ok())
    }

    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Option<Storage>, String> {
        let get = |k: &str| {
            get(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let vals = Storage::NEEDED.map(get);
        if vals.iter().all(Option::is_none) {
            return Ok(None);
        }
        let [
            Some(endpoint),
            Some(bucket),
            Some(access_key),
            Some(secret_key),
        ] = vals
        else {
            return Err(format!(
                "set all of {} for remote storage, or none",
                Storage::NEEDED.join(", ")
            ));
        };
        Ok(Some(Storage {
            endpoint: if endpoint.starts_with("http") {
                endpoint
            } else {
                format!("https://{endpoint}")
            },
            bucket,
            access_key,
            secret_key,
            region: get("CORRA_STORAGE_REGION").unwrap_or_else(|| "auto".into()),
            prefix: get("CORRA_STORAGE_PREFIX").unwrap_or_else(|| "corra".into()),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_read_the_same_from_either_side() {
        for (text, want) in [
            (r#"{"ok":true}"#, Answer::Done { ok: true }),
            (r#"{"error":"busy"}"#, Answer::refused("busy")),
            (
                r#"{"running":"v2","state":{"current":"v2","previous":"v1","trial":true,"failed":{"version":"v3","reason":"r","at":5,"log":[],"newer_database":true},"schemas":{"v1":24,"v2":25},"signed_only":true}}"#,
                Answer::Status {
                    running: Some("v2".into()),
                    state: State {
                        current: Some("v2".into()),
                        previous: Some("v1".into()),
                        trial: true,
                        failed: Some(HubFailure {
                            version: "v3".into(),
                            reason: "r".into(),
                            at: 5,
                            log: vec![],
                            newer_database: true,
                        }),
                        schemas: [("v1".to_string(), 24), ("v2".to_string(), 25)].into(),
                        signed_only: true,
                    },
                },
            ),
        ] {
            let got: Answer = serde_json::from_str(text).unwrap();
            assert_eq!(got, want, "{text}");
            let again: Answer =
                serde_json::from_str(&serde_json::to_string(&got).unwrap()).unwrap();
            assert_eq!(again, want);
        }
        let ask: Ask = serde_json::from_str(r#"{"op":"switch","version":"v2"}"#).unwrap();
        assert_eq!(
            ask,
            Ask::Switch {
                version: "v2".into()
            }
        );
    }

    #[test]
    fn storage_is_all_or_nothing() {
        let vars = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(Storage::from_vars(vars(&[])), Ok(None));
        assert!(Storage::from_vars(vars(&[("CORRA_STORAGE_BUCKET", "b")])).is_err());
        let s = Storage::from_vars(vars(&[
            ("CORRA_STORAGE_ENDPOINT", "s3.example.com"),
            ("CORRA_STORAGE_BUCKET", "b"),
            ("CORRA_STORAGE_ACCESS_KEY", "a"),
            ("CORRA_STORAGE_SECRET_KEY", " s "),
            ("CORRA_STORAGE_PREFIX", "hub"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(s.endpoint, "https://s3.example.com");
        assert_eq!(
            (s.secret_key.as_str(), s.region.as_str(), s.prefix.as_str()),
            ("s", "auto", "hub")
        );
    }
}
